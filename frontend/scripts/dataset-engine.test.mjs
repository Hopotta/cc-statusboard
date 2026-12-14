import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const frontendRoot = path.resolve(__dirname, "..");
const repoRoot = path.resolve(frontendRoot, "..");

async function loadTsModule(relPath) {
  const entry = path.join(frontendRoot, relPath);
  const res = await build({
    entryPoints: [entry],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
  });
  const code = res.outputFiles[0].text;
  return import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);
}

const modelIdentity = await loadTsModule("src/prototype/modelIdentity.ts");
const pricingEngine = await loadTsModule("src/prototype/pricingEngine.ts");
const datasetEngine = await loadTsModule("src/prototype/datasetEngine.ts");

const bundledCatalogJson = JSON.parse(
  await readFile(path.join(repoRoot, "pricing_catalog.json"), "utf8"),
);
const catalog = bundledCatalogJson.models;

// 1. Cross-language model identity normalization golden cases (strictly mirrors crates/pricing/src/normalize.rs)
const identityCases = [
  ["google/gemini-4-neon-xhigh", "gemini-4-neon", "xhigh", null],
  ["anthropic/claude-sonnet-4-5-20250929", "claude-sonnet-4-5-20250929", null, "claude-sonnet-4-5"],
  ["openrouter/gpt-6-sol-2026-09-01-high", "gpt-6-sol-2026-09-01", "high", "gpt-6-sol"],
  ["z-ai/glm-5-thinking", "glm-5", "thinking", null],
  ["x-ai/grok-4.7:ultra", "grok-4.7", "ultra", null],
  ["qwen/qwen3-coder-local_med", "qwen3-coder-local", "med", null],
  ["moonshotai/kimi-k2-preview-minimal", "kimi-k2-preview", "minimal", "kimi-k2"],
  ["meta-llama/llama-4-maverick@20260401", "llama-4-maverick@20260401", null, "llama-4-maverick"],
];

for (const [raw, expectedBase, expectedEffort, expectedFallback] of identityCases) {
  const parsed = modelIdentity.parseModelIdentity(raw);
  assert.equal(parsed.baseModel, expectedBase, `baseModel mismatch for ${raw}`);
  assert.equal(parsed.thinkingEffort, expectedEffort, `thinkingEffort mismatch for ${raw}`);
  assert.equal(parsed.familyFallback, expectedFallback, `familyFallback mismatch for ${raw}`);
}

// 2. Rate resolution & exact PicoUsd parity (including long-context surcharge, explicit_zero, unpriced, float truncation)
const datedClaude = pricingEngine.resolveRateCard("claude-sonnet-4-5-20250929", catalog);
assert.equal(datedClaude.rate?.modelId, "claude-sonnet-4-5");

const neonHigh = pricingEngine.resolveRateCard("google/gemini-4-neon-xhigh", catalog);
assert.equal(neonHigh.baseModel, "gemini-4-neon");
assert.equal(neonHigh.thinkingEffort, "xhigh");
assert.equal(neonHigh.rate?.modelId, "gemini-4-neon");

const explicitZero = pricingEngine.resolveRateCard("dots3-note-prev", catalog);
assert.equal(explicitZero.rate?.status, "explicit_zero");
const zeroRes = pricingEngine.priceBuckets(
  { input: 500_000, output: 100_000, cacheWrite: 0, cacheRead: 0, reasoning: 0 },
  explicitZero.rate,
);
assert.equal(zeroRes.status, "explicit_zero");
assert.equal(zeroRes.costUsd, 0);

const unknownRes = pricingEngine.priceBuckets(
  { input: 100_000, output: 50_000, cacheWrite: 0, cacheRead: 0, reasoning: 0 },
  pricingEngine.resolveRateCard("totally-unknown-llm-99", catalog).rate,
);
assert.equal(unknownRes.status, "unpriced");
assert.equal(unknownRes.costUsd, 0);

// Long-context surcharge test (matches crates/domain/src/money.rs::price_buckets)
const longCtxCard = {
  modelId: "test-long-ctx",
  vendor: "Test",
  inputPerM: 2.0,
  outputPerM: 10.0,
  cacheWritePerM: 2.0,
  cacheReadPerM: 0.2,
  reasoningPerM: 10.0,
  longContextThreshold: 200_000,
  longContextInputMultiplier: 2.0,
  longContextOutputMultiplier: 1.5,
  status: "catalog",
  effectiveFrom: "2026-12-14",
};
const overCtx = pricingEngine.priceBuckets(
  { input: 250_000.7, output: 100_000.2, cacheWrite: 0, cacheRead: 0, reasoning: 0 },
  longCtxCard,
);
// 250k * ($4/1M) = $1.00; 100k * ($15/1M) = $1.50 -> $2.50 exact (and fractional tokens truncated without RangeError)
assert.ok(Math.abs(overCtx.costUsd - 2.5) < 1e-9, `expected 2.5, got ${overCtx.costUsd}`);

// 3. computeDatasetFromSnapshot: 52-week heatmap span, range filtering, and 2,000-session perf check
const dailySeries = [];
const sessions = [];
const startMs = Date.parse("2026-04-02T00:00:00Z");
for (let i = 0; i < 257; i++) {
  const iso = new Date(startMs + i * 86400_000).toISOString().slice(0, 10);
  dailySeries.push({
    date: iso,
    byAgent: {
      "claude-code": { input: 10_000, output: 5_000, cacheWrite: 2_000, cacheRead: 80_000, reasoning: 0 },
    },
    tasksByAgent: { "claude-code": 3 },
    activeSecByAgent: { "claude-code": 600 },
    modelShares: [
      {
        modelId: i % 2 === 0 ? "claude-sonnet-4-5-20250929" : "google/gemini-4-neon-xhigh",
        agentId: "claude-code",
        tokens: { input: 10_000, output: 5_000, cacheWrite: 2_000, cacheRead: 80_000, reasoning: 0 },
      },
    ],
  });
}
for (let i = 0; i < 2000; i++) {
  const dayIdx = i % dailySeries.length;
  const iso = dailySeries[dayIdx].date;
  sessions.push({
    id: `sess-${i}`,
    agentId: "claude-code",
    project: `proj-${i % 12}`,
    projectPath: `D:\\work\\proj-${i % 12}`,
    modelId: i % 2 === 0 ? "claude-sonnet-4-5-20250929" : "google/gemini-4-neon-xhigh",
    startedAt: `${iso}T08:00:00Z`,
    lastActiveAt: `${iso}T09:00:00Z`,
    tasks: 2,
    activeSeconds: 300,
    subagentFiles: 0,
    tokens: { input: 1000, output: 500, cacheWrite: 200, cacheRead: 8000, reasoning: 0 },
    tokenCompleteness: "exact",
    topTools: [{ name: "Read", count: 4 }],
    promptCategory: "debug",
    timeline: [],
  });
}

const snapshot = {
  schemaVersion: 2,
  generatedAt: "2026-12-14T12:00:00Z",
  fromCache: false,
  scanDurationMs: 12,
  agents: [],
  sessions,
  dailySeries,
  hourlyTasksByAgent: { "claude-code": Array.from({ length: 24 }, () => 1) },
  promptCategoryCountsByAgent: { "claude-code": { debug: 50, git: 10 } },
  filterStats: { userEntries: 60, toolResult: 0, isMeta: 0, injected: 0, tasks: 60 },
  minDate: "2026-04-02",
  maxDate: "2026-12-14",
};

const t0 = performance.now();
const dsAll = datasetEngine.computeDatasetFromSnapshot(
  snapshot,
  new Set(["claude-code"]),
  "all",
  catalog,
  null,
);
const elapsedMs = performance.now() - t0;

assert.equal(dsAll.sessions.length, 2000);
assert.equal(dsAll.daily.length, 257);
assert.ok(dsAll.heatmapDaily.length >= 259 && dsAll.heatmapDaily.length <= 364);
assert.equal(dsAll.unpricedModelCount, 0);
assert.ok(dsAll.totalCostUsd > 0);

const dsCustom = datasetEngine.computeDatasetFromSnapshot(
  snapshot,
  new Set(["claude-code"]),
  "custom",
  catalog,
  null,
  { start: "2026-05-01", end: "2026-05-10" },
);
assert.equal(dsCustom.daily.length, 10);
assert.equal(dsCustom.daily[0].date, "2026-05-01");
assert.equal(dsCustom.daily[9].date, "2026-05-10");

console.log(
  `Passed modelIdentity (${identityCases.length}), pricingEngine parity, and datasetEngine 2000-session suite in ${elapsedMs.toFixed(1)}ms.`,
);
