import bundledCatalog from "../../../pricing_catalog.json";
import { parseModelIdentity } from "./modelIdentity";
import type { ModelRateCard } from "./types";

export const PRICING_SYNC_INTERVAL_MS = 24 * 60 * 60 * 1000;
const STORAGE_KEY = "statusboard.pricing_sync_cache.v1";

export interface PricingSyncMeta {
  catalogVersion: string;
  lastSyncedAt: string;
  source: "bundled" | "remote" | "offline_fallback";
  syncedModelCount: number;
}

interface StoredPricingCache {
  meta: PricingSyncMeta;
  remoteRates: Record<string, ModelRateCard>;
}

export function getBundledCatalog(): Record<string, ModelRateCard> {
  return { ...(bundledCatalog.models as Record<string, ModelRateCard>) };
}

export function getInitialPricingSyncMeta(): PricingSyncMeta {
  const cached = loadStoredPricingCache();
  if (cached) return cached.meta;
  return {
    catalogVersion: bundledCatalog.catalogVersion,
    lastSyncedAt: bundledCatalog.updatedAt,
    source: "bundled",
    syncedModelCount: Object.keys(bundledCatalog.models).length,
  };
}

export function loadStoredPricingCache(): StoredPricingCache | null {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as StoredPricingCache;
    if (!parsed?.meta?.lastSyncedAt || typeof parsed.remoteRates !== "object") return null;
    return parsed;
  } catch {
    return null;
  }
}

export function isDailySyncDue(meta: PricingSyncMeta): boolean {
  const ts = Date.parse(meta.lastSyncedAt);
  if (!Number.isFinite(ts)) return true;
  return Date.now() - ts >= PRICING_SYNC_INTERVAL_MS;
}

function parsePerMillion(perTokenStr: unknown): number | null {
  if (perTokenStr === undefined || perTokenStr === null) return null;
  const val = Number(perTokenStr);
  if (!Number.isFinite(val) || val < 0) return null;
  return Math.round(val * 1_000_000 * 10000) / 10000;
}

/**
 * Fetches latest public model rates from the structured OpenRouter JSON feed
 * (zero API key required, HTTPS-only, 8s timeout) and normalizes model IDs
 * via `parseModelIdentity`. Never overwrites user local overrides; gracefully
 * preserves bundled / cached rates when offline.
 */
export async function syncRemotePricingCatalog(
  currentCatalog: Record<string, ModelRateCard>,
): Promise<{
  catalog: Record<string, ModelRateCard>;
  meta: PricingSyncMeta;
  updatedCount: number;
  offlineFallback: boolean;
}> {
  const nowIso = new Date().toISOString();
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), 8000);

  try {
    const resp = await fetch(bundledCatalog.remoteFeedUrl, {
      method: "GET",
      signal: controller.signal,
      headers: { Accept: "application/json" },
    });
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status}`);
    }
    const json = (await resp.json()) as {
      data?: Array<{
        id?: string;
        pricing?: {
          prompt?: string;
          completion?: string;
          input_cache_read?: string;
          input_cache_write?: string;
        };
      }>;
    };

    const rows = Array.isArray(json.data) ? json.data : [];
    const next: Record<string, ModelRateCard> = { ...currentCatalog };
    const remoteRates: Record<string, ModelRateCard> = {};
    let updatedCount = 0;

    for (const item of rows) {
      if (!item?.id || !item.pricing) continue;
      const inputPerM = parsePerMillion(item.pricing.prompt);
      const outputPerM = parsePerMillion(item.pricing.completion);
      if (inputPerM === null || outputPerM === null) continue;
      if (inputPerM === 0 && outputPerM === 0) continue;

      const parsed = parseModelIdentity(item.id);
      const modelKey = parsed.baseModel;
      const existing = next[modelKey];
      // Preserve explicit user local overrides and explicit local zero-cost models
      if (existing?.status === "user_override" || existing?.status === "explicit_zero") {
        continue;
      }

      const vendorRaw = item.id.includes("/") ? item.id.split("/")[0] : existing?.vendor ?? "Provider";
      const vendor = vendorRaw.charAt(0).toUpperCase() + vendorRaw.slice(1);
      const cacheReadPerM =
        parsePerMillion(item.pricing.input_cache_read) ?? existing?.cacheReadPerM ?? Math.round(inputPerM * 0.1 * 10000) / 10000;
      const cacheWritePerM =
        parsePerMillion(item.pricing.input_cache_write) ?? existing?.cacheWritePerM ?? inputPerM;

      const card: ModelRateCard = {
        modelId: modelKey,
        vendor: existing?.vendor ?? vendor,
        inputPerM,
        outputPerM,
        cacheReadPerM,
        cacheWritePerM,
        reasoningPerM: existing?.reasoningPerM ?? outputPerM,
        longContextThreshold: existing?.longContextThreshold,
        status: "catalog",
        effectiveFrom: nowIso.slice(0, 10),
      };
      remoteRates[modelKey] = card;
      if (existing || modelKey.includes("gemini") || modelKey.includes("claude") || modelKey.includes("deepseek") || modelKey.includes("gpt") || modelKey.includes("minimax")) {
        next[modelKey] = card;
        updatedCount += 1;
      }
    }

    const meta: PricingSyncMeta = {
      catalogVersion: nowIso.slice(0, 10).replace(/-/g, "."),
      lastSyncedAt: nowIso,
      source: "remote",
      syncedModelCount: Object.keys(remoteRates).length,
    };

    try {
      window.localStorage.setItem(STORAGE_KEY, JSON.stringify({ meta, remoteRates }));
    } catch {
      // Ignore storage quota errors
    }

    return { catalog: next, meta, updatedCount, offlineFallback: false };
  } catch {
    const meta: PricingSyncMeta = {
      catalogVersion: bundledCatalog.catalogVersion,
      lastSyncedAt: nowIso,
      source: "bundled",
      syncedModelCount: Object.keys(currentCatalog).length,
    };
    return {
      catalog: currentCatalog,
      meta,
      updatedCount: 0,
      offlineFallback: true,
    };
  } finally {
    window.clearTimeout(timer);
  }
}
