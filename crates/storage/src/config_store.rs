use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use statusboard_domain::{AppSettings, ModelRateCard};
use statusboard_pricing::PricingSyncMeta;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPricingCache {
    pub meta: PricingSyncMeta,
    pub remote_rates: BTreeMap<String, ModelRateCard>,
}

/// Crash-safe atomic JSON writer: write temp file -> `sync_all` -> rename over target.
pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = path.with_extension("json.tmp");
    let serialized = serde_json::to_vec_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    {
        let mut f = File::create(&tmp_path)?;
        f.write_all(&serialized)?;
        f.sync_all()?;
    }
    // On Windows, `fs::rename` fails if destination exists on older filesystems/locks; remove fallback
    if fs::rename(&tmp_path, path).is_err() {
        let _ = fs::remove_file(path);
        fs::rename(&tmp_path, path)?;
    }
    Ok(())
}

fn read_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> T {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => T::default(),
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
}
