import type { ComponentChildren } from "preact";
import { useEffect, useState } from "preact/hooks";

export interface SmoothCollapseProps {
  open: boolean;
  children: ComponentChildren;
  className?: string;
  unmountOnClose?: boolean;
}

/**
 * Shared CSS-Grid 0fr -> 1fr disclosure primitive synced to `--dur-disclosure` (220ms).
 * Keeps children mounted briefly during close so exit animations finish without snapping.
 */
export function SmoothCollapse({
  open,
  children,
  className,
  unmountOnClose = true,
}: SmoothCollapseProps) {
  const [mounted, setMounted] = useState(open);

  useEffect(() => {
    if (open) {
      setMounted(true);
      return;
    }
    if (!unmountOnClose) return;
    const timer = window.setTimeout(() => setMounted(false), 240);
    return () => window.clearTimeout(timer);
  }, [open, unmountOnClose]);

  const shouldRender = open || !unmountOnClose || mounted;

  return (
    <div
      class={`pi-collapse${open ? " is-open" : ""}${className ? ` ${className}` : ""}`}
      aria-hidden={!open}
    >
      <div class="pi-collapse-inner">
        {shouldRender ? children : null}
      </div>
    </div>
  );
}
