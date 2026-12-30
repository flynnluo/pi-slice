import type { JSX } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { formatContextPct, shortModelName } from "../bridge";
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
import { clockNow, historyOpen, isActiveStatus } from "../store/board";
import type { BoardListEntry, BoardNodePreview } from "../types";
import { BoardStatusCapsule } from "./OverviewView";

export interface GlobalBoardsViewProps {
  boards: BoardListEntry[];
  currentBoardId: string;
  onSelectBoard: (boardId: string) => void;
  onOpenNode: (boardId: string, nodeId: string) => void;
  onCreateBoard: () => Promise<string | null> | void;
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
const MINI_HUB_X = 0;
const MINI_HUB_Y = 4;
const MINI_TRUNK_X = MINI_HUB_X + MINI_HUB_SIZE / 2; // 16px
const MINI_ROW_H = 54;
const MINI_ROW_GAP = 7;
const MINI_PILL_X = 34;
const MINI_CHILD_INDENT = 16;
const MINI_LIST_TOP = MINI_HUB_Y + MINI_HUB_SIZE + 8; // 44px
const MAX_GLOBAL_NODES_PER_BOARD = 4;

interface GroupedMiniNode {
  node: BoardNodePreview;
  isChild: boolean;
  parentIdx: number | null;
}

function miniTreeElbow(targetY: number, radius = 8): string {
  const startY = MINI_HUB_Y + MINI_HUB_SIZE;
  const dy = Math.max(0, targetY - startY);
  const dx = Math.max(0, MINI_PILL_X - MINI_TRUNK_X);
  const r = Math.min(radius, dy, dx);
  if (r < 1) {
    return `M ${MINI_TRUNK_X.toFixed(1)} ${startY.toFixed(1)} L ${MINI_TRUNK_X.toFixed(1)} ${targetY.toFixed(1)} L ${MINI_PILL_X.toFixed(1)} ${targetY.toFixed(1)}`;
  }
  return `M ${MINI_TRUNK_X.toFixed(1)} ${startY.toFixed(1)} L ${MINI_TRUNK_X.toFixed(1)} ${(targetY - r).toFixed(1)} Q ${MINI_TRUNK_X.toFixed(1)} ${targetY.toFixed(1)} ${(MINI_TRUNK_X + r).toFixed(1)} ${targetY.toFixed(1)} L ${MINI_PILL_X.toFixed(1)} ${targetY.toFixed(1)}`;
}

function miniChildElbow(parentIdx: number, childIdx: number, radius = 7): string {
  const spineX = MINI_PILL_X + 10;
  const startY = MINI_LIST_TOP + parentIdx * (MINI_ROW_H + MINI_ROW_GAP) + MINI_ROW_H;
  const targetX = MINI_PILL_X + MINI_CHILD_INDENT;
  const targetY = MINI_LIST_TOP + childIdx * (MINI_ROW_H + MINI_ROW_GAP) + MINI_ROW_H / 2;
  const dy = Math.max(0, targetY - startY);
  const dx = Math.max(0, targetX - spineX);
  const r = Math.min(radius, dy, dx);
  if (r < 1) {
    return `M ${spineX.toFixed(1)} ${startY.toFixed(1)} L ${spineX.toFixed(1)} ${targetY.toFixed(1)} L ${targetX.toFixed(1)} ${targetY.toFixed(1)}`;
  }
  return `M ${spineX.toFixed(1)} ${startY.toFixed(1)} L ${spineX.toFixed(1)} ${(targetY - r).toFixed(1)} Q ${spineX.toFixed(1)} ${targetY.toFixed(1)} ${(spineX + r).toFixed(1)} ${targetY.toFixed(1)} L ${targetX.toFixed(1)} ${targetY.toFixed(1)}`;
}

function shortenWorkspacePath(cwd: string): string {
  const norm = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
  const m = norm.match(/^\/Users\/[^/]+(\/.*)?$/);
  if (m) return `~${m[1] ?? ""}`;
  return norm;
}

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

function formatRelativeTime(ts: number, now: number): string {
  if (!ts) return "";
  const diffSec = Math.max(0, Math.floor((now - ts) / 1000));
  if (diffSec < 60) return "just now";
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

function compactNodeTail(node: BoardNodePreview): {
  text: string | null;
  shortText: string | null;
  cls: string;
} {
  const active = isActiveStatus(node.status);
  if (active) {
    const hasTps = node.decodeTps != null && node.decodeTps > 0;
    const ctxLabel = formatContextPct(node.contextPct);
    const metricText =
      node.activityKind === "streaming" && hasTps
        ? `${Math.round(node.decodeTps!)} tok/s`
        : ctxLabel;
    if (node.status === "spawning") {
      return { text: "Starting…", shortText: metricText, cls: "is-live" };
    }
    if (node.status === "compacting") {
      return { text: "Compacting…", shortText: metricText, cls: "is-live" };
    }
    if (node.activityKind === "streaming") {
      return {
        text: hasTps ? `Responding · ${Math.round(node.decodeTps!)} tok/s` : "Responding…",
        shortText: metricText,
        cls: "is-live",
      };
    }
    if (node.activityKind === "bash") {
      return { text: "Running shell…", shortText: metricText, cls: "is-live" };
    }
    if (node.activityKind === "peer") {
      return { text: "Syncing peer…", shortText: metricText, cls: "is-live" };
    }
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
      return { text: short, shortText: metricText, cls: "is-live" };
    }
    return {
      text: ctxLabel ? `Thinking · ${ctxLabel}` : "Thinking…",
      shortText: metricText,
      cls: "is-live",
    };
  }
  if (node.status === "error") return { text: "Error", shortText: "Error", cls: "is-err" };
  if (node.status === "aborted") {
    return { text: "Aborted", shortText: "Aborted", cls: "is-warn" };
  }
  const settledCtx = formatContextPct(node.contextPct);
  if (settledCtx) {
    return { text: settledCtx, shortText: settledCtx, cls: "" };
  }
  return { text: null, shortText: null, cls: "" };
}

function groupBoardNodes(nodes: BoardNodePreview[]): {
  agy: GroupedMiniNode[];
  direct: GroupedMiniNode[];
} {
  const byId = new Map<string, BoardNodePreview>();
  for (const n of nodes) byId.set(n.nodeId, n);

  const childrenByParent = new Map<string, BoardNodePreview[]>();
  const agyRoots: BoardNodePreview[] = [];
  const directRoots: BoardNodePreview[] = [];

  for (const n of nodes) {
    if (n.parent.kind === "node" && byId.has(n.parent.id)) {
      const list = childrenByParent.get(n.parent.id) ?? [];
      list.push(n);
      childrenByParent.set(n.parent.id, list);
      continue;
    }
    if (n.parent.kind === "direct") {
      directRoots.push(n);
    } else {
      agyRoots.push(n);
    }
  }

  const flattenTree = (roots: BoardNodePreview[]): GroupedMiniNode[] => {
    const out: GroupedMiniNode[] = [];
    for (const root of roots) {
      const pIdx = out.length;
      out.push({ node: root, isChild: false, parentIdx: null });
      const kids = childrenByParent.get(root.nodeId);
      if (kids) {
        for (const kid of kids) {
          out.push({ node: kid, isChild: true, parentIdx: pIdx });
        }
      }
    }
    return out;
  };

  return { agy: flattenTree(agyRoots), direct: flattenTree(directRoots) };
}

function buildPages(ordered: BoardListEntry[]): PageSlot[][] {
  if (ordered.length === 0) {
    return [[{ kind: "new" }]];
  }
  if (ordered.length <= 4) {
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
  nodes: GroupedMiniNode[];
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
  const listH = slotCount * MINI_ROW_H + Math.max(0, slotCount - 1) * MINI_ROW_GAP;
  const totalH = MINI_LIST_TOP + listH + 4;

  const hasActive = nodes.some((entry) => isActiveStatus(entry.node.status));
  const hasStreaming = nodes.some(
    (entry) =>
      entry.node.status === "running" && entry.node.activityKind === "streaming",
  );

  const edgeItems = nodes.map((entry, idx) => {
    const n = entry.node;
    const ty = MINI_LIST_TOP + idx * (MINI_ROW_H + MINI_ROW_GAP) + MINI_ROW_H / 2;
    const d =
      entry.isChild && entry.parentIdx !== null
        ? miniChildElbow(entry.parentIdx, idx, 7)
        : miniTreeElbow(ty, 8);
    const isAct = isActiveStatus(n.status);
    const isStream = n.status === "running" && n.activityKind === "streaming";
    const color = statusOpticColor(n.status, n.activityKind);
    const delaySec = -((idx * 0.55) % 3.8).toFixed(2);
    return { node: n, d, isAct, isStream, color, delaySec };
  });

  return (
    <div
      class={`gb-mini-group${isDropHighlight ? (altPressed ? " is-branch-fork" : " is-branch-move") : ""}`}
      style={{ height: `${totalH}px` }}
      onDragOver={onBranchDragOver}
      onDrop={onBranchDrop}
    >
      <svg
        class="gb-mini-svg"
        width={MINI_PILL_X + MINI_CHILD_INDENT}
        height={totalH}
        viewBox={`0 0 ${MINI_PILL_X + MINI_CHILD_INDENT} ${totalH}`}
        aria-hidden="true"
      >
        {edgeItems.map((e) => (
          <path
            key={e.node.nodeId}
            d={e.d}
            class={`gb-mini-edge${e.isAct ? " is-active" : ""}`}
            style={e.isAct ? ({ stroke: e.color } as JSX.CSSProperties) : undefined}
          />
        ))}
      </svg>

      {hasActive ? (
        <div class="gb-beam-layer" aria-hidden="true">
          {edgeItems
            .filter((e) => e.isAct)
            .map((e) => (
              <>
                <span
                  key={`gc-${e.node.nodeId}`}
                  class="gb-beam-comet is-p1"
                  style={
                    {
                      "--gb-beam-color": e.color,
                      "--gb-beam-delay": `${e.delaySec}s`,
                      offsetPath: `path("${e.d}")`,
                    } as JSX.CSSProperties
                  }
                />
                {e.isStream ? (
                  <span
                    key={`gc-${e.node.nodeId}-p2`}
                    class="gb-beam-comet is-p2"
                    style={
                      {
                        "--gb-beam-color": e.color,
                        "--gb-beam-delay": `${e.delaySec}s`,
                        offsetPath: `path("${e.d}")`,
                      } as JSX.CSSProperties
                    }
                  />
                ) : null}
              </>
            ))}
        </div>
      ) : null}

      <div
        class={`gb-mini-hub is-${kind}${hasActive ? " is-active" : ""}${hasStreaming ? " is-streaming" : ""}`}
        style={{ left: `${MINI_HUB_X}px`, top: `${MINI_HUB_Y}px` }}
        title={kind === "agy" ? "AGY" : "Pi"}
        aria-label={kind === "agy" ? "AGY" : "Pi"}
      >
        <span class="gb-mini-hub-halo" aria-hidden="true" />
        {hasActive ? (
          <span class="gb-mini-hub-wave" aria-hidden="true" />
        ) : null}
        <span class="gb-mini-hub-core" aria-hidden="true" />
        <span class="gb-mini-hub-rim" aria-hidden="true" />
        <span class="gb-mini-hub-icon">
          {kind === "agy" ? (
            <AntigravityHubIcon size={20} />
          ) : (
            <DirectHubIcon size={18} />
          )}
        </span>
      </div>

      <div
        class="gb-mini-list"
        style={{ left: `${MINI_PILL_X}px`, top: `${MINI_LIST_TOP}px` }}
      >
        {nodes.map((entry) => {
          const node = entry.node;
          const act = isActiveStatus(node.status);
          const isNative = node.engine === "agy_native";
          const displayName = isNative
            ? (node.displayName?.trim() || node.subagentType || node.handle)
            : `@${node.handle}`;
          const isDragging = draggingNodeId === node.nodeId;
          const modelLabel = node.model
            ? shortModelName(node.model)
            : isNative
              ? (node.subagentType || "AGY Native")
              : shortModelName(node.model);
          const thinkingTag =
            node.thinking && node.thinking !== "off" ? node.thinking : null;
          const modeLabel = isNative ? "Native" : node.mode === "write" ? "Write" : "Read Only";
          const timeLabel = act
            ? formatDurationCompact((now - (node.startedAt ?? node.updatedAt)) / 1000)
            : formatRelativeTime(node.finishedAt ?? node.updatedAt, now);
          const tail = compactNodeTail(node);
          const optic = statusOpticColor(node.status, node.activityKind);
          return (
            <button
              key={node.nodeId}
              type="button"
              draggable={true}
              class={`gb-node-card${isNative ? " is-native" : ""}${entry.isChild ? " is-child" : ""}${act ? " is-active" : ""}${isDragging ? " is-dragging" : ""}`}
              style={
                {
                  height: `${MINI_ROW_H}px`,
                  marginLeft: entry.isChild ? `${MINI_CHILD_INDENT}px` : undefined,
                  width: entry.isChild ? `calc(100% - ${MINI_CHILD_INDENT}px)` : "100%",
                  "--gb-optic": optic,
                } as JSX.CSSProperties
              }
              title={
                isNative
                  ? `${displayName} · ${modelLabel} (native read-only) — click to view`
                  : `@${node.handle} · ${modelLabel}${thinkingTag ? `:${thinkingTag}` : ""} — click to open, drag to move (⌥ Option to fork)`
              }
              onDragStart={(e) => {
                // Keep draggable={true} on native rows so cancelling here stops the parent .gb-card drag-through.
                if (isNative) {
                  e.preventDefault();
                  e.stopPropagation();
                  return;
                }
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
              {isNative ? (
                <AntigravityHubIcon size={15} className="gb-node-icon is-native-icon" />
              ) : (
                <BrandIcon brand={node.brand} size={15} className="gb-node-icon" />
              )}
              <div class="gb-node-body">
                <div class="gb-node-top">
                  <span class="gb-node-handle" title={displayName}>{displayName}</span>
                  <span class={`gb-node-mode${isNative ? " is-native-tag" : node.mode === "write" ? " is-write" : ""}`}>
                    {modeLabel}
                  </span>
                  <span class="gb-node-spacer" />
                  <span class={`gb-node-time${act ? " is-live" : " is-settled"}`}>{timeLabel}</span>
                  <StatusLed
                    status={node.status}
                    activityKind={node.activityKind}
                    size="sm"
                  />
                </div>
                <div class="gb-node-meta">
                  <span class="gb-node-meta-left">
                    <span class="gb-node-model">{modelLabel}</span>
                    {thinkingTag ? <span class="gb-node-sep">· {thinkingTag}</span> : null}
                  </span>
                  {tail.text ? (
                    <span class={`gb-node-tail${tail.cls ? ` ${tail.cls}` : ""}`}>
                      {tail.shortText !== tail.text ? (
                        <>
                          <span class="gb-node-tail-full">{tail.text}</span>
                          {tail.shortText ? (
                            <span class="gb-node-tail-short">{tail.shortText}</span>
                          ) : null}
                        </>
                      ) : (
                        tail.text
                      )}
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
  const [confirmPrune, setConfirmPrune] = useState(false);
  const [justCreatedId, setJustCreatedId] = useState<string | null>(null);

  const viewportRef = useRef<HTMLDivElement>(null);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const creatingBoardRef = useRef(false);
  const createdTimerRef = useRef<number | null>(null);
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

  // Prune stale board IDs from saved custom order whenever boards change
  useEffect(() => {
    const validIds = new Set(boards.map((b) => b.boardId));
    setBoardOrder((prev) => {
      const filtered = prev.filter((id) => validIds.has(id));
      if (filtered.length !== prev.length) {
        writeSavedOrder(filtered);
        return filtered;
      }
      return prev;
    });
  }, [boards]);

  const goToPage = (index: number) => {
    const clamped = Math.max(0, Math.min(pages.length - 1, index));
    setActivePage(clamped);
    const vp = viewportRef.current;
    if (vp) {
      vp.scrollTo({ left: clamped * vp.clientWidth, behavior: "smooth" });
    }
  };

  const triggerCreateBoard = async () => {
    if (creatingBoardRef.current) return;
    creatingBoardRef.current = true;
    try {
      if (renamingId) {
        commitRename(renamingId);
      }
      if (document.activeElement instanceof HTMLButtonElement) {
        document.activeElement.blur();
      }
      setConfirmDeleteId(null);
      setConfirmPrune(false);
      const newId = await onCreateBoard();
      if (!newId) return;
      setBoardOrder((prev) => {
        if (prev.length === 0) return prev;
        const next = [newId, ...prev.filter((id) => id !== newId)];
        writeSavedOrder(next);
        return next;
      });
      goToPage(0);
      setJustCreatedId(newId);
      if (createdTimerRef.current !== null) {
        window.clearTimeout(createdTimerRef.current);
      }
      createdTimerRef.current = window.setTimeout(() => {
        createdTimerRef.current = null;
        setJustCreatedId((cur) => (cur === newId ? null : cur));
      }, 650);
    } finally {
      creatingBoardRef.current = false;
    }
  };

  // Keyboard shortcuts: ⌘N new board (even while renaming), ⌘K history, Space rename active, Enter open active, ←/→ paginate, Esc dismiss/return
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      const target = e.target as HTMLElement | null;
      const inEditable =
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);
      if (
        (e.metaKey || e.ctrlKey) &&
        !e.altKey &&
        !e.shiftKey &&
        e.key.toLowerCase() === "n" &&
        !historyOpen.peek() &&
        (Boolean(renamingId) || !inEditable)
      ) {
        e.preventDefault();
        e.stopPropagation();
        void triggerCreateBoard();
        return;
      }
      if (renamingId) return;
      if (
        (e.metaKey || e.ctrlKey) &&
        !e.altKey &&
        !e.shiftKey &&
        e.key.toLowerCase() === "k"
      ) {
        e.preventDefault();
        e.stopPropagation();
        onOpenHistory();
        return;
      }
      if (!inEditable && !historyOpen.peek() && target?.tagName !== "BUTTON") {
        if (
          (e.key === " " || e.code === "Space") &&
          !e.metaKey &&
          !e.ctrlKey &&
          !e.altKey &&
          !e.shiftKey
        ) {
          if (!confirmDeleteId && !confirmPrune) {
            const activeBoard = orderedBoards.find((b) => b.boardId === currentBoardId);
            if (activeBoard) {
              e.preventDefault();
              setRenameDraft(activeBoard.title);
              setRenamingId(activeBoard.boardId);
            }
          }
          return;
        }
        if (
          e.key === "Enter" &&
          !e.metaKey &&
          !e.ctrlKey &&
          !e.altKey &&
          !e.shiftKey
        ) {
          if (!confirmDeleteId && !confirmPrune) {
            const activeBoard = orderedBoards.find((b) => b.boardId === currentBoardId);
            if (activeBoard) {
              e.preventDefault();
              onSelectBoard(activeBoard.boardId);
            }
          }
          return;
        }
      }
      if (e.key === "Escape") {
        if (confirmDeleteId) {
          setConfirmDeleteId(null);
        } else if (confirmPrune) {
          setConfirmPrune(false);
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
  }, [
    activePage,
    pages.length,
    renamingId,
    renameDraft,
    confirmDeleteId,
    confirmPrune,
    orderedBoards,
    currentBoardId,
    onSelectBoard,
    onCloseGlobal,
    onOpenHistory,
    boards,
  ]);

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
      if (createdTimerRef.current !== null) window.clearTimeout(createdTimerRef.current);
    };
  }, []);

  const totalActive = boards.reduce((sum, b) => sum + b.runningCount, 0);
  const emptyCount = boards.filter((b) => b.nodeCount === 0).length;
  const showInlineNewCard = orderedBoards.length === 0;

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
    const isJustCreated = board.boardId === justCreatedId;
    const isRenaming = renamingId === board.boardId;
    const isConfirming = confirmDeleteId === board.boardId;
    const isBoardDragging = dragBoardId === board.boardId;
    const isReorderOver = reorderTargetId === board.boardId && dragBoardId !== null;
    const isCardHoveredByDrag = Boolean(drag && hoverBoardId === board.boardId);
    const isNeutralDrop =
      dropTarget?.boardId === board.boardId &&
      dropTarget.parent === null &&
      canDropNode(board.boardId, null, altPressed);
    const allNodes = board.nodes ?? [];
    const sorted = [...allNodes].sort((a, b) => {
      const aEng = a.engine === "agy_native" ? 1 : 0;
      const bEng = b.engine === "agy_native" ? 1 : 0;
      if (aEng !== bEng) return aEng - bEng;
      const aAct = isActiveStatus(a.status) ? 1 : 0;
      const bAct = isActiveStatus(b.status) ? 1 : 0;
      if (aAct !== bAct) return bAct - aAct;
      if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
      return a.handle.localeCompare(b.handle);
    });
    const visibleNodes = sorted.slice(0, MAX_GLOBAL_NODES_PER_BOARD);
    const overflowNodes = sorted.slice(MAX_GLOBAL_NODES_PER_BOARD);
    const nodes = allNodes;
    const { agy, direct } = groupBoardNodes(visibleNodes);
    const updatedLabel = formatRelativeTime(board.updatedAt, now);

    return (
      <div
        key={board.boardId}
        draggable={!isRenaming && !isConfirming}
        class={`gb-card${isCurrent ? " is-current" : ""}${isJustCreated ? " is-just-created" : ""}${isRenaming ? " is-renaming" : ""}${isBoardDragging ? " is-board-dragging" : ""}${isReorderOver ? " is-reorder-target" : ""}${isNeutralDrop ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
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
                style={{ width: `${Math.min(28, Math.max(11, renameDraft.length + 3))}ch` }}
                value={renameDraft}
                aria-label="Rename board"
                onClick={(e) => e.stopPropagation()}
                onInput={(e) => setRenameDraft((e.target as HTMLInputElement).value)}
                onBlur={() => commitRename(board.boardId)}
                onKeyDown={(e) => {
                  if (e.isComposing || e.keyCode === 229) return;
                  if (e.key === "Enter") {
                    e.preventDefault();
                    e.stopPropagation();
                    commitRename(board.boardId);
                  } else if (e.key === "Escape") {
                    e.preventDefault();
                    e.stopPropagation();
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
                    title={isCurrent ? "Rename board (Space)" : "Rename board"}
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

        <div class={`gb-mini-topo${agy.length > 0 && direct.length > 0 ? " is-dual-hub" : ""}`}>
          {agy.length === 0 && direct.length === 0 ? (
            <div class="gb-empty-board">
              <span class="gb-empty-board-title">
                {drag ? "Drop to assign hub below" : "No agents yet"}
              </span>
              {!drag ? (
                <span class="gb-empty-board-sub">Click to open</span>
              ) : null}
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
              {overflowNodes.length > 0 ? (
                <button
                  type="button"
                  class="gb-overflow-pill"
                  onClick={(e) => {
                    e.stopPropagation();
                    onSelectBoard(board.boardId);
                  }}
                >
                  <span class="gb-overflow-icons">
                    {overflowNodes.slice(0, 4).map((n) =>
                      n.engine === "agy_native" ? (
                        <AntigravityHubIcon key={n.nodeId} size={12} />
                      ) : (
                        <BrandIcon key={n.nodeId} brand={n.brand} size={12} />
                      ),
                    )}
                  </span>
                  <span class="gb-overflow-count">+{overflowNodes.length} more</span>
                </button>
              ) : null}
            </>
          )}
        </div>

        {!isCardHoveredByDrag && board.workspaceCwd ? (
          <div class="gb-card-footer" title={board.workspaceCwd}>
            {shortenWorkspacePath(board.workspaceCwd)}
          </div>
        ) : null}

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
            confirmPrune ? (
              <div class="pi-del-confirm-icons">
                <button
                  type="button"
                  class="pi-del-cancel-btn"
                  title="Cancel"
                  aria-label="Cancel prune empty boards"
                  onClick={() => setConfirmPrune(false)}
                >
                  <CloseIcon size={13} />
                </button>
                <button
                  type="button"
                  class="pi-del-confirm-pill"
                  title="Confirm prune empty boards"
                  aria-label={`Confirm prune ${emptyCount} empty boards`}
                  onClick={() => {
                    setConfirmPrune(false);
                    onPruneEmptyBoards();
                  }}
                >
                  Confirm
                </button>
              </div>
            ) : (
              <button
                type="button"
                class="gb-prune-btn"
                title="Delete empty boards"
                onClick={() => {
                  setConfirmDeleteId(null);
                  setConfirmPrune(true);
                }}
              >
                Prune empty ({emptyCount})
              </button>
            )
          ) : null}
          <button
            type="button"
            class="pi-icon-btn"
            title="New board (⌘N)"
            aria-label="Create new board"
            onClick={() => void triggerCreateBoard()}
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
          {pages.map((slots, pageIdx) => {
            const gridCountClass =
              slots.length === 1 && slots[0].kind === "board"
                ? " is-count-1"
                : slots.length === 2
                  ? " is-count-2"
                  : " is-count-many";
            return (
            <section
              key={`page-${pageIdx}`}
              class="gb-page"
              aria-label={`Boards page ${pageIdx + 1}`}
            >
              <div class={`gb-grid${gridCountClass}`}>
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
                                  {previewNodes.map((n) =>
                                    n.engine === "agy_native" ? (
                                      <AntigravityHubIcon key={n.nodeId} size={13} />
                                    ) : (
                                      <BrandIcon key={n.nodeId} brand={n.brand} size={13} />
                                    ),
                                  )}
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
                      onClick={() => void triggerCreateBoard()}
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
            );
          })}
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
