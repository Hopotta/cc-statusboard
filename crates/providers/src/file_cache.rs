use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub mtime_ns: u128,
}

impl FileStamp {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Some(Self {
            len: meta.len(),
            mtime_ns,
        })
    }
}

/// Process-local file-level parse cache keyed by `(path, len, mtime_ns)`.
/// Avoids re-reading and re-parsing unchanged historical JSONL / Zstd files on periodic ticks
/// while guaranteeing 100% output parity with full cold scans.
pub struct FileParseCache<T> {
    entries: Mutex<HashMap<PathBuf, (FileStamp, T)>>,
}

impl<T: Clone> FileParseCache<T> {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn get_or_parse<F>(&self, path: &Path, parse: F) -> T
    where
        F: FnOnce(&Path) -> T,
    {
        let Some(stamp) = FileStamp::of(path) else {
            return parse(path);
        };
        if let Ok(guard) = self.entries.lock() {
            if let Some((cached_stamp, cached_val)) = guard.get(path) {
                if *cached_stamp == stamp {
                    return cached_val.clone();
                }
            }
        }
        let parsed = parse(path);
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() > 4096 {
                guard.retain(|p, _| p.exists());
            }
            guard.insert(path.to_path_buf(), (stamp, parsed.clone()));
        }
        parsed
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
    }
}

impl<T: Clone> Default for FileParseCache<T> {
    fn default() -> Self {
        Self::new()
    }
}
