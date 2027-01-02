use crate::normalize::parse_model_identity;
use serde::{Deserialize, Serialize};
use statusboard_domain::{
    price_buckets, price_request, AgentId, DailyModelShare, ModelRateCard, PicoUsd, PricingStatus,
    SessionRecord, TokenBuckets,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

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

/// Pre-indexed rate layer: avoids O(N) string allocations on repeated `resolve()` calls.
#[derive(Debug, Clone, Default)]
struct IndexedLayer {
    map: BTreeMap<String, ModelRateCard>,
    lower_exact: HashMap<String, String>,
}

impl IndexedLayer {
    fn from_map(map: BTreeMap<String, ModelRateCard>) -> Self {
        let mut lower_exact = HashMap::with_capacity(map.len());
        for k in map.keys() {
            lower_exact
                .entry(k.to_ascii_lowercase())
                .or_insert_with(|| k.clone());
        }
        Self { map, lower_exact }
    }

    fn insert(&mut self, key: String, card: ModelRateCard) {
        self.lower_exact
            .entry(key.to_ascii_lowercase())
            .or_insert_with(|| key.clone());
        self.map.insert(key, card);
    }

    fn get_case_insensitive(&self, key: &str) -> Option<&ModelRateCard> {
        self.map.get(key).or_else(|| {
            self.lower_exact
                .get(&key.to_ascii_lowercase())
                .and_then(|orig| self.map.get(orig))
        })
    }
}

#[derive(Debug, Clone)]
pub struct PricingCatalog {
    pub catalog_version: String,
    pub updated_at: String,
    pub remote_feed_url: String,
    bundled: IndexedLayer,
    remote: IndexedLayer,
    overrides: IndexedLayer,
}

impl PricingCatalog {
    pub fn load_bundled() -> Self {
        let parsed: BundledCatalogFile = serde_json::from_str(BUNDLED_CATALOG_JSON)
            .expect("bundled pricing_catalog.json is valid");
        Self {
            catalog_version: parsed.catalog_version,
            updated_at: parsed.updated_at,
            remote_feed_url: parsed.remote_feed_url,
            bundled: IndexedLayer::from_map(parsed.models),
            remote: IndexedLayer::default(),
            overrides: IndexedLayer::default(),
        }
    }

    pub fn set_remote_rates(&mut self, rates: BTreeMap<String, ModelRateCard>, updated_at: String) {
        let mut sanitized = BTreeMap::new();
        for (k, mut v) in rates {
            // Case-insensitive ExplicitZero protection against accidental remote overwrite
            if let Some(existing) = self.bundled.get_case_insensitive(&k) {
                if existing.status == PricingStatus::ExplicitZero {
                    continue;
                }
                // Preserve bundled extended pricing metadata not supplied by OpenRouter feed
                if v.reasoning_per_m.is_none() {
                    v.reasoning_per_m = existing.reasoning_per_m;
                }
                if v.cache_write_1h_per_m.is_none() {
                    v.cache_write_1h_per_m = existing.cache_write_1h_per_m;
                }
                if v.long_context_threshold.is_none() {
                    v.long_context_threshold = existing.long_context_threshold;
                }
                if v.long_context_input_multiplier.is_none() {
                    v.long_context_input_multiplier = existing.long_context_input_multiplier;
                }
                if v.long_context_output_multiplier.is_none() {
                    v.long_context_output_multiplier = existing.long_context_output_multiplier;
                }
                if v.discount_multiplier.is_none() {
                    v.discount_multiplier = existing.discount_multiplier;
                }
                if v.vendor == "Catalog" && !existing.vendor.is_empty() {
                    v.vendor = existing.vendor.clone();
                }
            }
            sanitized.insert(k, v);
        }
        self.remote = IndexedLayer::from_map(sanitized);
        self.updated_at = updated_at;
    }

    pub fn set_user_overrides(&mut self, overrides: BTreeMap<String, ModelRateCard>) {
        self.overrides = IndexedLayer::from_map(overrides);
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
        &self.overrides.map
    }

    /// Return the merged effective catalog (bundled < remote < user overrides).
    pub fn merged_map(&self) -> BTreeMap<String, ModelRateCard> {
        let mut merged = self.bundled.map.clone();
        for (k, v) in &self.remote.map {
            // Preserve explicit_zero bundled cards (case-insensitive) from accidental overwrite
            if self
                .bundled
                .get_case_insensitive(k)
                .is_some_and(|c| c.status == PricingStatus::ExplicitZero)
            {
                continue;
            }
            merged.insert(k.clone(), v.clone());
        }
        for (k, v) in &self.overrides.map {
            merged.insert(k.clone(), v.clone());
        }
        merged
    }

    /// Look up the model before trying a recognized release alias.
    pub fn resolve(&self, raw_model_id: &str) -> Option<&ModelRateCard> {
        if ["", "unknown", "default"]
            .iter()
            .any(|m| raw_model_id.trim().eq_ignore_ascii_case(m))
        {
            return None;
        }
        let id = parse_model_identity(raw_model_id);
        let exact = [id.raw_model_id.as_str(), id.base_model.as_str()];
        let family = id.family_fallback.as_deref();
        fn lookup<'a>(layer: &'a IndexedLayer, keys: &[&str]) -> Option<&'a ModelRateCard> {
            keys.iter().find_map(|key| layer.get_case_insensitive(key))
        }
        if let Some(card) = lookup(&self.overrides, &exact)
            .or_else(|| family.and_then(|k| self.overrides.get_case_insensitive(k)))
        {
            return Some(card);
        }
        let bundled = lookup(&self.bundled, &exact);
        let fallback = family.and_then(|k| self.bundled.get_case_insensitive(k));
        if let Some(free) = bundled
            .or(fallback)
            .filter(|c| c.status == PricingStatus::ExplicitZero)
        {
            return Some(free);
        }
        lookup(&self.remote, &exact)
            .or(bundled)
            .or_else(|| family.and_then(|k| self.remote.get_case_insensitive(k)))
            .or(fallback)
    }

    pub fn price_session(&self, s: &SessionRecord) -> (PicoUsd, PricingStatus) {
        if s.usage.is_empty() {
            return self.price(&s.model_id, &s.tokens);
        }
        let mut total = PicoUsd::ZERO;
        let mut status = PricingStatus::ExplicitZero;
        for group in &s.usage {
            let card = self.resolve(&group.model);
            for request in group.buckets() {
                let (cost, kind) = price_request(&request, card);
                total += cost;
                if status != PricingStatus::Unpriced && kind != PricingStatus::ExplicitZero {
                    status = kind;
                }
            }
        }
        (total, status)
    }

    /// The daily ledger also contains aggregate-only sources. Apply only
    /// the difference attributable to individually measured long requests.
    pub fn daily_prices<'a>(
        &'a self,
        sessions: impl IntoIterator<Item = &'a SessionRecord>,
    ) -> DailyPrices<'a> {
        let mut adjustments = BTreeMap::new();
        let mut cards = HashMap::new();
        for s in sessions {
            let mut fallback_day: Option<Option<String>> = None;
            for group in &s.usage {
                let card = *cards
                    .entry(group.model.as_str())
                    .or_insert_with(|| self.resolve(&group.model));
                let Some(limit) = card.and_then(|c| c.long_context_threshold) else {
                    continue;
                };
                let day: Cow<'a, str> = if !group.day.is_empty() {
                    Cow::Borrowed(group.day.as_str())
                } else {
                    let cached =
                        fallback_day.get_or_insert_with(|| session_utc_day(&s.last_active_at));
                    match cached {
                        Some(d) => Cow::Owned(d.clone()),
                        None => Cow::Borrowed(""),
                    }
                };
                for b in group.buckets().filter(|b| b.prompt_total() > limit) {
                    let (tier, _) = price_request(&b, card);
                    let (base, _) = price_buckets(&b, card);
                    let delta = tier.0 - base.0;
                    *adjustments
                        .entry((s.agent_id, day.clone(), group.model.as_str()))
                        .or_default() += PicoUsd(delta);
                }
            }
        }
        DailyPrices {
            catalog: self,
            adjustments,
        }
    }

    pub fn price(&self, raw_model_id: &str, buckets: &TokenBuckets) -> (PicoUsd, PricingStatus) {
        price_buckets(buckets, self.resolve(raw_model_id))
    }
}

fn session_utc_day(raw: &str) -> Option<String> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(
            dt.with_timezone(&chrono::Utc)
                .format("%Y-%m-%d")
                .to_string(),
        );
    }
    let trimmed = raw.trim();
    if trimmed.len() >= 10 && trimmed.is_char_boundary(10) {
        let prefix = &trimmed[..10];
        let b = prefix.as_bytes();
        if b[0..4].iter().all(u8::is_ascii_digit)
            && b[4] == b'-'
            && b[5..7].iter().all(u8::is_ascii_digit)
            && b[7] == b'-'
            && b[8..10].iter().all(u8::is_ascii_digit)
        {
            return Some(prefix.to_string());
        }
    }
    None
}

pub struct DailyPrices<'a> {
    catalog: &'a PricingCatalog,
    adjustments: BTreeMap<(AgentId, Cow<'a, str>, &'a str), PicoUsd>,
}

impl DailyPrices<'_> {
    pub fn price(&self, day: &str, share: &DailyModelShare) -> (PicoUsd, PricingStatus) {
        let (base, status) = self.catalog.price(&share.model_id, &share.tokens);
        let adjustment = self
            .adjustments
            .get(&(share.agent_id, Cow::Borrowed(day), share.model_id.as_str()))
            .copied()
            .unwrap_or_default();
        (base + adjustment, status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_thinking_effort_and_dated_claude_models() {
        let catalog = PricingCatalog::load_bundled();
        let neon = catalog
            .resolve("gemini-4-neon-xhigh")
            .expect("gemini-4-neon priced");
        assert_eq!(neon.model_id, "gemini-4-neon");
        assert_eq!(neon.input_per_m, 3.0);

        let claude = catalog
            .resolve("claude-sonnet-4-5-20250929")
            .expect("dated claude sonnet priced");
        assert_eq!(claude.model_id, "claude-sonnet-4-5");

        let ds = catalog
            .resolve("deepseek-flash-high")
            .expect("deepseek-flash priced");
        assert_eq!(ds.model_id, "deepseek-flash");

        assert!(catalog.resolve("totally-unknown-custom-llm-99").is_none());
    }

    #[test]
    fn remote_family_never_shadows_a_distinct_model() {
        let mut c = PricingCatalog::load_bundled();
        let mut remote = BTreeMap::new();
        for key in ["gpt-5", "claude-opus-4"] {
            let mut card = c.resolve(key).unwrap().clone();
            card.input_per_m = 99.;
            remote.insert(key.to_string(), card);
        }
        c.set_remote_rates(remote, String::new());
        assert_eq!(c.resolve("openai/gpt-5.4").unwrap().input_per_m, 2.5);
        assert_eq!(c.resolve("claude-opus-4-6").unwrap().input_per_m, 5.);
        assert_eq!(c.resolve("GPT-5-20250929-v1").unwrap().input_per_m, 99.);
        for key in [
            "gpt-5-nano-beta",
            "claude-opus-4-9",
            "gpt-5.99",
            "gpt-5-custom",
        ] {
            assert!(c.resolve(key).is_none(), "{key}");
        }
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

        // Case-insensitive protection also applies to merged_map()
        let mut remote_upper = BTreeMap::new();
        remote_upper.insert(
            "DOTS3-NOTE-PREV".to_string(),
            ModelRateCard {
                model_id: "DOTS3-NOTE-PREV".into(),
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
        catalog.set_remote_rates(remote_upper, "2026-12-14T12:05:00Z".into());
        let merged = catalog.merged_map();
        assert!(!merged.contains_key("DOTS3-NOTE-PREV"));
        assert_eq!(
            merged["dots3-note-prev"].status,
            PricingStatus::ExplicitZero
        );
    }

    #[test]
    fn remote_rates_preserve_bundled_long_context_multipliers() {
        let mut catalog = PricingCatalog::load_bundled();
        // Find a bundled model with long_context_threshold & multipliers (e.g. gemini-2.5-pro)
        let bundled_target = catalog
            .merged_map()
            .into_iter()
            .find(|(_, c)| c.long_context_input_multiplier.is_some())
            .expect("bundled catalog contains a model with longContextInputMultiplier");
        let (key, orig) = bundled_target;

        let mut remote = BTreeMap::new();
        remote.insert(
            key.clone(),
            ModelRateCard {
                model_id: key.clone(),
                vendor: orig.vendor.clone(),
                input_per_m: orig.input_per_m + 0.25,
                output_per_m: orig.output_per_m + 0.5,
                cache_write_per_m: orig.cache_write_per_m,
                cache_read_per_m: orig.cache_read_per_m,
                reasoning_per_m: None,
                cache_write_1h_per_m: None,
                long_context_threshold: None,
                long_context_input_multiplier: None,
                long_context_output_multiplier: None,
                status: PricingStatus::Catalog,
                effective_from: "2026-12-20".into(),
                discount_multiplier: None,
            },
        );
        catalog.set_remote_rates(remote, "2026-12-20T00:00:00Z".into());

        let resolved = catalog.resolve(&key).expect("resolved updated card");
        assert_eq!(resolved.input_per_m, orig.input_per_m + 0.25);
        assert_eq!(resolved.long_context_threshold, orig.long_context_threshold);
        assert_eq!(
            resolved.long_context_input_multiplier,
            orig.long_context_input_multiplier
        );
        assert_eq!(
            resolved.long_context_output_multiplier,
            orig.long_context_output_multiplier
        );
        let merged = catalog.merged_map();
        assert_eq!(
            merged[&key].long_context_input_multiplier,
            orig.long_context_input_multiplier
        );
    }

    #[test]
    fn daily_prices_falls_back_to_session_day_when_request_group_has_no_day() {
        let catalog = PricingCatalog::load_bundled();
        let (model, card) = catalog
            .merged_map()
            .into_iter()
            .find(|(_, c)| c.long_context_threshold.is_some())
            .expect("bundled long-context model");
        let threshold = card.long_context_threshold.unwrap();
        let long_req = TokenBuckets {
            input: threshold + 10_000,
            output: 1_000,
            ..Default::default()
        };
        let mut usage = Vec::new();
        statusboard_domain::RequestGroup::record(&mut usage, String::new(), &model, long_req);

        let session = SessionRecord {
            additional_sources: Vec::new(),
            activity: Vec::new(),
            usage,
            id: "s1".into(),
            agent_id: AgentId::Codex,
            project: "demo".into(),
            project_path: "D:\\demo".into(),
            source_path: None,
            model_id: model.clone(),
            started_at: "2026-12-20T01:00:00+08:00".into(),
            last_active_at: "2026-12-20T01:00:00+08:00".into(), // UTC day is 2026-12-19
            tasks: 1,
            active_seconds: 0,
            subagent_files: 0,
            tokens: long_req,
            token_completeness: statusboard_domain::TokenCompleteness::Exact,
            latest_context_tokens: None,
            last_event_kind: None,
            last_event_label: None,
            top_tools: Vec::new(),
            prompt_category: "other".into(),
            timeline: Vec::new(),
        };

        let prices = catalog.daily_prices(std::slice::from_ref(&session));
        let share = DailyModelShare {
            agent_id: AgentId::Codex,
            model_id: model,
            tokens: long_req,
        };
        let (daily_cost, _) = prices.price("2026-12-19", &share);
        let (session_cost, _) = catalog.price_session(&session);
        assert_eq!(daily_cost, session_cost);
    }
}
