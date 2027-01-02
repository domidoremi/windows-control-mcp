//! Real provider calls run only after admission to a test-owned window station.
//! A desktop alone does not isolate the clipboard. Never fall back to WinSta0.
//! Named station creation requires permission not assumed by the default suite.
//! Run explicitly: `cargo test -p wcm-core --test clipboard-station -- --ignored`.

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [arg] if arg == "--private-clipboard-child" => private_station::child(),
        [arg] if arg == "--ignored" => private_station::parent(),
        _ if !args
            .iter()
            .any(|arg| arg == "--ignored" || arg == "--private-clipboard-child") =>
        {
            println!(
                "ignored: private clipboard integration not executed; run with --ignored to opt in"
            );
            Ok(())
        }
        _ => Err("expected only --ignored or the internal child argument".to_string()),
    };
    if let Err(error) = result {
        eprintln!("private clipboard integration failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    println!("skipped: private clipboard integration not executed; Windows is required");
}

#[cfg(windows)]
mod private_station {
    use std::mem::{size_of, size_of_val};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use serde_json::{Value, json};
    use wcm_core::providers::clipboard::{clipboard_get, clipboard_sequence_number, clipboard_set};
    use wcm_core::{Runtime, RuntimeEnv};
    use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE};
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAce, GetLengthSid,
        GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, PSECURITY_DESCRIPTOR,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorDacl,
        SetSecurityDescriptorOwner, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, CloseWindowStation, CreateDesktopW, CreateWindowStationW,
        DESKTOP_CONTROL_FLAGS, GetProcessWindowStation, GetThreadDesktop,
        GetUserObjectInformationW, SetProcessWindowStation, SetThreadDesktop, UOI_FLAGS, UOI_NAME,
        USEROBJECTFLAGS,
    };
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, GetCurrentProcess, GetCurrentThreadId, OpenProcessToken,
    };
    use windows::Win32::UI::WindowsAndMessaging::{CWF_CREATE_ONLY, WSF_VISIBLE};
    use windows::core::{BOOL, PCWSTR};

    type TestResult<T = ()> = Result<T, String>;

    fn native<T>(api: &str, result: windows::core::Result<T>) -> TestResult<T> {
        result.map_err(|error| format!("{api}: {error}"))
    }

    fn require(condition: bool, message: &str) -> TestResult {
        if condition {
            Ok(())
        } else {
            Err(message.to_string())
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(Some(0)).collect()
    }

    fn object_name(handle: HANDLE) -> TestResult<String> {
        let mut buffer = [0u16; 256];
        let mut needed = 0;
        native("GetUserObjectInformationW(name)", unsafe {
            GetUserObjectInformationW(
                handle,
                UOI_NAME,
                Some(buffer.as_mut_ptr().cast()),
                size_of::<[u16; 256]>() as u32,
                Some(&mut needed),
            )
        })?;
        require(
            needed > 2 && needed as usize <= size_of_val(&buffer),
            "invalid user-object name length",
        )?;
        let length = buffer
            .iter()
            .position(|unit| *unit == 0)
            .ok_or_else(|| "unterminated user-object name".to_string())?;
        String::from_utf16(&buffer[..length]).map_err(|_| "invalid user-object name".to_string())
    }

    fn invisible_station(handle: HANDLE) -> TestResult {
        let mut flags = USEROBJECTFLAGS::default();
        native("GetUserObjectInformationW(flags)", unsafe {
            GetUserObjectInformationW(
                handle,
                UOI_FLAGS,
                Some((&mut flags as *mut USEROBJECTFLAGS).cast()),
                size_of::<USEROBJECTFLAGS>() as u32,
                None,
            )
        })?;
        require(
            flags.dwFlags & WSF_VISIBLE as u32 == 0,
            "station must not be visible",
        )
    }

    pub(super) fn parent() -> TestResult {
        // This process never calls clipboard APIs or changes its station/desktop.
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let mut child = Command::new(executable)
            .arg("--private-clipboard-child")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .map_err(|error| error.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                status => {
                    let kill = child.kill();
                    let reap = child.wait();
                    return Err(format!(
                        "child deadline/status failure {status:?}; kill={kill:?}; reap={reap:?}"
                    ));
                }
            }
        }
        let output = child
            .wait_with_output()
            .map_err(|error| error.to_string())?;
        require(
            output.stdout.len() <= 4096 && output.stderr.len() <= 4096,
            "unexpected child output size",
        )?;
        if !output.status.success() {
            return Err(format!(
                "child exited {}; {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        require(output.stderr.is_empty(), "successful child emitted errors")?;
        let receipt: Value =
            serde_json::from_slice(&output.stdout).map_err(|error| error.to_string())?;
        require(
            receipt
                == json!({"privateStationVerified":true,"clipboardCasesPassed":4,"clipboardWaitCasesPassed":4,"cleanupVerified":true}),
            "child did not confirm isolated execution and cleanup",
        )?;
        println!("{receipt}");
        Ok(())
    }

    pub(super) fn child() -> TestResult {
        require(std::env::args().count() == 2, "unexpected child arguments")?;
        let original = native("GetProcessWindowStation(original)", unsafe {
            GetProcessWindowStation()
        })?;
        let original_name = object_name(HANDLE(original.0))?;
        // Assign the initial thread a borrowed desktop before creating another.
        let _original_desktop = native("GetThreadDesktop(original)", unsafe {
            GetThreadDesktop(GetCurrentThreadId())
        })?;

        let mut token = HANDLE::default();
        native("OpenProcessToken", unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
        })?;
        let user = token_user(token);
        let token_closed = native("CloseHandle(token)", unsafe { CloseHandle(token) });
        let user = user?;
        token_closed?;
        let sid = unsafe { (*(user.as_ptr().cast::<TOKEN_USER>())).User.Sid };
        let sid_length = unsafe { GetLengthSid(sid) } as usize;
        require(sid_length > 0, "empty token user SID")?;
        let acl_length =
            size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>() + sid_length;
        let mut acl_storage = vec![0u32; acl_length.div_ceil(size_of::<u32>())];
        let acl = acl_storage.as_mut_ptr().cast::<ACL>();
        native("InitializeAcl", unsafe {
            InitializeAcl(acl, acl_length as u32, ACL_REVISION)
        })?;
        // Exactly one allow ACE: the current token user. No default/NULL DACL.
        native("AddAccessAllowedAce(user)", unsafe {
            AddAccessAllowedAce(acl, ACL_REVISION, GENERIC_ALL.0, sid)
        })?;
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let descriptor_ptr =
            PSECURITY_DESCRIPTOR((&mut descriptor as *mut SECURITY_DESCRIPTOR).cast());
        native("InitializeSecurityDescriptor", unsafe {
            InitializeSecurityDescriptor(descriptor_ptr, 1)
        })?;
        native("SetSecurityDescriptorOwner", unsafe {
            SetSecurityDescriptorOwner(descriptor_ptr, Some(sid), false)
        })?;
        native("SetSecurityDescriptorDacl", unsafe {
            SetSecurityDescriptorDacl(descriptor_ptr, true, Some(acl), false)
        })?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor_ptr.0,
            bInheritHandle: BOOL::from(false),
        };
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos();
        // A unique explicit name permits repeat runs without reusing the
        // logon-session-generated station. CREATE_ONLY still rejects collisions.
        // This requires named-station permission; never elevate or fall back.
        let station_name = format!("wcm-clipboard-{}-{nonce:x}", std::process::id());
        let station_wide = wide(&station_name);
        let station = native(
            "CreateWindowStationW(create-only; permission failure is fatal)",
            unsafe {
                CreateWindowStationW(
                    PCWSTR(station_wide.as_ptr()),
                    CWF_CREATE_ONLY,
                    GENERIC_ALL.0,
                    Some(&attributes),
                )
            },
        )?;
        // Everything after creation remains in this short-lived child. Any error
        // exits without executing clipboard code; there is no interactive fallback.
        let outcome = (|| {
            require(
                object_name(HANDLE(station.0))? == station_name,
                "created station name mismatch",
            )?;
            require(
                !station_name.eq_ignore_ascii_case(&original_name)
                    && !station_name.eq_ignore_ascii_case("WinSta0"),
                "created station must differ from the original and WinSta0",
            )?;
            invisible_station(HANDLE(station.0))?;
            native("SetProcessWindowStation(private)", unsafe {
                SetProcessWindowStation(station)
            })?;
            let bound = native("GetProcessWindowStation(private)", unsafe {
                GetProcessWindowStation()
            })?;
            require(
                object_name(HANDLE(bound.0))? == station_name,
                "process station binding mismatch",
            )?;
            invisible_station(HANDLE(bound.0))?;
            let desktop_name = format!("clipboard-{nonce:x}");
            let desktop_wide = wide(&desktop_name);
            let desktop = native("CreateDesktopW(private)", unsafe {
                CreateDesktopW(
                    PCWSTR(desktop_wide.as_ptr()),
                    PCWSTR::null(),
                    None,
                    DESKTOP_CONTROL_FLAGS(0),
                    GENERIC_ALL.0,
                    Some(&attributes),
                )
            })?;
            // Only this fresh thread attaches. It must exit before desktop close
            // or station restoration; the controller never creates a window.
            let raw = desktop.0 as isize;
            let worker = thread::Builder::new()
                .name("clipboard-private-station".into())
                .spawn(move || {
                    let desktop = windows::Win32::System::StationsAndDesktops::HDESK(raw as *mut _);
                    native("SetThreadDesktop(private)", unsafe {
                        SetThreadDesktop(desktop)
                    })?;
                    let bound = native("GetProcessWindowStation(worker)", unsafe {
                        GetProcessWindowStation()
                    })?;
                    require(
                        object_name(HANDLE(bound.0))? == station_name,
                        "worker station binding mismatch",
                    )?;
                    invisible_station(HANDLE(bound.0))?;
                    let bound_desktop = native("GetThreadDesktop(worker)", unsafe {
                        GetThreadDesktop(GetCurrentThreadId())
                    })?;
                    require(
                        object_name(HANDLE(bound_desktop.0))? == desktop_name,
                        "worker desktop binding mismatch",
                    )?;
                    clipboard_cases()
                });
            let cases = match worker {
                Ok(worker) => worker
                    .join()
                    .map_err(|_| "clipboard worker panicked".to_string())
                    .and_then(|result| result),
                Err(error) => Err(format!("start clipboard worker: {error}")),
            };
            let closed = native("CloseDesktop(private)", unsafe { CloseDesktop(desktop) });
            cases?;
            closed
        })();
        // Cleanup only: no provider call is allowed after the worker joins.
        let restored = native("SetProcessWindowStation(cleanup)", unsafe {
            SetProcessWindowStation(original)
        })
        .and_then(|()| {
            let bound = native("GetProcessWindowStation(cleanup)", unsafe {
                GetProcessWindowStation()
            })?;
            require(
                object_name(HANDLE(bound.0))? == original_name,
                "cleanup station restoration mismatch",
            )
        });
        let closed = native("CloseWindowStation(private)", unsafe {
            CloseWindowStation(station)
        });
        let errors: Vec<String> = [outcome, restored, closed]
            .into_iter()
            .filter_map(Result::err)
            .collect();
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        println!(
            "{}",
            json!({"privateStationVerified":true,"clipboardCasesPassed":4,"clipboardWaitCasesPassed":4,"cleanupVerified":true})
        );
        Ok(())
    }

    fn token_user(token: HANDLE) -> TestResult<Vec<usize>> {
        let mut needed = 0;
        let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
        require(
            needed as usize >= size_of::<TOKEN_USER>() && needed <= 4096,
            "invalid token user length",
        )?;
        let mut buffer = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
        native("GetTokenInformation(TokenUser)", unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
        })?;
        Ok(buffer)
    }

    fn get() -> TestResult<Value> {
        clipboard_get(100, true)
            .map(Value::Object)
            .map_err(|error| format!("clipboard_get: {error:?}"))
    }

    fn sequence(payload: &Value) -> TestResult<u32> {
        payload["clipboard"]["sequenceNumber"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value != 0)
            .ok_or_else(|| "provider did not return a usable clipboard sequence".to_string())
    }

    fn set(text: &str, expected: Option<u32>) -> TestResult<Value> {
        clipboard_set(text, expected)
            .map(Value::Object)
            .map_err(|error| format!("clipboard_set: {error:?}"))
    }

    fn clipboard_cases() -> TestResult {
        let empty = get()?;
        require(
            empty["clipboard"]["textAvailable"] == false,
            "new private clipboard unexpectedly has text",
        )?;
        let initial_sequence = empty["clipboard"]
            .get("sequenceNumber")
            .ok_or_else(|| "initial clipboard sequence metadata is missing".to_string())?;
        require(
            initial_sequence.is_null()
                || initial_sequence
                    .as_u64()
                    .and_then(|value| u32::try_from(value).ok())
                    .is_some_and(|value| value != 0),
            "initial clipboard sequence must be null or a nonzero u32",
        )?;
        set("synthetic A", None)?;
        let first = get()?;
        require(
            first["clipboard"]["text"] == "synthetic A",
            "unconditional clipboard write was not observed",
        )?;
        let before = sequence(&first)?;
        let matched = set("synthetic B", Some(before))?;
        require(
            matched["sequenceMatched"] == true
                && matched["expectedSequenceNumber"] == before
                && matched["observedSequenceNumber"] == before,
            "conditional clipboard receipt mismatch",
        )?;
        let second = get()?;
        require(
            second["clipboard"]["text"] == "synthetic B",
            "conditional clipboard write was not observed",
        )?;
        let stale = sequence(&second)?;
        set("synthetic C", None)?;
        let current = get()?;
        let current_sequence = sequence(&current)?;
        require(
            current_sequence != stale,
            "synthetic replacement did not change the sequence",
        )?;
        let rejected = clipboard_set("must not replace C", Some(stale))
            .err()
            .ok_or_else(|| "stale clipboard write unexpectedly succeeded".to_string())?;
        for key in ["sequenceMatched", "clipboardEmptied", "wroteText"] {
            require(
                rejected.payload.get(key) == Some(&json!(false)),
                "stale write lost non-mutation evidence",
            )?;
        }
        require(
            rejected.payload.get("expectedSequenceNumber") == Some(&json!(stale))
                && rejected.payload.get("observedSequenceNumber") == Some(&json!(current_sequence)),
            "stale write sequence diagnostic mismatch",
        )?;
        let preserved = get()?;
        require(
            preserved["clipboard"]["text"] == "synthetic C"
                && sequence(&preserved)? == current_sequence,
            "stale write changed the private clipboard",
        )?;
        clipboard_wait_cases()
    }

    fn current_sequence() -> TestResult<u32> {
        clipboard_sequence_number().map_err(|error| format!("clipboard_sequence_number: {error:?}"))
    }

    fn clipboard_wait_cases() -> TestResult {
        // This function is reached only on the admitted private station/desktop.
        // A fresh writer thread must prove the same binding before touching data.
        let station = native("GetProcessWindowStation(wait)", unsafe { GetProcessWindowStation() })?;
        let station_name = object_name(HANDLE(station.0))?;
        require(!station_name.eq_ignore_ascii_case("WinSta0"), "wait fixture must not use WinSta0")?;
        invisible_station(HANDLE(station.0))?;
        let desktop = native("GetThreadDesktop(wait)", unsafe { GetThreadDesktop(GetCurrentThreadId()) })?;
        let desktop_name = object_name(HANDLE(desktop.0))?;
        let raw_desktop = desktop.0 as isize;
        let baseline = current_sequence()?;
        let runtime = Runtime::new(RuntimeEnv::from([
            ("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into()),
            ("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into()),
        ]));
        let wait_args = |since| json!({
            "condition":"clipboard_changed","sinceSequenceNumber":since,
            "timeoutMs":1500,"intervalMs":50,"evidenceLevel":"standard"
        });
        let writer = thread::Builder::new().name("clipboard-private-change".into()).spawn(move || -> TestResult {
            let desktop = windows::Win32::System::StationsAndDesktops::HDESK(raw_desktop as *mut _);
            native("SetThreadDesktop(wait writer)", unsafe { SetThreadDesktop(desktop) })?;
            let station = native("GetProcessWindowStation(wait writer)", unsafe { GetProcessWindowStation() })?;
            require(object_name(HANDLE(station.0))? == station_name, "wait writer station mismatch")?;
            invisible_station(HANDLE(station.0))?;
            let desktop = native("GetThreadDesktop(wait writer)", unsafe { GetThreadDesktop(GetCurrentThreadId()) })?;
            require(object_name(HANDLE(desktop.0))? == desktop_name, "wait writer desktop mismatch")?;
            thread::sleep(Duration::from_millis(100));
            set("synthetic wait changed", None)?;
            Ok(())
        }).map_err(|error| format!("start private clipboard writer: {error}"))?;
        let changed = runtime.run_tool("observe.waitFor", &wait_args(baseline));
        // Join before checking the wait outcome, including failure paths.
        writer.join().map_err(|_| "clipboard wait writer panicked".to_string())??;
        let observed = current_sequence()?;
        require(observed != baseline, "private writer did not change clipboard sequence")?;
        require(changed["ok"] == true, "clipboard change wait did not succeed")?;
        let changed_sequence = changed["data"]["observedSequenceNumber"].as_u64()
            .and_then(|sequence| u32::try_from(sequence).ok())
            .filter(|sequence| *sequence != 0 && *sequence != baseline)
            .ok_or_else(|| "clipboard wait did not return a changed nonzero sequence".to_string())?;
        for section in ["data", "evidence"] {
            require(changed[section]["conditionVerified"] == true
                && changed[section]["sinceSequenceNumber"] == baseline
                && changed[section]["observedSequenceNumber"] == changed_sequence,
                "clipboard change wait returned incorrect sequence evidence")?;
        }
        require(changed["evidence"]["dispatched"] == false, "clipboard wait dispatched an action")?;
        let mut unchanged_args = wait_args(observed);
        unchanged_args["timeoutMs"] = json!(120);
        let unchanged = runtime.run_tool("observe.waitFor", &unchanged_args);
        require(unchanged["ok"] == false && unchanged["error"]["code"] == "timeout"
            && unchanged["evidence"]["conditionVerified"] == false
            && unchanged["evidence"]["dispatched"] == false, "unchanged clipboard did not time out without mutation")?;
        require(current_sequence()? == observed, "unchanged wait modified clipboard sequence")?;

        let workflow = json!({"idempotencyKey":"private-clipboard-wait","evidenceLevel":"standard","steps":[
            {"tool":"observe.waitFor","arguments":wait_args(baseline)}
        ]});
        let first = runtime.run_tool("workflow.run", &workflow);
        require(first["ok"] == true && first["evidence"]["stepsRun"] == 1, "clipboard workflow did not execute its wait")?;
        let receipt = &first["evidence"]["stepReceipts"]["0"]["result"]["evidence"];
        require(receipt["conditionVerified"] == true && receipt["observedSequenceNumber"] == observed,
            "clipboard workflow lost wait sequence evidence")?;
        set("synthetic wait later", None)?;
        let later = current_sequence()?;
        require(later != observed, "second private write did not change sequence")?;
        let mut replay_args = workflow.clone();
        replay_args["replayOnly"] = json!(true);
        let replay = runtime.run_tool("workflow.run", &replay_args);
        require(replay["ok"] == true && replay["data"]["replayed"] == true
            && replay["data"]["planId"] == first["data"]["planId"]
            && replay["evidence"]["stepsRun"] == 0
            && replay["evidence"]["dispatched"] == false
            && replay["evidence"].get("stepReceipts").is_none(), "clipboard workflow replay resampled its wait")?;
        let mut fresh_args = workflow;
        fresh_args["idempotencyKey"] = json!("private-clipboard-wait-current");
        let fresh = runtime.run_tool("workflow.run", &fresh_args);
        require(fresh["ok"] == true && fresh["data"]["replayed"] == false
            && fresh["evidence"]["stepsRun"] == 1
            && fresh["evidence"]["stepReceipts"]["0"]["result"]["evidence"]["observedSequenceNumber"] == later,
            "new clipboard workflow key did not observe current sequence")?;
        require(current_sequence()? == later && get()?["clipboard"]["text"] == "synthetic wait later",
            "clipboard wait or replay modified private clipboard contents")?;
        for result in [changed, unchanged, first, replay, fresh] {
            let encoded = serde_json::to_string(&result).map_err(|error| error.to_string())?;
            require(!encoded.contains("synthetic wait") && !encoded.contains("synthetic C"),
                "metadata-only clipboard wait returned synthetic clipboard content")?;
        }
        Ok(())
    }
}
