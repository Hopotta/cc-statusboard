use chrono::Utc;
use rusqlite::{params, Connection};
use statusboard_domain::TelemetrySnapshot;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const CACHE_SCHEMA_VERSION: i64 = 4;
/// Oldest snapshot schema version whose JSON remains backward-compatible via `#[serde(default)]`.
/// Keeping v2 readable lets upgrades render cached telemetry immediately while background scans
/// enrich and re-persist the row at `CACHE_SCHEMA_VERSION`.
pub const MIN_COMPATIBLE_CACHE_SCHEMA_VERSION: i64 = 2;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Persistent SQLite WAL store for `<300ms` cold-start snapshots.
pub struct SnapshotStore {
    db_path: PathBuf,
    conn: Connection,
}

impl SnapshotStore {
    pub fn open(db_path: PathBuf) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        match Self::open_and_init(&db_path) {
            Ok(conn) => Ok(Self { db_path, conn }),
            Err(err) => {
                tracing::warn!("cache DB unhealthy ({err}); quarantining and rebuilding");
                Self::quarantine_corrupt_path(&db_path)?;
                let conn = Self::open_and_init(&db_path)?;
                Ok(Self { db_path, conn })
            }
        }
    }

    fn connect(db_path: &Path) -> Result<Connection, rusqlite::Error> {
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(std::time::Duration::from_millis(3000))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(conn)
    }

    fn open_and_init(db_path: &Path) -> Result<Connection, StorageError> {
        let conn = Self::connect(db_path)?;
        // Note: `PRAGMA quick_check` is intentionally skipped on normal startup for `<300ms` cold-start;
        // any structural corruption surfaces immediately on schema init or first query and triggers quarantine.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS snapshot_sessions (
                session_key TEXT PRIMARY KEY,
                payload_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS ui_snapshots (
                id TEXT PRIMARY KEY,
                schema_version INTEGER NOT NULL,
                updated_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
            );",
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?1)",
            params![CACHE_SCHEMA_VERSION.to_string()],
        )?;
        Ok(conn)
    }

    fn quarantine_corrupt_path(db_path: &Path) -> Result<(), StorageError> {
        let stamp = Utc::now().format("%Y%m%d%H%M%S");
        for suffix in ["", "-wal", "-shm"] {
            let src = PathBuf::from(format!("{}{}", db_path.display(), suffix));
            if src.exists() {
                let dst = PathBuf::from(format!("{}.corrupt-{stamp}{suffix}", db_path.display()));
                let _ = fs::rename(&src, &dst);
            }
        }
        Ok(())
    }

    /// Cold-start cache load: returns the latest compatible persisted snapshot in a few milliseconds.
    pub fn load_latest_snapshot(&self) -> Result<Option<TelemetrySnapshot>, StorageError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT payload_json, schema_version FROM ui_snapshots
             WHERE id = 'latest' AND schema_version >= ?1 AND schema_version <= ?2",
        )?;
        let mut rows = stmt.query(params![
            MIN_COMPATIBLE_CACHE_SCHEMA_VERSION,
            CACHE_SCHEMA_VERSION
        ])?;
        if let Some(row) = rows.next()? {
            let json_str: String = row.get(0)?;
            let mut snapshot: TelemetrySnapshot = if row.get::<_, i64>(1)? < 4 {
                serde_json::from_str(&json_str)?
            } else {
                let (mut header, keys): (TelemetrySnapshot, Vec<String>) =
                    serde_json::from_str(&json_str)?;
                let mut query = self.conn.prepare_cached(
                    "SELECT payload_json FROM snapshot_sessions WHERE session_key = ?1",
                )?;
                header.sessions.reserve(keys.len());
                for key in keys {
                    let json: String = query.query_row([key], |r| r.get(0))?;
                    header.sessions.push(serde_json::from_str(&json)?);
                }
                header
            };
            snapshot.from_cache = true;
            return Ok(Some(snapshot));
        }
        Ok(None)
    }

    /// Cold-start cache load with automatic self-healing: if the persisted `payload_json` row
    /// is corrupt or fails deserialization, logs a warning and clears the corrupt cache row.
    pub fn load_latest_snapshot_or_recover(&self) -> Option<TelemetrySnapshot> {
        match self.load_latest_snapshot() {
            Ok(snap) => snap,
            Err(err) => {
                tracing::warn!("cached snapshot unreadable ({err}); clearing corrupt cache row");
                let _ = self.clear_cache();
                None
            }
        }
    }

    pub fn save_latest_snapshot(&self, snapshot: &TelemetrySnapshot) -> Result<(), StorageError> {
        // Keep order in the small header. Moving a row to the top must not
        // rewrite every intervening transcript summary.
        let header = TelemetrySnapshot {
            schema_version: snapshot.schema_version,
            generated_at: snapshot.generated_at.clone(),
            from_cache: snapshot.from_cache,
            scan_duration_ms: snapshot.scan_duration_ms,
            agents: snapshot.agents.clone(),
            sessions: Vec::new(),
            daily_series: snapshot.daily_series.clone(),
            hourly_tasks_by_agent: snapshot.hourly_tasks_by_agent.clone(),
            prompt_category_counts_by_agent: snapshot.prompt_category_counts_by_agent.clone(),
            filter_stats: snapshot.filter_stats.clone(),
            min_date: snapshot.min_date.clone(),
            max_date: snapshot.max_date.clone(),
        };
        let tx = self.conn.unchecked_transaction()?;
        let mut stale = tx
            .prepare("SELECT session_key FROM snapshot_sessions")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        let mut keys = Vec::with_capacity(snapshot.sessions.len());
        let mut occurrences = std::collections::HashMap::new();
        {
            let mut save = tx.prepare_cached(
                "INSERT INTO snapshot_sessions(session_key, payload_json) VALUES (?1, ?2)
                 ON CONFLICT(session_key) DO UPDATE SET payload_json = excluded.payload_json
                 WHERE snapshot_sessions.payload_json <> excluded.payload_json",
            )?;
            for session in &snapshot.sessions {
                let count = occurrences
                    .entry((session.agent_id, &session.id))
                    .or_insert(0usize);
                let key = format!("{}:{}:{}", session.agent_id.as_str(), count, session.id);
                *count += 1;
                stale.remove(&key);
                save.execute(params![key, serde_json::to_string(session)?])?;
                keys.push(key);
            }
            let mut delete =
                tx.prepare_cached("DELETE FROM snapshot_sessions WHERE session_key = ?1")?;
            for key in stale {
                delete.execute([key])?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO ui_snapshots (id, schema_version, updated_at, payload_json)
             VALUES ('latest', ?1, ?2, ?3)",
            params![
                CACHE_SCHEMA_VERSION,
                &snapshot.generated_at,
                serde_json::to_string(&(header, keys))?
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn clear_cache(&self) -> Result<(), StorageError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM ui_snapshots", [])?;
        tx.execute("DELETE FROM snapshot_sessions", [])?;
        tx.commit()?;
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
            schema_version: 3,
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

        let mut snap = snap;
        for id in ["one", "two"] {
            snap.sessions.push(serde_json::from_value(serde_json::json!({
                "id":id, "agentId":"codex","project":"fixture","projectPath":"","modelId":"unknown",
                "startedAt":"","lastActiveAt":"","tasks":1,"activeSeconds":0,"subagentFiles":0,
                "tokens":statusboard_domain::TokenBuckets::default(),
                "tokenCompleteness":statusboard_domain::TokenCompleteness::Exact,
                "topTools":[],"promptCategory":"","timeline":[]
            })).unwrap());
        }
        store.save_latest_snapshot(&snap).unwrap();
        store
            .conn
            .execute_batch(
                "CREATE TEMP TABLE writes(id TEXT);
            CREATE TEMP TRIGGER touched AFTER UPDATE ON snapshot_sessions BEGIN
              INSERT INTO writes VALUES(new.session_key); END;",
            )
            .unwrap();
        snap.sessions.swap(0, 1);
        snap.sessions[0].tasks += 1;
        store.save_latest_snapshot(&snap).unwrap();
        let writes: i64 = store
            .conn
            .query_row("SELECT count(*) FROM writes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(writes, 1);
        assert_eq!(
            store.load_latest_snapshot().unwrap().unwrap().sessions,
            snap.sessions
        );
        snap.sessions.pop();
        store.save_latest_snapshot(&snap).unwrap();
        let count: i64 = store
            .conn
            .query_row("SELECT count(*) FROM snapshot_sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);

        // Corrupt the stored payload_json -> load_latest_snapshot_or_recover must self-heal and clear row
        store
            .conn
            .execute(
                "UPDATE ui_snapshots SET payload_json = '{corrupt json' WHERE id = 'latest'",
                [],
            )
            .unwrap();
        assert!(store.load_latest_snapshot().is_err());
        assert!(store.load_latest_snapshot_or_recover().is_none());
        assert!(store.load_latest_snapshot().unwrap().is_none());
    }

    #[test]
    fn loads_backward_compatible_v2_snapshot_and_ignores_ancient_v1() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("upgrade.sqlite3");
        let store = SnapshotStore::open(db).unwrap();

        let v2_json = serde_json::json!({
            "schemaVersion": 2,
            "generatedAt": "2026-12-22T03:34:45Z",
            "fromCache": false,
            "scanDurationMs": 88,
            "agents": [],
            "sessions": [],
            "dailySeries": [],
            "hourlyTasksByAgent": {},
            "promptCategoryCountsByAgent": {},
            "filterStats": { "userEntries": 0, "toolResult": 0, "isMeta": 0, "injected": 0, "tasks": 0 },
            "minDate": "2026-12-01",
            "maxDate": "2026-12-22"
        })
        .to_string();

        // v2 row must load cleanly on v3 startup so users never see an empty dashboard after upgrading
        store
            .conn
            .execute(
                "INSERT OR REPLACE INTO ui_snapshots (id, schema_version, updated_at, payload_json)
                 VALUES ('latest', 2, '2026-12-22T03:34:45Z', ?1)",
                params![v2_json],
            )
            .unwrap();
        let loaded = store.load_latest_snapshot().unwrap().unwrap();
        assert!(loaded.from_cache);
        assert_eq!(loaded.schema_version, 2);
        assert_eq!(loaded.scan_duration_ms, 88);

        // v1 row is outside the compatible range and must be ignored
        store
            .conn
            .execute(
                "UPDATE ui_snapshots SET schema_version = 1 WHERE id = 'latest'",
                [],
            )
            .unwrap();
        assert!(store.load_latest_snapshot().unwrap().is_none());
    }
}
