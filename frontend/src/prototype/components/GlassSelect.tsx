import { useRef, useState } from "react";
import { ChevronIcon } from "../icons";
import { GlassPopover } from "./GlassPopover";

export interface GlassSelectOption<T extends string> {
  value: T;
  label: string;
  sublabel?: string;
}

interface GlassSelectProps<T extends string> {
  value: T;
  options: Array<GlassSelectOption<T>>;
  onChange: (value: T) => void;
  ariaLabel?: string;
  align?: "left" | "right";
  widthClass?: string;
  compact?: boolean;
}

export function GlassSelect<T extends string>({
  value,
  options,
  onChange,
  ariaLabel,
  align = "left",
  widthClass = "w-44",
  compact = false,
}: GlassSelectProps<T>) {
  const [open, setOpen] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const active = options.find((o) => o.value === value) ?? options[0];

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={ariaLabel}
        onClick={() => setOpen((v) => !v)}
        className={`inline-flex items-center justify-between gap-2 rounded-lg font-medium outline-none ${
          compact ? "px-2.5 py-1 text-[12px]" : "px-3 py-1.5 text-[12.5px]"
        }`}
        style={{
          backgroundColor: open ? "var(--bg-surface)" : "var(--bg-subtle)",
          color: "var(--text-primary)",
          border: `1px solid ${open ? "var(--border-strong)" : "var(--border-hairline)"}`,
          boxShadow: open ? "0 1px 4px rgba(0, 0, 0, 0.08)" : "none",
          transition: "background-color 0.16s ease, border-color 0.16s ease",
        }}
      >
        <span className="truncate">{active?.label}</span>
        <span className="inline-flex shrink-0" style={{ color: "var(--text-muted)" }}>
          <ChevronIcon open={open} size={12} />
        </span>
      </button>

      <GlassPopover
        open={open}
        anchorRef={triggerRef}
        onClose={() => setOpen(false)}
        align={align}
        widthClass={widthClass}
        className="p-1.5"
      >
        <div role="listbox" aria-label={ariaLabel} className="space-y-0.5">
          {options.map((opt) => {
            const selected = opt.value === value;
            return (
              <button
                key={opt.value}
                type="button"
                role="option"
                aria-selected={selected}
                onClick={() => {
                  onChange(opt.value);
                  setOpen(false);
                }}
                className="glass-btn flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12.5px]"
                style={{
                  backgroundColor: selected ? "var(--accent-soft)" : undefined,
                  color: selected ? "var(--accent-text)" : "var(--glass-fg)",
                  fontWeight: selected ? 600 : 400,
                }}
              >
                <div className="min-w-0">
                  <div className="truncate">{opt.label}</div>
                  {opt.sublabel && (
                    <div className="truncate text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {opt.sublabel}
                    </div>
                  )}
                </div>
                {selected && (
                  <svg
                    width="13"
                    height="13"
                    viewBox="0 0 16 16"
                    fill="none"
                    aria-hidden="true"
                    className="shrink-0"
                    style={{ color: "var(--accent-text)" }}
                  >
                    <path
                      d="M3.5 8.5L6.5 11.5L12.5 4.8"
                      stroke="currentColor"
                      strokeWidth="1.8"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    />
                  </svg>
                )}
              </button>
            );
          })}
        </div>
      </GlassPopover>
    </>
  );
}
