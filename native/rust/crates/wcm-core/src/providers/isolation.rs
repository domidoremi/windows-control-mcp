//! Windows 11 isolated background execution plane:
//! - Virtual Desktop query and migration via `IVirtualDesktopManager`
//! - UI framework classification (Win32, WPF, WinUI 3, UWP, Electron/Chromium, WebView2, Qt, DirectX)
//! - Structured per-framework background control capability matrix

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

/// Return the structured background-control capability profile for a UI framework.
pub fn framework_capabilities(framework: UiFramework) -> JsonObject {
    let (
        bg_capture,
        print_window_fallback,
        routes,
        uia_support,
        bg_message_reliability,
        cdp_supported,
        vd_isolation,
        notes,
    ) = match framework {
        UiFramework::Win32Native => (
            "wgc-d3d11",
            "reliable",
            vec!["uia", "bg-win32-message", "ocr-visual", "image-template"],
            "full",
            "high",
            false,
            "supported",
            "Standard Win32 message loop and UIA tree work reliably in background without focus.",
        ),
        UiFramework::Wpf => (
            "wgc-d3d11",
            "reliable",
            vec!["uia", "bg-win32-message", "ocr-visual", "image-template"],
            "full",
            "medium",
            false,
            "supported",
            "UIA AutomationPeers are primary; WGC captures DirectX-backed WPF composition cleanly.",
        ),
        UiFramework::WinUI3 => (
            "wgc-d3d11",
            "partial",
            vec!["uia", "bg-win32-message", "ocr-visual", "image-template"],
            "full",
            "medium",
            false,
            "supported",
            "WGC + D3D11 is required for reliable visual capture; prefer UIA patterns over raw messages.",
        ),
        UiFramework::Uwp => (
            "wgc-d3d11",
            "partial",
            vec!["uia", "ocr-visual", "bg-win32-message", "image-template"],
            "full",
            "low",
            false,
            "supported",
            "ApplicationFrameHost may suspend background UWP apps; UIA and WGC are primary.",
        ),
        UiFramework::ElectronChromium => (
            "wgc-d3d11",
            "partial",
            vec!["cdp-dom", "uia", "bg-win32-message", "ocr-visual"],
            "partial",
            "medium",
            true,
            "supported",
            "Loopback CDP Input.* and DOM selectors provide true zero-focus background control; WGC captures GPU-composited frames.",
        ),
        UiFramework::WebView2 => (
            "wgc-d3d11",
            "partial",
            vec!["cdp-dom", "uia", "bg-win32-message", "ocr-visual"],
            "partial",
            "medium",
            true,
            "supported",
            "Attach via loopback CDP when remote debugging port is exposed; fallback to UIA/WGC.",
        ),
        UiFramework::Qt => (
            "wgc-d3d11",
            "reliable",
            vec!["uia", "bg-win32-message", "ocr-visual", "image-template"],
            "partial",
            "medium",
            false,
            "supported",
            "Qt accessibility bridge exposes UIA when enabled; Win32 child messages work for most widgets.",
        ),
        UiFramework::DirectXGame => (
            "wgc-d3d11",
            "unreliable",
            vec![
                "wgc-d3d11",
                "image-template",
                "ocr-visual",
                "bg-win32-message",
                "intrusive-sendinput",
            ],
            "limited",
            "low",
            false,
            "limited",
            "DirectX/RawInput titles ignore PostMessage; WGC + template matching is reliable for observation, while intrusive fallback may be required for input.",
        ),
    };

    let mut obj = JsonObject::new();
    obj.insert("framework".to_string(), json!(framework.as_str()));
    obj.insert("backgroundCapturePrimary".to_string(), json!(bg_capture));
    obj.insert(
        "printWindowFallback".to_string(),
        json!(print_window_fallback),
    );
    obj.insert("recommendedControlRoutes".to_string(), json!(routes));
    obj.insert("uiaSupport".to_string(), json!(uia_support));
    obj.insert(
        "bgMessageInputReliability".to_string(),
        json!(bg_message_reliability),
    );
    obj.insert("cdpAttachSupported".to_string(), json!(cdp_supported));
    obj.insert("virtualDesktopIsolation".to_string(), json!(vd_isolation));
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
    pub on_current_desktop: bool,
    pub desktop_id: Option<String>,
}

impl VirtualDesktopInfo {
    pub fn to_json(&self) -> JsonObject {
        let mut obj = JsonObject::new();
        obj.insert(
            "onCurrentDesktop".to_string(),
            json!(self.on_current_desktop),
        );
        obj.insert("desktopId".to_string(), json!(self.desktop_id));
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
        fn enter() -> Option<Self> {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr.is_ok() {
                Some(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Some(Self {
                    should_uninit: false,
                })
            } else {
                None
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
        let scope = ComScope::enter().ok_or_else(|| "CoInitializeEx failed".to_string())?;
        let mgr: IVirtualDesktopManager =
            unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) }
                .map_err(|err| format!("CoCreateInstance(VirtualDesktopManager) failed: {err}"))?;
        Ok((scope, mgr))
    }

    pub fn query_window_virtual_desktop(hwnd: HWND) -> Option<VirtualDesktopInfo> {
        let (_scope, mgr) = create_vdm().ok()?;
        let on_current = unsafe { mgr.IsWindowOnCurrentVirtualDesktop(hwnd) }
            .ok()
            .map(|b| b.as_bool())
            .unwrap_or(true);
        let desktop_id = unsafe { mgr.GetWindowDesktopId(hwnd) }.ok().and_then(|guid| {
            if guid == GUID::zeroed() {
                None
            } else {
                Some(format_uuid_parts(
                    guid.data1, guid.data2, guid.data3, guid.data4,
                ))
            }
        });
        Some(VirtualDesktopInfo {
            on_current_desktop: on_current,
            desktop_id,
        })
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
        assert_eq!(electron.get("cdpAttachSupported"), Some(&json!(true)));
        let dx = matrix
            .get("directx-game")
            .and_then(Value::as_object)
            .expect("directx entry");
        assert_eq!(dx.get("printWindowFallback"), Some(&json!("unreliable")));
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
