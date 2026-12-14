import { parseModelIdentity } from "./modelIdentity";
import { priceBuckets, sumBuckets } from "./mockData";
import type {
  AgentId,
  ComputedDailyRow,
  ComputedDataset,
  ComputedModelRow,
  ComputedProjectRow,
  ComputedSessionRow,
  CustomDateRange,
  DailyPoint,
  ModelRateCard,
  PricingStatus,
  TelemetrySnapshot,
  TimeRange,
  TokenBuckets,
} from "./types";

const ALL_AGENT_IDS: AgentId[] = [
  "claude-code",
  "deepseek-harness",
  "antigravity",
  "codex",
  "opencode",
  "cursor",
  "gemini-cli",
];

const CATEGORY_LABELS: Record<string, string> = {
  debug: "Debug / fix",
  feature: "New feature",
  refactor: "Refactor",
  ui: "UI / style tweak",
  review: "Review / test",
  plan: "Plan / design",
  explain: "Explain / docs",
  git: "Git operations",
  run: "Run / execute",
  maintain: "Cleanup / system",
  report: "Docs / reports",
  config: "Config / setup",
  explore: "Explore",
  continue: "Continue / ack",
  other: "Other",
};

function resolveRateCard(
  rawModelId: string,
  catalog: Record<string, ModelRateCard>,
): { baseModel: string; thinkingEffort: string | null; rate: ModelRateCard | undefined } {
  const identity = parseModelIdentity(rawModelId);
  const candidates = [
    rawModelId.trim(),
    identity.baseModel,
    ...(identity.familyFallback ? [identity.familyFallback] : []),
  ];

  for (const c of candidates) {
    if (catalog[c]) {
      return { baseModel: identity.baseModel, thinkingEffort: identity.thinkingEffort, rate: catalog[c] };
    }
  }
  const entries = Object.entries(catalog);
  for (const c of candidates) {
    const low = c.toLowerCase();
    const exactCi = entries.find(([k]) => k.toLowerCase() === low);
    if (exactCi) {
      return { baseModel: identity.baseModel, thinkingEffort: identity.thinkingEffort, rate: exactCi[1] };
    }
  }
  let best: [number, ModelRateCard] | null = null;
  for (const c of candidates) {
    const low = c.toLowerCase();
    for (const [k, card] of entries) {
      const kl = k.toLowerCase();
      if (kl.length >= 4 && low.startsWith(kl)) {
        const ch = low[kl.length];
        if (!ch || "-_:@.".includes(ch)) {
          if (!best || kl.length > best[0]) best = [kl.length, card];
        }
      }
    }
  }
  return {
    baseModel: identity.baseModel,
    thinkingEffort: identity.thinkingEffort,
    rate: best?.[1],
  };
}

function isoDateDaysAgo(anchorIso: string, daysAgo: number): string {
  const base = Date.parse(`${anchorIso}T00:00:00Z`);
  if (!Number.isFinite(base)) return anchorIso;
  const d = new Date(base - daysAgo * 86400_000);
  return d.toISOString().slice(0, 10);
}

/** Build a continuous daily array covering at least 26 weeks (182 days) and expanding up to 52 weeks when older history exists. */
function buildContinuousHeatmap(
  dailyMap: Map<string, DailyPoint>,
  minDateIso: string,
  endDateIso: string,
  selectedAgents: Set<AgentId>,
  catalog: Record<string, ModelRateCard>,
): ComputedDailyRow[] {
  const minMs = Date.parse(`${minDateIso}T00:00:00Z`);
  const endMs = Date.parse(`${endDateIso}T00:00:00Z`);
  const spanDays =
    Number.isFinite(minMs) && Number.isFinite(endMs) && endMs >= minMs
      ? Math.round((endMs - minMs) / 86400_000) + 1
      : 182;
  // Align to whole weeks (min 26 weeks = 182 days, max 52 weeks = 364 days)
  const totalDays = Math.min(364, Math.max(182, Math.ceil(spanDays / 7) * 7));
  const rows: ComputedDailyRow[] = [];
  for (let offset = totalDays - 1; offset >= 0; offset -= 1) {
    const date = isoDateDaysAgo(endDateIso, offset);
    const point = dailyMap.get(date);
    if (!point) {
      rows.push({
        date,
        totalTokens: 0,
        input: 0,
        output: 0,
        cacheWrite: 0,
        cacheRead: 0,
        reasoning: 0,
        costUsd: 0,
        tasks: 0,
        activeSeconds: 0,
      });
      continue;
    }
    let dIn = 0;
    let dOut = 0;
    let dCw = 0;
    let dCr = 0;
    let dRe = 0;
    let dCost = 0;
    let dTasks = 0;
    let dAct = 0;

    for (const share of point.modelShares) {
      if (!selectedAgents.has(share.agentId)) continue;
      dIn += share.tokens.input;
      dOut += share.tokens.output;
      dCw += share.tokens.cacheWrite;
      dCr += share.tokens.cacheRead;
      dRe += share.tokens.reasoning;
      const { rate } = resolveRateCard(share.modelId, catalog);
      dCost += priceBuckets(share.tokens, rate).costUsd;
    }
    for (const [aid, c] of Object.entries(point.tasksByAgent) as Array<[AgentId, number]>) {
      if (selectedAgents.has(aid)) dTasks += c;
    }
    for (const [aid, sec] of Object.entries(point.activeSecByAgent) as Array<[AgentId, number]>) {
      if (selectedAgents.has(aid)) dAct += sec;
    }

    rows.push({
      date,
      totalTokens: dIn + dOut + dCw + dCr + dRe,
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
  return rows;
}

export function computeDatasetFromSnapshot(
  snapshot: TelemetrySnapshot,
  selectedAgents: Set<AgentId>,
  range: TimeRange,
  catalog: Record<string, ModelRateCard>,
  projectFilter: string | null = null,
  customRange?: CustomDateRange,
): ComputedDataset {
  const maxDate = snapshot.maxDate || new Date().toISOString().slice(0, 10);
  const dailyMap = new Map<string, DailyPoint>();
  for (const pt of snapshot.dailySeries) {
    dailyMap.set(pt.date, pt);
  }

  let startDate: string | null = null;
  let endDate: string | null = null;
  if (range === "7d") {
    startDate = isoDateDaysAgo(maxDate, 6);
    endDate = maxDate;
  } else if (range === "30d") {
    startDate = isoDateDaysAgo(maxDate, 29);
    endDate = maxDate;
  } else if (range === "90d") {
    startDate = isoDateDaysAgo(maxDate, 89);
    endDate = maxDate;
  } else if (range === "custom" && customRange) {
    startDate = customRange.start <= customRange.end ? customRange.start : customRange.end;
    endDate = customRange.start <= customRange.end ? customRange.end : customRange.start;
  }

  const inRange = (isoDate: string): boolean => {
    if (startDate && isoDate < startDate) return false;
    if (endDate && isoDate > endDate) return false;
    return true;
  };

  // Sessions matching agent, date range, and optional project filter
  const allRangeSessions = snapshot.sessions.filter((s) =>
    inRange(s.lastActiveAt.slice(0, 10)),
  );
  const matchingSessions = allRangeSessions.filter(
    (s) =>
      selectedAgents.has(s.agentId) &&
      (!projectFilter || s.project === projectFilter),
  );

  // Project scale factor for daily charts when Scheme C filters a single project
  let projectScale = 1;
  if (projectFilter) {
    const totalAll = allRangeSessions
      .filter((s) => selectedAgents.has(s.agentId))
      .reduce((acc, s) => acc + sumBuckets(s.tokens), 0);
    const totalMatch = matchingSessions.reduce((acc, s) => acc + sumBuckets(s.tokens), 0);
    projectScale = totalAll > 0 ? totalMatch / totalAll : 0;
  }

  const agentTotals = Object.fromEntries(
    ALL_AGENT_IDS.map((id) => [
      id,
      { tokens: 0, costUsd: 0, sessions: 0, tasks: 0, hasUnpriced: false },
    ]),
  ) as ComputedDataset["agentTotals"];

  for (const s of allRangeSessions) {
    agentTotals[s.agentId].sessions += 1;
  }

  const filteredPoints = snapshot.dailySeries.filter((pt) => inRange(pt.date));

  let totalInput = 0;
  let totalOutput = 0;
  let totalCacheWrite = 0;
  let totalCacheRead = 0;
  let totalReasoning = 0;
  let totalCostUsd = 0;
  let totalTasks = 0;
  let totalActiveSeconds = 0;

  const modelMap = new Map<
    string,
    {
      agents: Set<AgentId>;
      efforts: Set<string>;
      tokens: TokenBuckets;
      costUsd: number;
      status: PricingStatus;
      vendor: string;
    }
  >();

  const daily: ComputedDailyRow[] = [];

  for (const day of filteredPoints) {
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
      const { baseModel, thinkingEffort, rate } = resolveRateCard(share.modelId, catalog);
      const { costUsd, status } = priceBuckets(scaled, rate);
      const tokSum = sumBuckets(scaled);

      const ag = agentTotals[share.agentId];
      ag.tokens += tokSum;
      ag.costUsd += costUsd;
      if (status === "unpriced" && tokSum > 0) ag.hasUnpriced = true;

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
        vendor: rate?.vendor ?? "Custom",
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
      if (rate?.vendor) existing.vendor = rate.vendor;
      modelMap.set(baseModel, existing);
    }

    for (const [aid, tCount] of Object.entries(day.tasksByAgent) as Array<[AgentId, number]>) {
      const scaledTasks = Math.round(tCount * projectScale);
      agentTotals[aid].tasks += scaledTasks;
      if (selectedAgents.has(aid)) dTasks += scaledTasks;
    }
    for (const [aid, act] of Object.entries(day.activeSecByAgent) as Array<[AgentId, number]>) {
      if (selectedAgents.has(aid)) dAct += Math.round(act * projectScale);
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
        vendor: entry.vendor,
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

  const sessions: ComputedSessionRow[] = matchingSessions
    .map((s) => {
      const sTotal = sumBuckets(s.tokens);
      const { baseModel, thinkingEffort, rate } = resolveRateCard(s.modelId, catalog);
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

  // Tools & prompt categories
  const toolCounts = new Map<string, number>();
  for (const s of sessions) {
    for (const tool of s.topTools) {
      toolCounts.set(tool.name, (toolCounts.get(tool.name) ?? 0) + tool.count);
    }
  }
  const tools = [...toolCounts.entries()]
    .map(([name, count]) => ({ name, count }))
    .sort((a, b) => b.count - a.count);

  const catCounts = new Map<string, number>();
  for (const aid of selectedAgents) {
    const perAgent = snapshot.promptCategoryCountsByAgent[aid];
    if (!perAgent) continue;
    for (const [slug, c] of Object.entries(perAgent)) {
      catCounts.set(slug, (catCounts.get(slug) ?? 0) + c);
    }
  }
  const catTotal = [...catCounts.values()].reduce((a, b) => a + b, 0);
  const promptCategories = [...catCounts.entries()]
    .map(([slug, count]) => ({
      slug,
      label: CATEGORY_LABELS[slug] ?? slug,
      count,
      sharePct: catTotal > 0 ? (count / catTotal) * 100 : 0,
    }))
    .sort((a, b) => b.count - a.count);

  // Local 24h rhythm summed across selected agents
  const hourlyTasks = Array.from({ length: 24 }, () => 0);
  for (const aid of selectedAgents) {
    const arr = snapshot.hourlyTasksByAgent[aid];
    if (!arr) continue;
    for (let h = 0; h < 24 && h < arr.length; h += 1) {
      hourlyTasks[h] += Math.round(arr[h] * projectScale);
    }
  }

  const todayIso = new Date().toISOString().slice(0, 10);
  const yesterdayIso = isoDateDaysAgo(todayIso, 1);
  const heatmapDaily = buildContinuousHeatmap(
    dailyMap,
    snapshot.minDate || isoDateDaysAgo(maxDate, 181),
    maxDate >= todayIso ? maxDate : todayIso,
    selectedAgents,
    catalog,
  );
  const todayRow = heatmapDaily.find((r) => r.date === todayIso) ?? daily[daily.length - 1];
  const yesterdayRow = heatmapDaily.find((r) => r.date === yesterdayIso) ?? daily[daily.length - 2];
  const promptTotal = totalInput + totalCacheWrite + totalCacheRead;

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
    hourlyTasks,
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
