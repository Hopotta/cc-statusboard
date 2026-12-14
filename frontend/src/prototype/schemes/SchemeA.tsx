import { useMemo, useState } from "react";
import { AGENT_PROFILES } from "../mockData";
import {
  formatCompactTokens,
  formatDuration,
  formatEstimatedUsd,
  formatPercent,
  formatShortTime,
} from "../formatters";
import type { I18nDict, Locale } from "../i18n";
import type {
  AgentId,
  AgentProfile,
  ComputedDataset,
  ComputedSessionRow,
  CustomDateRange,
  ModelRateCard,
  TimeRange,
} from "../types";
import {
  AlertIcon,
  ModelsIcon,
  OverviewIcon,
  ProjectsIcon,
  SearchIcon,
  SessionsIcon,
  SettingsIcon,
} from "../icons";
import {
  CompactHeatmap,
  HourlyRhythmChart,
  SessionInspectorBody,
  TokenMixBar,
  TokenTrendChart,
} from "../components/VisualPrimitives";
import { GlassDrawer } from "../components/GlassDrawer";
import { RangePicker } from "../components/RangePicker";

type NavSection = "overview" | "sessions" | "projects" | "models";

export function SchemeA({
  dataset,
  agents = AGENT_PROFILES,
  selectedAgents,
  onToggleAgent,
  onSelectAllAgents,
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
  selectedAgents: Set<AgentId>;
  onToggleAgent: (id: AgentId) => void;
  onSelectAllAgents: () => void;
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
  const [section, setSection] = useState<NavSection>("overview");
  const [search, setSearch] = useState("");
  const [inspectSession, setInspectSession] = useState<ComputedSessionRow | null>(null);

  const filteredSessions = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return dataset.sessions;
    return dataset.sessions.filter(
      (s) =>
        s.project.toLowerCase().includes(q) ||
        s.displayModelId.toLowerCase().includes(q) ||
        s.id.toLowerCase().includes(q),
    );
  }, [dataset.sessions, search]);

  const todayDeltaPct =
    dataset.yesterdayTokens > 0
      ? ((dataset.todayTokens - dataset.yesterdayTokens) / dataset.yesterdayTokens) * 100
      : null;

  const navItems: Array<{ id: NavSection; label: string; icon: typeof OverviewIcon }> = [
    { id: "overview", label: t.navOverview, icon: OverviewIcon },
    { id: "sessions", label: t.navSessions, icon: SessionsIcon },
    { id: "projects", label: t.navProjects, icon: ProjectsIcon },
    { id: "models", label: t.navModels, icon: ModelsIcon },
  ];

  const sectionTitle = navItems.find((n) => n.id === section)?.label ?? t.navOverview;
  const connectedCount = agents.filter((a) => a.state !== "not_detected").length;

  return (
    <div className="flex h-full min-h-0">
      {/* Left Navigation Sidebar */}
      <aside
        className="flex w-[228px] shrink-0 flex-col justify-between"
        style={{
          backgroundColor: "var(--bg-surface)",
          borderRight: "1px solid var(--border-hairline)",
        }}
      >
        <div className="desktop-scroll flex-1 overflow-y-auto px-3 py-4">
          <nav aria-label="Primary navigation" className="space-y-0.5">
            {navItems.map((item) => {
              const Icon = item.icon;
              const active = section === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => setSection(item.id)}
                  className="flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-[13px] font-medium"
                  style={{
                    backgroundColor: active ? "var(--bg-active)" : "transparent",
                    color: active ? "var(--accent-text)" : "var(--text-secondary)",
                    transition: "background-color 0.16s ease, color 0.16s ease",
                  }}
                >
                  <Icon size={15} />
                  <span>{item.label}</span>
                  {item.id === "models" && dataset.unpricedModelCount > 0 && (
                    <span
                      className="tnum ml-auto rounded-full px-1.5 py-0.5 text-[11px]"
                      style={{
                        backgroundColor: "var(--semantic-amber-soft)",
                        color: "var(--semantic-amber)",
                      }}
                    >
                      {dataset.unpricedModelCount}
                    </span>
                  )}
                </button>
              );
            })}
          </nav>

          <div className="mt-6 pt-4" style={{ borderTop: "1px solid var(--border-hairline)" }}>
            <div className="mb-2 flex items-center justify-between px-2.5">
              <span className="text-[12px] font-medium" style={{ color: "var(--text-muted)" }}>
                {t.localAgents}
              </span>
              <button
                type="button"
                onClick={onSelectAllAgents}
                className="text-[11px]"
                style={{ color: "var(--accent-text)" }}
              >
                {t.selectAll}
              </button>
            </div>
            <div className="space-y-0.5">
              {agents.map((agent) => {
                const checked = selectedAgents.has(agent.id);
                const stat = dataset.agentTotals[agent.id];
                const disabled = agent.state === "not_detected";
                return (
                  <button
                    key={agent.id}
                    type="button"
                    disabled={disabled}
                    onClick={() => onToggleAgent(agent.id)}
                    className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[13px] disabled:opacity-45"
                    style={{
                      backgroundColor: checked && !disabled ? "var(--bg-hover)" : "transparent",
                      color: checked && !disabled ? "var(--text-primary)" : "var(--text-muted)",
                      transition: "background-color 0.15s ease, color 0.15s ease",
                    }}
                  >
                    <span
                      className="h-2 w-2 shrink-0 rounded-full"
                      style={{
                        backgroundColor: disabled
                          ? "var(--text-muted)"
                          : checked
                            ? agent.color
                            : "transparent",
                        border: `1.5px solid ${disabled ? "var(--text-muted)" : agent.color}`,
                      }}
                    />
                    <span className="min-w-0 flex-1 truncate">{agent.shortName}</span>
                    <span className="tnum text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {disabled ? t.notDetected : formatCompactTokens(stat.tokens)}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>
        </div>

        <div className="p-3" style={{ borderTop: "1px solid var(--border-hairline)" }}>
          <button
            type="button"
            onClick={onOpenSettings}
            className="flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-[13px]"
            style={{ color: "var(--text-secondary)" }}
          >
            <span className="inline-flex items-center gap-2">
              <SettingsIcon size={15} />
              {t.settingsTitle}
            </span>
            <span className="tnum text-[11px]" style={{ color: "var(--semantic-emerald)" }}>
              {connectedCount}/{agents.length}
            </span>
          </button>
        </div>
      </aside>

      {/* Main Content Area */}
      <div className="canvas-ambient desktop-scroll relative flex-1 overflow-y-auto">
        <header className="glass-bar sticky top-0 z-20 flex items-center justify-between gap-4 px-8 py-3">
          <div className="flex items-baseline gap-3">
            <h1 className="text-[16px] font-semibold tracking-tight" style={{ color: "var(--glass-fg)" }}>
              {sectionTitle}
            </h1>
            <span className="tnum text-[12px]" style={{ color: "var(--text-muted)" }}>
              {selectedAgents.size} {t.selectedSources}
            </span>
          </div>

          <div className="flex items-center gap-2.5">
            {dataset.unpricedModelCount > 0 && (
              <button
                type="button"
                onClick={() => {
                  const first = dataset.models.find((m) => m.pricingStatus === "unpriced");
                  if (first) onOpenPricing(first.modelId);
                }}
                className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[12px] font-medium"
                style={{
                  backgroundColor: "var(--semantic-amber-soft)",
                  color: "var(--semantic-amber)",
                }}
              >
                <AlertIcon size={13} />
                {dataset.unpricedModelCount} {t.unpricedSummary}
              </button>
            )}

            <RangePicker
              range={range}
              customRange={customRange}
              onRangeChange={onRangeChange}
              onCustomRangeApply={onCustomRangeApply}
              dateBounds={dateBounds}
              t={t}
              locale={locale}
              variant="segmented"
            />
          </div>
        </header>

        <main className="mx-auto max-w-5xl space-y-8 px-8 py-7">
          {section === "overview" && (
            <>
              <section className="space-y-6">
                <div className="flex flex-wrap items-end justify-between gap-6">
                  <div>
                    <div className="text-[13px]" style={{ color: "var(--text-muted)" }}>
                      {t.totalTokens}
                    </div>
                    <div
                      className="tnum mt-1 text-[40px] font-semibold leading-none tracking-[-0.03em]"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {formatCompactTokens(dataset.totalTokens)}
                    </div>
                  </div>
                  <div className="text-right">
                    <div className="text-[13px]" style={{ color: "var(--text-muted)" }}>
                      {t.estimatedSpend} ({t.pricingCoverage} {formatPercent(dataset.pricedCoverage, 0)})
                    </div>
                    <div
                      className="tnum mt-1 text-[32px] font-semibold leading-none tracking-[-0.02em]"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {formatEstimatedUsd(dataset.totalCostUsd, approxUsd)}
                    </div>
                  </div>
                </div>

                <div
                  className="grid grid-cols-2 gap-6 py-4 sm:grid-cols-4"
                  style={{
                    borderTop: "1px solid var(--border-hairline)",
                    borderBottom: "1px solid var(--border-hairline)",
                  }}
                >
                  <div>
                    <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.todayThroughput}
                    </div>
                    <div className="tnum mt-1 text-[18px] font-semibold" style={{ color: "var(--text-primary)" }}>
                      {formatCompactTokens(dataset.todayTokens)}
                    </div>
                    <div className="tnum mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {todayDeltaPct !== null
                        ? `${todayDeltaPct >= 0 ? "+" : ""}${todayDeltaPct.toFixed(0)}% ${t.vsYesterday}`
                        : t.syncIdle}
                    </div>
                  </div>
                  <div>
                    <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.cacheHitRate}
                    </div>
                    <div className="tnum mt-1 text-[18px] font-semibold" style={{ color: "var(--semantic-emerald)" }}>
                      {formatPercent(dataset.cacheShare)}
                    </div>
                    <div className="tnum mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.cacheRead} {formatCompactTokens(dataset.totalCacheRead)}
                    </div>
                  </div>
                  <div>
                    <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.totalTasks}
                    </div>
                    <div className="tnum mt-1 text-[18px] font-semibold" style={{ color: "var(--text-primary)" }}>
                      {dataset.totalTasks.toLocaleString("en-US")}
                    </div>
                    <div className="tnum mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.avgPerTask} {formatDuration(dataset.avgTaskSeconds)}
                    </div>
                  </div>
                  <div>
                    <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.activeTime}
                    </div>
                    <div className="tnum mt-1 text-[18px] font-semibold" style={{ color: "var(--text-primary)" }}>
                      {formatDuration(dataset.totalActiveSeconds)}
                    </div>
                    <div className="mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.activeTimeNote}
                    </div>
                  </div>
                </div>
              </section>

              <section className="grid grid-cols-1 gap-5 lg:grid-cols-12">
                <div className="surface-card rounded-xl p-5 lg:col-span-8">
                  <h2 className="mb-3 text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                    {t.activityHeatmap}
                  </h2>
                  <CompactHeatmap days={dataset.heatmapDaily} t={t} approxUsd={approxUsd} />
                </div>
                <div className="surface-card flex flex-col justify-between rounded-xl p-5 lg:col-span-4">
                  <h2 className="mb-3 text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                    {t.workRhythm}
                  </h2>
                  <HourlyRhythmChart hourlyTasks={dataset.hourlyTasks} t={t} />
                  <div
                    className="mt-4 space-y-1.5 pt-3 text-[12px]"
                    style={{ borderTop: "1px solid var(--border-hairline)" }}
                  >
                    {dataset.promptCategories.slice(0, 3).map((cat) => (
                      <div key={cat.slug} className="flex justify-between">
                        <span style={{ color: "var(--text-secondary)" }}>
                          {t.categoryLabels[cat.slug] ?? cat.label}
                        </span>
                        <span className="tnum" style={{ color: "var(--text-muted)" }}>
                          {cat.sharePct.toFixed(0)}%
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              </section>

              <section className="surface-card rounded-xl p-5">
                <h2 className="mb-3 text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                  {t.dailyTrend}
                </h2>
                <TokenTrendChart days={dataset.daily} t={t} approxUsd={approxUsd} height={220} />
              </section>

              <section className="grid grid-cols-1 gap-5 lg:grid-cols-2">
                <div className="surface-card rounded-xl p-5">
                  <div className="mb-3.5 flex items-center justify-between">
                    <h2 className="text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                      {t.modelDistribution}
                    </h2>
                    <button
                      type="button"
                      onClick={() => setSection("models")}
                      className="text-[12px]"
                      style={{ color: "var(--accent-text)" }}
                    >
                      {t.viewAll}
                    </button>
                  </div>
                  <div className="space-y-3.5">
                    {dataset.models.slice(0, 6).map((m) => (
                      <div key={m.modelId} className="space-y-1.5">
                        <div className="flex items-center justify-between gap-2 text-[13px]">
                          <span className="mono-id truncate font-medium" style={{ color: "var(--text-primary)" }}>
                            {m.modelId}
                          </span>
                          <div className="flex shrink-0 items-center gap-3">
                            <span className="tnum text-[12px]" style={{ color: "var(--text-muted)" }}>
                              {formatCompactTokens(m.totalTokens)}
                            </span>
                            {m.pricingStatus === "unpriced" ? (
                              <button
                                type="button"
                                onClick={() => onOpenPricing(m.modelId)}
                                className="rounded px-1.5 py-0.5 text-[11px] font-medium"
                                style={{
                                  backgroundColor: "var(--semantic-amber-soft)",
                                  color: "var(--semantic-amber)",
                                }}
                              >
                                {t.unpriced}
                              </button>
                            ) : (
                              <span className="tnum w-16 text-right text-[12px] font-medium" style={{ color: "var(--text-secondary)" }}>
                                {formatEstimatedUsd(m.costUsd, approxUsd)}
                              </span>
                            )}
                          </div>
                        </div>
                        <div className="h-1.5 w-full overflow-hidden rounded-full" style={{ backgroundColor: "var(--bg-subtle)" }}>
                          <div
                            className="h-full rounded-full"
                            style={{
                              width: `${Math.max(2, m.sharePct)}%`,
                              backgroundColor: m.pricingStatus === "unpriced" ? "var(--semantic-amber)" : "var(--accent)",
                            }}
                          />
                        </div>
                      </div>
                    ))}
                  </div>
                </div>

                <div className="surface-card rounded-xl p-5">
                  <div className="mb-3.5 flex items-center justify-between">
                    <h2 className="text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                      {t.recentSessions}
                    </h2>
                    <button
                      type="button"
                      onClick={() => setSection("sessions")}
                      className="tnum text-[12px]"
                      style={{ color: "var(--accent-text)" }}
                    >
                      {t.viewAll} ({dataset.sessions.length})
                    </button>
                  </div>
                  <div className="divide-y" style={{ borderColor: "var(--border-hairline)" }}>
                    {dataset.sessions.slice(0, 6).map((s) => {
                      const ag = agents.find((a) => a.id === s.agentId);
                      return (
                        <button
                          key={s.id}
                          type="button"
                          onClick={() => setInspectSession(s)}
                          className="flex w-full items-center justify-between gap-3 py-2.5 text-left"
                          style={{ borderColor: "var(--border-hairline)" }}
                        >
                          <div className="min-w-0">
                            <div className="flex items-center gap-2 text-[13px] font-medium" style={{ color: "var(--text-primary)" }}>
                              <span className="h-2 w-2 shrink-0 rounded-full" style={{ backgroundColor: ag?.color }} />
                              <span className="truncate">{s.project}</span>
                            </div>
                            <div className="mono-id mt-0.5 truncate text-[11px]" style={{ color: "var(--text-muted)" }}>
                              {s.displayModelId} · {formatShortTime(s.lastActiveAt)}
                            </div>
                          </div>
                          <div className="shrink-0 text-right">
                            <div className="tnum text-[13px] font-medium" style={{ color: "var(--text-primary)" }}>
                              {s.tokenCompleteness === "metadata_only" ? t.metadataOnly : formatCompactTokens(s.totalTokens)}
                            </div>
                            <div
                              className="tnum text-[11px]"
                              style={{
                                color: s.pricingStatus === "unpriced" ? "var(--semantic-amber)" : "var(--text-muted)",
                              }}
                            >
                              {s.tokenCompleteness === "metadata_only"
                                ? `${s.tasks} ${t.tasksUnit}`
                                : s.pricingStatus === "unpriced"
                                  ? t.unpriced
                                  : formatEstimatedUsd(s.costUsd, approxUsd)}
                            </div>
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </div>
              </section>
            </>
          )}

          {section === "sessions" && (
            <section className="surface-card rounded-xl p-5">
              <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
                <h2 className="text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                  {t.allSessions}
                </h2>
                <div className="relative">
                  <SearchIcon
                    size={14}
                    className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
                    style={{ color: "var(--text-muted)" }}
                  />
                  <input
                    type="search"
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                    placeholder={t.searchSessions}
                    className="rounded-lg py-1.5 pl-8 pr-3 text-[13px] outline-none"
                    style={{
                      backgroundColor: "var(--bg-subtle)",
                      color: "var(--text-primary)",
                    }}
                  />
                </div>
              </div>
              <div className="overflow-x-auto">
                <table className="w-full border-collapse text-left text-[13px]">
                  <thead>
                    <tr style={{ borderBottom: "1px solid var(--border-hairline)", color: "var(--text-muted)" }}>
                      <th className="py-2 pr-3 font-medium">{t.colProjectSession}</th>
                      <th className="py-2 pr-3 font-medium">{t.colAgent}</th>
                      <th className="py-2 pr-3 font-medium">{t.colModel}</th>
                      <th className="py-2 pr-3 text-right font-medium">{t.colTokens}</th>
                      <th className="py-2 pr-3 text-right font-medium">{t.colCost}</th>
                      <th className="py-2 text-right font-medium">{t.colTasks}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredSessions.map((s) => {
                      const ag = agents.find((a) => a.id === s.agentId);
                      return (
                        <tr
                          key={s.id}
                          onClick={() => setInspectSession(s)}
                          className="cursor-pointer"
                          style={{ borderBottom: "1px solid var(--border-hairline)" }}
                        >
                          <td className="py-2.5 pr-3">
                            <div className="font-medium" style={{ color: "var(--text-primary)" }}>
                              {s.project}
                            </div>
                            <div className="mono-id text-[11px]" style={{ color: "var(--text-muted)" }}>
                              {s.id}
                            </div>
                          </td>
                          <td className="py-2.5 pr-3">
                            <span className="inline-flex items-center gap-1.5" style={{ color: "var(--text-secondary)" }}>
                              <span className="h-2 w-2 rounded-full" style={{ backgroundColor: ag?.color }} />
                              {ag?.shortName}
                            </span>
                          </td>
                          <td className="mono-id py-2.5 pr-3 text-[12px]" style={{ color: "var(--text-secondary)" }}>
                            {s.displayModelId}
                          </td>
                          <td className="tnum py-2.5 pr-3 text-right font-medium" style={{ color: "var(--text-primary)" }}>
                            {s.tokenCompleteness === "metadata_only" ? t.metadataOnly : formatCompactTokens(s.totalTokens)}
                          </td>
                          <td className="tnum py-2.5 pr-3 text-right">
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
                          <td className="tnum py-2.5 text-right" style={{ color: "var(--text-muted)" }}>
                            {s.tasks} · {formatDuration(s.activeSeconds)}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </section>
          )}

          {section === "projects" && (
            <section className="surface-card rounded-xl p-5">
              <h2 className="mb-4 text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                {t.projectAttribution}
              </h2>
              <div className="space-y-3">
                {dataset.projects.map((p) => (
                  <div
                    key={p.project}
                    className="flex flex-wrap items-center justify-between gap-4 py-3"
                    style={{ borderBottom: "1px solid var(--border-hairline)" }}
                  >
                    <div className="min-w-0">
                      <div className="font-semibold" style={{ color: "var(--text-primary)" }}>
                        {p.project}
                      </div>
                      <div className="mono-id mt-0.5 truncate text-[12px]" style={{ color: "var(--text-muted)" }}>
                        {p.projectPath}
                      </div>
                    </div>
                    <div className="flex items-center gap-6 text-right text-[13px]">
                      <div>
                        <div className="tnum font-semibold" style={{ color: "var(--text-primary)" }}>
                          {formatCompactTokens(p.totalTokens)}
                        </div>
                        <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                          Tokens
                        </div>
                      </div>
                      <div>
                        <div className="tnum font-semibold" style={{ color: "var(--text-primary)" }}>
                          {formatEstimatedUsd(p.costUsd, approxUsd)}
                        </div>
                        <div
                          className="text-[11px]"
                          style={{ color: p.hasUnpriced ? "var(--semantic-amber)" : "var(--text-muted)" }}
                        >
                          {p.hasUnpriced ? t.unpriced : t.estimatedSpend}
                        </div>
                      </div>
                      <div>
                        <div className="tnum font-medium" style={{ color: "var(--text-secondary)" }}>
                          {p.sessions} · {p.tasks} {t.tasksUnit}
                        </div>
                        <div className="tnum text-[11px]" style={{ color: "var(--text-muted)" }}>
                          {formatDuration(p.activeSeconds)}
                        </div>
                      </div>
                    </div>
                  </div>
                ))}
              </div>
            </section>
          )}

          {section === "models" && (
            <section className="surface-card rounded-xl p-5">
              <h2 className="mb-4 text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                {t.modelsAndPricing}
              </h2>
              <div className="space-y-4">
                {dataset.models.map((m) => (
                  <div
                    key={m.modelId}
                    className="space-y-2 pb-4"
                    style={{ borderBottom: "1px solid var(--border-hairline)" }}
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div>
                        <span className="mono-id font-semibold" style={{ color: "var(--text-primary)" }}>
                          {m.modelId}
                        </span>
                        <span className="tnum ml-2 text-[12px]" style={{ color: "var(--text-muted)" }}>
                          {m.vendor} · {m.sharePct.toFixed(1)}%
                        </span>
                      </div>
                      <div className="flex items-center gap-3">
                        <span className="tnum text-[13px] font-medium" style={{ color: "var(--text-primary)" }}>
                          {formatCompactTokens(m.totalTokens)}
                        </span>
                        <button
                          type="button"
                          onClick={() => onOpenPricing(m.modelId)}
                          className="tnum rounded-md px-2.5 py-1 text-[12px] font-medium"
                          style={{
                            backgroundColor:
                              m.pricingStatus === "unpriced"
                                ? "var(--semantic-amber-soft)"
                                : "var(--bg-subtle)",
                            color:
                              m.pricingStatus === "unpriced"
                                ? "var(--semantic-amber)"
                                : "var(--text-primary)",
                          }}
                        >
                          {m.pricingStatus === "unpriced"
                            ? t.configurePrice
                            : formatEstimatedUsd(m.costUsd, approxUsd)}
                        </button>
                      </div>
                    </div>
                    <TokenMixBar tokens={m.tokens} />
                  </div>
                ))}
              </div>
            </section>
          )}
        </main>
      </div>

      <GlassDrawer
        open={Boolean(inspectSession)}
        title={t.sessionDetailTitle}
        subtitle={inspectSession ? `${inspectSession.project} · ${inspectSession.displayModelId}` : undefined}
        onClose={() => setInspectSession(null)}
      >
        {inspectSession && (
          <SessionInspectorBody
            session={inspectSession}
            rateCard={catalog[inspectSession.displayModelId] ?? catalog[inspectSession.modelId]}
            catalogVersion={pricingSyncMeta?.catalogVersion}
            catalogSource={pricingSyncMeta?.source}
            t={t}
            approxUsd={approxUsd}
            onOpenPricing={(mid) => {
              setInspectSession(null);
              onOpenPricing(mid);
            }}
          />
        )}
      </GlassDrawer>
    </div>
  );
}
