import type { AgentId, ComputedDataset } from "./types";

export const ALL_AGENT_IDS: AgentId[] = [
  "claude-code",
  "deepseek-harness",
  "antigravity",
  "codex",
  "opencode",
  "cursor",
  "gemini-cli",
];

export const AGENT_META: Record<
  AgentId,
  { name: string; shortName: string; color: string }
> = {
  "claude-code": { name: "Claude Code", shortName: "Claude", color: "#E07A47" },
  "deepseek-harness": { name: "DeepSeek Harness", shortName: "DeepSeek", color: "#4F7CFF" },
  antigravity: { name: "Antigravity", shortName: "Antigravity", color: "#10B981" },
  codex: { name: "Codex", shortName: "Codex", color: "#6366F1" },
  opencode: { name: "OpenCode", shortName: "OpenCode", color: "#0EA5E9" },
  cursor: { name: "Cursor", shortName: "Cursor", color: "#8B5CF6" },
  "gemini-cli": { name: "Gemini CLI", shortName: "Gemini CLI", color: "#F59E0B" },
};

export const DEFAULT_DATE_BOUNDS = {
  min: "2026-04-02",
  max: "2026-12-14",
};

export const EMPTY_DATASET: ComputedDataset = {
  totalTokens: 0,
  totalInput: 0,
  totalOutput: 0,
  totalCacheWrite: 0,
  totalCacheRead: 0,
  totalReasoning: 0,
  totalCostUsd: 0,
  unpricedModelCount: 0,
  unpricedTokens: 0,
  pricedCoverage: 1,
  totalTasks: 0,
  totalActiveSeconds: 0,
  avgTaskSeconds: 0,
  cacheShare: 0,
  todayTokens: 0,
  yesterdayTokens: 0,
  todayCostUsd: 0,
  hourlyTasks: Array.from({ length: 24 }, () => 0),
  models: [],
  projects: [],
  sessions: [],
  daily: [],
  heatmapDaily: [],
  tools: [],
  promptCategories: [],
  agentTotals: Object.fromEntries(
    ALL_AGENT_IDS.map((id) => [
      id,
      { tokens: 0, costUsd: 0, sessions: 0, tasks: 0, hasUnpriced: false },
    ]),
  ) as ComputedDataset["agentTotals"],
};
