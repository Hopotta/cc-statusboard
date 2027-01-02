use crate::model::AgentId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CONFIG_SCHEMA_VERSION: u32 = 3;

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
pub struct SystemFont {
    pub family: String,
    pub regular: String,
    pub emphasis: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_font: Option<Box<SystemFont>>,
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

    // Desktop Companion: Global shortcut, Alerts & Guardrails, Workspace Actions
    #[serde(default = "default_true")]
    pub global_shortcut_enabled: bool,
    #[serde(default = "default_global_shortcut")]
    pub global_shortcut: String,
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default = "default_true")]
    pub notify_task_complete: bool,
    #[serde(default = "default_task_complete_min_secs")]
    pub task_complete_min_secs: u64,
    #[serde(default)]
    pub daily_budget_usd: Option<f64>,
    #[serde(default = "default_true")]
    pub notify_burn_spike: bool,
    #[serde(default = "default_burn_spike_usd_5m")]
    pub burn_spike_usd_5m: f64,
    #[serde(default = "default_true")]
    pub notify_context_high: bool,
    #[serde(default = "default_context_alert_pct")]
    pub context_alert_pct: u8,
    #[serde(default = "default_auto_tool")]
    pub preferred_editor: String,
    #[serde(default = "default_auto_tool")]
    pub preferred_terminal: String,
    #[serde(default = "default_true")]
    pub export_live_status_json: bool,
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
fn default_global_shortcut() -> String {
    "Alt+Shift+S".to_string()
}
fn default_task_complete_min_secs() -> u64 {
    45
}
fn default_burn_spike_usd_5m() -> f64 {
    2.0
}
pub const CONTEXT_ALERT_RANGE: std::ops::RangeInclusive<u8> = 50..=99;

fn default_context_alert_pct() -> u8 {
    85
}
fn default_auto_tool() -> String {
    "auto".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            locale: default_locale(),
            main_font: None,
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
            global_shortcut_enabled: true,
            global_shortcut: default_global_shortcut(),
            notifications_enabled: true,
            notify_task_complete: true,
            task_complete_min_secs: default_task_complete_min_secs(),
            daily_budget_usd: None,
            notify_burn_spike: true,
            burn_spike_usd_5m: default_burn_spike_usd_5m(),
            notify_context_high: true,
            context_alert_pct: default_context_alert_pct(),
            preferred_editor: default_auto_tool(),
            preferred_terminal: default_auto_tool(),
            export_live_status_json: true,
        }
    }
}
