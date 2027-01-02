use crate::file_cache::wal_path_for;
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

fn copy_stream(input: &mut fs::File, output: &mut fs::File) -> std::io::Result<()> {
    use std::io::{Read, Write};
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        if crate::cancel::cancelled() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..n])?;
    }
}

fn copy_snapshot_file(source: &Path, dest: &Path) -> std::io::Result<()> {
    if crate::cancel::cancelled() {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    let mut input = fs::File::open(source)?;
    let mut output = fs::File::create(dest)?;
    copy_stream(&mut input, &mut output)
}

fn copy_optional_wal(wal_src: &Path, wal_dest: &Path) -> std::io::Result<bool> {
    if crate::cancel::cancelled() {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    let mut input = match fs::File::open(wal_src) {
        Ok(file) => file,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ) || e.raw_os_error() == Some(32) =>
        {
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    let copy = (|| -> std::io::Result<()> {
        let mut output = fs::File::create(wal_dest)?;
        copy_stream(&mut input, &mut output)
    })();
    match copy {
        Ok(()) => Ok(true),
        Err(e) => {
            let _ = fs::remove_file(wal_dest);
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(false)
            } else {
                Err(e)
            }
        }
    }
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
        copy_snapshot_file(source_db, &dest_db).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SnapshotError::NotFound(source_db.to_path_buf())
            } else {
                SnapshotError::Io(e)
            }
        })?;

        // Copy sibling `-wal` if present; intentionally omit `-shm` so SQLite reconstructs
        // the WAL index cleanly inside the isolated temp directory without touching live files.
        let wal_src = wal_path_for(source_db);
        let wal_dest = temp_dir.path().join(format!("{file_name}-wal"));
        let copied_wal = copy_optional_wal(&wal_src, &wal_dest)?;

        // If a `-wal` file was copied, SQLite must open our isolated temp copy with READ_WRITE
        // to replay WAL frames and build a local temp `-shm`. Original files remain untouched.
        let flags = if copied_wal {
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
    fn cancelled_copy_leaves_source_intact() {
        let dir = TempDir::new().unwrap();
        let source = dir.path().join("original.db");
        fs::write(&source, b"unchanged").unwrap();
        let token = crate::cancel::CancellationToken::new();
        token.cancel();
        let result = crate::cancel::run(Some(&token), || SqliteSnapshot::open(&source));
        assert!(
            matches!(result,Err(SnapshotError::Io(e)) if e.kind()==std::io::ErrorKind::Interrupted)
        );
        assert_eq!(fs::read(source).unwrap(), b"unchanged");
    }

    #[test]
    fn missing_wal_falls_back_without_failing_snapshot() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("plain.db");
        let writer = Connection::open(&db_path).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT);
                 INSERT INTO kv VALUES ('k', 'v');",
            )
            .unwrap();
        drop(writer);

        let wal_src = wal_path_for(&db_path);
        assert!(!wal_src.exists());
        let wal_dest = dir.path().join("copied-wal");
        assert!(!copy_optional_wal(&wal_src, &wal_dest).unwrap());
        assert!(!wal_dest.exists());

        let snap = SqliteSnapshot::open(&db_path).unwrap();
        let value: String = snap
            .conn()
            .query_row("SELECT v FROM kv WHERE k = 'k'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(value, "v");
    }

    #[test]
    fn cancelled_wal_copy_returns_interrupted_instead_of_falling_back() {
        let dir = TempDir::new().unwrap();
        let wal_src = dir.path().join("missing.db-wal");
        let wal_dest = dir.path().join("dest.db-wal");
        let token = crate::cancel::CancellationToken::new();
        token.cancel();

        let err = crate::cancel::run(Some(&token), || copy_optional_wal(&wal_src, &wal_dest))
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
        assert!(!wal_dest.exists());
    }

    #[test]
    fn dropping_snapshot_releases_sqlite_handles_and_cleans_temp_dir() {
        let src_dir = TempDir::new().unwrap();
        let db_path = src_dir.path().join("live_wal.db");

        // Keep an active WAL writer open while taking a snapshot to simulate a running IDE/agent.
        let writer = Connection::open(&db_path).unwrap();
        writer.pragma_update(None, "journal_mode", "WAL").unwrap();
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
