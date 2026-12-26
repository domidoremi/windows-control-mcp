//! Windows 11 virtual-desktop metadata and unvalidated routing hints:
//! - Virtual Desktop query and migration via `IVirtualDesktopManager`
//! - UI framework classification (Win32, WPF, WinUI 3, UWP, Electron/Chromium, WebView2, Qt, DirectX)
//! - Owned desktop lifecycles and bounded native-worker control are implemented separately

use serde_json::{Value, json};

use crate::types::JsonObject;

/// Classified UI rendering/control framework for a Windows top-level window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiFramework {
    Win32Native,
    Wpf,
    WinUI3,
    Uwp,
    ElectronChromium,
    WebView2,
    Qt,
    DirectXGame,
}

impl UiFramework {
    pub const ALL: [UiFramework; 8] = [
        Self::Win32Native,
        Self::Wpf,
        Self::WinUI3,
        Self::Uwp,
        Self::ElectronChromium,
        Self::WebView2,
        Self::Qt,
        Self::DirectXGame,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Win32Native => "win32",
            Self::Wpf => "wpf",
            Self::WinUI3 => "winui3",
            Self::Uwp => "uwp",
            Self::ElectronChromium => "electron-chromium",
            Self::WebView2 => "webview2",
            Self::Qt => "qt",
            Self::DirectXGame => "directx-game",
        }
    }
}

/// Classify a window's UI framework from its Win32 class name and process executable name.
pub fn classify_ui_framework(class_name: &str, process_name: &str) -> UiFramework {
    let cls = class_name.trim();
    let cls_lower = cls.to_ascii_lowercase();
    let proc_lower = process_name.trim().to_ascii_lowercase();

    if cls_lower.contains("webview2")
        || cls_lower == "chrome_renderwidgethosthwnd"
        || proc_lower.contains("msedgewebview2")
    {
        return UiFramework::WebView2;
    }

    if cls_lower.starts_with("chrome_widgetwin_")
        || matches!(
            proc_lower.as_str(),
            "chrome.exe"
                | "msedge.exe"
                | "brave.exe"
                | "vivaldi.exe"
                | "opera.exe"
                | "code.exe"
                | "code - insiders.exe"
                | "cursor.exe"
                | "electron.exe"
                | "discord.exe"
                | "slack.exe"
                | "notion.exe"
                | "obsidian.exe"
                | "spotify.exe"
        )
    {
        return UiFramework::ElectronChromium;
    }

    if cls_lower == "winuidesktopwin32windowclass"
        || cls_lower.contains("microsoft.ui.content")
        || cls_lower.contains("desktopchildsitebridge")
    {
        return UiFramework::WinUI3;
    }

    if cls_lower == "applicationframewindow" || cls_lower == "windows.ui.core.corewindow" {
        return UiFramework::Uwp;
    }

    if cls_lower.starts_with("hwndwrapper[") {
        return UiFramework::Wpf;
    }

    if cls_lower.starts_with("qt5qwindow")
        || cls_lower.starts_with("qt6qwindow")
        || cls_lower.starts_with("qwidget")
    {
        return UiFramework::Qt;
    }

    if cls_lower == "unitywndclass"
        || cls_lower == "unrealwindow"
        || cls_lower == "sdl_app"
        || cls_lower.starts_with("glfw")
        || cls_lower == "riotwindowclass"
        || cls_lower.contains("d3d")
    {
        return UiFramework::DirectXGame;
    }

    UiFramework::Win32Native
}

/// Return routing candidates, not application-specific compatibility measurements.
pub fn framework_capabilities(framework: UiFramework) -> JsonObject {
    let (routes, cdp_candidate, notes) = match framework {
        UiFramework::Win32Native => (
            vec!["uia", "application-api", "bg-win32-message"],
            false,
            "Inspect UIA patterns; message acceptance must be validated per application and operation.",
        ),
        UiFramework::Wpf => (
            vec!["uia", "application-api", "bg-win32-message"],
            false,
            "Inspect AutomationPeers and rendering behavior; framework classification does not validate capture or input.",
        ),
        UiFramework::WinUI3 => (
            vec!["uia", "application-api", "bg-win32-message"],
            false,
            "Query exposed UIA patterns and validate target-window WGC capture.",
        ),
        UiFramework::Uwp => (
            vec!["uia", "application-api"],
            false,
            "Report suspension or missing frames; do not assume a minimized application continues rendering.",
        ),
        UiFramework::ElectronChromium => (
            vec!["cdp-dom", "uia", "application-api", "bg-win32-message"],
            true,
            "CDP requires an exposed loopback endpoint and a selected page; neither CDP availability nor message acceptance follows from the class name.",
        ),
        UiFramework::WebView2 => (
            vec!["cdp-dom", "uia", "application-api", "bg-win32-message"],
            true,
            "Attach only to an exposed loopback CDP endpoint; inspect the host's UIA support independently.",
        ),
        UiFramework::Qt => (
            vec!["uia", "application-api", "bg-win32-message"],
            false,
            "Inspect the accessibility bridge and validate individual widget actions.",
        ),
        UiFramework::DirectXGame => (
            vec!["application-api", "isolated-session"],
            false,
            "Validate capture and input separately. Explicitly gated owned desktop workers provide compatibility-dependent target capture and UIA operations, not a general RawInput-compatible private input route.",
        ),
    };

    let mut obj = JsonObject::new();
    obj.insert("framework".to_string(), json!(framework.as_str()));
    obj.insert("classificationMethod".to_string(), json!("class-and-process-name-heuristic"));
    obj.insert("validationStatus".to_string(), json!("unvalidated"));
    obj.insert("backgroundCapturePrimary".to_string(), json!("wgc-d3d11"));
    obj.insert("printWindowFallback".to_string(), json!("application-dependent-unvalidated"));
    obj.insert("recommendedControlRoutes".to_string(), json!(routes));
    obj.insert("recommendedObservationRoutes".to_string(), json!(["wgc-d3d11", "ocr-visual", "image-template"]));
    obj.insert("uiaSupport".to_string(), json!("requires-pattern-query"));
    obj.insert("bgMessageInputReliability".to_string(), json!("unvalidated"));
    obj.insert("cdpAttachSupported".to_string(), Value::Null);
    obj.insert("cdpAttachCandidate".to_string(), json!(cdp_candidate));
    obj.insert("virtualDesktopIsolation".to_string(), json!("membership-query-and-move-only"));
    obj.insert("isolatedExecutionPlane".to_string(), json!("owned-desktop-processes-and-bounded-native-worker"));
    obj.insert("isolatedProcessTool".to_string(), json!("isolation.session"));
    obj.insert("isolatedProcessEnableEnv".to_string(), json!("WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION"));
    obj.insert("isolatedInteraction".to_string(), json!("explicit-worker-uia-only-requires-application-validation"));
    obj.insert("isolatedCapture".to_string(), json!("explicit-worker-target-capture-requires-application-validation"));
    obj.insert("isolatedSystemInput".to_string(), json!("not_implemented"));
    obj.insert("isolatedSecurityBoundary".to_string(), json!(false));
    obj.insert("windowStateSupport".to_string(), json!({
        "occludedCapture": "requires-target-window-capture-validation",
        "minimizedCapture": "requires-explicit-background-wake-and-new-frame-validation",
        "messageInput": "requires-application-operation-validation"
    }));
    obj.insert("notes".to_string(), json!(notes));
    obj
}

/// Complete Windows 11 background-control capability matrix across all classified UI frameworks.
pub fn full_capability_matrix() -> JsonObject {
    let mut matrix = JsonObject::new();
    for fw in UiFramework::ALL {
        matrix.insert(
            fw.as_str().to_string(),
            Value::Object(framework_capabilities(fw)),
        );
    }
    matrix
}

/// Virtual Desktop membership metadata for a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDesktopInfo {
    pub on_current_desktop: Option<bool>,
    pub desktop_id: Option<String>,
    pub query_errors: Vec<JsonObject>,
}

impl VirtualDesktopInfo {
    #[cfg(any(windows, test))]
    fn from_query_results(
        membership: Result<bool, JsonObject>, desktop_id: Result<Option<String>, JsonObject>,
    ) -> Self {
        let mut query_errors = Vec::new();
        let on_current_desktop = match membership {
            Ok(value) => Some(value),
            Err(error) => { query_errors.push(error); None }
        };
        let desktop_id = match desktop_id {
            Ok(value) => value,
            Err(error) => { query_errors.push(error); None }
        };
        Self { on_current_desktop, desktop_id, query_errors }
    }

    pub fn to_json(&self) -> JsonObject {
        let mut obj = JsonObject::new();
        obj.insert(
            "onCurrentDesktop".to_string(),
            json!(self.on_current_desktop),
        );
        obj.insert("desktopId".to_string(), json!(self.desktop_id));
        obj.insert("queryComplete".to_string(), json!(self.query_errors.is_empty()));
        obj.insert("queryErrors".to_string(), json!(self.query_errors));
        if !self.query_errors.is_empty() {
            // Summary shaping drops object arrays. Keep bounded query diagnostics
            // addressable without requiring the full data payload.
            let details: JsonObject = self.query_errors.iter().enumerate()
                .map(|(index, error)| (index.to_string(), Value::Object(error.clone()))).collect();
            obj.insert("queryErrorDetails".to_string(), Value::Object(details));
        }
        obj.insert("verified".to_string(), json!(false));
        obj
    }
}

pub type DesktopIdParts = (u32, u16, u16, [u8; 8]);

/// Parse 8-4-4-4-12 hexadecimal digits with one optional pair of braces.
pub fn parse_uuid_parts(raw: &str) -> Option<DesktopIdParts> {
    let trimmed = raw.trim();
    let cleaned = match trimmed.strip_prefix('{') {
        Some(inner) => inner.strip_suffix('}')?,
        None => trimmed,
    };
    if cleaned.len() != 36 {
        return None;
    }
    let parts: Vec<&str> = cleaned.split('-').collect();
    // from_str_radix also accepts a leading '+', which is not part of a GUID.
    if parts.len() != 5 || parts.iter().zip([8, 4, 4, 4, 12])
        .any(|(part, len)| part.len() != len || !part.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let tail_hex = format!("{}{}", parts[3], parts[4]);
    let mut d4 = [0u8; 8];
    for (idx, slot) in d4.iter_mut().enumerate() {
        let byte_str = tail_hex.get(idx * 2..idx * 2 + 2)?;
        *slot = u8::from_str_radix(byte_str, 16).ok()?;
    }
    Some((d1, d2, d3, d4))
}

/// Format GUID parts as a canonical lowercase UUID string.
pub fn format_uuid_parts(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> String {
    format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]
    )
}

#[cfg(any(windows, test))]
fn observe_desktop_move(
    desktop_id: &str,
    progress: &mut super::action_evidence::DispatchProgress,
    mut query: impl FnMut() -> VirtualDesktopInfo,
    move_window: impl FnOnce() -> Result<(), super::ProviderError>,
) -> Result<JsonObject, super::ProviderError> {
    let before = query();
    let no_op = before.desktop_id.as_deref() == Some(desktop_id);
    let dispatch_result = if no_op {
        Ok(())
    } else {
        progress.call("IVirtualDesktopManager::MoveWindowToDesktop", true, move_window)
    };
    // A failed API call can still leave changed state. Read back exactly once,
    // without retrying the move or switching the user's current desktop.
    let after = query();
    let desktop_changed = before.desktop_id.as_ref().zip(after.desktop_id.as_ref())
        .map(|(before, after)| before != after);
    let expected_desktop = after.desktop_id.as_deref().map(|actual| actual == desktop_id);
    let mut data = JsonObject::new();
    data.insert("desktopId".to_string(), json!(desktop_id));
    data.insert("desktopChanged".to_string(), json!(desktop_changed));
    data.insert("moved".to_string(), json!(desktop_changed));
    data.insert("expectedDesktopObserved".to_string(), json!(expected_desktop));
    data.insert("virtualDesktopBefore".to_string(), json!(before.to_json()));
    data.insert("virtualDesktop".to_string(), json!(after.to_json()));
    data.insert("noOp".to_string(), json!(no_op));
    if no_op {
        data.insert("noOpReason".to_string(), json!("already_on_requested_desktop"));
    }
    match dispatch_result {
        Ok(()) => Ok(data),
        Err(mut err) => {
            err.payload.extend(data);
            Err(err)
        }
    }
}

/// Finalize only the requested desktop-ID check, after dispatch/session evidence
/// has been attached. Generic action acknowledgements remain unverified.
#[cfg(any(windows, test))]
pub(crate) fn finish_desktop_move(
    mut result: Result<JsonObject, super::ProviderError>,
) -> Result<JsonObject, super::ProviderError> {
    let payload = match &mut result {
        Ok(data) => data,
        Err(err) => &mut err.payload,
    };
    for field in ["moved", "desktopChanged", "expectedDesktopObserved", "virtualDesktopBefore", "virtualDesktop"] {
        payload.entry(field.to_string()).or_insert(Value::Null);
    }
    payload.entry("noOp".to_string()).or_insert(json!(false));
    let expected = payload.get("expectedDesktopObserved").and_then(Value::as_bool);
    payload.insert("verified".to_string(), json!(expected == Some(true)));
    if result.is_err() || expected == Some(true) {
        return result;
    }
    let (code, reason, message) = if expected == Some(false) {
        ("verification_failed", "requested_desktop_not_observed",
            "The requested virtual desktop ID was not observed after the operation.")
    } else {
        ("provider_unavailable", "virtual_desktop_readback_unavailable",
            "The target window's virtual desktop ID could not be read after the operation.")
    };
    let Ok(mut payload) = result else { return result };
    payload.insert("ok".to_string(), json!(false));
    payload.insert("code".to_string(), json!(code));
    payload.insert("message".to_string(), json!(message));
    payload.insert("degradedReason".to_string(), json!(reason));
    Err(super::ProviderError::new(code, message, payload))
}

#[cfg(windows)]
mod win_vd {
    use windows::Win32::Foundation::{E_ACCESSDENIED, E_INVALIDARG, HWND, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
    use windows::core::GUID;

    use super::*;
    use crate::providers::ProviderError;

    struct ComScope {
        should_uninit: bool,
    }

    impl ComScope {
        fn enter() -> Result<Self, ProviderError> {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr.is_ok() {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(desktop_error("CoInitializeEx", windows::core::Error::from_hresult(hr), "provider_unavailable"))
            }
        }
    }

    impl Drop for ComScope {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn create_vdm() -> Result<(ComScope, IVirtualDesktopManager), ProviderError> {
        let scope = ComScope::enter()?;
        let mgr: IVirtualDesktopManager =
            unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) }
                .map_err(|err| desktop_error("CoCreateInstance(VirtualDesktopManager)", err, "provider_unavailable"))?;
        Ok((scope, mgr))
    }

    pub fn query_window_virtual_desktop(hwnd: HWND) -> VirtualDesktopInfo {
        let (_scope, mgr) = match create_vdm() {
            Ok(manager) => manager,
            Err(error) => {
                return VirtualDesktopInfo {
                    on_current_desktop: None, desktop_id: None,
                    query_errors: vec![error.payload],
                };
            }
        };
        query_with_manager(hwnd, &mgr)
    }

    fn query_with_manager(hwnd: HWND, mgr: &IVirtualDesktopManager) -> VirtualDesktopInfo {
        let on_current = unsafe { mgr.IsWindowOnCurrentVirtualDesktop(hwnd) }
            .map(|value| value.as_bool())
            .map_err(|error| json!({
                "operation": "IsWindowOnCurrentVirtualDesktop", "message": error.to_string(),
                "hresult": format!("0x{:08X}", error.code().0 as u32),
            }).as_object().cloned().unwrap_or_default());
        let desktop_id = unsafe { mgr.GetWindowDesktopId(hwnd) }.map(|guid| {
            if guid == GUID::zeroed() {
                None
            } else {
                Some(format_uuid_parts(
                    guid.data1, guid.data2, guid.data3, guid.data4,
                ))
            }
        }).map_err(|error| json!({
            "operation": "GetWindowDesktopId", "message": error.to_string(),
            "hresult": format!("0x{:08X}", error.code().0 as u32),
        }).as_object().cloned().unwrap_or_default());
        VirtualDesktopInfo::from_query_results(on_current, desktop_id)
    }

    pub(crate) fn move_window_to_virtual_desktop(
        hwnd: HWND,
        (d1, d2, d3, d4): DesktopIdParts,
        progress: &mut super::super::action_evidence::DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let guid = GUID::from_values(d1, d2, d3, d4);
        let desktop_id = format_uuid_parts(d1, d2, d3, d4);
        let (_scope, mgr) = create_vdm()?;
        observe_desktop_move(
            &desktop_id, progress, || query_with_manager(hwnd, &mgr),
            || unsafe { mgr.MoveWindowToDesktop(hwnd, &guid) }.map_err(move_failure),
        )
    }

    fn move_failure(err: windows::core::Error) -> ProviderError {
        let code = if err.code() == E_ACCESSDENIED {
            "permission_boundary"
        } else if err.code() == E_INVALIDARG {
            "validation_failed"
        } else {
            "provider_unavailable"
        };
        desktop_error("MoveWindowToDesktop", err, code)
    }

    fn desktop_error(operation: &str, err: windows::core::Error, code: &str) -> ProviderError {
        let message = format!("{operation} failed: {err}");
        ProviderError::new(code, &message, json!({
            "ok": false, "code": code, "message": message,
            "operation": operation,
            "hresult": format!("0x{:08X}", err.code().0 as u32),
        }).as_object().cloned().unwrap_or_default())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn move_hresult_errors_are_not_all_permission_boundaries() {
            for (hr, code) in [
                (E_ACCESSDENIED, "permission_boundary"),
                (E_INVALIDARG, "validation_failed"),
                (windows::Win32::Foundation::E_FAIL, "provider_unavailable"),
            ] {
                let error = move_failure(windows::core::Error::from_hresult(hr));
                assert_eq!(error.code, code);
                assert_eq!(error.payload["operation"], json!("MoveWindowToDesktop"));
                assert_eq!(error.payload["hresult"], json!(format!("0x{:08X}", hr.0 as u32)));
                assert!(error.message.starts_with("MoveWindowToDesktop failed:"));
            }
            let error = desktop_error("CoCreateInstance(VirtualDesktopManager)",
                windows::core::Error::from_hresult(E_ACCESSDENIED), "provider_unavailable");
            assert_eq!(error.payload["hresult"], json!("0x80070005"));
            assert_eq!(error.payload["operation"], json!("CoCreateInstance(VirtualDesktopManager)"));
        }
    }
}

#[cfg(windows)]
pub(crate) use win_vd::move_window_to_virtual_desktop;
#[cfg(windows)]
pub use win_vd::query_window_virtual_desktop;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    use crate::providers::{ProviderError, action_evidence};

    const REQUESTED_DESKTOP: &str = "12345678-9abc-def0-1234-56789abcdef0";

    fn desktop(id: &str) -> VirtualDesktopInfo {
        VirtualDesktopInfo::from_query_results(Ok(false), Ok(Some(id.to_string())))
    }

    fn controlled_move(
        before: VirtualDesktopInfo, after: VirtualDesktopInfo,
        outcome: Result<(), ProviderError>,
    ) -> (Result<JsonObject, ProviderError>, usize, usize) {
        let reads = Cell::new(0);
        let moves = Cell::new(0);
        let snapshots = RefCell::new(VecDeque::from([before, after]));
        let result = action_evidence::observe_action(
            &JsonObject::new(), "windows-virtual-desktop", "virtual-desktop-id-readback",
            |progress| observe_desktop_move(
                REQUESTED_DESKTOP, progress,
                || {
                    reads.set(reads.get() + 1);
                    snapshots.borrow_mut().pop_front().expect("exactly two desktop reads")
                },
                || { moves.set(moves.get() + 1); outcome },
            ),
        );
        (finish_desktop_move(result), reads.get(), moves.get())
    }

    #[test]
    fn desktop_move_acknowledgement_change_and_expected_id_are_independent() {
        let (success, reads, moves) = controlled_move(desktop("before"), desktop(REQUESTED_DESKTOP), Ok(()));
        let success = success.unwrap();
        assert_eq!((reads, moves), (2, 1));
        assert_eq!(success["dispatched"], json!(true));
        assert_eq!(success["dispatchPrimitiveAcknowledgements"], json!(1));
        assert_eq!(success["desktopChanged"], json!(true));
        assert_eq!(success["moved"], json!(true));
        assert_eq!(success["expectedDesktopObserved"], json!(true));
        assert_eq!(success["verified"], json!(true));
        assert_eq!(success["visualChangeObserved"], Value::Null);

        for (after, changed) in [("before", false), ("wrong-desktop", true)] {
            let (result, reads, moves) = controlled_move(desktop("before"), desktop(after), Ok(()));
            let failure = result.unwrap_err();
            assert_eq!((reads, moves), (2, 1));
            assert_eq!(failure.code, "verification_failed");
            assert_eq!(failure.payload["dispatched"], json!(true));
            assert_eq!(failure.payload["dispatchStage"], json!("acknowledged"));
            assert_eq!(failure.payload["partialDispatchPossible"], json!(false));
            assert_eq!(failure.payload["desktopChanged"], json!(changed));
            assert_eq!(failure.payload["expectedDesktopObserved"], json!(false));
            assert_eq!(failure.payload["verified"], json!(false));
            assert_eq!(failure.payload["route"], json!("windows-virtual-desktop"));
            assert!(failure.payload.contains_key("foregroundPreserved"));
            assert!(failure.payload.contains_key("cursorPreserved"));
        }
    }

    #[test]
    fn desktop_move_readback_failures_keep_acknowledgements_and_query_diagnostics() {
        let query_error = json!({
            "operation": "GetWindowDesktopId", "hresult": "0x80004005", "message": "readback failed",
        }).as_object().cloned().unwrap();
        let unavailable = || VirtualDesktopInfo::from_query_results(Ok(false), Err(query_error.clone()));
        let (result, reads, moves) = controlled_move(desktop("before"), unavailable(), Ok(()));
        let failure = result.unwrap_err();
        assert_eq!((reads, moves), (2, 1));
        assert_eq!(failure.code, "provider_unavailable");
        assert_eq!(failure.payload["dispatched"], json!(true));
        assert_eq!(failure.payload["desktopChanged"], Value::Null);
        assert_eq!(failure.payload["expectedDesktopObserved"], Value::Null);
        assert_eq!(failure.payload["verified"], json!(false));
        assert_eq!(failure.payload["virtualDesktop"]["queryErrors"], json!([query_error.clone()]));
        let summary = crate::result::summarize_evidence(Some(&json!(failure.payload)));
        assert_eq!(summary["virtualDesktop"]["queryErrorDetails"]["0"]["hresult"], json!("0x80004005"));
        assert_eq!(summary["virtualDesktop"]["queryErrorDetails"]["0"]["operation"], json!("GetWindowDesktopId"));

        let (result, _, _) = controlled_move(unavailable(), desktop(REQUESTED_DESKTOP), Ok(()));
        let success = result.unwrap();
        assert_eq!(success["moved"], Value::Null);
        assert_eq!(success["expectedDesktopObserved"], json!(true));
        assert_eq!(success["verified"], json!(true));
        assert_eq!(success["virtualDesktopBefore"]["queryErrors"], json!([query_error]));
    }

    #[test]
    fn desktop_move_no_op_still_requires_independent_final_readback() {
        let (result, reads, moves) = controlled_move(
            desktop(REQUESTED_DESKTOP), desktop(REQUESTED_DESKTOP), Ok(()),
        );
        let no_op = result.unwrap();
        assert_eq!((reads, moves), (2, 0));
        assert_eq!(no_op["noOp"], json!(true));
        assert_eq!(no_op["noOpReason"], json!("already_on_requested_desktop"));
        assert_eq!(no_op["dispatched"], json!(false));
        assert_eq!(no_op["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(no_op["moved"], json!(false));
        assert_eq!(no_op["verified"], json!(true));

        let (result, reads, moves) = controlled_move(desktop(REQUESTED_DESKTOP), desktop("changed"), Ok(()));
        let changed = result.unwrap_err();
        assert_eq!((reads, moves), (2, 0));
        assert_eq!(changed.payload["noOp"], json!(true));
        assert_eq!(changed.payload["dispatched"], json!(false));
        assert_eq!(changed.payload["desktopChanged"], json!(true));
        assert_eq!(changed.payload["expectedDesktopObserved"], json!(false));
        assert_eq!(changed.payload["verified"], json!(false));
    }

    #[test]
    fn desktop_move_failure_cannot_erase_changed_state_or_the_original_error() {
        let original = ProviderError::new("permission_boundary", "original rejection", json!({
            "ok": false, "hresult": "0x80070005", "operation": "MoveWindowToDesktop",
        }).as_object().cloned().unwrap());
        let (result, reads, moves) = controlled_move(desktop("before"), desktop(REQUESTED_DESKTOP), Err(original));
        let failure = result.unwrap_err();
        assert_eq!((reads, moves), (2, 1));
        assert_eq!(failure.code, "permission_boundary");
        assert_eq!(failure.message, "original rejection");
        assert_eq!(failure.payload["hresult"], json!("0x80070005"));
        assert_eq!(failure.payload["dispatched"], Value::Null);
        assert_eq!(failure.payload["dispatchPrimitiveAcknowledgements"], json!(0));
        assert_eq!(failure.payload["partialDispatchPossible"], json!(true));
        assert_eq!(failure.payload["desktopChanged"], json!(true));
        assert_eq!(failure.payload["expectedDesktopObserved"], json!(true));
        assert_eq!(failure.payload["verified"], json!(true));
        assert_eq!(failure.payload["fallbackAttempted"], json!(false));
        assert_eq!(failure.payload["minimizedWakeAttempted"], json!(false));
    }

    #[test]
    fn desktop_move_pre_dispatch_failure_retains_unknown_state_and_session_fields() {
        let result = action_evidence::observe_action(
            &JsonObject::new(), "windows-virtual-desktop", "virtual-desktop-id-readback",
            |_| Err(ProviderError::new("target_not_found", "missing target", JsonObject::new())),
        );
        let failure = finish_desktop_move(result).unwrap_err();
        assert_eq!(failure.code, "target_not_found");
        assert_eq!(failure.payload["dispatched"], json!(false));
        assert_eq!(failure.payload["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(failure.payload["desktopChanged"], Value::Null);
        assert_eq!(failure.payload["expectedDesktopObserved"], Value::Null);
        assert_eq!(failure.payload["verified"], json!(false));
        for field in ["foregroundPreserved", "cursorPreserved", "backgroundSafe", "windowStateChanged"] {
            assert!(failure.payload.contains_key(field), "{field}");
        }
    }

    #[test]
    fn virtual_desktop_failures_remain_unknown_without_erasing_independent_metadata() {
        let membership_error = json!({
            "operation": "IsWindowOnCurrentVirtualDesktop", "hresult": "0x80004005",
        }).as_object().cloned().unwrap();
        let id_error = json!({
            "operation": "GetWindowDesktopId", "hresult": "0x80070057",
        }).as_object().cloned().unwrap();
        let partial = VirtualDesktopInfo::from_query_results(
            Err(membership_error.clone()), Ok(Some("known-desktop".to_string())),
        ).to_json();
        assert_eq!(partial["onCurrentDesktop"], Value::Null);
        assert_eq!(partial["desktopId"], json!("known-desktop"));
        assert_eq!(partial["queryComplete"], json!(false));
        assert_eq!(partial["queryErrors"], json!([membership_error.clone()]));
        assert_eq!(partial["verified"], json!(false));
        let failed = VirtualDesktopInfo::from_query_results(
            Err(membership_error.clone()), Err(id_error.clone()),
        ).to_json();
        assert_eq!(failed["onCurrentDesktop"], Value::Null);
        assert_eq!(failed["desktopId"], Value::Null);
        assert_eq!(failed["queryErrors"], json!([membership_error, id_error]));
        let known_other = VirtualDesktopInfo::from_query_results(Ok(false), Ok(None)).to_json();
        assert_eq!(known_other["onCurrentDesktop"], json!(false));
        assert_eq!(known_other["queryComplete"], json!(true));
        assert_eq!(known_other["queryErrors"], json!([]));
        let partial_id = VirtualDesktopInfo::from_query_results(Ok(false), Err(
            json!({"operation": "GetWindowDesktopId", "hresult": "0x80070057"})
                .as_object().cloned().unwrap(),
        )).to_json();
        assert_eq!(partial_id["onCurrentDesktop"], json!(false));
        assert_eq!(partial_id["desktopId"], Value::Null);
        assert_eq!(partial_id["queryComplete"], json!(false));
        let current = VirtualDesktopInfo::from_query_results(
            Ok(true), Ok(Some("current-desktop".to_string())),
        ).to_json();
        assert_eq!(current["onCurrentDesktop"], json!(true));
        assert_eq!(current["queryComplete"], json!(true));
        assert_eq!(current["verified"], json!(false));
    }

    #[test]
    fn classify_ui_framework_identifies_major_windows_11_stacks() {
        assert_eq!(
            classify_ui_framework("Chrome_WidgetWin_1", "msedge.exe"),
            UiFramework::ElectronChromium
        );
        assert_eq!(
            classify_ui_framework("Chrome_RenderWidgetHostHWND", "msedgewebview2.exe"),
            UiFramework::WebView2
        );
        assert_eq!(
            classify_ui_framework("WinUIDesktopWin32WindowClass", "WinUIApp.exe"),
            UiFramework::WinUI3
        );
        assert_eq!(
            classify_ui_framework("ApplicationFrameWindow", "ApplicationFrameHost.exe"),
            UiFramework::Uwp
        );
        assert_eq!(
            classify_ui_framework("HwndWrapper[MyApp.exe;;abc123]", "MyApp.exe"),
            UiFramework::Wpf
        );
        assert_eq!(
            classify_ui_framework("Qt6QWindowIcon", "obs64.exe"),
            UiFramework::Qt
        );
        assert_eq!(
            classify_ui_framework("UnityWndClass", "Game.exe"),
            UiFramework::DirectXGame
        );
        assert_eq!(
            classify_ui_framework("Notepad", "notepad.exe"),
            UiFramework::Win32Native
        );
    }

    #[test]
    fn capability_matrix_covers_all_frameworks() {
        let matrix = full_capability_matrix();
        assert_eq!(matrix.len(), UiFramework::ALL.len());
        let electron = matrix
            .get("electron-chromium")
            .and_then(Value::as_object)
            .expect("electron entry");
        assert_eq!(electron.get("cdpAttachCandidate"), Some(&json!(true)));
        assert_eq!(electron.get("cdpAttachSupported"), Some(&Value::Null));
        let dx = matrix
            .get("directx-game")
            .and_then(Value::as_object)
            .expect("directx entry");
        assert_eq!(dx.get("printWindowFallback"), Some(&json!("application-dependent-unvalidated")));
        for profile in matrix.values().filter_map(Value::as_object) {
            assert_eq!(profile.get("validationStatus"), Some(&json!("unvalidated")));
            assert_eq!(profile.get("bgMessageInputReliability"), Some(&json!("unvalidated")));
            assert_eq!(profile.get("isolatedExecutionPlane"), Some(&json!("owned-desktop-processes-and-bounded-native-worker")));
            assert_eq!(profile.get("isolatedInteraction"), Some(&json!("explicit-worker-uia-only-requires-application-validation")));
            assert_eq!(profile.get("isolatedCapture"), Some(&json!("explicit-worker-target-capture-requires-application-validation")));
            assert_eq!(profile.get("isolatedSystemInput"), Some(&json!("not_implemented")));
        }
    }

    #[test]
    fn uuid_parse_and_format_roundtrip() {
        let raw = "{12345678-9abc-def0-1234-56789abcdef0}";
        let (d1, d2, d3, d4) = parse_uuid_parts(raw).expect("valid uuid");
        assert_eq!(
            format_uuid_parts(d1, d2, d3, d4),
            "12345678-9abc-def0-1234-56789abcdef0"
        );
        assert!(parse_uuid_parts("not-a-uuid").is_none());
        for valid in [REQUESTED_DESKTOP, "  {12345678-9ABC-DEF0-1234-56789ABCDEF0}  "] {
            assert_eq!(parse_uuid_parts(valid), Some((d1, d2, d3, d4)));
        }
    }

    #[test]
    fn desktop_move_rejects_malformed_ids_before_window_lookup() {
        for invalid in [
            format!("{{{REQUESTED_DESKTOP}"), format!("{REQUESTED_DESKTOP}}}"),
            format!("{{{{{REQUESTED_DESKTOP}}}}}"),
            "+2345678-9abc-def0-1234-56789abcdef0".into(),
            "12345678-9abc-def0-1234-56+89abcdef0".into(),
            "12345678-9abc-def0-1234-56789abcdeé".into(),
        ] {
            assert!(parse_uuid_parts(&invalid).is_none(), "{invalid}");
            let error = crate::providers::window::window_move_to_virtual_desktop(
                "fixture-no-such-window", &invalid,
            ).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["inputPath"], "$.desktopId");
            assert_eq!(error.payload["dispatched"], false);
        }
    }
}
