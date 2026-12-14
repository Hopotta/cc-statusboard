#![deny(unsafe_code)]

mod win_shell;

use chrono::Utc;
use serde::Serialize;
use statusboard_domain::{AppSettings, CloseBehavior, ModelRateCard, TelemetrySnapshot};
use statusboard_pricing::{sync_remote_catalog, PricingCatalog, PricingSyncMeta};
use statusboard_scanner::{
    build_redacted_diagnostics, scan_all_providers, ScanOptions, SchedulerHandle, SchedulerTrigger,
};
use statusboard_storage::{AppPaths, ConfigStore, SnapshotStore, StoredPricingCache};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tokio_util::sync::CancellationToken;
use win_shell::{apply_rounded_window_shell, WindowFrameMode};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const EVENT_SNAPSHOT_UPDATED: &str = "statusboard:snapshot-updated";

struct AppState {
    paths: AppPaths,
    config_store: ConfigStore,
    snapshot_store: Arc<Mutex<Option<SnapshotStore>>>,
    settings: Arc<Mutex<AppSettings>>,
    catalog: Arc<Mutex<PricingCatalog>>,
    pricing_meta: Arc<Mutex<PricingSyncMeta>>,
    latest_snapshot: Arc<Mutex<Option<TelemetrySnapshot>>>,
    active_scan_cancel: Arc<Mutex<Option<CancellationToken>>>,
    scheduler: Arc<Mutex<Option<SchedulerHandle>>>,
    frame_mode: Arc<Mutex<WindowFrameMode>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapPayload {
    app_version: String,
    frame_mode: WindowFrameMode,
    settings: AppSettings,
    catalog: BTreeMap<String, ModelRateCard>,
    pricing_sync_meta: PricingSyncMeta,
    snapshot: Option<TelemetrySnapshot>,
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

fn update_tray_summary(app: &AppHandle, snapshot: &TelemetrySnapshot, catalog: &PricingCatalog) {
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
    let tooltip = format!("Statusboard · Today: {formatted_tokens} tok (~${today_usd:.2})");
    if let Some(tray) = app.tray_by_id("main-tray") {
        let _ = tray.set_tooltip(Some(&tooltip));
    }
}

fn run_scan_and_broadcast(app: &AppHandle, state: &AppState) -> Option<TelemetrySnapshot> {
    let cancel = CancellationToken::new();
    {
        let mut guard = state.active_scan_cancel.lock().ok()?;
        if let Some(prev) = guard.replace(cancel.clone()) {
            prev.cancel();
        }
    }

    let options = ScanOptions {
        custom_paths: state
            .settings
            .lock()
            .map(|s| s.custom_paths.clone())
            .unwrap_or_default(),
    };

    let snapshot = scan_all_providers(&options, Some(&cancel))?;
    if let Ok(mut latest) = state.latest_snapshot.lock() {
        *latest = Some(snapshot.clone());
    }
    if let Ok(store_guard) = state.snapshot_store.lock() {
        if let Some(store) = store_guard.as_ref() {
            if let Err(err) = store.save_latest_snapshot(&snapshot) {
                tracing::warn!("failed saving snapshot cache: {err}");
            }
        }
    }
    if let Ok(cat) = state.catalog.lock() {
        update_tray_summary(app, &snapshot, &cat);
    }
    let _ = app.emit(EVENT_SNAPSHOT_UPDATED, &snapshot);
    Some(snapshot)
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
async fn trigger_refresh(app: AppHandle) -> Result<Option<TelemetrySnapshot>, String> {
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
    if let Ok(mut guard) = state.settings.lock() {
        *guard = settings.clone();
    }
    if let Ok(sched) = state.scheduler.lock() {
        if let Some(handle) = sched.as_ref() {
            handle.update_settings(settings.clone());
        }
    }
    // Apply OS autostart preference (best-effort)
    let autostart = app.autolaunch();
    if settings.autostart {
        let _ = autostart.enable();
    } else {
        let _ = autostart.disable();
    }
    Ok(settings)
}

#[tauri::command]
fn save_pricing_override(
    state: State<'_, AppState>,
    card: ModelRateCard,
) -> Result<BTreeMap<String, ModelRateCard>, String> {
    let mut catalog = state
        .catalog
        .lock()
        .map_err(|_| "catalog lock poisoned".to_string())?;
    catalog.upsert_user_override(card);
    state
        .config_store
        .save_pricing_overrides(catalog.user_overrides())
        .map_err(|e| e.to_string())?;
    Ok(catalog.merged_map())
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
        }
        if let Ok(mut meta_guard) = state.pricing_meta.lock() {
            *meta_guard = res.meta.clone();
        }

        Ok(PricingSyncResponse {
            catalog: catalog.merged_map(),
            meta: res.meta,
            offline_fallback: res.offline_fallback,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn rebuild_cache(app: AppHandle) -> Result<Option<TelemetrySnapshot>, String> {
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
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
fn window_minimize(window: WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_toggle_maximize(window: WebviewWindow) -> Result<bool, String> {
    let is_max = window.is_maximized().unwrap_or(false);
    if is_max {
        window.unmaximize().map_err(|e| e.to_string())?;
        Ok(false)
    } else {
        window.maximize().map_err(|e| e.to_string())?;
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

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open_item = MenuItem::with_id(app, "open", "Open Statusboard", true, None::<&str>)?;
    let refresh_item = MenuItem::with_id(app, "refresh", "Refresh Telemetry", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &refresh_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .tooltip("Statusboard · Local Coding Agent Telemetry")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                    let st = app.state::<AppState>();
                    if let Ok(sched) = st.scheduler.lock() {
                        if let Some(h) = sched.as_ref() {
                            h.set_minimized(false);
                        }
                    };
                }
            }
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
                let app = tray.app_handle();
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                    let st = app.state::<AppState>();
                    if let Ok(sched) = st.scheduler.lock() {
                        if let Some(h) = sched.as_ref() {
                            h.set_minimized(false);
                        }
                    };
                }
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
        .and_then(|s| s.load_latest_snapshot().ok().flatten());

    let state = AppState {
        paths,
        config_store,
        snapshot_store: Arc::new(Mutex::new(snapshot_store)),
        settings: Arc::new(Mutex::new(settings.clone())),
        catalog: Arc::new(Mutex::new(catalog)),
        pricing_meta: Arc::new(Mutex::new(pricing_meta)),
        latest_snapshot: Arc::new(Mutex::new(cached_snapshot)),
        active_scan_cancel: Arc::new(Mutex::new(None)),
        scheduler: Arc::new(Mutex::new(None)),
        frame_mode: Arc::new(Mutex::new(WindowFrameMode::Win10Composited)),
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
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
            if let Err(err) = setup_tray(&app_handle) {
                tracing::warn!("tray setup failed: {err}");
            }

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
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let st = app.state::<AppState>();
                let close_behavior = st
                    .settings
                    .lock()
                    .map(|s| s.close_behavior)
                    .unwrap_or(CloseBehavior::Tray);
                if close_behavior == CloseBehavior::Tray {
                    api.prevent_close();
                    if let Ok(sched) = st.scheduler.lock() {
                        if let Some(h) = sched.as_ref() {
                            h.set_minimized(true);
                        }
                    }
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap_state,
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
