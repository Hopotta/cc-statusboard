use chrono::{DateTime, Utc};
use statusboard_domain::*;
use statusboard_pricing::PricingCatalog;
use statusboard_scanner::*;
use statusboard_storage::{atomic_write_json, AppPaths, ConfigStore, SnapshotStore};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};

pub enum Update {
    Scanning,
    Cancelled,
    Snapshot(Arc<TelemetrySnapshot>),
    Live(Arc<LiveTelemetryState>, Vec<AlertEvent>),
    Error(String),
}

enum Command {
    Scan,
    Rebuild,
    Settings(AppSettings),
    Pricing(Arc<PricingCatalog>),
    Mute(Option<DateTime<Utc>>),
    Clear,
    Stop,
}

#[derive(Default)]
struct Gate {
    queued: AtomicBool,
    stopping: AtomicBool,
    sequence: AtomicU64,
    active: Mutex<Option<CancellationToken>>,
}

impl Gate {
    fn invalidate(&self) {
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        self.sequence.fetch_add(1, Ordering::SeqCst);
        if let Some(scan) = active.as_ref() {
            scan.cancel();
        }
    }
}

const WORKER_STOP_TIMEOUT: Duration = Duration::from_millis(250);

pub struct Runtime {
    tx: mpsc::Sender<Command>,
    scheduler: SchedulerHandle,
    gate: Arc<Gate>,
    worker: Option<std::thread::JoinHandle<()>>,
    stopped: mpsc::Receiver<()>,
}

impl Runtime {
    pub fn start(
        paths: AppPaths,
        settings: AppSettings,
        catalog: Arc<PricingCatalog>,
        publish: impl Fn(Update) + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let gate = Arc::new(Gate::default());
        let scheduler = SchedulerHandle::start(settings.clone(), {
            let tx = tx.clone();
            let gate = gate.clone();
            move |_| {
                if !gate.queued.swap(true, Ordering::AcqRel) {
                    let _ = tx.send(Command::Scan);
                }
            }
        });
        let guard = gate.clone();
        let (done, stopped) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("sb-telemetry".into())
            .spawn(move || {
                let _done = done;
                if guard.stopping.load(Ordering::Acquire) {
                    let _ = _done.send(());
                    return;
                }
                let store = SnapshotStore::open(paths.cache_db_file())
                    .map_err(|e| publish(Update::Error(e.to_string())))
                    .ok();
                let cached = store
                    .as_ref()
                    .and_then(SnapshotStore::load_latest_snapshot_or_recover)
                    .map(Arc::new);
                if !guard.stopping.load(Ordering::Acquire) {
                    if let Some(snapshot) = &cached {
                        publish(Update::Snapshot(snapshot.clone()));
                        let (live, _) = WatchdogTracker::new().evaluate(
                            snapshot,
                            &catalog,
                            &settings,
                            Utc::now(),
                        );
                        publish(Update::Live(Arc::new(live), vec![]));
                    }
                }
                let cache = ScanCache::open(&paths.cache_dir.join("file_scan_cache.sqlite3"))
                    .map_err(|err| tracing::warn!("scan cache unavailable: {err}"))
                    .ok();
                let mut worker = Worker {
                    cache,
                    paths,
                    store,
                    latest: cached,
                    settings,
                    catalog,
                    watchdog: WatchdogTracker::new(),
                    feed: None,
                    publish,
                };
                for cmd in rx {
                    if guard.stopping.load(Ordering::Acquire) {
                        break;
                    }
                    match cmd {
                        Command::Stop => break,
                        Command::Settings(next) => {
                            let rescan = next.custom_paths != worker.settings.custom_paths;
                            worker.settings = next;
                            if rescan {
                                worker.scan(&guard, false);
                            } else {
                                worker.live();
                            }
                        }
                        Command::Pricing(next) => {
                            worker.catalog = next;
                            worker.live();
                        }
                        Command::Mute(until) => {
                            worker.watchdog.set_muted_until(until);
                            worker.live();
                        }
                        Command::Clear => {
                            worker.watchdog.clear_alerts();
                            worker.live();
                        }
                        Command::Scan => {
                            guard.queued.store(false, Ordering::Release);
                            worker.scan(&guard, false);
                        }
                        Command::Rebuild => {
                            clear_scan_caches();
                            if let Some(cache) = &worker.cache {
                                if let Err(error) = cache.clear() {
                                    tracing::warn!("cache reset failed: {error}");
                                }
                            }
                            worker.scan(&guard, true);
                        }
                    }
                }
                drop(worker);
                let _ = _done.send(());
            })
            .expect("start telemetry worker");
        scheduler.trigger_now(SchedulerTrigger::Startup);
        Self {
            tx,
            scheduler,
            gate,
            worker: Some(worker),
            stopped,
        }
    }

    pub fn refresh(&self) {
        self.scheduler.trigger_now(SchedulerTrigger::Manual);
    }
    pub fn rebuild(&self) {
        self.gate.invalidate();
        let _ = self.tx.send(Command::Rebuild);
    }
    pub fn settings(&self, next: AppSettings) {
        self.scheduler.update_settings(next.clone());
        let _ = self.tx.send(Command::Settings(next));
    }
    pub fn minimized(&self, value: bool) {
        self.scheduler.set_minimized(value);
    }
    pub fn pricing(&self, catalog: Arc<PricingCatalog>) {
        let _ = self.tx.send(Command::Pricing(catalog));
    }
    pub fn mute(&self, until: Option<DateTime<Utc>>) {
        let _ = self.tx.send(Command::Mute(until));
    }
    pub fn clear_alerts(&self) {
        let _ = self.tx.send(Command::Clear);
    }
}

fn join_worker(
    thread: std::thread::JoinHandle<()>,
    stopped: &mpsc::Receiver<()>,
    timeout: Duration,
) -> bool {
    match stopped.recv_timeout(timeout) {
        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = thread.join();
            true
        }
        Err(mpsc::RecvTimeoutError::Timeout) => false,
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.gate.stopping.store(true, Ordering::Release);
        self.scheduler.shutdown();
        let _ = self.tx.send(Command::Stop);
        self.gate.invalidate();
        if let Some(thread) = self.worker.take() {
            let _ = join_worker(thread, &self.stopped, WORKER_STOP_TIMEOUT);
        }
    }
}

pub fn load_catalog(store: &ConfigStore) -> PricingCatalog {
    let mut catalog = PricingCatalog::load_bundled();
    if let Some(cache) = store.load_remote_pricing_cache() {
        catalog.set_remote_rates(cache.remote_rates, cache.meta.last_synced_at);
    }
    catalog.set_user_overrides(store.load_pricing_overrides());
    catalog
}

struct Worker<F> {
    cache: Option<ScanCache>,
    paths: AppPaths,
    store: Option<SnapshotStore>,
    latest: Option<Arc<TelemetrySnapshot>>,
    settings: AppSettings,
    catalog: Arc<PricingCatalog>,
    watchdog: WatchdogTracker,
    feed: Option<LiveStatusFeed>,
    publish: F,
}

impl<F: Fn(Update)> Worker<F> {
    fn live(&mut self) {
        let Some(s) = &self.latest else { return };
        let (live, alerts) = self
            .watchdog
            .evaluate(s, &self.catalog, &self.settings, Utc::now());
        if self.settings.export_live_status_json {
            let next = build_live_status_feed(&live, self.settings.approx_usd_prefix);
            if self
                .feed
                .as_ref()
                .is_none_or(|prev| !prev.content_eq(&next))
            {
                match atomic_write_json(&self.paths.live_status_file(), &next) {
                    Ok(()) => self.feed = Some(next),
                    Err(e) => tracing::warn!("status feed: {e}"),
                }
            }
        }
        (self.publish)(Update::Live(Arc::new(live), alerts));
    }

    fn scan(&mut self, gate: &Gate, rebuild: bool) {
        let token = CancellationToken::new();
        let seq = {
            let mut active = gate.active.lock().unwrap_or_else(|e| e.into_inner());
            if gate.stopping.load(Ordering::Acquire) {
                return;
            }
            *active = Some(token.clone());
            gate.sequence.fetch_add(1, Ordering::SeqCst) + 1
        };
        (self.publish)(Update::Scanning);
        let options = ScanOptions {
            cache: self.cache.clone(),
            archives: ["statusboard.json", ".recovered_claude_history.json"]
                .map(|name| self.paths.cache_dir.join(name))
                .into(),
            custom_paths: self.settings.custom_paths.clone(),
        };
        let Some(snapshot) = scan_all_providers(&options, Some(&token)) else {
            gate.active.lock().unwrap_or_else(|e| e.into_inner()).take();
            (self.publish)(Update::Cancelled);
            return;
        };
        // The worker is the only writer. An invalidated scan cannot publish.
        let persist = {
            let mut active = gate.active.lock().unwrap_or_else(|e| e.into_inner());
            active.take();
            let (allowed, publish, persist) = should_commit_scan(
                gate.sequence.load(Ordering::SeqCst),
                seq,
                token.is_cancelled(),
                false,
                rebuild,
                self.latest.as_deref(),
                &snapshot,
            );
            if !allowed {
                drop(active);
                (self.publish)(Update::Cancelled);
                return;
            }
            if publish {
                let shared = Arc::new(snapshot);
                (self.publish)(Update::Snapshot(shared.clone()));
                self.latest = Some(shared);
            }
            persist
        };
        self.live();
        if persist {
            if let (Some(store), Some(snapshot)) = (&self.store, &self.latest) {
                if let Err(err) = store.save_latest_snapshot(snapshot) {
                    (self.publish)(Update::Error(err.to_string()));
                }
            }
        }
    }
}

fn should_commit_scan(
    current_seq: u64,
    seq: u64,
    cancelled: bool,
    force_broadcast: bool,
    always_persist: bool,
    prev: Option<&TelemetrySnapshot>,
    next: &TelemetrySnapshot,
) -> (bool, bool, bool) {
    if cancelled || current_seq != seq {
        return (false, false, false);
    }
    if always_persist {
        return (true, true, true);
    }
    match prev {
        None => (true, true, true),
        Some(existing) => {
            let content_same = existing.content_eq(next);
            let schema_same = existing.schema_version == next.schema_version;
            if existing.from_cache {
                // Always transition UI from cached -> live, and persist when data or schema upgraded.
                (true, true, !content_same || !schema_same)
            } else if content_same && schema_same {
                (true, force_broadcast, false)
            } else {
                (true, true, true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use statusboard_domain::FilterStats;
    use std::collections::BTreeMap;

    fn sample_snapshot(from_cache: bool, scan_duration_ms: u64, tasks: u64) -> TelemetrySnapshot {
        TelemetrySnapshot {
            schema_version: 3,
            generated_at: "2026-12-25T00:00:00Z".into(),
            from_cache,
            scan_duration_ms,
            agents: Vec::new(),
            sessions: Vec::new(),
            daily_series: Vec::new(),
            hourly_tasks_by_agent: BTreeMap::new(),
            prompt_category_counts_by_agent: BTreeMap::new(),
            filter_stats: FilterStats {
                tasks,
                ..Default::default()
            },
            min_date: "2026-12-01".into(),
            max_date: "2026-12-25".into(),
        }
    }

    #[test]
    fn commit_arbitrator_rejects_stale_seq_and_skips_unchanged_polls() {
        let live_a = sample_snapshot(false, 25, 10);
        let live_same = sample_snapshot(false, 9, 10);
        let live_changed = sample_snapshot(false, 12, 11);
        let cached_v3 = sample_snapshot(true, 25, 10);
        let mut cached_v2 = sample_snapshot(true, 25, 10);
        cached_v2.schema_version = 2;

        // Stale seq or cancelled must reject
        assert_eq!(
            should_commit_scan(2, 1, false, true, false, Some(&live_a), &live_changed),
            (false, false, false)
        );
        assert_eq!(
            should_commit_scan(1, 1, true, true, false, Some(&live_a), &live_changed),
            (false, false, false)
        );
        // Unchanged live poll skips broadcast and disk write
        assert_eq!(
            should_commit_scan(3, 3, false, false, false, Some(&live_a), &live_same),
            (true, false, false)
        );
        // Manual refresh on unchanged live data broadcasts ack without redundant 3MB SQLite write
        assert_eq!(
            should_commit_scan(3, 3, false, true, false, Some(&live_a), &live_same),
            (true, true, false)
        );
        // Cached v3 with identical content transitions UI to live without redundant SQLite write
        assert_eq!(
            should_commit_scan(3, 3, false, false, false, Some(&cached_v3), &live_same),
            (true, true, false)
        );
        // Cached v2 with identical content MUST persist to upgrade SQLite row to v3
        assert_eq!(
            should_commit_scan(3, 3, false, false, false, Some(&cached_v2), &live_same),
            (true, true, true)
        );
        // Live data change broadcasts and persists
        assert_eq!(
            should_commit_scan(4, 4, false, false, false, Some(&live_a), &live_changed),
            (true, true, true)
        );
        // Rebuild always broadcasts and persists
        assert_eq!(
            should_commit_scan(5, 5, false, true, true, Some(&live_a), &live_same),
            (true, true, true)
        );
    }

    #[test]
    fn join_worker_waits_for_graceful_cleanup_within_timeout() {
        let (stop_tx, stop_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let cleaned = Arc::new(AtomicBool::new(false));
        let cleaned_bg = cleaned.clone();

        let thread = std::thread::spawn(move || {
            let _ = stop_rx.recv();
            std::thread::sleep(Duration::from_millis(25));
            cleaned_bg.store(true, Ordering::Release);
            let _ = done_tx.send(());
        });

        stop_tx.send(()).unwrap();
        assert!(join_worker(thread, &done_rx, Duration::from_millis(250)));
        assert!(cleaned.load(Ordering::Acquire));
    }

    #[test]
    fn join_worker_detaches_promptly_when_worker_exceeds_timeout() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let thread = std::thread::spawn(move || {
            let _ = release_rx.recv();
            let _ = done_tx.send(());
        });

        assert!(!join_worker(thread, &done_rx, Duration::from_millis(30)));
        let _ = release_tx.send(());
        let _ = done_rx.recv_timeout(Duration::from_secs(1));
    }
}
