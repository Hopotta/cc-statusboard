use crate::normalize::parse_model_identity;
use serde::{Deserialize, Serialize};
use statusboard_domain::{price_buckets, ModelRateCard, PicoUsd, PricingStatus, TokenBuckets};
use std::collections::BTreeMap;

pub const BUNDLED_CATALOG_JSON: &str = include_str!("../../../pricing_catalog.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundledCatalogFile {
    pub catalog_version: String,
    pub updated_at: String,
    pub refresh_interval_hours: u64,
    pub remote_feed_url: String,
    pub models: BTreeMap<String, ModelRateCard>,
}

#[derive(Debug, Clone)]
pub struct PricingCatalog {
    pub catalog_version: String,
    pub updated_at: String,
    pub remote_feed_url: String,
    bundled: BTreeMap<String, ModelRateCard>,
    remote: BTreeMap<String, ModelRateCard>,
    overrides: BTreeMap<String, ModelRateCard>,
}

impl PricingCatalog {
    pub fn load_bundled() -> Self {
        let parsed: BundledCatalogFile =
            serde_json::from_str(BUNDLED_CATALOG_JSON).expect("bundled pricing_catalog.json is valid");
        Self {
            catalog_version: parsed.catalog_version,
            updated_at: parsed.updated_at,
            remote_feed_url: parsed.remote_feed_url,
            bundled: parsed.models,
            remote: BTreeMap::new(),
            overrides: BTreeMap::new(),
        }
    }

    pub fn set_remote_rates(&mut self, rates: BTreeMap<String, ModelRateCard>, updated_at: String) {
        self.remote = rates;
        self.updated_at = updated_at;
    }

    pub fn set_user_overrides(&mut self, overrides: BTreeMap<String, ModelRateCard>) {
        self.overrides = overrides;
    }

    pub fn upsert_user_override(&mut self, mut card: ModelRateCard) {
        let key = parse_model_identity(&card.model_id).base_model;
        card.model_id = key.clone();
        if card.status != PricingStatus::ExplicitZero {
            card.status = PricingStatus::UserOverride;
        }
        self.overrides.insert(key, card);
    }

    pub fn user_overrides(&self) -> &BTreeMap<String, ModelRateCard> {
        &self.overrides
    }

    /// Return the merged effective catalog (bundled < remote < user overrides).
    pub fn merged_map(&self) -> BTreeMap<String, ModelRateCard> {
        let mut merged = self.bundled.clone();
        for (k, v) in &self.remote {
            // Preserve explicit_zero bundled cards from accidental overwrite
            if let Some(existing) = merged.get(k) {
                if existing.status == PricingStatus::ExplicitZero {
                    continue;
                }
            }
            merged.insert(k.clone(), v.clone());
        }
        for (k, v) in &self.overrides {
            merged.insert(k.clone(), v.clone());
        }
        merged
    }

    /// Resolve a rate card using exact match -> normalized base -> family fallback -> longest case-insensitive prefix.
    pub fn resolve<'a>(&'a self, raw_model_id: &str) -> Option<&'a ModelRateCard> {
        let identity = parse_model_identity(raw_model_id);
        let candidates: Vec<&str> = {
            let mut v = vec![raw_model_id.trim(), identity.base_model.as_str()];
            if let Some(ref fb) = identity.family_fallback {
                v.push(fb.as_str());
            }
            v
        };

        // Precedence: user overrides > bundled ExplicitZero protection > remote > bundled
        if let Some(found) = lookup_in_layer(&self.overrides, &candidates) {
            return Some(found);
        }
        let bundled_match = lookup_in_layer(&self.bundled, &candidates);
        if let Some(card) = bundled_match {
            if card.status == PricingStatus::ExplicitZero {
                return Some(card);
            }
        }
        if let Some(found) = lookup_in_layer(&self.remote, &candidates) {
            return Some(found);
        }
        bundled_match
    }

    pub fn price(&self, raw_model_id: &str, buckets: &TokenBuckets) -> (PicoUsd, PricingStatus) {
        price_buckets(buckets, self.resolve(raw_model_id))
    }
}

fn lookup_in_layer<'a>(
    layer: &'a BTreeMap<String, ModelRateCard>,
    candidates: &[&str],
) -> Option<&'a ModelRateCard> {
    // 1. Exact match
    for c in candidates {
        if let Some(card) = layer.get(*c) {
            return Some(card);
        }
    }
    // 2. Case-insensitive exact match
    for c in candidates {
        let lower = c.to_ascii_lowercase();
        if let Some((_, card)) = layer.iter().find(|(k, _)| k.to_ascii_lowercase() == lower) {
            return Some(card);
        }
    }
    // 3. Longest prefix match (e.g. "claude-sonnet-4-5-20250929-v1" -> "claude-sonnet-4-5")
    let mut best: Option<(usize, &'a ModelRateCard)> = None;
    for c in candidates {
        let lower = c.to_ascii_lowercase();
        for (k, card) in layer {
            let kl = k.to_ascii_lowercase();
            if kl.len() >= 4 && lower.starts_with(&kl) {
                let next_char = lower.as_bytes().get(kl.len()).copied();
                let boundary_ok = matches!(next_char, None | Some(b'-') | Some(b'_') | Some(b':') | Some(b'@') | Some(b'.'));
                if boundary_ok && best.is_none_or(|(len, _)| kl.len() > len) {
                    best = Some((kl.len(), card));
                }
            }
        }
    }
    best.map(|(_, card)| card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_thinking_effort_and_dated_claude_models() {
        let catalog = PricingCatalog::load_bundled();
        let neon = catalog.resolve("gemini-4-neon-xhigh").expect("gemini-4-neon priced");
        assert_eq!(neon.model_id, "gemini-4-neon");
        assert_eq!(neon.input_per_m, 3.0);

        let claude = catalog
            .resolve("claude-sonnet-4-5-20250929")
            .expect("dated claude sonnet priced");
        assert_eq!(claude.model_id, "claude-sonnet-4-5");

        let ds = catalog.resolve("deepseek-flash-high").expect("deepseek-flash priced");
        assert_eq!(ds.model_id, "deepseek-flash");

        assert!(catalog.resolve("totally-unknown-custom-llm-99").is_none());
    }

    #[test]
    fn user_override_takes_precedence_over_catalog() {
        let mut catalog = PricingCatalog::load_bundled();
        catalog.upsert_user_override(ModelRateCard {
            model_id: "gemini-4-neon-xhigh".into(),
            vendor: "Custom Relay".into(),
            input_per_m: 1.5,
            output_per_m: 7.5,
            cache_write_per_m: 1.5,
            cache_read_per_m: 0.1,
            reasoning_per_m: Some(7.5),
            cache_write_1h_per_m: None,
            long_context_threshold: None,
            long_context_input_multiplier: None,
            long_context_output_multiplier: None,
            status: PricingStatus::UserOverride,
            effective_from: "2026-12-14".into(),
            discount_multiplier: None,
        });
        let resolved = catalog.resolve("gemini-4-neon-ultra").unwrap();
        assert_eq!(resolved.status, PricingStatus::UserOverride);
        assert_eq!(resolved.input_per_m, 1.5);
    }

    #[test]
    fn explicit_zero_bundled_model_is_protected_from_remote_overwrite() {
        let mut catalog = PricingCatalog::load_bundled();
        let mut remote = BTreeMap::new();
        remote.insert(
            "dots3-note-prev".to_string(),
            ModelRateCard {
                model_id: "dots3-note-prev".into(),
                vendor: "OpenRouter".into(),
                input_per_m: 9.9,
                output_per_m: 9.9,
                cache_write_per_m: 9.9,
                cache_read_per_m: 1.0,
                reasoning_per_m: None,
                cache_write_1h_per_m: None,
                long_context_threshold: None,
                long_context_input_multiplier: None,
                long_context_output_multiplier: None,
                status: PricingStatus::Catalog,
                effective_from: "2026-12-14".into(),
                discount_multiplier: None,
            },
        );
        catalog.set_remote_rates(remote, "2026-12-14T12:00:00Z".into());
        let card = catalog.resolve("dots3-note-prev").unwrap();
        assert_eq!(card.status, PricingStatus::ExplicitZero);
        assert_eq!(card.input_per_m, 0.0);
    }
}
