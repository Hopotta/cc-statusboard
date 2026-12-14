import { useEffect, useId, useRef, type ReactNode } from "react";
import { CloseIcon } from "../icons";

interface GlassDrawerProps {
  open: boolean;
  title: string;
  subtitle?: string;
  closeLabel?: string;
  onClose: () => void;
  children: ReactNode;
}

/**
 * Native <dialog> slide-over frosted glass drawer.
 * Implements `closedby="any"` + showModal() with the mandatory bounding-box
 * backdrop click fallback for runtimes without HTMLDialogElement.closedBy.
 */
export function GlassDrawer({
  open,
  title,
  subtitle,
  closeLabel = "Close",
  onClose,
  children,
}: GlassDrawerProps) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const titleId = useId();

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (open && !dialog.open) {
      dialog.showModal();
    } else if (!open && dialog.open) {
      dialog.close();
    }
  }, [open]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;

    const handleClose = () => onClose();
    dialog.addEventListener("close", handleClose);

    // Fallback for browsers without native `closedby="any"` light-dismiss
    const supportsClosedBy = "closedBy" in HTMLDialogElement.prototype;
    const handleBackdropClick = (event: MouseEvent) => {
      if (event.target !== dialog) return;
      const rect = dialog.getBoundingClientRect();
      const inside =
        rect.top <= event.clientY &&
        event.clientY <= rect.top + rect.height &&
        rect.left <= event.clientX &&
        event.clientX <= rect.left + rect.width;
      if (!inside) {
        dialog.close();
      }
    };

    if (!supportsClosedBy) {
      dialog.addEventListener("click", handleBackdropClick);
    }

    return () => {
      dialog.removeEventListener("close", handleClose);
      if (!supportsClosedBy) {
        dialog.removeEventListener("click", handleBackdropClick);
      }
    };
  }, [onClose]);

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      className="glass-drawer-dialog"
      {...({ closedby: "any" } as Record<string, string>)}
    >
      {open && (
        <div className="flex h-full flex-col">
          <header
            className="flex items-start justify-between gap-4 px-5 py-4"
            style={{ borderBottom: "1px solid var(--glass-border)" }}
          >
            <div className="min-w-0">
              <h2
                id={titleId}
                className="text-[16px] font-semibold tracking-tight"
                style={{ color: "var(--glass-fg)" }}
              >
                {title}
              </h2>
              {subtitle && (
                <p className="mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                  {subtitle}
                </p>
              )}
            </div>
            <button
              type="button"
              onClick={onClose}
              aria-label={closeLabel}
              className="glass-btn inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md"
            >
              <CloseIcon size={15} />
            </button>
          </header>
          <div className="desktop-scroll flex-1 overflow-y-auto px-5 py-4">{children}</div>
        </div>
      )}
    </dialog>
  );
}
