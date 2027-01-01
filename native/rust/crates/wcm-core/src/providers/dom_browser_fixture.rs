//! Opt-in real-browser acceptance. Never attaches to an existing browser.
use super::*;
use std::fs;
use std::mem::size_of;
use std::thread;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_LIMIT_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, PROCESS_INFORMATION, ResumeThread,
    STARTUPINFOW, TerminateProcess,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Browser {
    job: Handle,
    process: Option<Handle>,
    root: PathBuf,
    cleaned: bool,
}

impl Browser {
    fn launch(executable: &Path, html: &str) -> Self {
        assert!(
            executable.is_absolute() && executable.is_file(),
            "explicit browser executable required"
        );
        let job = Handle(unsafe { CreateJobObjectW(None, PCWSTR::null()) }.unwrap());
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .unwrap();
        let root =
            std::env::temp_dir().join(format!("wcm-dom-browser-{}", crate::result::trace_id()));
        fs::create_dir(&root).unwrap();
        let mut browser = Self {
            job,
            process: None,
            root,
            cleaned: false,
        };
        fs::write(browser.root.join("fixture.html"), html).unwrap();
        let args = vec![
            executable.to_string_lossy().into_owned(),
            "--headless".into(),
            format!("--user-data-dir={}", browser.root.join("profile").display()),
            "--remote-debugging-address=127.0.0.1".into(),
            "--remote-debugging-port=0".into(),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            "--disable-background-networking".into(),
            "--window-size=800,600".into(),
            browser.page_url(),
        ];
        // Task-controlled arguments have no embedded quote or terminal slash.
        let line = args
            .iter()
            .map(|arg| {
                assert!(!arg.contains('"') && !arg.ends_with('\\'));
                format!("\"{arg}\"")
            })
            .collect::<Vec<_>>()
            .join(" ");
        let wide = |value: &str| value.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        let image = wide(&executable.to_string_lossy());
        let mut command = wide(&line);
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                PCWSTR(image.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_SUSPENDED | CREATE_NO_WINDOW,
                None,
                PCWSTR::null(),
                &startup,
                &mut info,
            )
        }
        .unwrap();
        let process = Handle(info.hProcess);
        let primary_thread = Handle(info.hThread);
        if let Err(err) = unsafe { AssignProcessToJobObject(browser.job.0, process.0) } {
            unsafe { TerminateProcess(process.0, 1) }.unwrap();
            panic!("browser job admission failed: {err}");
        }
        browser.process = Some(process);
        let mut in_job = BOOL::default();
        unsafe {
            IsProcessInJob(
                browser.process.as_ref().unwrap().0,
                Some(browser.job.0),
                &mut in_job,
            )
        }
        .unwrap();
        assert!(in_job.as_bool());
        assert_ne!(unsafe { ResumeThread(primary_thread.0) }, u32::MAX);
        browser
    }

    fn page_url(&self) -> String {
        let path = self
            .root
            .join("fixture.html")
            .to_string_lossy()
            .replace('\\', "/");
        let encoded = path
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || b"/:._-".contains(&byte) {
                    (byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect::<String>();
        format!("file:///{encoded}")
    }

    fn endpoint(&self) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(port) = fs::read_to_string(self.root.join("profile/DevToolsActivePort"))
                && let Some(port) = port
                    .lines()
                    .next()
                    .and_then(|line| line.parse::<u16>().ok())
                    .filter(|port| *port != 0)
            {
                return format!("http://127.0.0.1:{port}");
            }
            assert!(
                Instant::now() < deadline,
                "owned browser did not expose its dynamic endpoint"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn page_ws(&self, endpoint: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(Value::Array(pages)) = http_get_json_with_timeout(
                &format!("{endpoint}/json/list"),
                Duration::from_millis(500),
            ) {
                let matches = pages
                    .iter()
                    .filter(|page| page["type"] == "page" && page["url"] == self.page_url())
                    .collect::<Vec<_>>();
                if matches.len() == 1
                    && let Some(ws) = matches[0]["webSocketDebuggerUrl"].as_str()
                {
                    return ws.to_string();
                }
            }
            assert!(
                Instant::now() < deadline,
                "owned fixture page was not found"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn cleanup(&mut self) -> Result<(), String> {
        if self.cleaned {
            return Ok(());
        }
        unsafe { TerminateJobObject(self.job.0, 0) }.map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut state = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            unsafe {
                QueryInformationJobObject(
                    Some(self.job.0),
                    JobObjectBasicAccountingInformation,
                    (&mut state as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    None,
                )
            }
            .map_err(|e| e.to_string())?;
            if state.ActiveProcesses == 0 {
                break;
            }
            if Instant::now() >= deadline {
                return Err("owned browser processes remain in job".into());
            }
            thread::sleep(Duration::from_millis(25));
        }
        self.process.take();
        // Reject links/reparse points before recursively removing the owned tree.
        fn inspect(path: &Path) -> std::io::Result<()> {
            use std::os::windows::fs::MetadataExt;
            let metadata = fs::symlink_metadata(path)?;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(std::io::Error::other(
                    "unexpected reparse point in browser fixture",
                ));
            }
            if metadata.is_dir() {
                for entry in fs::read_dir(path)? {
                    inspect(&entry?.path())?;
                }
            }
            Ok(())
        }
        // Chrome teardown can leave a short-lived OS file handle after the Job
        // reaches zero processes. Retry only sharing violations, with a bound;
        // do not ignore cleanup failure or broaden the deletion scope.
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.root.exists() {
            inspect(&self.root).map_err(|e| e.to_string())?;
            match fs::remove_dir_all(&self.root) {
                Ok(()) => break,
                Err(error) if error.raw_os_error() == Some(32) && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(50))
                }
                Err(error) => return Err(format!("{}: {error}", self.root.display())),
            }
        }
        if self.root.exists() {
            return Err("owned fixture directory remains".into());
        }
        self.cleaned = true;
        Ok(())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            if thread::panicking() {
                eprintln!("owned-browser-cleanup-failed: {error}");
            } else {
                panic!("owned-browser-cleanup-failed: {error}");
            }
        }
    }
}

fn evaluate(ws: &str, script: &str) -> Value {
    let result = ws_cdp_call(
        ws,
        "Runtime.evaluate",
        json!({"expression":script,"returnByValue":true}),
    )
    .unwrap();
    assert!(
        result.get("exceptionDetails").is_none(),
        "fixture script failed"
    );
    result["result"]["value"].clone()
}

#[test]
#[ignore = "requires explicit WCM_TEST_BROWSER executable and an owned headless browser"]
fn dom_scroll_into_view_real_browser() {
    let executable = PathBuf::from(
        std::env::var_os("WCM_TEST_BROWSER")
            .expect("set WCM_TEST_BROWSER to an absolute Chrome executable"),
    );
    let mut browser = Browser::launch(
        &executable,
        r#"<!doctype html><meta charset="utf-8">
<style>html,body{margin:0;scroll-behavior:smooth}#keep{position:fixed;top:0}#nested{position:absolute;top:2200px;height:120px;width:300px;overflow:auto}#child{margin-top:800px;height:30px}#far{position:absolute;top:1600px;height:30px}#visible{margin-top:40px;height:30px}</style>
<input id="keep"><div id="visible">synthetic-private-visible</div><div id="far">synthetic-private-far</div>
<div id="nested"><div id="child">synthetic-private-nested</div></div><div style="height:4000px"></div>
<script>window.counts={click:0,key:0,focus:0};for(const [event,key] of [['click','click'],['keydown','key'],['focusin','focus']])document.addEventListener(event,()=>counts[key]++);</script>"#,
    );
    let endpoint = browser.endpoint();
    let ws = browser.page_ws(&endpoint);
    let ready = Instant::now() + Duration::from_secs(10);
    while evaluate(&ws, "document.readyState") != "complete" {
        assert!(Instant::now() < ready);
        thread::sleep(Duration::from_millis(25));
    }
    evaluate(
        &ws,
        "const input=document.querySelector('#keep');input.value='synthetic-private-input';input.focus({preventScroll:true});input.setSelectionRange(2,5);true",
    );
    let baseline = evaluate(
        &ws,
        "({active:document.activeElement.id,counts:{...counts},selection:[document.activeElement.selectionStart,document.activeElement.selectionEnd]})",
    );
    let runtime = crate::runtime::Runtime::new(RuntimeEnv::from([(
        "WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(),
        ws.clone(),
    )]));
    for selector in ["#visible", "#far", "#child"] {
        let resolved = runtime.run_tool(
            "target.resolve",
            &json!({"kind":"dom","query":{"selector":selector}}),
        );
        assert_eq!(resolved["ok"], true, "{resolved:?}");
        let result = runtime.run_tool("action.interact",&json!({"action":"scrollIntoView","targetId":resolved["data"]["targetId"],"timeoutMs":2500}));
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(result["data"]["scrollIntoViewAcknowledged"], true);
        assert_eq!(
            result["data"]["viewportIntersectionBefore"],
            selector == "#visible"
        );
        assert_eq!(result["data"]["viewportIntersectionAfter"], true);
        assert_eq!(result["data"]["verified"], false);
        let state = evaluate(
            &ws,
            &format!(
                r#"(() => {{const r=document.querySelector({}).getBoundingClientRect();return {{active:document.activeElement.id,counts:{{...counts}},selection:[document.activeElement.selectionStart,document.activeElement.selectionEnd],intersects:r.bottom>0&&r.top<innerHeight,scrollY,inner:document.querySelector('#nested').scrollTop}}}})()"#,
                json!(selector)
            ),
        );
        assert_eq!(state["active"], baseline["active"]);
        assert_eq!(state["counts"], baseline["counts"]);
        assert_eq!(state["selection"], baseline["selection"]);
        assert_eq!(state["intersects"], true);
        if selector != "#visible" {
            assert!(state["scrollY"].as_f64().unwrap() > 0.0);
        }
        if selector == "#child" {
            assert!(state["inner"].as_f64().unwrap() > 0.0);
        }
        for level in ["standard", "summary"] {
            let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
            let encoded = serde_json::to_string(&view).unwrap();
            assert!(!encoded.contains("synthetic-private") && !encoded.contains(selector));
        }
    }
    browser.cleanup().unwrap();
    println!(
        "owned-browser-scroll={{\"casesPassed\":3,\"focusPreserved\":true,\"noClickOrKeyEvents\":true,\"jobEmpty\":true,\"profileRemoved\":true}}"
    );
}
