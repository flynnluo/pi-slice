import type { JSX } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { formatContextPct, formatNativeModelMeta, shortModelName } from "../bridge";
import {
  AntigravityHubIcon,
  ArchiveIcon,
  BrandIcon,
  CheckIcon,
  ChevronIcon,
  CloseIcon,
  DirectHubIcon,
  DynamicLinkIcon,
  GridOverviewIcon,
  HistoryIcon,
  PencilIcon,
  PinIcon,
  PlusIcon,
  RetryIcon,
  StatusLed,
  TrashIcon,
  statusOpticColor,
} from "../icons";
import {
  agyConversations,
  clockNow,
  historyOpen,
  isActiveStatus,
  partitionNativeStackNodes,
} from "../store/board";
import type { AgyConversationSummary, BoardListEntry, BoardNodePreview } from "../types";
import { AgyBindPopover } from "./AgyBindPopover";
import { RefreshGlyph, useRefreshPhase } from "./agyRefresh";
import { CardStackDeck } from "./CardStackDeck";
import { BoardStatusCapsule } from "./OverviewView";

export interface GlobalBoardsViewProps {
  boards: BoardListEntry[];
  currentBoardId: string;
  onSelectBoard: (boardId: string) => void;
  onOpenNode: (boardId: string, nodeId: string) => void;
  onCreateBoard: (bindConv?: AgyConversationSummary) => Promise<string | null> | void;
  onRenameBoard: (boardId: string, title: string) => void;
  onDeleteBoard: (boardId: string) => void;
  onArchiveBoard?: (boardId: string) => void;
  onRestoreBoard?: (boardId: string, unbind?: boolean) => void;
  onPruneEmptyBoards: () => void;
  onBindBoard: (boardId: string, conv: AgyConversationSummary) => void;
  onUnbindBoard: (boardId: string) => void;
  onRefreshConversations?: () => Promise<void> | void;
  onHideConversation?: (conversationId: string) => Promise<void> | void;
  onRestoreHidden?: () => Promise<void> | void;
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
  via: "card" | "branch" | "dock";
}

interface ActiveBoardDrag {
  boardId: string;
  cardWidth: number;
  cardHeight: number;
  grabOffsetX: number;
  grabOffsetY: number;
  topBindOpen: boolean;
  topBindHover: string | null;
  reorderTargetId: string | null;
  dropTopPx: number;
  exiting?: boolean;
}

interface PendingBoardDrag {
  boardId: string;
  pointerId: number;
  startX: number;
  startY: number;
  cursorX: number;
  cursorY: number;
  cardWidth: number;
  cardHeight: number;
  grabOffsetX: number;
  grabOffsetY: number;
  curX: number;
  curY: number;
  curScale: number;
  curProximity: number;
  firstFrame: boolean;
  engaged: boolean;
  didRefresh: boolean;
  discrete: ActiveBoardDrag;
}

function clampNum(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}

function smoothstep01(t: number): number {
  const c = clampNum(t, 0, 1);
  return c * c * (3 - 2 * c);
}

function folderBasenameCompact(cwd: string): string {
  const cleaned = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
  if (!cleaned) return "";
  const idx = cleaned.lastIndexOf("/");
  return idx >= 0 ? cleaned.slice(idx + 1) : cleaned;
}

function formatAgeShort(ts: number, now: number = Date.now()): string {
  if (!ts) return "";
  const sec = Math.max(0, Math.floor((now - ts) / 1000));
  if (sec < 60) return "now";
  const m = Math.floor(sec / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  return `${Math.floor(h / 24)}d`;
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
const MINI_DECK_EXTRA_GAP = 5;
const MINI_ROW_GAP = 7;
const MINI_PILL_X = 34;
const MINI_CHILD_INDENT = 16;
const MINI_LIST_TOP = MINI_HUB_Y + MINI_HUB_SIZE + 8; // 44px
/** Max mini rows per board card (hub rows excluded). AGY group has priority. */
const MAX_GLOBAL_ROWS_PER_BOARD = 5;
/** Pi group always keeps at least this many rows (when it has them). */
const MIN_GLOBAL_DIRECT_ROWS = 2;

/**
 * Row budget for a collapsed board card. The AGY group (plain rows + 1 deck row for stacked native
 * nodes) takes priority, but never leaves the Pi group with fewer than MIN_GLOBAL_DIRECT_ROWS.
 */
function allocateMiniRows(
  agyCount: number,
  directCount: number,
  deckRows: number,
  expanded: boolean,
): { agyShown: number; directShown: number } {
  if (expanded) return { agyShown: agyCount, directShown: directCount };
  const free = Math.max(0, MAX_GLOBAL_ROWS_PER_BOARD - deckRows);
  const directMin = Math.min(directCount, MIN_GLOBAL_DIRECT_ROWS);
  const agyShown = Math.max(0, Math.min(agyCount, free - directMin));
  const directShown = Math.min(directCount, free - agyShown);
  return { agyShown, directShown };
}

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

function buildPages(ordered: BoardListEntry[], includeNewSlot: boolean): PageSlot[][] {
  if (ordered.length === 0) {
    return includeNewSlot ? [[{ kind: "new" }]] : [[]];
  }
  if (ordered.length <= 4) {
    const slots: PageSlot[] = ordered.map((board): PageSlot => ({ kind: "board", board }));
    if (includeNewSlot && slots.length < 4) {
      slots.push({ kind: "new" });
    }
    return [slots];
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
    const chunk: PageSlot[] = overflow
      .slice(i, i + 4)
      .map((board): PageSlot => ({ kind: "board", board }));
    pages.push(chunk);
  }
  if (includeNewSlot) {
    const last = pages[pages.length - 1];
    if (last && last.length < 4) {
      last.push({ kind: "new" });
    }
  }
  return pages;
}

function MiniGroup({
  kind,
  boardId,
  nodes,
  nativeStack = null,
  hubCount = 0,
  now,
  draggingNodeId,
  isDropHighlight,
  altPressed,
  onOpenNode,
  onExpandNative,
  onHoverNativeStart,
  onHoverNativeEnd,
  onStartDrag,
  onEndDrag,
  onBranchDragOver,
  onBranchDrop,
}: {
  kind: "agy" | "direct";
  boardId: string;
  nodes: GroupedMiniNode[];
  nativeStack?: BoardNodePreview[] | null;
  /** Total agents in this group (including folded ones) for the hub count chip. */
  hubCount?: number;
  now: number;
  draggingNodeId: string | null;
  isDropHighlight: boolean;
  altPressed: boolean;
  onOpenNode: (boardId: string, nodeId: string) => void;
  onExpandNative?: () => void;
  onHoverNativeStart?: () => void;
  onHoverNativeEnd?: () => void;
  onStartDrag: (payload: DragPayload, e: DragEvent) => void;
  onEndDrag: () => void;
  onBranchDragOver: (e: DragEvent) => void;
  onBranchDrop: (e: DragEvent) => void;
}): JSX.Element {
  const hasNativeDeck = Boolean(nativeStack && nativeStack.length > 0);
  const deckLayers = hasNativeDeck ? Math.max(1, Math.min(3, nativeStack?.length ?? 1)) : 0;
  const deckTopPeek = hasNativeDeck ? (deckLayers - 1) * 4 : 0;
  const deckH = hasNativeDeck ? MINI_ROW_H + deckTopPeek : 0;
  const deckExtraGap = hasNativeDeck && nodes.length > 0 ? MINI_DECK_EXTRA_GAP : 0;
  const slotCount = nodes.length + (hasNativeDeck ? 1 : 0);
  const listH =
    nodes.length * MINI_ROW_H +
    deckH +
    deckExtraGap +
    Math.max(0, slotCount - 1) * MINI_ROW_GAP;
  const totalH = MINI_LIST_TOP + listH + 4;

  const hasActive =
    nodes.some((entry) => isActiveStatus(entry.node.status)) ||
    Boolean(nativeStack?.some((n) => isActiveStatus(n.status)));
  const hasStreaming =
    nodes.some(
      (entry) =>
        entry.node.status === "running" && entry.node.activityKind === "streaming",
    ) ||
    Boolean(
      nativeStack?.some(
        (n) => n.status === "running" && n.activityKind === "streaming",
      ),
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
  const nativeDeckEdge = hasNativeDeck
    ? (() => {
        const deckTopY =
          MINI_LIST_TOP + nodes.length * (MINI_ROW_H + MINI_ROW_GAP) + deckExtraGap;
        const ty = deckTopY + deckTopPeek + MINI_ROW_H / 2;
        const d = miniTreeElbow(ty, 8);
        const activeLead = nativeStack?.find((n) => isActiveStatus(n.status));
        const isAct = Boolean(activeLead);
        const color = activeLead
          ? statusOpticColor(activeLead.status, activeLead.activityKind)
          : undefined;
        return { d, isAct, color };
      })()
    : null;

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
        {nativeDeckEdge ? (
          <path
            key="native-deck-edge"
            d={nativeDeckEdge.d}
            class={`gb-mini-edge${nativeDeckEdge.isAct ? " is-active" : ""}`}
            style={
              nativeDeckEdge.color
                ? ({ stroke: nativeDeckEdge.color } as JSX.CSSProperties)
                : undefined
            }
          />
        ) : null}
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
        aria-label={`${kind === "agy" ? "AGY" : "Pi"}${hubCount > 0 ? ` ${hubCount}` : ""}`}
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
        {hubCount > 0 ? (
          <span class="gb-mini-hub-count" aria-hidden="true">
            {hubCount}
          </span>
        ) : null}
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
          const nativeModelInfo = isNative
            ? formatNativeModelMeta(node.model, node.subagentType)
            : null;
          const modelLabel = nativeModelInfo ? nativeModelInfo.model : shortModelName(node.model);
          const thinkingTag = nativeModelInfo
            ? nativeModelInfo.thinking
            : node.thinking && node.thinking !== "off"
              ? node.thinking
              : null;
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
                    isNative={isNative}
                    size="sm"
                  />
                </div>
                <div class="gb-node-meta">
                  <span class="gb-node-meta-left">
                    <span class={`gb-node-model${nativeModelInfo?.isFallback ? " is-type-fallback" : ""}`}>
                      {modelLabel}
                    </span>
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
        {hasNativeDeck && nativeStack ? (() => {
          const lead = nativeStack[0];
          const nativeAct = nativeStack.some((n) => isActiveStatus(n.status));
          const ledNode =
            nativeStack.find((n) => isActiveStatus(n.status)) ??
            nativeStack.find((n) => n.status === "idle") ??
            null;
          const leadTitle =
            lead.displayName?.trim() || lead.subagentType || lead.handle;
          const leadSub = (() => {
            const info = formatNativeModelMeta(lead.model, lead.subagentType);
            return info.thinking ? `${info.model} · ${info.thinking}` : info.model;
          })();
          return (
            <CardStackDeck
              variant="global"
              count={nativeStack.length}
              leadTitle={leadTitle}
              leadSub={leadSub}
              leadIsNative={true}
              hasActive={nativeAct}
              showLed={Boolean(ledNode)}
              leadStatus={ledNode?.status ?? lead.status}
              leadActivityKind={ledNode?.activityKind ?? lead.activityKind}
              layers={nativeStack.slice(0, 3).map((n) => ({
                nodeId: n.nodeId,
                engine: "agy_native",
                brand: n.brand,
                title: n.displayName?.trim() || n.subagentType || n.handle,
                status: n.status,
                activityKind: n.activityKind,
              }))}
              ariaLabel={`Expand ${nativeStack.length} idle native subagents`}
              onClick={(e) => {
                e.stopPropagation();
                onExpandNative?.();
              }}
              onMouseEnter={onHoverNativeStart}
              onMouseLeave={onHoverNativeEnd}
            />
          );
        })() : null}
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
  onArchiveBoard,
  onRestoreBoard,
  onPruneEmptyBoards,
  onBindBoard,
  onUnbindBoard,
  onRefreshConversations,
  onHideConversation,
  onRestoreHidden,
  onOpenHistory,
  onCloseGlobal,
  onMoveNode,
  onForkNode,
}: GlobalBoardsViewProps): JSX.Element {
  const now = clockNow.value;
  const convs = agyConversations.value;
  const [boardOrder, setBoardOrder] = useState<string[]>(() => readSavedOrder());
  const [boardFilter, setBoardFilter] = useState<"all" | "linked" | "standalone">("all");
  const [showArchived, setShowArchived] = useState(false);
  const [activePage, setActivePage] = useState(0);
  const [hoverBoardId, setHoverBoardId] = useState<string | null>(null);

  const [drag, setDrag] = useState<DragPayload | null>(null);
  const [boardDrag, setBoardDrag] = useState<ActiveBoardDrag | null>(null);
  const [dropTarget, setDropTarget] = useState<DropTargetState | null>(null);
  const [altPressed, setAltPressed] = useState(false);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [confirmPrune, setConfirmPrune] = useState(false);
  const [justCreatedId, setJustCreatedId] = useState<string | null>(null);
  const [bindPopoverBoardId, setBindPopoverBoardId] = useState<string | null>(null);
  const [headerBindOpen, setHeaderBindOpen] = useState(false);
  const { phase: headerBindPhase, run: runHeaderBindRefresh } = useRefreshPhase();
  const [createMenuOpen, setCreateMenuOpen] = useState(false);
  const [inlineCreateMenuOpen, setInlineCreateMenuOpen] = useState(false);
  const [justBoundId, setJustBoundId] = useState<string | null>(null);
  const [expandedCardIds, setExpandedCardIds] = useState<Record<string, boolean>>({});
  const [expandedNativeCardIds, setExpandedNativeCardIds] = useState<Record<string, boolean>>({});
  const [hoverFrozenByBoard, setHoverFrozenByBoard] = useState<Record<string, number>>({});

  const viewportRef = useRef<HTMLDivElement>(null);
  const headerRef = useRef<HTMLElement>(null);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const headerBindBtnRef = useRef<HTMLButtonElement>(null);
  const topBindPanelRef = useRef<HTMLDivElement>(null);
  const proxyCardRef = useRef<HTMLDivElement>(null);
  const proxyChipRef = useRef<HTMLDivElement>(null);
  const pendingBoardDragRef = useRef<PendingBoardDrag | null>(null);
  const dragRafRef = useRef<number | null>(null);
  const suppressCardClickUntilRef = useRef<number>(0);
  const boardDragCleanupRef = useRef<(() => void) | null>(null);
  const creatingBoardRef = useRef(false);
  const createdTimerRef = useRef<number | null>(null);
  const boundPulseTimerRef = useRef<number | null>(null);
  const boardDragExitTimerRef = useRef<number | null>(null);
  const edgeFlipTimerRef = useRef<number | null>(null);
  const deckFlipTimerRef = useRef<number | null>(null);

  const pulseBoardBind = (boardId: string) => {
    setJustBoundId(boardId);
    if (boundPulseTimerRef.current !== null) {
      window.clearTimeout(boundPulseTimerRef.current);
    }
    boundPulseTimerRef.current = window.setTimeout(() => {
      boundPulseTimerRef.current = null;
      setJustBoundId((cur) => (cur === boardId ? null : cur));
    }, 520);
  };

  const activeBoards = useMemo(() => boards.filter((b) => !b.archived), [boards]);
  const archivedBoards = useMemo(
    () =>
      boards
        .filter((b) => Boolean(b.archived))
        .sort((a, b) => (b.archivedAt ?? b.updatedAt) - (a.archivedAt ?? a.updatedAt)),
    [boards],
  );

  useEffect(() => {
    if (showArchived && archivedBoards.length === 0) {
      setShowArchived(false);
    }
  }, [showArchived, archivedBoards.length]);

  const orderedBoards = useMemo(() => {
    const filtered =
      boardFilter === "all"
        ? activeBoards
        : boardFilter === "linked"
          ? activeBoards.filter((b) => Boolean(b.boundConversationId))
          : activeBoards.filter((b) => !b.boundConversationId);
    if (boardOrder.length === 0) return filtered;
    const rank = new Map<string, number>();
    boardOrder.forEach((id, idx) => rank.set(id, idx));
    return [...filtered].sort((a, b) => {
      const ra = rank.get(a.boardId);
      const rb = rank.get(b.boardId);
      if (ra !== undefined && rb !== undefined) return ra - rb;
      if (ra !== undefined) return -1;
      if (rb !== undefined) return 1;
      return 0;
    });
  }, [activeBoards, boardOrder, boardFilter]);

  const pages = useMemo(
    () => buildPages(orderedBoards, boardFilter === "all"),
    [orderedBoards, boardFilter],
  );
  const currentPageHasNewSlot = (pages[activePage] ?? []).some((s) => s.kind === "new");
  const isFilterEmpty = boardFilter !== "all" && orderedBoards.length === 0;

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

  const triggerCreateBoard = async (bindConv?: AgyConversationSummary) => {
    if (creatingBoardRef.current) return;
    creatingBoardRef.current = true;
    try {
      setCreateMenuOpen(false);
      setInlineCreateMenuOpen(false);
      if (renamingId) {
        commitRename(renamingId);
      }
      if (document.activeElement instanceof HTMLButtonElement) {
        document.activeElement.blur();
      }
      setConfirmDeleteId(null);
      setConfirmPrune(false);
      const newId = await onCreateBoard(bindConv);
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
        if (pendingBoardDragRef.current) {
          e.preventDefault();
          e.stopPropagation();
          cancelBoardDrag();
        } else if (headerBindOpen) {
          e.preventDefault();
          e.stopPropagation();
          setHeaderBindOpen(false);
        } else if (bindPopoverBoardId) {
          e.preventDefault();
          e.stopPropagation();
          setBindPopoverBoardId(null);
        } else if (createMenuOpen) {
          e.preventDefault();
          e.stopPropagation();
          setCreateMenuOpen(false);
        } else if (inlineCreateMenuOpen) {
          e.preventDefault();
          e.stopPropagation();
          setInlineCreateMenuOpen(false);
        } else if (confirmDeleteId) {
          e.preventDefault();
          e.stopPropagation();
          setConfirmDeleteId(null);
        } else if (confirmPrune) {
          e.preventDefault();
          e.stopPropagation();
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
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [
    activePage,
    pages.length,
    renamingId,
    renameDraft,
    confirmDeleteId,
    confirmPrune,
    bindPopoverBoardId,
    headerBindOpen,
    createMenuOpen,
    inlineCreateMenuOpen,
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
      boardDragCleanupRef.current?.();
      if (dragRafRef.current !== null) window.cancelAnimationFrame(dragRafRef.current);
      if (edgeFlipTimerRef.current !== null) window.clearTimeout(edgeFlipTimerRef.current);
      if (deckFlipTimerRef.current !== null) window.clearTimeout(deckFlipTimerRef.current);
      if (createdTimerRef.current !== null) window.clearTimeout(createdTimerRef.current);
      if (boundPulseTimerRef.current !== null) window.clearTimeout(boundPulseTimerRef.current);
      if (boardDragExitTimerRef.current !== null) window.clearTimeout(boardDragExitTimerRef.current);
    };
  }, []);

  useEffect(() => {
    if (!createMenuOpen && !inlineCreateMenuOpen) return;
    const onDown = () => {
      setCreateMenuOpen(false);
      setInlineCreateMenuOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [createMenuOpen, inlineCreateMenuOpen]);

  const emptyCount = activeBoards.filter((b) => b.nodeCount === 0).length;
  const showInlineNewCard = boardFilter === "all" && orderedBoards.length === 0;

  const commitRename = (boardId: string) => {
    const cleaned = renameDraft.trim();
    setRenamingId(null);
    if (cleaned.length > 0) {
      onRenameBoard(boardId, cleaned);
    }
  };

  const handleStartDrag = (payload: DragPayload, e: DragEvent) => {
    cancelBoardDrag();
    setConfirmDeleteId(null);
    setRenamingId(null);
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

  const sortedConvsForBind = useMemo(() => {
    const draggedBoard = boardDrag
      ? boards.find((b) => b.boardId === boardDrag.boardId)
      : boards.find((b) => b.boardId === currentBoardId);
    const curBound = draggedBoard?.boundConversationId ?? null;
    return [...convs].sort((a, b) => {
      const aCur = a.conversationId === curBound ? 0 : 1;
      const bCur = b.conversationId === curBound ? 0 : 1;
      if (aCur !== bCur) return aCur - bCur;
      const aPin = a.pinned ? 0 : 1;
      const bPin = b.pinned ? 0 : 1;
      if (aPin !== bPin) return aPin - bPin;
      const aAct = a.activeNativeCount > 0 || a.runState === "RUN_STATE_RUNNING" ? 0 : 1;
      const bAct = b.activeNativeCount > 0 || b.runState === "RUN_STATE_RUNNING" ? 0 : 1;
      if (aAct !== bAct) return aAct - bAct;
      return b.updatedAt - a.updatedAt;
    });
  }, [convs, boardDrag?.boardId, boards, currentBoardId]);

  const cancelBoardDrag = () => {
    boardDragCleanupRef.current?.();
    boardDragCleanupRef.current = null;
    if (dragRafRef.current !== null) {
      window.cancelAnimationFrame(dragRafRef.current);
      dragRafRef.current = null;
    }
    if (boardDragExitTimerRef.current !== null) {
      window.clearTimeout(boardDragExitTimerRef.current);
      boardDragExitTimerRef.current = null;
    }
    pendingBoardDragRef.current = null;
    setBoardDrag(null);
  };

  const handleCardPointerDown = (boardId: string, e: PointerEvent) => {
    if (drag || e.button !== 0 || renamingId === boardId || confirmDeleteId === boardId) {
      return;
    }
    const target = e.target as HTMLElement | null;
    if (
      target?.closest(
        "button, input, textarea, select, a, .gb-node-card, .gb-card-bind-wrap, .gb-card-actions, .gb-overflow-pill, .agy-bind-pop",
      )
    ) {
      return;
    }
    const cardEl = e.currentTarget as HTMLElement;
    const rect = cardEl.getBoundingClientRect();

    // Clean up any stale listener or exit timer first
    boardDragCleanupRef.current?.();
    if (boardDragExitTimerRef.current !== null) {
      window.clearTimeout(boardDragExitTimerRef.current);
      boardDragExitTimerRef.current = null;
    }

    const grabOffsetX = clampNum(e.clientX - rect.left, 0, rect.width);
    const grabOffsetY = clampNum(e.clientY - rect.top, 0, Math.min(rect.height, 232));

    const pending: PendingBoardDrag = {
      boardId,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      cursorX: e.clientX,
      cursorY: e.clientY,
      cardWidth: rect.width,
      cardHeight: Math.min(rect.height, 232),
      grabOffsetX,
      grabOffsetY,
      curX: rect.left,
      curY: rect.top,
      curScale: 1.0,
      curProximity: 0,
      firstFrame: true,
      engaged: false,
      didRefresh: false,
      discrete: {
        boardId,
        cardWidth: rect.width,
        cardHeight: Math.min(rect.height, 232),
        grabOffsetX,
        grabOffsetY,
        topBindOpen: false,
        topBindHover: null,
        reorderTargetId: null,
        dropTopPx: Math.round((headerRef.current?.getBoundingClientRect().bottom ?? 42) + 8),
        exiting: false,
      },
    };
    pendingBoardDragRef.current = pending;

    const applyVisuals = () => {
      const btnRect = headerBindBtnRef.current?.getBoundingClientRect() ?? null;
      const headerRect = headerRef.current?.getBoundingClientRect() ?? null;
      const dropTopPx = Math.round((headerRect?.bottom ?? 42) + 8);
      const clientX = pending.cursorX;
      const clientY = pending.cursorY;

      let proximity = 0;
      let topBindOpen = pending.discrete.topBindOpen;

      if (btnRect) {
        const cx = btnRect.left + btnRect.width / 2;
        const cy = btnRect.top + btnRect.height / 2;
        const dist = Math.hypot(clientX - cx, clientY - cy);
        proximity = smoothstep01(clampNum(1 - dist / 210, 0, 1));

        const inBtnZone =
          clientX >= btnRect.left - 28 &&
          clientX <= btnRect.right + 28 &&
          clientY >= btnRect.top - 20 &&
          clientY <= btnRect.bottom + 20;
        const inTopBand =
          clientY <= (headerRect?.bottom ?? 46) + 14 &&
          Math.abs(clientX - cx) <= 135;

        if (inBtnZone || inTopBand) {
          topBindOpen = true;
        } else if (topBindOpen) {
          const panelRect = topBindPanelRef.current?.getBoundingClientRect() ?? null;
          if (panelRect) {
            const pad = 32;
            const uLeft = Math.min(btnRect.left - 28, panelRect.left) - pad;
            const uRight = Math.max(btnRect.right + 28, panelRect.right) + pad;
            const uTop = Math.min(btnRect.top - 20, panelRect.top) - pad;
            const uBottom = Math.max(btnRect.bottom + 20, panelRect.bottom) + pad;
            topBindOpen =
              clientX >= uLeft &&
              clientX <= uRight &&
              clientY >= uTop &&
              clientY <= uBottom;
          } else {
            topBindOpen = dist <= 108;
          }
        }
      }

      if (topBindOpen && !pending.didRefresh && onRefreshConversations) {
        pending.didRefresh = true;
        void runHeaderBindRefresh(() => onRefreshConversations());
      }

      let topBindHover: string | null = null;
      let reorderTargetId: string | null = null;

      if (topBindOpen && topBindPanelRef.current) {
        const targets = topBindPanelRef.current.querySelectorAll<HTMLElement>(
          "[data-top-bind-target]",
        );
        for (const el of targets) {
          const r = el.getBoundingClientRect();
          if (
            clientX >= r.left &&
            clientX <= r.right &&
            clientY >= r.top &&
            clientY <= r.bottom
          ) {
            topBindHover = el.getAttribute("data-top-bind-target");
            break;
          }
        }
      } else if (!topBindOpen && proximity < 0.45) {
        const cards = document.querySelectorAll<HTMLElement>(".gb-card[data-board-id]");
        for (const el of cards) {
          const id = el.getAttribute("data-board-id");
          if (!id || id === pending.boardId) continue;
          const r = el.getBoundingClientRect();
          if (
            clientX >= r.left &&
            clientX <= r.right &&
            clientY >= r.top &&
            clientY <= r.bottom
          ) {
            reorderTargetId = id;
            break;
          }
        }
      }

      // Only trigger React state update on discrete transitions — zero wobble / lag!
      const prev = pending.discrete;
      if (
        prev.topBindOpen !== topBindOpen ||
        prev.topBindHover !== topBindHover ||
        prev.reorderTargetId !== reorderTargetId ||
        prev.dropTopPx !== dropTopPx
      ) {
        pending.discrete = {
          ...prev,
          topBindOpen,
          topBindHover,
          reorderTargetId,
          dropTopPx,
        };
        setBoardDrag({ ...pending.discrete });
      }

      // Spring-damped 120Hz imperative DOM transform update anchored at grab point
      // Immediately contracts 1.0 -> 0.48 around the cursor; approaching Bind contracts 0.48 -> 0.24
      const targetScale = 0.48 - proximity * 0.24;
      const targetX = clientX - pending.grabOffsetX;
      const targetY = clientY - pending.grabOffsetY;

      if (pending.firstFrame) {
        pending.curX = targetX;
        pending.curY = targetY;
        pending.curScale = 1.0;
        pending.curProximity = proximity;
        pending.firstFrame = false;
      } else {
        pending.curX += (targetX - pending.curX) * 0.42;
        pending.curY += (targetY - pending.curY) * 0.42;
        pending.curScale += (targetScale - pending.curScale) * 0.30;
        pending.curProximity += (proximity - pending.curProximity) * 0.28;
      }

      const cardNode = proxyCardRef.current;
      const chipNode = proxyChipRef.current;
      const p = pending.curProximity;
      const cardOpacity = topBindOpen ? 0 : clampNum(1 - Math.max(0, p - 0.45) / 0.27, 0, 1);
      const chipOpacity = topBindOpen ? 0 : clampNum((p - 0.45) / 0.27, 0, 1);

      if (cardNode) {
        cardNode.style.transformOrigin = `${pending.grabOffsetX.toFixed(1)}px ${pending.grabOffsetY.toFixed(1)}px`;
        cardNode.style.transform = `translate3d(${pending.curX.toFixed(1)}px, ${pending.curY.toFixed(1)}px, 0) scale(${pending.curScale.toFixed(3)})`;
        cardNode.style.opacity = cardOpacity.toFixed(3);
        cardNode.style.borderRadius = `${Math.round(14 + (1 - pending.curScale) * 32)}px`;
      }
      if (chipNode) {
        const chipW = chipNode.offsetWidth || 144;
        const chipX = clampNum(clientX - chipW / 2, 8, Math.max(8, window.innerWidth - chipW - 8));
        const chipY = clampNum(clientY - 14, 8, Math.max(8, window.innerHeight - 38));
        const chipScale = 0.88 + chipOpacity * 0.12;
        chipNode.style.transform = `translate3d(${chipX.toFixed(1)}px, ${chipY.toFixed(1)}px, 0) scale(${chipScale.toFixed(3)})`;
        chipNode.style.opacity = chipOpacity.toFixed(3);
      }

      const settled =
        Math.abs(targetX - pending.curX) < 0.35 &&
        Math.abs(targetY - pending.curY) < 0.35 &&
        Math.abs(targetScale - pending.curScale) < 0.002 &&
        Math.abs(proximity - pending.curProximity) < 0.004;
      if (!settled && pendingBoardDragRef.current === pending) {
        dragRafRef.current = window.requestAnimationFrame(loopFrame);
      }
    };

    const loopFrame = () => {
      dragRafRef.current = null;
      if (pending.engaged && pendingBoardDragRef.current === pending) {
        applyVisuals();
      }
    };

    const scheduleFrame = () => {
      if (dragRafRef.current === null) {
        dragRafRef.current = window.requestAnimationFrame(loopFrame);
      }
    };

    const onMove = (ev: PointerEvent) => {
      if (ev.pointerId !== pending.pointerId) return;
      pending.cursorX = ev.clientX;
      pending.cursorY = ev.clientY;
      if (!pending.engaged) {
        const moved = Math.hypot(ev.clientX - pending.startX, ev.clientY - pending.startY);
        if (moved < 6) return;
        pending.engaged = true;
        setConfirmDeleteId(null);
        setRenamingId(null);
        setBindPopoverBoardId(null);
        setHeaderBindOpen(false);
        setCreateMenuOpen(false);
        setInlineCreateMenuOpen(false);
        try {
          window.getSelection()?.removeAllRanges();
        } catch {
          // ignore
        }
        document.body.classList.add("is-gb-board-dragging");
        setBoardDrag({ ...pending.discrete });
      }
      ev.preventDefault();
      scheduleFrame();
    };

    const finishDrag = (ev: PointerEvent, cancelled: boolean) => {
      if (ev.pointerId !== pending.pointerId) return;
      const wasEngaged = pending.engaged;
      const finalState = pending.discrete;
      cleanup();
      if (dragRafRef.current !== null) {
        window.cancelAnimationFrame(dragRafRef.current);
        dragRafRef.current = null;
      }
      pendingBoardDragRef.current = null;

      if (!wasEngaged) {
        setBoardDrag(null);
        return;
      }
      suppressCardClickUntilRef.current = Date.now() + 260;

      // Soft 160ms retract/fade exit so releasing or cancelling never snaps off-frame
      const cardNode = proxyCardRef.current;
      const chipNode = proxyChipRef.current;
      if (cardNode) {
        cardNode.style.transition =
          "opacity 150ms cubic-bezier(0.22, 1, 0.36, 1), transform 150ms cubic-bezier(0.22, 1, 0.36, 1)";
        cardNode.style.opacity = "0";
        cardNode.style.transform = `translate3d(${pending.curX.toFixed(1)}px, ${pending.curY.toFixed(1)}px, 0) scale(${(pending.curScale * 0.94).toFixed(3)})`;
      }
      if (chipNode) {
        chipNode.style.transition = "opacity 140ms cubic-bezier(0.22, 1, 0.36, 1)";
        chipNode.style.opacity = "0";
      }
      setBoardDrag({ ...finalState, exiting: true });
      if (boardDragExitTimerRef.current !== null) {
        window.clearTimeout(boardDragExitTimerRef.current);
      }
      boardDragExitTimerRef.current = window.setTimeout(() => {
        boardDragExitTimerRef.current = null;
        setBoardDrag((cur) => (cur?.exiting ? null : cur));
      }, 160);

      if (cancelled) return;

      if (finalState.topBindOpen && finalState.topBindHover) {
        if (finalState.topBindHover === "unlink") {
          onUnbindBoard(finalState.boardId);
          pulseBoardBind(finalState.boardId);
        } else if (finalState.topBindHover.startsWith("conv:")) {
          const cid = finalState.topBindHover.slice("conv:".length);
          const conv = convs.find((c) => c.conversationId === cid);
          if (conv) {
            onBindBoard(finalState.boardId, conv);
            pulseBoardBind(finalState.boardId);
          }
        }
      } else if (finalState.reorderTargetId) {
        commitBoardReorder(finalState.boardId, finalState.reorderTargetId);
      }
    };

    const onUp = (ev: PointerEvent) => finishDrag(ev, false);
    const onCancel = (ev: PointerEvent) => finishDrag(ev, true);

    const cleanup = () => {
      document.body.classList.remove("is-gb-board-dragging");
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
    };

    boardDragCleanupRef.current = cleanup;
    window.addEventListener("pointermove", onMove, { passive: false });
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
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
    const isBoardDragging = Boolean(boardDrag && !boardDrag.exiting && boardDrag.boardId === board.boardId);
    const isReorderOver =
      boardDrag !== null && !boardDrag.exiting && boardDrag.reorderTargetId === board.boardId;
    const isCardHoveredByDrag = Boolean(drag && hoverBoardId === board.boardId);
    const isNeutralDrop =
      dropTarget?.boardId === board.boardId &&
      dropTarget.parent === null &&
      canDropNode(board.boardId, null, altPressed);
    const allNodes = board.nodes ?? [];
    const sortedAll = [...allNodes].sort((a, b) => {
      const aAct = isActiveStatus(a.status) ? 1 : 0;
      const bAct = isActiveStatus(b.status) ? 1 : 0;
      if (aAct !== bAct) return bAct - aAct;
      const aEng = a.engine === "agy_native" ? 1 : 0;
      const bEng = b.engine === "agy_native" ? 1 : 0;
      if (aEng !== bEng) return aEng - bEng;
      if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
      return a.handle.localeCompare(b.handle);
    });
    const hasBoardPi = sortedAll.some((n) => n.engine !== "agy_native");
    const boardEffectiveNow = hoverFrozenByBoard[board.boardId] ?? now;
    const isNativeExpanded = Boolean(expandedNativeCardIds[board.boardId]);
    const {
      piNodes: piNodesAll,
      activeOrRecentNative,
      stackableNative,
      stackedNative,
    } = partitionNativeStackNodes(sortedAll, {
      hasBoardPi,
      nowMs: boardEffectiveNow,
      manuallyExpanded: isNativeExpanded,
    });
    const sorted =
      stackedNative.length > 0
        ? [...piNodesAll, ...activeOrRecentNative]
        : sortedAll;
    const isCardExpanded = Boolean(expandedCardIds[board.boardId]);
    const nodes = allNodes;
    const { agy: agyAll, direct: directAll } = groupBoardNodes(sorted);
    // Row budget: AGY group (incl. its native deck row) first, Pi keeps >= 2 rows, rest -> "+N more".
    const agyHasNativeStack = stackedNative.length > 0;
    const deckRows = agyHasNativeStack ? 1 : 0;
    const { agyShown, directShown } = allocateMiniRows(
      agyAll.length,
      directAll.length,
      deckRows,
      isCardExpanded,
    );
    const agy = agyAll.slice(0, agyShown);
    const direct = directAll.slice(0, directShown);
    const overflowNodes = [
      ...agyAll.slice(agyShown),
      ...directAll.slice(directShown),
    ].map((entry) => entry.node);
    const collapsedBudget = allocateMiniRows(agyAll.length, directAll.length, deckRows, false);
    const canShowLess =
      isCardExpanded &&
      agyAll.length + directAll.length > collapsedBudget.agyShown + collapsedBudget.directShown;
    const agyHubCount = agyAll.length + stackedNative.length;
    const directHubCount = directAll.length;
    const showAgyGroup = agy.length > 0 || agyHasNativeStack;
    const updatedLabel = formatRelativeTime(board.updatedAt, now);
    const boardWsBase = folderBasenameCompact(board.workspaceCwd);
    const boardWsLabel =
      boardWsBase && boardWsBase.toLowerCase() !== board.title.trim().toLowerCase()
        ? boardWsBase
        : "";
    const boundId = board.boundConversationId ?? null;
    const boundState = board.boundConversationState ?? "unknown";
    const boundStale = Boolean(
      boundId && (boundState === "archived" || boundState === "deleted" || board.boundConversationStale),
    );
    const boundDeleted = Boolean(boundId && boundState === "deleted");
    const boundTitle = board.boundConversationTitle || (boundId ? boundId.slice(0, 8) : null);
    const isBindPopOpen = bindPopoverBoardId === board.boardId;
    const isJustBound = justBoundId === board.boardId;

    return (
      <div
        key={board.boardId}
        data-board-id={board.boardId}
        class={`gb-card${isCardExpanded ? " is-card-expanded" : ""}${isCurrent ? " is-current" : ""}${isJustCreated ? " is-just-created" : ""}${isJustBound ? " is-just-bound" : ""}${isRenaming ? " is-renaming" : ""}${isBindPopOpen ? " has-bind-open" : ""}${isBoardDragging ? " is-board-dragging" : ""}${isReorderOver ? " is-reorder-target" : ""}${isNeutralDrop ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
        onPointerDown={(e) => handleCardPointerDown(board.boardId, e)}
        onClick={() => {
          if (Date.now() < suppressCardClickUntilRef.current) return;
          if (!isRenaming && !isConfirming) {
            onSelectBoard(board.boardId);
          }
        }}
        onDragOver={(e) => {
          if (drag) {
            if (e.altKey !== altPressed) setAltPressed(e.altKey);
            e.preventDefault();
            if (hoverBoardId !== board.boardId) setHoverBoardId(board.boardId);
            if (!dropTarget || dropTarget.boardId !== board.boardId) {
              setDropTarget({ boardId: board.boardId, parent: null, via: "card" });
            }
          }
        }}
        onDragLeave={(e) => {
          const related = e.relatedTarget as Node | null;
          if (related && (e.currentTarget as HTMLElement).contains(related)) return;
          if (dropTarget?.boardId === board.boardId) setDropTarget(null);
          if (hoverBoardId === board.boardId) setHoverBoardId(null);
        }}
        onDrop={(e) => {
          if (drag) {
            executeNodeDrop(board.boardId, null, e);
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
                <span
                  class="gb-card-title"
                  title="Double-click to rename"
                  onDblClick={(e) => {
                    e.stopPropagation();
                    setConfirmDeleteId(null);
                    setRenameDraft(board.title);
                    setRenamingId(board.boardId);
                  }}
                >
                  {board.title}
                </span>
                {boardWsLabel ? (
                  <span class="gb-card-ws" aria-label={`Workspace ${boardWsLabel}`}>
                    {boardWsLabel}
                  </span>
                ) : null}
                {updatedLabel ? (
                  <span class="gb-card-updated">{updatedLabel}</span>
                ) : null}
                {boundDeleted ? (
                  <span
                    class="gb-parent-warn-pill is-deleted"
                    title="Bound AGY conversation was deleted — will archive after active tasks finish"
                  >
                    Deleted
                  </span>
                ) : boundStale ? (
                  <span
                    class="gb-parent-warn-pill is-archived"
                    title="Bound AGY conversation is archived — will archive after active tasks finish"
                  >
                    Archived
                  </span>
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
                  data-tip="Cancel"
                  aria-label="Cancel delete"
                  onClick={() => setConfirmDeleteId(null)}
                >
                  <CloseIcon size={13} />
                </button>
                <button
                  type="button"
                  class="pi-del-confirm-pill"
                  data-tip="Confirm delete board"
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
                        engine: n.engine ?? "pi",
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
                    data-tip={isCurrent ? "Rename board (Space)" : "Rename board"}
                    aria-label={`Rename ${board.title}`}
                    onClick={() => {
                      setConfirmDeleteId(null);
                      setRenameDraft(board.title);
                      setRenamingId(board.boardId);
                    }}
                  >
                    <PencilIcon size={13} />
                  </button>
                  {onArchiveBoard ? (
                    <button
                      type="button"
                      class="gb-card-act-btn"
                      data-tip="Archive board"
                      aria-label={`Archive ${board.title}`}
                      onClick={() => {
                        setRenamingId(null);
                        setConfirmDeleteId(null);
                        onArchiveBoard(board.boardId);
                      }}
                    >
                      <ArchiveIcon size={13} />
                    </button>
                  ) : null}
                  <button
                    type="button"
                    class="gb-card-act-btn is-del"
                    data-tip="Delete board"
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

        <div
          class={`gb-mini-topo${showAgyGroup && direct.length > 0 ? " is-dual-hub" : ""}`}
          onMouseLeave={() => {
            if (hoverFrozenByBoard[board.boardId] !== undefined) {
              setHoverFrozenByBoard((prev) => {
                const copy = { ...prev };
                delete copy[board.boardId];
                return copy;
              });
            }
          }}
        >
          {!showAgyGroup && direct.length === 0 ? (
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
              {showAgyGroup ? (
                <MiniGroup
                  kind="agy"
                  boardId={board.boardId}
                  nodes={agy}
                  nativeStack={agyHasNativeStack ? stackedNative : null}
                  hubCount={agyHubCount}
                  now={now}
                  draggingNodeId={drag?.nodeId ?? null}
                  isDropHighlight={
                    dropTarget?.boardId === board.boardId &&
                    dropTarget.parent === "agy" &&
                    dropTarget.via === "branch"
                  }
                  altPressed={altPressed}
                  onOpenNode={onOpenNode}
                  onExpandNative={() =>
                    setExpandedNativeCardIds((prev) => ({
                      ...prev,
                      [board.boardId]: true,
                    }))
                  }
                  onHoverNativeStart={() => {
                    if (hoverFrozenByBoard[board.boardId] === undefined) {
                      setHoverFrozenByBoard((prev) => ({
                        ...prev,
                        [board.boardId]: now,
                      }));
                    }
                  }}
                  onHoverNativeEnd={() => {
                    setHoverFrozenByBoard((prev) => {
                      if (prev[board.boardId] === undefined) return prev;
                      const copy = { ...prev };
                      delete copy[board.boardId];
                      return copy;
                    });
                  }}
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
                      dropTarget.parent !== "agy" ||
                      dropTarget.via !== "branch"
                    ) {
                      setDropTarget({ boardId: board.boardId, parent: "agy", via: "branch" });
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
                  hubCount={directHubCount}
                  now={now}
                  draggingNodeId={drag?.nodeId ?? null}
                  isDropHighlight={
                    dropTarget?.boardId === board.boardId &&
                    dropTarget.parent === "direct" &&
                    dropTarget.via === "branch"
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
                      dropTarget.parent !== "direct" ||
                      dropTarget.via !== "branch"
                    ) {
                      setDropTarget({ boardId: board.boardId, parent: "direct", via: "branch" });
                    }
                  }}
                  onBranchDrop={(e) => executeNodeDrop(board.boardId, "direct", e)}
                />
              ) : null}
              {isNativeExpanded && stackableNative.length > 0 ? (
                <button
                  type="button"
                  class="gb-overflow-pill"
                  onClick={(e) => {
                    e.stopPropagation();
                    setExpandedNativeCardIds((prev) => ({
                      ...prev,
                      [board.boardId]: false,
                    }));
                  }}
                >
                  <AntigravityHubIcon size={11} />
                  <span class="gb-overflow-count">Stack {stackableNative.length} native</span>
                </button>
              ) : null}
              {overflowNodes.length > 0 ? (
                <button
                  type="button"
                  class="gb-overflow-pill"
                  onClick={(e) => {
                    e.stopPropagation();
                    setExpandedCardIds((prev) => ({
                      ...prev,
                      [board.boardId]: true,
                    }));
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
              ) : canShowLess ? (
                <button
                  type="button"
                  class="gb-overflow-pill"
                  onClick={(e) => {
                    e.stopPropagation();
                    setExpandedCardIds((prev) => ({
                      ...prev,
                      [board.boardId]: false,
                    }));
                  }}
                >
                  <span class="gb-overflow-count">Show less</span>
                </button>
              ) : null}
            </>
          )}
        </div>

        <div class="gb-card-bottom-slot">
          <div
            class={`gb-card-footer${isCardHoveredByDrag && drag ? " is-hidden-for-dock" : ""}`}
            onClick={(e) => e.stopPropagation()}
          >
            <span class="gb-card-path" title={board.workspaceCwd}>
              {board.workspaceCwd ? shortenWorkspacePath(board.workspaceCwd) : ""}
            </span>
            <div class="gb-card-bind-wrap">
              <button
                type="button"
                class={`gb-bind-icon-btn${boundId ? " is-linked" : " is-unlinked"}${boundDeleted ? " is-deleted" : boundStale ? " is-stale" : ""}${isJustBound ? " is-just-bound" : ""}`}
                data-tip={
                  boundId
                    ? boundDeleted
                      ? `Deleted AGY conversation: ${boundTitle} — click to rebind or unbind`
                      : boundStale
                        ? `Archived AGY conversation: ${boundTitle} — click to rebind or unbind`
                        : `Bound to AGY: ${boundTitle} (${boundId.slice(0, 8)}) — click to manage`
                    : "Standalone board — click to bind an AGY conversation"
                }
                aria-label={
                  boundId
                    ? boundDeleted
                      ? `Deleted AGY binding ${boundTitle}`
                      : boundStale
                        ? `Archived AGY binding ${boundTitle}`
                        : `Bound to AGY ${boundTitle}`
                    : `Bind ${board.title} to AGY conversation`
                }
                onClick={() =>
                  setBindPopoverBoardId((cur) =>
                    cur === board.boardId ? null : board.boardId,
                  )
                }
              >
                <DynamicLinkIcon linked={Boolean(boundId)} size={12} />
              </button>
              {isBindPopOpen ? (
                <AgyBindPopover
                  conversations={convs}
                  currentBoundConversationId={boundId}
                  currentBoundStale={boundStale}
                  currentBoundState={boundState}
                  currentBoardId={board.boardId}
                  currentWorkspaceCwd={board.workspaceCwd}
                  align="left"
                  direction="up"
                  onSelectConversation={(conv) => {
                    onBindBoard(board.boardId, conv);
                    pulseBoardBind(board.boardId);
                  }}
                  onUnbind={
                    boundId
                      ? () => {
                          onUnbindBoard(board.boardId);
                          pulseBoardBind(board.boardId);
                        }
                      : undefined
                  }
                  onRefresh={onRefreshConversations}
                  onHideConversation={onHideConversation}
                  onRestoreHidden={onRestoreHidden}
                  onClose={() => setBindPopoverBoardId(null)}
                />
              ) : null}
            </div>
          </div>

          {/* Bottom split Move to [icon] dock overlaid in-place with zero height shift */}
          {drag ? (
            <div
              class={`gb-parent-dock${isCardHoveredByDrag ? " is-visible" : ""}`}
              aria-hidden={!isCardHoveredByDrag}
              onClick={(e) => e.stopPropagation()}
            >
              <div
                class={`gb-parent-slot${dropTarget?.boardId === board.boardId && dropTarget.parent === "agy" && dropTarget.via === "dock" ? (altPressed ? " is-fork" : " is-move") : ""}`}
                onDragOver={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  if (e.altKey !== altPressed) setAltPressed(e.altKey);
                  if (hoverBoardId !== board.boardId) setHoverBoardId(board.boardId);
                  setDropTarget({ boardId: board.boardId, parent: "agy", via: "dock" });
                }}
                onDrop={(e) => executeNodeDrop(board.boardId, "agy", e)}
              >
                <span>{altPressed ? "Fork to" : "Move to"}</span>
                <AntigravityHubIcon size={14} />
              </div>
              <div
                class={`gb-parent-slot${dropTarget?.boardId === board.boardId && dropTarget.parent === "direct" && dropTarget.via === "dock" ? (altPressed ? " is-fork" : " is-move") : ""}`}
                onDragOver={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  if (e.altKey !== altPressed) setAltPressed(e.altKey);
                  if (hoverBoardId !== board.boardId) setHoverBoardId(board.boardId);
                  setDropTarget({ boardId: board.boardId, parent: "direct", via: "dock" });
                }}
                onDrop={(e) => executeNodeDrop(board.boardId, "direct", e)}
              >
                <span>{altPressed ? "Fork to" : "Move to"}</span>
                <DirectHubIcon size={14} />
              </div>
            </div>
          ) : null}
        </div>
      </div>
    );
  };

  const activeBoardObj = activeBoards.find((b) => b.boardId === currentBoardId) ?? null;
  const activeBoardBoundId = activeBoardObj?.boundConversationId ?? null;
  const activeBoardBoundState = activeBoardObj?.boundConversationState ?? "unknown";
  const activeBoardBoundStale = Boolean(
    activeBoardBoundId &&
      (activeBoardBoundState === "archived" ||
        activeBoardBoundState === "deleted" ||
        activeBoardObj?.boundConversationStale),
  );
  const activeBoardBoundDeleted = Boolean(
    activeBoardBoundId && activeBoardBoundState === "deleted",
  );
  const hasUnboundActiveNative = convs.some(
    (c) => !c.boundBoardId && c.activeNativeCount > 0,
  );
  const activeBoardDrag = boardDrag && !boardDrag.exiting ? boardDrag : null;
  const draggedBoardObj = boardDrag
    ? boards.find((b) => b.boardId === boardDrag.boardId) ?? null
    : null;
  const draggedBoundId = draggedBoardObj?.boundConversationId ?? null;

  return (
    <div class={`gb-view${activeBoardDrag ? " is-dragging-board" : ""}`}>
      <header ref={headerRef} class="gb-header">
        <div class="gb-header-left">
          <button
            type="button"
            class="pi-icon-btn gb-home-btn"
            data-tip="Return to current board (Esc / ⌥])"
            aria-label="Global boards overview"
            onClick={() => onCloseGlobal?.()}
          >
            <GridOverviewIcon size={15} />
          </button>
          <span class="gb-header-count">
            {showArchived
              ? `${archivedBoards.length} archived`
              : `${activeBoards.length} ${activeBoards.length === 1 ? "board" : "boards"}`}
          </span>
          {!showArchived ? (
            <div class="gb-filter-pills" role="tablist" aria-label="Filter boards">
              {(["all", "linked", "standalone"] as const).map((f) => (
                <button
                  key={f}
                  type="button"
                  role="tab"
                  aria-selected={boardFilter === f}
                  class={`gb-filter-pill${boardFilter === f ? " is-active" : ""}`}
                  onClick={() => setBoardFilter(f)}
                >
                  {f === "all" ? "All" : f === "linked" ? "Linked" : "Standalone"}
                </button>
              ))}
            </div>
          ) : null}
          {drag ? (
            <span class={`gb-drag-mode-pill${altPressed ? " is-fork" : ""}`}>
              {altPressed ? `Fork @${drag.handle}` : `Move @${drag.handle} · ⌥ Fork`}
            </span>
          ) : null}
        </div>

        <div class="gb-header-center">
          <div class="gb-header-bind-wrap" onMouseDown={(e) => e.stopPropagation()}>
            <button
              ref={headerBindBtnRef}
              type="button"
              class={`gb-header-bind-btn${
                activeBoardDrag && draggedBoardObj
                  ? activeBoardDrag.topBindOpen
                    ? " is-drag-engaged"
                    : " is-drag-ready"
                  : activeBoardBoundId
                    ? activeBoardBoundDeleted
                      ? " is-deleted"
                      : activeBoardBoundStale
                        ? " is-stale"
                        : " is-linked"
                    : " is-unlinked"
              }${justBoundId && justBoundId === currentBoardId ? " is-just-bound" : ""}`}
              data-tip={
                activeBoardObj
                  ? activeBoardBoundId
                    ? activeBoardBoundDeleted
                      ? `Current board binding deleted — click or drag any card here to rebind/unlink`
                      : activeBoardBoundStale
                        ? `Current board binding archived — click or drag any card here to rebind/unlink`
                        : `Bound to AGY: ${activeBoardObj.boundConversationTitle || activeBoardBoundId.slice(0, 8)} — click or drag any card here`
                    : "Click to bind current board, or drag any board card up here"
                  : "Bind a board to an AGY conversation"
              }
              aria-label="Bind board to AGY conversation"
              aria-haspopup="dialog"
              aria-expanded={headerBindOpen || Boolean(activeBoardDrag?.topBindOpen)}
              onClick={() => {
                if (activeBoardDrag || !activeBoardObj) return;
                setHeaderBindOpen((v) => !v);
              }}
            >
              <DynamicLinkIcon
                linked={
                  activeBoardDrag && draggedBoardObj
                    ? Boolean(draggedBoundId)
                    : Boolean(activeBoardBoundId)
                }
                size={12}
              />
              <span class="gb-header-bind-label">
                {activeBoardDrag?.topBindOpen && draggedBoardObj
                  ? draggedBoundId
                    ? `Rebind / Unlink · ${draggedBoardObj.title}`
                    : `Bind · ${draggedBoardObj.title}`
                  : "Bind"}
              </span>
              {!activeBoardDrag && !activeBoardBoundId && hasUnboundActiveNative ? (
                <span class="gb-header-bind-dot" aria-label="Unbound active native subagents" />
              ) : null}
            </button>

            {headerBindOpen && activeBoardObj && !boardDrag ? (
              <AgyBindPopover
                conversations={convs}
                currentBoundConversationId={activeBoardBoundId}
                currentBoundStale={activeBoardBoundStale}
                currentBoundState={activeBoardBoundState}
                currentBoardId={activeBoardObj.boardId}
                currentWorkspaceCwd={activeBoardObj.workspaceCwd}
                align="center"
                direction="down"
                onSelectConversation={(conv) => {
                  onBindBoard(activeBoardObj.boardId, conv);
                  pulseBoardBind(activeBoardObj.boardId);
                }}
                onUnbind={
                  activeBoardBoundId
                    ? () => {
                        onUnbindBoard(activeBoardObj.boardId);
                        pulseBoardBind(activeBoardObj.boardId);
                      }
                    : undefined
                }
                onRefresh={onRefreshConversations}
                onHideConversation={onHideConversation}
                onRestoreHidden={onRestoreHidden}
                onClose={() => setHeaderBindOpen(false)}
              />
            ) : null}

            {boardDrag?.topBindOpen && draggedBoardObj ? (
              <div
                ref={topBindPanelRef}
                class={`gb-top-bind-drop-panel${boardDrag.exiting ? " is-exiting" : ""}`}
                style={{ "--gb-drop-top": `${boardDrag.dropTopPx}px` } as JSX.CSSProperties}
                role="dialog"
                aria-label={`Bind ${draggedBoardObj.title} to AGY conversation`}
              >
                <div class="agy-bind-pop-header">
                  <AntigravityHubIcon size={13} />
                  <span class="agy-bind-pop-title">
                    {draggedBoundId
                      ? `Rebind "${draggedBoardObj.title}"`
                      : `Bind "${draggedBoardObj.title}"`}
                  </span>
                  {headerBindPhase !== "idle" ? (
                    <span
                      class={`agy-bind-refresh-btn is-${headerBindPhase}`}
                      role="status"
                      aria-live="polite"
                      aria-label={
                        headerBindPhase === "spinning"
                          ? "Refreshing AGY conversations"
                          : headerBindPhase === "done"
                            ? "Refreshed"
                            : "Refresh failed"
                      }
                    >
                      <RefreshGlyph phase={headerBindPhase} size={11} />
                    </span>
                  ) : null}
                </div>

                {draggedBoundId ? (
                  <div
                    data-top-bind-target="unlink"
                    class={`gb-top-bind-unlink-row${boardDrag.topBindHover === "unlink" ? " is-drop-hover" : ""}`}
                  >
                    <DynamicLinkIcon linked={true} size={12} />
                    <span>Unlink from current AGY conversation</span>
                  </div>
                ) : null}

                <div class="agy-bind-list">
                  {sortedConvsForBind.length === 0 ? (
                    <div class="agy-bind-empty">
                      No active unarchived AGY conversations.
                    </div>
                  ) : (
                    sortedConvsForBind.map((conv) => {
                      const isCurrent = conv.conversationId === draggedBoundId;
                      const boundOther =
                        Boolean(conv.boundBoardId) &&
                        conv.boundBoardId !== draggedBoardObj.boardId;
                      const isActive =
                        conv.activeNativeCount > 0 ||
                        conv.runState === "RUN_STATE_RUNNING";
                      const wsName = folderBasenameCompact(conv.workspaceCwd);
                      const isHover =
                        boardDrag.topBindHover === `conv:${conv.conversationId}`;
                      return (
                        <div
                          key={conv.conversationId}
                          data-top-bind-target={`conv:${conv.conversationId}`}
                          class={`agy-bind-row${isCurrent ? " is-current" : ""}${boundOther ? " is-other" : ""}${isHover ? " is-drop-hover" : ""}`}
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
                                <span class="agy-bind-bound-pill">
                                  {conv.boundBoardTitle || "bound"}
                                </span>
                              ) : null}
                            </div>
                            <div class="agy-bind-row-meta">
                              {wsName ? <span>{wsName}</span> : null}
                              {conv.nativeSubagentCount > 0 ? (
                                <span>{conv.nativeSubagentCount} native</span>
                              ) : null}
                              {conv.updatedAt > 0 ? (
                                <span>{formatAgeShort(conv.updatedAt, now)}</span>
                              ) : null}
                            </div>
                          </div>
                        </div>
                      );
                    })
                  )}
                </div>
              </div>
            ) : null}
          </div>
        </div>

        <div class="gb-header-actions">
          {archivedBoards.length > 0 ? (
            <button
              type="button"
              class={`gb-archived-toggle${showArchived ? " is-active" : ""}`}
              aria-pressed={showArchived}
              data-tip={showArchived ? "Back to active boards" : "View archived boards"}
              onClick={() => {
                setConfirmDeleteId(null);
                setConfirmPrune(false);
                setShowArchived((v) => !v);
              }}
            >
              <ArchiveIcon size={12} />
              <span>Archived {archivedBoards.length}</span>
            </button>
          ) : null}
          {!showArchived && emptyCount > 0 ? (
            confirmPrune ? (
              <div class="pi-del-confirm-icons">
                <button
                  type="button"
                  class="pi-del-cancel-btn"
                  data-tip="Cancel"
                  aria-label="Cancel prune empty boards"
                  onClick={() => setConfirmPrune(false)}
                >
                  <CloseIcon size={13} />
                </button>
                <button
                  type="button"
                  class="pi-del-confirm-pill"
                  data-tip="Confirm prune empty boards"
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
                data-tip="Delete empty boards"
                onClick={() => {
                  setConfirmDeleteId(null);
                  setConfirmPrune(true);
                }}
              >
                Prune empty ({emptyCount})
              </button>
            )
          ) : null}
          {!currentPageHasNewSlot ? (
            <div class="gb-create-wrap" onMouseDown={(e) => e.stopPropagation()}>
              <button
                type="button"
                class="pi-icon-btn"
                data-tip="New board (⌘N)"
                aria-label="Create new board"
                aria-haspopup="menu"
                aria-expanded={createMenuOpen}
                onClick={() => {
                  if (convs.some((c) => !c.boundBoardId)) {
                    setCreateMenuOpen((v) => !v);
                  } else {
                    void triggerCreateBoard();
                  }
                }}
              >
                <PlusIcon size={16} />
              </button>
              {createMenuOpen ? (
                <div class="gb-create-menu" role="menu" onClick={(e) => e.stopPropagation()}>
                  <button
                    type="button"
                    class="gb-create-menu-item"
                    onClick={() => void triggerCreateBoard()}
                  >
                    <DirectHubIcon size={13} />
                    <span>Standalone Pi board</span>
                  </button>
                  {convs.filter((c) => !c.boundBoardId).slice(0, 6).length > 0 ? (
                    <>
                      <div class="gb-create-menu-sep">Bind to AGY conversation</div>
                      {convs
                        .filter((c) => !c.boundBoardId)
                        .slice(0, 6)
                        .map((conv) => (
                          <button
                            key={conv.conversationId}
                            type="button"
                            class="gb-create-menu-item"
                            onClick={() => void triggerCreateBoard(conv)}
                          >
                            <AntigravityHubIcon size={13} />
                            <span class="gb-create-menu-title">{conv.title}</span>
                            {conv.activeNativeCount > 0 ? (
                              <span class="gb-create-menu-badge">{conv.activeNativeCount} live</span>
                            ) : null}
                          </button>
                        ))}
                    </>
                  ) : null}
                </div>
              ) : null}
            </div>
          ) : null}
          <button
            type="button"
            class="pi-icon-btn"
            data-tip="Session History (⌘K)"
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
          {showArchived ? (
            <section class="gb-page" aria-label="Archived boards">
              <div class="gb-grid">
                {archivedBoards.map((board) => {
                  const isConfirming = confirmDeleteId === board.boardId;
                  const reason = board.archiveReason ?? "manual";
                  const needsUnbind =
                    reason === "agy_archived" || reason === "agy_deleted";
                  const reasonLabel =
                    reason === "agy_deleted"
                      ? "Deleted"
                      : reason === "agy_archived"
                        ? "Archived"
                        : "Manual";
                  const reasonCls =
                    reason === "agy_deleted"
                      ? "is-agy-deleted"
                      : reason === "agy_archived"
                        ? "is-agy-archived"
                        : "is-manual";
                  const archNodes = board.nodes ?? [];
                  const archTime = formatRelativeTime(
                    board.archivedAt ?? board.updatedAt,
                    now,
                  );
                  return (
                    <div
                      key={board.boardId}
                      data-board-id={board.boardId}
                      class="gb-card is-archived"
                    >
                      <div class="gb-card-header">
                        <div class="gb-card-title-wrap">
                          <span class="gb-card-title">{board.title}</span>
                          {folderBasenameCompact(board.workspaceCwd) &&
                          folderBasenameCompact(board.workspaceCwd).toLowerCase() !==
                            board.title.trim().toLowerCase() ? (
                            <span class="gb-card-ws">{folderBasenameCompact(board.workspaceCwd)}</span>
                          ) : null}
                          <span class={`gb-archive-reason-pill ${reasonCls}`}>
                            {reasonLabel}
                          </span>
                          {archTime ? (
                            <span class="gb-card-updated">{archTime}</span>
                          ) : null}
                        </div>
                        <div
                          class="gb-card-right-slot"
                          onClick={(e) => e.stopPropagation()}
                        >
                          <div class="gb-card-status">
                            {archNodes.length > 0 ? (
                              <BoardStatusCapsule
                                items={archNodes.map((n) => ({
                                  status: n.status,
                                  activityKind: n.activityKind,
                                  engine: n.engine ?? "pi",
                                }))}
                                compact={true}
                              />
                            ) : (
                              <span class="gb-card-empty-badge">Empty</span>
                            )}
                          </div>
                        </div>
                      </div>

                      <div class="gb-archived-body">
                        {archNodes.length > 0 ? (
                          <div class="gb-archived-nodes">
                            {archNodes.slice(0, 4).map((n) => (
                              <div key={n.nodeId} class="gb-archived-node-row">
                                {n.engine === "agy_native" ? (
                                  <AntigravityHubIcon size={12} />
                                ) : (
                                  <BrandIcon brand={n.brand} size={12} />
                                )}
                                <span class="gb-archived-node-name">
                                  {n.displayName?.trim() || `@${n.handle}`}
                                </span>
                                <span class="gb-archived-node-model">
                                  {n.engine === "agy_native"
                                    ? formatNativeModelMeta(n.model, n.subagentType).model
                                    : shortModelName(n.model)}
                                </span>
                              </div>
                            ))}
                            {archNodes.length > 4 ? (
                              <div class="gb-archived-node-more">
                                +{archNodes.length - 4} more
                              </div>
                            ) : null}
                          </div>
                        ) : (
                          <span class="gb-archived-empty-copy">
                            No saved Pi nodes on this board.
                          </span>
                        )}
                      </div>

                      <div
                        class="gb-card-footer gb-archived-footer"
                        onClick={(e) => e.stopPropagation()}
                      >
                        <span class="gb-card-path" title={board.workspaceCwd}>
                          {board.workspaceCwd
                            ? shortenWorkspacePath(board.workspaceCwd)
                            : ""}
                        </span>
                        <div class="gb-archived-actions">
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
                              {onRestoreBoard ? (
                                <button
                                  type="button"
                                  class="gb-restore-btn"
                                  title={
                                    needsUnbind
                                      ? "Unbind from AGY and restore as a standalone board"
                                      : "Restore board"
                                  }
                                  onClick={() =>
                                    onRestoreBoard(board.boardId, needsUnbind)
                                  }
                                >
                                  <RetryIcon size={11} />
                                  <span>
                                    {needsUnbind ? "Unbind & Restore" : "Restore"}
                                  </span>
                                </button>
                              ) : null}
                              <button
                                type="button"
                                class="gb-card-act-btn is-del"
                                title="Delete board permanently (Pi .jsonl history is kept)"
                                aria-label={`Delete ${board.title}`}
                                onClick={() => setConfirmDeleteId(board.boardId)}
                              >
                                <TrashIcon size={13} />
                              </button>
                            </>
                          )}
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            </section>
          ) : isFilterEmpty ? (
            <section class="gb-page" aria-label="Filtered boards empty state">
              <div class="gb-filter-empty">
                <span class="gb-filter-empty-title">
                  {boardFilter === "linked"
                    ? "No linked boards yet"
                    : "No standalone boards"}
                </span>
                <span class="gb-filter-empty-sub">
                  {boardFilter === "linked"
                    ? "Bind a board to a live Antigravity conversation to see it here."
                    : "Unbind a board or create a new standalone board."}
                </span>
                <button
                  type="button"
                  class="gb-filter-empty-btn"
                  onClick={() => setBoardFilter("all")}
                >
                  Show all ({activeBoards.length})
                </button>
              </div>
            </section>
          ) : pages.map((slots, pageIdx) => {
            return (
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
                                  {previewNodes.map((n) =>
                                    n.engine === "agy_native" ? (
                                      <AntigravityHubIcon key={n.nodeId} size={13} />
                                    ) : (
                                      <BrandIcon key={n.nodeId} brand={n.brand} size={13} />
                                    ),
                                  )}
                                  <span class="gb-deck-thumb-count">
                                    {b.nodeCount === 0 ? "Empty" : b.nodeCount}
                                  </span>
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
                  const unboundConvs = convs.filter((c) => !c.boundBoardId).slice(0, 6);
                  return (
                    <div
                      key="new-board"
                      class="gb-new-card-wrap"
                      onMouseDown={(e) => e.stopPropagation()}
                    >
                      <button
                        type="button"
                        class={`gb-new-card${dropTarget?.boardId === "__new__" ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
                        onClick={() => {
                          if (unboundConvs.length > 0) {
                            setInlineCreateMenuOpen((v) => !v);
                          } else {
                            void triggerCreateBoard();
                          }
                        }}
                        onDragOver={(e) => {
                          if (!drag) return;
                          e.preventDefault();
                          if (e.altKey !== altPressed) setAltPressed(e.altKey);
                          setDropTarget({ boardId: "__new__", parent: null, via: "card" });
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
                      {inlineCreateMenuOpen && unboundConvs.length > 0 ? (
                        <div
                          class="gb-create-menu is-inline-card"
                          role="menu"
                          onClick={(e) => e.stopPropagation()}
                        >
                          <button
                            type="button"
                            class="gb-create-menu-item"
                            onClick={() => void triggerCreateBoard()}
                          >
                            <DirectHubIcon size={13} />
                            <span>Standalone Pi board</span>
                          </button>
                          <div class="gb-create-menu-sep">Bind to AGY conversation</div>
                          {unboundConvs.map((conv) => (
                            <button
                              key={conv.conversationId}
                              type="button"
                              class="gb-create-menu-item"
                              onClick={() => void triggerCreateBoard(conv)}
                            >
                              <AntigravityHubIcon size={13} />
                              <span class="gb-create-menu-title">{conv.title}</span>
                              {conv.activeNativeCount > 0 ? (
                                <span class="gb-create-menu-badge">
                                  {conv.activeNativeCount} live
                                </span>
                              ) : null}
                            </button>
                          ))}
                        </div>
                      ) : null}
                    </div>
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

      {boardDrag && draggedBoardObj ? (() => {
        const nodeCount = draggedBoardObj.nodeCount;
        const allNodes = draggedBoardObj.nodes ?? [];
        const previewNodes = allNodes.slice(0, 3);
        const boundOk = Boolean(draggedBoardObj.boundConversationId);
        return (
          <div class={`gb-board-drag-layer${boardDrag.exiting ? " is-exiting" : ""}`} aria-hidden="true">
            <div
              ref={proxyCardRef}
              class="gb-board-drag-card-proxy"
              style={{
                width: `${Math.round(boardDrag.cardWidth)}px`,
                height: `${Math.round(boardDrag.cardHeight)}px`,
                transformOrigin: `${boardDrag.grabOffsetX.toFixed(1)}px ${boardDrag.grabOffsetY.toFixed(1)}px`,
                opacity: "0",
              }}
            >
              <div class="gb-proxy-head">
                <span class="gb-proxy-title">{draggedBoardObj.title}</span>
                {nodeCount > 0 ? (
                  <BoardStatusCapsule
                    items={allNodes.map((n) => ({
                      status: n.status,
                      activityKind: n.activityKind,
                      engine: n.engine ?? "pi",
                    }))}
                    compact={true}
                  />
                ) : (
                  <span class="gb-card-empty-badge">Empty</span>
                )}
              </div>
              <div class="gb-proxy-body">
                {previewNodes.length === 0 ? (
                  <span class="gb-proxy-empty">No agents yet</span>
                ) : (
                  previewNodes.map((n) => (
                    <div key={n.nodeId} class="gb-proxy-row">
                      {n.engine === "agy_native" ? (
                        <AntigravityHubIcon size={12} />
                      ) : (
                        <BrandIcon brand={n.brand} size={12} />
                      )}
                      <span class="gb-proxy-row-name">
                        {n.engine === "agy_native"
                          ? n.displayName?.trim() || n.subagentType || n.handle
                          : `@${n.handle}`}
                      </span>
                    </div>
                  ))
                )}
              </div>
              <div class="gb-proxy-foot">
                <span>{draggedBoardObj.workspaceCwd ? shortenWorkspacePath(draggedBoardObj.workspaceCwd) : ""}</span>
                <DynamicLinkIcon linked={boundOk} size={11} />
              </div>
            </div>

            <div
              ref={proxyChipRef}
              class="gb-board-drag-chip"
              style={{ opacity: "0" }}
            >
              <DynamicLinkIcon linked={boundOk} size={12} />
              <span class="gb-drag-chip-title">{draggedBoardObj.title}</span>
              <span class="gb-drag-chip-meta">
                {nodeCount === 0 ? "empty" : nodeCount}
              </span>
            </div>
          </div>
        );
      })() : null}

      {drag && !showInlineNewCard ? (
        <div
          class={`gb-new-drop-bar${dropTarget?.boardId === "__new__" ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
          onDragOver={(e) => {
            e.preventDefault();
            setDropTarget({ boardId: "__new__", parent: null, via: "dock" });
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
