use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use statusboard_domain::{AppSettings, ModelRateCard, WindowGeometry};
use statusboard_pricing::PricingSyncMeta;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub log_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve_default() -> Self {
        let config_dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("cc-statusboard");
        let local_dir = dirs::data_local_dir()
            .unwrap_or_else(|| config_dir.clone())
            .join("cc-statusboard");
        let log_dir = local_dir.join("logs");
        Self {
            config_dir,
            cache_dir: local_dir,
            log_dir,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn pricing_overrides_file(&self) -> PathBuf {
        self.config_dir.join("user_pricing_overrides.json")
    }

    pub fn remote_pricing_cache_file(&self) -> PathBuf {
        self.cache_dir.join("remote_pricing_cache.json")
    }

    pub fn cache_db_file(&self) -> PathBuf {
        self.cache_dir.join("cache.sqlite3")
    }

    pub fn window_state_file(&self) -> PathBuf {
        self.config_dir.join("window_state.json")
    }

    pub fn live_status_file(&self) -> PathBuf {
        self.cache_dir.join("live_status.json")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPricingCache {
    pub meta: PricingSyncMeta,
    pub remote_rates: BTreeMap<String, ModelRateCard>,
}

/// Crash-safe atomic JSON writer: unique temp file in target directory -> `sync_all` -> atomic `persist`.
pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let serialized = serde_json::to_vec_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(&serialized)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn read_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> T {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(_) => return T::default(),
    };
    match serde_json::from_str(&raw) {
        Ok(val) => val,
        Err(err) => {
            let stamp = Utc::now().format("%Y%m%d%H%M%S");
            let backup = PathBuf::from(format!("{}.corrupt-{stamp}", path.display()));
            if let Err(rename_err) = fs::rename(path, &backup) {
                tracing::warn!(
                    path = %path.display(),
                    "corrupt JSON config ({err}); failed to quarantine backup: {rename_err}"
                );
            } else {
                tracing::warn!(
                    path = %path.display(),
                    backup = %backup.display(),
                    "corrupt JSON config ({err}); quarantined original and restored defaults"
                );
            }
            T::default()
        }
    }
}

pub struct ConfigStore {
    paths: AppPaths,
}

impl ConfigStore {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn load_settings(&self) -> AppSettings {
        read_json_or_default(&self.paths.settings_file())
    }

    pub fn save_settings(&self, settings: &AppSettings) -> std::io::Result<()> {
        atomic_write_json(&self.paths.settings_file(), settings)
    }

    pub fn load_pricing_overrides(&self) -> BTreeMap<String, ModelRateCard> {
        read_json_or_default(&self.paths.pricing_overrides_file())
    }

    pub fn save_pricing_overrides(
        &self,
        overrides: &BTreeMap<String, ModelRateCard>,
    ) -> std::io::Result<()> {
        atomic_write_json(&self.paths.pricing_overrides_file(), overrides)
    }

    pub fn load_remote_pricing_cache(&self) -> Option<StoredPricingCache> {
        let raw = fs::read_to_string(self.paths.remote_pricing_cache_file()).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_remote_pricing_cache(&self, cache: &StoredPricingCache) -> std::io::Result<()> {
        atomic_write_json(&self.paths.remote_pricing_cache_file(), cache)
    }

    pub fn load_window_geometry(&self) -> Option<WindowGeometry> {
        let raw = fs::read_to_string(self.paths.window_state_file()).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_window_geometry(&self, geom: &WindowGeometry) -> std::io::Result<()> {
        atomic_write_json(&self.paths.window_state_file(), geom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn atomic_write_replaces_safely_and_corrupt_json_is_quarantined() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("settings.json");

        let s = AppSettings {
            locale: "en".into(),
            ..Default::default()
        };
        atomic_write_json(&target, &s).unwrap();
        let loaded: AppSettings = read_json_or_default(&target);
        assert_eq!(loaded.locale, "en");

        // Corrupt the JSON file -> read_json_or_default must back up `.corrupt-*` and return default
        fs::write(&target, b"{ not valid json").unwrap();
        let recovered: AppSettings = read_json_or_default(&target);
        assert_eq!(recovered.locale, "zh-CN");
        let backups: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1);
    }
}
