import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

const DEFAULT_VISIBLE_COUNT = 10;

/**
 * Shows the first ten items by default and keeps the toggle reachable while
 * its containing section is in view. The toggle lives outside any horizontal
 * overflow wrapper so sticky positioning is relative to the page viewport.
 */
export function ExpandCollapse({
  count,
  itemLabel,
  stickyTarget,
  children,
}: {
  count: number;
  itemLabel: string;
  stickyTarget: HTMLElement | null;
  children: (visibleCount: number, contentId: string) => React.ReactNode;
}) {
  const [expanded, setExpanded] = useState(false);
  const [sectionVisible, setSectionVisible] = useState(false);
  const [headingClear, setHeadingClear] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const stickyRef = useRef<HTMLDivElement>(null);
  const restoreAfterCollapseRef = useRef(false);
  const contentId = useId();
  const canExpand = count > DEFAULT_VISIBLE_COUNT;

  useEffect(() => {
    if (!canExpand) {
      setExpanded(false);
      setSectionVisible(false);
      setHeadingClear(false);
      return;
    }

    const root = rootRef.current;
    if (!root) return;

    // Observe the whole panel so the sticky action remains available throughout
    // its full height; the heading observer keeps it clear of the footer.
    const section = root.closest("section") ?? root;
    if (typeof IntersectionObserver === "undefined") {
      setSectionVisible(true);
      setHeadingClear(true);
      return;
    }

    const heading = section.querySelector("h2");
    const sectionObserver = new IntersectionObserver(([entry]) => {
      const activeElement = document.activeElement;
      if (
        !entry.isIntersecting &&
        (root.contains(activeElement) || stickyRef.current?.contains(activeElement))
      ) {
        // Keep keyboard/screen-reader focus in the table's context when the
        // sticky action leaves the DOM with its section.
        root.focus({ preventScroll: true });
      }
      setSectionVisible(entry.isIntersecting);
    });
    sectionObserver.observe(section);

    const headingObserver = heading && new IntersectionObserver(([entry]) => {
      const safeBottom = entry.rootBounds?.bottom ?? window.innerHeight - 64;
      const isClear = entry.boundingClientRect.bottom <= safeBottom;
      const activeElement = document.activeElement;
      if (!isClear && stickyRef.current?.contains(activeElement)) {
        root.focus({ preventScroll: true });
      }
      setHeadingClear(isClear);
    }, {
      rootMargin: "0px 0px -64px 0px",
      threshold: [0, 1],
    });
    if (heading) headingObserver?.observe(heading);

    return () => {
      sectionObserver.disconnect();
      headingObserver?.disconnect();
    };
  }, [canExpand]);

  useLayoutEffect(() => {
    if (expanded || !restoreAfterCollapseRef.current) return;
    restoreAfterCollapseRef.current = false;

    // Let React's row removal and the browser's scroll anchoring settle first.
    // Only move the page if the shortened table ended up wholly outside view.
    window.requestAnimationFrame(() => {
      const root = rootRef.current;
      const table = root?.querySelector("table");
      const tableRect = table?.getBoundingClientRect();
      if (!root || !tableRect) return;

      const nav = document.querySelector<HTMLElement>("nav.sticky");
      const navRect = nav?.getBoundingClientRect();
      const navBottom = navRect && navRect.bottom > 0
        ? navRect.bottom
        : 72;
      const tableIsOutOfView =
        tableRect.bottom <= navBottom || tableRect.top >= window.innerHeight;

      if (tableIsOutOfView) {
        const heading = root.closest("section")?.querySelector("h2");
        if (heading) {
          const headingTop = heading.getBoundingClientRect().top;
          window.scrollTo(window.scrollX, window.scrollY + headingTop - navBottom - 12);
        }
      }
    });
  }, [expanded]);

  const visibleCount = canExpand && !expanded
    ? DEFAULT_VISIBLE_COUNT
    : count;

  const toggle = () => {
    if (expanded) {
      if (rootRef.current) {
        // The layout effect checks the browser's final scroll anchoring after
        // removing rows, then restores the section heading only if needed.
        restoreAfterCollapseRef.current = true;
      }
      setExpanded(false);
    } else {
      setExpanded(true);
    }
  };

  return (
    <div className="expand-collapse" ref={rootRef} tabIndex={-1}>
      {children(visibleCount, contentId)}
      {canExpand && sectionVisible && headingClear && stickyTarget && createPortal(
        <div className="expand-collapse__sticky" ref={stickyRef}>
          <button
            type="button"
            className="expand-collapse__button"
            aria-expanded={expanded}
            aria-controls={contentId}
            onClick={toggle}
          >
            <svg
              className={`expand-collapse__arrow${expanded ? " is-expanded" : ""}`}
              viewBox="0 0 24 24"
              fill="none"
              aria-hidden="true"
              focusable="false"
            >
              <path d="M6 9l6 6 6-6" />
            </svg>
            {expanded ? `Show top 10 ${itemLabel}` : `Show all ${count} ${itemLabel}`}
          </button>
        </div>,
        stickyTarget,
      )}
    </div>
  );
}
