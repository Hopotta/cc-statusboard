use notify::{
    event::ModifyKind, Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use statusboard_domain::{AppSettings, RefreshMode};
use statusboard_providers::all_providers;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerTrigger {
    Startup,
    FileChanged,
    PeriodicPoll,
    Manual,
    WindowActivated,
}

enum SchedulerCommand {
    Stop,
    FilesChanged,
    Trigger(SchedulerTrigger),
    UpdateSettings(Box<AppSettings>),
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
/// Uses deadline-based channel waits (zero 500ms polling overhead; completely asleep in `Manual` mode).
pub struct SchedulerHandle {
    minimized: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<SchedulerCommand>,
}

impl Drop for SchedulerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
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
        W: Fn(&AppSettings) -> Vec<(PathBuf, RecursiveMode)> + Send + Sync + 'static,
    {
        let minimized = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = mpsc::channel::<SchedulerCommand>();
        let fs_tx = cmd_tx.clone();
        let pending = Arc::new(AtomicBool::new(false));

        let _ = std::thread::Builder::new()
            .name("sb-scheduler".to_string())
            .spawn(move || {
                let mut settings = initial_settings;
                let mut is_minimized = false;
                let mut watcher = build_watcher(&settings, &watch_dirs_fn, &fs_tx, pending.clone());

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

                    let Some(cmd) = next_command(&cmd_rx, next_wake) else {
                        break;
                    };
                    match cmd {
                        SchedulerCommand::Stop => break,
                        SchedulerCommand::FilesChanged => {
                            pending.store(false, Ordering::Release);
                            if settings.mode == RefreshMode::Smart {
                                let now = Instant::now();
                                first_fs_event.get_or_insert(now);
                                last_fs_event = Some(now);
                            }
                        }
                        SchedulerCommand::Trigger(trig) => {
                            first_fs_event = None;
                            last_fs_event = None;
                            last_scan = Instant::now();
                            on_trigger(trig);
                        }
                        SchedulerCommand::UpdateSettings(next) => {
                            let watch_changed = next.mode != settings.mode
                                || next.custom_paths != settings.custom_paths;
                            settings = *next;
                            if settings.mode != RefreshMode::Smart {
                                first_fs_event = None;
                                last_fs_event = None;
                            }
                            if watch_changed {
                                drop(watcher);
                                watcher = build_watcher(
                                    &settings,
                                    &watch_dirs_fn,
                                    &fs_tx,
                                    pending.clone(),
                                );
                            }
                        }
                        SchedulerCommand::SetMinimized(min) => {
                            is_minimized = min;
                        }
                    }
                }
            });
        Self { minimized, cmd_tx }
    }

    pub fn update_settings(&self, next: AppSettings) {
        let _ = self
            .cmd_tx
            .send(SchedulerCommand::UpdateSettings(Box::new(next)));
    }

    pub fn set_minimized(&self, is_minimized: bool) {
        let was_minimized = self.minimized.swap(is_minimized, Ordering::Relaxed);
        if was_minimized == is_minimized {
            return;
        }
        let _ = self
            .cmd_tx
            .send(SchedulerCommand::SetMinimized(is_minimized));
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
        let _ = self.cmd_tx.send(SchedulerCommand::Stop);
    }
}

fn next_command(
    cmd_rx: &mpsc::Receiver<SchedulerCommand>,
    next_wake: Option<(Instant, SchedulerTrigger)>,
) -> Option<SchedulerCommand> {
    match cmd_rx.try_recv() {
        Ok(cmd) => Some(cmd),
        Err(mpsc::TryRecvError::Disconnected) => None,
        Err(mpsc::TryRecvError::Empty) => match next_wake {
            None => cmd_rx.recv().ok(),
            Some((deadline, trigger)) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    Some(SchedulerCommand::Trigger(trigger))
                } else {
                    match cmd_rx.recv_timeout(wait) {
                        Ok(cmd) => Some(cmd),
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            Some(SchedulerCommand::Trigger(trigger))
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => None,
                    }
                }
            }
        },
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

fn is_relevant_telemetry_path(path: &Path) -> bool {
    let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = fname.to_ascii_lowercase();
    lower.ends_with(".jsonl")
        || lower.ends_with(".zst")
        || lower.ends_with(".zstd")
        || lower.ends_with(".json")
        || lower.ends_with(".db")
        || lower.ends_with(".db-wal")
        || lower.ends_with(".vscdb")
        || lower.ends_with(".vscdb-wal")
}

fn is_relevant_fs_event(event: &Event) -> bool {
    let kind_ok = matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
            | EventKind::Any
    );
    if !kind_ok {
        return false;
    }
    event.paths.is_empty() || event.paths.iter().any(|p| is_relevant_telemetry_path(p))
}

fn build_watcher<W>(
    settings: &AppSettings,
    watch_dirs_fn: &W,
    fs_tx: &mpsc::Sender<SchedulerCommand>,
    pending: Arc<AtomicBool>,
) -> Option<RecommendedWatcher>
where
    W: Fn(&AppSettings) -> Vec<(PathBuf, RecursiveMode)>,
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
            if let Ok(event) = res {
                if is_relevant_fs_event(&event) && !pending.swap(true, Ordering::AcqRel) {
                    let _ = tx.send(SchedulerCommand::FilesChanged);
                }
            }
        },
        Config::default(),
    )
    .ok()?;
    for (dir, mode) in dirs {
        let _ = watcher.watch(&dir, mode);
    }
    Some(watcher)
}

fn collect_existing_watch_dirs(settings: &AppSettings) -> Vec<(PathBuf, RecursiveMode)> {
    let mut targets: BTreeMap<PathBuf, RecursiveMode> = BTreeMap::new();
    for provider in all_providers() {
        let custom = settings
            .custom_paths
            .get(&provider.id())
            .map(String::as_str);
        for p in provider.watch_paths(custom) {
            let (target, mode) = if p.is_file() {
                (
                    p.parent().map(PathBuf::from).unwrap_or(p),
                    RecursiveMode::NonRecursive,
                )
            } else {
                (p, RecursiveMode::Recursive)
            };
            if target.exists() {
                // Upgrade to Recursive if another provider requires recursive watch on the same root
                targets
                    .entry(target)
                    .and_modify(|existing| {
                        if matches!(mode, RecursiveMode::Recursive) {
                            *existing = RecursiveMode::Recursive;
                        }
                    })
                    .or_insert(mode);
            }
        }
    }
    targets.into_iter().collect()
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
                    .map(|p| (p, RecursiveMode::Recursive))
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

        // Unrelated temp/log noise must be ignored by telemetry path filter
        std::fs::write(dir_b.path().join("scratch.tmp"), "noise\n").unwrap();
        std::fs::write(dir_b.path().join("debug.log"), "noise\n").unwrap();
        std::thread::sleep(Duration::from_millis(260));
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

    #[test]
    fn queued_stop_preempts_expired_deadline() {
        let (tx, rx) = mpsc::channel();
        tx.send(SchedulerCommand::Stop).unwrap();
        let expired = Some((
            Instant::now() - Duration::from_secs(1),
            SchedulerTrigger::PeriodicPoll,
        ));
        assert!(matches!(
            next_command(&rx, expired),
            Some(SchedulerCommand::Stop)
        ));
        assert!(matches!(
            next_command(&rx, expired),
            Some(SchedulerCommand::Trigger(SchedulerTrigger::PeriodicPoll))
        ));
    }
}
