import type {
  AgentId,
  AgentProfile,
  ComputedDailyRow,
  ComputedDataset,
  ComputedModelRow,
  ComputedProjectRow,
  ComputedSessionRow,
  CustomDateRange,
  DailyPoint,
  ModelRateCard,
  PricingStatus,
  SessionRecord,
  TimeRange,
  TokenBuckets,
} from "./types";
import { parseModelIdentity } from "./modelIdentity";
import { getBundledCatalog } from "./pricingSync";

export const AGENT_PROFILES: AgentProfile[] = [
  {
    id: "claude-code",
    name: "Claude Code",
    shortName: "Claude",
    color: "#E07A47",
    state: "connected",
    storageFormat: "Append-only JSONL (byte-offset cursor)",
    detectedPath: "%USERPROFILE%\\.claude\\projects",
    lastScanMs: 14,
    parsedRecords: 4820,
    skippedRecords: 12,
    capabilities: {
      exactTokens: "yes",
      cacheBreakdown: true,
      reasoningTokens: false,
      toolCalls: true,
      tasksAndTime: true,
      subagentFolding: true,
      realtimeWatch: true,
    },
  },
  {
    id: "deepseek-harness",
    name: "DeepSeek Harness",
    shortName: "DeepSeek",
    color: "#4F7CFF",
    state: "connected",
    storageFormat: "Zstd JSONL (ruzstd) + JSON projcache",
    detectedPath: "%USERPROFILE%\\.dsh\\sessions",
    lastScanMs: 29,
    parsedRecords: 1940,
    skippedRecords: 0,
    capabilities: {
      exactTokens: "yes",
      cacheBreakdown: true,
      reasoningTokens: true,
      toolCalls: true,
      tasksAndTime: true,
      subagentFolding: true,
      realtimeWatch: true,
    },
  },
  {
    id: "antigravity",
    name: "Antigravity",
    shortName: "Antigravity",
    color: "#10B981",
    state: "connected",
    storageFormat: "transcript.jsonl + SQLite WAL snapshot",
    detectedPath: "%USERPROFILE%\\.gemini\\antigravity\\brain",
    lastScanMs: 22,
    parsedRecords: 1365,
    skippedRecords: 3,
    capabilities: {
      exactTokens: "yes",
      cacheBreakdown: true,
      reasoningTokens: true,
      toolCalls: true,
      tasksAndTime: true,
      subagentFolding: true,
      realtimeWatch: true,
    },
  },
  {
    id: "codex",
    name: "Codex",
    shortName: "Codex",
    color: "#6366F1",
    state: "connected",
    storageFormat: "Rollout JSONL (canonical + legacy delta)",
    detectedPath: "%USERPROFILE%\\.codex\\sessions",
    lastScanMs: 11,
    parsedRecords: 1128,
    skippedRecords: 4,
    capabilities: {
      exactTokens: "yes",
      cacheBreakdown: true,
      reasoningTokens: false,
      toolCalls: true,
      tasksAndTime: true,
      subagentFolding: false,
      realtimeWatch: true,
    },
  },
  {
    id: "opencode",
    name: "OpenCode",
    shortName: "OpenCode",
    color: "#0EA5E9",
    state: "connected",
    storageFormat: "SQLite WAL Snapshot (opencode.db)",
    detectedPath: "%USERPROFILE%\\.local\\share\\opencode\\opencode.db",
    lastScanMs: 18,
    parsedRecords: 412,
    skippedRecords: 0,
    capabilities: {
      exactTokens: "yes",
      cacheBreakdown: true,
      reasoningTokens: true,
      toolCalls: true,
      tasksAndTime: true,
      subagentFolding: true,
      realtimeWatch: true,
    },
  },
  {
    id: "cursor",
    name: "Cursor",
    shortName: "Cursor",
    color: "#8B5CF6",
    state: "partial",
    storageFormat: "SQLite WAL Snapshot (state.vscdb, zero-lock)",
    detectedPath: "%APPDATA%\\Cursor\\User\\globalStorage\\state.vscdb",
    lastScanMs: 34,
    parsedRecords: 86,
    skippedRecords: 2,
    capabilities: {
      exactTokens: "conditional",
      cacheBreakdown: false,
      reasoningTokens: false,
      toolCalls: true,
      tasksAndTime: true,
      subagentFolding: true,
      realtimeWatch: true,
    },
    note: "订阅模式下部分会话仅含元数据与工具调用，无本地 Token 明细",
  },
  {
    id: "gemini-cli",
    name: "Gemini CLI",
    shortName: "Gemini CLI",
    color: "#F59E0B",
    state: "not_detected",
    storageFormat: "Session JSON (tolerant fixture parser)",
    detectedPath: "%USERPROFILE%\\.gemini\\tmp\\*\\chats",
    lastScanMs: 2,
    parsedRecords: 0,
    skippedRecords: 0,
    capabilities: {
      exactTokens: "fixture",
      cacheBreakdown: true,
      reasoningTokens: true,
      toolCalls: true,
      tasksAndTime: true,
      subagentFolding: false,
      realtimeWatch: true,
    },
    note: "本机未检测到会话文件，可在设置中指定自定义目录",
  },
];

export const INITIAL_RATE_CATALOG: Record<string, ModelRateCard> = getBundledCatalog();

// Deterministic PRNG so prototype data stays completely stable across renders
function mulberry32(seed: number) {
  let a = seed;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export function sumBuckets(b: TokenBuckets): number {
  return b.input + b.output + b.cacheWrite + b.cacheRead + b.reasoning;
}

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
  // Exact integer pico-USD math (1 USD = 1e12 pico-USD) mirrored in TS BigInt
  const mult = rate.discountMultiplier ?? 1;
  const toPicoPerToken = (perM: number) => BigInt(Math.round(perM * mult * 1_000_000));
  const reasoningRate = rate.reasoningPerM ?? rate.outputPerM;
  const pico =
    BigInt(b.input) * toPicoPerToken(rate.inputPerM) +
    BigInt(b.output) * toPicoPerToken(rate.outputPerM) +
    BigInt(b.cacheWrite) * toPicoPerToken(rate.cacheWritePerM) +
    BigInt(b.cacheRead) * toPicoPerToken(rate.cacheReadPerM) +
    BigInt(b.reasoning) * toPicoPerToken(reasoningRate);
  return { costUsd: Number(pico) / 1e12, status: rate.status };
}

// Generate 180 days ending at 2026-12-14 (aligned with current session date)
function buildDailyHistory(): DailyPoint[] {
  const rand = mulberry32(20261214);
  const end = new Date("2026-12-14T00:00:00Z");
  const out: DailyPoint[] = [];

  for (let offset = 179; offset >= 0; offset--) {
    const d = new Date(end.getTime() - offset * 86400_000);
    const iso = d.toISOString().slice(0, 10);
    const dow = d.getUTCDay();
    const isWeekend = dow === 0 || dow === 6;
    const quietDay = rand() < (isWeekend ? 0.38 : 0.08);

    const byAgent: Partial<Record<AgentId, TokenBuckets>> = {};
    const tasksByAgent: Partial<Record<AgentId, number>> = {};
    const activeSecByAgent: Partial<Record<AgentId, number>> = {};
    const modelShares: Array<{ modelId: string; agentId: AgentId; tokens: TokenBuckets }> = [];

    if (!quietDay) {
      const surge = offset < 24 ? 1.45 : offset < 70 ? 1.15 : 0.85;
      const intensity = (0.35 + rand() * 1.45) * surge * (isWeekend ? 0.65 : 1);

      // Claude Code (present across full 180d)
      if (rand() < 0.82) {
        const ccRead = Math.round(1_850_000 * intensity * (0.6 + rand()));
        const ccWrite = Math.round(240_000 * intensity);
        const ccIn = Math.round(95_000 * intensity);
        const ccOut = Math.round(62_000 * intensity);
        const b: TokenBuckets = {
          input: ccIn,
          output: ccOut,
          cacheWrite: ccWrite,
          cacheRead: ccRead,
          reasoning: 0,
        };
        byAgent["claude-code"] = b;
        tasksByAgent["claude-code"] = Math.max(1, Math.round(7 * intensity));
        activeSecByAgent["claude-code"] = Math.round(2200 * intensity);
        const primaryModel = rand() < 0.78 ? "claude-sonnet-4-5" : "claude-opus-4-1";
        modelShares.push({ modelId: primaryModel, agentId: "claude-code", tokens: b });
      }

      // DeepSeek Harness (heavier in last 90 days, huge prompt cache reads)
      if (offset < 95 && rand() < 0.76) {
        const dsRead = Math.round(6_400_000 * intensity * (0.5 + rand() * 1.1));
        const dsIn = Math.round(110_000 * intensity);
        const dsOut = Math.round(74_000 * intensity);
        const dsReason = Math.round(45_000 * intensity);
        const b: TokenBuckets = {
          input: dsIn,
          output: dsOut,
          cacheWrite: 0,
          cacheRead: dsRead,
          reasoning: dsReason,
        };
        byAgent["deepseek-harness"] = b;
        tasksByAgent["deepseek-harness"] = Math.max(1, Math.round(5 * intensity));
        activeSecByAgent["deepseek-harness"] = Math.round(1700 * intensity);
        const m = offset < 12 && rand() < 0.35 ? "deepseek-flash-preview" : "deepseek-flash";
        modelShares.push({ modelId: m, agentId: "deepseek-harness", tokens: b });
      }

      // Antigravity (last 65 days)
      if (offset < 65 && rand() < 0.72) {
        const agRead = Math.round(2_700_000 * intensity);
        const agIn = Math.round(260_000 * intensity);
        const agOut = Math.round(58_000 * intensity);
        const agReason = Math.round(32_000 * intensity);
        const b: TokenBuckets = {
          input: agIn,
          output: agOut,
          cacheWrite: 0,
          cacheRead: agRead,
          reasoning: agReason,
        };
        byAgent["antigravity"] = b;
        tasksByAgent["antigravity"] = Math.max(1, Math.round(4 * intensity));
        activeSecByAgent["antigravity"] = Math.round(1500 * intensity);
        const m = offset < 25 ? "gemini-4-neon-xhigh" : "gemini-2.5-pro";
        modelShares.push({ modelId: m, agentId: "antigravity", tokens: b });
      }

      // Codex (present across 140d)
      if (offset < 140 && rand() < 0.54) {
        const cxRead = Math.round(820_000 * intensity);
        const cxWrite = Math.round(90_000 * intensity);
        const cxIn = Math.round(115_000 * intensity);
        const cxOut = Math.round(44_000 * intensity);
        const b: TokenBuckets = {
          input: cxIn,
          output: cxOut,
          cacheWrite: cxWrite,
          cacheRead: cxRead,
          reasoning: 0,
        };
        byAgent["codex"] = b;
        tasksByAgent["codex"] = Math.max(1, Math.round(3 * intensity));
        activeSecByAgent["codex"] = Math.round(1100 * intensity);
        const m = offset < 45 ? "gpt-6-sol" : "gpt-5-codex";
        modelShares.push({ modelId: m, agentId: "codex", tokens: b });
      }

      // OpenCode (last 45 days)
      if (offset < 45 && rand() < 0.48) {
        const ocRead = Math.round(920_000 * intensity);
        const ocIn = Math.round(145_000 * intensity);
        const ocOut = Math.round(41_000 * intensity);
        const ocReason = Math.round(18_000 * intensity);
        const b: TokenBuckets = {
          input: ocIn,
          output: ocOut,
          cacheWrite: 0,
          cacheRead: ocRead,
          reasoning: ocReason,
        };
        byAgent["opencode"] = b;
        tasksByAgent["opencode"] = Math.max(1, Math.round(3 * intensity));
        activeSecByAgent["opencode"] = Math.round(950 * intensity);
        const m = rand() < 0.8 ? "MiniMax-M3" : "qwen3-coder-local";
        modelShares.push({ modelId: m, agentId: "opencode", tokens: b });
      }

      // Cursor (light mixed usage)
      if (offset < 50 && rand() < 0.28) {
        const curIn = Math.round(68_000 * intensity);
        const curOut = Math.round(22_000 * intensity);
        const b: TokenBuckets = {
          input: curIn,
          output: curOut,
          cacheWrite: 0,
          cacheRead: 0,
          reasoning: 0,
        };
        byAgent["cursor"] = b;
        tasksByAgent["cursor"] = Math.max(1, Math.round(2 * intensity));
        activeSecByAgent["cursor"] = Math.round(640 * intensity);
        modelShares.push({ modelId: "claude-sonnet-4-5", agentId: "cursor", tokens: b });
      }
    }

    out.push({ date: iso, byAgent, tasksByAgent, activeSecByAgent, modelShares });
  }
  return out;
}

export const DAILY_HISTORY: DailyPoint[] = buildDailyHistory();

export const SAMPLE_SESSIONS: SessionRecord[] = [
  {
    id: "session-ef51fac8-561a",
    agentId: "deepseek-harness",
    project: "aerodoc-crag",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\aerodoc-crag",
    modelId: "deepseek-flash",
    startedAt: "2026-12-14T02:14:00Z",
    lastActiveAt: "2026-12-14T06:42:00Z",
    tasks: 28,
    activeSeconds: 7420,
    subagentFiles: 3,
    tokens: { input: 2_036_664, output: 1_809_844, cacheWrite: 0, cacheRead: 148_399_424, reasoning: 642_100 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "exec_command", count: 64 },
      { name: "read_file", count: 52 },
      { name: "apply_patch", count: 31 },
      { name: "rg_search", count: 19 },
    ],
    promptCategory: "debug",
    timeline: [
      { t: "02:14", kind: "user", label: "user" },
      { t: "02:15", kind: "tool", label: "read_file, rg_search" },
      { t: "02:16", kind: "assistant", label: "reply" },
      { t: "02:21", kind: "user", label: "user" },
      { t: "02:22", kind: "tool", label: "apply_patch, exec_command" },
      { t: "02:25", kind: "assistant", label: "reply" },
      { t: "03:04", kind: "user", label: "user" },
      { t: "03:05", kind: "tool", label: "exec_command" },
      { t: "03:08", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "57d47dbe-1b5b-4d70",
    agentId: "antigravity",
    project: "cc-statusboard",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\cc-statusboard",
    modelId: "gemini-4-neon-xhigh",
    startedAt: "2026-12-14T06:43:00Z",
    lastActiveAt: "2026-12-14T07:05:00Z",
    tasks: 14,
    activeSeconds: 4180,
    subagentFiles: 2,
    tokens: { input: 618_420, output: 89_310, cacheWrite: 0, cacheRead: 19_482_900, reasoning: 124_600 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "read_file", count: 38 },
      { name: "run_command", count: 16 },
      { name: "write_file", count: 14 },
      { name: "edit_file", count: 9 },
    ],
    promptCategory: "plan",
    timeline: [
      { t: "06:43", kind: "user", label: "user" },
      { t: "06:44", kind: "tool", label: "read_file, run_command" },
      { t: "06:46", kind: "assistant", label: "reply" },
      { t: "06:51", kind: "tool", label: "write_file" },
      { t: "06:55", kind: "user", label: "user" },
      { t: "06:57", kind: "tool", label: "write_file, edit_file" },
      { t: "07:03", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "b62c29ae-2047-48b8",
    agentId: "claude-code",
    project: "cc-statusboard",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\cc-statusboard",
    modelId: "claude-sonnet-4-5",
    startedAt: "2026-12-13T11:20:00Z",
    lastActiveAt: "2026-12-13T14:52:00Z",
    tasks: 34,
    activeSeconds: 8910,
    subagentFiles: 4,
    tokens: { input: 412_800, output: 196_450, cacheWrite: 1_840_200, cacheRead: 34_620_000, reasoning: 0 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "Read", count: 71 },
      { name: "Edit", count: 44 },
      { name: "Bash", count: 36 },
      { name: "Grep", count: 24 },
    ],
    promptCategory: "refactor",
    timeline: [
      { t: "11:20", kind: "user", label: "user" },
      { t: "11:21", kind: "tool", label: "Read, Grep" },
      { t: "11:23", kind: "tool", label: "Edit" },
      { t: "11:25", kind: "tool", label: "Bash" },
      { t: "11:26", kind: "assistant", label: "reply" },
      { t: "11:40", kind: "user", label: "user" },
      { t: "11:42", kind: "tool", label: "Edit, Bash" },
      { t: "11:45", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "019a-codex-74b912",
    agentId: "codex",
    project: "sabr-agent",
    projectPath: "D:\\vscode\\py\\ucas\\prof-Lai-discussion\\sabr-agent",
    modelId: "gpt-6-sol",
    startedAt: "2026-12-13T08:10:00Z",
    lastActiveAt: "2026-12-13T10:28:00Z",
    tasks: 19,
    activeSeconds: 5120,
    subagentFiles: 0,
    tokens: { input: 684_500, output: 142_300, cacheWrite: 520_000, cacheRead: 11_430_000, reasoning: 0 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "exec_command", count: 42 },
      { name: "apply_patch", count: 27 },
      { name: "view_file", count: 21 },
    ],
    promptCategory: "feature",
    timeline: [
      { t: "08:10", kind: "user", label: "user" },
      { t: "08:12", kind: "tool", label: "view_file" },
      { t: "08:15", kind: "tool", label: "apply_patch, exec_command" },
      { t: "08:18", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "oc_ses_88a1e4b2",
    agentId: "opencode",
    project: "lm-structure",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\lm-structure-disentanglement",
    modelId: "MiniMax-M3",
    startedAt: "2026-12-12T13:05:00Z",
    lastActiveAt: "2026-12-12T14:40:00Z",
    tasks: 12,
    activeSeconds: 3620,
    subagentFiles: 1,
    tokens: { input: 428_900, output: 164_200, cacheWrite: 0, cacheRead: 6_842_100, reasoning: 51_400 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "bash", count: 29 },
      { name: "read", count: 24 },
      { name: "write", count: 11 },
    ],
    promptCategory: "explore",
    timeline: [
      { t: "13:05", kind: "user", label: "user" },
      { t: "13:06", kind: "tool", label: "read, bash" },
      { t: "13:09", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "session-711ca49e-32dd",
    agentId: "deepseek-harness",
    project: "research-ideation",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\IdeaScientistSkill",
    modelId: "deepseek-flash-preview",
    startedAt: "2026-12-12T04:20:00Z",
    lastActiveAt: "2026-12-12T06:55:00Z",
    tasks: 16,
    activeSeconds: 4860,
    subagentFiles: 2,
    tokens: { input: 842_100, output: 318_400, cacheWrite: 0, cacheRead: 42_910_000, reasoning: 215_000 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "read_file", count: 48 },
      { name: "web_search", count: 22 },
      { name: "write_file", count: 15 },
    ],
    promptCategory: "report",
    timeline: [
      { t: "04:20", kind: "user", label: "user" },
      { t: "04:22", kind: "tool", label: "web_search" },
      { t: "04:26", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "f1a8c322-91e4-4c09",
    agentId: "claude-code",
    project: "spam-agent",
    projectPath: "D:\\vscode\\py\\ucas\\prof-Lai-discussion\\SpamAgent",
    modelId: "claude-opus-4-1-high",
    startedAt: "2026-12-11T09:14:00Z",
    lastActiveAt: "2026-12-11T11:32:00Z",
    tasks: 11,
    activeSeconds: 4290,
    subagentFiles: 2,
    tokens: { input: 218_400, output: 94_120, cacheWrite: 980_400, cacheRead: 14_250_000, reasoning: 0 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "Read", count: 35 },
      { name: "Edit", count: 21 },
      { name: "Bash", count: 18 },
    ],
    promptCategory: "debug",
    timeline: [
      { t: "09:14", kind: "user", label: "user" },
      { t: "09:15", kind: "tool", label: "Read, Bash" },
      { t: "09:19", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "composer-6c75133e",
    agentId: "cursor",
    project: "sabr-agent",
    projectPath: "D:\\vscode\\py\\ucas\\prof-Lai-discussion\\sabr-agent",
    modelId: "claude-sonnet-4-5",
    startedAt: "2026-12-11T06:05:00Z",
    lastActiveAt: "2026-12-11T07:12:00Z",
    tasks: 9,
    activeSeconds: 2380,
    subagentFiles: 1,
    tokens: { input: 0, output: 0, cacheWrite: 0, cacheRead: 0, reasoning: 0 },
    tokenCompleteness: "metadata_only",
    topTools: [
      { name: "edit_file", count: 14 },
      { name: "codebase_search", count: 11 },
      { name: "run_terminal_cmd", count: 6 },
    ],
    promptCategory: "ui",
    timeline: [
      { t: "06:05", kind: "user", label: "user" },
      { t: "06:06", kind: "tool", label: "codebase_search, edit_file" },
      { t: "06:09", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "oc_ses_33d91a0f",
    agentId: "opencode",
    project: "cc-statusboard",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\cc-statusboard",
    modelId: "qwen3-coder-local",
    startedAt: "2026-12-10T14:22:00Z",
    lastActiveAt: "2026-12-10T15:18:00Z",
    tasks: 8,
    activeSeconds: 2140,
    subagentFiles: 0,
    tokens: { input: 312_000, output: 78_400, cacheWrite: 0, cacheRead: 2_190_000, reasoning: 42_000 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "read", count: 18 },
      { name: "bash", count: 12 },
    ],
    promptCategory: "review",
    timeline: [
      { t: "14:22", kind: "user", label: "user" },
      { t: "14:24", kind: "tool", label: "read, bash" },
      { t: "14:27", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "a4d921bc-402e-4f10",
    agentId: "antigravity",
    project: "aerodoc-crag",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\aerodoc-crag",
    modelId: "gemini-2.5-pro",
    startedAt: "2026-12-09T09:40:00Z",
    lastActiveAt: "2026-12-09T11:55:00Z",
    tasks: 15,
    activeSeconds: 4720,
    subagentFiles: 1,
    tokens: { input: 510_200, output: 112_900, cacheWrite: 0, cacheRead: 16_820_400, reasoning: 88_200 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "read_file", count: 31 },
      { name: "edit_file", count: 19 },
      { name: "run_command", count: 14 },
    ],
    promptCategory: "feature",
    timeline: [
      { t: "09:40", kind: "user", label: "user" },
      { t: "09:42", kind: "tool", label: "read_file, edit_file" },
      { t: "09:48", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "0199-codex-50e811",
    agentId: "codex",
    project: "cc-statusboard",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\cc-statusboard",
    modelId: "gpt-5-codex",
    startedAt: "2026-12-08T15:10:00Z",
    lastActiveAt: "2026-12-08T16:40:00Z",
    tasks: 13,
    activeSeconds: 3290,
    subagentFiles: 0,
    tokens: { input: 492_000, output: 118_500, cacheWrite: 310_000, cacheRead: 7_850_000, reasoning: 0 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "exec_command", count: 28 },
      { name: "apply_patch", count: 19 },
    ],
    promptCategory: "review",
    timeline: [
      { t: "15:10", kind: "user", label: "user" },
      { t: "15:12", kind: "tool", label: "exec_command" },
      { t: "15:16", kind: "assistant", label: "reply" },
    ],
  },
  {
    id: "composer-9a14b882",
    agentId: "cursor",
    project: "cc-statusboard",
    projectPath: "D:\\vscode\\py\\amazing_ideas\\cc-statusboard",
    modelId: "claude-sonnet-4-5",
    startedAt: "2026-12-07T07:30:00Z",
    lastActiveAt: "2026-12-07T08:45:00Z",
    tasks: 7,
    activeSeconds: 1860,
    subagentFiles: 0,
    tokens: { input: 248_000, output: 74_200, cacheWrite: 0, cacheRead: 0, reasoning: 0 },
    tokenCompleteness: "exact",
    topTools: [
      { name: "edit_file", count: 12 },
      { name: "codebase_search", count: 8 },
    ],
    promptCategory: "ui",
    timeline: [
      { t: "07:30", kind: "user", label: "user" },
      { t: "07:32", kind: "tool", label: "edit_file" },
      { t: "07:36", kind: "assistant", label: "reply" },
    ],
  },
];

const HOURLY_PROFILE = [
  14, 8, 4, 2, 1, 2, 5, 11, 28, 62, 89, 96, 54, 72, 108, 118, 104, 84, 58, 64, 92, 86, 54, 29,
];

const CATEGORY_META: Record<string, string> = {
  debug: "问题排查与修复",
  feature: "新功能实现",
  refactor: "重构与优化",
  plan: "架构与方案设计",
  review: "测试与审查",
  ui: "界面与视觉微调",
  report: "文档与汇报",
  explore: "代码检索与阅读",
};

export const DATA_DATE_BOUNDS = {
  min: DAILY_HISTORY[0]?.date ?? "2026-06-18",
  max: DAILY_HISTORY[DAILY_HISTORY.length - 1]?.date ?? "2026-12-14",
};

function resolveRate(
  rawModelId: string,
  catalog: Record<string, ModelRateCard>,
): { baseModel: string; thinkingEffort: string | null; rate: ModelRateCard | undefined } {
  const parsed = parseModelIdentity(rawModelId);
  const rate =
    catalog[parsed.rawModelId] ??
    catalog[parsed.baseModel] ??
    (parsed.familyFallback ? catalog[parsed.familyFallback] : undefined);
  return {
    baseModel: parsed.baseModel,
    thinkingEffort: parsed.thinkingEffort,
    rate,
  };
}

function sliceDailyByRange(range: TimeRange, customRange: CustomDateRange): DailyPoint[] {
  if (range === "custom") {
    const start = customRange.start <= customRange.end ? customRange.start : customRange.end;
    const end = customRange.start <= customRange.end ? customRange.end : customRange.start;
    const filtered = DAILY_HISTORY.filter((d) => d.date >= start && d.date <= end);
    return filtered.length > 0 ? filtered : DAILY_HISTORY.slice(-7);
  }
  const cutoff = rangeCutoffDays(range);
  return DAILY_HISTORY.slice(-Math.min(cutoff, DAILY_HISTORY.length));
}

function rangeCutoffDays(range: Exclude<TimeRange, "custom">): number {
  switch (range) {
    case "7d":
      return 7;
    case "30d":
      return 30;
    case "90d":
      return 90;
    case "all":
      return 9999;
  }
}

export function computeDataset(
  selectedAgents: Set<AgentId>,
  range: TimeRange,
  catalog: Record<string, ModelRateCard>,
  projectFilter: string | null = null,
  customRange: CustomDateRange = { start: "2026-11-15", end: DATA_DATE_BOUNDS.max },
): ComputedDataset {
  const slicedDaily = sliceDailyByRange(range, customRange);
  const minDate = slicedDaily[0]?.date ?? "2000-01-01";
  const maxDate = slicedDaily[slicedDaily.length - 1]?.date ?? "2099-12-31";

  const agentTotals = Object.fromEntries(
    AGENT_PROFILES.map((a) => [
      a.id,
      { tokens: 0, costUsd: 0, sessions: 0, tasks: 0, hasUnpriced: false },
    ]),
  ) as ComputedDataset["agentTotals"];

  const modelMap = new Map<
    string,
    {
      agents: Set<AgentId>;
      efforts: Set<string>;
      tokens: TokenBuckets;
      costUsd: number;
      status: PricingStatus;
    }
  >();

  const daily: ComputedDailyRow[] = [];
  let totalInput = 0;
  let totalOutput = 0;
  let totalCacheWrite = 0;
  let totalCacheRead = 0;
  let totalReasoning = 0;
  let totalCostUsd = 0;
  let totalTasks = 0;
  let totalActiveSeconds = 0;

  // If projectFilter is active, derive daily scale ratio from filtered sessions
  const matchingSessions = SAMPLE_SESSIONS.filter((s) => {
    const day = s.startedAt.slice(0, 10);
    return (
      selectedAgents.has(s.agentId) &&
      day >= minDate &&
      day <= maxDate &&
      (!projectFilter || s.project === projectFilter)
    );
  });
  const allRangeSessions = SAMPLE_SESSIONS.filter((s) => {
    const day = s.startedAt.slice(0, 10);
    return selectedAgents.has(s.agentId) && day >= minDate && day <= maxDate;
  });
  const projectScale =
    projectFilter && allRangeSessions.length > 0
      ? Math.max(0.08, matchingSessions.length / allRangeSessions.length)
      : 1;

  for (const day of slicedDaily) {
    let dIn = 0;
    let dOut = 0;
    let dCw = 0;
    let dCr = 0;
    let dRe = 0;
    let dCost = 0;
    let dTasks = 0;
    let dAct = 0;

    for (const share of day.modelShares) {
      const scaled: TokenBuckets =
        projectScale === 1
          ? share.tokens
          : {
              input: Math.round(share.tokens.input * projectScale),
              output: Math.round(share.tokens.output * projectScale),
              cacheWrite: Math.round(share.tokens.cacheWrite * projectScale),
              cacheRead: Math.round(share.tokens.cacheRead * projectScale),
              reasoning: Math.round(share.tokens.reasoning * projectScale),
            };
      const tokSum = sumBuckets(scaled);
      const { baseModel, thinkingEffort, rate } = resolveRate(share.modelId, catalog);
      const { costUsd, status } = priceBuckets(scaled, rate);

      // Track per-agent totals across full selection-independent catalog for sidebar badges
      agentTotals[share.agentId].tokens += tokSum;
      agentTotals[share.agentId].costUsd += costUsd;
      if (status === "unpriced" && tokSum > 0) {
        agentTotals[share.agentId].hasUnpriced = true;
      }

      if (!selectedAgents.has(share.agentId)) continue;

      dIn += scaled.input;
      dOut += scaled.output;
      dCw += scaled.cacheWrite;
      dCr += scaled.cacheRead;
      dRe += scaled.reasoning;
      dCost += costUsd;

      const existing = modelMap.get(baseModel) ?? {
        agents: new Set<AgentId>(),
        efforts: new Set<string>(),
        tokens: { input: 0, output: 0, cacheWrite: 0, cacheRead: 0, reasoning: 0 },
        costUsd: 0,
        status,
      };
      existing.agents.add(share.agentId);
      if (thinkingEffort) existing.efforts.add(thinkingEffort);
      existing.tokens.input += scaled.input;
      existing.tokens.output += scaled.output;
      existing.tokens.cacheWrite += scaled.cacheWrite;
      existing.tokens.cacheRead += scaled.cacheRead;
      existing.tokens.reasoning += scaled.reasoning;
      existing.costUsd += costUsd;
      existing.status = status;
      modelMap.set(baseModel, existing);
    }

    for (const [agentKey, tCount] of Object.entries(day.tasksByAgent) as Array<[AgentId, number]>) {
      const scaledTasks = Math.round(tCount * projectScale);
      agentTotals[agentKey].tasks += scaledTasks;
      if (selectedAgents.has(agentKey)) {
        dTasks += scaledTasks;
      }
    }
    for (const [agentKey, act] of Object.entries(day.activeSecByAgent) as Array<[AgentId, number]>) {
      if (selectedAgents.has(agentKey)) {
        dAct += Math.round(act * projectScale);
      }
    }

    const dTotal = dIn + dOut + dCw + dCr + dRe;
    totalInput += dIn;
    totalOutput += dOut;
    totalCacheWrite += dCw;
    totalCacheRead += dCr;
    totalReasoning += dRe;
    totalCostUsd += dCost;
    totalTasks += dTasks;
    totalActiveSeconds += dAct;

    daily.push({
      date: day.date,
      totalTokens: dTotal,
      input: dIn,
      output: dOut,
      cacheWrite: dCw,
      cacheRead: dCr,
      reasoning: dRe,
      costUsd: dCost,
      tasks: dTasks,
      activeSeconds: dAct,
    });
  }

  const totalTokens = totalInput + totalOutput + totalCacheWrite + totalCacheRead + totalReasoning;

  // Build Models list (unified by normalized baseModel)
  let unpricedModelCount = 0;
  let unpricedTokens = 0;
  const models: ComputedModelRow[] = [...modelMap.entries()]
    .map(([modelId, entry]) => {
      const mTotal = sumBuckets(entry.tokens);
      if (entry.status === "unpriced" && mTotal > 0) {
        unpricedModelCount += 1;
        unpricedTokens += mTotal;
      }
      return {
        modelId,
        vendor: catalog[modelId]?.vendor ?? "Custom",
        agents: [...entry.agents],
        thinkingEfforts: [...entry.efforts],
        tokens: entry.tokens,
        totalTokens: mTotal,
        costUsd: entry.costUsd,
        pricingStatus: entry.status,
        sharePct: totalTokens > 0 ? (mTotal / totalTokens) * 100 : 0,
      };
    })
    .sort((a, b) => b.totalTokens - a.totalTokens);

  // Build Sessions & Projects
  for (const s of SAMPLE_SESSIONS) {
    agentTotals[s.agentId].sessions += 1;
  }

  const sessions: ComputedSessionRow[] = matchingSessions
    .map((s) => {
      const sTotal = sumBuckets(s.tokens);
      const { baseModel, thinkingEffort, rate } = resolveRate(s.modelId, catalog);
      const { costUsd, status } = priceBuckets(s.tokens, rate);
      return {
        ...s,
        displayModelId: baseModel,
        thinkingEffort,
        totalTokens: sTotal,
        costUsd,
        pricingStatus: status,
      };
    })
    .sort((a, b) => b.lastActiveAt.localeCompare(a.lastActiveAt));

  const projectMap = new Map<
    string,
    {
      project: string;
      projectPath: string;
      agents: Set<AgentId>;
      sessions: number;
      tasks: number;
      activeSeconds: number;
      totalTokens: number;
      costUsd: number;
      hasUnpriced: boolean;
    }
  >();

  for (const s of sessions) {
    const cur = projectMap.get(s.project) ?? {
      project: s.project,
      projectPath: s.projectPath,
      agents: new Set<AgentId>(),
      sessions: 0,
      tasks: 0,
      activeSeconds: 0,
      totalTokens: 0,
      costUsd: 0,
      hasUnpriced: false,
    };
    cur.agents.add(s.agentId);
    cur.sessions += 1;
    cur.tasks += s.tasks;
    cur.activeSeconds += s.activeSeconds;
    cur.totalTokens += s.totalTokens;
    cur.costUsd += s.costUsd;
    if (s.pricingStatus === "unpriced" && s.totalTokens > 0) cur.hasUnpriced = true;
    projectMap.set(s.project, cur);
  }

  const projects: ComputedProjectRow[] = [...projectMap.values()]
    .map((p) => ({ ...p, agents: [...p.agents] }))
    .sort((a, b) => b.totalTokens - a.totalTokens);

  // Tool counts & Prompt categories
  const toolCounts = new Map<string, number>();
  const catCounts = new Map<string, number>();
  for (const s of sessions) {
    for (const t of s.topTools) {
      toolCounts.set(t.name, (toolCounts.get(t.name) ?? 0) + t.count);
    }
    catCounts.set(s.promptCategory, (catCounts.get(s.promptCategory) ?? 0) + s.tasks);
  }
  const tools = [...toolCounts.entries()]
    .map(([name, count]) => ({ name, count }))
    .sort((a, b) => b.count - a.count);

  const catTotal = [...catCounts.values()].reduce((a, b) => a + b, 0);
  const promptCategories = [...catCounts.entries()]
    .map(([slug, count]) => ({
      slug,
      label: CATEGORY_META[slug] ?? slug,
      count,
      sharePct: catTotal > 0 ? (count / catTotal) * 100 : 0,
    }))
    .sort((a, b) => b.count - a.count);

  const todayRow = daily[daily.length - 1];
  const yesterdayRow = daily[daily.length - 2];
  const promptTotal = totalInput + totalCacheWrite + totalCacheRead;
  const scaleFactor = selectedAgents.size / Math.max(1, AGENT_PROFILES.length - 1);

  // Full 180-day heatmap series independent of short range selector (7d/30d/90d)
  const heatmapDaily: ComputedDailyRow[] = DAILY_HISTORY.map((day) => {
    let dIn = 0;
    let dOut = 0;
    let dCw = 0;
    let dCr = 0;
    let dRe = 0;
    let dCost = 0;
    let dTasks = 0;
    let dAct = 0;
    for (const share of day.modelShares) {
      if (!selectedAgents.has(share.agentId)) continue;
      const scaled: TokenBuckets =
        projectScale === 1
          ? share.tokens
          : {
              input: Math.round(share.tokens.input * projectScale),
              output: Math.round(share.tokens.output * projectScale),
              cacheWrite: Math.round(share.tokens.cacheWrite * projectScale),
              cacheRead: Math.round(share.tokens.cacheRead * projectScale),
              reasoning: Math.round(share.tokens.reasoning * projectScale),
            };
      dIn += scaled.input;
      dOut += scaled.output;
      dCw += scaled.cacheWrite;
      dCr += scaled.cacheRead;
      dRe += scaled.reasoning;
      const { rate } = resolveRate(share.modelId, catalog);
      dCost += priceBuckets(scaled, rate).costUsd;
    }
    for (const [agentKey, tCount] of Object.entries(day.tasksByAgent) as Array<[AgentId, number]>) {
      if (selectedAgents.has(agentKey)) dTasks += Math.round(tCount * projectScale);
    }
    for (const [agentKey, act] of Object.entries(day.activeSecByAgent) as Array<[AgentId, number]>) {
      if (selectedAgents.has(agentKey)) dAct += Math.round(act * projectScale);
    }
    return {
      date: day.date,
      totalTokens: dIn + dOut + dCw + dCr + dRe,
      input: dIn,
      output: dOut,
      cacheWrite: dCw,
      cacheRead: dCr,
      reasoning: dRe,
      costUsd: dCost,
      tasks: dTasks,
      activeSeconds: dAct,
    };
  });

  return {
    totalTokens,
    totalInput,
    totalOutput,
    totalCacheWrite,
    totalCacheRead,
    totalReasoning,
    totalCostUsd,
    unpricedModelCount,
    unpricedTokens,
    pricedCoverage: totalTokens > 0 ? (totalTokens - unpricedTokens) / totalTokens : 1,
    totalTasks,
    totalActiveSeconds,
    avgTaskSeconds: totalTasks > 0 ? Math.round(totalActiveSeconds / totalTasks) : 0,
    cacheShare: promptTotal > 0 ? totalCacheRead / promptTotal : 0,
    todayTokens: todayRow?.totalTokens ?? 0,
    yesterdayTokens: yesterdayRow?.totalTokens ?? 0,
    todayCostUsd: todayRow?.costUsd ?? 0,
    hourlyTasks: HOURLY_PROFILE.map((v) => Math.round(v * scaleFactor * projectScale)),
    models,
    projects,
    sessions,
    daily,
    heatmapDaily,
    tools,
    promptCategories,
    agentTotals,
  };
}
