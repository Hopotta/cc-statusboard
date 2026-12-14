use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use statusboard_domain::{AppSettings, RefreshMode};
use statusboard_providers::all_providers;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerTrigger {
    Startup,
    FileChanged,
    PeriodicPoll,
    Manual,
    WindowActivated,
}

enum SchedulerCommand {
    Trigger(SchedulerTrigger),
    UpdateSettings(AppSettings),
    SetMinimized(bool),
}

#[derive(Debug, Clone, Copy)]
struct DebouncePolicy {
    quiet_gap: Duration,
    max_wait: Duration,
    eco_quiet_gap: Duration,
    eco_max_wait: Duration,
}

impl Default for DebouncePolicy {
    fn default() -> Self {
        Self {
            quiet_gap: Duration::from_millis(1500),
            max_wait: Duration::from_secs(5),
            eco_quiet_gap: Duration::from_secs(15),
            eco_max_wait: Duration::from_secs(30),
        }
    }
}

/// Manages background file watching (`notify`) + polling fallback + true trailing-edge debounce + tray eco-throttling.
/// Uses exact `sleep_until` wakeups (zero 500ms polling overhead; completely asleep in `Manual` mode).
pub struct SchedulerHandle {
    cancel: CancellationToken,
    minimized: Arc<AtomicBool>,
    cmd_tx: mpsc::UnboundedSender<SchedulerCommand>,
}

impl SchedulerHandle {
    pub fn start<F>(initial_settings: AppSettings, on_trigger: F) -> Self
    where
        F: Fn(SchedulerTrigger) + Send + Sync + 'static,
    {
        Self::start_inner(
            initial_settings,
            DebouncePolicy::default(),
            collect_existing_watch_dirs,
            on_trigger,
        )
    }

    fn start_inner<F, W>(
        initial_settings: AppSettings,
        policy: DebouncePolicy,
        watch_dirs_fn: W,
        on_trigger: F,
    ) -> Self
    where
        F: Fn(SchedulerTrigger) + Send + Sync + 'static,
        W: Fn(&AppSettings) -> Vec<PathBuf> + Send + Sync + 'static,
    {
        let cancel = CancellationToken::new();
        let minimized = Arc::new(AtomicBool::new(false));
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<SchedulerCommand>();
        let (fs_tx, mut fs_rx) = mpsc::unbounded_channel::<()>();

        let cancel_bg = cancel.clone();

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
                    let mut settings = initial_settings;
                    let mut is_minimized = false;
                    let mut watcher = build_watcher(&settings, &watch_dirs_fn, &fs_tx);

                    let mut last_scan = Instant::now();
                    let mut first_fs_event: Option<Instant> = None;
                    let mut last_fs_event: Option<Instant> = None;

                    loop {
                        let next_wake = compute_next_wake(
                            &settings,
                            is_minimized,
                            last_scan,
                            first_fs_event,
                            last_fs_event,
                            policy,
                        );

                        tokio::select! {
                            _ = cancel_bg.cancelled() => {
                                drop(watcher);
                                break;
                            }
                            Some(cmd) = cmd_rx.recv() => {
                                match cmd {
                                    SchedulerCommand::Trigger(trig) => {
                                        first_fs_event = None;
                                        last_fs_event = None;
                                        last_scan = Instant::now();
                                        on_trigger(trig);
                                    }
                                    SchedulerCommand::UpdateSettings(next) => {
                                        let watch_changed = next.mode != settings.mode
                                            || next.custom_paths != settings.custom_paths;
                                        settings = next;
                                        if settings.mode != RefreshMode::Smart {
                                            first_fs_event = None;
                                            last_fs_event = None;
                                        }
                                        if watch_changed {
                                            drop(watcher);
                                            watcher = build_watcher(&settings, &watch_dirs_fn, &fs_tx);
                                        }
                                    }
                                    SchedulerCommand::SetMinimized(min) => {
                                        is_minimized = min;
                                    }
                                }
                            }
                            Some(()) = fs_rx.recv() => {
                                if settings.mode == RefreshMode::Smart {
                                    let now = Instant::now();
                                    if first_fs_event.is_none() {
                                        first_fs_event = Some(now);
                                    }
                                    last_fs_event = Some(now);
                                }
                            }
                            _ = sleep_opt(next_wake.map(|(t, _)| t)) => {
                                if let Some((_, trigger)) = next_wake {
                                    first_fs_event = None;
                                    last_fs_event = None;
                                    last_scan = Instant::now();
                                    on_trigger(trigger);
                                }
                            }
                        }
                    }
                });
            });

        Self {
            cancel,
            minimized,
            cmd_tx,
        }
    }

    pub fn update_settings(&self, next: AppSettings) {
        let _ = self.cmd_tx.send(SchedulerCommand::UpdateSettings(next));
    }

    pub fn set_minimized(&self, is_minimized: bool) {
        let was_minimized = self.minimized.swap(is_minimized, Ordering::Relaxed);
        let _ = self.cmd_tx.send(SchedulerCommand::SetMinimized(is_minimized));
        if was_minimized && !is_minimized {
            let _ = self
                .cmd_tx
                .send(SchedulerCommand::Trigger(SchedulerTrigger::WindowActivated));
        }
    }

    pub fn trigger_now(&self, reason: SchedulerTrigger) {
        let _ = self.cmd_tx.send(SchedulerCommand::Trigger(reason));
    }

    pub fn shutdown(&self) {
        self.cancel.cancel();
    }
}

async fn sleep_opt(deadline: Option<Instant>) {
    match deadline {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending::<()>().await,
    }
}

fn compute_next_wake(
    settings: &AppSettings,
    is_minimized: bool,
    last_scan: Instant,
    first_fs_event: Option<Instant>,
    last_fs_event: Option<Instant>,
    policy: DebouncePolicy,
) -> Option<(Instant, SchedulerTrigger)> {
    if settings.mode == RefreshMode::Manual {
        return None;
    }

    let base_secs = settings.interval_seconds.max(2);
    let effective_secs = if is_minimized && settings.tray_eco_mode {
        (base_secs * 4).max(60)
    } else {
        base_secs
    };
    let poll_deadline = last_scan + Duration::from_secs(effective_secs);

    if settings.mode == RefreshMode::Smart {
        if let (Some(first), Some(last)) = (first_fs_event, last_fs_event) {
            let (quiet_gap, max_wait) = if is_minimized && settings.tray_eco_mode {
                (policy.eco_quiet_gap, policy.eco_max_wait)
            } else {
                (policy.quiet_gap, policy.max_wait)
            };
            let debounce_deadline = (last + quiet_gap).min(first + max_wait);
            if debounce_deadline <= poll_deadline {
                return Some((debounce_deadline, SchedulerTrigger::FileChanged));
            }
        }
    }

    Some((poll_deadline, SchedulerTrigger::PeriodicPoll))
}

fn build_watcher<W>(
    settings: &AppSettings,
    watch_dirs_fn: &W,
    fs_tx: &mpsc::UnboundedSender<()>,
) -> Option<RecommendedWatcher>
where
    W: Fn(&AppSettings) -> Vec<PathBuf>,
{
    if settings.mode != RefreshMode::Smart {
        return None;
    }
    let dirs = watch_dirs_fn(settings);
    if dirs.is_empty() {
        return None;
    }
    let tx = fs_tx.clone();
    let mut watcher = RecommendedWatcher::new(
        move |res: Result<Event, notify::Error>| {
            if res.is_ok() {
                let _ = tx.send(());
            }
        },
        Config::default(),
    )
    .ok()?;
    for dir in dirs {
        let _ = watcher.watch(&dir, RecursiveMode::Recursive);
    }
    Some(watcher)
}

fn collect_existing_watch_dirs(settings: &AppSettings) -> Vec<PathBuf> {
    let mut unique = BTreeSet::new();
    for provider in all_providers() {
        let custom = settings.custom_paths.get(&provider.id()).map(String::as_str);
        for p in provider.watch_paths(custom) {
            let target = if p.is_file() {
                p.parent().map(PathBuf::from).unwrap_or(p)
            } else {
                p
            };
            if target.exists() {
                unique.insert(target);
            }
        }
    }
    unique.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use statusboard_domain::AgentId;
    use std::sync::atomic::AtomicUsize;
    use tempfile::TempDir;

    #[test]
    fn coalesces_burst_fs_events_and_rebuilds_watcher_on_custom_path_change() {
        let dir_a = TempDir::new().unwrap();
        let dir_b = TempDir::new().unwrap();

        let mut settings = AppSettings {
            mode: RefreshMode::Smart,
            interval_seconds: 3600, // disable poll interference during test
            ..Default::default()
        };
        settings
            .custom_paths
            .insert(AgentId::ClaudeCode, dir_a.path().display().to_string());

        let policy = DebouncePolicy {
            quiet_gap: Duration::from_millis(120),
            max_wait: Duration::from_millis(600),
            eco_quiet_gap: Duration::from_millis(240),
            eco_max_wait: Duration::from_millis(800),
        };

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);

        let handle = SchedulerHandle::start_inner(
            settings.clone(),
            policy,
            |s| {
                s.custom_paths
                    .values()
                    .map(PathBuf::from)
                    .filter(|p| p.exists())
                    .collect()
            },
            move |trig| {
                if trig == SchedulerTrigger::FileChanged {
                    hits_bg.fetch_add(1, Ordering::SeqCst);
                }
            },
        );

        std::thread::sleep(Duration::from_millis(80));
        // Burst 5 writes within 50ms -> should coalesce into 1 trailing-edge trigger
        for i in 0..5 {
            std::fs::write(dir_a.path().join("log.jsonl"), format!("line {i}\n")).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(320));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Update custom_paths to dir_b -> watcher must re-register on dir_b
        let mut next = settings.clone();
        next.custom_paths
            .insert(AgentId::ClaudeCode, dir_b.path().display().to_string());
        handle.update_settings(next.clone());
        std::thread::sleep(Duration::from_millis(100));

        std::fs::write(dir_b.path().join("new.jsonl"), "hello\n").unwrap();
        std::thread::sleep(Duration::from_millis(320));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Switch to Manual -> further writes must NOT trigger
        let mut manual = next;
        manual.mode = RefreshMode::Manual;
        handle.update_settings(manual);
        std::thread::sleep(Duration::from_millis(80));

        std::fs::write(dir_b.path().join("ignored.jsonl"), "ignored\n").unwrap();
        std::thread::sleep(Duration::from_millis(260));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        handle.shutdown();
    }
}
