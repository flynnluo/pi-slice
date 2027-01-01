import type { JSX } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";

const DELAY_MS = 400;
const GAP_PX = 6;
const MARGIN_PX = 8;

interface TipState {
  text: string;
  anchorLeft: number;
  anchorRight: number;
  anchorTop: number;
  anchorBottom: number;
}

/**
 * Global custom hover tooltip (400ms delay) for `[data-tip]` elements outside
 * `.agy-bind-pop` (which renders its own scoped tooltip). Uses `position: fixed`
 * so `overflow: hidden` containers never clip it.
 */
export function HoverTip(): JSX.Element | null {
  const [tip, setTip] = useState<TipState | null>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  const tipRef = useRef<HTMLDivElement>(null);
  const timerRef = useRef<number | null>(null);
  const targetRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    const clear = () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
        timerRef.current = null;
      }
      targetRef.current = null;
      setTip(null);
      setPos(null);
    };

    const onOver = (e: MouseEvent) => {
      const el = (e.target as HTMLElement | null)?.closest?.<HTMLElement>("[data-tip]");
      if (!el || el.closest(".agy-bind-pop")) {
        if (targetRef.current) clear();
        return;
      }
      if (el === targetRef.current) return;
      clear();
      const text = el.getAttribute("data-tip")?.trim();
      if (!text) return;
      targetRef.current = el;
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        if (!document.contains(el)) {
          clear();
          return;
        }
        const rect = el.getBoundingClientRect();
        setTip({
          text,
          anchorLeft: rect.left,
          anchorRight: rect.right,
          anchorTop: rect.top,
          anchorBottom: rect.bottom,
        });
      }, DELAY_MS);
    };

    const onOut = (e: MouseEvent) => {
      const cur = targetRef.current;
      if (!cur) return;
      const related = e.relatedTarget as Node | null;
      if (related && cur.contains(related)) return;
      clear();
    };

    document.addEventListener("mouseover", onOver, true);
    document.addEventListener("mouseout", onOut, true);
    document.addEventListener("mousedown", clear, true);
    document.addEventListener("scroll", clear, true);
    window.addEventListener("blur", clear);
    window.addEventListener("keydown", clear, true);
    return () => {
      clear();
      document.removeEventListener("mouseover", onOver, true);
      document.removeEventListener("mouseout", onOut, true);
      document.removeEventListener("mousedown", clear, true);
      document.removeEventListener("scroll", clear, true);
      window.removeEventListener("blur", clear);
      window.removeEventListener("keydown", clear, true);
    };
  }, []);

  useLayoutEffect(() => {
    const el = tipRef.current;
    if (!tip || !el) return;
    const tr = el.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const centerX = (tip.anchorLeft + tip.anchorRight) / 2;
    let left = Math.round(centerX - tr.width / 2);
    left = Math.max(MARGIN_PX, Math.min(vw - tr.width - MARGIN_PX, left));
    let top = Math.round(tip.anchorBottom + GAP_PX);
    if (top + tr.height + MARGIN_PX > vh) {
      top = Math.max(MARGIN_PX, Math.round(tip.anchorTop - tr.height - GAP_PX));
    }
    setPos({ left, top });
  }, [tip]);

  if (!tip) return null;
  return (
    <div
      ref={tipRef}
      class="pi-hover-tip"
      role="tooltip"
      style={
        pos
          ? { left: `${pos.left}px`, top: `${pos.top}px`, visibility: "visible" }
          : { left: "-9999px", top: "-9999px", visibility: "hidden" }
      }
    >
      {tip.text}
    </div>
  );
}
