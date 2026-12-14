import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";

interface GlassPopoverProps {
  open: boolean;
  anchorRef: RefObject<HTMLElement | null>;
  onClose: () => void;
  align?: "left" | "right";
  widthClass?: string;
  className?: string;
  children: ReactNode;
}

/**
 * Renders a floating Apple frosted-glass popover directly into `document.body`
 * via React Portal so it NEVER sits inside a parent `backdrop-filter` backdrop root.
 * Also handles click-outside and Escape dismissal cleanly.
 *
 * NOTE: Because `document.body` sits below the browser Top Layer, do NOT mount
 * `GlassPopover` inside a modal `<dialog>` opened via `showModal()` without
 * switching its portal target into the dialog container or using `popover="auto"`.
 */
export function GlassPopover({
  open,
  anchorRef,
  onClose,
  align = "right",
  widthClass = "w-64",
  className = "p-3",
  children,
}: GlassPopoverProps) {
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [coords, setCoords] = useState<{
    top: number;
    left: number;
    placement: "bottom" | "top";
  } | null>(null);

  useLayoutEffect(() => {
    if (!open) {
      setCoords(null);
      return;
    }

    const updatePosition = () => {
      const anchor = anchorRef.current;
      if (!anchor) return;
      const rect = anchor.getBoundingClientRect();
      const panelWidth = panelRef.current?.offsetWidth ?? 264;
      const panelHeight = panelRef.current?.offsetHeight ?? 260;

      let left = align === "right" ? rect.right - panelWidth : rect.left;
      left = Math.max(12, Math.min(left, window.innerWidth - panelWidth - 12));

      let top = rect.bottom + 8;
      let placement: "bottom" | "top" = "bottom";
      if (top + panelHeight > window.innerHeight - 12 && rect.top - panelHeight - 8 > 12) {
        top = rect.top - panelHeight - 8;
        placement = "top";
      }

      setCoords({ top, left, placement });
    };

    updatePosition();
    const raf = window.requestAnimationFrame(updatePosition);
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      window.cancelAnimationFrame(raf);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open, anchorRef, align]);

  useEffect(() => {
    if (!open) return;

    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (panelRef.current?.contains(target)) return;
      if (anchorRef.current?.contains(target)) return;
      onClose();
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        onClose();
      }
    };

    document.addEventListener("pointerdown", handlePointerDown, true);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("pointerdown", handlePointerDown, true);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [open, anchorRef, onClose]);

  if (!open || typeof document === "undefined") return null;

  return createPortal(
    <div
      ref={panelRef}
      role="dialog"
      data-placement={coords?.placement ?? "bottom"}
      className={`glass-floating glass-popover-enter fixed z-[70] rounded-2xl text-[13px] ${widthClass} ${className}`}
      style={{
        top: coords ? `${coords.top}px` : "-9999px",
        left: coords ? `${coords.left}px` : "-9999px",
        visibility: coords ? "visible" : "hidden",
      }}
    >
      {children}
    </div>,
    document.body,
  );
}
