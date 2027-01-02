//! Exercises only processes created by this fixture, never existing applications.
#[cfg(not(windows))]
fn main() { println!("skipped: owned process tree execution requires Windows"); }

#[cfg(windows)]
fn main() {
    use serde_json::{Value, json};
    use std::io::{BufRead, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use windows::Win32::System::JobObjects::IsProcessInJob;
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::core::BOOL;

    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(String::as_str) {
        Some("--worker") => {
            let mut member = BOOL::default();
            unsafe { IsProcessInJob(GetCurrentProcess(), None, &mut member) }.unwrap();
            assert!(member.as_bool());
            println!("owned-worker-ready");
            std::io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        Some("--wrapper") => {
            let mut worker = Command::new(std::env::current_exe().unwrap())
                .arg("--worker").stdin(Stdio::null()).stdout(Stdio::piped())
                .stderr(Stdio::inherit()).spawn().unwrap();
            let mut ready = String::new();
            std::io::BufReader::new(worker.stdout.take().unwrap()).read_line(&mut ready).unwrap();
            assert_eq!(ready.trim(), "owned-worker-ready");
            assert!(worker.try_wait().unwrap().is_none());
            println!("owned-descendant-ready");
            std::io::stdout().flush().unwrap();
            if argv.get(1).map(String::as_str) == Some("timeout") {
                std::thread::sleep(Duration::from_secs(60));
            }
            // Child::drop does not terminate the worker; the caller's job must.
            return;
        }
        Some("--echo") => {
            println!("{}", json!({"args":&argv[1..],"cwd":std::env::current_dir().unwrap()}));
            return;
        }
        Some("--output") => {
            let bytes = vec![b'x'; 2 * 1024 * 1024 + 4096];
            std::io::stdout().write_all(&bytes).unwrap();
            std::io::stderr().write_all(&bytes).unwrap();
            std::process::exit(17);
        }
        _ => {}
    }

    let root = std::env::temp_dir().join(format!("wcm-exec-tree-{}", wcm_core::trace_id()));
    std::fs::create_dir(&root).unwrap();
    let mut env = wcm_core::RuntimeEnv::new();
    env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "system-auto".into());
    env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
    let audit = wcm_core::audit::audit_log_path(&env);
    let runtime = wcm_core::Runtime::new(env);
    let executable = std::env::current_exe().unwrap().display().to_string();
    let command = |args: Vec<&str>, timeout: u64| {
        let mut full = vec![executable.as_str()]; full.extend(args);
        json!({"argv":full,"processScope":"owned_tree","timeoutMs":timeout})
    };
    let check_cleanup = |result: &serde_json::Map<String, Value>| {
        for part in ["data", "evidence"] {
            assert_eq!(result[part]["processScope"], "owned_tree", "{result:?}");
            assert_eq!(result[part]["jobMembershipVerified"], true, "{result:?}");
            assert_eq!(result[part]["processResumeAcknowledged"], true, "{result:?}");
            assert_eq!(result[part]["treeCleanupCompleted"], true, "{result:?}");
            assert_eq!(result[part]["remainingOwnedProcesses"], 0, "{result:?}");
            assert_eq!(result[part]["childExitConfirmed"], true, "{result:?}");
        }
    };
    let expected = vec!["", "two words", "embedded\"quote", "terminal\\", "中文🦀"];
    let mut echo_argv = vec!["--echo"]; echo_argv.extend(expected.iter().copied());
    let mut echo = command(echo_argv, 5000);
    echo["cwd"] = json!(root);
    let echo = runtime.run_tool("exec.run", &echo);
    assert_eq!(echo["ok"], true, "{echo:?}"); check_cleanup(&echo);
    let output: Value = serde_json::from_str(echo["data"]["stdout"].as_str().unwrap().trim()).unwrap();
    assert_eq!(output["args"], json!(expected));
    assert_eq!(std::path::PathBuf::from(output["cwd"].as_str().unwrap()), root);

    let completed = runtime.run_tool("exec.run", &command(vec!["--wrapper", "exit"], 5000));
    assert_eq!(completed["ok"], true, "{completed:?}"); check_cleanup(&completed);
    assert!(completed["data"]["stdout"].as_str().unwrap().contains("owned-descendant-ready"));
    assert_eq!(completed["evidence"]["treeTerminationAcknowledged"], true);

    let started = Instant::now();
    let timed = runtime.run_tool("exec.run", &command(vec!["--wrapper", "timeout"], 1000));
    assert_eq!(timed["error"]["code"], "timeout", "{timed:?}"); check_cleanup(&timed);
    assert!(timed["data"]["stdout"].as_str().unwrap().contains("owned-descendant-ready"));
    assert!(started.elapsed() < Duration::from_secs(5));

    let output = runtime.run_tool("exec.run", &command(vec!["--output"], 5000));
    assert_eq!(output["error"]["code"], "process_failed", "{output:?}"); check_cleanup(&output);
    assert_eq!(output["data"]["exitCode"], 17);
    for channel in ["stdout", "stderr"] {
        assert_eq!(output["data"][channel].as_str().unwrap().len(), 2 * 1024 * 1024);
        assert_eq!(output["data"][format!("{channel}Truncated")], true);
    }

    let plan = json!({"idempotencyKey":"owned-tree-timeout","steps":[
        {"tool":"exec.run","arguments":command(vec!["--wrapper", "timeout"], 1000)},
        {"tool":"health"}
    ]});
    let first = runtime.run_tool("workflow.run", &plan);
    let again = runtime.run_tool("workflow.run", &plan);
    assert_eq!(first["error"]["code"], "timeout", "{first:?}");
    assert_eq!(first["evidence"]["stepsRun"], 1);
    assert_eq!(again["error"]["code"], "observation_cancelled", "{again:?}");
    assert_eq!(again["evidence"]["stepsRun"], 0);
    let records = std::fs::read_to_string(&audit).unwrap();
    assert!(!records.contains("owned-descendant-ready"));
    assert!(!records.contains("--wrapper"));
    assert!(!records.contains("terminal"));
    std::fs::remove_file(audit).unwrap();
    std::fs::remove_dir(&root).unwrap();
    println!("owned-exec-tree={{\"argvAndCwdPreserved\":true,\"normalExitCleanupPassed\":true,\"timeoutCleanupPassed\":true,\"outputLimitsAndNonzeroPassed\":true,\"workflowReplayBlocked\":true,\"jobEmpty\":true}}");
}
