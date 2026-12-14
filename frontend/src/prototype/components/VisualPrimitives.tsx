import { useEffect, useMemo, useRef, useState } from "react";
import {
  Bar,
  BarChart,
  CartesianGrid,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import { AGENT_META } from "../agentMeta";
import {
  formatCompactTokens,
  formatDuration,
  formatEstimatedUsd,
  formatExactTokens,
  formatPercent,
  formatShortDate,
  formatShortTime,
} from "../formatters";
import type { I18nDict } from "../i18n";
import type { ComputedDailyRow, ComputedSessionRow, ModelRateCard, TokenBuckets } from "../types";
import { AlertIcon } from "../icons";

function formatTimelineTime(raw: string): string {
  if (/^\d{2}:\d{2}(:\d{2})?$/.test(raw)) {
    return raw.slice(0, 5);
  }
  const d = new Date(raw);
  if (Number.isNaN(d.getTime())) {
    return raw.slice(0, 5);
  }
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

/* --------------------------------------------------------------------------
   1. Activity Heatmap (26–52 weeks) with Year+Month virtual X-axis & glass tooltip
   -------------------------------------------------------------------------- */

export function CompactHeatmap({
  days,
  t,
  approxUsd = true,
  compact = false,
}: {
  days: ComputedDailyRow[];
  t: I18nDict;
  approxUsd?: boolean;
  compact?: boolean;
}) {
  const [hoveredRow, setHoveredRow] = useState<ComputedDailyRow | null>(null);
  const tipRef = useRef<HTMLDivElement | null>(null);
  const tipPosRef = useRef<{ x: number; y: number }>({ x: -9999, y: -9999 });
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const weeks = useMemo(() => {
    const cols: ComputedDailyRow[][] = [];
    for (let i = 0; i < days.length; i += 7) {
      cols.push(days.slice(i, i + 7));
    }
    return cols;
  }, [days]);

  const maxTokens = useMemo(
    () => Math.max(1, ...days.map((d) => d.totalTokens)),
    [days],
  );

  const wideScroll = weeks.length > 28;
  const minTrackWidth = wideScroll ? weeks.length * (compact ? 12 : 14) : undefined;

  useEffect(() => {
    if (wideScroll && scrollRef.current) {
      scrollRef.current.scrollLeft = scrollRef.current.scrollWidth;
    }
  }, [wideScroll, weeks.length]);

  useEffect(() => {
    if (hoveredRow && tipRef.current) {
      tipRef.current.style.transform = `translate3d(${tipPosRef.current.x}px, ${tipPosRef.current.y}px, 0)`;
    }
  }, [hoveredRow]);

  // Build Year+Month virtual X-axis ticks aligned to week columns with guaranteed spacing
  const monthTicks = useMemo(() => {
    const raw: Array<{ col: number; label: string; pct: number }> = [];
    let lastYm = "";
    weeks.forEach((week, col) => {
      const first = week[0];
      if (!first) return;
      const ym = first.date.slice(0, 7); // YYYY-MM
      if (ym !== lastYm) {
        raw.push({
          col,
          label: ym,
          pct: weeks.length > 0 ? (col / weeks.length) * 100 : 0,
        });
        lastYm = ym;
      }
    });

    const minPctGap = wideScroll ? 9 : compact ? 18 : 13;
    const filtered: Array<{ col: number; label: string; pct: number; alignEnd: boolean }> = [];
    for (const tick of raw) {
      const alignEnd = tick.pct > 86;
      const effectivePct = alignEnd ? 94 : tick.pct;
      const prev = filtered[filtered.length - 1];
      if (!prev || effectivePct - prev.pct >= minPctGap) {
        filtered.push({ ...tick, alignEnd });
      }
    }
    return filtered;
  }, [weeks, compact, wideScroll]);

  const cellBg = (tokens: number) => {
    if (tokens <= 0) return "var(--bg-subtle)";
    const ratio = tokens / maxTokens;
    if (ratio < 0.2) return "color-mix(in srgb, var(--accent) 24%, transparent)";
    if (ratio < 0.45) return "color-mix(in srgb, var(--accent) 48%, transparent)";
    if (ratio < 0.75) return "color-mix(in srgb, var(--accent) 74%, transparent)";
    return "var(--accent)";
  };

  const placeTip = (clientX: number, clientY: number) => {
    const flipX = clientX + 210 > window.innerWidth;
    const flipY = clientY + 110 > window.innerHeight;
    const x = Math.max(8, flipX ? clientX - 196 : clientX + 14);
    const y = Math.max(8, flipY ? clientY - 96 : clientY + 14);
    tipPosRef.current = { x, y };
    if (tipRef.current) {
      tipRef.current.style.transform = `translate3d(${x}px, ${y}px, 0)`;
    }
  };

  return (
    <div className="relative">
      <div
        ref={scrollRef}
        className={wideScroll ? "desktop-scroll overflow-x-auto pb-1" : undefined}
      >
        <div style={minTrackWidth ? { minWidth: `${minTrackWidth}px` } : undefined}>
          <div
            className={wideScroll ? "grid gap-[2px]" : "grid gap-[3px]"}
            style={{ gridTemplateColumns: `repeat(${Math.max(1, weeks.length)}, minmax(0, 1fr))` }}
            onMouseLeave={() => setHoveredRow(null)}
          >
            {weeks.map((week, wi) => (
              <div key={wi} className={wideScroll ? "grid grid-rows-7 gap-[2px]" : "grid grid-rows-7 gap-[3px]"}>
                {week.map((day) => (
                  <div
                    key={day.date}
                    className="heat-tile aspect-square w-full rounded-[2.5px]"
                    style={{
                      minHeight: compact ? 8 : 10,
                      backgroundColor: cellBg(day.totalTokens),
                    }}
                    onMouseEnter={(e) => {
                      placeTip(e.clientX, e.clientY);
                      setHoveredRow(day);
                    }}
                    onMouseMove={(e) => {
                      placeTip(e.clientX, e.clientY);
                      if (hoveredRow?.date !== day.date) {
                        setHoveredRow(day);
                      }
                    }}
                  />
                ))}
              </div>
            ))}
          </div>

          {/* Virtual horizontal axis with Year + Month ticks */}
          <div
            className="relative mt-2 h-5 select-none"
            style={{ borderTop: "1px solid var(--border-hairline)" }}
            aria-label="Heatmap timeline axis"
          >
            {monthTicks.map((tick) => (
              <div
                key={tick.label}
                className={`absolute top-0 flex flex-col ${tick.alignEnd ? "items-end" : "items-start"}`}
                style={tick.alignEnd ? { right: "0%" } : { left: `${tick.pct}%` }}
              >
                <span
                  className="block h-1.5 w-px"
                  style={{ backgroundColor: "var(--border-strong)" }}
                />
                <span
                  className="tnum mt-0.5 whitespace-nowrap text-[10.5px] leading-none"
                  style={{ color: "var(--text-muted)" }}
                >
                  {tick.label}
                </span>
              </div>
            ))}
          </div>
        </div>
      </div>

      <div
        className="mt-2 flex flex-wrap items-center justify-between gap-2 text-[11.5px]"
        style={{ color: "var(--text-muted)" }}
      >
        <span className="tnum whitespace-nowrap">
          {t.utcDailyRange} · {days[0]?.date} – {days[days.length - 1]?.date}
        </span>
        <div className="flex shrink-0 items-center gap-1 whitespace-nowrap">
          <span>{t.heatmapLow}</span>
          {[0, 0.15, 0.35, 0.65, 1].map((r, i) => (
            <span
              key={i}
              className="inline-block h-2.5 w-2.5 rounded-[2px]"
              style={{ backgroundColor: cellBg(r * maxTokens) }}
            />
          ))}
          <span>{t.heatmapHigh}</span>
        </div>
      </div>

      {hoveredRow && (
        <div
          ref={tipRef}
          className="glass-floating pointer-events-none fixed left-0 top-0 z-50 w-48 rounded-lg px-3 py-2 text-[12px]"
          style={{
            transform: `translate3d(${tipPosRef.current.x}px, ${tipPosRef.current.y}px, 0)`,
            transition: "transform 90ms ease-out",
          }}
        >
          <div className="tnum font-medium" style={{ color: "var(--glass-fg)" }}>
            {hoveredRow.date}
          </div>
          <div className="mt-1 flex justify-between gap-2" style={{ color: "var(--glass-fg-secondary)" }}>
            <span>Tokens</span>
            <span className="tnum font-medium">{formatCompactTokens(hoveredRow.totalTokens)}</span>
          </div>
          <div className="flex justify-between gap-2" style={{ color: "var(--glass-fg-secondary)" }}>
            <span>{t.estimatedSpend}</span>
            <span className="tnum">{formatEstimatedUsd(hoveredRow.costUsd, approxUsd)}</span>
          </div>
          <div className="flex justify-between gap-2" style={{ color: "var(--glass-fg-secondary)" }}>
            <span>{t.colTasks}</span>
            <span className="tnum">
              {hoveredRow.tasks} · {formatDuration(hoveredRow.activeSeconds)}
            </span>
          </div>
        </div>
      )}
    </div>
  );
}

/* --------------------------------------------------------------------------
   2. Daily Token Throughput & Cost Chart (Recharts)
   -------------------------------------------------------------------------- */

export function TokenTrendChart({
  days,
  t,
  approxUsd = true,
  height = 210,
}: {
  days: ComputedDailyRow[];
  t: I18nDict;
  approxUsd?: boolean;
  height?: number;
}) {
  const [metric, setMetric] = useState<"tokens" | "cost">("tokens");
  const chartData = useMemo(() => {
    return days.map((d) => ({
      ...d,
      label: formatShortDate(d.date),
      freshIn: d.input + d.cacheWrite,
      outAndReason: d.output + d.reasoning,
    }));
  }, [days]);

  const formatAxisTokens = (v: number) => {
    if (v <= 0) return "0";
    if (v >= 1_000_000_000) return `${(v / 1_000_000_000).toFixed(1)}B`;
    if (v >= 1_000_000) return `${Math.round(v / 1_000_000)}M`;
    if (v >= 1_000) return `${Math.round(v / 1_000)}K`;
    return String(v);
  };

  return (
    <div>
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
        <div
          className="flex flex-wrap items-center gap-x-3.5 gap-y-1 text-[11.5px]"
          style={{ color: "var(--text-muted)" }}
        >
          {metric === "tokens" ? (
            <>
              <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
                <span className="h-2 w-2 shrink-0 rounded-full" style={{ backgroundColor: "var(--accent)" }} />
                Cache Read
              </span>
              <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
                <span className="h-2 w-2 shrink-0 rounded-full" style={{ backgroundColor: "var(--semantic-emerald)" }} />
                Input / Write
              </span>
              <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
                <span className="h-2 w-2 shrink-0 rounded-full" style={{ backgroundColor: "var(--semantic-amber)" }} />
                Output / Reason
              </span>
            </>
          ) : (
            <span className="whitespace-nowrap">{t.estimatedCostTab} (USD)</span>
          )}
        </div>
        <div
          className="inline-flex shrink-0 rounded-md p-0.5 text-[11.5px]"
          style={{ backgroundColor: "var(--bg-subtle)" }}
          role="tablist"
        >
          {(
            [
              ["tokens", t.tokenComposition],
              ["cost", t.estimatedCostTab],
            ] as const
          ).map(([id, text]) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={metric === id}
              onClick={() => setMetric(id)}
              className="whitespace-nowrap rounded px-2 py-0.5 font-medium"
              style={{
                backgroundColor: metric === id ? "var(--bg-surface)" : "transparent",
                color: metric === id ? "var(--text-primary)" : "var(--text-muted)",
                boxShadow: metric === id ? "0 1px 2px rgba(0,0,0,0.08)" : "none",
                transition: "background-color 0.16s ease, color 0.16s ease",
              }}
            >
              {text}
            </button>
          ))}
        </div>
      </div>

      <div style={{ width: "100%", height }}>
        <ResponsiveContainer width="100%" height="100%">
          <BarChart data={chartData} margin={{ top: 4, right: 6, left: 2, bottom: 0 }}>
            <CartesianGrid vertical={false} stroke="var(--border-hairline)" strokeDasharray="3 3" />
            <XAxis
              dataKey="label"
              tick={{ fill: "var(--text-muted)", fontSize: 11 }}
              tickLine={false}
              axisLine={false}
              minTickGap={28}
            />
            <YAxis
              width={44}
              tick={{ fill: "var(--text-muted)", fontSize: 11 }}
              tickLine={false}
              axisLine={false}
              tickFormatter={(v) => (metric === "tokens" ? formatAxisTokens(v) : `$${v}`)}
            />
            <Tooltip
              cursor={{ fill: "var(--bg-hover)" }}
              content={({ active, payload }) => {
                if (!active || !payload?.length) return null;
                const row = payload[0].payload as ComputedDailyRow;
                return (
                  <div className="glass-floating rounded-lg px-3 py-2 text-[12px]">
                    <div className="tnum font-semibold" style={{ color: "var(--glass-fg)" }}>
                      {row.date}
                    </div>
                    <div className="mt-1 space-y-0.5" style={{ color: "var(--glass-fg-secondary)" }}>
                      <div className="flex justify-between gap-5">
                        <span>{t.totalTokens}</span>
                        <span className="tnum font-medium">{formatCompactTokens(row.totalTokens)}</span>
                      </div>
                      <div className="flex justify-between gap-5">
                        <span>Cache Read</span>
                        <span className="tnum">{formatCompactTokens(row.cacheRead)}</span>
                      </div>
                      <div className="flex justify-between gap-5">
                        <span>Output / Reason</span>
                        <span className="tnum">{formatCompactTokens(row.output + row.reasoning)}</span>
                      </div>
                      <div className="flex justify-between gap-5">
                        <span>{t.estimatedSpend}</span>
                        <span className="tnum font-medium">{formatEstimatedUsd(row.costUsd, approxUsd)}</span>
                      </div>
                    </div>
                  </div>
                );
              }}
            />
            {metric === "tokens" ? (
              <>
                <Bar isAnimationActive={false} dataKey="cacheRead" stackId="a" fill="var(--accent)" maxBarSize={14} />
                <Bar isAnimationActive={false} dataKey="freshIn" stackId="a" fill="var(--semantic-emerald)" maxBarSize={14} />
                <Bar isAnimationActive={false} dataKey="outAndReason" stackId="a" fill="var(--semantic-amber)" radius={[2, 2, 0, 0]} maxBarSize={14} />
              </>
            ) : (
              <Bar isAnimationActive={false} dataKey="costUsd" fill="var(--accent)" radius={[2, 2, 0, 0]} maxBarSize={14} />
            )}
          </BarChart>
        </ResponsiveContainer>
      </div>
    </div>
  );
}

/* --------------------------------------------------------------------------
   3. 24-Hour Local Rhythm Bar Strip
   -------------------------------------------------------------------------- */

export function HourlyRhythmChart({
  hourlyTasks,
  t,
}: {
  hourlyTasks: number[];
  t: I18nDict;
}) {
  const max = Math.max(1, ...hourlyTasks);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const peakHour = hourlyTasks.indexOf(max);

  return (
    <div>
      <div className="mb-2 flex items-center justify-between text-[12px]" style={{ color: "var(--text-muted)" }}>
        <span>{t.localHours}</span>
        <span className="tnum font-medium" style={{ color: "var(--text-secondary)" }}>
          {hoverIdx !== null
            ? `${String(hoverIdx).padStart(2, "0")}:00 · ${hourlyTasks[hoverIdx]} ${t.tasksUnit}`
            : `${t.peakHour} ${String(peakHour).padStart(2, "0")}:00`}
        </span>
      </div>
      <div className="flex h-16 items-end gap-[3px]">
        {hourlyTasks.map((count, h) => {
          const pct = Math.max(6, Math.round((count / max) * 100));
          const active = hoverIdx === h;
          return (
            <div
              key={h}
              className="flex h-full flex-1 items-end"
              onMouseEnter={() => setHoverIdx(h)}
              onMouseLeave={() => setHoverIdx(null)}
            >
              <div
                className="w-full rounded-t-[2px]"
                style={{
                  height: `${pct}%`,
                  backgroundColor:
                    active || h === peakHour
                      ? "var(--accent)"
                      : "color-mix(in srgb, var(--accent) 34%, transparent)",
                  transition: "background-color 0.14s ease, height 0.2s ease",
                }}
              />
            </div>
          );
        })}
      </div>
      <div className="mt-1.5 flex justify-between text-[11px] tnum" style={{ color: "var(--text-muted)" }}>
        <span>00</span>
        <span>06</span>
        <span>12</span>
        <span>18</span>
        <span>23</span>
      </div>
    </div>
  );
}

/* --------------------------------------------------------------------------
   4. Proportional Token Mix Bar
   -------------------------------------------------------------------------- */

export function TokenMixBar({ tokens }: { tokens: TokenBuckets }) {
  const total = tokens.input + tokens.output + tokens.cacheWrite + tokens.cacheRead + tokens.reasoning;
  if (total <= 0) {
    return <div className="h-2 w-full rounded-full" style={{ backgroundColor: "var(--bg-subtle)" }} />;
  }
  const segs = [
    { key: "cacheRead", val: tokens.cacheRead, color: "var(--accent)" },
    { key: "cacheWrite", val: tokens.cacheWrite, color: "#0ea5e9" },
    { key: "input", val: tokens.input, color: "var(--semantic-emerald)" },
    { key: "output", val: tokens.output, color: "var(--semantic-amber)" },
    { key: "reasoning", val: tokens.reasoning, color: "#a855f7" },
  ];
  return (
    <div className="flex h-2 w-full overflow-hidden rounded-full" style={{ backgroundColor: "var(--bg-subtle)" }}>
      {segs.map((s) =>
        s.val > 0 ? (
          <div
            key={s.key}
            style={{
              width: `${Math.max(1.5, (s.val / total) * 100)}%`,
              backgroundColor: s.color,
            }}
          />
        ) : null,
      )}
    </div>
  );
}

/* --------------------------------------------------------------------------
   5. Shared Session Detail Inspector
   -------------------------------------------------------------------------- */

export function SessionInspectorBody({
  session,
  rateCard,
  catalogVersion,
  catalogSource,
  t,
  approxUsd = true,
  onOpenPricing,
}: {
  session: ComputedSessionRow;
  rateCard: ModelRateCard | undefined;
  catalogVersion?: string;
  catalogSource?: "bundled" | "remote" | "offline_fallback";
  t: I18nDict;
  approxUsd?: boolean;
  onOpenPricing: (modelId: string) => void;
}) {
  const agent = AGENT_META[session.agentId];
  const promptTotal = session.tokens.input + session.tokens.cacheWrite + session.tokens.cacheRead;
  const cacheHit = promptTotal > 0 ? session.tokens.cacheRead / promptTotal : 0;

  return (
    <div className="space-y-5 text-[13px]">
      <div>
        <div className="flex items-center gap-2">
          <span
            className="inline-block h-2.5 w-2.5 rounded-full"
            style={{ backgroundColor: agent?.color ?? "var(--accent)" }}
          />
          <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
            {session.project}
          </span>
          <span style={{ color: "var(--text-muted)" }}>· {agent?.name}</span>
        </div>
        <div className="mono-id mt-1 truncate text-[12px]" style={{ color: "var(--text-muted)" }}>
          {session.id}
        </div>
        <div className="mt-0.5 truncate text-[12px]" style={{ color: "var(--text-muted)" }}>
          {session.projectPath}
        </div>
      </div>

      {session.tokenCompleteness === "metadata_only" && (
        <div
          className="rounded-lg px-3.5 py-2.5 text-[12px]"
          style={{
            backgroundColor: "var(--semantic-amber-soft)",
            color: "var(--semantic-amber)",
          }}
        >
          {t.cursorPartialNotice}
        </div>
      )}

      {/* Core metrics grid */}
      <div
        className="grid grid-cols-2 gap-3 py-3"
        style={{
          borderTop: "1px solid var(--border-hairline)",
          borderBottom: "1px solid var(--border-hairline)",
        }}
      >
        <div>
          <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
            {t.totalTokens}
          </div>
          <div className="tnum mt-0.5 text-[18px] font-semibold" style={{ color: "var(--text-primary)" }}>
            {session.tokenCompleteness === "metadata_only" ? "—" : formatCompactTokens(session.totalTokens)}
          </div>
        </div>
        <div>
          <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
            {t.estimatedSpend}
          </div>
          <div className="mt-0.5 flex items-center gap-2">
            {session.pricingStatus === "unpriced" && session.totalTokens > 0 ? (
              <button
                type="button"
                onClick={() => onOpenPricing(session.displayModelId)}
                className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[12px] font-medium"
                style={{
                  backgroundColor: "var(--semantic-amber-soft)",
                  color: "var(--semantic-amber)",
                }}
              >
                <AlertIcon size={13} />
                {t.unpriced} · {t.configurePrice}
              </button>
            ) : (
              <span className="tnum text-[18px] font-semibold" style={{ color: "var(--text-primary)" }}>
                {session.tokenCompleteness === "metadata_only"
                  ? "—"
                  : formatEstimatedUsd(session.costUsd, approxUsd)}
              </span>
            )}
          </div>
        </div>
        <div>
          <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
            {t.totalTasks} / {t.activeTime}
          </div>
          <div className="tnum mt-0.5 font-medium" style={{ color: "var(--text-primary)" }}>
            {session.tasks} · {formatDuration(session.activeSeconds)}
          </div>
        </div>
        <div>
          <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
            {t.modelAndSubagents}
          </div>
          <div className="mono-id mt-0.5 break-all text-[12px] font-medium" style={{ color: "var(--text-primary)" }}>
            {session.displayModelId}
          </div>
          {session.thinkingEffort && (
            <div className="mt-0.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
              {t.thinkingEffortLabel}: <span className="mono-id">{session.thinkingEffort}</span>
            </div>
          )}
          {session.subagentFiles > 0 && (
            <div className="tnum mt-0.5 text-[11px]" style={{ color: "var(--accent-text)" }}>
              +{session.subagentFiles} {t.foldedSubagents}
            </div>
          )}
        </div>
      </div>

      {/* Token Breakdown */}
      {session.tokenCompleteness === "exact" && (
        <div>
          <div className="mb-2 flex items-center justify-between">
            <span className="font-medium" style={{ color: "var(--text-primary)" }}>
              {t.tokenBreakdown}
            </span>
            <span className="tnum text-[12px]" style={{ color: "var(--semantic-emerald)" }}>
              {t.cacheHitRate} {formatPercent(cacheHit)}
            </span>
          </div>
          <TokenMixBar tokens={session.tokens} />
          <div className="mt-2.5 space-y-1.5 text-[12px]">
            {(
              [
                ["Cache Read", session.tokens.cacheRead, "var(--accent)"],
                ["Cache Write", session.tokens.cacheWrite, "#0ea5e9"],
                ["Uncached Input", session.tokens.input, "var(--semantic-emerald)"],
                ["Output", session.tokens.output, "var(--semantic-amber)"],
                ["Reasoning", session.tokens.reasoning, "#a855f7"],
              ] as const
            ).map(([label, val, dot]) => (
              <div key={label} className="flex items-center justify-between">
                <span className="inline-flex items-center gap-2" style={{ color: "var(--text-secondary)" }}>
                  <span className="h-2 w-2 rounded-full" style={{ backgroundColor: dot }} />
                  {label}
                </span>
                <span className="tnum" style={{ color: "var(--text-primary)" }}>
                  {formatExactTokens(val)}
                </span>
              </div>
            ))}
          </div>
          {rateCard && rateCard.status !== "unpriced" && (
            <div className="mt-2.5 flex items-center justify-between text-[12px]" style={{ color: "var(--text-muted)" }}>
              <span>
                {t.pricingSourceLabel}:{" "}
                {rateCard.status === "user_override"
                  ? t.sourceUserOverride
                  : rateCard.status === "explicit_zero"
                    ? t.sourceExplicitZero
                    : `${catalogSource === "remote" ? t.sourceRemoteCatalog : t.sourceCatalog} · v${catalogVersion ?? "2026.12.14"}`}
              </span>
              <button
                type="button"
                onClick={() => onOpenPricing(session.displayModelId)}
                className="underline decoration-dotted underline-offset-2"
                style={{ color: "var(--accent-text)" }}
              >
                {t.editPrice}
              </button>
            </div>
          )}
        </div>
      )}

      {/* Tool usage */}
      <div>
        <div className="mb-2 font-medium" style={{ color: "var(--text-primary)" }}>
          {t.toolFrequency}
        </div>
        <div className="space-y-1.5">
          {session.topTools.map((tool) => {
            const maxC = session.topTools[0]?.count || 1;
            return (
              <div key={tool.name} className="flex items-center gap-2 text-[12px]">
                <span className="mono-id w-32 truncate" style={{ color: "var(--text-secondary)" }}>
                  {tool.name}
                </span>
                <div className="h-1.5 flex-1 overflow-hidden rounded-full" style={{ backgroundColor: "var(--bg-subtle)" }}>
                  <div
                    className="h-full rounded-full"
                    style={{
                      width: `${Math.round((tool.count / maxC) * 100)}%`,
                      backgroundColor: "var(--accent)",
                    }}
                  />
                </div>
                <span className="tnum w-8 text-right" style={{ color: "var(--text-primary)" }}>
                  {tool.count}
                </span>
              </div>
            );
          })}
        </div>
      </div>

      {/* Workflow timeline */}
      <div>
        <div className="mb-2 flex items-center justify-between">
          <span className="font-medium" style={{ color: "var(--text-primary)" }}>
            {t.workflowTimeline}
          </span>
          <span className="tnum text-[12px]" style={{ color: "var(--text-muted)" }}>
            {formatShortTime(session.lastActiveAt)}
          </span>
        </div>
        <div className="space-y-1.5 pl-2" style={{ borderLeft: "1px solid var(--border-hairline)" }}>
          {session.timeline.map((ev, idx) => (
            <div key={idx} className="flex items-center gap-2.5 text-[12px]">
              <span
                className="tnum w-11 shrink-0 text-right"
                style={{ color: "var(--text-muted)" }}
                title={ev.t}
              >
                {formatTimelineTime(ev.t)}
              </span>
              <span
                className="inline-block h-1.5 w-1.5 shrink-0 rounded-full"
                style={{
                  backgroundColor:
                    ev.kind === "user"
                      ? "var(--accent)"
                      : ev.kind === "tool"
                        ? "var(--semantic-amber)"
                        : "var(--semantic-emerald)",
                }}
              />
              <span className="mono-id truncate" style={{ color: "var(--text-secondary)" }}>
                {ev.label}
              </span>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
