use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use statusboard_domain::{AppSettings, RefreshMode};
use statusboard_providers::all_providers;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerTrigger {
    Startup,
    FileChanged,
    PeriodicPoll,
    Manual,
    WindowActivated,
}

/// Manages background file watching (`notify`) + polling fallback + trailing-edge debounce + tray eco-throttling.
pub struct SchedulerHandle {
    cancel: CancellationToken,
    settings: Arc<Mutex<AppSettings>>,
    minimized: Arc<AtomicBool>,
    manual_tx: mpsc::UnboundedSender<SchedulerTrigger>,
}

impl SchedulerHandle {
    pub fn start<F>(initial_settings: AppSettings, on_trigger: F) -> Self
    where
        F: Fn(SchedulerTrigger) + Send + Sync + 'static,
    {
        let cancel = CancellationToken::new();
        let settings = Arc::new(Mutex::new(initial_settings));
        let minimized = Arc::new(AtomicBool::new(false));
        let (manual_tx, mut manual_rx) = mpsc::unbounded_channel::<SchedulerTrigger>();
        let (fs_tx, mut fs_rx) = mpsc::unbounded_channel::<()>();

        let cancel_bg = cancel.clone();
        let settings_bg = Arc::clone(&settings);
        let minimized_bg = Arc::clone(&minimized);

        let _ = std::thread::Builder::new()
            .name("sb-scheduler".to_string())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    tracing::error!("failed to build scheduler tokio runtime");
                    return;
                };
                rt.block_on(async move {
                    // Set up best-effort native filesystem watcher across existing agent directories
                    let mut watcher: Option<RecommendedWatcher> = RecommendedWatcher::new(
                        move |res: Result<Event, notify::Error>| {
                            if res.is_ok() {
                                let _ = fs_tx.send(());
                            }
                        },
                        Config::default(),
                    )
                    .ok();

                    if let Some(ref mut w) = watcher {
                        let current_paths = collect_existing_watch_dirs(&settings_bg);
                        for dir in current_paths {
                            let _ = w.watch(&dir, RecursiveMode::Recursive);
                        }
                    }

                    let mut debounce_pending = false;
                    let mut last_poll = tokio::time::Instant::now();
                    let mut tick = tokio::time::interval(Duration::from_millis(500));

                    loop {
                        tokio::select! {
                            _ = cancel_bg.cancelled() => {
                                drop(watcher);
                                break;
                            }
                            Some(trig) = manual_rx.recv() => {
                                debounce_pending = false;
                                last_poll = tokio::time::Instant::now();
                                on_trigger(trig);
                            }
                            Some(()) = fs_rx.recv() => {
                                let mode = settings_bg.lock().map(|s| s.mode).unwrap_or(RefreshMode::Smart);
                                if mode == RefreshMode::Smart {
                                    debounce_pending = true;
                                }
                            }
                            _ = tick.tick() => {
                                let (mode, base_secs, tray_eco) = settings_bg
                                    .lock()
                                    .map(|s| (s.mode, s.interval_seconds.max(2), s.tray_eco_mode))
                                    .unwrap_or((RefreshMode::Smart, 5, true));

                                if mode == RefreshMode::Manual {
                                    debounce_pending = false;
                                    continue;
                                }

                                let is_min = minimized_bg.load(Ordering::Relaxed);
                                let effective_secs = if is_min && tray_eco {
                                    (base_secs * 4).max(60)
                                } else {
                                    base_secs
                                };

                                if debounce_pending {
                                    // Trailing-edge coalescing: wait at least 2s (or 15s when tray-eco)
                                    let min_gap = if is_min && tray_eco { 15 } else { 2 };
                                    if last_poll.elapsed() >= Duration::from_secs(min_gap) {
                                        debounce_pending = false;
                                        last_poll = tokio::time::Instant::now();
                                        on_trigger(SchedulerTrigger::FileChanged);
                                    }
                                } else if last_poll.elapsed() >= Duration::from_secs(effective_secs) {
                                    last_poll = tokio::time::Instant::now();
                                    on_trigger(SchedulerTrigger::PeriodicPoll);
                                }
                            }
                        }
                    }
                });
            });

        Self {
            cancel,
            settings,
            minimized,
            manual_tx,
        }
    }

    pub fn update_settings(&self, next: AppSettings) {
        if let Ok(mut guard) = self.settings.lock() {
            *guard = next;
        }
    }

    pub fn set_minimized(&self, is_minimized: bool) {
        let was_minimized = self.minimized.swap(is_minimized, Ordering::Relaxed);
        if was_minimized && !is_minimized {
            let _ = self.manual_tx.send(SchedulerTrigger::WindowActivated);
        }
    }

    pub fn trigger_now(&self, reason: SchedulerTrigger) {
        let _ = self.manual_tx.send(reason);
    }

    pub fn shutdown(&self) {
        self.cancel.cancel();
    }
}

fn collect_existing_watch_dirs(settings: &Arc<Mutex<AppSettings>>) -> Vec<PathBuf> {
    let custom_paths = settings
        .lock()
        .map(|s| s.custom_paths.clone())
        .unwrap_or_default();
    let mut dirs = Vec::new();
    for provider in all_providers() {
        let custom = custom_paths.get(&provider.id()).map(String::as_str);
        for p in provider.watch_paths(custom) {
            let target = if p.is_file() {
                p.parent().map(PathBuf::from).unwrap_or(p)
            } else {
                p
            };
            if target.exists() {
                dirs.push(target);
            }
        }
    }
    dirs
}
