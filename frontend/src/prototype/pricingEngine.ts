import { parseModelIdentity } from "./modelIdentity";
import type { ModelRateCard, PricingStatus, TokenBuckets } from "./types";

export interface ResolvedRate {
  baseModel: string;
  thinkingEffort: string | null;
  rate: ModelRateCard | undefined;
}

export type RateResolver = (rawModelId: string) => ResolvedRate;

export function sumBuckets(b: TokenBuckets): number {
  return b.input + b.output + b.cacheWrite + b.cacheRead + b.reasoning;
}

function toNonNegInt(n: number): bigint {
  if (!Number.isFinite(n) || n <= 0) return 0n;
  return BigInt(Math.trunc(n));
}

function rateToPicoPerToken(usdPerM: number): bigint {
  if (!Number.isFinite(usdPerM) || usdPerM <= 0) return 0n;
  return BigInt(Math.round(usdPerM * 1_000_000));
}

/**
 * Exact integer pico-USD pricing (1 USD = 1e12 pico-USD).
 * Strictly mirrors `crates/domain/src/money.rs::price_buckets`, including
 * optional long-context surcharge multipliers and discount factors.
 */
export function priceBuckets(
  b: TokenBuckets,
  rate: ModelRateCard | undefined,
): { costUsd: number; status: PricingStatus } {
  if (!rate || rate.status === "unpriced") {
    return { costUsd: 0, status: "unpriced" };
  }
  if (rate.status === "explicit_zero") {
    return { costUsd: 0, status: "explicit_zero" };
  }

  const discount =
    rate.discountMultiplier !== undefined &&
    Number.isFinite(rate.discountMultiplier) &&
    rate.discountMultiplier >= 0
      ? rate.discountMultiplier
      : 1;

  const promptTotal = b.input + b.cacheWrite + b.cacheRead;
  const overThreshold =
    rate.longContextThreshold !== undefined && promptTotal > rate.longContextThreshold;
  const inMult = overThreshold ? (rate.longContextInputMultiplier ?? 1) : 1;
  const outMult = overThreshold ? (rate.longContextOutputMultiplier ?? 1) : 1;

  const reasoningPerM = rate.reasoningPerM ?? rate.outputPerM;

  const pico =
    toNonNegInt(b.input) * rateToPicoPerToken(rate.inputPerM * inMult * discount) +
    toNonNegInt(b.output) * rateToPicoPerToken(rate.outputPerM * outMult * discount) +
    toNonNegInt(b.cacheWrite) * rateToPicoPerToken(rate.cacheWritePerM * inMult * discount) +
    toNonNegInt(b.cacheRead) * rateToPicoPerToken(rate.cacheReadPerM * inMult * discount) +
    toNonNegInt(b.reasoning) * rateToPicoPerToken(reasoningPerM * outMult * discount);

  return { costUsd: Number(pico) / 1e12, status: rate.status };
}

/**
 * Create a memoized rate resolver backed by pre-indexed lowercase exact and prefix tables.
 * Reduces repeated `resolveRateCard` lookups from O(records * catalogSize) to O(distinctModels).
 */
export function createRateResolver(catalog: Record<string, ModelRateCard>): RateResolver {
  const lowerExact = new Map<string, ModelRateCard>();
  const prefixEntries: Array<{ kl: string; card: ModelRateCard }> = [];

  for (const [k, card] of Object.entries(catalog)) {
    const kl = k.toLowerCase();
    if (!lowerExact.has(kl)) {
      lowerExact.set(kl, card);
    }
    if (kl.length >= 4) {
      prefixEntries.push({ kl, card });
    }
  }
  // Sort longest prefix first so the first matching prefix boundary wins
  prefixEntries.sort((a, b) => b.kl.length - a.kl.length);

  const cache = new Map<string, ResolvedRate>();

  return (rawModelId: string): ResolvedRate => {
    const cached = cache.get(rawModelId);
    if (cached) return cached;

    const identity = parseModelIdentity(rawModelId);
    const candidates = [
      rawModelId.trim(),
      identity.baseModel,
      ...(identity.familyFallback ? [identity.familyFallback] : []),
    ];

    let rate: ModelRateCard | undefined;

    // 1. Exact case-sensitive match
    for (const c of candidates) {
      if (catalog[c]) {
        rate = catalog[c];
        break;
      }
    }

    // 2. Exact case-insensitive match
    if (!rate) {
      for (const c of candidates) {
        const hit = lowerExact.get(c.toLowerCase());
        if (hit) {
          rate = hit;
          break;
        }
      }
    }

    // 3. Longest prefix match at delimiter boundary
    if (!rate) {
      let bestLen = 0;
      for (const c of candidates) {
        const low = c.toLowerCase();
        for (const entry of prefixEntries) {
          if (entry.kl.length <= bestLen) break;
          if (low.startsWith(entry.kl)) {
            const ch = low[entry.kl.length];
            if (!ch || "-_:@.".includes(ch)) {
              bestLen = entry.kl.length;
              rate = entry.card;
              break;
            }
          }
        }
      }
    }

    const result: ResolvedRate = {
      baseModel: identity.baseModel,
      thinkingEffort: identity.thinkingEffort,
      rate,
    };
    cache.set(rawModelId, result);
    return result;
  };
}

const resolverByCatalog = new WeakMap<Record<string, ModelRateCard>, RateResolver>();

export function resolveRateCard(
  rawModelId: string,
  catalog: Record<string, ModelRateCard>,
): ResolvedRate {
  let resolver = resolverByCatalog.get(catalog);
  if (!resolver) {
    resolver = createRateResolver(catalog);
    resolverByCatalog.set(catalog, resolver);
  }
  return resolver(rawModelId);
}
