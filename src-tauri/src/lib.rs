#![deny(unsafe_code)]

mod win_shell;

use chrono::Utc;
use serde::Serialize;
use statusboard_domain::{AppSettings, CloseBehavior, ModelRateCard, TelemetrySnapshot};
use statusboard_pricing::{sync_remote_catalog, PricingCatalog, PricingSyncMeta};
use statusboard_scanner::{
    build_redacted_diagnostics, clear_scan_caches, scan_all_providers, ScanOptions,
    SchedulerHandle, SchedulerTrigger,
};
use statusboard_storage::{AppPaths, ConfigStore, SnapshotStore, StoredPricingCache};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tokio_util::sync::CancellationToken;
use win_shell::{apply_rounded_window_shell, WindowFrameMode};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const EVENT_SNAPSHOT_UPDATED: &str = "statusboard:snapshot-updated";
const EVENT_WINDOW_STATE: &str = "statusboard:window-state";

struct AppState {
    paths: AppPaths,
    config_store: ConfigStore,
    snapshot_store: Arc<Mutex<Option<SnapshotStore>>>,
    settings: Arc<Mutex<AppSettings>>,
    catalog: Arc<Mutex<PricingCatalog>>,
    pricing_meta: Arc<Mutex<PricingSyncMeta>>,
    latest_snapshot: Arc<Mutex<Option<Arc<TelemetrySnapshot>>>>,
    active_scan_cancel: Arc<Mutex<Option<CancellationToken>>>,
    scan_seq: Arc<AtomicU64>,
    scheduler: Arc<Mutex<Option<SchedulerHandle>>>,
    frame_mode: Arc<Mutex<WindowFrameMode>>,
    last_maximized: Arc<AtomicBool>,
    last_minimized: Arc<AtomicBool>,
    window_shown: Arc<AtomicBool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapPayload {
    app_version: String,
    frame_mode: WindowFrameMode,
    settings: AppSettings,
    catalog: BTreeMap<String, ModelRateCard>,
    pricing_sync_meta: PricingSyncMeta,
    snapshot: Option<Arc<TelemetrySnapshot>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RefreshAck {
    generated_at: String,
    scan_duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowStateEvent {
    is_maximized: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PricingSyncResponse {
    catalog: BTreeMap<String, ModelRateCard>,
    meta: PricingSyncMeta,
    offline_fallback: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticsExportResponse {
    path: String,
    unpriced_count: usize,
}

fn init_logging(paths: &AppPaths) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let _ = std::fs::create_dir_all(&paths.log_dir);
    let file_appender = tracing_appender::rolling::daily(&paths.log_dir, "statusboard.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
    let _ = tracing_subscriber::fmt()
        .with_writer(non_blocking)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    // Global panic hook ensures unexpected errors are logged to disk without silent death
    let log_dir = paths.log_dir.clone();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("UNHANDLED PANIC: {info}");
        let panic_file = log_dir.join("last-panic.txt");
        let _ = std::fs::write(panic_file, format!("[{}] {info}\n", Utc::now().to_rfc3339()));
    }));

    Some(guard)
}

fn is_zh_locale(locale: &str) -> bool {
    locale.to_ascii_lowercase().starts_with("zh")
}

fn build_tray_menu(app: &AppHandle, locale: &str) -> tauri::Result<Menu<tauri::Wry>> {
    let (open_lbl, refresh_lbl, quit_lbl) = if is_zh_locale(locale) {
        ("打开 Statusboard", "立即刷新统计", "退出")
    } else {
        ("Open Statusboard", "Refresh Telemetry", "Quit")
    };
    let open_item = MenuItem::with_id(app, "open", open_lbl, true, None::<&str>)?;
    let refresh_item = MenuItem::with_id(app, "refresh", refresh_lbl, true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", quit_lbl, true, None::<&str>)?;
    Menu::with_items(app, &[&open_item, &refresh_item, &quit_item])
}

fn update_tray_locale(app: &AppHandle, locale: &str) {
    if let Some(tray) = app.tray_by_id("main-tray") {
        if let Ok(menu) = build_tray_menu(app, locale) {
            let _ = tray.set_menu(Some(menu));
        }
    }
}

fn update_tray_summary(
    app: &AppHandle,
    snapshot: &TelemetrySnapshot,
    catalog: &PricingCatalog,
    locale: &str,
) {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let mut today_tokens: u64 = 0;
    let mut today_usd: f64 = 0.0;
    if let Some(day) = snapshot.daily_series.iter().find(|d| d.date == today) {
        for share in &day.model_shares {
            today_tokens = today_tokens.saturating_add(share.tokens.total());
            let (cost, _) = catalog.price(&share.model_id, &share.tokens);
            today_usd += cost.to_usd();
        }
    }
    let formatted_tokens = if today_tokens >= 1_000_000 {
        format!("{:.1}M", today_tokens as f64 / 1_000_000.0)
    } else if today_tokens >= 1_000 {
        format!("{:.1}K", today_tokens as f64 / 1_000.0)
    } else {
        today_tokens.to_string()
    };
    let tooltip = if is_zh_locale(locale) {
        format!("Statusboard · 今日：{formatted_tokens} 令牌（~${today_usd:.2}）")
    } else {
        format!("Statusboard · Today: {formatted_tokens} tok (~${today_usd:.2})")
    };
    if let Some(tray) = app.tray_by_id("main-tray") {
        let _ = tray.set_tooltip(Some(&tooltip));
    }
}

fn refresh_tray_from_state(app: &AppHandle, state: &AppState) {
    let locale = state
        .settings
        .lock()
        .map(|s| s.locale.clone())
        .unwrap_or_else(|_| "zh".into());
    let snap = state.latest_snapshot.lock().ok().and_then(|s| s.clone());
    if let (Some(snap), Ok(cat)) = (snap, state.catalog.lock()) {
        update_tray_summary(app, &snap, &cat, &locale);
    }
}

fn run_scan_and_broadcast(app: &AppHandle, state: &AppState) -> Option<RefreshAck> {
    let seq = state.scan_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = CancellationToken::new();
    {
        let mut guard = state.active_scan_cancel.lock().ok()?;
        if let Some(prev) = guard.replace(cancel.clone()) {
            prev.cancel();
        }
    }

    let (custom_paths, locale) = state
        .settings
        .lock()
        .map(|s| (s.custom_paths.clone(), s.locale.clone()))
        .unwrap_or_else(|_| (BTreeMap::new(), "zh".into()));
    let options = ScanOptions { custom_paths };

    let snapshot = scan_all_providers(&options, Some(&cancel))?;

    // Guard against stale/cancelled scans overwriting fresher snapshots
    if cancel.is_cancelled() || state.scan_seq.load(Ordering::SeqCst) != seq {
        tracing::debug!(seq, "discarding superseded telemetry scan");
        return None;
    }

    let ack = RefreshAck {
        generated_at: snapshot.generated_at.clone(),
        scan_duration_ms: snapshot.scan_duration_ms,
    };
    let shared = Arc::new(snapshot);

    if let Ok(mut latest) = state.latest_snapshot.lock() {
        *latest = Some(Arc::clone(&shared));
    }
    if let Ok(store_guard) = state.snapshot_store.lock() {
        if let Some(store) = store_guard.as_ref() {
            if let Err(err) = store.save_latest_snapshot(&shared) {
                tracing::warn!("failed saving snapshot cache: {err}");
            }
        }
    }
    if let Ok(cat) = state.catalog.lock() {
        update_tray_summary(app, &shared, &cat, &locale);
    }
    let _ = app.emit(EVENT_SNAPSHOT_UPDATED, shared.as_ref());
    Some(ack)
}

#[tauri::command]
fn get_bootstrap_state(app: AppHandle, state: State<'_, AppState>) -> BootstrapPayload {
    let settings = state.settings.lock().map(|s| s.clone()).unwrap_or_default();
    let catalog = state
        .catalog
        .lock()
        .map(|c| c.merged_map())
        .unwrap_or_default();
    let pricing_sync_meta = state
        .pricing_meta
        .lock()
        .map(|m| m.clone())
        .unwrap_or_else(|_| PricingSyncMeta {
            catalog_version: "2026.12.14".into(),
            last_synced_at: Utc::now().to_rfc3339(),
            source: "bundled".into(),
            synced_model_count: 0,
        });
    let snapshot = state.latest_snapshot.lock().ok().and_then(|s| s.clone());
    let frame_mode = state
        .frame_mode
        .lock()
        .map(|m| *m)
        .unwrap_or(WindowFrameMode::Win10Composited);

    // Kick off non-blocking background refresh so cold-start renders cached snapshot in <300ms
    if let Ok(sched) = state.scheduler.lock() {
        if let Some(handle) = sched.as_ref() {
            handle.trigger_now(SchedulerTrigger::Startup);
        }
    } else {
        let app_clone = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let st = app_clone.state::<AppState>();
            let _ = run_scan_and_broadcast(&app_clone, &st);
        });
    }

    BootstrapPayload {
        app_version: APP_VERSION.to_string(),
        frame_mode,
        settings,
        catalog,
        pricing_sync_meta,
        snapshot,
    }
}

#[tauri::command]
fn window_ready(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    if !state.window_shown.swap(true, Ordering::SeqCst) {
        let _ = window.show();
        let _ = window.set_focus();
    }
    Ok(())
}

#[tauri::command]
async fn trigger_refresh(app: AppHandle) -> Result<Option<RefreshAck>, String> {
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        run_scan_and_broadcast(&app_clone, &state)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    state
        .config_store
        .save_settings(&settings)
        .map_err(|e| e.to_string())?;

    let (prev_autostart, prev_locale) = state
        .settings
        .lock()
        .map(|s| (s.autostart, s.locale.clone()))
        .unwrap_or((false, "zh".into()));

    if let Ok(mut guard) = state.settings.lock() {
        *guard = settings.clone();
    }
    if let Ok(sched) = state.scheduler.lock() {
        if let Some(handle) = sched.as_ref() {
            handle.update_settings(settings.clone());
        }
    }
    // Only touch OS autostart registry when the toggle actually changed
    if settings.autostart != prev_autostart {
        let autostart = app.autolaunch();
        if settings.autostart {
            let _ = autostart.enable();
        } else {
            let _ = autostart.disable();
        }
    }
    if settings.locale != prev_locale {
        update_tray_locale(&app, &settings.locale);
        refresh_tray_from_state(&app, &state);
    }
    Ok(settings)
}

#[tauri::command]
fn save_pricing_override(
    app: AppHandle,
    state: State<'_, AppState>,
    card: ModelRateCard,
) -> Result<BTreeMap<String, ModelRateCard>, String> {
    let merged = {
        let mut catalog = state
            .catalog
            .lock()
            .map_err(|_| "catalog lock poisoned".to_string())?;
        catalog.upsert_user_override(card);
        state
            .config_store
            .save_pricing_overrides(catalog.user_overrides())
            .map_err(|e| e.to_string())?;
        catalog.merged_map()
    };
    refresh_tray_from_state(&app, &state);
    Ok(merged)
}

#[tauri::command]
async fn sync_remote_pricing(app: AppHandle) -> Result<PricingSyncResponse, String> {
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let snapshot_catalog = state
            .catalog
            .lock()
            .map(|c| c.clone())
            .map_err(|_| "catalog lock poisoned".to_string())?;
        let res = sync_remote_catalog(&snapshot_catalog);

        let (merged, effective_meta) = {
            let mut catalog = state
                .catalog
                .lock()
                .map_err(|_| "catalog lock poisoned".to_string())?;
            if !res.offline_fallback && !res.remote_rates.is_empty() {
                catalog.set_remote_rates(res.remote_rates.clone(), res.meta.last_synced_at.clone());
                let _ = state
                    .config_store
                    .save_remote_pricing_cache(&StoredPricingCache {
                        meta: res.meta.clone(),
                        remote_rates: res.remote_rates.clone(),
                    });
                if let Ok(mut meta_guard) = state.pricing_meta.lock() {
                    *meta_guard = res.meta.clone();
                }
                (catalog.merged_map(), res.meta)
            } else {
                // Offline fallback: preserve any existing valid cached remote metadata instead of clobbering it
                let existing = state
                    .pricing_meta
                    .lock()
                    .map(|m| m.clone())
                    .unwrap_or(res.meta);
                (catalog.merged_map(), existing)
            }
        };

        if !res.offline_fallback {
            refresh_tray_from_state(&app_clone, &state);
        }

        Ok(PricingSyncResponse {
            catalog: merged,
            meta: effective_meta,
            offline_fallback: res.offline_fallback,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn rebuild_cache(app: AppHandle) -> Result<Option<RefreshAck>, String> {
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        clear_scan_caches();
        if let Ok(store_guard) = state.snapshot_store.lock() {
            if let Some(store) = store_guard.as_ref() {
                let _ = store.clear_cache();
            }
        }
        run_scan_and_broadcast(&app_clone, &state)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn export_diagnostics(state: State<'_, AppState>) -> Result<DiagnosticsExportResponse, String> {
    let snapshot = state
        .latest_snapshot
        .lock()
        .map_err(|_| "snapshot lock poisoned".to_string())?
        .clone()
        .ok_or_else(|| "No telemetry snapshot available yet".to_string())?;
    let catalog = state
        .catalog
        .lock()
        .map_err(|_| "catalog lock poisoned".to_string())?;
    let bundle = build_redacted_diagnostics(APP_VERSION, &snapshot, &catalog);
    let unpriced_count = bundle.unpriced_models.len();
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let out_path = state
        .paths
        .cache_dir
        .join(format!("diagnostics-{stamp}.json"));
    statusboard_storage::atomic_write_json(&out_path, &bundle).map_err(|e| e.to_string())?;
    Ok(DiagnosticsExportResponse {
        path: out_path.display().to_string(),
        unpriced_count,
    })
}

#[tauri::command]
fn window_minimize(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    state.last_minimized.store(true, Ordering::Relaxed);
    if let Ok(sched) = state.scheduler.lock() {
        if let Some(handle) = sched.as_ref() {
            handle.set_minimized(true);
        }
    }
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_toggle_maximize(window: WebviewWindow, state: State<'_, AppState>) -> Result<bool, String> {
    let is_max = window.is_maximized().unwrap_or(false);
    if is_max {
        window.unmaximize().map_err(|e| e.to_string())?;
        state.last_maximized.store(false, Ordering::Relaxed);
        Ok(false)
    } else {
        window.maximize().map_err(|e| e.to_string())?;
        state.last_maximized.store(true, Ordering::Relaxed);
        Ok(true)
    }
}

#[tauri::command]
fn window_close(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let close_behavior = state
        .settings
        .lock()
        .map(|s| s.close_behavior)
        .unwrap_or(CloseBehavior::Tray);
    match close_behavior {
        CloseBehavior::Tray => {
            state.last_minimized.store(true, Ordering::Relaxed);
            if let Ok(sched) = state.scheduler.lock() {
                if let Some(handle) = sched.as_ref() {
                    handle.set_minimized(true);
                }
            }
            window.hide().map_err(|e| e.to_string())
        }
        CloseBehavior::Quit => {
            if let Ok(sched) = state.scheduler.lock() {
                if let Some(handle) = sched.as_ref() {
                    handle.shutdown();
                }
            }
            app.exit(0);
            Ok(())
        }
    }
}

#[tauri::command]
fn window_is_maximized(window: WebviewWindow) -> bool {
    window.is_maximized().unwrap_or(false)
}

fn reveal_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let st = app.state::<AppState>();
        st.window_shown.store(true, Ordering::SeqCst);
        st.last_minimized.store(false, Ordering::Relaxed);
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
        if let Ok(sched) = st.scheduler.lock() {
            if let Some(h) = sched.as_ref() {
                h.set_minimized(false);
            }
        };
    }
}

fn setup_tray(app: &AppHandle, locale: &str) -> tauri::Result<()> {
    let menu = build_tray_menu(app, locale)?;
    let initial_tooltip = if is_zh_locale(locale) {
        "Statusboard · 本地 Coding Agent 用量监控"
    } else {
        "Statusboard · Local Coding Agent Telemetry"
    };

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .tooltip(initial_tooltip)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => reveal_main_window(app),
            "refresh" => {
                let app_clone = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let st = app_clone.state::<AppState>();
                    let _ = run_scan_and_broadcast(&app_clone, &st);
                });
            }
            "quit" => {
                let st = app.state::<AppState>();
                if let Ok(sched) = st.scheduler.lock() {
                    if let Some(h) = sched.as_ref() {
                        h.shutdown();
                    }
                }
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                reveal_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    let _ = builder.build(app)?;
    Ok(())
}

pub fn run() {
    let paths = AppPaths::resolve_default();
    let _log_guard = init_logging(&paths);

    let config_store = ConfigStore::new(paths.clone());
    let settings = config_store.load_settings();

    let mut catalog = PricingCatalog::load_bundled();
    let mut pricing_meta = PricingSyncMeta {
        catalog_version: catalog.catalog_version.clone(),
        last_synced_at: catalog.updated_at.clone(),
        source: "bundled".to_string(),
        synced_model_count: 0,
    };
    if let Some(stored) = config_store.load_remote_pricing_cache() {
        catalog.set_remote_rates(stored.remote_rates, stored.meta.last_synced_at.clone());
        pricing_meta = stored.meta;
    }
    catalog.set_user_overrides(config_store.load_pricing_overrides());

    let snapshot_store = SnapshotStore::open(paths.cache_db_file()).ok();
    let cached_snapshot = snapshot_store
        .as_ref()
        .and_then(|s| s.load_latest_snapshot().ok().flatten())
        .map(Arc::new);

    let state = AppState {
        paths,
        config_store,
        snapshot_store: Arc::new(Mutex::new(snapshot_store)),
        settings: Arc::new(Mutex::new(settings.clone())),
        catalog: Arc::new(Mutex::new(catalog)),
        pricing_meta: Arc::new(Mutex::new(pricing_meta)),
        latest_snapshot: Arc::new(Mutex::new(cached_snapshot)),
        active_scan_cancel: Arc::new(Mutex::new(None)),
        scan_seq: Arc::new(AtomicU64::new(0)),
        scheduler: Arc::new(Mutex::new(None)),
        frame_mode: Arc::new(Mutex::new(WindowFrameMode::Win10Composited)),
        last_maximized: Arc::new(AtomicBool::new(false)),
        last_minimized: Arc::new(AtomicBool::new(false)),
        window_shown: Arc::new(AtomicBool::new(false)),
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            reveal_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .manage(state)
        .setup(move |app| {
            let app_handle = app.handle().clone();
            if let Some(win) = app.get_webview_window("main") {
                let mode = apply_rounded_window_shell(&win);
                let st = app.state::<AppState>();
                if let Ok(mut fm) = st.frame_mode.lock() {
                    *fm = mode;
                };
            }
            if let Err(err) = setup_tray(&app_handle, &settings.locale) {
                tracing::warn!("tray setup failed: {err}");
            } else {
                let st = app.state::<AppState>();
                refresh_tray_from_state(&app_handle, &st);
            }

            // Failsafe: ensure main window becomes visible within 1.2s even if frontend fails to signal `window_ready`
            let app_for_failsafe = app_handle.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(1200));
                let st = app_for_failsafe.state::<AppState>();
                if !st.window_shown.swap(true, Ordering::SeqCst) {
                    if let Some(win) = app_for_failsafe.get_webview_window("main") {
                        let _ = win.show();
                    }
                }
            });

            // Start background file-watch + polling debounced scheduler
            let app_for_sched = app_handle.clone();
            let sched_handle = SchedulerHandle::start(settings, move |reason| {
                tracing::debug!(?reason, "scheduler triggered telemetry scan");
                let app_bg = app_for_sched.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let st = app_bg.state::<AppState>();
                    let _ = run_scan_and_broadcast(&app_bg, &st);
                });
            });

            {
                let st = app.state::<AppState>();
                if let Ok(mut s) = st.scheduler.lock() {
                    *s = Some(sched_handle);
                };
            }
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::Resized(_) => {
                let app = window.app_handle();
                let st = app.state::<AppState>();
                if let Ok(is_max) = window.is_maximized() {
                    let prev = st.last_maximized.swap(is_max, Ordering::Relaxed);
                    if prev != is_max {
                        let _ = app.emit(EVENT_WINDOW_STATE, WindowStateEvent { is_maximized: is_max });
                    }
                }
                if let Ok(is_min) = window.is_minimized() {
                    let prev = st.last_minimized.swap(is_min, Ordering::Relaxed);
                    if prev != is_min {
                        if let Ok(sched) = st.scheduler.lock() {
                            if let Some(h) = sched.as_ref() {
                                h.set_minimized(is_min);
                            }
                        }
                    }
                }
            }
            WindowEvent::CloseRequested { api, .. } => {
                let app = window.app_handle();
                let st = app.state::<AppState>();
                let close_behavior = st
                    .settings
                    .lock()
                    .map(|s| s.close_behavior)
                    .unwrap_or(CloseBehavior::Tray);
                match close_behavior {
                    CloseBehavior::Tray => {
                        api.prevent_close();
                        st.last_minimized.store(true, Ordering::Relaxed);
                        if let Ok(sched) = st.scheduler.lock() {
                            if let Some(h) = sched.as_ref() {
                                h.set_minimized(true);
                            }
                        }
                        let _ = window.hide();
                    }
                    CloseBehavior::Quit => {
                        if let Ok(sched) = st.scheduler.lock() {
                            if let Some(h) = sched.as_ref() {
                                h.shutdown();
                            }
                        }
                    }
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap_state,
            window_ready,
            trigger_refresh,
            save_settings,
            save_pricing_override,
            sync_remote_pricing,
            rebuild_cache,
            export_diagnostics,
            window_minimize,
            window_toggle_maximize,
            window_close,
            window_is_maximized,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Statusboard desktop application");
}
