use chrono::Utc;
use rusqlite::{params, Connection};
use statusboard_domain::TelemetrySnapshot;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const CACHE_SCHEMA_VERSION: i64 = 2;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Persistent SQLite WAL store for `<300ms` cold-start snapshots and incremental file cursors.
pub struct SnapshotStore {
    db_path: PathBuf,
}

impl SnapshotStore {
    pub fn open(db_path: PathBuf) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let store = Self { db_path };
        if let Err(err) = store.init_schema() {
            tracing::warn!("cache DB unhealthy ({err}); quarantining and rebuilding");
            store.quarantine_corrupt()?;
            store.init_schema()?;
        }
        Ok(store)
    }

    fn connect(&self) -> Result<Connection, rusqlite::Error> {
        let conn = Connection::open(&self.db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_millis(1500))?;
        Ok(conn)
    }

    fn init_schema(&self) -> Result<(), StorageError> {
        let conn = self.connect()?;
        let integrity: String = conn.pragma_query_value(None, "quick_check", |r| r.get(0))?;
        if integrity != "ok" {
            return Err(StorageError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
                Some(integrity),
            )));
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS ui_snapshots (
                id TEXT PRIMARY KEY,
                schema_version INTEGER NOT NULL,
                updated_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS file_cursors (
                path TEXT PRIMARY KEY,
                agent_id TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                mtime_ns INTEGER NOT NULL,
                head_hash TEXT NOT NULL,
                byte_offset INTEGER NOT NULL
            );",
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?1)",
            params![CACHE_SCHEMA_VERSION.to_string()],
        )?;
        Ok(())
    }

    fn quarantine_corrupt(&self) -> Result<(), StorageError> {
        let stamp = Utc::now().format("%Y%m%d%H%M%S");
        for suffix in ["", "-wal", "-shm"] {
            let src = PathBuf::from(format!("{}{}", self.db_path.display(), suffix));
            if src.exists() {
                let dst = PathBuf::from(format!("{}.corrupt-{stamp}{suffix}", self.db_path.display()));
                let _ = fs::rename(&src, &dst);
            }
        }
        Ok(())
    }

    /// Cold-start cache load: returns the latest persisted snapshot in a few milliseconds.
    pub fn load_latest_snapshot(&self) -> Result<Option<TelemetrySnapshot>, StorageError> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM ui_snapshots WHERE id = 'latest' AND schema_version = ?1",
        )?;
        let mut rows = stmt.query(params![CACHE_SCHEMA_VERSION])?;
        if let Some(row) = rows.next()? {
            let json_str: String = row.get(0)?;
            let mut snapshot: TelemetrySnapshot = serde_json::from_str(&json_str)?;
            snapshot.from_cache = true;
            return Ok(Some(snapshot));
        }
        Ok(None)
    }

    pub fn save_latest_snapshot(&self, snapshot: &TelemetrySnapshot) -> Result<(), StorageError> {
        let conn = self.connect()?;
        let payload = serde_json::to_string(snapshot)?;
        conn.execute(
            "INSERT OR REPLACE INTO ui_snapshots (id, schema_version, updated_at, payload_json)
             VALUES ('latest', ?1, ?2, ?3)",
            params![CACHE_SCHEMA_VERSION, &snapshot.generated_at, payload],
        )?;
        Ok(())
    }

    pub fn clear_cache(&self) -> Result<(), StorageError> {
        let conn = self.connect()?;
        conn.execute_batch("DELETE FROM ui_snapshots; DELETE FROM file_cursors;")?;
        Ok(())
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use statusboard_domain::FilterStats;
    use std::collections::BTreeMap;
    use tempfile::TempDir;

    #[test]
    fn roundtrips_snapshot_and_recovers_from_corruption() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("cache.sqlite3");
        // Write garbage first to verify auto-quarantine
        fs::write(&db, b"not a valid sqlite database").unwrap();

        let store = SnapshotStore::open(db.clone()).unwrap();
        assert!(store.load_latest_snapshot().unwrap().is_none());

        let snap = TelemetrySnapshot {
            schema_version: 2,
            generated_at: "2026-12-14T08:00:00Z".into(),
            from_cache: false,
            scan_duration_ms: 42,
            agents: Vec::new(),
            sessions: Vec::new(),
            daily_series: Vec::new(),
            hourly_tasks_by_agent: BTreeMap::new(),
            prompt_category_counts_by_agent: BTreeMap::new(),
            filter_stats: FilterStats::default(),
            min_date: "2026-12-01".into(),
            max_date: "2026-12-14".into(),
        };
        store.save_latest_snapshot(&snap).unwrap();
        let loaded = store.load_latest_snapshot().unwrap().unwrap();
        assert!(loaded.from_cache);
        assert_eq!(loaded.scan_duration_ms, 42);
    }
}
