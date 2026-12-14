use serde::Serialize;
use tauri::WebviewWindow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowFrameMode {
    Win11Dwm,
    Win10Composited,
    #[cfg(not(windows))]
    Other,
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn detect_windows_build_number() -> u32 {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;

    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        if ntdll.is_null() {
            return 0;
        }
        let proc = GetProcAddress(ntdll, c"RtlGetVersion".as_ptr().cast());
        let Some(func) = proc else {
            return 0;
        };
        let rtl_get_version: RtlGetVersionFn = std::mem::transmute(func);
        let mut info = RtlOsVersionInfoW {
            dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
            dw_major_version: 0,
            dw_minor_version: 0,
            dw_build_number: 0,
            dw_platform_id: 0,
            sz_csd_version: [0; 128],
        };
        if rtl_get_version(&mut info) == 0 {
            info.dw_build_number
        } else {
            0
        }
    }
}

/// Automatically adapts rounded window corners for Windows 11 (native DWM) vs Windows 10
/// (transparent frameless composited rounded frame).
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn apply_rounded_window_shell(window: &WebviewWindow) -> WindowFrameMode {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };

    let build = detect_windows_build_number();
    tracing::info!(windows_build = build, "detected Windows OS build");

    if build >= 22000 {
        if let Ok(hwnd) = window.hwnd() {
            let preference = DWMWCP_ROUND as u32;
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd.0 as HWND,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    &preference as *const u32 as *const _,
                    std::mem::size_of::<u32>() as u32,
                );
            }
            let _ = window.set_shadow(true);
            return WindowFrameMode::Win11Dwm;
        }
    }

    // Windows 10 (Build < 22000): enforce true alpha=0 WebView2 backing and zero OS shadow
    // so rounded CSS corners have no rectangular tinted halo around the outer edge.
    let _ = window.set_shadow(false);
    let _ = window.set_background_color(Some(tauri::window::Color(0, 0, 0, 0)));
    WindowFrameMode::Win10Composited
}

#[cfg(not(windows))]
pub fn apply_rounded_window_shell(_window: &WebviewWindow) -> WindowFrameMode {
    WindowFrameMode::Other
}
