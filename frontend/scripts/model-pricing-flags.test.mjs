import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import ts from "typescript";

function transpile(source) {
  return ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.ES2022,
      target: ts.ScriptTarget.ES2022,
    },
  }).outputText;
}

function moduleUrl(compiled) {
  return `data:text/javascript;base64,${Buffer.from(compiled).toString("base64")}`;
}

async function source(relativePath) {
  return readFile(new URL(relativePath, import.meta.url), "utf8");
}

const dateUrl = moduleUrl(transpile(await source("../src/utils/date.ts")));
const formatSource = (await source("../src/utils/format.ts"))
  .replace('from "./date"', `from "${dateUrl}"`);
const formatUrl = moduleUrl(transpile(formatSource));
const modelCostSource = (await source("../src/utils/modelCost.ts"))
  .replace('from "./format"', `from "${formatUrl}"`);
const [formatUtils, modelCost, agentData] = await Promise.all([
  import(formatUrl),
  import(moduleUrl(transpile(modelCostSource))),
  import(moduleUrl(transpile(await source("../src/utils/agentData.ts")))),
]);

function body(model, generatedAt) {
  const totalTokens = model.totalTokens;
  return {
    summary: {
      totalTokens, totalTasks: 0, totalTime: 0, totalTimeHuman: "0m",
      averageTask: 0, averageTaskHuman: "0m", totalCost: model.cost,
      mostUsedModel: { modelName: model.modelName, totalTokens, sharePct: 100 },
    },
    tokens: {
      total: totalTokens, input: 0, output: 0, cacheCreation: 0,
      cacheRead: 0, cost: model.cost,
    },
    models: [{ inputTokens: 0, outputTokens: 0, sharePct: 100, ...model }],
    tasks: { hourlyTasks: [] },
    projects: [], sessions: [], dailyActivity: [], generatedAt,
    advanced: {
      toolUsage: { tools: [], byProject: {}, total: 0, uniqueTools: 0 },
      workflowTimeline: { sessions: [], count: 0 },
      promptCategories: { categories: [], total: 0 },
      taskDurations: { longest: 0, count: 0, p50: 0, p90: 0 },
      modelEfficiency: null,
    },
    meta: {
      pricingSource: "openai-api", pricingAsOf: null, pricingCoverage: 1,
      ccusageReconciledAt: null, ccusageTotalTokens: null, totalTokensDiffPct: null,
    },
  };
}

const data = {
  agents: [
    { id: "a", label: "A", state: "connected", source: "fixture" },
    { id: "b", label: "B", state: "connected", source: "fixture" },
    { id: "unused", label: "Unused", state: "connected", source: "fixture" },
  ],
  agentData: {
    a: body({ modelName: "gpt-6-sol", totalTokens: 20, cost: 0 }, "2026-10-15T00:00:00Z"),
    b: body({ modelName: "gpt-6-sol", totalTokens: 30, cost: 0, hasUnpricedUsage: true }, "2026-10-14T00:00:00Z"),
    unused: body({ modelName: "unused", totalTokens: 1, cost: 0 }, "2026-10-13T00:00:00Z"),
  },
};
const merged = agentData.selectAgentData(data, new Set(["a", "b"]));
const unknownModel = merged.models.find((model) => model.modelName === "gpt-6-sol");
assert.equal(unknownModel.hasUnpricedUsage, true, "merge preserves the unpriced flag from either agent");
assert.deepEqual(modelCost.modelCostDisplay(unknownModel.cost, unknownModel.hasUnpricedUsage), {
  value: "—", title: "No published rate", partial: false,
});

const knownZero = modelCost.modelCostDisplay(0, false);
assert.equal(knownZero.value, formatUtils.formatUSD(0), "known zero-cost rows retain normal currency formatting");
assert.equal(knownZero.value, "~$0.000");

const partial = modelCost.modelCostDisplay(1.25, true);
assert.equal(partial.value, formatUtils.formatUSD(1.25));
assert.equal(partial.partial, true);
assert.match(partial.title, /some usage has no published rate/);

console.log("Passed model unpriced-usage merge and display checks.");
