import { useEffect, useMemo, useRef, useState } from "react";
import type { AgentId, AgentProfile } from "../types";

export function useAgentMap(agents: AgentProfile[]): Map<AgentId, AgentProfile> {
  return useMemo(() => {
    const map = new Map<AgentId, AgentProfile>();
    for (const a of agents) {
      map.set(a.id, a);
    }
    return map;
  }, [agents]);
}

/**
 * Progressive rendering hook for large session tables/grids.
 * Renders the first `initialCount` items immediately so filter/sort changes stay <16ms,
 * and seamlessly appends `step` items when the sentinel approaches the viewport.
 */
export function useProgressiveList<T>(
  items: T[],
  initialCount = 120,
  step = 120,
) {
  const [visibleCount, setVisibleCount] = useState(initialCount);
  const sentinelRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setVisibleCount(initialCount);
  }, [items, initialCount]);

  useEffect(() => {
    const node = sentinelRef.current;
    if (!node || visibleCount >= items.length) return;
    if (typeof IntersectionObserver === "undefined") {
      setVisibleCount(items.length);
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          setVisibleCount((prev) => Math.min(items.length, prev + step));
        }
      },
      { rootMargin: "240px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [visibleCount, items.length, step]);

  const visibleItems = useMemo(
    () => (visibleCount >= items.length ? items : items.slice(0, visibleCount)),
    [items, visibleCount],
  );

  return {
    visibleItems,
    hasMore: visibleCount < items.length,
    sentinelRef,
    showMore: () => setVisibleCount((prev) => Math.min(items.length, prev + step)),
  };
}
