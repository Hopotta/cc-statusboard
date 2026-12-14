export function formatCompactTokens(n: number): string {
  const abs = Math.abs(n);
  if (abs >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2)}B`;
  if (abs >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (abs >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return n.toLocaleString("en-US");
}

export function formatExactTokens(n: number): string {
  return n.toLocaleString("en-US");
}

/** Dollar figures carry the "~" approximate prefix by default (configurable in Settings). */
export function formatEstimatedUsd(amount: number, approxPrefix = true): string {
  const p = approxPrefix ? "~" : "";
  if (amount <= 0) return `${p}$0.00`;
  if (amount < 0.01) return `<${p}$0.01`;
  if (amount >= 1000) {
    return `${p}$${amount.toLocaleString("en-US", { minimumFractionDigits: 0, maximumFractionDigits: 0 })}`;
  }
  return `${p}$${amount.toFixed(2)}`;
}

export function formatDuration(seconds: number): string {
  if (seconds <= 0) return "0m";
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (h > 0 && m > 0) return `${h}h ${m}m`;
  if (h > 0) return `${h}h`;
  if (m > 0) return `${m}m`;
  return `${seconds}s`;
}

export function formatPercent(ratio01: number, digits = 1): string {
  return `${(ratio01 * 100).toFixed(digits)}%`;
}

export function formatShortDate(iso: string): string {
  const d = new Date(iso.length === 10 ? `${iso}T00:00:00Z` : iso);
  return d.toLocaleDateString("en-US", { month: "short", day: "numeric", timeZone: "UTC" });
}

export function formatShortTime(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleString("en-US", {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}
