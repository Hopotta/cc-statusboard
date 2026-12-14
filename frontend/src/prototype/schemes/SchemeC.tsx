import { useMemo, useState } from "react";
import {
  formatCompactTokens,
  formatDuration,
  formatEstimatedUsd,
  formatPercent,
} from "../formatters";
import { resolveRateCard } from "../pricingEngine";
import type { I18nDict, Locale } from "../i18n";
import type {
  AgentId,
  AgentProfile,
  ComputedDataset,
  CustomDateRange,
  ModelRateCard,
  SessionRecord,
  TimeRange,
} from "../types";
import {
  AlertIcon,
  ChevronIcon,
  PanelRightIcon,
  SearchIcon,
  SettingsIcon,
} from "../icons";
import {
  CompactHeatmap,
  SessionInspectorBody,
  TokenTrendChart,
} from "../components/VisualPrimitives";
import { RangePicker } from "../components/RangePicker";
import { GlassSelect } from "../components/GlassSelect";
import { useAgentMap, useProgressiveList } from "../hooks/useListHelpers";

type SortKey = "recent" | "tokens" | "cost" | "tasks";

export function SchemeC({
  dataset,
  agents = [],
  allSessions = [],
  selectedAgents,
  onFocusSingleAgent,
  onSelectAllAgents,
  projectFilter,
  onProjectFilterChange,
  range,
  customRange,
  onRangeChange,
  onCustomRangeApply,
  catalog,
  pricingSyncMeta,
  dateBounds,
  t,
  locale,
  approxUsd,
  onOpenPricing,
  onOpenSettings,
}: {
  dataset: ComputedDataset;
  agents?: AgentProfile[];
  allSessions?: SessionRecord[];
  selectedAgents: Set<AgentId>;
  onFocusSingleAgent: (id: AgentId) => void;
  onSelectAllAgents: () => void;
  projectFilter: string | null;
  onProjectFilterChange: (proj: string | null) => void;
  range: TimeRange;
  customRange: CustomDateRange;
  onRangeChange: (r: TimeRange) => void;
  onCustomRangeApply: (next: CustomDateRange) => void;
  catalog: Record<string, ModelRateCard>;
  pricingSyncMeta?: { catalogVersion: string; source: "bundled" | "remote" | "offline_fallback" };
  dateBounds?: { min: string; max: string };
  t: I18nDict;
  locale: Locale;
  approxUsd: boolean;
  onOpenPricing: (modelId: string) => void;
  onOpenSettings: () => void;
}) {
  const [expandedAgents, setExpandedAgents] = useState<Set<AgentId>>(
    () => new Set<AgentId>(["claude-code", "deepseek-harness", "antigravity"]),
  );
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [showMiniCharts, setShowMiniCharts] = useState(true);
  const [search, setSearch] = useState("");
  const [sortBy, setSortBy] = useState<SortKey>("recent");
  const [selectedSessionId, setSelectedSessionId] = useState<string>(
    () => dataset.sessions[0]?.id ?? "",
  );
  const agentMap = useAgentMap(agents);

  const connectedAgentIds = useMemo(() => {
    const connected = agents.filter((a) => a.state !== "not_detected").map((a) => a.id);
    return connected.length > 0 ? connected : agents.map((a) => a.id);
  }, [agents]);
  const allAgentsSelected =
    connectedAgentIds.length > 0 && connectedAgentIds.every((id) => selectedAgents.has(id));

  const projectsByAgent = useMemo(() => {
    const map = new Map<AgentId, string[]>();
    for (const ag of agents) {
      const set = new Set<string>();
      for (const s of allSessions) {
        if (s.agentId === ag.id) set.add(s.project);
      }
      map.set(ag.id, [...set].sort());
    }
    return map;
  }, [agents, allSessions]);

  const rows = useMemo(() => {
    const q = search.trim().toLowerCase();
    const list = dataset.sessions.filter(
      (s) =>
        !q ||
        s.project.toLowerCase().includes(q) ||
        s.displayModelId.toLowerCase().includes(q) ||
        s.id.toLowerCase().includes(q),
    );
    return [...list].sort((a, b) => {
      switch (sortBy) {
        case "tokens":
          return b.totalTokens - a.totalTokens;
        case "cost":
          return b.costUsd - a.costUsd;
        case "tasks":
          return b.tasks - a.tasks;
        case "recent":
        default:
          return b.lastActiveAt.localeCompare(a.lastActiveAt);
      }
    });
  }, [dataset.sessions, search, sortBy]);

  const activeSession = rows.find((r) => r.id === selectedSessionId) ?? rows[0] ?? null;
  const activeSessionRateCard = useMemo(
    () =>
      activeSession
        ? resolveRateCard(activeSession.modelId, catalog).rate ??
          resolveRateCard(activeSession.displayModelId, catalog).rate
        : undefined,
    [activeSession, catalog],
  );
  const {
    visibleItems: visibleRows,
    hasMore: hasMoreRows,
    sentinelRef: rowsSentinelRef,
  } = useProgressiveList(rows);

  const toggleExpand = (id: AgentId) => {
    setExpandedAgents((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  return (
    <div className="flex h-full min-h-0 overflow-hidden">
      {/* Pane 1: Left Agent -> Project Explorer Tree */}
      <aside
        className="flex w-[216px] shrink-0 flex-col"
        style={{
          backgroundColor: "var(--bg-surface)",
          borderRight: "1px solid var(--border-hairline)",
        }}
      >
        <div
          className="flex items-center justify-between px-3.5 py-2.5 text-[12px] font-semibold"
          style={{
            borderBottom: "1px solid var(--border-hairline)",
            color: "var(--text-secondary)",
          }}
        >
          <span>{t.workspaceTree}</span>
          <button
            type="button"
            onClick={() => {
              onSelectAllAgents();
              onProjectFilterChange(null);
            }}
            className="font-normal"
            style={{ color: "var(--accent-text)" }}
          >
            {t.reset}
          </button>
        </div>

        <div className="desktop-scroll flex-1 overflow-y-auto px-2 py-2 text-[13px]">
          <button
            type="button"
            onClick={() => {
              onSelectAllAgents();
              onProjectFilterChange(null);
            }}
            className="mb-1 flex w-full items-center justify-between rounded-md px-2.5 py-1.5 text-left font-medium"
            style={{
              backgroundColor:
                allAgentsSelected && !projectFilter ? "var(--bg-active)" : "transparent",
              color:
                allAgentsSelected && !projectFilter
                  ? "var(--accent-text)"
                  : "var(--text-primary)",
            }}
          >
            <span>{t.allAgents}</span>
            <span className="tnum text-[11px]" style={{ color: "var(--text-muted)" }}>
              {formatCompactTokens(dataset.totalTokens)}
            </span>
          </button>

          <div className="space-y-0.5">
            {agents.map((ag) => {
              const expanded = expandedAgents.has(ag.id);
              const projects = projectsByAgent.get(ag.id) ?? [];
              const stat = dataset.agentTotals[ag.id];
              const isAgentFocused =
                selectedAgents.size === 1 && selectedAgents.has(ag.id) && !projectFilter;
              const disabled = ag.state === "not_detected";

              return (
                <div key={ag.id}>
                  <div
                    className="flex items-center rounded-md px-1 py-1"
                    style={{
                      backgroundColor: isAgentFocused ? "var(--bg-active)" : "transparent",
                      opacity: disabled ? 0.5 : 1,
                    }}
                  >
                    <button
                      type="button"
                      disabled={projects.length === 0}
                      onClick={() => toggleExpand(ag.id)}
                      aria-label={ag.name}
                      className="inline-flex h-5 w-5 items-center justify-center rounded disabled:opacity-20"
                      style={{ color: "var(--text-muted)" }}
                    >
                      <ChevronIcon open={expanded} size={12} />
                    </button>
                    <button
                      type="button"
                      disabled={disabled}
                      onClick={() => {
                        onFocusSingleAgent(ag.id);
                        onProjectFilterChange(null);
                      }}
                      className="flex min-w-0 flex-1 items-center justify-between gap-2 px-1 text-left"
                    >
                      <span className="flex min-w-0 items-center gap-1.5">
                        <span className="h-2 w-2 shrink-0 rounded-full" style={{ backgroundColor: ag.color }} />
                        <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
                          {ag.shortName}
                        </span>
                      </span>
                      <span className="tnum shrink-0 text-[11px]" style={{ color: "var(--text-muted)" }}>
                        {disabled ? t.notDetected : formatCompactTokens(stat.tokens)}
                      </span>
                    </button>
                  </div>

                  {expanded && projects.length > 0 && (
                    <div
                      className="ml-3.5 space-y-0.5 py-0.5 pl-2.5"
                      style={{ borderLeft: "1px solid var(--border-hairline)" }}
                    >
                      {projects.map((proj) => {
                        const isProjActive =
                          selectedAgents.size === 1 &&
                          selectedAgents.has(ag.id) &&
                          projectFilter === proj;
                        return (
                          <button
                            key={`${ag.id}-${proj}`}
                            type="button"
                            onClick={() => {
                              onFocusSingleAgent(ag.id);
                              onProjectFilterChange(proj);
                            }}
                            className="flex w-full items-center justify-between rounded px-2 py-1 text-left text-[12px]"
                            style={{
                              backgroundColor: isProjActive ? "var(--bg-active)" : "transparent",
                              color: isProjActive ? "var(--accent-text)" : "var(--text-secondary)",
                            }}
                          >
                            <span className="truncate">{proj}</span>
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>

        <div
          className="flex items-center justify-between px-3 py-2 text-[12px]"
          style={{ borderTop: "1px solid var(--border-hairline)", color: "var(--text-muted)" }}
        >
          <span>
            {dataset.unpricedModelCount > 0 ? (
              <button
                type="button"
                onClick={() => {
                  const first = dataset.models.find((m) => m.pricingStatus === "unpriced");
                  if (first) onOpenPricing(first.modelId);
                }}
                className="inline-flex items-center gap-1 font-medium"
                style={{ color: "var(--semantic-amber)" }}
              >
                <AlertIcon size={12} />
                {dataset.unpricedModelCount} {t.unpricedSummary}
              </button>
            ) : (
              <span style={{ color: "var(--semantic-emerald)" }}>{t.allPriced}</span>
            )}
          </span>
          <button
            type="button"
            onClick={onOpenSettings}
            aria-label={t.settingsTitle}
            className="glass-btn inline-flex h-6 w-6 items-center justify-center rounded"
          >
            <SettingsIcon size={14} />
          </button>
        </div>
      </aside>

      {/* Pane 2: Center High-Density Master Workspace */}
      <div className="canvas-ambient flex min-w-0 flex-1 flex-col overflow-hidden">
        <header className="glass-bar shrink-0 px-4 py-2.5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-wrap items-center gap-4 text-[12px]">
              <div>
                <span style={{ color: "var(--text-muted)" }}>Tokens </span>
                <span className="tnum font-semibold" style={{ color: "var(--glass-fg)" }}>
                  {formatCompactTokens(dataset.totalTokens)}
                </span>
              </div>
              <div>
                <span style={{ color: "var(--text-muted)" }}>{t.colCost} </span>
                <span className="tnum font-semibold" style={{ color: "var(--glass-fg)" }}>
                  {formatEstimatedUsd(dataset.totalCostUsd, approxUsd)}
                </span>
              </div>
              <div>
                <span style={{ color: "var(--text-muted)" }}>{t.cacheHitRate} </span>
                <span className="tnum font-semibold" style={{ color: "var(--semantic-emerald)" }}>
                  {formatPercent(dataset.cacheShare)}
                </span>
              </div>
              <div>
                <span style={{ color: "var(--text-muted)" }}>{t.colTasks} </span>
                <span className="tnum font-semibold" style={{ color: "var(--glass-fg)" }}>
                  {dataset.totalTasks}
                </span>
              </div>
              <div>
                <span style={{ color: "var(--text-muted)" }}>{t.activeTime} </span>
                <span className="tnum font-semibold" style={{ color: "var(--glass-fg)" }}>
                  {formatDuration(dataset.totalActiveSeconds)}
                </span>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <div className="relative">
                <SearchIcon
                  size={13}
                  className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2"
                  style={{ color: "var(--text-muted)" }}
                />
                <input
                  type="search"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder={t.searchSessions}
                  className="w-40 rounded-md py-1 pl-7 pr-2 text-[12px]"
                  style={{
                    backgroundColor: "var(--bg-subtle)",
                    color: "var(--text-primary)",
                  }}
                />
              </div>

              <GlassSelect
                value={sortBy}
                onChange={(v) => setSortBy(v)}
                ariaLabel={t.sortRecent}
                compact
                align="right"
                widthClass="w-40"
                options={[
                  { value: "recent", label: t.sortRecent },
                  { value: "tokens", label: t.sortTokens },
                  { value: "cost", label: t.sortCost },
                  { value: "tasks", label: t.sortTasks },
                ]}
              />

              <RangePicker
                range={range}
                customRange={customRange}
                onRangeChange={onRangeChange}
                onCustomRangeApply={onCustomRangeApply}
                dateBounds={dateBounds}
                t={t}
                locale={locale}
                variant="compact"
              />

              <button
                type="button"
                onClick={() => setShowMiniCharts((v) => !v)}
                className="glass-btn rounded-md px-2 py-1 text-[12px]"
              >
                {showMiniCharts ? t.hideCharts : t.showCharts}
              </button>

              <button
                type="button"
                data-active={inspectorOpen}
                onClick={() => setInspectorOpen((v) => !v)}
                title={t.inspectorTitle}
                aria-label={t.inspectorTitle}
                className="glass-btn inline-flex h-7 w-7 items-center justify-center rounded-md"
              >
                <PanelRightIcon size={15} />
              </button>
            </div>
          </div>
        </header>

        <div className="desktop-scroll flex-1 space-y-4 overflow-y-auto p-4">
          {showMiniCharts && (
            <div className="grid grid-cols-1 gap-3 xl:grid-cols-12">
              <div className="surface-card rounded-xl p-3.5 xl:col-span-7">
                <TokenTrendChart days={dataset.daily} t={t} approxUsd={approxUsd} height={152} />
              </div>
              <div className="surface-card rounded-xl p-3.5 xl:col-span-5">
                <div className="mb-2 text-[12px] font-medium" style={{ color: "var(--text-secondary)" }}>
                  {t.activityHeatmap}
                </div>
                <CompactHeatmap days={dataset.heatmapDaily} t={t} approxUsd={approxUsd} compact />
              </div>
            </div>
          )}

          <div className="surface-card overflow-hidden rounded-xl">
            <div
              className="flex items-center justify-between px-3.5 py-2 text-[12px]"
              style={{
                borderBottom: "1px solid var(--border-hairline)",
                color: "var(--text-muted)",
              }}
            >
              <span className="tnum">
                {t.navSessions} · {rows.length}
                {projectFilter ? ` · ${projectFilter}` : ""}
              </span>
            </div>
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-left text-[12.5px]">
                <thead>
                  <tr
                    style={{
                      backgroundColor: "var(--bg-subtle)",
                      borderBottom: "1px solid var(--border-hairline)",
                      color: "var(--text-muted)",
                    }}
                  >
                    <th className="whitespace-nowrap px-2.5 py-2 font-medium">{t.colProjectSession}</th>
                    <th className="whitespace-nowrap px-2 py-2 font-medium">{t.colAgent}</th>
                    <th className="whitespace-nowrap px-2 py-2 font-medium">{t.colModel}</th>
                    <th className="whitespace-nowrap px-2 py-2 text-right font-medium">{t.colTokens}</th>
                    <th className="whitespace-nowrap px-2 py-2 text-right font-medium">{t.colCost}</th>
                    <th className="whitespace-nowrap px-2 py-2 text-right font-medium">{t.colTasks}</th>
                    <th className="whitespace-nowrap px-2.5 py-2 text-right font-medium">{t.colLastActive}</th>
                  </tr>
                </thead>
                <tbody>
                  {visibleRows.map((s) => {
                    const ag = agentMap.get(s.agentId);
                    const selected = activeSession?.id === s.id;
                    return (
                      <tr
                        key={`${s.agentId}:${s.id}`}
                        onClick={() => {
                          setSelectedSessionId(s.id);
                          if (!inspectorOpen) setInspectorOpen(true);
                        }}
                        className="cursor-pointer"
                        style={{
                          backgroundColor: selected ? "var(--bg-active)" : "transparent",
                          borderBottom: "1px solid var(--border-hairline)",
                          transition: "background-color 0.12s ease",
                        }}
                      >
                        <td className="max-w-[155px] px-2.5 py-2">
                          <div className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
                            {s.project}
                          </div>
                          <div className="mono-id truncate text-[11px]" style={{ color: "var(--text-muted)" }}>
                            {s.id}
                          </div>
                        </td>
                        <td className="whitespace-nowrap px-2 py-2">
                          <span className="inline-flex items-center gap-1.5" style={{ color: "var(--text-secondary)" }}>
                            <span className="h-2 w-2 rounded-full" style={{ backgroundColor: ag?.color }} />
                            {ag?.shortName}
                          </span>
                        </td>
                        <td
                          className="mono-id max-w-[140px] truncate whitespace-nowrap px-2 py-2 text-[11.5px]"
                          style={{ color: "var(--text-secondary)" }}
                        >
                          {s.displayModelId}
                        </td>
                        <td
                          className="tnum whitespace-nowrap px-2 py-2 text-right font-medium"
                          style={{ color: "var(--text-primary)" }}
                        >
                          {s.tokenCompleteness === "metadata_only" ? (
                            <span className="text-[11px]" style={{ color: "var(--semantic-amber)" }}>
                              {t.metadataOnly}
                            </span>
                          ) : (
                            formatCompactTokens(s.totalTokens)
                          )}
                        </td>
                        <td className="tnum whitespace-nowrap px-2 py-2 text-right">
                          {s.tokenCompleteness === "metadata_only" ? (
                            <span style={{ color: "var(--text-muted)" }}>—</span>
                          ) : s.pricingStatus === "unpriced" ? (
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                onOpenPricing(s.displayModelId);
                              }}
                              className="rounded px-1.5 py-0.5 text-[11px] font-medium"
                              style={{
                                backgroundColor: "var(--semantic-amber-soft)",
                                color: "var(--semantic-amber)",
                              }}
                            >
                              {t.unpriced}
                            </button>
                          ) : (
                            formatEstimatedUsd(s.costUsd, approxUsd)
                          )}
                        </td>
                        <td className="tnum whitespace-nowrap px-2 py-2 text-right" style={{ color: "var(--text-secondary)" }}>
                          {s.tasks}
                        </td>
                        <td
                          className="tnum whitespace-nowrap px-2.5 py-2 text-right text-[11.5px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {s.lastActiveAt.slice(5, 16).replace("T", " ")}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
              {hasMoreRows && <div ref={rowsSentinelRef} className="h-6" />}
            </div>
          </div>
        </div>
      </div>

      {/* Pane 3: Collapsible Right Live Inspector Panel */}
      {inspectorOpen && (
        <aside
          className="flex w-[312px] shrink-0 flex-col"
          style={{
            backgroundColor: "var(--bg-surface)",
            borderLeft: "1px solid var(--border-hairline)",
          }}
        >
          <div
            className="glass-bar flex items-center justify-between px-4 py-2.5 text-[13px] font-semibold"
            style={{ color: "var(--glass-fg)" }}
          >
            <span>{t.inspectorTitle}</span>
            <button
              type="button"
              onClick={() => setInspectorOpen(false)}
              className="glass-btn rounded px-1.5 py-0.5 text-[11px] font-normal"
            >
              {t.collapse}
            </button>
          </div>
          <div className="desktop-scroll flex-1 overflow-y-auto p-4">
            {activeSession ? (
              <SessionInspectorBody
                session={activeSession}
                rateCard={activeSessionRateCard}
                catalogVersion={pricingSyncMeta?.catalogVersion}
                catalogSource={pricingSyncMeta?.source}
                t={t}
                approxUsd={approxUsd}
                onOpenPricing={onOpenPricing}
              />
            ) : (
              <p className="text-[13px]" style={{ color: "var(--text-muted)" }}>
                {t.selectSessionHint}
              </p>
            )}
          </div>
        </aside>
      )}
    </div>
  );
}
