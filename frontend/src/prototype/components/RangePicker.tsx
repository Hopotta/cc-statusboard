import { useEffect, useMemo, useRef, useState } from "react";
import { DATA_DATE_BOUNDS } from "../mockData";
import type { I18nDict, Locale } from "../i18n";
import type { CustomDateRange, TimeRange } from "../types";
import { GlassPopover } from "./GlassPopover";

interface RangePickerProps {
  range: TimeRange;
  customRange: CustomDateRange;
  onRangeChange: (r: TimeRange) => void;
  onCustomRangeApply: (next: CustomDateRange) => void;
  dateBounds?: { min: string; max: string };
  t: I18nDict;
  locale?: Locale;
  variant?: "segmented" | "glass" | "compact";
}

function shortRangeLabel(r: CustomDateRange): string {
  const s = r.start.slice(5).replace("-", "/");
  const e = r.end.slice(5).replace("-", "/");
  return `${s}–${e}`;
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

function toIsoDate(year: number, monthIndex0: number, day: number): string {
  return `${year}-${pad2(monthIndex0 + 1)}-${pad2(day)}`;
}

function shiftMonth(year: number, monthIndex0: number, delta: number): { year: number; month: number } {
  const d = new Date(Date.UTC(year, monthIndex0 + delta, 1));
  return { year: d.getUTCFullYear(), month: d.getUTCMonth() };
}

function daysBetweenInclusive(startIso: string, endIso: string): number {
  const a = Date.parse(`${startIso}T00:00:00Z`);
  const b = Date.parse(`${endIso}T00:00:00Z`);
  if (!Number.isFinite(a) || !Number.isFinite(b)) return 1;
  return Math.max(1, Math.round(Math.abs(b - a) / 86400_000) + 1);
}

interface MonthGridProps {
  year: number;
  month: number; // 0..11
  locale: Locale;
  rangeStart: string;
  rangeEnd: string;
  minIso: string;
  maxIso: string;
  onSelectDay: (iso: string) => void;
  onHoverDay: (iso: string | null) => void;
  showPrev?: boolean;
  showNext?: boolean;
  onPrev?: () => void;
  onNext?: () => void;
}

const WEEKDAYS_ZH = ["一", "二", "三", "四", "五", "六", "日"];
const WEEKDAYS_EN = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
const MONTHS_EN = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

function MonthGrid({
  year,
  month,
  locale,
  rangeStart,
  rangeEnd,
  minIso,
  maxIso,
  onSelectDay,
  onHoverDay,
  showPrev,
  showNext,
  onPrev,
  onNext,
}: MonthGridProps) {
  const cells = useMemo(() => {
    const firstDowSun0 = new Date(Date.UTC(year, month, 1)).getUTCDay();
    const leadingBlanks = (firstDowSun0 + 6) % 7; // Monday-first
    const daysInMonth = new Date(Date.UTC(year, month + 1, 0)).getUTCDate();
    const out: Array<string | null> = [];
    for (let i = 0; i < leadingBlanks; i++) out.push(null);
    for (let d = 1; d <= daysInMonth; d++) out.push(toIsoDate(year, month, d));
    return out;
  }, [year, month]);

  const title =
    locale === "en-US" ? `${MONTHS_EN[month]} ${year}` : `${year} 年 ${month + 1} 月`;
  const weekdays = locale === "en-US" ? WEEKDAYS_EN : WEEKDAYS_ZH;

  return (
    <div className="w-[244px]">
      <div className="mb-2.5 flex items-center justify-between">
        <div className="w-7">
          {showPrev && (
            <button
              type="button"
              onClick={onPrev}
              aria-label="Previous month"
              className="glass-btn inline-flex h-7 w-7 items-center justify-center rounded-lg"
            >
              <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
                <path d="M10 3.5 5.5 8 10 12.5" />
              </svg>
            </button>
          )}
        </div>
        <span className="tnum text-[13px] font-semibold" style={{ color: "var(--glass-fg)" }}>
          {title}
        </span>
        <div className="w-7 text-right">
          {showNext && (
            <button
              type="button"
              onClick={onNext}
              aria-label="Next month"
              className="glass-btn inline-flex h-7 w-7 items-center justify-center rounded-lg"
            >
              <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
                <path d="M6 3.5 10.5 8 6 12.5" />
              </svg>
            </button>
          )}
        </div>
      </div>

      <div className="mb-1 grid grid-cols-7 text-center text-[11px]" style={{ color: "var(--text-muted)" }}>
        {weekdays.map((wd) => (
          <div key={wd} className="py-1 font-medium">
            {wd}
          </div>
        ))}
      </div>

      <div className="grid grid-cols-7 gap-y-0.5" onMouseLeave={() => onHoverDay(null)}>
        {cells.map((iso, idx) => {
          if (!iso) return <div key={`b-${idx}`} className="h-8" />;
          const disabled = iso < minIso || iso > maxIso;
          const isStart = iso === rangeStart;
          const isEnd = iso === rangeEnd;
          const isSelectedEdge = isStart || isEnd;
          const isInRange = iso > rangeStart && iso < rangeEnd;
          const dayNum = Number(iso.slice(8));

          return (
            <div
              key={iso}
              className="relative flex h-8 items-center justify-center"
              style={{
                backgroundColor: isInRange
                  ? "var(--accent-soft)"
                  : isStart && rangeStart !== rangeEnd
                    ? "linear-gradient(to right, transparent 50%, var(--accent-soft) 50%)"
                    : isEnd && rangeStart !== rangeEnd
                      ? "linear-gradient(to left, transparent 50%, var(--accent-soft) 50%)"
                      : undefined,
                background:
                  isStart && rangeStart !== rangeEnd
                    ? "linear-gradient(to right, transparent 50%, var(--accent-soft) 50%)"
                    : isEnd && rangeStart !== rangeEnd
                      ? "linear-gradient(to left, transparent 50%, var(--accent-soft) 50%)"
                      : isInRange
                        ? "var(--accent-soft)"
                        : "transparent",
              }}
            >
              <button
                type="button"
                disabled={disabled}
                onClick={() => onSelectDay(iso)}
                onMouseEnter={() => {
                  if (!disabled) onHoverDay(iso);
                }}
                className={`tnum flex h-7 w-7 items-center justify-center rounded-lg text-[12px] ${
                  isSelectedEdge ? "font-semibold text-white" : "glass-btn font-medium"
                } disabled:pointer-events-none disabled:opacity-30`}
                style={
                  isSelectedEdge
                    ? { backgroundColor: "var(--accent)", color: "#ffffff" }
                    : isInRange
                      ? { color: "var(--accent-text)" }
                      : undefined
                }
              >
                {dayNum}
              </button>
            </div>
          );
        })}
      </div>
    </div>
  );
}

export function RangePicker({
  range,
  customRange,
  onRangeChange,
  onCustomRangeApply,
  dateBounds = DATA_DATE_BOUNDS,
  t,
  locale = "zh-CN",
  variant = "segmented",
}: RangePickerProps) {
  const [popoverOpen, setPopoverOpen] = useState(false);
  const [draftStart, setDraftStart] = useState(customRange.start);
  const [draftEnd, setDraftEnd] = useState(customRange.end);
  const [pickingEnd, setPickingEnd] = useState(false);
  const [hoverDay, setHoverDay] = useState<string | null>(null);
  const customBtnRef = useRef<HTMLButtonElement | null>(null);

  // Right calendar month defaults to the month of customRange.end (left is month - 1)
  const [rightYM, setRightYM] = useState(() => {
    const [y, m] = customRange.end.split("-").map(Number);
    return { year: y || 2026, month: (m || 12) - 1 };
  });

  useEffect(() => {
    if (popoverOpen) {
      setDraftStart(customRange.start);
      setDraftEnd(customRange.end);
      setPickingEnd(false);
      setHoverDay(null);
      const [y, m] = customRange.end.split("-").map(Number);
      setRightYM({ year: y || 2026, month: (m || 12) - 1 });
    }
  }, [popoverOpen, customRange]);

  const leftYM = useMemo(
    () => shiftMonth(rightYM.year, rightYM.month, -1),
    [rightYM.year, rightYM.month],
  );

  // Compute live preview span while selecting 2nd date
  const previewStart = useMemo(() => {
    if (pickingEnd && hoverDay) {
      return draftStart <= hoverDay ? draftStart : hoverDay;
    }
    return draftStart <= draftEnd ? draftStart : draftEnd;
  }, [pickingEnd, hoverDay, draftStart, draftEnd]);

  const previewEnd = useMemo(() => {
    if (pickingEnd && hoverDay) {
      return draftStart <= hoverDay ? hoverDay : draftStart;
    }
    return draftStart <= draftEnd ? draftEnd : draftStart;
  }, [pickingEnd, hoverDay, draftStart, draftEnd]);

  const handleSelectDay = (iso: string) => {
    if (!pickingEnd) {
      setDraftStart(iso);
      setDraftEnd(iso);
      setPickingEnd(true);
    } else {
      const start = draftStart <= iso ? draftStart : iso;
      const end = draftStart <= iso ? iso : draftStart;
      setDraftStart(start);
      setDraftEnd(end);
      setPickingEnd(false);
      setHoverDay(null);
    }
  };

  const applyDraft = () => {
    const start = previewStart;
    const end = previewEnd;
    onCustomRangeApply({ start, end });
    onRangeChange("custom");
    setPopoverOpen(false);
  };

  const applyQuickDays = (days: number) => {
    const maxD = new Date(`${dateBounds.max}T00:00:00Z`);
    const minD = new Date(maxD.getTime() - (days - 1) * 86400_000);
    const s = minD.toISOString().slice(0, 10);
    const start = s < dateBounds.min ? dateBounds.min : s;
    setDraftStart(start);
    setDraftEnd(dateBounds.max);
    setPickingEnd(false);
    setHoverDay(null);
    const [y, m] = dateBounds.max.split("-").map(Number);
    setRightYM({ year: y, month: m - 1 });
  };

  const applyThisMonth = () => {
    const start = `${dateBounds.max.slice(0, 7)}-01`;
    setDraftStart(start);
    setDraftEnd(dateBounds.max);
    setPickingEnd(false);
    setHoverDay(null);
    const [y, m] = dateBounds.max.split("-").map(Number);
    setRightYM({ year: y, month: m - 1 });
  };

  const presets: Array<[Exclude<TimeRange, "custom">, string]> = [
    ["7d", t.range7d],
    ["30d", t.range30d],
    ["90d", t.range90d],
    ["all", t.rangeAll],
  ];

  const isGlass = variant === "glass";
  const isCompact = variant === "compact";
  const spanDays = daysBetweenInclusive(previewStart, previewEnd);

  return (
    <>
      <div
        className={`inline-flex items-center ${
          isGlass
            ? "gap-0.5 text-[12px]"
            : isCompact
              ? "rounded-md p-0.5 text-[11px]"
              : "rounded-lg p-0.5 text-[12px]"
        }`}
        style={isGlass ? undefined : { backgroundColor: "var(--bg-subtle)" }}
        role="tablist"
        aria-label={t.customRangeTitle}
      >
        {presets.map(([id, label]) => {
          const active = range === id;
          return (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={active}
              onClick={() => {
                onRangeChange(id);
                setPopoverOpen(false);
              }}
              className={
                isGlass
                  ? "glass-btn tnum rounded-full px-2 py-1 font-medium whitespace-nowrap"
                  : isCompact
                    ? "tnum rounded px-1.5 py-0.5 font-medium whitespace-nowrap"
                    : "tnum rounded-md px-2.5 py-1 font-medium whitespace-nowrap"
              }
              data-active={isGlass ? active : undefined}
              style={
                isGlass
                  ? undefined
                  : {
                      backgroundColor: active ? "var(--bg-surface)" : "transparent",
                      color: active ? "var(--text-primary)" : "var(--text-muted)",
                      transition: "background-color 0.16s ease, color 0.16s ease",
                    }
              }
            >
              {label}
            </button>
          );
        })}

        <button
          ref={customBtnRef}
          type="button"
          role="tab"
          aria-selected={range === "custom"}
          onClick={() => setPopoverOpen((v) => !v)}
          className={
            isGlass
              ? "glass-btn tnum rounded-full px-2.5 py-1 font-medium whitespace-nowrap"
              : isCompact
                ? "tnum rounded px-2 py-0.5 font-medium whitespace-nowrap"
                : "tnum rounded-md px-2.5 py-1 font-medium whitespace-nowrap"
          }
          data-active={isGlass ? range === "custom" || popoverOpen : undefined}
          style={
            isGlass
              ? undefined
              : {
                  backgroundColor:
                    range === "custom" || popoverOpen ? "var(--bg-surface)" : "transparent",
                  color:
                    range === "custom" || popoverOpen ? "var(--accent-text)" : "var(--text-muted)",
                  transition: "background-color 0.16s ease, color 0.16s ease",
                }
          }
        >
          {range === "custom" ? shortRangeLabel(customRange) : t.rangeCustom}
        </button>
      </div>

      {/* Dual-Month Interactive Calendar Range Popover */}
      <GlassPopover
        open={popoverOpen}
        anchorRef={customBtnRef}
        onClose={() => setPopoverOpen(false)}
        align="right"
        widthClass="w-auto max-w-[94vw]"
      >
        <div className="space-y-3.5 p-1">
          {/* Quick Presets Row */}
          <div
            className="flex flex-wrap items-center justify-between gap-2 pb-2.5"
            style={{ borderBottom: "1px solid var(--glass-border)" }}
          >
            <div className="flex flex-wrap items-center gap-1.5 text-[12px]">
              <button
                type="button"
                onClick={applyThisMonth}
                className="glass-btn rounded-md px-2.5 py-1 font-medium"
                style={{ border: "1px solid var(--glass-border)" }}
              >
                {t.presetThisMonth}
              </button>
              <button
                type="button"
                onClick={() => applyQuickDays(14)}
                className="glass-btn rounded-md px-2.5 py-1 font-medium"
                style={{ border: "1px solid var(--glass-border)" }}
              >
                {t.presetLast14d}
              </button>
              <button
                type="button"
                onClick={() => applyQuickDays(60)}
                className="glass-btn rounded-md px-2.5 py-1 font-medium"
                style={{ border: "1px solid var(--glass-border)" }}
              >
                {t.presetLast60d}
              </button>
            </div>
            <span className="tnum text-[12px]" style={{ color: "var(--text-muted)" }}>
              {pickingEnd ? t.selectEndDateHint : `${spanDays} ${t.daysUnit}`}
            </span>
          </div>

          {/* Dual Side-by-Side Month Calendars */}
          <div className="flex flex-col gap-5 sm:flex-row">
            <MonthGrid
              year={leftYM.year}
              month={leftYM.month}
              locale={locale}
              rangeStart={previewStart}
              rangeEnd={previewEnd}
              minIso={dateBounds.min}
              maxIso={dateBounds.max}
              onSelectDay={handleSelectDay}
              onHoverDay={setHoverDay}
              showPrev
              onPrev={() => setRightYM((cur) => shiftMonth(cur.year, cur.month, -1))}
            />
            <div className="hidden w-px sm:block" style={{ backgroundColor: "var(--glass-border)" }} />
            <MonthGrid
              year={rightYM.year}
              month={rightYM.month}
              locale={locale}
              rangeStart={previewStart}
              rangeEnd={previewEnd}
              minIso={dateBounds.min}
              maxIso={dateBounds.max}
              onSelectDay={handleSelectDay}
              onHoverDay={setHoverDay}
              showNext
              onNext={() => setRightYM((cur) => shiftMonth(cur.year, cur.month, 1))}
            />
          </div>

          {/* Footer Summary & Apply */}
          <div
            className="flex flex-wrap items-center justify-between gap-3 pt-2.5"
            style={{ borderTop: "1px solid var(--glass-border)" }}
          >
            <div className="tnum text-[12.5px] font-medium" style={{ color: "var(--glass-fg)" }}>
              {previewStart} <span style={{ color: "var(--text-muted)" }}>→</span> {previewEnd}
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => setPopoverOpen(false)}
                className="glass-btn rounded-md px-3 py-1 text-[12px]"
              >
                {t.cancel}
              </button>
              <button
                type="button"
                onClick={applyDraft}
                className="rounded-md px-3.5 py-1 text-[12px] font-medium text-white"
                style={{ backgroundColor: "var(--accent)" }}
              >
                {t.apply}
              </button>
            </div>
          </div>
        </div>
      </GlassPopover>
    </>
  );
}
