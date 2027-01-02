use rusqlite::{params, Connection, ErrorCode};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

const MAX_FILE_CACHE_ENTRIES: usize = 8192;
const MAX_DB_CACHE_ENTRIES: usize = 64;

/// One connection per application worker. A provider without a scan context
/// uses only its in-memory summaries and never opens a host cache.
#[derive(Clone, Debug)]
pub struct ScanCache(Arc<Mutex<PersistentScanStore>>);

thread_local! {
    static ACTIVE: std::cell::RefCell<Option<ScanCache>> = const { std::cell::RefCell::new(None) };
}

impl ScanCache {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let mut store = PersistentScanStore::open(path)?;
        store.prune()?;
        Ok(Self(Arc::new(Mutex::new(store))))
    }

    pub fn clear(&self) -> rusqlite::Result<()> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear()
    }

    pub fn scope<R>(cache: Option<&Self>, run: impl FnOnce() -> R) -> R {
        struct Reset(Option<ScanCache>);
        impl Drop for Reset {
            fn drop(&mut self) {
                ACTIVE.set(self.0.take());
            }
        }
        let _reset = Reset(ACTIVE.replace(cache.cloned()));
        run()
    }
}

fn with_store<R>(run: impl FnOnce(&mut PersistentScanStore) -> R) -> Option<R> {
    let cache = ACTIVE.with_borrow(Clone::clone)?;
    let mut store = cache.0.lock().unwrap_or_else(|e| e.into_inner());
    Some(run(&mut store))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub mtime_ns: u128,
}

impl FileStamp {
    pub fn from_metadata(meta: &Metadata) -> Self {
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Self {
            len: meta.len(),
            mtime_ns,
        }
    }

    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self::from_metadata(&meta))
    }
}

/// Build the sibling `-wal` path losslessly using `OsString` (no lossy UTF-8 display conversion).
pub fn wal_path_for(db_path: &Path) -> PathBuf {
    let mut os: OsString = db_path.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbStamp {
    pub db: FileStamp,
    pub wal: Option<FileStamp>,
}

impl DbStamp {
    pub fn of(db_path: &Path) -> Option<Self> {
        let db = FileStamp::of(db_path)?;
        let wal = FileStamp::of(&wal_path_for(db_path));
        Some(Self { db, wal })
    }
}

struct FileCacheInner<T> {
    clock: u64,
    entries: HashMap<PathBuf, (FileStamp, u64, Arc<T>)>,
}

/// Process-local zero-copy file parse cache keyed by `(path, len, mtime_ns)`.
/// Stores values behind `Arc<T>` so warm hits perform zero deep clones, and uses pure in-memory
/// LRU eviction when bounded capacity is reached (never performing filesystem `exists()` inside the lock).
pub struct FileParseCache<T> {
    inner: Mutex<FileCacheInner<T>>,
    hydrated: AtomicBool,
}

impl<T> FileParseCache<T> {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(FileCacheInner {
                clock: 0,
                entries: HashMap::new(),
            }),
            hydrated: AtomicBool::new(false),
        }
    }

    pub fn get_if_fresh(&self, path: &Path, stamp: FileStamp) -> Option<Arc<T>> {
        let mut guard = self.inner.lock().ok()?;
        let next_tick = guard.clock.wrapping_add(1);
        guard.clock = next_tick;
        let (cached_stamp, last_used, cached_val) = guard.entries.get_mut(path)?;
        if *cached_stamp == stamp {
            *last_used = next_tick;
            Some(Arc::clone(cached_val))
        } else {
            None
        }
    }

    pub fn insert_with_stamp(&self, path: PathBuf, stamp: FileStamp, value: T) -> Arc<T> {
        let parsed = Arc::new(value);
        if crate::cancel::cancelled() {
            return parsed;
        }
        if let Ok(mut guard) = self.inner.lock() {
            if guard.entries.len() >= MAX_FILE_CACHE_ENTRIES && !guard.entries.contains_key(&path) {
                evict_oldest_quarter(&mut guard.entries);
            }
            let tick = guard.clock.wrapping_add(1);
            guard.clock = tick;
            guard
                .entries
                .insert(path, (stamp, tick, Arc::clone(&parsed)));
        }
        parsed
    }

    pub fn get_or_parse<F>(&self, path: &Path, parse: F) -> Arc<T>
    where
        F: FnOnce(&Path) -> T,
    {
        let Some(stamp) = FileStamp::of(path) else {
            return Arc::new(parse(path));
        };
        self.get_or_parse_with_stamp(path, stamp, parse)
    }

    pub fn get_or_parse_with_stamp<F>(&self, path: &Path, stamp: FileStamp, parse: F) -> Arc<T>
    where
        F: FnOnce(&Path) -> T,
    {
        if let Some(hit) = self.get_if_fresh(path, stamp) {
            return hit;
        }
        let parsed = parse(path);
        self.insert_with_stamp(path.to_path_buf(), stamp, parsed)
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.entries.clear();
            guard.clock = 0;
        }
        self.hydrated.store(false, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.inner.lock().map(|g| g.entries.len()).unwrap_or(0)
    }
}

impl<T: Serialize + DeserializeOwned> FileParseCache<T> {
    pub(crate) fn resolve_files(
        &self,
        provider: &str,
        version: u32,
        files: &[(PathBuf, FileStamp)],
        parse: fn(&Path) -> T,
    ) -> Vec<Arc<T>>
    where
        T: Send + Sync,
    {
        self.hydrate_from_disk_once(provider, version);
        let mut resolved = Vec::with_capacity(files.len());
        let mut misses = Vec::new();
        for (index, (path, stamp)) in files.iter().enumerate() {
            if crate::cancel::cancelled() {
                return Vec::new();
            }
            let cached = self.get_if_fresh(path, *stamp);
            if cached.is_none() {
                misses.push((index, path, *stamp));
            }
            resolved.push(cached);
        }
        let parsed =
            crate::util::parallel_map(&misses, |&(i, path, stamp)| (i, path, stamp, parse(path)));
        if crate::cancel::cancelled() {
            return Vec::new();
        }
        let mut updates = Vec::with_capacity(parsed.len());
        for (i, path, stamp, value) in parsed {
            if crate::cancel::cancelled() {
                return Vec::new();
            }
            let scan = self.insert_with_stamp(path.clone(), stamp, value);
            updates.push((path.clone(), stamp, scan.clone()));
            resolved[i] = Some(scan);
        }
        self.persist_batch_to_disk(provider, version, &updates);
        resolved.into_iter().flatten().collect()
    }

    /// One-time hydration from the local persistent SQLite scan cache so immutable historical
    /// archives (e.g., 1GB+ of Codex `.jsonl.zst` files) are never re-decompressed across app restarts.
    pub fn hydrate_from_disk_once(&self, provider: &str, parser_version: u32) {
        if self.hydrated.load(Ordering::Acquire) {
            return;
        }
        let Some(loaded) = with_store(|store| store.load_provider::<T>(provider, parser_version))
        else {
            return;
        };
        self.hydrated.store(true, Ordering::Release);
        {
            if loaded.is_empty() {
                return;
            }
            if let Ok(mut guard) = self.inner.lock() {
                for (p, stamp, val) in loaded {
                    if guard.entries.len() >= MAX_FILE_CACHE_ENTRIES {
                        break;
                    }
                    let tick = guard.clock.wrapping_add(1);
                    guard.clock = tick;
                    guard
                        .entries
                        .entry(p)
                        .or_insert((stamp, tick, Arc::new(val)));
                }
            }
        }
    }

    /// Persist newly parsed file summaries (zero raw prompt text) to the local SQLite scan cache.
    pub fn persist_batch_to_disk(
        &self,
        provider: &str,
        parser_version: u32,
        entries: &[(PathBuf, FileStamp, Arc<T>)],
    ) {
        if !entries.is_empty() && !crate::cancel::cancelled() {
            with_store(|store| {
                if let Err(error) = store.upsert_batch(provider, parser_version, entries) {
                    tracing::warn!("file cache write failed: {error}");
                }
            });
        }
    }
}

fn is_sqlite_corruption(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

#[derive(Debug)]
struct PersistentScanStore {
    conn: Connection,
}

impl PersistentScanStore {
    fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let conn = match Self::connect_and_init(path) {
            Ok(c) => c,
            Err(err) if is_sqlite_corruption(&err) => {
                for suffix in ["", "-wal", "-shm"] {
                    let mut os = path.as_os_str().to_os_string();
                    os.push(suffix);
                    let _ = fs::remove_file(PathBuf::from(os));
                }
                Self::connect_and_init(path)?
            }
            Err(err) => return Err(err),
        };
        Ok(Self { conn })
    }

    fn connect_and_init(path: &Path) -> Result<Connection, rusqlite::Error> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(3000))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS parsed_files (
                provider TEXT NOT NULL,
                parser_version INTEGER NOT NULL,
                path TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                mtime_ns TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                PRIMARY KEY (provider, path)
            );
            CREATE TABLE IF NOT EXISTS parsed_dbs (
                provider TEXT NOT NULL,
                parser_version INTEGER NOT NULL,
                path TEXT NOT NULL,
                db_size_bytes INTEGER NOT NULL,
                db_mtime_ns TEXT NOT NULL,
                wal_size_bytes INTEGER NOT NULL,
                wal_mtime_ns TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                PRIMARY KEY (provider, path)
            );",
        )?;
        Ok(conn)
    }

    fn prune(&mut self) -> rusqlite::Result<()> {
        for table in ["parsed_files", "parsed_dbs"] {
            let mut query = self
                .conn
                .prepare(&format!("SELECT rowid, path FROM {table}"))?;
            let paths = query.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut missing = Vec::new();
            for item in paths {
                let (id, path) = item?;
                if matches!(Path::new(&path).try_exists(), Ok(false)) {
                    missing.push(id);
                }
            }
            drop(query);
            if missing.is_empty() {
                continue;
            }
            let tx = self.conn.transaction()?;
            let mut delete = tx.prepare(&format!("DELETE FROM {table} WHERE rowid = ?1"))?;
            for id in missing {
                delete.execute([id])?;
            }
            drop(delete);
            tx.commit()?;
        }
        Ok(())
    }

    fn load_provider<T: DeserializeOwned>(
        &self,
        provider: &str,
        parser_version: u32,
    ) -> Vec<(PathBuf, FileStamp, T)> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT path, size_bytes, mtime_ns, payload_json
             FROM parsed_files
             WHERE provider = ?1 AND parser_version = ?2
             ORDER BY length(mtime_ns) DESC, mtime_ns DESC, path LIMIT ?3",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(
            params![
                provider,
                i64::from(parser_version),
                MAX_FILE_CACHE_ENTRIES as i64
            ],
            |row| {
                let path_str: String = row.get(0)?;
                let size_bytes: i64 = row.get(1)?;
                let mtime_str: String = row.get(2)?;
                let payload_json: String = row.get(3)?;
                Ok((path_str, size_bytes, mtime_str, payload_json))
            },
        ) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for row in rows.flatten() {
            let (path_str, size_bytes, mtime_str, payload_json) = row;
            if size_bytes < 0 {
                continue;
            }
            let Ok(mtime_ns) = mtime_str.parse::<u128>() else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<T>(&payload_json) else {
                continue;
            };
            out.push((
                PathBuf::from(path_str),
                FileStamp {
                    len: size_bytes as u64,
                    mtime_ns,
                },
                val,
            ));
        }
        out
    }

    fn upsert_batch<T: Serialize>(
        &mut self,
        provider: &str,
        parser_version: u32,
        entries: &[(PathBuf, FileStamp, Arc<T>)],
    ) -> Result<(), rusqlite::Error> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO parsed_files
                 (provider, parser_version, path, size_bytes, mtime_ns, payload_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for (path, stamp, value) in entries {
                let Some(path_str) = path.to_str() else {
                    continue;
                };
                let Ok(json) = serde_json::to_string(value.as_ref()) else {
                    continue;
                };
                stmt.execute(params![
                    provider,
                    i64::from(parser_version),
                    path_str,
                    stamp.len as i64,
                    stamp.mtime_ns.to_string(),
                    json,
                ])?;
            }
        }
        tx.commit()
    }

    fn load_provider_dbs<T: DeserializeOwned>(
        &self,
        provider: &str,
        parser_version: u32,
    ) -> Vec<(PathBuf, DbStamp, T)> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT path, db_size_bytes, db_mtime_ns, wal_size_bytes, wal_mtime_ns, payload_json
             FROM parsed_dbs
             WHERE provider = ?1 AND parser_version = ?2
             ORDER BY length(db_mtime_ns) DESC, db_mtime_ns DESC, path LIMIT ?3",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(
            params![
                provider,
                i64::from(parser_version),
                MAX_DB_CACHE_ENTRIES as i64
            ],
            |row| {
                let path_str: String = row.get(0)?;
                let db_size: i64 = row.get(1)?;
                let db_mtime: String = row.get(2)?;
                let wal_size: i64 = row.get(3)?;
                let wal_mtime: String = row.get(4)?;
                let payload_json: String = row.get(5)?;
                Ok((
                    path_str,
                    db_size,
                    db_mtime,
                    wal_size,
                    wal_mtime,
                    payload_json,
                ))
            },
        ) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for row in rows.flatten() {
            let (path_str, db_size, db_mtime, wal_size, wal_mtime, payload_json) = row;
            if db_size < 0 {
                continue;
            }
            let Ok(db_mtime_ns) = db_mtime.parse::<u128>() else {
                continue;
            };
            let wal = if wal_size >= 0 {
                let Ok(w_mtime_ns) = wal_mtime.parse::<u128>() else {
                    continue;
                };
                Some(FileStamp {
                    len: wal_size as u64,
                    mtime_ns: w_mtime_ns,
                })
            } else {
                None
            };
            let Ok(val) = serde_json::from_str::<T>(&payload_json) else {
                continue;
            };
            out.push((
                PathBuf::from(path_str),
                DbStamp {
                    db: FileStamp {
                        len: db_size as u64,
                        mtime_ns: db_mtime_ns,
                    },
                    wal,
                },
                val,
            ));
        }
        out
    }

    fn upsert_db<T: Serialize>(
        &mut self,
        provider: &str,
        parser_version: u32,
        path: &Path,
        stamp: DbStamp,
        value: &T,
    ) -> Result<(), rusqlite::Error> {
        let Some(path_str) = path.to_str() else {
            return Ok(());
        };
        let Ok(json) = serde_json::to_string(value) else {
            return Ok(());
        };
        let (wal_size, wal_mtime) = match stamp.wal {
            Some(w) => (w.len as i64, w.mtime_ns.to_string()),
            None => (-1i64, String::new()),
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO parsed_dbs
             (provider, parser_version, path, db_size_bytes, db_mtime_ns, wal_size_bytes, wal_mtime_ns, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                provider,
                i64::from(parser_version),
                path_str,
                stamp.db.len as i64,
                stamp.db.mtime_ns.to_string(),
                wal_size,
                wal_mtime,
                json,
            ],
        )?;
        Ok(())
    }

    fn clear(&self) -> Result<(), rusqlite::Error> {
        self.conn.execute("DELETE FROM parsed_files", [])?;
        self.conn.execute("DELETE FROM parsed_dbs", [])?;
        Ok(())
    }
}

fn evict_oldest_quarter<T>(entries: &mut HashMap<PathBuf, (FileStamp, u64, Arc<T>)>) {
    let target_remove = (entries.len() / 4).max(1);
    let mut ages: Vec<u64> = entries.values().map(|(_, tick, _)| *tick).collect();
    if target_remove >= ages.len() {
        entries.clear();
        return;
    }
    let (_, cutoff, _) = ages.select_nth_unstable(target_remove);
    let cutoff = *cutoff;
    entries.retain(|_, (_, tick, _)| *tick > cutoff);
}

impl<T> Default for FileParseCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-local zero-copy SQLite database snapshot cache keyed by `(db_stamp, wal_stamp)`,
/// with optional SQLite disk persistence so unchanged multi-hundred-MB databases (Cursor,
/// OpenCode, Antigravity summaries) are never re-copied into `%TEMP%` across app restarts.
pub struct DbSnapshotCache<T> {
    entries: Mutex<HashMap<PathBuf, (DbStamp, Arc<T>)>>,
    hydrated: AtomicBool,
}

impl<T> DbSnapshotCache<T> {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            hydrated: AtomicBool::new(false),
        }
    }

    pub fn get_or_load<F>(&self, db_path: &Path, load: F) -> Option<Arc<T>>
    where
        F: FnOnce(&Path) -> Option<T>,
    {
        let stamp = DbStamp::of(db_path)?;
        if let Ok(guard) = self.entries.lock() {
            if let Some((cached_stamp, cached_val)) = guard.get(db_path) {
                if *cached_stamp == stamp {
                    return Some(Arc::clone(cached_val));
                }
            }
        }
        let loaded = Arc::new(load(db_path)?);
        if crate::cancel::cancelled() {
            return None;
        }
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() >= MAX_DB_CACHE_ENTRIES && !guard.contains_key(db_path) {
                guard.clear();
            }
            guard.insert(db_path.to_path_buf(), (stamp, Arc::clone(&loaded)));
        }
        Some(loaded)
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
        self.hydrated.store(false, Ordering::SeqCst);
    }
}

impl<T: Serialize + DeserializeOwned> DbSnapshotCache<T> {
    fn hydrate_from_disk_once(&self, provider: &str, parser_version: u32) {
        if self.hydrated.load(Ordering::Acquire) {
            return;
        }
        let Some(loaded) =
            with_store(|store| store.load_provider_dbs::<T>(provider, parser_version))
        else {
            return;
        };
        self.hydrated.store(true, Ordering::Release);
        {
            if loaded.is_empty() {
                return;
            }
            if let Ok(mut guard) = self.entries.lock() {
                for (p, stamp, val) in loaded {
                    if guard.len() >= MAX_DB_CACHE_ENTRIES {
                        break;
                    }
                    guard.entry(p).or_insert((stamp, Arc::new(val)));
                }
            }
        }
    }

    fn persist_db_to_disk(
        &self,
        provider: &str,
        parser_version: u32,
        db_path: &Path,
        stamp: DbStamp,
        value: &T,
    ) {
        if !crate::cancel::cancelled() {
            with_store(|store| {
                if let Err(error) = store.upsert_db(provider, parser_version, db_path, stamp, value)
                {
                    tracing::warn!("database cache write failed: {error}");
                }
            });
        }
    }

    pub fn get_or_load_persistent<F>(
        &self,
        provider: &str,
        parser_version: u32,
        db_path: &Path,
        load: F,
    ) -> Option<Arc<T>>
    where
        F: FnOnce(&Path) -> Option<T>,
    {
        self.hydrate_from_disk_once(provider, parser_version);
        let stamp = DbStamp::of(db_path)?;
        if let Ok(guard) = self.entries.lock() {
            if let Some((cached_stamp, cached_val)) = guard.get(db_path) {
                if *cached_stamp == stamp {
                    return Some(Arc::clone(cached_val));
                }
            }
        }
        let loaded = Arc::new(load(db_path)?);
        if crate::cancel::cancelled() {
            return None;
        }
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() >= MAX_DB_CACHE_ENTRIES && !guard.contains_key(db_path) {
                guard.clear();
            }
            guard.insert(db_path.to_path_buf(), (stamp, Arc::clone(&loaded)));
        }
        self.persist_db_to_disk(provider, parser_version, db_path, stamp, loaded.as_ref());
        Some(loaded)
    }
}

impl<T> Default for DbSnapshotCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    #[test]
    fn file_cache_returns_same_arc_on_hit_and_invalidates_on_change() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("sample.jsonl");
        fs::write(&file, b"line1\n").unwrap();

        let cache: FileParseCache<usize> = FileParseCache::new();
        let calls = AtomicUsize::new(0);

        let a = cache.get_or_parse(&file, |_| calls.fetch_add(1, Ordering::SeqCst) + 1);
        let b = cache.get_or_parse(&file, |_| calls.fetch_add(1, Ordering::SeqCst) + 1);
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        fs::write(&file, b"line1\nline2\n").unwrap();
        let c = cache.get_or_parse(&file, |_| calls.fetch_add(1, Ordering::SeqCst) + 1);
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn file_cache_evicts_in_memory_when_exceeding_capacity() {
        let cache: FileParseCache<usize> = FileParseCache::new();
        let stamp = FileStamp {
            len: 10,
            mtime_ns: 1,
        };
        for i in 0..=(MAX_FILE_CACHE_ENTRIES + 8) {
            let p = PathBuf::from(format!("virtual-{i}.jsonl"));
            let _ = cache.get_or_parse_with_stamp(&p, stamp, |_| i);
        }
        assert!(cache.len() <= MAX_FILE_CACHE_ENTRIES);
        assert!(cache.len() > MAX_FILE_CACHE_ENTRIES / 2);
    }

    #[test]
    fn db_cache_invalidates_when_wal_changes() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("live.db");
        let wal = wal_path_for(&db);
        fs::write(&db, b"db-v1").unwrap();

        let cache: DbSnapshotCache<usize> = DbSnapshotCache::new();
        let calls = AtomicUsize::new(0);

        let first = cache
            .get_or_load(&db, |_| Some(calls.fetch_add(1, Ordering::SeqCst) + 1))
            .unwrap();
        let second = cache
            .get_or_load(&db, |_| Some(calls.fetch_add(1, Ordering::SeqCst) + 1))
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Creating or growing the sibling `-wal` must invalidate immediately
        fs::write(&wal, b"wal-frame-1").unwrap();
        let third = cache
            .get_or_load(&db, |_| Some(calls.fetch_add(1, Ordering::SeqCst) + 1))
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn scoped_cache_reopens_warm_and_prunes_removed_sources() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("test.db");
        let path = dir.path().join("rollout");
        fs::write(&path, "data").unwrap();
        let stamp = FileStamp::of(&path).unwrap();
        let read = || {
            let mem = FileParseCache::<u64>::new();
            mem.hydrate_from_disk_once("test", 1);
            mem.get_if_fresh(&path, stamp)
        };
        {
            let store = ScanCache::open(&db).unwrap();
            ScanCache::scope(Some(&store), || {
                FileParseCache::new().persist_batch_to_disk(
                    "test",
                    1,
                    &[(path.clone(), stamp, Arc::new(42u64))],
                );
            });
        }
        assert!(read().is_none());
        let warm = || ScanCache::scope(Some(&ScanCache::open(&db).unwrap()), read);
        assert_eq!(warm().as_deref(), Some(&42));
        fs::remove_file(&path).unwrap();
        assert!(warm().is_none());
    }

    #[test]
    fn persistent_scan_store_roundtrips_and_invalidates_on_version_bump() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("scan_cache.sqlite3");
        // Corrupt file should auto-recover on open
        fs::write(&db, b"corrupt-header").unwrap();

        let mut store = PersistentScanStore::open(&db).unwrap();
        let stamp = FileStamp {
            len: 4242,
            mtime_ns: 1_795_000_000_123_456_789,
        };
        let p = PathBuf::from("D:\\fake\\rollout.jsonl.zst");
        store
            .upsert_batch("codex", 1, &[(p.clone(), stamp, Arc::new(99u64))])
            .unwrap();

        let loaded: Vec<(PathBuf, FileStamp, u64)> = store.load_provider("codex", 1);
        assert_eq!(loaded, vec![(p, stamp, 99u64)]);
        // Bumping parser_version cleanly misses old entries
        let stale: Vec<(PathBuf, FileStamp, u64)> = store.load_provider("codex", 2);
        assert!(stale.is_empty());

        // DB snapshot persistence roundtrip with WAL stamp
        let db_key = PathBuf::from("D:\\fake\\state.vscdb");
        let db_stamp = DbStamp {
            db: stamp,
            wal: Some(FileStamp {
                len: 8192,
                mtime_ns: 1_795_000_000_999_000_000,
            }),
        };
        store
            .upsert_db("cursor", 1, &db_key, db_stamp, &123u64)
            .unwrap();
        let loaded_dbs: Vec<(PathBuf, DbStamp, u64)> = store.load_provider_dbs("cursor", 1);
        assert_eq!(loaded_dbs, vec![(db_key, db_stamp, 123u64)]);
        assert!(store.load_provider_dbs::<u64>("cursor", 2).is_empty());
    }

    #[test]
    fn resolve_files_returns_empty_without_persisting_when_cancelled_mid_batch() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("cancel-cache.db");
        let cached_path = dir.path().join("a.jsonl");
        let miss_path = dir.path().join("b.jsonl");
        fs::write(&cached_path, "a").unwrap();
        fs::write(&miss_path, "b").unwrap();
        let cached_stamp = FileStamp::of(&cached_path).unwrap();
        let miss_stamp = FileStamp::of(&miss_path).unwrap();

        let mem = FileParseCache::<u64>::new();
        let _ = mem.insert_with_stamp(cached_path.clone(), cached_stamp, 1);

        let token = crate::cancel::CancellationToken::new();
        let store = ScanCache::open(&db).unwrap();
        let resolved = ScanCache::scope(Some(&store), || {
            crate::cancel::run(Some(&token), || {
                // Cancel before resolving the miss -> must NOT return a partial vec containing only the hit.
                token.cancel();
                mem.resolve_files(
                    "test",
                    1,
                    &[(cached_path.clone(), cached_stamp), (miss_path, miss_stamp)],
                    |_| 2,
                )
            })
        });
        assert!(resolved.is_empty());
    }
}
