//! Win32 handle ownership and system integrations stay on this side of the UI.
#![allow(unsafe_code)]
use super::{Message, Sender};
use auto_launch::{AutoLaunch, WindowsEnableMode};
use eframe::egui::{IconData, Pos2};
use global_hotkey::{hotkey::HotKey, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use statusboard_domain::{AppSettings, LiveTelemetryState, WindowGeometry};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{Arc, Mutex, Weak};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_ALREADY_EXISTS, LPARAM, RECT},
    Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL},
    System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE},
};

const WINDOW_PROP: *const u16 = windows_sys::w!("Hopotta.Statusboard");

unsafe extern "system" fn find_window_callback(
    hwnd: HWND,
    lparam: LPARAM,
) -> windows_sys::core::BOOL {
    // SAFETY: `lparam` points to a stack `HWND` owned by `find_existing_window`
    // for the synchronous duration of `EnumWindows`.
    unsafe {
        if !GetPropW(hwnd, WINDOW_PROP).is_null() {
            *(lparam as *mut HWND) = hwnd;
            return 0;
        }
    }
    1
}

fn find_existing_window() -> HWND {
    let mut found: HWND = std::ptr::null_mut();
    // SAFETY: `EnumWindows` invokes `find_window_callback` synchronously on the
    // calling thread before returning, so `&mut found` stays valid throughout.
    unsafe {
        EnumWindows(
            Some(find_window_callback),
            std::ptr::addr_of_mut!(found) as LPARAM,
        );
    }
    found
}

pub fn instance() -> std::io::Result<Option<OwnedHandle>> {
    let name: Vec<u16> = "Local\\Statusboard.Activate\0".encode_utf16().collect();
    // SAFETY: null optional security attributes and a terminated name. The
    // returned non-null handle transfers to exactly one RAII owner.
    unsafe {
        let h = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
        if h.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let existing = GetLastError() == ERROR_ALREADY_EXISTS;
        let event = OwnedHandle::from_raw_handle(h);
        if existing {
            let hwnd = find_existing_window();
            if !hwnd.is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid != 0 {
                    AllowSetForegroundWindow(pid);
                }
            }
            SetEvent(h);
            Ok(None)
        } else {
            Ok(Some(event))
        }
    }
}

fn listen(event: Arc<OwnedHandle>, tx: Weak<Sender>) {
    std::thread::spawn(move || {
        // SAFETY: this thread owns a reference for the entire wait.
        while unsafe { WaitForSingleObject(event.as_raw_handle(), INFINITE) } == 0 {
            if !tx.upgrade().is_some_and(|tx| tx.send(Message::Show)) {
                break;
            }
        }
    });
}

use statusboard_storage::{AppPaths, ConfigStore};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    },
};

fn work_area(monitor: HMONITOR) -> Option<(RECT, f32)> {
    if monitor.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut y) = (96, 96);
    // SAFETY: valid output buffers, the OS supplies the monitor handle.
    unsafe {
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        windows_sys::Win32::UI::HiDpi::GetDpiForMonitor(monitor, 0, &mut dpi, &mut y);
    }
    Some((info.rcWork, dpi.max(96) as f32 / 96.))
}

fn fit(area: RECT, origin: Pos2, w: f32, h: f32) -> Pos2 {
    let min = Pos2::new(area.left as f32, area.top as f32);
    let max = Pos2::new(area.right as f32 - w, area.bottom as f32 - h);
    origin.min(max).max(min)
}

pub fn peek_position(pos: Option<Pos2>, zoom: f32) -> Pos2 {
    let mut cursor = POINT::default();
    // SAFETY: initialized screen coordinate, no retained system handles.
    let monitor = unsafe {
        if let Some(p) = pos {
            cursor = POINT {
                x: p.x as i32,
                y: p.y as i32,
            };
        } else {
            GetCursorPos(&mut cursor);
        }
        MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
    };
    let Some((area, scale)) = work_area(monitor) else {
        return Pos2::ZERO;
    };
    let scale = scale * zoom;
    let anchor = pos.unwrap_or(Pos2::new(area.right as f32, area.bottom as f32));
    fit(
        area,
        anchor - eframe::egui::vec2(195., 478.) * scale,
        400. * scale,
        480. * scale,
    )
}

fn restore(hwnd: HWND, g: WindowGeometry) {
    let rect = RECT {
        left: g.x,
        top: g.y,
        right: g.x.saturating_add(80),
        bottom: g.y.saturating_add(32),
    };
    // SAFETY: called during creation on the owner thread. Keep all placement
    // calculations in virtual desktop physical pixels, including negative origins.
    unsafe {
        let Some((area, scale)) = work_area(MonitorFromRect(&rect, MONITOR_DEFAULTTONULL)) else {
            return;
        };
        let mut bounds = RECT {
            right: (g.width as f32)
                .max(980. * scale)
                .min((area.right - area.left) as f32) as i32,
            bottom: (g.height as f32)
                .max(650. * scale)
                .min((area.bottom - area.top) as f32) as i32,
            ..Default::default()
        };
        windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi(
            &mut bounds,
            GetWindowLongW(hwnd, GWL_STYLE) as u32,
            0,
            GetWindowLongW(hwnd, GWL_EXSTYLE) as u32,
            (scale * 96.) as u32,
        );
        let w = (bounds.right - bounds.left).min(area.right - area.left);
        let h = (bounds.bottom - bounds.top).min(area.bottom - area.top);
        let origin = fit(area, Pos2::new(g.x as f32, g.y as f32), w as f32, h as f32);
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            origin.x as i32,
            origin.y as i32,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        if g.maximized {
            ShowWindow(hwnd, SW_MAXIMIZE);
        }
    }
}

#[test]
fn placement_keeps_left_hand_monitor_and_excludes_taskbar() {
    let area = RECT {
        left: -1920,
        top: -200,
        right: 0,
        bottom: 840,
    };
    assert_eq!(
        fit(area, Pos2::new(-10., 800.), 600., 720.),
        Pos2::new(-600., 120.)
    );
    assert_eq!(
        fit(area, Pos2::new(-2000., -500.), 600., 720.),
        Pos2::new(-1920., -200.)
    );
}

pub fn autostart(enabled: bool) -> Result<(), String> {
    let path = std::env::current_exe().map_err(|e| e.to_string())?;
    let launcher = AutoLaunch::new(
        "Statusboard",
        &path.to_string_lossy(),
        WindowsEnableMode::CurrentUser,
        &[] as &[&str],
    );
    (if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    })
    .map_err(|e| e.to_string())
}

const APP_ID: &str = "Hopotta.Statusboard";
const NOTIFICATION_ICON: &[u8] = include_bytes!("../icons/128x128.png");

struct Notification {
    title: String,
    body: String,
    session: Option<String>,
}

fn ensure_notification_icon(cache_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    if let Err(e) = std::fs::create_dir_all(cache_dir) {
        tracing::warn!("Notification icon dir: {e}");
        return None;
    }
    let icon = cache_dir.join("notification.png");
    let expected_len = NOTIFICATION_ICON.len() as u64;
    if std::fs::metadata(&icon).is_ok_and(|m| m.is_file() && m.len() == expected_len) {
        return Some(icon);
    }
    match std::fs::write(&icon, NOTIFICATION_ICON) {
        Ok(()) => Some(icon),
        Err(e) => {
            tracing::warn!("Notification icon write: {e}");
            icon.is_file().then_some(icon)
        }
    }
}

fn notification_xml(title: &str, body: &str) -> String {
    fn escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual></toast>"#,
        escape(title),
        escape(body)
    )
}

fn notifications(
    rx: std::sync::mpsc::Receiver<Notification>,
    sender: Weak<Sender>,
    paths: AppPaths,
) {
    use ::windows::{
        Data::Xml::Dom::XmlDocument,
        Foundation::TypedEventHandler,
        Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        UI::Notifications::{ToastNotification, ToastNotificationManager},
    };
    // SAFETY: dedicated MTA thread with balanced initialization.
    if let Err(e) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        tracing::warn!("WinRT: {e}");
        return;
    }
    let run = || -> Result<(), Box<dyn std::error::Error>> {
        let reg = windows_registry::CURRENT_USER
            .create(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))?;
        reg.set_string("DisplayName", "Statusboard")?;
        if let Some(icon) = ensure_notification_icon(&paths.cache_dir) {
            if let Err(e) = reg.set_string("IconUri", icon.to_string_lossy()) {
                tracing::warn!("Notification icon registry: {e}");
            }
        }
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&APP_ID.into())?;
        let mut active = std::collections::VecDeque::new();
        for n in rx {
            let show = || -> ::windows::core::Result<ToastNotification> {
                let xml = XmlDocument::new()?;
                xml.LoadXml(&notification_xml(&n.title, &n.body).into())?;
                let toast = ToastNotification::CreateToastNotification(&xml)?;
                let weak = sender.clone();
                toast.Activated(&TypedEventHandler::new(move |_, _| {
                    if let Some(tx) = weak.upgrade() {
                        tx.send(n.session.clone().map_or(Message::Show, Message::Inspect));
                    }
                    Ok(())
                }))?;
                notifier.Show(&toast)?;
                Ok(toast)
            };
            match show() {
                Ok(toast) => {
                    active.push_back(toast);
                    if active.len() > 32 {
                        active.pop_front();
                    }
                }
                Err(e) => tracing::warn!("Notification: {e}"),
            }
        }
        Ok(())
    };
    if let Err(e) = run() {
        tracing::warn!("Notification registration: {e}");
    }
    unsafe {
        RoUninitialize();
    }
}

pub struct Shell {
    notifications: Option<std::sync::mpsc::Sender<Notification>>,
    paths: AppPaths,
    event: Arc<OwnedHandle>,
    sender: Option<Arc<Sender>>,
    tray: Option<TrayIcon>,
    manager: Option<GlobalHotKeyManager>,
    key: Option<HotKey>,
}

impl Shell {
    pub fn new(
        tx: Sender,
        event: OwnedHandle,
        icon: &IconData,
        settings: &AppSettings,
        paths: AppPaths,
    ) -> Self {
        // These crates install callbacks once per process. Leave only weak
        // references in their global slots after the window exits.
        let tx = Arc::new(tx);
        let event = Arc::new(event);
        listen(event.clone(), Arc::downgrade(&tx));
        let sender = Arc::downgrade(&tx);
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            let Some(sender) = sender.upgrade() else {
                return;
            };
            sender.send(match e.id.as_ref() {
                "open" => Message::Show,
                "refresh" => Message::Refresh,
                "settings" => Message::Settings,
                "quit" => Message::Quit,
                _ => return,
            });
        })));
        let sender = Arc::downgrade(&tx);
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                position,
                ..
            } = event
            {
                let Some(sender) = sender.upgrade() else {
                    return;
                };
                sender.send(Message::Peek(Some(Pos2::new(
                    position.x as f32,
                    position.y as f32,
                ))));
            }
        }));
        let sender = Arc::downgrade(&tx);
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                if let Some(sender) = sender.upgrade() {
                    sender.send(Message::Peek(None));
                }
            }
        }));
        let tray = Icon::from_rgba(icon.rgba.clone(), icon.width, icon.height)
            .ok()
            .and_then(|i| {
                TrayIconBuilder::new()
                    .with_icon(i)
                    .with_tooltip("Statusboard")
                    .with_menu_on_left_click(false)
                    .build()
                    .ok()
            });
        let shell = Self {
            notifications: None,
            paths,
            event,
            sender: Some(tx),
            tray,
            manager: GlobalHotKeyManager::new().ok(),
            key: None,
        };
        shell.menu(settings.locale.starts_with("zh"));
        shell
    }
    pub fn notify(&mut self, title: String, body: String, session: Option<String>) {
        let Some(sender) = self.sender.as_ref() else {
            return;
        };
        let paths = self.paths.clone();
        let tx = self.notifications.get_or_insert_with(|| {
            let weak = Arc::downgrade(sender);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || notifications(rx, weak, paths));
            tx
        });
        if tx
            .send(Notification {
                title,
                body,
                session,
            })
            .is_err()
        {
            self.notifications = None;
        }
    }
    pub fn shutdown(&mut self) {
        if self.sender.take().is_none() {
            return;
        }
        self.notifications.take();
        if let (Some(manager), Some(key)) = (&self.manager, self.key.take()) {
            let _ = manager.unregister(key);
        }
        self.tray.take();
        // SAFETY: release the activation listener while the handle is owned.
        unsafe {
            SetEvent(self.event.as_raw_handle());
        }
    }

    pub fn has_tray(&self) -> bool {
        self.tray.is_some()
    }
    pub fn menu(&self, zh: bool) {
        let Some(tray) = &self.tray else { return };
        let menu = Menu::new();
        for (id, cn, en) in [
            ("open", "打开主窗口", "Open Statusboard"),
            ("refresh", "刷新", "Refresh"),
            ("settings", "设置", "Settings"),
            ("quit", "退出", "Quit"),
        ] {
            let _ = menu.append(&MenuItem::with_id(id, if zh { cn } else { en }, true, None));
        }
        tray.set_menu(Some(Box::new(menu)));
    }
    pub fn bind(&mut self, settings: &AppSettings) -> Result<(), String> {
        let next = if settings.global_shortcut_enabled {
            Some(
                settings
                    .global_shortcut
                    .parse::<HotKey>()
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        if next == self.key {
            return Ok(());
        }
        let mgr = self.manager.as_ref().ok_or("Global hotkeys unavailable")?;
        if let Some(key) = next {
            mgr.register(key).map_err(|e| e.to_string())?;
        }
        if let Some(old) = self.key {
            let _ = mgr.unregister(old);
        }
        self.key = next;
        Ok(())
    }
    pub fn update(&self, live: &LiveTelemetryState, zh: bool, approx: bool) {
        if let Some(tray) = &self.tray {
            let (running, waiting) = if zh {
                ("运行", "等待")
            } else {
                ("running", "waiting")
            };
            let _ = tray.set_tooltip(Some(format!(
                "Statusboard  ·  {} {running}  ·  {} {waiting}  ·  {}",
                live.running_count,
                live.waiting_count,
                crate::style::money(Some(live.today_cost_usd), approx)
            )));
        }
    }
}

pub fn init_dpi() {
    use windows_sys::Win32::UI::HiDpi::*;
    // SAFETY: no windows have been created yet. Restore uses physical pixels.
    unsafe {
        let app_id = APP_ID.encode_utf16().chain([0]).collect::<Vec<_>>();
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr());
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.shutdown();
    }
}

use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const WAKE: u32 = WM_APP + 0x53b;
struct Target {
    hwnd: Mutex<Option<isize>>,
    geometry: Mutex<Option<WindowGeometry>>,
    paths: AppPaths,
}

#[derive(Clone)]
pub struct Wake(Arc<Target>);

impl Wake {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        store: &ConfigStore,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let RawWindowHandle::Win32(handle) = cc.window_handle()?.as_raw() else {
            return Err(raw_window_handle::HandleError::NotSupported.into());
        };
        let geometry = store.load_window_geometry();
        if let Some(g) = geometry {
            restore(handle.hwnd.get() as HWND, g);
        }
        let target = Arc::new(Target {
            hwnd: Mutex::new(Some(handle.hwnd.get())),
            geometry: Mutex::new(geometry),
            paths: store.paths().clone(),
        });
        let data = Arc::into_raw(target.clone());
        // SAFETY: installed on the owning thread, the subclass owns one Arc
        // until WM_NCDESTROY. Installation failure returns that reference here.
        unsafe {
            if SetWindowSubclass(
                handle.hwnd.get() as HWND,
                Some(window_proc),
                WAKE as usize,
                data as usize,
            ) == 0
            {
                drop(Arc::from_raw(data));
                return Err(std::io::Error::last_os_error().into());
            }
        }
        // SAFETY: marker is removed at destruction and holds no allocation.
        unsafe {
            SetPropW(
                handle.hwnd.get() as HWND,
                WINDOW_PROP,
                handle.hwnd.get() as HWND,
            );
        }
        Ok(Self(target))
    }

    pub fn remember(&self, geometry: Option<WindowGeometry>) {
        *self.0.geometry.lock().unwrap_or_else(|e| e.into_inner()) = geometry;
    }
    pub fn close(&self) {
        self.0.hwnd.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    pub fn wake(&self, activate: bool) {
        let target = self.0.hwnd.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = *target {
            // SAFETY: destruction revokes the target under this same lock.
            unsafe {
                PostMessageW(h as HWND, WAKE, usize::from(activate), 0);
            }
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    w: usize,
    l: isize,
    id: usize,
    data: usize,
) -> isize {
    // SAFETY: the subclass receives only messages for its original window.
    // Route hidden redraws through winit on its owner thread.
    unsafe {
        match msg {
            WAKE if w != 0 => {
                // Windows may hide the window without changing winit's cached
                // visibility. Reconcile native state on the owning thread.
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                } else if IsWindowVisible(hwnd) == 0 {
                    ShowWindow(hwnd, SW_SHOW);
                }
                SetForegroundWindow(hwnd);
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, std::ptr::null(), 0);
                return 0;
            }
            WAKE if IsWindowVisible(hwnd) == 0 => return DefSubclassProc(hwnd, WM_PAINT, 0, 0),
            WAKE => return 0,
            WM_ENDSESSION if w != 0 => {
                let state = &*(data as *const Target);
                if let Some(g) = *state.geometry.lock().unwrap_or_else(|e| e.into_inner()) {
                    let _ = ConfigStore::new(state.paths.clone()).save_window_geometry(&g);
                }
            }
            WM_NCDESTROY => {
                RemovePropW(hwnd, WINDOW_PROP);
                RemoveWindowSubclass(hwnd, Some(window_proc), id);
                Wake(Arc::from_raw(data as *const Target)).close();
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempCleanup(std::path::PathBuf);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn notification_icon_reuses_matching_file_and_recovers_from_mismatch_or_bad_dir() {
        let root = std::env::temp_dir().join(format!(
            "statusboard-notify-icon-test-{}",
            std::process::id()
        ));
        let _guard = TempCleanup(root.clone());
        let cache = root.join("cache");

        // Missing file is created with bundled PNG bytes.
        let icon = ensure_notification_icon(&cache).expect("icon created");
        assert_eq!(std::fs::read(&icon).unwrap(), NOTIFICATION_ICON);

        // Matching file length skips unnecessary overwrite (avoids ShellExperienceHost lock churn).
        let sentinel = vec![0xAB; NOTIFICATION_ICON.len()];
        std::fs::write(&icon, &sentinel).unwrap();
        let reused = ensure_notification_icon(&cache).expect("icon reused");
        assert_eq!(reused, icon);
        assert_eq!(std::fs::read(&icon).unwrap(), sentinel);

        // Mismatched length triggers repair.
        std::fs::write(&icon, b"bad").unwrap();
        let repaired = ensure_notification_icon(&cache).expect("icon repaired");
        assert_eq!(std::fs::read(&repaired).unwrap(), NOTIFICATION_ICON);

        // Unwritable cache dir degrades gracefully to None instead of failing registration.
        let blocker = root.join("file-blocker");
        std::fs::write(&blocker, b"x").unwrap();
        assert!(ensure_notification_icon(&blocker).is_none());
    }
}
