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
            let metadata = match fs::symlink_metadata(path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            };
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(std::io::Error::other(
                    "unexpected reparse point in browser fixture",
                ));
            }
            if metadata.is_dir() {
                let entries = match fs::read_dir(path) {
                    Ok(entries) => entries,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(error),
                };
                for entry in entries {
                    inspect(&entry?.path())?;
                }
            }
            Ok(())
        }
        // Chrome teardown can leave a short-lived OS file handle after the Job
        // reaches zero processes. Profile entries can also disappear during
        // teardown. Retry only sharing violations or disappearance, with a bound;
        // do not ignore cleanup failure or broaden the deletion scope.
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.root.exists() {
            inspect(&self.root).map_err(|e| e.to_string())?;
            match fs::remove_dir_all(&self.root) {
                Ok(()) => break,
                Err(error) if (error.raw_os_error() == Some(32) || error.kind() == std::io::ErrorKind::NotFound)
                    && Instant::now() < deadline => {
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
        "fixture script failed: {result:?}"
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

#[test]
#[ignore = "requires explicit WCM_TEST_BROWSER executable and an owned headless browser"]
fn dom_read_scroll_real_browser() {
    let executable = PathBuf::from(
        std::env::var_os("WCM_TEST_BROWSER")
            .expect("set WCM_TEST_BROWSER to an absolute Chrome executable"),
    );
    let mut browser = Browser::launch(
        &executable,
        r#"<!doctype html><meta charset="utf-8">
<style>html,body{margin:0;scroll-behavior:auto}#keep{position:fixed;top:0}#outer{margin-top:120px;width:360px;height:180px;overflow:auto}#nested{width:220px;height:100px;overflow:auto}#rtl{width:200px;height:80px;overflow:auto;direction:rtl}#plain{width:200px;height:60px}#hidden{display:none}</style>
<input id="keep"><div id="selected">synthetic-private-selection</div>
<div id="outer" data-scroll><div style="width:650px;height:700px"><div id="nested" data-scroll><div style="width:800px;height:1000px">synthetic-private-nested</div></div></div></div>
<div id="rtl" data-scroll><div style="width:900px;height:40px">synthetic-private-rtl</div></div>
<div id="plain" data-scroll>synthetic-private-plain</div><div id="hidden" data-scroll>synthetic-private-hidden</div>
<div id="editable" contenteditable="true">synthetic-private-editable</div><div id="removed">synthetic-private-removed</div><div style="height:2000px"></div>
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
        "const input=document.querySelector('#keep');input.value='synthetic-private-input';input.focus({preventScroll:true});input.setSelectionRange(2,5);const outer=document.querySelector('#outer');outer.scrollLeft=23;outer.scrollTop=35;window.scrollTo(0,60);true",
    );
    let state = || evaluate(&ws, r#"(() => {const input=document.querySelector('#keep'),s=getSelection();return {active:document.activeElement.id,counts:{...counts},inputSelection:[input.selectionStart,input.selectionEnd,input.selectionDirection],documentSelection:[s.anchorNode?.parentElement?.id,s.anchorOffset,s.focusNode?.parentElement?.id,s.focusOffset,s.toString()],windowScroll:[scrollX,scrollY],elementScroll:[...document.querySelectorAll('[data-scroll]')].map(el=>[el.id,el.scrollLeft,el.scrollTop])}})()"#);
    let runtime = crate::runtime::Runtime::new(RuntimeEnv::from([(
        "WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(),
        ws.clone(),
    )]));
    let resolve = |selector: &str| {
        let result = runtime.run_tool(
            "target.resolve",
            &json!({"kind":"dom","query":{"selector":selector}}),
        );
        assert_eq!(result["ok"], true, "{result:?}");
        result["data"]["targetId"].clone()
    };
    for (selector, left, top) in [
        ("#nested", 0.0, 0.0),
        ("#nested", 71.5, 83.25),
        ("#nested", 1_000_000.0, 1_000_000.0),
        ("#rtl", -63.5, 0.0),
        ("#plain", 0.0, 0.0),
    ] {
        evaluate(&ws, &format!(
            "(() => {{const el=document.querySelector({});el.scrollLeft={left};el.scrollTop={top};return true}})()",
            json!(selector),
        ));
        let before = state();
        let expected = evaluate(&ws, &format!(
            "(() => {{const el=document.querySelector({});return {{scrollLeft:el.scrollLeft,scrollTop:el.scrollTop,scrollWidth:el.scrollWidth,scrollHeight:el.scrollHeight,clientWidth:el.clientWidth,clientHeight:el.clientHeight}}}})()",
            json!(selector),
        ));
        let target_id = resolve(selector);
        let result = runtime.run_tool(
            "target.read",
            &json!({"targetId":target_id,"includeScroll":true,"timeoutMs":2500,"evidenceLevel":"standard"}),
        );
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(result["data"]["scrollObservation"], "observed");
        assert_eq!(result["data"]["scrollReadAttempted"], true);
        let metrics = &result["data"]["scrollValues"][0];
        assert_eq!(result["data"]["scrollValues"].as_array().unwrap().len(), 1);
        assert_eq!(metrics["unit"], "css_px");
        assert_eq!(metrics["scope"], "resolved_element");
        for field in ["scrollLeft", "scrollTop", "scrollWidth", "scrollHeight", "clientWidth", "clientHeight"] {
            assert_eq!(metrics[field], expected[field], "{selector}: {field}");
        }
        if selector == "#rtl" {
            assert!(metrics["scrollLeft"].as_f64().unwrap() < 0.0);
        }
        if selector == "#plain" {
            assert_eq!(metrics["scrollWidth"], metrics["clientWidth"]);
            assert_eq!(metrics["scrollHeight"], metrics["clientHeight"]);
        }
        assert!(result["evidence"].get("scrollValues").is_none());
        assert_eq!(state(), before);
    }
    for (selector, observation, attempted) in [
        ("html", "unsupported_control", false),
        ("body", "unsupported_control", false),
        ("#keep", "unsupported_control", false),
        ("#editable", "unsupported_control", false),
        ("#hidden", "no_layout_box", true),
    ] {
        let before = state();
        let result = runtime.run_tool(
            "target.read",
            &json!({"targetId":resolve(selector),"includeScroll":true,"timeoutMs":2500,"evidenceLevel":"standard"}),
        );
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(result["data"]["scrollObservation"], observation);
        assert_eq!(result["data"]["scrollReadAttempted"], attempted);
        assert!(result["data"].get("scrollValues").is_none());
        assert_eq!(state(), before);
    }
    let removed = resolve("#removed");
    evaluate(&ws, "document.querySelector('#removed').remove();true");
    let before = state();
    let result = runtime.run_tool(
        "target.read",
        &json!({"targetId":removed,"includeScroll":true,"timeoutMs":2500,"evidenceLevel":"standard"}),
    );
    assert_eq!(result["error"]["code"], "stale_target");
    assert!(result["evidence"].get("scrollValues").is_none());
    assert_eq!(state(), before);
    browser.cleanup().unwrap();
    println!(
        "owned-browser-scroll-read={{\"observedCasesPassed\":5,\"unavailableCasesPassed\":5,\"staleCasePassed\":true,\"focusSelectionScrollPreserved\":true,\"jobEmpty\":true,\"profileRemoved\":true}}"
    );
}

#[test]
#[ignore = "requires explicit WCM_TEST_BROWSER executable and an owned headless browser"]
fn dom_enabled_wait_real_browser() {
    let executable = PathBuf::from(std::env::var_os("WCM_TEST_BROWSER")
        .expect("set WCM_TEST_BROWSER to an absolute Chrome executable"));
    let mut browser = Browser::launch(&executable, r#"<!doctype html><meta charset="utf-8">
<input id="keep"><button id="ready">synthetic-private-ready</button><button id="blocked" disabled>blocked</button>
<fieldset disabled><legend><button id="legend">legend exemption</button></legend><button id="inherited">inherited</button></fieldset>
<div id="unknown" role="button" aria-disabled="false">synthetic-private-unknown</div>
<button id="changing" disabled>changing</button><button id="workflow" disabled>workflow</button>
<script>window.counts={click:0,key:0,focus:0,input:0,change:0};for(const [event,key] of [['click','click'],['keydown','key'],['focusin','focus'],['input','input'],['change','change']])document.addEventListener(event,()=>counts[key]++);window.workflowClicks=0;document.querySelector('#workflow').addEventListener('click',()=>workflowClicks++);</script>"#);
    let ws = browser.page_ws(&browser.endpoint());
    let ready = Instant::now() + Duration::from_secs(10);
    while evaluate(&ws, "document.readyState") != "complete" {
        assert!(Instant::now() < ready);
        thread::sleep(Duration::from_millis(25));
    }
    evaluate(&ws, "const input=document.querySelector('#keep');input.value='synthetic-private-input';input.focus();input.setSelectionRange(2,5);true");
    let state = || evaluate(&ws, "(() => {const input=document.querySelector('#keep');return {active:document.activeElement.id,counts:{...counts},selection:[input.selectionStart,input.selectionEnd],workflowClicks,scroll:[scrollX,scrollY]}})()");
    let root = std::env::temp_dir().join(format!("wcm-dom-enabled-workflow-{}", crate::result::trace_id()));
    fs::create_dir(&root).unwrap();
    let runtime = crate::runtime::Runtime::new(RuntimeEnv::from([
        ("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), ws.clone()),
        ("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into()),
        ("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into()),
        ("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string()),
    ]));
    let wait = |selector: &str, enabled: bool, timeout: u64| runtime.run_tool("observe.waitFor", &json!({
        "condition":if enabled {"dom_enabled"} else {"dom_disabled"},"query":{"selector":selector},
        // Stable unknown/missing cases need one complete negative sample, not a final CDP read at the deadline.
        "timeoutMs":timeout,"intervalMs":if timeout == 500 {2000} else {50},"evidenceLevel":"standard"
    }));
    for (selector, enabled, matches) in [("#ready", true, true), ("#blocked", false, true),
        ("#inherited", false, true), ("#legend", true, true),
        ("#unknown", false, false), ("#unknown", true, false),
        ("#missing", false, false), ("#missing", true, false)] {
        let before = state();
        let result = wait(selector, enabled, if matches {2500} else {500});
        assert_eq!(result["ok"], matches, "{selector}: {result:?}");
        assert_eq!(result["evidence"]["conditionVerified"], matches);
        if matches {
            assert_eq!(result["evidence"]["isEnabled"], enabled);
            assert_eq!(result["evidence"]["enabledObservation"], "observed");
        } else {
            assert_eq!(result["error"]["code"], "timeout", "{result:?}");
            assert_eq!(result["evidence"]["isEnabled"], Value::Null);
            assert_eq!(result["evidence"]["enabledObservation"], if selector == "#missing" {"not_found"} else {"not_exposed"});
        }
        for key in ["verified", "dispatched", "captureAttempted", "minimizedWakeAttempted"] {
            assert_eq!(result["evidence"][key], false, "{result:?}");
        }
        assert_eq!(state(), before);
        let encoded = serde_json::to_string(&result).unwrap();
        assert!(!encoded.contains("synthetic-private"));
    }
    for enabled in [true, false] {
        evaluate(&ws, &format!("document.querySelector('#changing').disabled={enabled};setTimeout(()=>document.querySelector('#changing').disabled={},350);true", !enabled));
        let before = state();
        let result = wait("#changing", enabled, 2500);
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(result["evidence"]["isEnabled"], enabled);
        assert!(result["evidence"]["attempts"].as_u64().unwrap() > 1);
        assert_eq!(state(), before);
    }
    let workflow = |key: &str, selector: &str| json!({"idempotencyKey":key,"steps":[
        {"tool":"observe.waitFor","arguments":{"condition":"dom_enabled","query":{"selector":selector},"timeoutMs":2500,"intervalMs":50}},
        {"tool":"automation.step","arguments":{"resolve":{"kind":"dom","query":{"selector":"#workflow"}},"action":{"type":"click"}}}
    ]});
    let before = state();
    evaluate(&ws, "setTimeout(()=>document.querySelector('#workflow').disabled=false,350);true");
    let args = workflow("owned-enabled-then-click", "#workflow");
    let first = runtime.run_tool("workflow.run", &args);
    assert_eq!(first["ok"], true, "{first:?}");
    assert_eq!(first["evidence"]["stepsRun"], 2);
    assert_eq!(evaluate(&ws, "workflowClicks"), 1);
    let mut after = state();
    assert_eq!(after["counts"]["click"].as_u64().unwrap(), before["counts"]["click"].as_u64().unwrap() + 1);
    after["counts"]["click"] = before["counts"]["click"].clone();
    after["workflowClicks"] = before["workflowClicks"].clone();
    assert_eq!(after, before);
    evaluate(&ws, "document.querySelector('#workflow').disabled=true;true");
    let before = state();
    let replay = runtime.run_tool("workflow.run", &args);
    assert_eq!(replay["ok"], true, "{replay:?}");
    assert_eq!(replay["evidence"]["replayed"], true);
    assert_eq!(replay["evidence"]["stepsRun"], 0);
    assert_eq!(state(), before);
    let mut blocked = workflow("owned-unknown-blocks-click", "#unknown");
    blocked["steps"][0]["arguments"]["timeoutMs"] = json!(500);
    let result = runtime.run_tool("workflow.run", &blocked);
    assert_eq!(result["ok"], false, "{result:?}");
    assert_eq!(result["evidence"]["failedStepIndex"], 0);
    assert_eq!(state(), before);
    fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
    fs::remove_dir(&root).unwrap();
    browser.cleanup().unwrap();
    println!("owned-browser-enabled-wait={{\"nativeStatesAndUnknownPassed\":true,\"fieldsetLegendPassed\":true,\"bothTransitionsPassed\":true,\"waitThenClickAndReplayPassed\":true,\"focusSelectionPreserved\":true,\"jobEmpty\":true,\"profileRemoved\":true}}");
}

#[test]
#[ignore = "requires explicit WCM_TEST_BROWSER executable and an owned headless browser"]
fn dom_toggle_state_real_browser() {
    let executable = PathBuf::from(std::env::var_os("WCM_TEST_BROWSER").expect("explicit browser required"));
    let mut browser = Browser::launch(&executable, r#"<!doctype html><meta charset="utf-8">
<input id="keep"><input id="normal" type="checkbox">
<input id="cancel" type="checkbox"><input id="revert" type="checkbox"><input id="replace" type="checkbox">
<input id="disabled" type="checkbox" disabled><input id="mixed" type="checkbox">
<input id="radio" type="radio"><div id="custom" role="checkbox" aria-checked="false"></div>
<fieldset disabled><legend><input id="legend" type="checkbox"></legend><input id="fieldset" type="checkbox"></fieldset>
<div style="height:2000px"></div><script>
window.counts={click:0,input:0,change:0,key:0,focus:0,scroll:0};
for(const event of Object.keys(counts))document.addEventListener(event==='key'?'keydown':event==='focus'?'focusin':event,()=>counts[event]++,true);
document.querySelector('#mixed').indeterminate=true;
document.querySelector('#cancel').addEventListener('click',e=>e.preventDefault());
document.querySelector('#revert').addEventListener('click',e=>e.target.checked=false);
document.querySelector('#replace').addEventListener('click',e=>e.target.replaceWith(e.target.cloneNode()));
</script>"#);
    let ws = browser.page_ws(&browser.endpoint());
    let ready = Instant::now() + Duration::from_secs(10);
    while evaluate(&ws, "document.readyState === 'complete' && Boolean(document.querySelector('#normal')) && typeof window.counts === 'object'") != true {
        assert!(Instant::now() < ready);
        thread::sleep(Duration::from_millis(25));
    }
    evaluate(&ws, "const keep=document.querySelector('#keep');keep.value='synthetic-private-input';keep.focus({preventScroll:true});keep.setSelectionRange(2,5);true");
    let state = || evaluate(&ws, r#"(() => {const keep=document.querySelector('#keep');return {active:document.activeElement.id,selection:[keep.selectionStart,keep.selectionEnd],scroll:[scrollX,scrollY],counts:{...counts}}})()"#);
    let baseline = state();
    let root = std::env::temp_dir().join(format!("wcm-dom-toggle-browser-{}", crate::result::trace_id()));
    fs::create_dir(&root).unwrap();
    let runtime = crate::runtime::Runtime::new(RuntimeEnv::from([
        ("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), ws.clone()),
        ("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into()),
        ("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into()),
        ("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string()),
    ]));
    let resolve = |selector: &str| {
        let result = runtime.run_tool("target.resolve", &json!({"kind":"dom","query":{"selector":selector}}));
        assert_eq!(result["ok"], true, "{result:?}");
        result["data"]["targetId"].clone()
    };
    let toggle = |target: &Value, on: bool| runtime.run_tool("action.interact",
        &json!({"action":"setToggleState","targetId":target,"toggleState":if on {"on"} else {"off"},"executionMode":"semantic"}));
    let normal = resolve("#normal");
    for on in [true, false] {
        let result = toggle(&normal, on);
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(result["evidence"]["dispatched"], true);
        assert_eq!(result["evidence"]["toggleStateVerified"], true);
        let before_noop = state();
        let noop = toggle(&normal, on);
        assert_eq!(noop["ok"], true, "{noop:?}");
        assert_eq!(noop["evidence"]["dispatched"], false);
        assert_eq!(noop["evidence"]["toggleAlreadySatisfied"], true);
        assert_eq!(noop["evidence"]["toggleStateVerified"], false);
        assert_eq!(state(), before_noop);
    }
    assert_eq!(state()["counts"]["click"], 2);
    assert_eq!(state()["counts"]["input"], 2);
    assert_eq!(state()["counts"]["change"], 2);
    for selector in ["#disabled","#fieldset","#mixed","#radio","#custom"] {
        let target = resolve(selector);
        let before = state();
        let result = toggle(&target, true);
        assert_eq!(result["ok"], false, "{selector}: {result:?}");
        assert_eq!(result["evidence"]["dispatched"], false);
        assert_eq!(state(), before);
    }
    assert_eq!(toggle(&resolve("#legend"), true)["evidence"]["toggleStateVerified"], true);
    for selector in ["#cancel","#revert"] {
        let before = state()["counts"]["click"].as_u64().unwrap();
        let result = toggle(&resolve(selector), true);
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(result["evidence"]["toggleSetAcknowledged"], true);
        assert_eq!(result["evidence"]["toggleStateAfter"], "off");
        assert_eq!(result["evidence"]["toggleStateVerified"], false);
        assert_eq!(state()["counts"]["click"], before + 1);
    }
    let replaced = resolve("#replace");
    let workflow = json!({"idempotencyKey":"owned-browser-toggle","steps":[
        {"tool":"action.interact","arguments":{"action":"setToggleState","targetId":replaced,"toggleState":"on"}}
    ]});
    let result = runtime.run_tool("workflow.run", &workflow);
    assert_eq!(result["ok"], false, "{result:?}");
    assert_eq!(result["evidence"]["idempotencyKeyConsumed"], true);
    let before_retry = state();
    let retry = runtime.run_tool("workflow.run", &workflow);
    assert_eq!(retry["evidence"]["degradedReason"], "prior_workflow_side_effect");
    assert_eq!(state(), before_retry);
    let mut workflow = json!({"idempotencyKey":"owned-browser-toggle-success","steps":[
        {"tool":"action.interact","arguments":{"action":"setToggleState","targetId":normal,"toggleState":"on"}}
    ]});
    assert_eq!(runtime.run_tool("workflow.run", &workflow)["ok"], true);
    let before_replay = state();
    workflow["replayOnly"] = json!(true);
    assert_eq!(runtime.run_tool("workflow.run", &workflow)["evidence"]["replayed"], true);
    assert_eq!(state(), before_replay);
    let after = state();
    for key in ["active","selection","scroll"] { assert_eq!(after[key], baseline[key]); }
    for key in ["key","focus","scroll"] { assert_eq!(after["counts"][key], baseline["counts"][key]); }
    fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
    fs::remove_dir(&root).unwrap();
    browser.cleanup().unwrap();
    println!("owned-browser-toggle={{\"binaryTransitionsAndNoopPassed\":true,\"nativeBoundaryPassed\":true,\"cancelRevertReplacePassed\":true,\"workflowReplayPassed\":true,\"focusSelectionScrollPreserved\":true,\"jobEmpty\":true,\"profileRemoved\":true}}");
}

#[test]
#[ignore = "requires explicit WCM_TEST_BROWSER executable and an owned headless browser"]
fn dom_set_expansion_real_browser() {
    let executable = PathBuf::from(std::env::var_os("WCM_TEST_BROWSER").expect("explicit browser required"));
    let mut browser = Browser::launch(&executable, r#"<!doctype html><meta charset="utf-8">
<style>html,body{margin:0;scroll-behavior:auto}#keep{position:fixed;top:0}details{position:absolute;top:180px}#scroller{margin-top:70px;width:160px;height:70px;overflow:auto}</style>
<input id="keep"><div id="scroller"><div style="width:700px;height:500px">synthetic-private-scroll</div></div>
<details id="normal" aria-expanded="false"><summary id="summary">synthetic-private-summary</summary><p>synthetic-private-panel</p></details>
<details id="group-first" name="owned-group" open><summary>synthetic-private-first</summary></details>
<details id="group-second" name="owned-group"><summary>synthetic-private-second</summary></details>
<div id="aria-only" role="treeitem" aria-expanded="false">synthetic-private-aria</div>
<div style="height:2000px"></div><script>
window.counts={click:0,key:0,focus:0,scroll:0,input:0,change:0};window.openWrites={};
for(const [event,key] of [['click','click'],['keydown','key'],['focusin','focus'],['scroll','scroll'],['input','input'],['change','change']])document.addEventListener(event,()=>counts[key]++,true);
new MutationObserver(records=>{for(const record of records){const id=record.target.id;openWrites[id]=(openWrites[id]||0)+1}}).observe(document,{subtree:true,attributes:true,attributeFilter:['open']});
</script>"#);
    let ws = browser.page_ws(&browser.endpoint());
    let ready = Instant::now() + Duration::from_secs(10);
    while evaluate(&ws, "document.readyState === 'complete' && typeof window.openWrites === 'object'") != true {
        assert!(Instant::now() < ready);
        thread::sleep(Duration::from_millis(25));
    }
    evaluate(&ws, "const keep=document.querySelector('#keep');keep.value='synthetic-private-input';keep.focus({preventScroll:true});keep.setSelectionRange(2,5);const scroller=document.querySelector('#scroller');scroller.scrollLeft=29;scroller.scrollTop=47;window.scrollTo(0,60);true");
    let settle = || {
        let result = ws_cdp_call(&ws, "Runtime.evaluate",
            json!({"expression":"new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve(true))))",
                "returnByValue":true,"awaitPromise":true})).unwrap();
        assert!(result.get("exceptionDetails").is_none(), "fixture settle failed");
        assert_eq!(result["result"]["value"], true);
    };
    let state = || evaluate(&ws, r#"(() => {const keep=document.querySelector('#keep'),s=getSelection(),scroller=document.querySelector('#scroller');return {active:document.activeElement.id,selection:[keep.selectionStart,keep.selectionEnd,keep.selectionDirection],documentSelection:[s.anchorNode?.parentElement?.id,s.anchorOffset,s.focusNode?.parentElement?.id,s.focusOffset,s.toString()],windowScroll:[scrollX,scrollY],elementScroll:[scroller.scrollLeft,scroller.scrollTop],counts:{...counts},openWrites:{...openWrites},details:[...document.querySelectorAll('details')].map(el=>[el.id,el.open]),aria:[...document.querySelectorAll('[aria-expanded]')].map(el=>[el.id,el.getAttribute('aria-expanded')])}})()"#);
    settle();
    let baseline = state();
    assert_eq!(baseline["active"], "keep");
    assert_eq!(baseline["windowScroll"], json!([0,60]));
    assert_eq!(baseline["elementScroll"], json!([29,47]));
    let root = std::env::temp_dir().join(format!("wcm-dom-expansion-browser-{}", crate::result::trace_id()));
    fs::create_dir(&root).unwrap();
    let runtime = crate::runtime::Runtime::new(RuntimeEnv::from([
        ("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), ws.clone()),
        ("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into()),
        ("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into()),
        ("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string()),
    ]));
    let resolve = |selector: &str| {
        let result = runtime.run_tool("target.resolve", &json!({"kind":"dom","query":{"selector":selector}}));
        assert_eq!(result["ok"], true, "{result:?}");
        result["data"]["targetId"].clone()
    };
    let set_expansion = |target: &Value, expanded: bool| runtime.run_tool("action.interact",
        &json!({"action":if expanded {"expand"} else {"collapse"},"targetId":target,"executionMode":"semantic"}));
    let normal = resolve("#normal");
    for expanded in [true, false] {
        let expected = if expanded { "expanded" } else { "collapsed" };
        let result = set_expansion(&normal, expanded);
        assert_eq!(result["ok"], true, "{result:?}");
        for key in ["dispatched","expansionSetAcknowledged","expansionChangeObserved","expansionVerified"] {
            assert_eq!(result["evidence"][key], true, "{key}: {result:?}");
        }
        assert_eq!(result["evidence"]["verified"], false);
        assert_eq!(result["evidence"]["expansionStateAfter"], expected);
        assert_eq!(result["evidence"]["expectedExpansionState"], expected);
        assert_eq!(evaluate(&ws, "document.querySelector('#normal').open"), expanded);
        settle();
        let before_noop = state();
        let noop = set_expansion(&normal, expanded);
        assert_eq!(noop["ok"], true, "{noop:?}");
        assert_eq!(noop["evidence"]["dispatched"], false);
        assert_eq!(noop["evidence"]["expansionAlreadySatisfied"], true);
        assert_eq!(noop["evidence"]["expansionSetAcknowledged"], false);
        assert_eq!(noop["evidence"]["expansionVerified"], false);
        settle();
        assert_eq!(state(), before_noop);
    }
    assert_eq!(state()["openWrites"]["normal"], 2);
    for selector in ["#aria-only","#summary"] {
        let target = resolve(selector);
        let before = state();
        let rejected = set_expansion(&target, true);
        assert_eq!(rejected["ok"], false, "{selector}: {rejected:?}");
        assert_eq!(rejected["evidence"]["dispatched"], false);
        settle();
        assert_eq!(state(), before);
    }
    // Native named groups intentionally close their open peer without clicking.
    let group = set_expansion(&resolve("#group-second"), true);
    assert_eq!(group["ok"], true, "{group:?}");
    assert_eq!(group["evidence"]["expansionVerified"], true);
    settle();
    assert_eq!(evaluate(&ws, "[document.querySelector('#group-first').open,document.querySelector('#group-second').open]"), json!([false,true]));
    assert_eq!(state()["openWrites"]["group-first"], 1);
    assert_eq!(state()["openWrites"]["group-second"], 1);
    let mut workflow = json!({"idempotencyKey":"owned-browser-expansion-success","steps":[
        {"tool":"action.interact","arguments":{"action":"expand","targetId":normal}}
    ]});
    let result = runtime.run_tool("workflow.run", &workflow);
    assert_eq!(result["ok"], true, "{result:?}");
    settle();
    assert_eq!(state()["openWrites"]["normal"], 3);
    // A cached replay must not restore state changed after the completed run.
    evaluate(&ws, "document.querySelector('#normal').open=false;true");
    settle();
    let before_replay = state();
    workflow["replayOnly"] = json!(true);
    let replay = runtime.run_tool("workflow.run", &workflow);
    assert_eq!(replay["ok"], true, "{replay:?}");
    assert_eq!(replay["evidence"]["replayed"], true);
    assert_eq!(replay["evidence"]["stepsRun"], 0);
    settle();
    assert_eq!(state(), before_replay);
    let after = state();
    for key in ["active","selection","documentSelection","windowScroll","elementScroll","counts","aria"] {
        assert_eq!(after[key], baseline[key], "unexpected {key} side effect");
    }
    fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
    fs::remove_dir(&root).unwrap();
    browser.cleanup().unwrap();
    println!("owned-browser-expansion={{\"nativeTransitionsAndNoopPassed\":true,\"ariaOnlyAndSummaryRejected\":true,\"namedGroupPeerCollapsePassed\":true,\"workflowReplayPassed\":true,\"focusSelectionScrollAndNoClicksPassed\":true,\"jobEmpty\":true,\"profileRemoved\":true}}");
}

#[test]
#[ignore = "requires explicit WCM_TEST_BROWSER executable and an owned headless browser"]
fn dom_read_expansion_state_real_browser() {
    let executable = PathBuf::from(
        std::env::var_os("WCM_TEST_BROWSER")
            .expect("set WCM_TEST_BROWSER to an absolute Chrome executable"),
    );
    let mut browser = Browser::launch(
        &executable,
        r#"<!doctype html><meta charset="utf-8">
<style>html,body{margin:0;scroll-behavior:auto}#keep{position:fixed;top:0}#scrollable{margin-top:80px;width:240px;height:80px;overflow:auto}</style>
<input id="keep"><div id="selected">synthetic-private-selection</div>
<div id="scrollable"><div style="width:700px;height:500px">synthetic-private-scroll</div></div>
<details id="native-closed" aria-expanded="true"><summary>synthetic-private-closed</summary><p>synthetic-private-panel</p></details>
<details id="native-open" open="false" aria-expanded="false"><summary>synthetic-private-open</summary><p>synthetic-private-panel</p></details>
<button id="aria-true" aria-expanded="true">synthetic-private-button</button>
<div id="aria-false" role="treeitem" aria-expanded="false"><div style="display:block">synthetic-private-visible-child</div></div>
<div id="aria-empty" aria-expanded=""></div><div id="aria-upper" aria-expanded="TRUE"></div>
<div id="aria-spaces" aria-expanded=" true "></div><div id="aria-mixed" aria-expanded="mixed"></div>
<div id="aria-missing"></div><svg id="non-html" aria-expanded="true"></svg>
<div id="removed" aria-expanded="true"></div><div style="height:2000px"></div>
<script>window.counts={click:0,key:0,focus:0,input:0,change:0,toggle:0,scroll:0};for(const [event,key] of [['click','click'],['keydown','key'],['focusin','focus'],['input','input'],['change','change'],['toggle','toggle'],['scroll','scroll']])document.addEventListener(event,()=>counts[key]++,true);</script>"#,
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
        "const selection=getSelection(),range=document.createRange();range.selectNodeContents(document.querySelector('#selected'));selection.removeAllRanges();selection.addRange(range);const input=document.querySelector('#keep');input.value='synthetic-private-input';input.focus({preventScroll:true});input.setSelectionRange(2,5);const scrollable=document.querySelector('#scrollable');scrollable.scrollLeft=29;scrollable.scrollTop=47;window.scrollTo(0,60);true",
    );
    // Explicit fixture mutations can queue toggle/scroll events. Observe them
    // before the baseline and after each read instead of resetting counters.
    let settle = || {
        let result = ws_cdp_call(
            &ws,
            "Runtime.evaluate",
            json!({"expression":"new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve(true))))",
                "returnByValue":true,"awaitPromise":true}),
        ).unwrap();
        assert!(result.get("exceptionDetails").is_none(), "fixture settle failed");
        assert_eq!(result["result"]["value"], true);
    };
    let state = || evaluate(&ws, r#"(() => {const input=document.querySelector('#keep'),s=getSelection(),scrollable=document.querySelector('#scrollable');return {active:document.activeElement.id,counts:{...counts},inputSelection:[input.selectionStart,input.selectionEnd,input.selectionDirection],documentSelection:[s.anchorNode?.parentElement?.id,s.anchorOffset,s.focusNode?.parentElement?.id,s.focusOffset,s.toString()],windowScroll:[scrollX,scrollY],elementScroll:[scrollable.scrollLeft,scrollable.scrollTop],details:[...document.querySelectorAll('details')].map(el=>[el.id,el.open,el.getAttribute('aria-expanded')]),aria:[...document.querySelectorAll('[aria-expanded]')].map(el=>[el.id,el.getAttribute('aria-expanded')])}})()"#);
    settle();
    let fixture_state = state();
    assert_eq!(fixture_state["active"], "keep");
    assert_eq!(fixture_state["inputSelection"][0], 2);
    assert_eq!(fixture_state["inputSelection"][1], 5);
    assert_eq!(fixture_state["windowScroll"], json!([0, 60]));
    assert_eq!(fixture_state["elementScroll"], json!([29, 47]));
    let runtime = crate::runtime::Runtime::new(RuntimeEnv::from([
        ("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), ws.clone()),
        ("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into()),
    ]));
    let resolve = |selector: &str| {
        let result = runtime.run_tool(
            "target.resolve",
            &json!({"kind":"dom","query":{"selector":selector}}),
        );
        assert_eq!(result["ok"], true, "{result:?}");
        result["data"]["targetId"].clone()
    };
    let read = |target_id: &Value, expected: Value| {
        settle();
        let before = state();
        let result = runtime.run_tool(
            "target.read",
            &json!({"targetId":target_id,"timeoutMs":2500,"evidenceLevel":"standard"}),
        );
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(result["data"]["expansionState"], expected, "{result:?}");
        assert_eq!(result["data"]["dispatched"], false);
        assert_eq!(result["data"]["verified"], false);
        settle();
        assert_eq!(state(), before);
    };
    for (selector, expected) in [
        ("#native-closed", Some("collapsed")),
        ("#native-open", Some("expanded")),
        ("#aria-true", Some("expanded")),
        ("#aria-false", Some("collapsed")),
        ("#aria-empty", None), ("#aria-upper", None),
        ("#aria-spaces", None), ("#aria-mixed", None),
        ("#aria-missing", None), ("#non-html", None),
    ] {
        read(&resolve(selector), json!(expected));
    }
    // Waits use the same normalized state without resolving or caching a target.
    let wait = |selector: &str, expected: &str, timeout: u64| runtime.run_tool(
        "observe.waitFor", &json!({"condition":"dom_expansion_state",
            "expectedExpansionState":expected,"query":{"selector":selector},
            "timeoutMs":timeout,"intervalMs":50}),
    );
    for (selector, expected, matches) in [
        ("#native-closed", "collapsed", true), ("#native-open", "expanded", true),
        ("#aria-true", "expanded", true), ("#aria-false", "collapsed", true),
        ("#aria-missing", "collapsed", false), ("#aria-upper", "expanded", false),
        ("#non-html", "expanded", false), ("#not-present", "collapsed", false),
    ] {
        settle();
        let before = state();
        let result = wait(selector, expected, if matches {2500} else {500});
        assert_eq!(result["ok"], matches, "{result:?}");
        assert_eq!(result["evidence"]["conditionVerified"], matches);
        if matches { assert_eq!(result["evidence"]["expansionState"], expected); }
        else {
            assert_eq!(result["error"]["code"], "timeout");
            assert_eq!(result["evidence"]["expansionState"], Value::Null);
        }
        for key in ["verified","dispatched","captureAttempted","minimizedWakeAttempted"] {
            assert_eq!(result["evidence"][key], false, "{result:?}");
        }
        settle();
        assert_eq!(state(), before);
    }
    for (selector, prepare, change, expected) in [
        ("#native-closed", "document.querySelector('#native-closed').open=false",
            "document.querySelector('#native-closed').open=true", "expanded"),
        ("#native-open", "document.querySelector('#native-open').open=true",
            "document.querySelector('#native-open').open=false", "collapsed"),
        ("#aria-true", "document.querySelector('#aria-true').setAttribute('aria-expanded','invalid')",
            "document.querySelector('#aria-true').setAttribute('aria-expanded','true')", "expanded"),
        ("#aria-false", "document.querySelector('#aria-false').setAttribute('aria-expanded','true')",
            "document.querySelector('#aria-false').outerHTML='<div id=aria-false aria-expanded=false></div>'", "collapsed"),
    ] {
        evaluate(&ws, &format!("{prepare};true"));
        settle();
        let mut before = state();
        evaluate(&ws, &format!("setTimeout(()=>{{{change};}},300);true"));
        let result = wait(selector, expected, 2500);
        assert_eq!(result["ok"], true, "{result:?}");
        assert!(result["evidence"]["attempts"].as_u64().unwrap() > 1, "{result:?}");
        assert_eq!(result["evidence"]["expansionState"], expected);
        settle();
        let mut after = state();
        // Only fixture-scheduled state mutations and native toggle events may change.
        for sample in [&mut before, &mut after] {
            sample.as_object_mut().unwrap().remove("details");
            sample.as_object_mut().unwrap().remove("aria");
            sample["counts"].as_object_mut().unwrap().remove("toggle");
        }
        assert_eq!(after, before);
    }
    let details = resolve("#native-closed");
    for (open, expected) in [(true, "expanded"), (false, "collapsed")] {
        evaluate(&ws, &format!("document.querySelector('#native-closed').open={open};true"));
        read(&details, json!(expected));
    }
    let aria = resolve("#aria-true");
    for (value, expected) in [(Some("false"), Some("collapsed")),
        (Some("invalid"), None), (None, None), (Some("true"), Some("expanded"))] {
        evaluate(&ws, &match value {
            Some(value) => format!("document.querySelector('#aria-true').setAttribute('aria-expanded',{});true", json!(value)),
            None => "document.querySelector('#aria-true').removeAttribute('aria-expanded');true".into(),
        });
        read(&aria, json!(expected));
    }
    let removed = resolve("#removed");
    evaluate(&ws, "document.querySelector('#removed').remove();true");
    settle();
    let before = state();
    let result = runtime.run_tool(
        "target.read",
        &json!({"targetId":removed,"timeoutMs":2500,"evidenceLevel":"standard"}),
    );
    assert_eq!(result["error"]["code"], "stale_target");
    for section in ["data", "evidence"] {
        assert!(result.get(section).and_then(|section| section.get("expansionState")).is_none());
    }
    settle();
    assert_eq!(state(), before);
    browser.cleanup().unwrap();
    println!(
        "owned-browser-expansion-read={{\"initialCasesPassed\":10,\"liveChangesPassed\":6,\"waitCasesPassed\":8,\"liveWaitTransitionsPassed\":4,\"staleCasePassed\":true,\"focusSelectionScrollEventsPreserved\":true,\"jobEmpty\":true,\"profileRemoved\":true}}"
    );
}
