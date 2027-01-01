import type { JSX } from "preact";
import { useCallback, useEffect, useRef, useState } from "preact/hooks";
import { CheckIcon, CloseIcon, RefreshIcon } from "../icons";

export type RefreshPhase = "idle" | "spinning" | "done" | "error";

/** Minimum time the spinner is visible so fast refreshes still read as "something happened". */
export const MIN_REFRESH_SPIN_MS = 520;
/** How long the result glyph (green check / red ×) stays before fading back to the refresh icon. */
export const REFRESH_RESULT_MS = 1400;

export function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

/**
 * Shared refresh state machine: idle -> spinning (>= 520ms) -> done (green check 1.4s) -> idle.
 * `error` (red ×) is reached ONLY when the refresh callback throws / rejects.
 */
export function useRefreshPhase(): {
  phase: RefreshPhase;
  run: (fn: () => Promise<unknown> | unknown) => Promise<void>;
} {
  const [phase, setPhase] = useState<RefreshPhase>("idle");
  const phaseRef = useRef<RefreshPhase>("idle");
  const mountedRef = useRef(true);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
    };
  }, []);

  const apply = useCallback((next: RefreshPhase) => {
    phaseRef.current = next;
    if (mountedRef.current) setPhase(next);
  }, []);

  const run = useCallback(
    async (fn: () => Promise<unknown> | unknown) => {
      if (phaseRef.current === "spinning") return;
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
        timerRef.current = null;
      }
      apply("spinning");
      let failed = false;
      try {
        await Promise.all([
          (async () => {
            await fn();
          })(),
          sleep(MIN_REFRESH_SPIN_MS),
        ]);
      } catch {
        failed = true;
      }
      apply(failed ? "error" : "done");
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        apply("idle");
      }, REFRESH_RESULT_MS);
    },
    [apply],
  );

  return { phase, run };
}

/** Green arc spinner (SVG) shown while refreshing. */
export function ArcSpinner({ size = 12 }: { size?: number }): JSX.Element {
  return (
    <svg
      class="agy-arc-spinner"
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <circle class="agy-arc-track" cx="8" cy="8" r="6" stroke-width="2" />
      <path class="agy-arc-head" d="M8 2 A6 6 0 0 1 14 8" stroke-width="2" stroke-linecap="round" />
    </svg>
  );
}

/** Glyph for a refresh phase: refresh icon / green arc spinner / green check / red ×. */
export function RefreshGlyph({
  phase,
  size = 11,
}: {
  phase: RefreshPhase;
  size?: number;
}): JSX.Element {
  if (phase === "spinning") return <ArcSpinner size={size + 1} />;
  if (phase === "done") return <CheckIcon size={size} className="agy-bind-refresh-glyph" />;
  if (phase === "error") return <CloseIcon size={size} className="agy-bind-refresh-glyph" />;
  return <RefreshIcon size={size} />;
}
