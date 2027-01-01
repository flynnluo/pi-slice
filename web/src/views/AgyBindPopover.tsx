import type { JSX } from "preact";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { canSendMessage, sendChatMessage } from "../bridge";
import {
  AntigravityHubIcon,
  CheckIcon,
  ChevronIcon,
  CloseIcon,
  DynamicLinkIcon,
  PinIcon,
  SearchIcon,
} from "../icons";
import {
  agySyncStatus,
  boardMeta,
  nowTick,
  ownerConversationId,
  showToast,
} from "../store/board";
import type { AgyConversationSummary, AgySyncFreshness, AgySyncStatus, BoundConversationState } from "../types";
import { RefreshGlyph, REFRESH_RESULT_MS, useRefreshPhase } from "./agyRefresh";

export interface AgyBindPopoverProps {
  conversations: AgyConversationSummary[];
  currentBoundConversationId?: string | null;
  currentBoundStale?: boolean;
  currentBoundState?: BoundConversationState;
  currentBoardId: string;
  /** Workspace of the board being bound (defaults to the active board's workspace). */
  currentWorkspaceCwd?: string;
  title?: string;
  dropMode?: boolean;
  align?: "left" | "right" | "center";
  direction?: "down" | "up";
  onSelectConversation: (conv: AgyConversationSummary) => void;
  onUnbind?: () => void;
  onRefresh?: () => Promise<void> | void;
  onHideConversation?: (conversationId: string) => Promise<void> | void;
  onRestoreHidden?: () => Promise<void> | void;
  onClose: () => void;
}

const SYNC_CLI_CMD = "pi-slice sync-conversations";
const DOCTOR_CLI_CMD = SYNC_CLI_CMD.replace("sync-conversations", "doctor");
const SYNC_AGENT_MESSAGE = "/pi sync";
const SYNC_AGENT_TIMEOUT_MS = 90_000;
const SYNC_NOTE_MS = 5_000;
const SILENT_RESCAN_MIN_GAP_MS = 3_000;
const SEARCH_MIN_ROWS = 9; // search input renders only when there are more than 8 rows
const TOOLTIP_DELAY_MS = 400;
const COPIED_MS = 1500;

let lastSilentRescanAt = 0;

type SyncAgentPhase = "idle" | "waiting" | "done";

function folderBasename(cwd: string): string {
  const cleaned = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
  if (!cleaned) return "";
  const idx = cleaned.lastIndexOf("/");
  return idx >= 0 ? cleaned.slice(idx + 1) : cleaned;
}

function normalizeCwd(cwd: string | null | undefined): string {
  return (cwd ?? "").replace(/\\/g, "/").replace(/\/+$/, "");
}

function formatAge(ts: number, now: number): string {
  if (!ts) return "";
  const sec = Math.max(0, Math.floor((now - ts) / 1000));
  if (sec < 60) return "now";
  const m = Math.floor(sec / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  return `${Math.floor(h / 24)}d`;
}

function formatAgoMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || ms < 0) return "";
  const sec = Math.floor(ms / 1000);
  if (sec < 10) return "just now";
  if (sec < 60) return `${sec}s ago`;
  const m = Math.floor(sec / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  return `${Math.floor(h / 24)}d ago`;
}

function formatReasonShort(reason: string | null | undefined): string {
  if (!reason) return "LS offline";
  if (reason === "env_missing") return "LS env missing";
  if (reason === "http_403") return "HTTP 403";
  if (reason === "timeout") return "LS timeout";
  if (reason === "connect_failed") return "LS unreachable";
  if (reason.startsWith("http_")) return `HTTP ${reason.slice(5)}`;
  return reason;
}

function resolveFreshness(status: AgySyncStatus, now: number): AgySyncFreshness {
  if (status.freshness) return status.freshness;
  if (status.mode === "live") return "live";
  const ageMs = status.snapshotAgeMs ?? (status.syncedAt ? now - status.syncedAt : null);
  if (ageMs === null || ageMs === undefined) return "never";
  if (ageMs < 10 * 60_000) return "live";
  if (ageMs < 24 * 3_600_000) return "recent";
  return "aged";
}

interface FooterUi {
  tone: "live" | "recent" | "aged" | "checking";
  label: string;
  tooltip: string;
  freshness: AgySyncFreshness | null;
}

function describeFooter(status: AgySyncStatus | null, now: number): FooterUi {
  if (!status) {
    return {
      tone: "checking",
      label: "Checking sync…",
      tooltip: "Checking Antigravity conversation status",
      freshness: null,
    };
  }
  const freshness = resolveFreshness(status, now);
  const added = status.addedFromHints ?? 0;
  const localSuffix = added > 0 ? ` · +${added} local` : "";
  const ageMs = status.snapshotAgeMs ?? (status.syncedAt ? now - status.syncedAt : null);
  const age = formatAgoMs(ageMs);
  const reasonLabel = formatReasonShort(status.reason);
  const detail = status.detail ? ` — ${status.detail}` : "";
  if (freshness === "live") {
    return {
      tone: "live",
      label: "Live",
      tooltip:
        status.mode === "live"
          ? "Synced directly from Antigravity ConversationService"
          : "Snapshot is only minutes old",
      freshness,
    };
  }
  if (freshness === "recent") {
    return {
      tone: "recent",
      label: `Synced ${age || "recently"}${localSuffix}`,
      tooltip:
        status.mode === "live"
          ? "Last live sync from Antigravity"
          : `Snapshot with ${added} newer local conversation${added === 1 ? "" : "s"} (${reasonLabel}${detail})`,
      freshness,
    };
  }
  if (freshness === "aged") {
    return {
      tone: "aged",
      label: `Synced ${age || "long ago"}${localSuffix}`,
      tooltip: `Snapshot is over a day old (${reasonLabel}${detail}). Sync to refresh.`,
      freshness,
    };
  }
  return {
    tone: "aged",
    label: `Never synced${localSuffix}`,
    tooltip: `No snapshot available (${reasonLabel}${detail}). Sync to load AGY conversations.`,
    freshness,
  };
}

interface PopGroup {
  key: string;
  label: string;
  rows: AgyConversationSummary[];
  collapsible?: boolean;
}

interface TipState {
  text: string;
  top?: number;
  bottom?: number;
}

export function AgyBindPopover({
  conversations,
  currentBoundConversationId,
  currentBoundStale = false,
  currentBoundState = "unknown",
  currentBoardId,
  currentWorkspaceCwd,
  title = "Bind to AGY Conversation",
  dropMode = false,
  align = "left",
  direction = "down",
  onSelectConversation,
  onUnbind,
  onRefresh,
  onHideConversation,
  onRestoreHidden,
  onClose,
}: AgyBindPopoverProps): JSX.Element {
  const [query, setQuery] = useState("");
  const [hoverDropId, setHoverDropId] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<"sync" | "doctor" | null>(null);
  const [fixedStyle, setFixedStyle] = useState<JSX.CSSProperties | null>(null);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [olderOpen, setOlderOpen] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [tip, setTip] = useState<TipState | null>(null);
  const [syncPhase, setSyncPhase] = useState<SyncAgentPhase>("idle");
  const [syncNote, setSyncNote] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const mountedRef = useRef(true);
  const tipTimerRef = useRef<number | null>(null);
  const copyTimerRef = useRef<number | null>(null);
  const syncTimerRef = useRef<number | null>(null);
  const syncDoneTimerRef = useRef<number | null>(null);
  const syncNoteTimerRef = useRef<number | null>(null);
  const syncBaselineRef = useRef<number>(0);
  const syncPhaseRef = useRef<SyncAgentPhase>("idle");
  const { phase: refreshPhase, run: runRefresh } = useRefreshPhase();

  const syncStatus = agySyncStatus.value;
  const now = nowTick.value;
  const ownerId = ownerConversationId.value;
  const workspaceCwd = currentWorkspaceCwd ?? boardMeta.value?.workspaceCwd ?? "";
  const canAgentSync = canSendMessage();
  const showSearch = !dropMode && conversations.length >= SEARCH_MIN_ROWS;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      for (const ref of [tipTimerRef, copyTimerRef, syncTimerRef, syncDoneTimerRef, syncNoteTimerRef]) {
        if (ref.current !== null) window.clearTimeout(ref.current);
      }
    };
  }, []);

  // Silent rescan on open: no button spin, at most once per 3s across popover instances.
  useEffect(() => {
    if (!onRefresh) return;
    const t = Date.now();
    if (t - lastSilentRescanAt < SILENT_RESCAN_MIN_GAP_MS) return;
    lastSilentRescanAt = t;
    void (async () => {
      try {
        await onRefresh();
      } catch {
        // Silent: the manual refresh button surfaces failures.
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Move focus into the popover so arrow keys / type-to-filter work immediately.
  useEffect(() => {
    if (dropMode) return;
    const id = window.requestAnimationFrame(() => {
      const el = searchRef.current ?? rootRef.current;
      el?.focus({ preventScroll: true });
    });
    return () => window.cancelAnimationFrame(id);
  }, [dropMode]);

  const setSyncPhaseBoth = useCallback((next: SyncAgentPhase) => {
    syncPhaseRef.current = next;
    if (mountedRef.current) setSyncPhase(next);
  }, []);

  const showSyncNote = useCallback((text: string) => {
    if (!mountedRef.current) return;
    setSyncNote(text);
    if (syncNoteTimerRef.current !== null) window.clearTimeout(syncNoteTimerRef.current);
    syncNoteTimerRef.current = window.setTimeout(() => {
      if (mountedRef.current) setSyncNote(null);
    }, SYNC_NOTE_MS);
  }, []);

  const handleSyncViaAgent = useCallback(async () => {
    if (syncPhaseRef.current === "waiting") return;
    syncBaselineRef.current = agySyncStatus.peek()?.syncedAt ?? 0;
    setSyncNote(null);
    setSyncPhaseBoth("waiting");
    try {
      await sendChatMessage(SYNC_AGENT_MESSAGE);
    } catch (err) {
      setSyncPhaseBoth("idle");
      showToast("error", err instanceof Error ? err.message : "Could not send /pi sync to the agent.");
      return;
    }
    if (syncTimerRef.current !== null) window.clearTimeout(syncTimerRef.current);
    syncTimerRef.current = window.setTimeout(() => {
      syncTimerRef.current = null;
      if (syncPhaseRef.current === "waiting") {
        setSyncPhaseBoth("idle");
        showSyncNote("Agent hasn't confirmed yet");
      }
    }, SYNC_AGENT_TIMEOUT_MS);
  }, [setSyncPhaseBoth, showSyncNote]);

  // Resolve the agent sync when a newer snapshot arrives (agy_conversations_updated).
  const syncedAt = syncStatus?.syncedAt ?? 0;
  useEffect(() => {
    if (syncPhaseRef.current !== "waiting") return;
    if (syncedAt <= syncBaselineRef.current) return;
    if (syncTimerRef.current !== null) {
      window.clearTimeout(syncTimerRef.current);
      syncTimerRef.current = null;
    }
    setSyncPhaseBoth("done");
    if (syncDoneTimerRef.current !== null) window.clearTimeout(syncDoneTimerRef.current);
    syncDoneTimerRef.current = window.setTimeout(() => {
      syncDoneTimerRef.current = null;
      setSyncPhaseBoth("idle");
    }, REFRESH_RESULT_MS);
  }, [syncedAt, setSyncPhaseBoth]);

  const handleCopyCmd = useCallback(async (key: "sync" | "doctor") => {
    const cmd = key === "sync" ? SYNC_CLI_CMD : DOCTOR_CLI_CMD;
    setMenuOpen(false);
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(cmd);
        setCopiedKey(key);
        showToast("info", `Copied: ${cmd}`);
        if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = window.setTimeout(() => {
          if (mountedRef.current) setCopiedKey(null);
        }, COPIED_MS);
        return;
      }
    } catch {
      // fall through to toast hint
    }
    showToast("info", `Run in AGY shell: ${cmd}`);
  }, []);

  const updatePosition = useCallback(() => {
    if (dropMode) return;
    const pop = rootRef.current;
    const anchor = pop?.parentElement;
    if (!pop || !anchor) return;
    const rect = anchor.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const popWidth = Math.min(296, Math.max(228, vw - 16));
    const margin = 8;
    const gap = 6;

    let left =
      align === "right"
        ? rect.right - popWidth
        : align === "center"
          ? rect.left + rect.width / 2 - popWidth / 2
          : rect.left;
    left = Math.max(margin, Math.min(left, vw - popWidth - margin));

    const spaceBelow = vh - rect.bottom - gap - margin;
    const spaceAbove = rect.top - gap - margin;
    const preferUp = direction === "up";
    const placeUp =
      preferUp
        ? spaceAbove >= 200 || spaceAbove >= spaceBelow
        : spaceBelow < 200 && spaceAbove > spaceBelow;

    if (placeUp) {
      setFixedStyle({
        left: `${Math.round(left)}px`,
        bottom: `${Math.round(vh - rect.top + gap)}px`,
        top: "auto",
        width: `${Math.round(popWidth)}px`,
        maxHeight: `${Math.max(150, Math.round(spaceAbove))}px`,
      });
    } else {
      setFixedStyle({
        left: `${Math.round(left)}px`,
        top: `${Math.round(rect.bottom + gap)}px`,
        bottom: "auto",
        width: `${Math.round(popWidth)}px`,
        maxHeight: `${Math.max(150, Math.round(spaceBelow))}px`,
      });
    }
  }, [align, direction, dropMode]);

  useLayoutEffect(() => {
    if (dropMode) {
      setFixedStyle(null);
      return;
    }
    updatePosition();
  }, [dropMode, updatePosition, conversations.length, query, currentBoundStale, syncStatus?.mode, syncPhase, olderOpen]);

  useEffect(() => {
    if (dropMode) return;
    const onScrollOrResize = () => updatePosition();
    window.addEventListener("resize", onScrollOrResize);
    window.addEventListener("scroll", onScrollOrResize, true);
    return () => {
      window.removeEventListener("resize", onScrollOrResize);
      window.removeEventListener("scroll", onScrollOrResize, true);
    };
  }, [dropMode, updatePosition]);

  useEffect(() => {
    const onDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        onClose();
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (menuOpen) {
          setMenuOpen(false);
          return;
        }
        onClose();
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [onClose, menuOpen]);

  // ---- Groups ----------------------------------------------------------------

  const { groups, visibleRows } = useMemo(() => {
    const q = showSearch ? query.trim().toLowerCase() : "";
    const list = conversations.filter((c) => {
      if (!q) return true;
      return (
        c.title.toLowerCase().includes(q) ||
        c.conversationId.toLowerCase().includes(q) ||
        c.workspaceCwd.toLowerCase().includes(q) ||
        folderBasename(c.workspaceCwd).toLowerCase().includes(q) ||
        (c.boundBoardTitle ?? "").toLowerCase().includes(q)
      );
    });
    const wsKey = normalizeCwd(workspaceCwd);
    const wsLabel = folderBasename(workspaceCwd);
    const isActiveRow = (c: AgyConversationSummary) =>
      c.activeNativeCount > 0 || c.runState === "RUN_STATE_RUNNING";
    const cmp = (a: AgyConversationSummary, b: AgyConversationSummary) => {
      const aCur = a.conversationId === currentBoundConversationId ? 0 : 1;
      const bCur = b.conversationId === currentBoundConversationId ? 0 : 1;
      if (aCur !== bCur) return aCur - bCur;
      const aAct = isActiveRow(a) ? 0 : 1;
      const bAct = isActiveRow(b) ? 0 : 1;
      if (aAct !== bAct) return aAct - bAct;
      return b.updatedAt - a.updatedAt;
    };

    const owner: AgyConversationSummary[] = [];
    const pinned: AgyConversationSummary[] = [];
    const wsRows: AgyConversationSummary[] = [];
    const other: AgyConversationSummary[] = [];
    const older: AgyConversationSummary[] = [];
    for (const c of list) {
      if (ownerId && c.conversationId === ownerId) owner.push(c);
      else if (c.pinned) pinned.push(c);
      else if (c.older && c.conversationId !== currentBoundConversationId) older.push(c);
      else if (wsKey && normalizeCwd(c.workspaceCwd) === wsKey) wsRows.push(c);
      else other.push(c);
    }
    const all: PopGroup[] = [
      { key: "owner", label: "This chat", rows: owner },
      { key: "pinned", label: "Pinned", rows: pinned.sort(cmp) },
      { key: "ws", label: wsLabel || "This project", rows: wsRows.sort(cmp) },
      { key: "other", label: "Other projects", rows: other.sort(cmp) },
      {
        key: "older",
        label: `Older local (${older.length})`,
        rows: older.sort(cmp),
        collapsible: true,
      },
    ].filter((g) => g.rows.length > 0);

    const visible: AgyConversationSummary[] = [];
    const onlyOlder = all.length === 1 && all[0].collapsible;
    for (const g of all) {
      if (g.collapsible && !olderOpen && !q && !onlyOlder) continue;
      visible.push(...g.rows);
    }
    return { groups: all, visibleRows: visible };
  }, [conversations, query, showSearch, currentBoundConversationId, ownerId, workspaceCwd, olderOpen]);

  const showHeaders = groups.length > 1;
  const onlyOlderGroup = groups.length === 1 && Boolean(groups[0].collapsible);

  // Keep the keyboard cursor valid as the visible list changes.
  useEffect(() => {
    if (visibleRows.length === 0) {
      if (activeId !== null) setActiveId(null);
      return;
    }
    if (!activeId || !visibleRows.some((r) => r.conversationId === activeId)) {
      setActiveId(visibleRows[0].conversationId);
    }
  }, [visibleRows, activeId]);

  useEffect(() => {
    if (!activeId) return;
    const el = rootRef.current?.querySelector<HTMLElement>(
      `[data-conv-id="${CSS.escape(activeId)}"]`,
    );
    el?.scrollIntoView({ block: "nearest" });
  }, [activeId]);

  const bindConversation = useCallback(
    (conv: AgyConversationSummary) => {
      onSelectConversation(conv);
      onClose();
    },
    [onSelectConversation, onClose],
  );

  const onRootKeyDown = (e: JSX.TargetedKeyboardEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement;
    const isInput = target.tagName === "INPUT";
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      if (visibleRows.length === 0) return;
      e.preventDefault();
      const idx = visibleRows.findIndex((r) => r.conversationId === activeId);
      const next =
        e.key === "ArrowDown"
          ? Math.min(visibleRows.length - 1, idx + 1)
          : Math.max(0, idx <= 0 ? 0 : idx - 1);
      setActiveId(visibleRows[next].conversationId);
      clearTip();
      return;
    }
    if (e.key === "Enter" && (isInput || target === rootRef.current)) {
      const conv = visibleRows.find((r) => r.conversationId === activeId);
      if (conv) {
        e.preventDefault();
        bindConversation(conv);
      }
      return;
    }
    // Type-to-filter focus capture (search input only exists for long lists).
    if (
      showSearch &&
      !isInput &&
      e.key.length === 1 &&
      e.key !== " " &&
      !e.metaKey &&
      !e.ctrlKey &&
      !e.altKey
    ) {
      searchRef.current?.focus();
    }
  };

  // ---- Custom tooltip (400ms delay; no native title=) -------------------------

  const clearTip = useCallback(() => {
    if (tipTimerRef.current !== null) {
      window.clearTimeout(tipTimerRef.current);
      tipTimerRef.current = null;
    }
    setTip(null);
  }, []);

  const scheduleTip = useCallback((el: HTMLElement) => {
    const text = el.getAttribute("data-tip");
    if (!text) return;
    if (tipTimerRef.current !== null) window.clearTimeout(tipTimerRef.current);
    tipTimerRef.current = window.setTimeout(() => {
      tipTimerRef.current = null;
      const root = rootRef.current;
      if (!root || !mountedRef.current || !root.contains(el)) return;
      const rr = root.getBoundingClientRect();
      const er = el.getBoundingClientRect();
      const below = er.bottom - rr.top + 4;
      const roomBelow = rr.height - below;
      if (roomBelow >= 44 || er.top - rr.top < 44) {
        setTip({ text, top: Math.round(below) });
      } else {
        setTip({ text, bottom: Math.round(rr.bottom - er.top + 4) });
      }
    }, TOOLTIP_DELAY_MS);
  }, []);

  const onTipOver = (e: JSX.TargetedMouseEvent<HTMLDivElement>) => {
    const el = (e.target as HTMLElement).closest<HTMLElement>("[data-tip]");
    if (!el) {
      if (tip || tipTimerRef.current !== null) clearTip();
      return;
    }
    if (tip && tip.text === el.getAttribute("data-tip")) return;
    setTip(null);
    scheduleTip(el);
  };

  const syncUi = describeFooter(syncStatus, now);
  const hiddenCount = syncStatus?.hiddenCount ?? 0;
  const allowLocalHide = Boolean(onHideConversation) && syncStatus?.mode !== "live" && !dropMode;
  const aged = syncUi.freshness === "aged" || syncUi.freshness === "never";
  const syncWaiting = syncPhase === "waiting";
  const showSyncAction =
    canAgentSync || (syncUi.freshness !== null && syncUi.freshness !== "live");

  const renderRow = (conv: AgyConversationSummary): JSX.Element => {
    const isCurrent = conv.conversationId === currentBoundConversationId;
    const boundOther = Boolean(conv.boundBoardId) && conv.boundBoardId !== currentBoardId;
    const isActive = conv.activeNativeCount > 0 || conv.runState === "RUN_STATE_RUNNING";
    const wsName = folderBasename(conv.workspaceCwd);
    const isHoverDrop = hoverDropId === conv.conversationId;
    const isKbd = activeId === conv.conversationId;
    const isOwner = Boolean(ownerId) && conv.conversationId === ownerId;
    const canHideRow = allowLocalHide && !isCurrent && !conv.boundBoardId;
    return (
      <div
        key={conv.conversationId}
        class={`agy-bind-row-wrap${canHideRow ? " has-hide" : ""}`}
      >
        <button
          type="button"
          data-conv-id={conv.conversationId}
          data-tip={conv.title}
          class={`agy-bind-row${isCurrent ? " is-current" : ""}${boundOther ? " is-other" : ""}${isHoverDrop ? " is-drop-hover" : ""}${isKbd ? " is-kbd-active" : ""}`}
          onMouseMove={() => {
            if (activeId !== conv.conversationId) setActiveId(conv.conversationId);
          }}
          onFocus={() => setActiveId(conv.conversationId)}
          onClick={() => bindConversation(conv)}
          onDragOver={(e) => {
            e.preventDefault();
            e.stopPropagation();
            if (e.dataTransfer) e.dataTransfer.dropEffect = "link";
            if (hoverDropId !== conv.conversationId) {
              setHoverDropId(conv.conversationId);
            }
          }}
          onDragLeave={() => {
            if (hoverDropId === conv.conversationId) setHoverDropId(null);
          }}
          onDrop={(e) => {
            e.preventDefault();
            e.stopPropagation();
            setHoverDropId(null);
            bindConversation(conv);
          }}
        >
          <span class={`agy-bind-dot${isActive ? " is-active" : ""}`} aria-hidden="true" />
          <div class="agy-bind-row-body">
            <div class="agy-bind-row-top">
              {conv.pinned ? <PinIcon size={10} className="agy-bind-pin" /> : null}
              <span class="agy-bind-row-title">{conv.title}</span>
              {isOwner ? <span class="agy-bind-owner-tag">This chat</span> : null}
              {conv.augmented ? <span class="agy-bind-local-pill">local</span> : null}
              {isCurrent ? (
                <CheckIcon size={12} className="agy-bind-check" />
              ) : boundOther ? (
                <span class="agy-bind-bound-pill">{conv.boundBoardTitle || "bound"}</span>
              ) : null}
            </div>
            <div class="agy-bind-row-meta">
              {wsName ? <span>{wsName}</span> : null}
              {conv.nativeSubagentCount > 0 ? <span>{conv.nativeSubagentCount} native</span> : null}
              {conv.updatedAt > 0 ? <span>{formatAge(conv.updatedAt, now)}</span> : null}
            </div>
          </div>
        </button>
        {canHideRow ? (
          <button
            type="button"
            class="agy-bind-hide-btn"
            data-tip="Hide locally (restores on next live sync or via Hidden)"
            aria-label={`Hide ${conv.title} locally`}
            onClick={(e) => {
              e.stopPropagation();
              void onHideConversation?.(conv.conversationId);
            }}
          >
            <CloseIcon size={10} />
          </button>
        ) : null}
      </div>
    );
  };

  const refreshLabel =
    refreshPhase === "spinning"
      ? "Refreshing AGY conversations…"
      : refreshPhase === "done"
        ? "Refreshed"
        : refreshPhase === "error"
          ? "Refresh failed — click to retry"
          : "Refresh AGY conversations";

  const statusText = syncWaiting
    ? "Waiting for agent…"
    : syncPhase === "done"
      ? "Synced"
      : syncUi.label;

  return (
    <div
      ref={rootRef}
      class={`agy-bind-pop is-align-${align} is-dir-${direction}${dropMode ? " is-drop-mode" : ""}`}
      style={dropMode ? undefined : (fixedStyle ?? { visibility: "hidden" })}
      role="dialog"
      aria-label={title}
      tabIndex={-1}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={onRootKeyDown}
      onMouseOver={onTipOver}
      onMouseLeave={clearTip}
      onMouseDown={() => {
        if (tip || tipTimerRef.current !== null) clearTip();
      }}
    >
      <div class="agy-bind-pop-header">
        <AntigravityHubIcon size={13} />
        <span class="agy-bind-pop-title">{title}</span>
        {onRefresh ? (
          <button
            type="button"
            class={`agy-bind-refresh-btn is-${refreshPhase}`}
            data-tip={refreshLabel}
            aria-label="Refresh live AGY conversations"
            aria-busy={refreshPhase === "spinning"}
            disabled={refreshPhase === "spinning"}
            onClick={() => void runRefresh(() => onRefresh())}
          >
            <RefreshGlyph phase={refreshPhase} size={11} />
          </button>
        ) : null}
        {currentBoundConversationId && onUnbind && !currentBoundStale ? (
          <button
            type="button"
            class="agy-bind-unbind-btn"
            data-tip="Unbind from current AGY conversation"
            onClick={() => {
              onUnbind();
              onClose();
            }}
          >
            <DynamicLinkIcon linked={false} size={11} />
            <span>Unbind</span>
          </button>
        ) : null}
      </div>

      {currentBoundConversationId && currentBoundStale ? (
        <div
          class={`agy-bind-stale-banner${currentBoundState === "deleted" ? " is-deleted" : ""}`}
          role="status"
        >
          <span class="agy-bind-stale-text">
            {currentBoundState === "deleted"
              ? "Bound conversation was deleted in AGY. Board nodes are preserved."
              : "Bound conversation is archived in AGY. Board nodes are preserved."}
          </span>
          {onUnbind ? (
            <button
              type="button"
              class="agy-bind-stale-btn"
              onClick={() => {
                onUnbind();
                onClose();
              }}
            >
              Unbind
            </button>
          ) : null}
        </div>
      ) : null}

      {showSearch ? (
        <div class="agy-bind-search">
          <SearchIcon size={12} />
          <input
            ref={searchRef}
            type="text"
            value={query}
            placeholder="Filter conversations…"
            aria-label="Filter conversations"
            onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
          />
        </div>
      ) : null}

      <div class="agy-bind-list" role="list">
        {visibleRows.length === 0 && groups.length === 0 ? (
          <div class="agy-bind-empty">
            {showSearch && query.trim()
              ? "No matching AGY conversations."
              : "No active unarchived AGY conversations."}
          </div>
        ) : (
          groups.map((g) => {
            const collapsed = Boolean(
              g.collapsible && !olderOpen && !(showSearch && query.trim()) && !onlyOlderGroup,
            );
            return (
              <div key={g.key} class={`agy-bind-group is-${g.key}`} role="group" aria-label={g.label}>
                {showHeaders ? (
                  g.collapsible ? (
                    <button
                      type="button"
                      class="agy-bind-group-head is-toggle"
                      aria-expanded={!collapsed}
                      onClick={() => setOlderOpen((v) => !v)}
                    >
                      <ChevronIcon size={10} direction={collapsed ? "right" : "down"} />
                      <span>{g.label}</span>
                    </button>
                  ) : (
                    <div class="agy-bind-group-head">
                      <span>{g.label}</span>
                    </div>
                  )
                ) : null}
                {collapsed ? null : g.rows.map(renderRow)}
              </div>
            );
          })
        )}
      </div>

      {!dropMode ? (
        <div class={`agy-bind-footer is-${syncPhase === "done" ? "live" : syncUi.tone}`}>
          <div class="agy-bind-footer-status">
            <span
              class={`agy-bind-sync-dot is-${syncPhase === "done" ? "live" : syncUi.tone}`}
              aria-hidden="true"
            />
            <span
              class="agy-bind-sync-label"
              aria-live="polite"
              data-tip={syncUi.tooltip}
            >
              {syncNote ?? statusText}
            </span>
            <button
              type="button"
              class={`agy-bind-footer-more${menuOpen ? " is-open" : ""}`}
              aria-label="More sync options"
              aria-haspopup="menu"
              aria-expanded={menuOpen}
              onClick={() => setMenuOpen((v) => !v)}
            >
              ⋯
            </button>
          </div>
          {(hiddenCount > 0 && onRestoreHidden) || showSyncAction ? (
            <div class="agy-bind-footer-actions">
              {hiddenCount > 0 && onRestoreHidden ? (
                <button
                  type="button"
                  class="agy-bind-footer-btn"
                  data-tip="Restore hidden conversations"
                  onClick={() => void onRestoreHidden()}
                >
                  Hidden {hiddenCount}
                </button>
              ) : null}
              {!showSyncAction ? null : canAgentSync ? (
                <button
                  type="button"
                  class={`agy-bind-footer-btn is-sync${aged ? " is-primary" : ""}${syncPhase === "done" ? " is-done" : ""}`}
                  data-tip={`Ask the agent to run ${SYNC_CLI_CMD}`}
                  aria-busy={syncWaiting}
                  disabled={syncWaiting}
                  onClick={() => void handleSyncViaAgent()}
                >
                  {syncWaiting ? (
                    <RefreshGlyph phase="spinning" size={9} />
                  ) : syncPhase === "done" ? (
                    <CheckIcon size={9} className="agy-bind-refresh-glyph" />
                  ) : null}
                  <span>{syncWaiting ? "Waiting for agent…" : "Sync via agent"}</span>
                </button>
              ) : (
                <button
                  type="button"
                  class={`agy-bind-footer-btn${aged ? " is-primary" : ""}`}
                  data-tip={`Copy ${SYNC_CLI_CMD} to refresh the baseline snapshot from an AGY shell`}
                  onClick={() => void handleCopyCmd("sync")}
                >
                  {copiedKey === "sync" ? "Copied" : "Copy sync cmd"}
                </button>
              )}
            </div>
          ) : null}
          {menuOpen ? (
            <div class="agy-bind-footer-menu" role="menu">
              {canAgentSync ? (
                <button
                  type="button"
                  role="menuitem"
                  class="agy-bind-menu-item"
                  onClick={() => void handleCopyCmd("sync")}
                >
                  {copiedKey === "sync" ? "Copied" : "Copy sync cmd"}
                </button>
              ) : null}
              <button
                type="button"
                role="menuitem"
                class="agy-bind-menu-item"
                onClick={() => void handleCopyCmd("doctor")}
              >
                {copiedKey === "doctor" ? "Copied" : "Copy doctor cmd"}
              </button>
            </div>
          ) : null}
        </div>
      ) : null}

      {tip ? (
        <div
          class="agy-bind-tip"
          role="tooltip"
          style={{
            ...(tip.top !== undefined ? { top: `${tip.top}px` } : {}),
            ...(tip.bottom !== undefined ? { bottom: `${tip.bottom}px` } : {}),
          }}
        >
          {tip.text}
        </div>
      ) : null}
    </div>
  );
}
