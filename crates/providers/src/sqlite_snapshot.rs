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
pub struct SqliteSnapshot {
    _temp_dir: TempDir,
    conn: Connection,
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
            _temp_dir: temp_dir,
            conn,
        })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }
}
