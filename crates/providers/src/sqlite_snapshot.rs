use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("source database not found: {0}")]
    NotFound(PathBuf),
    #[error("failed to copy sqlite database snapshot: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to open sqlite snapshot: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Zero-lock SQLite WAL snapshot handle.
/// Copies `<db>` and optional `<db>-wal` into an isolated temp directory (omitting `-shm`),
/// so running agents (Cursor, OpenCode, Antigravity) are NEVER write-locked or disturbed.
///
/// INVARIANT: `conn` MUST be declared BEFORE `_temp_dir`. Rust drops struct fields in
/// declaration order; on Windows, `TempDir::drop` fails silently if the SQLite file handle
/// inside `conn` is still open.
pub struct SqliteSnapshot {
    conn: Connection,
    _temp_dir: TempDir,
}

impl SqliteSnapshot {
    pub fn open(source_db: &Path) -> Result<Self, SnapshotError> {
        if !source_db.exists() {
            return Err(SnapshotError::NotFound(source_db.to_path_buf()));
        }
        let temp_dir = TempDir::new()?;
        let file_name = source_db
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("snapshot.db");
        let dest_db = temp_dir.path().join(file_name);
        fs::copy(source_db, &dest_db)?;

        // Copy sibling `-wal` if present; intentionally omit `-shm` so SQLite reconstructs
        // the WAL index cleanly inside the isolated temp directory without touching live files.
        let wal_src = PathBuf::from(format!("{}-wal", source_db.display()));
        let has_wal = wal_src.exists();
        if has_wal {
            let wal_dest = temp_dir.path().join(format!("{file_name}-wal"));
            let _ = fs::copy(&wal_src, &wal_dest);
        }

        // If a `-wal` file was copied, SQLite must open our isolated temp copy with READ_WRITE
        // to replay WAL frames and build a local temp `-shm`. Original files remain untouched.
        let flags = if has_wal {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
        };

        let conn = Connection::open_with_flags(&dest_db, flags)?;
        let _ = conn.busy_timeout(std::time::Duration::from_millis(250));
        Ok(Self {
            conn,
            _temp_dir: temp_dir,
        })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    #[cfg(test)]
    pub(crate) fn temp_dir_path(&self) -> &Path {
        self._temp_dir.path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_snapshot_releases_sqlite_handles_and_cleans_temp_dir() {
        let src_dir = TempDir::new().unwrap();
        let db_path = src_dir.path().join("live_wal.db");

        // Keep an active WAL writer open while taking a snapshot to simulate a running IDE/agent.
        let writer = Connection::open(&db_path).unwrap();
        writer
            .pragma_update(None, "journal_mode", "WAL")
            .unwrap();
        writer
            .execute_batch(
                "CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT);
                 INSERT INTO kv VALUES ('a', '1');",
            )
            .unwrap();

        let snap = SqliteSnapshot::open(&db_path).unwrap();
        let leaked_candidate = snap.temp_dir_path().to_path_buf();
        assert!(leaked_candidate.exists());

        let count: i64 = snap
            .conn()
            .query_row("SELECT COUNT(*) FROM kv", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);

        drop(snap);
        assert!(
            !leaked_candidate.exists(),
            "SqliteSnapshot temp directory leaked after drop: {}",
            leaked_candidate.display()
        );
        drop(writer);
    }
}
