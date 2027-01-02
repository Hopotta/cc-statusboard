use crate::model::{ModelRateCard, PricingStatus, TokenBuckets};
use serde::{Deserialize, Serialize};
use std::ops::{Add, AddAssign};

/// 1 USD = 1_000_000_000_000 pico-USD (1e12).
/// Using exact 128-bit integer arithmetic eliminates floating-point accumulation drift
/// across millions of turns and models.
pub const PICO_PER_USD: i128 = 1_000_000_000_000;

/// 1 USD per 1M tokens = 1_000_000 pico-USD per token.
const PICO_PER_TOKEN_PER_USD_PER_M: f64 = 1_000_000.0;

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct PicoUsd(pub i128);

impl PicoUsd {
    pub const ZERO: Self = Self(0);

    pub fn from_usd(usd: f64) -> Self {
        if !usd.is_finite() || usd <= 0.0 {
            return Self::ZERO;
        }
        Self((usd * PICO_PER_USD as f64).round() as i128)
    }

    pub fn to_usd(self) -> f64 {
        self.0 as f64 / PICO_PER_USD as f64
    }
}

impl Add for PicoUsd {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl AddAssign for PicoUsd {
    fn add_assign(&mut self, rhs: Self) {
        self.0 = self.0.saturating_add(rhs.0);
    }
}

fn rate_to_pico_per_token(usd_per_m: f64) -> i128 {
    if !usd_per_m.is_finite() || usd_per_m <= 0.0 {
        return 0;
    }
    (usd_per_m * PICO_PER_TOKEN_PER_USD_PER_M).round() as i128
}

/// Price a `TokenBuckets` tuple against a `ModelRateCard` using exact integer pico-USD math.
/// Never falls back to cross-model averages: missing cards yield `PricingStatus::Unpriced` and `0`.
pub fn price_buckets(
    buckets: &TokenBuckets,
    rate: Option<&ModelRateCard>,
) -> (PicoUsd, PricingStatus) {
    price_at_tier(buckets, rate, false)
}

/// Only call with one measured request. Aggregates without request metadata
/// always use the standard rate.
pub fn price_request(
    buckets: &TokenBuckets,
    rate: Option<&ModelRateCard>,
) -> (PicoUsd, PricingStatus) {
    price_at_tier(buckets, rate, true)
}

fn price_at_tier(
    buckets: &TokenBuckets,
    rate: Option<&ModelRateCard>,
    single: bool,
) -> (PicoUsd, PricingStatus) {
    let Some(card) = rate else {
        return (PicoUsd::ZERO, PricingStatus::Unpriced);
    };
    match card.status {
        PricingStatus::Unpriced => return (PicoUsd::ZERO, PricingStatus::Unpriced),
        PricingStatus::ExplicitZero => return (PicoUsd::ZERO, PricingStatus::ExplicitZero),
        PricingStatus::Catalog | PricingStatus::UserOverride => {}
    }

    let discount = card
        .discount_multiplier
        .filter(|d| d.is_finite() && *d >= 0.0)
        .unwrap_or(1.0);

    // Optional long-context surcharge multiplier when prompt exceeds threshold
    let prompt_tokens = buckets.prompt_total();
    let (in_mult, out_mult) = match card.long_context_threshold {
        Some(threshold) if single && prompt_tokens > threshold => (
            card.long_context_input_multiplier
                .filter(|m| m.is_finite() && *m >= 0.0)
                .unwrap_or(1.0),
            card.long_context_output_multiplier
                .filter(|m| m.is_finite() && *m >= 0.0)
                .unwrap_or(1.0),
        ),
        _ => (1.0, 1.0),
    };

    let reasoning_per_m = card.reasoning_per_m.unwrap_or(card.output_per_m);

    let in_pico = (buckets.input as i128).saturating_mul(rate_to_pico_per_token(
        card.input_per_m * in_mult * discount,
    ));
    let out_pico = (buckets.output as i128).saturating_mul(rate_to_pico_per_token(
        card.output_per_m * out_mult * discount,
    ));
    let cw_pico = (buckets.cache_write as i128).saturating_mul(rate_to_pico_per_token(
        card.cache_write_per_m * in_mult * discount,
    ));
    let cr_pico = (buckets.cache_read as i128).saturating_mul(rate_to_pico_per_token(
        card.cache_read_per_m * in_mult * discount,
    ));
    let rs_pico = (buckets.reasoning as i128).saturating_mul(rate_to_pico_per_token(
        reasoning_per_m * out_mult * discount,
    ));

    let total = in_pico
        .saturating_add(out_pico)
        .saturating_add(cw_pico)
        .saturating_add(cr_pico)
        .saturating_add(rs_pico);

    (PicoUsd(total), card.status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sample_rate() -> ModelRateCard {
        ModelRateCard {
            model_id: "claude-sonnet-4-5".into(),
            vendor: "Anthropic".into(),
            input_per_m: 3.0,
            output_per_m: 15.0,
            cache_write_per_m: 3.75,
            cache_read_per_m: 0.3,
            reasoning_per_m: Some(15.0),
            cache_write_1h_per_m: None,
            long_context_threshold: None,
            long_context_input_multiplier: None,
            long_context_output_multiplier: None,
            status: PricingStatus::Catalog,
            effective_from: "2026-01-01".into(),
            discount_multiplier: None,
        }
    }

    #[test]
    fn exact_million_token_rates() {
        let buckets = TokenBuckets {
            input: 1_000_000,
            output: 1_000_000,
            cache_write: 1_000_000,
            cache_read: 1_000_000,
            reasoning: 0,
        };
        let (cost, status) = price_buckets(&buckets, Some(&sample_rate()));
        assert_eq!(status, PricingStatus::Catalog);
        // 3.0 + 15.0 + 3.75 + 0.30 = 22.05 USD exact
        assert_eq!(cost.0, 22_050_000_000_000);
        assert!((cost.to_usd() - 22.05).abs() < 1e-12);
    }

    #[test]
    fn explicit_zero_and_unpriced_are_distinct() {
        let buckets = TokenBuckets {
            input: 500_000,
            output: 100_000,
            ..Default::default()
        };
        let (c0, s0) = price_buckets(&buckets, None);
        assert_eq!(c0, PicoUsd::ZERO);
        assert_eq!(s0, PricingStatus::Unpriced);

        let mut zero_card = sample_rate();
        zero_card.status = PricingStatus::ExplicitZero;
        let (c1, s1) = price_buckets(&buckets, Some(&zero_card));
        assert_eq!(c1, PicoUsd::ZERO);
        assert_eq!(s1, PricingStatus::ExplicitZero);
    }

    #[test]
    fn ignores_non_finite_or_negative_long_context_multipliers() {
        let mut card = sample_rate();
        card.long_context_threshold = Some(100);
        card.long_context_input_multiplier = Some(f64::NAN);
        card.long_context_output_multiplier = Some(-2.0);
        let buckets = TokenBuckets {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        let (cost, status) = price_request(&buckets, Some(&card));
        assert_eq!(status, PricingStatus::Catalog);
        // Falls back to 1.0x -> $3 + $15 = $18 exact
        assert_eq!(cost.0, 18_000_000_000_000);
    }

    proptest! {
        #[test]
        fn pricing_is_strictly_additive_across_splits(
            in_a in 0u64..10_000_000,
            in_b in 0u64..10_000_000,
            out_a in 0u64..5_000_000,
            out_b in 0u64..5_000_000,
            cr_a in 0u64..50_000_000,
            cr_b in 0u64..50_000_000,
        ) {
            let card = sample_rate();
            let a = TokenBuckets { input: in_a, output: out_a, cache_write: 0, cache_read: cr_a, reasoning: 0 };
            let b = TokenBuckets { input: in_b, output: out_b, cache_write: 0, cache_read: cr_b, reasoning: 0 };
            let mut ab = a;
            ab.add_assign(&b);
            let (ca, _) = price_buckets(&a, Some(&card));
            let (cb, _) = price_buckets(&b, Some(&card));
            let (cab, _) = price_buckets(&ab, Some(&card));
            prop_assert_eq!(ca + cb, cab);
        }
    }
}
