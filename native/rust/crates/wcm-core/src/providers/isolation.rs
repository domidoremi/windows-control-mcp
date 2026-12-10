//! Windows 11 virtual-desktop metadata and unvalidated routing hints:
//! - Virtual Desktop query and migration via `IVirtualDesktopManager`
//! - UI framework classification (Win32, WPF, WinUI 3, UWP, Electron/Chromium, WebView2, Qt, DirectX)
//! - An independent input desktop/session execution plane is not implemented here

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
            "Validate capture and input separately. No general RawInput-compatible private message route or isolated execution session is implemented.",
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
    obj.insert("isolatedExecutionPlane".to_string(), json!("not_implemented"));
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
        obj.insert("verified".to_string(), json!(false));
        obj
    }
}

/// Parse a canonical UUID string (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) into a 16-byte GUID tuple.
pub fn parse_uuid_parts(raw: &str) -> Option<(u32, u16, u16, [u8; 8])> {
    let cleaned = raw.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = cleaned.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    if parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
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

#[cfg(windows)]
mod win_vd {
    use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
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
        fn enter() -> Result<Self, String> {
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
                Err(format!("CoInitializeEx failed: 0x{:08X}", hr.0 as u32))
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

    fn create_vdm() -> Result<(ComScope, IVirtualDesktopManager), String> {
        let scope = ComScope::enter()?;
        let mgr: IVirtualDesktopManager =
            unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) }
                .map_err(|err| format!("CoCreateInstance(VirtualDesktopManager) failed: {err}"))?;
        Ok((scope, mgr))
    }

    pub fn query_window_virtual_desktop(hwnd: HWND) -> VirtualDesktopInfo {
        let (_scope, mgr) = match create_vdm() {
            Ok(manager) => manager,
            Err(message) => {
                return VirtualDesktopInfo {
                    on_current_desktop: None, desktop_id: None,
                    query_errors: vec![json!({
                        "operation": "create_virtual_desktop_manager", "message": message,
                    }).as_object().cloned().unwrap_or_default()],
                };
            }
        };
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

    pub fn move_window_to_virtual_desktop(
        hwnd: HWND,
        desktop_id_str: &str,
    ) -> Result<JsonObject, ProviderError> {
        let Some((d1, d2, d3, d4)) = parse_uuid_parts(desktop_id_str) else {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("validation_failed"));
            payload.insert(
                "message".to_string(),
                json!("desktopId must be a valid UUID string (xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx)."),
            );
            return Err(ProviderError::new(
                "validation_failed",
                "Invalid desktopId UUID format.",
                payload,
            ));
        };
        let guid = GUID::from_values(d1, d2, d3, d4);
        let (_scope, mgr) = create_vdm().map_err(ProviderError::unavailable)?;
        unsafe { mgr.MoveWindowToDesktop(hwnd, &guid) }.map_err(|err| {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("permission_boundary"));
            payload.insert("desktopId".to_string(), json!(desktop_id_str));
            payload.insert("hresult".to_string(), json!(format!("{:?}", err.code())));
            payload.insert(
                "message".to_string(),
                json!(format!(
                    "IVirtualDesktopManager::MoveWindowToDesktop rejected the move (Windows restricts cross-process desktop moves): {err}"
                )),
            );
            ProviderError::new(
                "permission_boundary",
                format!("MoveWindowToDesktop failed: {err}"),
                payload,
            )
        })?;

        let mut data = JsonObject::new();
        data.insert("moved".to_string(), json!(true));
        data.insert(
            "desktopId".to_string(),
            json!(format_uuid_parts(d1, d2, d3, d4)),
        );
        data.insert("backgroundSafe".to_string(), json!(true));
        Ok(data)
    }
}

#[cfg(windows)]
pub use win_vd::{move_window_to_virtual_desktop, query_window_virtual_desktop};

#[cfg(test)]
mod tests {
    use super::*;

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
            assert_eq!(profile.get("isolatedExecutionPlane"), Some(&json!("not_implemented")));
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
    }
}
