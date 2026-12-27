import type { JSX } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { shortModelName } from "../bridge";
import {
  AntigravityHubIcon,
  BrandIcon,
  ChevronIcon,
  CloseIcon,
  DirectHubIcon,
  GridOverviewIcon,
  HistoryIcon,
  PencilIcon,
  PlusIcon,
  StatusLed,
  TrashIcon,
  statusOpticColor,
} from "../icons";
import { clockNow, isActiveStatus } from "../store/board";
import type { BoardListEntry, BoardNodePreview } from "../types";
import { BoardStatusCapsule } from "./OverviewView";

export interface GlobalBoardsViewProps {
  boards: BoardListEntry[];
  currentBoardId: string;
  onSelectBoard: (boardId: string) => void;
  onOpenNode: (boardId: string, nodeId: string) => void;
  onCreateBoard: () => void;
  onRenameBoard: (boardId: string, title: string) => void;
  onDeleteBoard: (boardId: string) => void;
  onPruneEmptyBoards: () => void;
  onOpenHistory: () => void;
  onCloseGlobal?: () => void;
  onMoveNode: (
    srcBoardId: string,
    nodeId: string,
    targetBoardId: string,
    targetParent?: "agy" | "direct",
  ) => void;
  onForkNode: (
    srcBoardId: string,
    nodeId: string,
    targetBoardId: string,
    targetParent?: "agy" | "direct",
  ) => void;
}

interface DragPayload {
  srcBoardId: string;
  nodeId: string;
  handle: string;
}

interface DropTargetState {
  boardId: string;
  parent: "agy" | "direct" | null;
}

type PageSlot =
  | { kind: "board"; board: BoardListEntry }
  | { kind: "deck"; boards: BoardListEntry[] }
  | { kind: "new" };

const BOARD_ORDER_KEY = "pi-slice-board-order";
const MINI_HUB_SIZE = 32;
const MINI_HUB_X = 2;
const MINI_ROW_H = 44;
const MINI_ROW_GAP = 6;
const MINI_PILL_X = 56;

function readSavedOrder(): string[] {
  try {
    const raw = window.localStorage.getItem(BOARD_ORDER_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((x): x is string => typeof x === "string")
      : [];
  } catch {
    return [];
  }
}

function writeSavedOrder(ids: string[]): void {
  try {
    window.localStorage.setItem(BOARD_ORDER_KEY, JSON.stringify(ids));
  } catch {
    // Sandboxed iframe may disable localStorage
  }
}

function folderLabel(cwd: string): string {
  const parts = cwd.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? "";
}

function formatRelativeTime(ts: number, now: number): string {
  if (!ts) return "";
  const diffSec = Math.max(0, Math.floor((now - ts) / 1000));
  if (diffSec < 45) return "just now";
  const m = Math.floor(diffSec / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  return `${Math.floor(h / 24)}d ago`;
}

function formatDurationCompact(sec: number): string {
  const s = Math.max(0, Math.floor(sec));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) {
    const rem = s % 60;
    return rem > 0 ? `${m}m ${rem}s` : `${m}m`;
  }
  const h = Math.floor(m / 60);
  return `${h}h ${m % 60}m`;
}

function compactNodeTail(node: BoardNodePreview): { text: string | null; cls: string } {
  const active = isActiveStatus(node.status);
  if (active) {
    const hasTps = node.decodeTps != null && node.decodeTps > 0;
    const hasCtx = node.contextPct != null && Number.isFinite(node.contextPct);
    if (node.status === "spawning") return { text: "Starting…", cls: "is-live" };
    if (node.status === "compacting") return { text: "Compacting…", cls: "is-live" };
    if (node.activityKind === "streaming") {
      return {
        text: hasTps ? `Responding · ${Math.round(node.decodeTps!)} tok/s` : "Responding…",
        cls: "is-live",
      };
    }
    if (node.activityKind === "bash") return { text: "Running shell…", cls: "is-live" };
    if (node.activityKind === "peer") return { text: "Syncing peer…", cls: "is-live" };
    if (node.activityKind === "tool") {
      const cleaned = (node.activitySummary || "")
        .replace(/`/g, "")
        .replace(/^calling\s+/i, "")
        .replace(/\s+/g, " ")
        .trim();
      const short = cleaned
        ? cleaned.length > 22
          ? `${cleaned.slice(0, 21)}…`
          : cleaned
        : "Running tool…";
      return { text: short, cls: "is-live" };
    }
    return {
      text: hasCtx ? `Thinking · ${Math.round(node.contextPct!)}% ctx` : "Thinking…",
      cls: "is-live",
    };
  }
  if (node.status === "error") return { text: "Error", cls: "is-err" };
  if (node.status === "aborted") return { text: "Aborted", cls: "is-warn" };
  if (node.contextPct != null && Number.isFinite(node.contextPct)) {
    return { text: `${Math.round(node.contextPct)}% ctx`, cls: "" };
  }
  return { text: null, cls: "" };
}

function groupBoardNodes(nodes: BoardNodePreview[]): {
  agy: BoardNodePreview[];
  direct: BoardNodePreview[];
} {
  const byId = new Map<string, BoardNodePreview>();
  for (const n of nodes) byId.set(n.nodeId, n);

  const agy: BoardNodePreview[] = [];
  const direct: BoardNodePreview[] = [];
  for (const n of nodes) {
    let root: BoardNodePreview = n;
    let guard = 0;
    while (root.parent.kind === "node" && guard < 8) {
      const p = byId.get(root.parent.id);
      if (!p) break;
      root = p;
      guard += 1;
    }
    if (root.parent.kind === "direct") {
      direct.push(n);
    } else {
      agy.push(n);
    }
  }
  return { agy, direct };
}

function buildPages(ordered: BoardListEntry[]): PageSlot[][] {
  if (ordered.length <= 3) {
    return [[...ordered.map((board): PageSlot => ({ kind: "board", board })), { kind: "new" }]];
  }
  if (ordered.length === 4) {
    return [ordered.map((board): PageSlot => ({ kind: "board", board }))];
  }
  // Hybrid stacked horizontal pagination:
  // Page 0 = [b0, b1, b2, deck(b3..)], Page 1..k = b3.. chunked by 4
  const overflow = ordered.slice(3);
  const pages: PageSlot[][] = [
    [
      { kind: "board", board: ordered[0] },
      { kind: "board", board: ordered[1] },
      { kind: "board", board: ordered[2] },
      { kind: "deck", boards: overflow },
    ],
  ];
  for (let i = 0; i < overflow.length; i += 4) {
    pages.push(
      overflow.slice(i, i + 4).map((board): PageSlot => ({ kind: "board", board })),
    );
  }
  return pages;
}

function MiniGroup({
  kind,
  boardId,
  nodes,
  now,
  draggingNodeId,
  isDropHighlight,
  altPressed,
  onOpenNode,
  onStartDrag,
  onEndDrag,
  onBranchDragOver,
  onBranchDrop,
}: {
  kind: "agy" | "direct";
  boardId: string;
  nodes: BoardNodePreview[];
  now: number;
  draggingNodeId: string | null;
  isDropHighlight: boolean;
  altPressed: boolean;
  onOpenNode: (boardId: string, nodeId: string) => void;
  onStartDrag: (payload: DragPayload, e: DragEvent) => void;
  onEndDrag: () => void;
  onBranchDragOver: (e: DragEvent) => void;
  onBranchDrop: (e: DragEvent) => void;
}): JSX.Element {
  const slotCount = nodes.length;
  const totalH = Math.max(
    MINI_HUB_SIZE,
    slotCount * MINI_ROW_H + Math.max(0, slotCount - 1) * MINI_ROW_GAP,
  );
  const hubY = (totalH - MINI_HUB_SIZE) / 2;
  const hubRightX = MINI_HUB_X + MINI_HUB_SIZE;
  const hubMidY = hubY + MINI_HUB_SIZE / 2;

  const hasActive = nodes.some((n) => isActiveStatus(n.status));
  const hasStreaming = nodes.some(
    (n) => n.status === "running" && n.activityKind === "streaming",
  );

  return (
    <div
      class={`gb-mini-group${isDropHighlight ? (altPressed ? " is-branch-fork" : " is-branch-move") : ""}`}
      style={{ height: `${totalH}px` }}
      onDragOver={onBranchDragOver}
      onDrop={onBranchDrop}
    >
      <svg
        class="gb-mini-svg"
        width={MINI_PILL_X}
        height={totalH}
        viewBox={`0 0 ${MINI_PILL_X} ${totalH}`}
        aria-hidden="true"
      >
        {nodes.map((n, idx) => {
          const ty = idx * (MINI_ROW_H + MINI_ROW_GAP) + MINI_ROW_H / 2;
          const dx = (MINI_PILL_X - hubRightX) * 0.55;
          const d = `M ${hubRightX} ${hubMidY.toFixed(1)} C ${(hubRightX + dx).toFixed(1)} ${hubMidY.toFixed(1)}, ${(MINI_PILL_X - dx).toFixed(1)} ${ty.toFixed(1)}, ${MINI_PILL_X} ${ty.toFixed(1)}`;
          const isAct = isActiveStatus(n.status);
          const color = statusOpticColor(n.status, n.activityKind);
          return (
            <path
              key={n.nodeId}
              d={d}
              class={`gb-mini-edge${isAct ? " is-active" : ""}`}
              style={isAct ? ({ stroke: color } as JSX.CSSProperties) : undefined}
            />
          );
        })}
      </svg>

      <div
        class={`gb-mini-hub is-${kind}${hasActive ? " is-active" : ""}${hasStreaming ? " is-streaming" : ""}`}
        style={{ left: `${MINI_HUB_X}px`, top: `${hubY}px` }}
        title={kind === "agy" ? "AGY" : "Pi"}
        aria-label={kind === "agy" ? "AGY" : "Pi"}
      >
        <span class="gb-mini-hub-halo" aria-hidden="true" />
        {hasActive ? <span class="gb-mini-hub-wave" aria-hidden="true" /> : null}
        <span class="gb-mini-hub-core" aria-hidden="true" />
        <span class="gb-mini-hub-rim" aria-hidden="true" />
        <span class="gb-mini-hub-icon">
          {kind === "agy" ? (
            <AntigravityHubIcon size={18} />
          ) : (
            <DirectHubIcon size={18} />
          )}
        </span>
      </div>

      <div class="gb-mini-list" style={{ left: `${MINI_PILL_X}px` }}>
        {nodes.map((node) => {
          const act = isActiveStatus(node.status);
          const isDragging = draggingNodeId === node.nodeId;
          const modelLabel = shortModelName(node.model);
          const thinkingTag =
            node.thinking && node.thinking !== "off" ? node.thinking : null;
          const modeLabel = node.mode === "write" ? "Write" : "Read Only";
          const timeLabel = act
            ? formatDurationCompact((now - (node.startedAt ?? node.updatedAt)) / 1000)
            : formatRelativeTime(node.updatedAt, now);
          const tail = compactNodeTail(node);
          const optic = statusOpticColor(node.status, node.activityKind);
          return (
            <button
              key={node.nodeId}
              type="button"
              draggable={true}
              class={`gb-node-card${act ? " is-active" : ""}${isDragging ? " is-dragging" : ""}`}
              style={
                {
                  height: `${MINI_ROW_H}px`,
                  "--gb-optic": optic,
                } as JSX.CSSProperties
              }
              title={`@${node.handle} · ${modelLabel}${thinkingTag ? `:${thinkingTag}` : ""} — click to open, drag to move (⌥ Option to fork)`}
              onDragStart={(e) => {
                e.stopPropagation();
                onStartDrag(
                  { srcBoardId: boardId, nodeId: node.nodeId, handle: node.handle },
                  e,
                );
              }}
              onDragEnd={(e) => {
                e.stopPropagation();
                onEndDrag();
              }}
              onClick={(e) => {
                e.stopPropagation();
                onOpenNode(boardId, node.nodeId);
              }}
            >
              <BrandIcon brand={node.brand} size={17} className="gb-node-icon" />
              <div class="gb-node-body">
                <div class="gb-node-top">
                  <span class="gb-node-handle">@{node.handle}</span>
                  <span class={`gb-node-mode${node.mode === "write" ? " is-write" : ""}`}>
                    {modeLabel}
                  </span>
                  <span class="gb-node-spacer" />
                  <span class="gb-node-time">{timeLabel}</span>
                  <StatusLed
                    status={node.status}
                    activityKind={node.activityKind}
                    size="sm"
                  />
                </div>
                <div class="gb-node-meta">
                  <span class="gb-node-model">{modelLabel}</span>
                  {thinkingTag ? <span class="gb-node-sep">· {thinkingTag}</span> : null}
                  {tail.text ? (
                    <span class={`gb-node-tail${tail.cls ? ` ${tail.cls}` : ""}`}>
                      · {tail.text}
                    </span>
                  ) : null}
                </div>
              </div>
            </button>
          );
        })}
      </div>
    </div>
  );
}

export function GlobalBoardsView({
  boards,
  currentBoardId,
  onSelectBoard,
  onOpenNode,
  onCreateBoard,
  onRenameBoard,
  onDeleteBoard,
  onPruneEmptyBoards,
  onOpenHistory,
  onCloseGlobal,
  onMoveNode,
  onForkNode,
}: GlobalBoardsViewProps): JSX.Element {
  const now = clockNow.value;
  const [boardOrder, setBoardOrder] = useState<string[]>(() => readSavedOrder());
  const [activePage, setActivePage] = useState(0);
  const [hoverBoardId, setHoverBoardId] = useState<string | null>(null);

  const [drag, setDrag] = useState<DragPayload | null>(null);
  const [dragBoardId, setDragBoardId] = useState<string | null>(null);
  const [reorderTargetId, setReorderTargetId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<DropTargetState | null>(null);
  const [altPressed, setAltPressed] = useState(false);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const viewportRef = useRef<HTMLDivElement>(null);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const edgeFlipTimerRef = useRef<number | null>(null);
  const deckFlipTimerRef = useRef<number | null>(null);

  const orderedBoards = useMemo(() => {
    if (boardOrder.length === 0) return boards;
    const rank = new Map<string, number>();
    boardOrder.forEach((id, idx) => rank.set(id, idx));
    return [...boards].sort((a, b) => {
      const ra = rank.get(a.boardId);
      const rb = rank.get(b.boardId);
      if (ra !== undefined && rb !== undefined) return ra - rb;
      if (ra !== undefined) return -1;
      if (rb !== undefined) return 1;
      return 0;
    });
  }, [boards, boardOrder]);

  const pages = useMemo(() => buildPages(orderedBoards), [orderedBoards]);

  useEffect(() => {
    if (activePage >= pages.length) {
      setActivePage(Math.max(0, pages.length - 1));
    }
  }, [pages.length, activePage]);

  useEffect(() => {
    if (renamingId && renameInputRef.current) {
      renameInputRef.current.focus();
      renameInputRef.current.select();
    }
  }, [renamingId]);

  const goToPage = (index: number) => {
    const clamped = Math.max(0, Math.min(pages.length - 1, index));
    setActivePage(clamped);
    const vp = viewportRef.current;
    if (vp) {
      vp.scrollTo({ left: clamped * vp.clientWidth, behavior: "smooth" });
    }
  };

  // Keyboard shortcuts: ←/→ paginate, Esc returns to current board
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229 || renamingId) return;
      if (e.key === "Escape") {
        if (confirmDeleteId) {
          setConfirmDeleteId(null);
        } else {
          onCloseGlobal?.();
        }
        return;
      }
      if (pages.length > 1 && e.key === "ArrowLeft") {
        e.preventDefault();
        goToPage(activePage - 1);
      } else if (pages.length > 1 && e.key === "ArrowRight") {
        e.preventDefault();
        goToPage(activePage + 1);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [activePage, pages.length, renamingId, confirmDeleteId, onCloseGlobal]);

  useEffect(() => {
    if (!drag) {
      setAltPressed(false);
      setHoverBoardId(null);
      if (edgeFlipTimerRef.current !== null) {
        window.clearTimeout(edgeFlipTimerRef.current);
        edgeFlipTimerRef.current = null;
      }
      if (deckFlipTimerRef.current !== null) {
        window.clearTimeout(deckFlipTimerRef.current);
        deckFlipTimerRef.current = null;
      }
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Alt") setAltPressed(true);
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.key === "Alt") setAltPressed(false);
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
    };
  }, [drag]);

  useEffect(() => {
    return () => {
      if (edgeFlipTimerRef.current !== null) window.clearTimeout(edgeFlipTimerRef.current);
      if (deckFlipTimerRef.current !== null) window.clearTimeout(deckFlipTimerRef.current);
    };
  }, []);

  const totalActive = boards.reduce((sum, b) => sum + b.runningCount, 0);
  const emptyCount = boards.filter((b) => b.nodeCount === 0).length;
  const showInlineNewCard = orderedBoards.length <= 3;

  const commitRename = (boardId: string) => {
    const cleaned = renameDraft.trim();
    setRenamingId(null);
    if (cleaned.length > 0) {
      onRenameBoard(boardId, cleaned);
    }
  };

  const handleStartDrag = (payload: DragPayload, e: DragEvent) => {
    setConfirmDeleteId(null);
    setRenamingId(null);
    setDragBoardId(null);
    setReorderTargetId(null);
    setAltPressed(e.altKey);
    setDrag(payload);
    if (e.dataTransfer) {
      e.dataTransfer.effectAllowed = "copyMove";
      e.dataTransfer.setData("text/plain", `${payload.srcBoardId}:${payload.nodeId}`);
    }
  };

  const handleEndDrag = () => {
    setDrag(null);
    setDropTarget(null);
    setHoverBoardId(null);
    setAltPressed(false);
    if (edgeFlipTimerRef.current !== null) {
      window.clearTimeout(edgeFlipTimerRef.current);
      edgeFlipTimerRef.current = null;
    }
    if (deckFlipTimerRef.current !== null) {
      window.clearTimeout(deckFlipTimerRef.current);
      deckFlipTimerRef.current = null;
    }
  };

  const handleBoardDragStart = (boardId: string, e: DragEvent) => {
    if (drag) return;
    setConfirmDeleteId(null);
    setRenamingId(null);
    setDragBoardId(boardId);
    if (e.dataTransfer) {
      e.dataTransfer.effectAllowed = "move";
      e.dataTransfer.setData("application/x-pi-board", boardId);
    }
  };

  const handleBoardDragEnd = () => {
    setDragBoardId(null);
    setReorderTargetId(null);
  };

  const commitBoardReorder = (srcBoardId: string, destBoardId: string) => {
    if (srcBoardId === destBoardId) return;
    const ids = orderedBoards.map((b) => b.boardId);
    const fromIdx = ids.indexOf(srcBoardId);
    const toIdx = ids.indexOf(destBoardId);
    if (fromIdx < 0 || toIdx < 0) return;
    const next = ids.slice();
    const [moved] = next.splice(fromIdx, 1);
    next.splice(toIdx, 0, moved);
    setBoardOrder(next);
    writeSavedOrder(next);
  };

  const canDropNode = (
    targetBoardId: string,
    targetParent: "agy" | "direct" | null,
    isFork: boolean,
  ): boolean => {
    if (!drag) return false;
    if (targetBoardId === "__new__") return true;
    if (targetBoardId === drag.srcBoardId) {
      return isFork || targetParent !== null;
    }
    return true;
  };

  const executeNodeDrop = (
    targetBoardId: string,
    targetParent: "agy" | "direct" | null,
    e: DragEvent,
  ) => {
    e.preventDefault();
    e.stopPropagation();
    if (!drag) return;
    const isFork = e.altKey || altPressed;
    const payload = drag;
    handleEndDrag();
    if (!canDropNode(targetBoardId, targetParent, isFork)) return;
    if (isFork) {
      onForkNode(payload.srcBoardId, payload.nodeId, targetBoardId, targetParent ?? undefined);
    } else {
      onMoveNode(payload.srcBoardId, payload.nodeId, targetBoardId, targetParent ?? undefined);
    }
  };

  const scheduleEdgeFlip = (dir: -1 | 1) => {
    if (edgeFlipTimerRef.current !== null) return;
    edgeFlipTimerRef.current = window.setTimeout(() => {
      edgeFlipTimerRef.current = null;
      goToPage(activePage + dir);
    }, 450);
  };

  const cancelEdgeFlip = () => {
    if (edgeFlipTimerRef.current !== null) {
      window.clearTimeout(edgeFlipTimerRef.current);
      edgeFlipTimerRef.current = null;
    }
  };

  const handleViewportScroll = () => {
    const vp = viewportRef.current;
    if (!vp || vp.clientWidth <= 0) return;
    const idx = Math.round(vp.scrollLeft / vp.clientWidth);
    if (idx !== activePage && idx >= 0 && idx < pages.length) {
      setActivePage(idx);
    }
  };

  const renderBoardCard = (board: BoardListEntry) => {
    const isCurrent = board.boardId === currentBoardId;
    const isRenaming = renamingId === board.boardId;
    const isConfirming = confirmDeleteId === board.boardId;
    const isBoardDragging = dragBoardId === board.boardId;
    const isReorderOver = reorderTargetId === board.boardId && dragBoardId !== null;
    const isCardHoveredByDrag = Boolean(drag && hoverBoardId === board.boardId);
    const isNeutralDrop =
      dropTarget?.boardId === board.boardId &&
      dropTarget.parent === null &&
      canDropNode(board.boardId, null, altPressed);
    const nodes = board.nodes ?? [];
    const { agy, direct } = groupBoardNodes(nodes);
    const folder = folderLabel(board.workspaceCwd);
    const showFolder =
      folder.length > 0 && folder.toLowerCase() !== board.title.trim().toLowerCase();
    const updatedLabel = formatRelativeTime(board.updatedAt, now);

    return (
      <div
        key={board.boardId}
        draggable={!isRenaming && !isConfirming}
        class={`gb-card${isCurrent ? " is-current" : ""}${isBoardDragging ? " is-board-dragging" : ""}${isReorderOver ? " is-reorder-target" : ""}${isNeutralDrop ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
        onClick={() => {
          if (!isRenaming && !isConfirming) {
            onSelectBoard(board.boardId);
          }
        }}
        onDragStart={(e) => handleBoardDragStart(board.boardId, e)}
        onDragEnd={handleBoardDragEnd}
        onDragOver={(e) => {
          if (drag) {
            if (e.altKey !== altPressed) setAltPressed(e.altKey);
            e.preventDefault();
            if (hoverBoardId !== board.boardId) setHoverBoardId(board.boardId);
            if (!dropTarget || dropTarget.boardId !== board.boardId) {
              setDropTarget({ boardId: board.boardId, parent: null });
            }
            return;
          }
          if (dragBoardId && board.boardId !== dragBoardId) {
            e.preventDefault();
            if (e.dataTransfer) e.dataTransfer.dropEffect = "move";
            if (reorderTargetId !== board.boardId) setReorderTargetId(board.boardId);
          }
        }}
        onDragLeave={(e) => {
          const related = e.relatedTarget as Node | null;
          if (related && (e.currentTarget as HTMLElement).contains(related)) return;
          if (dropTarget?.boardId === board.boardId) setDropTarget(null);
          if (hoverBoardId === board.boardId) setHoverBoardId(null);
          if (reorderTargetId === board.boardId) setReorderTargetId(null);
        }}
        onDrop={(e) => {
          if (drag) {
            executeNodeDrop(board.boardId, null, e);
            return;
          }
          if (dragBoardId) {
            e.preventDefault();
            const src = dragBoardId;
            handleBoardDragEnd();
            commitBoardReorder(src, board.boardId);
          }
        }}
      >
        <div class="gb-card-header">
          <div class="gb-card-title-wrap">
            {isRenaming ? (
              <input
                ref={renameInputRef}
                type="text"
                class="gb-rename-input"
                value={renameDraft}
                aria-label="Rename board"
                onClick={(e) => e.stopPropagation()}
                onInput={(e) => setRenameDraft((e.target as HTMLInputElement).value)}
                onBlur={() => commitRename(board.boardId)}
                onKeyDown={(e) => {
                  if (e.isComposing || e.keyCode === 229) return;
                  if (e.key === "Enter") {
                    e.preventDefault();
                    commitRename(board.boardId);
                  } else if (e.key === "Escape") {
                    e.preventDefault();
                    setRenamingId(null);
                  }
                }}
              />
            ) : (
              <>
                <span class="gb-card-title">{board.title}</span>
                {updatedLabel ? (
                  <span class="gb-card-updated">{updatedLabel}</span>
                ) : null}
              </>
            )}
          </div>

          <div
            class={`gb-card-right-slot${isConfirming ? " is-confirming" : ""}`}
            onClick={(e) => e.stopPropagation()}
          >
            {isConfirming ? (
              <div class="pi-del-confirm-icons">
                <button
                  type="button"
                  class="pi-del-cancel-btn"
                  title="Cancel"
                  aria-label="Cancel delete"
                  onClick={() => setConfirmDeleteId(null)}
                >
                  <CloseIcon size={13} />
                </button>
                <button
                  type="button"
                  class="pi-del-confirm-pill"
                  title="Confirm delete board"
                  aria-label={`Confirm delete ${board.title}`}
                  onClick={() => {
                    setConfirmDeleteId(null);
                    onDeleteBoard(board.boardId);
                  }}
                >
                  Confirm
                </button>
              </div>
            ) : (
              <>
                <div class="gb-card-status">
                  {nodes.length > 0 ? (
                    <BoardStatusCapsule
                      items={nodes.map((n) => ({
                        status: n.status,
                        activityKind: n.activityKind,
                      }))}
                      compact={true}
                    />
                  ) : (
                    <span class="gb-card-empty-badge">Empty</span>
                  )}
                </div>
                <div class="gb-card-actions">
                  <button
                    type="button"
                    class="gb-card-act-btn"
                    title="Rename board"
                    aria-label={`Rename ${board.title}`}
                    onClick={() => {
                      setConfirmDeleteId(null);
                      setRenameDraft(board.title);
                      setRenamingId(board.boardId);
                    }}
                  >
                    <PencilIcon size={13} />
                  </button>
                  <button
                    type="button"
                    class="gb-card-act-btn is-del"
                    title="Delete board"
                    aria-label={`Delete ${board.title}`}
                    onClick={() => {
                      setRenamingId(null);
                      setConfirmDeleteId(board.boardId);
                    }}
                  >
                    <TrashIcon size={13} />
                  </button>
                </div>
              </>
            )}
          </div>
        </div>

        {showFolder ? <div class="gb-card-folder">{folder}</div> : null}

        <div class="gb-mini-topo">
          {agy.length === 0 && direct.length === 0 ? (
            <div class="gb-empty-board">
              {drag ? "Drop to assign hub below" : "No agents yet"}
            </div>
          ) : (
            <>
              {agy.length > 0 ? (
                <MiniGroup
                  kind="agy"
                  boardId={board.boardId}
                  nodes={agy}
                  now={now}
                  draggingNodeId={drag?.nodeId ?? null}
                  isDropHighlight={
                    dropTarget?.boardId === board.boardId && dropTarget.parent === "agy"
                  }
                  altPressed={altPressed}
                  onOpenNode={onOpenNode}
                  onStartDrag={handleStartDrag}
                  onEndDrag={handleEndDrag}
                  onBranchDragOver={(e) => {
                    if (!drag) return;
                    e.preventDefault();
                    e.stopPropagation();
                    if (e.altKey !== altPressed) setAltPressed(e.altKey);
                    if (hoverBoardId !== board.boardId) setHoverBoardId(board.boardId);
                    if (
                      dropTarget?.boardId !== board.boardId ||
                      dropTarget.parent !== "agy"
                    ) {
                      setDropTarget({ boardId: board.boardId, parent: "agy" });
                    }
                  }}
                  onBranchDrop={(e) => executeNodeDrop(board.boardId, "agy", e)}
                />
              ) : null}
              {direct.length > 0 ? (
                <MiniGroup
                  kind="direct"
                  boardId={board.boardId}
                  nodes={direct}
                  now={now}
                  draggingNodeId={drag?.nodeId ?? null}
                  isDropHighlight={
                    dropTarget?.boardId === board.boardId && dropTarget.parent === "direct"
                  }
                  altPressed={altPressed}
                  onOpenNode={onOpenNode}
                  onStartDrag={handleStartDrag}
                  onEndDrag={handleEndDrag}
                  onBranchDragOver={(e) => {
                    if (!drag) return;
                    e.preventDefault();
                    e.stopPropagation();
                    if (e.altKey !== altPressed) setAltPressed(e.altKey);
                    if (hoverBoardId !== board.boardId) setHoverBoardId(board.boardId);
                    if (
                      dropTarget?.boardId !== board.boardId ||
                      dropTarget.parent !== "direct"
                    ) {
                      setDropTarget({ boardId: board.boardId, parent: "direct" });
                    }
                  }}
                  onBranchDrop={(e) => executeNodeDrop(board.boardId, "direct", e)}
                />
              ) : null}
            </>
          )}
        </div>

        {/* Bottom split dock: explicitly pick AGY or Pi on any board (including empty & same-board reparenting) */}
        {isCardHoveredByDrag && drag ? (
          <div class="gb-parent-dock" onClick={(e) => e.stopPropagation()}>
            <div
              class={`gb-parent-slot${dropTarget?.boardId === board.boardId && dropTarget.parent === "agy" ? (altPressed ? " is-fork" : " is-move") : ""}`}
              onDragOver={(e) => {
                e.preventDefault();
                e.stopPropagation();
                if (e.altKey !== altPressed) setAltPressed(e.altKey);
                setDropTarget({ boardId: board.boardId, parent: "agy" });
              }}
              onDrop={(e) => executeNodeDrop(board.boardId, "agy", e)}
            >
              <AntigravityHubIcon size={14} />
              <span>{altPressed ? "Fork" : "Move"} → AGY</span>
            </div>
            <div
              class={`gb-parent-slot${dropTarget?.boardId === board.boardId && dropTarget.parent === "direct" ? (altPressed ? " is-fork" : " is-move") : ""}`}
              onDragOver={(e) => {
                e.preventDefault();
                e.stopPropagation();
                if (e.altKey !== altPressed) setAltPressed(e.altKey);
                setDropTarget({ boardId: board.boardId, parent: "direct" });
              }}
              onDrop={(e) => executeNodeDrop(board.boardId, "direct", e)}
            >
              <DirectHubIcon size={14} />
              <span>{altPressed ? "Fork" : "Move"} → Pi</span>
            </div>
          </div>
        ) : null}
      </div>
    );
  };

  return (
    <div class="gb-view">
      <header class="gb-header">
        <div class="gb-header-left">
          <button
            type="button"
            class="pi-icon-btn gb-home-btn"
            title="Return to current board (Esc)"
            aria-label="Global boards overview"
            onClick={() => onCloseGlobal?.()}
          >
            <GridOverviewIcon size={15} />
          </button>
          <span class="gb-header-count">
            {boards.length} {boards.length === 1 ? "board" : "boards"}
          </span>
          {totalActive > 0 ? (
            <span class="ov-count-pill is-active">
              <span class="pi-led pi-led-sm is-thinking" />
              <span>{totalActive} active</span>
            </span>
          ) : null}
          {drag ? (
            <span class={`gb-drag-mode-pill${altPressed ? " is-fork" : ""}`}>
              {altPressed ? `Fork @${drag.handle}` : `Move @${drag.handle} · ⌥ Fork`}
            </span>
          ) : null}
        </div>

        <div class="gb-header-actions">
          {emptyCount > 0 ? (
            <button
              type="button"
              class="gb-prune-btn"
              title="Delete empty boards"
              onClick={onPruneEmptyBoards}
            >
              Prune empty
            </button>
          ) : null}
          <button
            type="button"
            class="pi-icon-btn"
            title="New board"
            aria-label="Create new board"
            onClick={onCreateBoard}
          >
            <PlusIcon size={16} />
          </button>
          <button
            type="button"
            class="pi-icon-btn"
            title="Session History (⌘K)"
            aria-label="Open Session History"
            onClick={onOpenHistory}
          >
            <HistoryIcon size={16} />
          </button>
        </div>
      </header>

      <div class="gb-stage">
        {drag && pages.length > 1 && activePage > 0 ? (
          <div
            class="gb-edge-sensor is-left"
            onDragOver={(e) => {
              e.preventDefault();
              scheduleEdgeFlip(-1);
            }}
            onDragLeave={cancelEdgeFlip}
          />
        ) : null}
        {drag && pages.length > 1 && activePage < pages.length - 1 ? (
          <div
            class="gb-edge-sensor is-right"
            onDragOver={(e) => {
              e.preventDefault();
              scheduleEdgeFlip(1);
            }}
            onDragLeave={cancelEdgeFlip}
          />
        ) : null}

        <div
          class={`gb-pages-viewport${pages.length > 1 ? " is-paged" : ""}`}
          ref={viewportRef}
          onScroll={handleViewportScroll}
        >
          {pages.map((slots, pageIdx) => (
            <section
              key={`page-${pageIdx}`}
              class="gb-page"
              aria-label={`Boards page ${pageIdx + 1}`}
            >
              <div class="gb-grid">
                {slots.map((slot) => {
                  if (slot.kind === "board") {
                    return renderBoardCard(slot.board);
                  }
                  if (slot.kind === "deck") {
                    const overflowActive = slot.boards.reduce(
                      (s, b) => s + b.runningCount,
                      0,
                    );
                    return (
                      <button
                        key="deck-portal"
                        type="button"
                        class="gb-deck-card"
                        onClick={() => goToPage(1)}
                        onDragOver={(e) => {
                          if (!drag) return;
                          e.preventDefault();
                          if (deckFlipTimerRef.current === null) {
                            deckFlipTimerRef.current = window.setTimeout(() => {
                              deckFlipTimerRef.current = null;
                              goToPage(1);
                            }, 450);
                          }
                        }}
                        onDragLeave={() => {
                          if (deckFlipTimerRef.current !== null) {
                            window.clearTimeout(deckFlipTimerRef.current);
                            deckFlipTimerRef.current = null;
                          }
                        }}
                        aria-label={`Open page 2 with ${slot.boards.length} more boards`}
                      >
                        <div class="gb-deck-thumbs">
                          {slot.boards.slice(0, 4).map((b) => {
                            const previewNodes = (b.nodes ?? []).slice(0, 4);
                            return (
                              <div key={b.boardId} class="gb-deck-thumb">
                                <div class="gb-deck-thumb-head">
                                  <span class="gb-deck-thumb-title">{b.title}</span>
                                  {b.runningCount > 0 ? (
                                    <span class="pi-led pi-led-sm is-thinking" />
                                  ) : null}
                                </div>
                                <div class="gb-deck-thumb-icons">
                                  {previewNodes.map((n) => (
                                    <BrandIcon key={n.nodeId} brand={n.brand} size={13} />
                                  ))}
                                  <span class="gb-deck-thumb-count">{b.nodeCount}</span>
                                </div>
                              </div>
                            );
                          })}
                        </div>
                        <div class="gb-deck-footer">
                          <span>
                            +{slot.boards.length}{" "}
                            {slot.boards.length === 1 ? "board" : "boards"} →
                          </span>
                          {overflowActive > 0 ? (
                            <span class="ov-count-pill is-active">
                              <span class="pi-led pi-led-sm is-thinking" />
                              <span>{overflowActive} active</span>
                            </span>
                          ) : null}
                        </div>
                      </button>
                    );
                  }
                  return (
                    <button
                      key="new-board"
                      type="button"
                      class={`gb-new-card${dropTarget?.boardId === "__new__" ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
                      onClick={onCreateBoard}
                      onDragOver={(e) => {
                        if (!drag) return;
                        e.preventDefault();
                        if (e.altKey !== altPressed) setAltPressed(e.altKey);
                        setDropTarget({ boardId: "__new__", parent: null });
                      }}
                      onDragLeave={() => {
                        if (dropTarget?.boardId === "__new__") setDropTarget(null);
                      }}
                      onDrop={(e) => executeNodeDrop("__new__", null, e)}
                    >
                      <PlusIcon size={20} />
                      <span>
                        {dropTarget?.boardId === "__new__" && drag
                          ? altPressed
                            ? `Fork @${drag.handle} to new board`
                            : `Move @${drag.handle} to new board`
                          : "New board"}
                      </span>
                    </button>
                  );
                })}
              </div>
            </section>
          ))}
        </div>
      </div>

      {pages.length > 1 ? (
        <nav class="gb-pager" aria-label="Board pages">
          <button
            type="button"
            class="gb-pager-arrow"
            disabled={activePage === 0}
            aria-label="Previous page"
            onClick={() => goToPage(activePage - 1)}
          >
            <ChevronIcon size={13} direction="left" />
          </button>
          <div class="gb-pager-dots">
            {pages.map((_, idx) => (
              <button
                key={idx}
                type="button"
                class={`gb-pager-dot${idx === activePage ? " is-active" : ""}`}
                aria-label={`Page ${idx + 1}`}
                aria-current={idx === activePage ? "page" : undefined}
                onClick={() => goToPage(idx)}
              />
            ))}
          </div>
          <button
            type="button"
            class="gb-pager-arrow"
            disabled={activePage >= pages.length - 1}
            aria-label="Next page"
            onClick={() => goToPage(activePage + 1)}
          >
            <ChevronIcon size={13} direction="right" />
          </button>
        </nav>
      ) : null}

      {drag && !showInlineNewCard ? (
        <div
          class={`gb-new-drop-bar${dropTarget?.boardId === "__new__" ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
          onDragOver={(e) => {
            e.preventDefault();
            setDropTarget({ boardId: "__new__", parent: null });
          }}
          onDragLeave={() => {
            if (dropTarget?.boardId === "__new__") setDropTarget(null);
          }}
          onDrop={(e) => executeNodeDrop("__new__", null, e)}
        >
          <PlusIcon size={15} />
          <span>
            {altPressed
              ? `Drop to fork @${drag.handle} into a new board`
              : `Drop to move @${drag.handle} into a new board`}
          </span>
        </div>
      ) : null}
    </div>
  );
}
