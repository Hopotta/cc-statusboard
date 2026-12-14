export type PrototypeScheme = "A" | "B" | "C";
export type ThemePreference = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";
export type TimeRange = "7d" | "30d" | "90d" | "all" | "custom";

export interface CustomDateRange {
  start: string; // YYYY-MM-DD
  end: string;   // YYYY-MM-DD
}

export type RefreshMode = "smart" | "poll" | "manual";
export type CloseBehavior = "tray" | "quit";

export type AgentId =
  | "claude-code"
  | "codex"
  | "cursor"
  | "gemini-cli"
  | "opencode"
  | "deepseek-harness"
  | "antigravity";

export interface CapabilityFlags {
  exactTokens: "yes" | "conditional" | "fixture";
  cacheBreakdown: boolean;
  reasoningTokens: boolean;
  toolCalls: boolean;
  tasksAndTime: boolean;
  subagentFolding: boolean;
  realtimeWatch: boolean;
}

export type AgentConnectionState = "connected" | "partial" | "not_detected";

export interface AgentProfile {
  id: AgentId;
  name: string;
  shortName: string;
  color: string;
  state: AgentConnectionState;
  storageFormat: string;
  detectedPath: string;
  lastScanMs: number;
  parsedRecords: number;
  skippedRecords: number;
  capabilities: CapabilityFlags;
  note?: string;
}

export type PricingStatus = "catalog" | "user_override" | "explicit_zero" | "unpriced";

export interface ModelRateCard {
  modelId: string;
  vendor: string;
  inputPerM: number; // USD per 1M tokens
  outputPerM: number;
  cacheWritePerM: number;
  cacheReadPerM: number;
  reasoningPerM?: number;
  cacheWrite1hPerM?: number;
  longContextThreshold?: number;
  longContextInputMultiplier?: number;
  longContextOutputMultiplier?: number;
  status: PricingStatus;
  effectiveFrom: string;
  discountMultiplier?: number;
}

export interface TokenBuckets {
  input: number;
  output: number;
  cacheWrite: number;
  cacheRead: number;
  reasoning: number;
}

export interface SessionRecord {
  id: string;
  agentId: AgentId;
  project: string;
  projectPath: string;
  modelId: string;
  startedAt: string;
  lastActiveAt: string;
  tasks: number;
  activeSeconds: number;
  subagentFiles: number;
  tokens: TokenBuckets;
  tokenCompleteness: "exact" | "metadata_only";
  topTools: Array<{ name: string; count: number }>;
  promptCategory: string;
  timeline: Array<{ t: string; kind: "user" | "assistant" | "tool"; label: string }>;
}

export interface DailyPoint {
  date: string; // YYYY-MM-DD UTC
  byAgent: Partial<Record<AgentId, TokenBuckets>>;
  tasksByAgent: Partial<Record<AgentId, number>>;
  activeSecByAgent: Partial<Record<AgentId, number>>;
  modelShares: Array<{ modelId: string; agentId: AgentId; tokens: TokenBuckets }>;
}

export interface ComputedModelRow {
  /** Normalized display model name (thinking_effort suffix stripped). */
  modelId: string;
  vendor: string;
  agents: AgentId[];
  thinkingEfforts: string[];
  tokens: TokenBuckets;
  totalTokens: number;
  costUsd: number;
  pricingStatus: PricingStatus;
  sharePct: number;
}

export interface ComputedProjectRow {
  project: string;
  projectPath: string;
  agents: AgentId[];
  sessions: number;
  tasks: number;
  activeSeconds: number;
  totalTokens: number;
  costUsd: number;
  hasUnpriced: boolean;
}

export interface ComputedSessionRow extends SessionRecord {
  /** Cleaned display model ID without thinking_effort suffix. */
  displayModelId: string;
  thinkingEffort: string | null;
  totalTokens: number;
  costUsd: number;
  pricingStatus: PricingStatus;
}

export interface ComputedDailyRow {
  date: string;
  totalTokens: number;
  input: number;
  output: number;
  cacheWrite: number;
  cacheRead: number;
  reasoning: number;
  costUsd: number;
  tasks: number;
  activeSeconds: number;
}

export interface ComputedDataset {
  totalTokens: number;
  totalInput: number;
  totalOutput: number;
  totalCacheWrite: number;
  totalCacheRead: number;
  totalReasoning: number;
  totalCostUsd: number;
  unpricedModelCount: number;
  unpricedTokens: number;
  pricedCoverage: number; // 0..1
  totalTasks: number;
  totalActiveSeconds: number;
  avgTaskSeconds: number;
  cacheShare: number; // 0..1
  todayTokens: number;
  yesterdayTokens: number;
  todayCostUsd: number;
  hourlyTasks: number[];
  models: ComputedModelRow[];
  projects: ComputedProjectRow[];
  sessions: ComputedSessionRow[];
  daily: ComputedDailyRow[];
  heatmapDaily: ComputedDailyRow[];
  tools: Array<{ name: string; count: number }>;
  promptCategories: Array<{ slug: string; label: string; count: number; sharePct: number }>;
  agentTotals: Record<
    AgentId,
    { tokens: number; costUsd: number; sessions: number; tasks: number; hasUnpriced: boolean }
  >;
}

export interface RefreshSettings {
  mode: RefreshMode;
  intervalSeconds: number;
  trayEcoMode: boolean;
  autostart: boolean;
  closeBehavior: CloseBehavior;
  approxUsdPrefix: boolean;
  autoDailyPricingSync: boolean;
  customPaths: Partial<Record<AgentId, string>>;
}

export type WindowFrameMode = "win11_dwm" | "win10_composited" | "other";

export interface FilterStats {
  userEntries: number;
  toolResult: number;
  isMeta: number;
  injected: number;
  tasks: number;
}

export interface TelemetrySnapshot {
  schemaVersion: number;
  generatedAt: string;
  fromCache: boolean;
  scanDurationMs: number;
  agents: AgentProfile[];
  sessions: SessionRecord[];
  dailySeries: DailyPoint[];
  hourlyTasksByAgent: Partial<Record<AgentId, number[]>>;
  promptCategoryCountsByAgent: Partial<Record<AgentId, Record<string, number>>>;
  filterStats: FilterStats;
  minDate: string;
  maxDate: string;
}

export interface PersistedAppSettings extends RefreshSettings {
  schemaVersion: number;
  locale: "zh-CN" | "en-US";
  scheme: PrototypeScheme;
  theme: ThemePreference;
}

export interface BootstrapPayload {
  appVersion: string;
  frameMode: WindowFrameMode;
  settings: PersistedAppSettings;
  catalog: Record<string, ModelRateCard>;
  pricingSyncMeta: {
    catalogVersion: string;
    lastSyncedAt: string;
    source: "bundled" | "remote" | "offline_fallback";
    syncedModelCount: number;
  };
  snapshot: TelemetrySnapshot | null;
}
