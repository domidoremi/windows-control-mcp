use std::env;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::mcp_client::{StdioCleanup, cleanup_complete, read_stdio_line, shutdown_stdio_child};

const MAX_SIGNAL_BYTES: usize = 4096;

pub(crate) struct FixtureProcess {
    child: Child,
    signals: Option<mpsc::Receiver<Result<String, String>>>,
    reader: Option<thread::JoinHandle<()>>,
    cleanup: StdioCleanup,
}

impl FixtureProcess {
    pub(crate) fn spawn(exe: &Path, title: &str) -> Result<Self, String> {
        let child = Command::new(exe)
            .args(["fixture-window", "--title", title])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("spawn Win32 fixture: {error}"))?;
        Ok(Self {
            child,
            signals: None,
            reader: None,
            cleanup: StdioCleanup::default(),
        })
    }

    pub(crate) fn start_reader(&mut self) -> Result<(), String> {
        let stdout = self
            .child
            .stdout
            .take()
            .ok_or_else(|| "Win32 fixture stdout is unavailable".to_string())?;
        let (sender, signals) = mpsc::sync_channel(4);
        self.reader = Some(
            thread::Builder::new()
                .name("wcm-smoke-fixture-stdout".to_string())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let mut reader = BufReader::new(stdout);
                    loop {
                        let signal =
                            read_stdio_line(&mut reader, MAX_SIGNAL_BYTES, "Win32 fixture")
                                .and_then(|line| {
                                    line.ok_or_else(|| "Win32 fixture closed stdout".to_string())
                                });
                        let failed = signal.is_err();
                        if sender.send(signal).is_err() || failed {
                            break;
                        }
                    }
                })
                .map_err(|error| format!("start Win32 fixture stdout reader: {error}"))?,
        );
        self.signals = Some(signals);
        Ok(())
    }

    pub(crate) fn process_id(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn receive(&self, timeout: Duration) -> Result<String, String> {
        let signals = self
            .signals
            .as_ref()
            .ok_or_else(|| "Win32 fixture signal receiver is stopped".to_string())?;
        receive_signal(signals, timeout)
    }

    fn stop(&mut self) -> Value {
        if let Some(cleanup) = &self.cleanup.initial {
            return cleanup.clone();
        }
        // Disconnect before joining: a full signal queue must not pin its reader.
        self.signals.take();
        let mut cleanup = shutdown_stdio_child(&mut self.child, &mut self.reader, Duration::ZERO);
        cleanup["processRole"] = json!("win32-fixture");
        self.cleanup.initial = Some(cleanup.clone());
        cleanup
    }

    pub(crate) fn finish(&mut self) -> Result<Value, String> {
        let cleanup = self.stop();
        if cleanup_complete(&cleanup) {
            Ok(cleanup)
        } else {
            Err(format!(
                "Win32 fixture cleanup is not complete; cleanup={cleanup}"
            ))
        }
    }

    pub(crate) fn recheck_shutdown(&mut self) -> Option<Value> {
        self.cleanup.recheck(&mut self.child, &mut self.reader)
    }
}

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        if self.cleanup.initial.is_none() {
            let cleanup = self.stop();
            if !cleanup_complete(&cleanup) {
                eprintln!("Win32 fixture cleanup is not complete: {cleanup}");
            }
        }
        if self.cleanup.recheck.is_none() && let Some(report) = self.recheck_shutdown() {
            eprintln!("Win32 fixture cleanup recheck: {report}");
        }
    }
}

fn receive_signal(
    signals: &mpsc::Receiver<Result<String, String>>,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    match signals.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(Ok(signal)) if Instant::now() < deadline => Ok(signal),
        Ok(Ok(signal)) => Err(format!(
            "Win32 fixture signal arrived after deadline: {signal}"
        )),
        Ok(Err(error)) => Err(error),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(format!(
            "Win32 fixture signal timed out after {} ms; receipt is unknown",
            timeout.as_millis()
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("Win32 fixture signal reader stopped without a receipt".to_string())
        }
    }
}

pub(crate) struct FixtureRuntime {
    root: PathBuf,
    prepared: bool,
    cleanup: Option<Result<Value, String>>,
}

impl FixtureRuntime {
    pub(crate) fn planned() -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("read fixture runtime timestamp: {error}"))?
            .as_nanos();
        let root = env::temp_dir().join(format!("wcm-smoke-win32-{}-{nanos}", std::process::id()));
        Ok(Self {
            root,
            prepared: false,
            cleanup: None,
        })
    }

    pub(crate) fn prepare(&mut self) -> Result<(), String> {
        fs::create_dir(&self.root).map_err(|error| {
            format!("create fixture runtime ({}): {error}", self.root.display())
        })?;
        self.prepared = true;
        self.root = fs::canonicalize(&self.root)
            .map_err(|error| format!("resolve fixture runtime: {error}"))?;
        Ok(())
    }

    #[cfg(test)]
    fn create() -> Result<Self, String> {
        let mut runtime = Self::planned()?;
        runtime.prepare()?;
        Ok(runtime)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.root
    }

    pub(crate) fn finish(&mut self, process_cleanup_observed: bool) -> Result<Value, String> {
        if let Some(cleanup) = &self.cleanup {
            return cleanup.clone();
        }
        let cleanup = if !self.prepared {
            Ok(json!({
                "runtimePrepared": false,
                "cleanupAttempted": false,
                "runtimeRemoved": false,
                "cleanupReason": "runtime_not_prepared",
            }))
        } else if !process_cleanup_observed {
            Err(format!(
                "fixture runtime retained because process cleanup is incomplete: {}",
                self.root.display()
            ))
        } else {
            self.remove_outputs()
        };
        self.cleanup = Some(cleanup.clone());
        cleanup
    }

    fn remove_outputs(&self) -> Result<Value, String> {
        let root_metadata = fs::symlink_metadata(&self.root)
            .map_err(|error| format!("inspect fixture runtime: {error}"))?;
        if !root_metadata.is_dir() || is_reparse(&root_metadata) {
            return Err("fixture runtime is not an ordinary owned directory".to_string());
        }
        let resolved = fs::canonicalize(&self.root)
            .map_err(|error| format!("resolve fixture runtime before cleanup: {error}"))?;
        if resolved != self.root {
            return Err("fixture runtime resolved outside its original directory".to_string());
        }
        let entries = fs::read_dir(&self.root)
            .map_err(|error| format!("list fixture runtime: {error}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("read fixture runtime entry: {error}"))?;
        let screenshots = self.root.join("screenshots");
        let mut paths = Vec::new();
        for entry in &entries {
            if entry.path() != screenshots {
                return Err(format!(
                    "unexpected fixture runtime entry retained: {}",
                    entry.path().display()
                ));
            }
            let metadata = fs::symlink_metadata(&screenshots)
                .map_err(|error| format!("inspect fixture screenshot directory: {error}"))?;
            if !metadata.is_dir() || is_reparse(&metadata) {
                return Err("fixture screenshot directory is not an ordinary directory".to_string());
            }
            let outputs = fs::read_dir(&screenshots)
                .map_err(|error| format!("list fixture screenshots: {error}"))?;
            for output in outputs {
                let output =
                    output.map_err(|error| format!("read fixture screenshot entry: {error}"))?;
                let path = output.path();
                let metadata = fs::symlink_metadata(&path)
                    .map_err(|error| format!("inspect fixture screenshot: {error}"))?;
                let name = output.file_name();
                let name = name.to_string_lossy();
                if !metadata.is_file()
                    || is_reparse(&metadata)
                    || !name.starts_with("shot_")
                    || !name.ends_with(".png")
                {
                    return Err(format!(
                        "unexpected fixture screenshot retained: {}",
                        path.display()
                    ));
                }
                paths.push(path);
            }
        }
        let mut removed = 0;
        for path in paths {
            fs::remove_file(&path).map_err(|error| {
                format!(
                    "remove fixture screenshot after {removed} removals ({}): {error}",
                    path.display()
                )
            })?;
            removed += 1;
        }
        if !entries.is_empty() {
            fs::remove_dir(&screenshots).map_err(|error| {
                format!(
                    "remove empty fixture screenshot directory after {removed} removals: {error}"
                )
            })?;
        }
        fs::remove_dir(&self.root).map_err(|error| {
            format!("remove empty fixture runtime after {removed} removals: {error}")
        })?;
        Ok(json!({
            "runtimePrepared": true,
            "cleanupAttempted": true,
            "runtimeRemoved": true,
            "screenshotFilesRemoved": removed,
        }))
    }
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

impl Drop for FixtureRuntime {
    fn drop(&mut self) {
        if self.prepared && self.cleanup.is_none() {
            // A startup error can precede process ownership; remove only an empty directory.
            match fs::read_dir(&self.root) {
                Ok(mut entries) => {
                    if entries.next().is_none() {
                        if let Err(error) = fs::remove_dir(&self.root) {
                            eprintln!("empty fixture runtime cleanup failed: {error}");
                        }
                    } else {
                        eprintln!(
                            "fixture runtime retained without verified process cleanup: {}",
                            self.root.display()
                        );
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => eprintln!("fixture runtime inspection failed: {error}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fixture_stdout_still_leaves_the_child_available_for_shutdown() {
        let child = Command::new(env::current_exe().unwrap())
            .arg("--list")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut fixture = FixtureProcess {
            child, signals: None, reader: None, cleanup: StdioCleanup::default(),
        };
        assert!(fixture.start_reader().unwrap_err().contains("stdout is unavailable"));
        let report = fixture.finish().unwrap();
        assert_eq!(report["processId"], fixture.process_id());
        assert_eq!(report["serverExitObserved"], true);
        assert_eq!(report["ioThreadReleased"], true);
        assert!(fixture.recheck_shutdown().is_none());
        assert_eq!(fixture.finish().unwrap(), report);
    }

    #[test]
    fn fixture_signal_wait_distinguishes_receipt_timeout_and_reader_failure() {
        let (sender, signals) = mpsc::sync_channel(1);
        sender.send(Ok("READY".to_string())).unwrap();
        assert_eq!(
            receive_signal(&signals, Duration::from_secs(1)).unwrap(),
            "READY"
        );
        assert!(
            receive_signal(&signals, Duration::from_millis(1))
                .unwrap_err()
                .contains("timed out")
        );
        sender
            .send(Err("controlled fixture read failure".to_string()))
            .unwrap();
        assert_eq!(
            receive_signal(&signals, Duration::from_secs(1)).unwrap_err(),
            "controlled fixture read failure"
        );
        drop(sender);
        assert!(
            receive_signal(&signals, Duration::from_secs(1))
                .unwrap_err()
                .contains("reader stopped")
        );
    }

    #[test]
    fn owned_runtime_cleanup_removes_only_known_screenshots() {
        let mut runtime = FixtureRuntime::create().unwrap();
        let screenshots = runtime.path().join("screenshots");
        fs::create_dir(&screenshots).unwrap();
        fs::write(
            screenshots.join("shot_controlled.png"),
            b"controlled task output",
        )
        .unwrap();
        let root = runtime.path().to_path_buf();
        let result = runtime.finish(true).unwrap();
        assert_eq!(result["screenshotFilesRemoved"], json!(1));
        assert!(!root.exists());
    }

    #[test]
    fn unexpected_runtime_entry_is_retained_without_partial_deletion() {
        let mut runtime = FixtureRuntime::create().unwrap();
        let entry = runtime.path().join("unexpected.txt");
        fs::write(&entry, b"controlled unexpected task entry").unwrap();
        let error = runtime.finish(true).unwrap_err();
        assert!(error.contains("unexpected fixture runtime entry retained"));
        assert_eq!(
            fs::read(&entry).unwrap(),
            b"controlled unexpected task entry"
        );
        fs::remove_file(entry).unwrap();
        fs::remove_dir(runtime.path()).unwrap();
    }

    #[test]
    fn failed_runtime_preparation_does_not_remove_an_existing_directory() {
        let mut runtime = FixtureRuntime::planned().unwrap();
        fs::create_dir(runtime.path()).unwrap();
        let entry = runtime.path().join("existing.txt");
        fs::write(&entry, b"controlled pre-existing entry").unwrap();
        assert!(runtime.prepare().is_err());
        let cleanup = runtime.finish(true).unwrap();
        assert_eq!(cleanup["runtimePrepared"], json!(false));
        assert_eq!(cleanup["cleanupAttempted"], json!(false));
        assert_eq!(cleanup["runtimeRemoved"], json!(false));
        assert_eq!(cleanup["cleanupReason"], json!("runtime_not_prepared"));
        assert_eq!(runtime.finish(true).unwrap(), cleanup);
        assert_eq!(fs::read(&entry).unwrap(), b"controlled pre-existing entry");
        fs::remove_file(entry).unwrap();
        fs::remove_dir(runtime.path()).unwrap();
    }

    #[test]
    fn unprepared_runtime_cleanup_does_not_create_or_claim_removal() {
        let mut runtime = FixtureRuntime::planned().unwrap();
        let cleanup = runtime.finish(true).unwrap();
        assert_eq!(cleanup["runtimePrepared"], json!(false));
        assert_eq!(cleanup["cleanupAttempted"], json!(false));
        assert_eq!(cleanup["runtimeRemoved"], json!(false));
        assert!(!runtime.path().exists());
    }

    #[test]
    fn incomplete_process_cleanup_retains_even_an_empty_runtime_after_drop() {
        let mut runtime = FixtureRuntime::create().unwrap();
        let root = runtime.path().to_path_buf();
        let error = runtime.finish(false).unwrap_err();
        assert!(error.contains("process cleanup is incomplete"));
        assert_eq!(runtime.finish(true).unwrap_err(), error);
        drop(runtime);
        assert!(root.is_dir());
        fs::remove_dir(root).unwrap();
    }
}
