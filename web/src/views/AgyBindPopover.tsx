import type { JSX } from "preact";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  AntigravityHubIcon,
  CheckIcon,
  DynamicLinkIcon,
  PinIcon,
  RefreshIcon,
  SearchIcon,
} from "../icons";
import type { AgyConversationSummary, BoundConversationState } from "../types";

export interface AgyBindPopoverProps {
  conversations: AgyConversationSummary[];
  currentBoundConversationId?: string | null;
  currentBoundStale?: boolean;
  currentBoundState?: BoundConversationState;
  currentBoardId: string;
  title?: string;
  dropMode?: boolean;
  align?: "left" | "right" | "center";
  direction?: "down" | "up";
  onSelectConversation: (conv: AgyConversationSummary) => void;
  onUnbind?: () => void;
  onRefresh?: () => Promise<void> | void;
  onClose: () => void;
}

function folderBasename(cwd: string): string {
  const cleaned = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
  if (!cleaned) return "";
  const idx = cleaned.lastIndexOf("/");
  return idx >= 0 ? cleaned.slice(idx + 1) : cleaned;
}

function formatAge(ts: number): string {
  if (!ts) return "";
  const sec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (sec < 60) return "now";
  const m = Math.floor(sec / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  return `${Math.floor(h / 24)}d`;
}

export function AgyBindPopover({
  conversations,
  currentBoundConversationId,
  currentBoundStale = false,
  currentBoundState = "unknown",
  currentBoardId,
  title = "Bind to AGY Conversation",
  dropMode = false,
  align = "left",
  direction = "down",
  onSelectConversation,
  onUnbind,
  onRefresh,
  onClose,
}: AgyBindPopoverProps): JSX.Element {
  const [query, setQuery] = useState("");
  const [hoverDropId, setHoverDropId] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [fixedStyle, setFixedStyle] = useState<JSX.CSSProperties | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const didAutoRefreshRef = useRef(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const triggerRefresh = useCallback(async () => {
    if (!onRefresh || refreshing) return;
    setRefreshing(true);
    try {
      await onRefresh();
    } finally {
      if (mountedRef.current) {
        setRefreshing(false);
      }
    }
  }, [onRefresh, refreshing]);

  useEffect(() => {
    if (didAutoRefreshRef.current || !onRefresh) return;
    didAutoRefreshRef.current = true;
    void triggerRefresh();
  }, [onRefresh, triggerRefresh]);

  const updatePosition = useCallback(() => {
    if (dropMode) return;
    const pop = rootRef.current;
    const anchor = pop?.parentElement;
    if (!pop || !anchor) return;
    const rect = anchor.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const popWidth = Math.min(284, Math.max(220, vw - 16));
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
        maxHeight: `${Math.max(140, Math.round(spaceAbove))}px`,
      });
    } else {
      setFixedStyle({
        left: `${Math.round(left)}px`,
        top: `${Math.round(rect.bottom + gap)}px`,
        bottom: "auto",
        width: `${Math.round(popWidth)}px`,
        maxHeight: `${Math.max(140, Math.round(spaceBelow))}px`,
      });
    }
  }, [align, direction, dropMode]);

  useLayoutEffect(() => {
    if (dropMode) {
      setFixedStyle(null);
      return;
    }
    updatePosition();
  }, [dropMode, updatePosition, conversations.length, query, currentBoundStale]);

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
        onClose();
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [onClose]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    const list = conversations.filter((c) => {
      if (!q) return true;
      return (
        c.title.toLowerCase().includes(q) ||
        c.conversationId.toLowerCase().includes(q) ||
        c.workspaceCwd.toLowerCase().includes(q) ||
        (c.boundBoardTitle ?? "").toLowerCase().includes(q)
      );
    });
    // Sort: current bound first, then pinned, then active, then most recent.
    return [...list].sort((a, b) => {
      const aCur = a.conversationId === currentBoundConversationId ? 0 : 1;
      const bCur = b.conversationId === currentBoundConversationId ? 0 : 1;
      if (aCur !== bCur) return aCur - bCur;
      const aPin = a.pinned ? 0 : 1;
      const bPin = b.pinned ? 0 : 1;
      if (aPin !== bPin) return aPin - bPin;
      const aAct = a.activeNativeCount > 0 || a.runState === "RUN_STATE_RUNNING" ? 0 : 1;
      const bAct = b.activeNativeCount > 0 || b.runState === "RUN_STATE_RUNNING" ? 0 : 1;
      if (aAct !== bAct) return aAct - bAct;
      return b.updatedAt - a.updatedAt;
    });
  }, [conversations, query, currentBoundConversationId]);

  return (
    <div
      ref={rootRef}
      class={`agy-bind-pop is-align-${align} is-dir-${direction}${dropMode ? " is-drop-mode" : ""}`}
      style={dropMode ? undefined : (fixedStyle ?? { visibility: "hidden" })}
      role="dialog"
      aria-label={title}
      onClick={(e) => e.stopPropagation()}
    >
      <div class="agy-bind-pop-header">
        <AntigravityHubIcon size={13} />
        <span class="agy-bind-pop-title">{title}</span>
        {onRefresh ? (
          <button
            type="button"
            class={`agy-bind-refresh-btn${refreshing ? " is-spinning" : ""}`}
            title="Refresh live AGY conversations"
            aria-label="Refresh live AGY conversations"
            disabled={refreshing}
            onClick={() => void triggerRefresh()}
          >
            <RefreshIcon size={11} />
          </button>
        ) : null}
        {currentBoundConversationId && onUnbind && !currentBoundStale ? (
          <button
            type="button"
            class="agy-bind-unbind-btn"
            title="Unbind from current AGY conversation"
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

      {!dropMode && conversations.length > 5 ? (
        <div class="agy-bind-search">
          <SearchIcon size={12} />
          <input
            type="text"
            value={query}
            placeholder="Filter conversations…"
            onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
          />
        </div>
      ) : null}

      <div class="agy-bind-list">
        {filtered.length === 0 ? (
          <div class="agy-bind-empty">
            {query.trim()
              ? "No matching live AGY conversations."
              : "No active unarchived AGY conversations."}
          </div>
        ) : (
          filtered.map((conv) => {
            const isCurrent = conv.conversationId === currentBoundConversationId;
            const boundOther =
              Boolean(conv.boundBoardId) && conv.boundBoardId !== currentBoardId;
            const isActive =
              conv.activeNativeCount > 0 || conv.runState === "RUN_STATE_RUNNING";
            const wsName = folderBasename(conv.workspaceCwd);
            const isHoverDrop = hoverDropId === conv.conversationId;
            return (
              <button
                key={conv.conversationId}
                type="button"
                class={`agy-bind-row${isCurrent ? " is-current" : ""}${boundOther ? " is-other" : ""}${isHoverDrop ? " is-drop-hover" : ""}`}
                onClick={() => {
                  onSelectConversation(conv);
                  onClose();
                }}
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
                  onSelectConversation(conv);
                  onClose();
                }}
              >
                <span class={`agy-bind-dot${isActive ? " is-active" : ""}`} />
                <div class="agy-bind-row-body">
                  <div class="agy-bind-row-top">
                    {conv.pinned ? (
                      <PinIcon size={10} className="agy-bind-pin" />
                    ) : null}
                    <span class="agy-bind-row-title">{conv.title}</span>
                    {isCurrent ? (
                      <CheckIcon size={12} className="agy-bind-check" />
                    ) : boundOther ? (
                      <span
                        class="agy-bind-bound-pill"
                        title={`Currently bound to ${conv.boundBoardTitle}`}
                      >
                        {conv.boundBoardTitle || "bound"}
                      </span>
                    ) : null}
                  </div>
                  <div class="agy-bind-row-meta">
                    {wsName ? <span>{wsName}</span> : null}
                    {conv.nativeSubagentCount > 0 ? (
                      <span>{conv.nativeSubagentCount} native</span>
                    ) : null}
                    {conv.updatedAt > 0 ? <span>{formatAge(conv.updatedAt)}</span> : null}
                  </div>
                </div>
              </button>
            );
          })
        )}
      </div>
    </div>
  );
}
