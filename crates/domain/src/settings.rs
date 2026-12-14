use crate::model::AgentId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CONFIG_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshMode {
    Smart,
    Poll,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseBehavior {
    Tray,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutScheme {
    A,
    B,
    C,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default = "default_scheme")]
    pub scheme: LayoutScheme,
    #[serde(default = "default_theme")]
    pub theme: ThemePreference,
    #[serde(default = "default_refresh_mode")]
    pub mode: RefreshMode,
    #[serde(default = "default_interval_seconds")]
    pub interval_seconds: u64,
    #[serde(default = "default_true")]
    pub tray_eco_mode: bool,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default = "default_close_behavior")]
    pub close_behavior: CloseBehavior,
    #[serde(default = "default_true")]
    pub approx_usd_prefix: bool,
    #[serde(default = "default_true")]
    pub auto_daily_pricing_sync: bool,
    #[serde(default)]
    pub custom_paths: BTreeMap<AgentId, String>,
}

fn default_schema_version() -> u32 {
    CONFIG_SCHEMA_VERSION
}
fn default_locale() -> String {
    "zh-CN".to_string()
}
fn default_scheme() -> LayoutScheme {
    LayoutScheme::B
}
fn default_theme() -> ThemePreference {
    ThemePreference::System
}
fn default_refresh_mode() -> RefreshMode {
    RefreshMode::Smart
}
fn default_interval_seconds() -> u64 {
    5
}
fn default_true() -> bool {
    true
}
fn default_close_behavior() -> CloseBehavior {
    CloseBehavior::Tray
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            locale: default_locale(),
            scheme: LayoutScheme::B,
            theme: ThemePreference::System,
            mode: RefreshMode::Smart,
            interval_seconds: 5,
            tray_eco_mode: true,
            autostart: false,
            close_behavior: CloseBehavior::Tray,
            approx_usd_prefix: true,
            auto_daily_pricing_sync: true,
            custom_paths: BTreeMap::new(),
        }
    }
}
