import { useEffect } from "preact/hooks";
import {
  activeView,
  backToOverview,
  boardMeta,
  getAllNodes,
  getNodeSnapshot,
  historyOpen,
  isActiveStatus,
  orderNodesVisually,
} from "./store/board";
import { getLastNode } from "./store/navMemory";

export type NavDirection = "up" | "down";

const NAV_EVENT = "pi-slice:nav";

function pickFallbackNodeId(): string | null {
  const nodes = orderNodesVisually(getAllNodes());
  if (nodes.length === 0) return null;
  const active = nodes.find((n) => isActiveStatus(n.status));
  return (active ?? nodes[0]).nodeId;
}

/**
 * Hierarchical navigation: Global ⇄ Overview ⇄ Detail.
 * up   (⌥[): Detail → Overview → Global
 * down (⌥]): Global → Overview → Detail (last node opened on the current board,
 *            falling back to the active or first node on the board)
 */
function navigate(
  dir: NavDirection,
  openGlobal: () => void,
  openNode: (nodeId: string) => void,
): boolean {
  const view = activeView.peek();
  if (dir === "up") {
    if (view === "detail") {
      backToOverview();
      return true;
    }
    if (view === "overview") {
      openGlobal();
      return true;
    }
    return false;
  }
  if (view === "global") {
    backToOverview();
    return true;
  }
  if (view === "overview") {
    const boardId = boardMeta.peek()?.boardId;
    const last = boardId ? getLastNode(boardId) : null;
    const targetId = last && getNodeSnapshot(last) ? last : pickFallbackNodeId();
    if (targetId) {
      openNode(targetId);
      return true;
    }
  }
  return false;
}

/** Programmatic navigation (e.g. from the command palette's /back and /forward). */
export function requestNav(dir: NavDirection): void {
  window.dispatchEvent(new CustomEvent<NavDirection>(NAV_EVENT, { detail: dir }));
}

function isEditableElsewhere(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  if (!el || !el.tagName) return false;
  if (el.isContentEditable) return true;
  if (el.tagName === "INPUT" || el.tagName === "SELECT") return true;
  // Allow ⌥[ / ⌥] inside the main composer textarea (preventDefault stops macOS smart quotes).
  if (el.tagName === "TEXTAREA") return !el.classList.contains("cli-textarea");
  return false;
}

const OVERLAY_SELECTOR =
  '[role="dialog"], [aria-modal="true"], .cp-popover, .board-switcher-menu, .cli-overlay-card';

/** Global ⌥[ / ⌥] handler. Mount once (app root). Uses e.code because macOS Option+[ emits “/‘. */
export function useNavShortcuts(
  openGlobal: () => void,
  openNode: (nodeId: string) => void,
): void {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (!e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
      const isLeft = e.code === "BracketLeft";
      const isRight = e.code === "BracketRight";
      if (!isLeft && !isRight) return;
      if (historyOpen.peek()) return;
      if (isEditableElsewhere(e.target)) return;
      if (document.querySelector(OVERLAY_SELECTOR)) return;
      if (navigate(isLeft ? "up" : "down", openGlobal, openNode)) {
        e.preventDefault();
        e.stopPropagation();
      }
    };
    const onNav = (e: Event) => {
      const dir = (e as CustomEvent<NavDirection>).detail;
      if (dir === "up" || dir === "down") navigate(dir, openGlobal, openNode);
    };
    window.addEventListener("keydown", onKey, true);
    window.addEventListener(NAV_EVENT, onNav);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener(NAV_EVENT, onNav);
    };
  }, [openGlobal, openNode]);
}
