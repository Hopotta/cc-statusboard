import { useMemo, useRef, useState } from "react";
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
import { AlertIcon, SettingsIcon } from "../icons";
import {
  CompactHeatmap,
  HourlyRhythmChart,
  TokenMixBar,
  TokenTrendChart,
} from "../components/VisualPrimitives";
import { SessionDrawer } from "../components/SessionDrawer";
import { GlassPopover } from "../components/GlassPopover";
import { RangePicker } from "../components/RangePicker";
import { useAgentMap, useProgressiveList } from "../hooks/useListHelpers";

type BentoFocus = "matrix" | "trends" | "models" | "sessions";

export function SchemeB({
  dataset,
  agents = [],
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
  const [focus, setFocus] = useState<BentoFocus>("matrix");
  const [agentMenuOpen, setAgentMenuOpen] = useState(false);
  const [drawerSession, setDrawerSession] = useState<ComputedSessionRow | null>(null);
  const agentTriggerRef = useRef<HTMLButtonElement | null>(null);
  const agentMap = useAgentMap(agents);

  const activeAgentsList = useMemo(
    () => agents.filter((a) => a.state !== "not_detected"),
    [agents],
  );
  const activeSelectedCount = useMemo(
    () => activeAgentsList.filter((a) => selectedAgents.has(a.id)).length,
    [activeAgentsList, selectedAgents],
  );
  const maxAgentTokens = Math.max(
    1,
    ...activeAgentsList.map((a) => dataset.agentTotals[a.id].tokens),
  );
  const {
    visibleItems: visibleSessions,
    hasMore: hasMoreSessions,
    sentinelRef: sessionsSentinelRef,
  } = useProgressiveList(dataset.sessions);

  return (
    <div className="canvas-ambient desktop-scroll relative h-full overflow-y-auto">
      {/* Floating Apple Frosted Glass Capsule Navigation */}
      <div className="pointer-events-none sticky top-3.5 z-30 flex justify-center px-4">
        <nav
          aria-label="Primary navigation"
          className="glass-floating pointer-events-auto relative flex max-w-full flex-nowrap items-center gap-1 whitespace-nowrap rounded-full px-2 py-1.5 text-[12.5px]"
        >
          {(
            [
              ["matrix", t.navControlCenter],
              ["trends", t.navTrends],
              ["models", t.navModelBilling],
              ["sessions", t.navSessionFeed],
            ] as Array<[BentoFocus, string]>
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              data-active={focus === id}
              onClick={() => setFocus(id)}
              className="glass-btn shrink-0 whitespace-nowrap rounded-full px-2.5 py-1 font-medium"
            >
              {label}
            </button>
          ))}

          <span className="mx-0.5 h-4 w-px shrink-0" style={{ backgroundColor: "var(--glass-border)" }} />

          {/* Agent Filter Trigger — popover renders outside nav via GlassPopover Portal so backdrop-filter samples live Bento tiles */}
          <button
            ref={agentTriggerRef}
            type="button"
            data-active={agentMenuOpen}
            aria-expanded={agentMenuOpen}
            onClick={() => setAgentMenuOpen((v) => !v)}
            className="glass-btn inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full px-2.5 py-1 text-[12px] font-medium"
          >
            <span className="flex -space-x-1">
              {activeAgentsList
                .filter((a) => selectedAgents.has(a.id))
                .slice(0, 4)
                .map((a) => (
                  <span
                    key={a.id}
                    className="inline-block h-2.5 w-2.5 rounded-full ring-1 ring-black/10"
                    style={{ backgroundColor: a.color }}
                  />
                ))}
            </span>
            <span className="tnum">
              {t.agentFilterLabel} ({activeSelectedCount})
            </span>
          </button>

          <span className="mx-0.5 h-4 w-px" style={{ backgroundColor: "var(--glass-border)" }} />

          <RangePicker
            range={range}
            customRange={customRange}
            onRangeChange={onRangeChange}
            onCustomRangeApply={onCustomRangeApply}
            dateBounds={dateBounds}
            t={t}
            locale={locale}
            variant="glass"
          />

          <button
            type="button"
            onClick={onOpenSettings}
            aria-label={t.settingsTitle}
            className="glass-btn ml-0.5 inline-flex h-7 w-7 items-center justify-center rounded-full"
          >
            <SettingsIcon size={14} />
          </button>
        </nav>
      </div>

      {/* Decoupled Portal Frosted-Glass Agent Filter Menu */}
      <GlassPopover
        open={agentMenuOpen}
        anchorRef={agentTriggerRef}
        onClose={() => setAgentMenuOpen(false)}
        align="right"
        widthClass="w-72"
        className="p-2"
      >
        <div
          className="mb-1.5 flex items-center justify-between px-2 pb-2"
          style={{ borderBottom: "1px solid var(--glass-border)" }}
        >
          <div className="flex items-center gap-2">
            <span className="text-[12.5px] font-semibold" style={{ color: "var(--glass-fg)" }}>
              {t.filterAgents}
            </span>
            <span
              className="tnum rounded-full px-1.5 py-0.5 text-[10.5px] font-medium"
              style={{
                backgroundColor: "var(--accent-soft)",
                color: "var(--accent-text)",
              }}
            >
              {activeSelectedCount}/{activeAgentsList.length}
            </span>
          </div>
          <button
            type="button"
            onClick={onSelectAllAgents}
            className="rounded-md px-2 py-0.5 text-[11.5px] font-medium glass-btn"
            style={{ color: "var(--accent-text)" }}
          >
            {t.selectAll}
          </button>
        </div>
        <div className="space-y-0.5">
          {agents.map((ag) => {
            const disabled = ag.state === "not_detected";
            const checked = selectedAgents.has(ag.id) && !disabled;
            return (
              <button
                key={ag.id}
                type="button"
                disabled={disabled}
                onClick={() => onToggleAgent(ag.id)}
                className="glass-btn flex w-full items-center justify-between gap-2.5 rounded-xl px-2.5 py-2 text-left disabled:opacity-40"
                style={{
                  backgroundColor: checked ? "var(--glass-hover)" : undefined,
                }}
              >
                <span className="flex min-w-0 items-center gap-2.5">
                  <span
                    className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-[5px]"
                    style={{
                      backgroundColor: checked ? ag.color : "transparent",
                      border: `1.5px solid ${checked ? ag.color : "var(--border-strong)"}`,
                      transition: "background-color 0.14s ease, border-color 0.14s ease",
                    }}
                  >
                    {checked && (
                      <svg width="10" height="10" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                        <path
                          d="M2.5 6.3L4.9 8.7L9.6 3.5"
                          stroke="#ffffff"
                          strokeWidth="1.8"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      </svg>
                    )}
                  </span>
                  <span className="truncate text-[12.5px] font-medium" style={{ color: "var(--glass-fg)" }}>
                    {ag.name}
                  </span>
                </span>
                <span className="tnum shrink-0 text-[11.5px]" style={{ color: "var(--text-muted)" }}>
                  {disabled ? t.notDetected : formatCompactTokens(dataset.agentTotals[ag.id].tokens)}
                </span>
              </button>
            );
          })}
        </div>
      </GlassPopover>

      {/* Modular Bento Grid Canvas */}
      <main className="mx-auto max-w-[1320px] space-y-4 px-6 pb-10 pt-5">
        {focus === "matrix" && (
          <div className="grid grid-cols-12 gap-4">
            {/* Tile 1: Hero Token & Cost Velocity */}
            <section className="surface-card col-span-12 flex flex-col justify-between rounded-2xl p-6 lg:col-span-6">
              <div className="flex flex-wrap items-start justify-between gap-4">
                <div>
                  <div className="text-[13px]" style={{ color: "var(--text-muted)" }}>
                    {t.totalTokens}
                  </div>
                  <div
                    className="tnum mt-1 text-[42px] font-semibold leading-none tracking-[-0.03em]"
                    style={{ color: "var(--text-primary)" }}
                  >
                    {formatCompactTokens(dataset.totalTokens)}
                  </div>
                </div>
                <div className="text-right">
                  <div className="text-[13px]" style={{ color: "var(--text-muted)" }}>
                    {t.estimatedSpend}
                  </div>
                  <div
                    className="tnum mt-1 text-[28px] font-semibold leading-none"
                    style={{ color: "var(--text-primary)" }}
                  >
                    {formatEstimatedUsd(dataset.totalCostUsd, approxUsd)}
                  </div>
                  <div className="tnum mt-1 text-[12px]" style={{ color: "var(--text-muted)" }}>
                    {t.pricingCoverage} {formatPercent(dataset.pricedCoverage, 0)}
                  </div>
                </div>
              </div>

              <div className="mt-6 space-y-2.5">
                <div className="flex items-center justify-between text-[12px]">
                  <span className="tnum" style={{ color: "var(--text-secondary)" }}>
                    {t.todayThroughput} {formatCompactTokens(dataset.todayTokens)} ·{" "}
                    {formatEstimatedUsd(dataset.todayCostUsd, approxUsd)}
                  </span>
                  <span className="tnum font-medium" style={{ color: "var(--semantic-emerald)" }}>
                    {t.cacheHitRate} {formatPercent(dataset.cacheShare)}
                  </span>
                </div>
                <TokenMixBar
                  tokens={{
                    input: dataset.totalInput,
                    output: dataset.totalOutput,
                    cacheWrite: dataset.totalCacheWrite,
                    cacheRead: dataset.totalCacheRead,
                    reasoning: dataset.totalReasoning,
                  }}
                />
                {dataset.unpricedModelCount > 0 && (
                  <div className="flex items-center justify-between pt-1">
                    <span className="tnum text-[12px]" style={{ color: "var(--semantic-amber)" }}>
                      {dataset.unpricedModelCount} {t.unpricedBanner} ({formatCompactTokens(dataset.unpricedTokens)})
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        const first = dataset.models.find((m) => m.pricingStatus === "unpriced");
                        if (first) onOpenPricing(first.modelId);
                      }}
                      className="inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-[12px] font-medium"
                      style={{
                        backgroundColor: "var(--semantic-amber-soft)",
                        color: "var(--semantic-amber)",
                      }}
                    >
                      <AlertIcon size={12} />
                      {t.configurePrice}
                    </button>
                  </div>
                )}
              </div>
            </section>

            {/* Tile 2: Multi-Agent Share Mix */}
            <section className="surface-card col-span-12 flex flex-col justify-between rounded-2xl p-5 sm:col-span-6 lg:col-span-3">
              <div className="mb-3 flex items-center justify-between">
                <h2 className="text-[14px] font-semibold" style={{ color: "var(--text-primary)" }}>
                  {t.agentMix}
                </h2>
                <span className="tnum text-[12px]" style={{ color: "var(--text-muted)" }}>
                  {activeAgentsList.length} {t.connectedCount}
                </span>
              </div>
              <div className="space-y-2.5">
                {activeAgentsList.map((ag) => {
                  const stat = dataset.agentTotals[ag.id];
                  const active = selectedAgents.has(ag.id);
                  return (
                    <button
                      key={ag.id}
                      type="button"
                      onClick={() => onToggleAgent(ag.id)}
                      className="block w-full text-left"
                      style={{ opacity: active ? 1 : 0.4 }}
                    >
                      <div className="flex items-center justify-between text-[12px]">
                        <span style={{ color: "var(--text-primary)" }}>{ag.shortName}</span>
                        <span className="tnum" style={{ color: "var(--text-muted)" }}>
                          {formatCompactTokens(stat.tokens)}
                        </span>
                      </div>
                      <div className="mt-1 h-1.5 w-full overflow-hidden rounded-full" style={{ backgroundColor: "var(--bg-subtle)" }}>
                        <div
                          className="h-full rounded-full"
                          style={{
                            width: `${Math.max(3, (stat.tokens / maxAgentTokens) * 100)}%`,
                            backgroundColor: ag.color,
                          }}
                        />
                      </div>
                    </button>
                  );
                })}
              </div>
            </section>

            {/* Tile 3: Active Rhythm & Task Pulse */}
            <section className="surface-card col-span-12 flex flex-col justify-between rounded-2xl p-5 sm:col-span-6 lg:col-span-3">
              <div>
                <h2 className="text-[14px] font-semibold" style={{ color: "var(--text-primary)" }}>
                  {t.workRhythm}
                </h2>
                <div className="mt-3 grid grid-cols-2 gap-3">
                  <div>
                    <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.totalTasks}
                    </div>
                    <div className="tnum text-[22px] font-semibold" style={{ color: "var(--text-primary)" }}>
                      {dataset.totalTasks}
                    </div>
                  </div>
                  <div>
                    <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {t.activeTime}
                    </div>
                    <div className="tnum text-[22px] font-semibold" style={{ color: "var(--text-primary)" }}>
                      {formatDuration(dataset.totalActiveSeconds)}
                    </div>
                  </div>
                </div>
              </div>
              <div className="mt-4">
                <HourlyRhythmChart hourlyTasks={dataset.hourlyTasks} t={t} />
              </div>
            </section>

            {/* Tile 4: Daily Throughput & Cost Chart */}
            <section className="surface-card col-span-12 rounded-2xl p-5 lg:col-span-7">
              <h2 className="mb-3 text-[14px] font-semibold" style={{ color: "var(--text-primary)" }}>
                {t.dailyTrend}
              </h2>
              <TokenTrendChart days={dataset.daily} t={t} approxUsd={approxUsd} height={210} />
            </section>

            {/* Tile 5: Activity Heatmap */}
            <section className="surface-card col-span-12 flex flex-col justify-between rounded-2xl p-5 lg:col-span-5">
              <h2 className="mb-3 text-[14px] font-semibold" style={{ color: "var(--text-primary)" }}>
                {t.activityHeatmap}
              </h2>
              <CompactHeatmap days={dataset.heatmapDaily} t={t} approxUsd={approxUsd} compact />
              <div
                className="mt-4 grid grid-cols-3 gap-2 pt-3 text-[12px]"
                style={{ borderTop: "1px solid var(--border-hairline)" }}
              >
                {dataset.tools.slice(0, 3).map((tool) => (
                  <div key={tool.name}>
                    <div className="mono-id truncate" style={{ color: "var(--text-secondary)" }}>
                      {tool.name}
                    </div>
                    <div className="tnum font-semibold" style={{ color: "var(--text-primary)" }}>
                      {tool.count}
                    </div>
                  </div>
                ))}
              </div>
            </section>

            {/* Tile 6: Models & Pricing */}
            <section className="surface-card col-span-12 rounded-2xl p-5 lg:col-span-6">
              <div className="mb-3 flex items-center justify-between">
                <h2 className="text-[14px] font-semibold" style={{ color: "var(--text-primary)" }}>
                  {t.modelDistribution}
                </h2>
                <button
                  type="button"
                  onClick={() => setFocus("models")}
                  className="text-[12px]"
                  style={{ color: "var(--accent-text)" }}
                >
                  {t.viewAll}
                </button>
              </div>
              <div className="space-y-2.5">
                {dataset.models.slice(0, 5).map((m) => (
                  <div key={m.modelId} className="flex items-center justify-between gap-3 py-1 text-[13px]">
                    <div className="min-w-0 flex-1">
                      <div className="mono-id truncate font-medium" style={{ color: "var(--text-primary)" }}>
                        {m.modelId}
                      </div>
                      <div className="tnum text-[11px]" style={{ color: "var(--text-muted)" }}>
                        {m.vendor} · {m.sharePct.toFixed(1)}%
                      </div>
                    </div>
                    <div className="tnum text-[13px]" style={{ color: "var(--text-secondary)" }}>
                      {formatCompactTokens(m.totalTokens)}
                    </div>
                    {m.pricingStatus === "unpriced" ? (
                      <button
                        type="button"
                        onClick={() => onOpenPricing(m.modelId)}
                        className="rounded-full px-2.5 py-0.5 text-[11px] font-medium"
                        style={{
                          backgroundColor: "var(--semantic-amber-soft)",
                          color: "var(--semantic-amber)",
                        }}
                      >
                        {t.unpriced}
                      </button>
                    ) : (
                      <button
                        type="button"
                        onClick={() => onOpenPricing(m.modelId)}
                        className="tnum w-20 text-right text-[13px] font-medium"
                        style={{ color: "var(--text-primary)" }}
                      >
                        {formatEstimatedUsd(m.costUsd, approxUsd)}
                      </button>
                    )}
                  </div>
                ))}
              </div>
            </section>

            {/* Tile 7: Recent Sessions */}
            <section className="surface-card col-span-12 rounded-2xl p-5 lg:col-span-6">
              <div className="mb-3 flex items-center justify-between">
                <h2 className="text-[14px] font-semibold" style={{ color: "var(--text-primary)" }}>
                  {t.recentSessions}
                </h2>
                <button
                  type="button"
                  onClick={() => setFocus("sessions")}
                  className="tnum text-[12px]"
                  style={{ color: "var(--accent-text)" }}
                >
                  {t.viewAll} ({dataset.sessions.length})
                </button>
              </div>
              <div className="divide-y" style={{ borderColor: "var(--border-hairline)" }}>
                {dataset.sessions.slice(0, 5).map((s) => {
                  const ag = agentMap.get(s.agentId);
                  return (
                    <button
                      key={`${s.agentId}:${s.id}`}
                      type="button"
                      onClick={() => setDrawerSession(s)}
                      className="flex w-full items-center justify-between gap-3 py-2 text-left"
                      style={{ borderColor: "var(--border-hairline)" }}
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-2 text-[13px] font-medium" style={{ color: "var(--text-primary)" }}>
                          <span className="h-2 w-2 rounded-full" style={{ backgroundColor: ag?.color }} />
                          <span className="truncate">{s.project}</span>
                          <span className="mono-id text-[11px] font-normal" style={{ color: "var(--text-muted)" }}>
                            {s.displayModelId}
                          </span>
                        </div>
                        <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                          {ag?.name} · {formatShortTime(s.lastActiveAt)}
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
            </section>
          </div>
        )}

        {focus === "trends" && (
          <div className="grid grid-cols-12 gap-4">
            <section className="surface-card col-span-12 rounded-2xl p-6">
              <h2 className="mb-3 text-[16px] font-semibold" style={{ color: "var(--text-primary)" }}>
                {t.dailyTrend}
              </h2>
              <TokenTrendChart days={dataset.daily} t={t} approxUsd={approxUsd} height={320} />
            </section>
            <section className="surface-card col-span-12 rounded-2xl p-6 lg:col-span-7">
              <h2 className="mb-3 text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                {t.activityHeatmap}
              </h2>
              <CompactHeatmap days={dataset.heatmapDaily} t={t} approxUsd={approxUsd} />
            </section>
            <section className="surface-card col-span-12 rounded-2xl p-6 lg:col-span-5">
              <h2 className="mb-3 text-[15px] font-semibold" style={{ color: "var(--text-primary)" }}>
                {t.workRhythm}
              </h2>
              <HourlyRhythmChart hourlyTasks={dataset.hourlyTasks} t={t} />
              <div className="mt-4 space-y-2">
                {dataset.promptCategories.slice(0, 5).map((cat) => (
                  <div key={cat.slug} className="flex items-center justify-between text-[13px]">
                    <span style={{ color: "var(--text-secondary)" }}>
                      {t.categoryLabels[cat.slug] ?? cat.label}
                    </span>
                    <span className="tnum" style={{ color: "var(--text-primary)" }}>
                      {cat.count} ({cat.sharePct.toFixed(0)}%)
                    </span>
                  </div>
                ))}
              </div>
            </section>
          </div>
        )}

        {focus === "models" && (
          <section className="surface-card rounded-2xl p-6">
            <h2 className="mb-4 text-[16px] font-semibold" style={{ color: "var(--text-primary)" }}>
              {t.modelsAndPricing}
            </h2>
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              {dataset.models.map((m) => (
                <div
                  key={m.modelId}
                  className="rounded-xl p-4"
                  style={{ backgroundColor: "var(--bg-subtle)" }}
                >
                  <div className="flex items-start justify-between gap-2">
                    <div>
                      <div className="mono-id font-semibold" style={{ color: "var(--text-primary)" }}>
                        {m.modelId}
                      </div>
                      <div className="tnum text-[12px]" style={{ color: "var(--text-muted)" }}>
                        {m.vendor} · {m.sharePct.toFixed(1)}%
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => onOpenPricing(m.modelId)}
                      className="rounded-full px-3 py-1 text-[12px] font-medium"
                      style={{
                        backgroundColor:
                          m.pricingStatus === "unpriced"
                            ? "var(--semantic-amber-soft)"
                            : "var(--bg-surface)",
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
                  <div className="mt-3">
                    <TokenMixBar tokens={m.tokens} />
                  </div>
                  <div className="tnum mt-2 flex justify-between text-[12px]" style={{ color: "var(--text-secondary)" }}>
                    <span>{formatCompactTokens(m.totalTokens)}</span>
                    <span>Cache Read {formatCompactTokens(m.tokens.cacheRead)}</span>
                  </div>
                </div>
              ))}
            </div>
          </section>
        )}

        {focus === "sessions" && (
          <section className="surface-card rounded-2xl p-6">
            <h2 className="mb-4 text-[16px] font-semibold" style={{ color: "var(--text-primary)" }}>
              {t.allSessions}
            </h2>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              {visibleSessions.map((s) => {
                const ag = agentMap.get(s.agentId);
                return (
                  <button
                    key={`${s.agentId}:${s.id}`}
                    type="button"
                    onClick={() => setDrawerSession(s)}
                    className="rounded-xl p-4 text-left"
                    style={{
                      backgroundColor: "var(--bg-subtle)",
                      transition: "background-color 0.16s ease",
                    }}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-2 font-semibold" style={{ color: "var(--text-primary)" }}>
                        <span className="h-2.5 w-2.5 rounded-full" style={{ backgroundColor: ag?.color }} />
                        {s.project}
                      </span>
                      <span className="tnum text-[13px] font-semibold" style={{ color: "var(--text-primary)" }}>
                        {s.tokenCompleteness === "metadata_only" ? t.metadataOnly : formatCompactTokens(s.totalTokens)}
                      </span>
                    </div>
                    <div className="mono-id mt-1 truncate text-[12px]" style={{ color: "var(--text-muted)" }}>
                      {ag?.name} · {s.displayModelId}
                    </div>
                    <div className="tnum mt-2 flex items-center justify-between text-[12px]" style={{ color: "var(--text-secondary)" }}>
                      <span>
                        {s.tasks} {t.tasksUnit} · {formatDuration(s.activeSeconds)}
                      </span>
                      <span style={{ color: s.pricingStatus === "unpriced" ? "var(--semantic-amber)" : "var(--text-primary)" }}>
                        {s.tokenCompleteness === "metadata_only"
                          ? "—"
                          : s.pricingStatus === "unpriced"
                            ? t.unpriced
                            : formatEstimatedUsd(s.costUsd, approxUsd)}
                      </span>
                    </div>
                  </button>
                );
              })}
            </div>
            {hasMoreSessions && <div ref={sessionsSentinelRef} className="h-6" />}
          </section>
        )}
      </main>

      <SessionDrawer
        session={drawerSession}
        catalog={catalog}
        pricingSyncMeta={pricingSyncMeta}
        t={t}
        approxUsd={approxUsd}
        onClose={() => setDrawerSession(null)}
        onOpenPricing={onOpenPricing}
      />
    </div>
  );
}
