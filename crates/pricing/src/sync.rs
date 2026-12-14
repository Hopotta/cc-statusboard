use crate::catalog::PricingCatalog;
use crate::normalize::parse_model_identity;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use statusboard_domain::{ModelRateCard, PricingStatus};
use std::collections::BTreeMap;
use std::io::Read;
use std::time::Duration;

const SYNC_TIMEOUT_SECS: u64 = 8;
const MAX_FEED_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingSyncMeta {
    pub catalog_version: String,
    pub last_synced_at: String,
    pub source: String, // "bundled" | "remote" | "offline_fallback"
    pub synced_model_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingSyncResult {
    pub meta: PricingSyncMeta,
    pub remote_rates: BTreeMap<String, ModelRateCard>,
    pub offline_fallback: bool,
}

#[derive(Debug, Deserialize)]
struct OpenRouterResponse {
    #[serde(default)]
    data: Vec<OpenRouterModel>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterModel {
    id: String,
    pricing: Option<OpenRouterPricing>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterPricing {
    prompt: Option<String>,
    completion: Option<String>,
    input_cache_read: Option<String>,
    input_cache_write: Option<String>,
    internal_reasoning: Option<String>,
}

fn parse_per_token_to_per_m(raw: Option<&str>) -> Option<f64> {
    let val: f64 = raw?.parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    Some(((val * 1_000_000.0) * 10_000.0).round() / 10_000.0)
}

fn vendor_from_openrouter_id(id: &str) -> String {
    match id.split('/').next().unwrap_or("") {
        "anthropic" => "Anthropic",
        "openai" => "OpenAI",
        "google" => "Google",
        "deepseek" => "DeepSeek",
        "minimax" => "MiniMax",
        "z-ai" | "zhipu" => "Zhipu",
        "moonshotai" => "Moonshot",
        "qwen" => "Qwen",
        "x-ai" => "xAI",
        other if !other.is_empty() => other,
        _ => "Catalog",
    }
    .to_string()
}

/// Fetch daily remote pricing catalog from OpenRouter structured JSON feed.
/// Strictly offline-safe: any network error cleanly returns `offline_fallback = true`
/// without failing the application.
pub fn sync_remote_catalog(catalog: &PricingCatalog) -> PricingSyncResult {
    let now_iso = Utc::now().to_rfc3339();
    let today = Utc::now().format("%Y-%m-%d").to_string();

    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(SYNC_TIMEOUT_SECS))
        .user_agent("cc-statusboard/0.8-beta")
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!("pricing http client init failed: {err}");
            return fallback_result(catalog, &now_iso);
        }
    };

    let resp = match client.get(&catalog.remote_feed_url).send() {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            tracing::warn!("pricing sync HTTP status {}", r.status());
            return fallback_result(catalog, &now_iso);
        }
        Err(err) => {
            tracing::info!("pricing sync offline/unreachable: {err}");
            return fallback_result(catalog, &now_iso);
        }
    };

    let mut bytes = Vec::new();
    let read_res = resp
        .take((MAX_FEED_BYTES + 1) as u64)
        .read_to_end(&mut bytes);
    match read_res {
        Ok(_) if bytes.len() <= MAX_FEED_BYTES => {}
        Ok(_) => {
            tracing::warn!("pricing feed exceeded {} bytes cap", MAX_FEED_BYTES);
            return fallback_result(catalog, &now_iso);
        }
        Err(err) => {
            tracing::warn!("pricing feed body error: {err}");
            return fallback_result(catalog, &now_iso);
        }
    };

    let parsed: OpenRouterResponse = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            tracing::warn!("pricing feed JSON parse error: {err}");
            return fallback_result(catalog, &now_iso);
        }
    };

    let mut remote_rates = BTreeMap::new();
    for item in parsed.data {
        let Some(p) = item.pricing else { continue };
        let Some(input_per_m) = parse_per_token_to_per_m(p.prompt.as_deref()) else {
            continue;
        };
        let Some(output_per_m) = parse_per_token_to_per_m(p.completion.as_deref()) else {
            continue;
        };
        // Skip free-tier proxy variants (`:free`) so they don't clobber paid direct API rates
        if item.id.ends_with(":free") {
            continue;
        }
        let identity = parse_model_identity(&item.id);
        let key = identity.base_model;
        if key.is_empty() {
            continue;
        }
        let cache_read_per_m = parse_per_token_to_per_m(p.input_cache_read.as_deref())
            .unwrap_or_else(|| ((input_per_m * 0.1) * 10_000.0).round() / 10_000.0);
        let cache_write_per_m = parse_per_token_to_per_m(p.input_cache_write.as_deref())
            .unwrap_or(input_per_m);
        let reasoning_per_m = parse_per_token_to_per_m(p.internal_reasoning.as_deref());

        let status = if input_per_m == 0.0 && output_per_m == 0.0 {
            PricingStatus::ExplicitZero
        } else {
            PricingStatus::Catalog
        };

        remote_rates.insert(
            key.clone(),
            ModelRateCard {
                model_id: key,
                vendor: vendor_from_openrouter_id(&item.id),
                input_per_m,
                output_per_m,
                cache_write_per_m,
                cache_read_per_m,
                reasoning_per_m,
                cache_write_1h_per_m: None,
                long_context_threshold: None,
                long_context_input_multiplier: None,
                long_context_output_multiplier: None,
                status,
                effective_from: today.clone(),
                discount_multiplier: None,
            },
        );
    }

    let count = remote_rates.len();
    PricingSyncResult {
        meta: PricingSyncMeta {
            catalog_version: today.replace('-', "."),
            last_synced_at: now_iso,
            source: "remote".to_string(),
            synced_model_count: count,
        },
        remote_rates,
        offline_fallback: false,
    }
}

fn fallback_result(catalog: &PricingCatalog, now_iso: &str) -> PricingSyncResult {
    PricingSyncResult {
        meta: PricingSyncMeta {
            catalog_version: catalog.catalog_version.clone(),
            last_synced_at: now_iso.to_string(),
            source: "offline_fallback".to_string(),
            synced_model_count: 0,
        },
        remote_rates: BTreeMap::new(),
        offline_fallback: true,
    }
}
