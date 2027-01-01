import {
  batch,
  signal,
  type ReadonlySignal,
  type Signal,
} from "@preact/signals";
import { callUiBootstrap, callUiEvents } from "../bridge";
import type {
  AgentNodeSummary,
  AgyConversationSummary,
  AgySyncStatus,
  AuthLoginState,
  BeamPulse,
  BoardArchiveReason,
  BoardTitleSource,
  BoardEvent,
  BoardListEntry,
  BoardNodePreview,
  BoardSnapshot,
  BoundConversationState,
  ModelCatalogEntry,
  NodeStatus,
  NoticeLevel,
  PeerEdge,
  PeerEdgeKind,
  PiSlashCommandEntry,
  ThinkingEffort,
  UiBootstrapResponse,
} from "../types";
import { rememberNode } from "./navMemory";
import {
  applyItemDelta,
  applyItemUpsert,
  applyQueueUpdate,
  removeNodeStream,
} from "./streams";

export interface BoardMeta {
  boardId: string;
  workspaceCwd: string;
  pending: boolean;
  title: string;
  createdAt: number;
  updatedAt: number;
  revision: number;
  boundConversationId: string | null;
  boundConversationTitle: string | null;
  boundConversationStale: boolean;
  boundConversationState: BoundConversationState;
  titleSource?: BoardTitleSource;
  archived: boolean;
  archivedAt: number | null;
  archiveReason: BoardArchiveReason | null;
}

export type ConnectionState =
  | "connecting"
  | "connected"
  | "reconnecting"
  | "offline";

export interface ToastMessage {
  id: number;
  level: NoticeLevel;
  message: string;
  exiting?: boolean;
  actionLabel?: string;
  onAction?: () => void;
}

export interface EventLoopOptions {
  waitMs?: number;
  onRebootstrap?: (boardId?: string) => Promise<void>;
}

const PULSE_TTL_MS = 950;
const BEAM_CONFIRM_TTL_MS = 2000;
const DEFAULT_WAIT_MS = 25_000;

// ============================================================================
// Fine-Grained Board Signals
// ============================================================================

export const boardMeta = signal<BoardMeta | null>(null);
export const boardsList = signal<BoardListEntry[]>([]);
export const agyConversations = signal<AgyConversationSummary[]>([]);
export const agySyncStatus = signal<AgySyncStatus | null>(null);
export const pendingComposerCommand = signal<string | null>(null);
export const nodeOrder = signal<string[]>([]);
export const peerEdges = signal<PeerEdge[]>([]);
export const beamPulses = signal<BeamPulse[]>([]);
export const recentlyBeamedIds = signal<Record<string, boolean>>({});
export const modelsCatalog = signal<ModelCatalogEntry[]>([]);
export const authState = signal<AuthLoginState | null>(null);
export const scopedModels = signal<string[]>([]);
export const piCommands = signal<PiSlashCommandEntry[]>([]);
export const defaultModel = signal<string | null>(null);
export const defaultThinking = signal<ThinkingEffort | null>(null);
export const hoveredNodeId = signal<string | null>(null);
export const activeView = signal<"global" | "overview" | "detail">("overview");
export const navDirection = signal<
  "drill-in" | "drill-out" | "zoom-out" | "zoom-in" | "sib-next" | "sib-prev" | "none"
>("none");
export const selectedNodeId = signal<string | null>(null);
export const justArrivedIds = signal<Record<string, "agy" | "direct">>({});
export const portalFlashSeq = signal<number>(0);
export const beamSweepIds = signal<Record<string, boolean>>({});
export const historyOpen = signal<boolean>(false);
export const hiddenNativeCount = signal<number>(0);
export const graphCollapsed = signal<boolean>(false);
export const NATIVE_AUTO_STACK_IDLE_MS = 60_000;
export const nativeStackHoveredBoardId = signal<string | null>(null);
export const isGlobalSurface = signal<boolean>(false);

export function setNativeStackHovered(boardId: string | null): void {
  if (nativeStackHoveredBoardId.peek() === boardId) return;
  nativeStackHoveredBoardId.value = boardId;
}

export interface NativeStackPartitionItem {
  nodeId: string;
  engine?: string;
  status: NodeStatus;
  finishedAt?: number | null;
  updatedAt: number;
}

export function partitionNativeStackNodes<T extends NativeStackPartitionItem>(
  nodes: readonly T[],
  opts: {
    hasBoardPi: boolean;
    nowMs: number;
    manuallyExpanded: boolean;
  },
): {
  piNodes: T[];
  activeOrRecentNative: T[];
  stackableNative: T[];
  stackedNative: T[];
} {
  const piNodes: T[] = [];
  const activeOrRecentNative: T[] = [];
  const eligibleNative: T[] = [];

  for (const n of nodes) {
    if (n.engine !== "agy_native") {
      piNodes.push(n);
      continue;
    }
    const settledAt = n.finishedAt ?? n.updatedAt;
    const isIdleLongEnough =
      !isActiveStatus(n.status) &&
      opts.nowMs - settledAt >= NATIVE_AUTO_STACK_IDLE_MS;
    if (isIdleLongEnough) {
      eligibleNative.push(n);
    } else {
      activeOrRecentNative.push(n);
    }
  }

  const nativeCount = activeOrRecentNative.length + eligibleNative.length;
  let stackableNative: T[] = [];
  if (opts.hasBoardPi) {
    // Mixed board: fold idle native subagents into a separate deck so active/Pi nodes lead cleanly.
    stackableNative = eligibleNative;
  } else if (nativeCount > 4) {
    // Native-only board: never collapse all; keep top 3 visible and fold excess (> 4 rule).
    const keepFromEligible = Math.max(0, 3 - activeOrRecentNative.length);
    for (const n of eligibleNative.slice(0, keepFromEligible)) {
      activeOrRecentNative.push(n);
    }
    stackableNative = eligibleNative.slice(keepFromEligible);
  } else {
    // Native-only board with <= 4 nodes: show all without stacking.
    for (const n of eligibleNative) {
      activeOrRecentNative.push(n);
    }
  }
  const stackedNative = opts.manuallyExpanded ? [] : stackableNative;

  return { piNodes, activeOrRecentNative, stackableNative, stackedNative };
}

export const toastMessage = signal<ToastMessage | null>(null);
export const clockNow = signal<number>(Date.now());
/**
 * Shared relative-time tick (ms epoch). Ticks every 1s while any node is active and every 30s
 * otherwise; read `.value` inside a component to re-render relative-time labels.
 */
export const nowTick = clockNow;
/** Owning AGY conversation id from the last `pi_open` hint (keeps last non-empty value). */
export const ownerConversationId = signal<string | null>(null);

export function setOwnerConversationId(id: string | null | undefined): void {
  const clean = id?.trim();
  if (clean && ownerConversationId.peek() !== clean) {
    ownerConversationId.value = clean;
  }
}
export const eventCursor = signal<number>(0);
export const connectionState = signal<ConnectionState>("connecting");
export const pendingFocusEvent = signal<{
  boardId: string;
  nodeId?: string | null;
  handle?: string | null;
  seq: number;
} | null>(null);
export const pendingAutoFollowBoard = signal<{
  boardId: string;
  title: string;
  seq: number;
} | null>(null);

const nodeSignals = new Map<string, Signal<AgentNodeSummary | null>>();
const pulseTimers = new Map<string, ReturnType<typeof setTimeout>>();
const beamConfirmTimers = new Map<string, ReturnType<typeof setTimeout>>();
const arrivalTimers = new Map<string, ReturnType<typeof setTimeout>>();
const beamSweepTimers = new Map<string, ReturnType<typeof setTimeout>>();
const seenNodeIds = new Set<string>();
const ARRIVAL_TTL_MS = 520;
const BEAM_SWEEP_TTL_MS = 380;

const TOAST_EXIT_MS = 180;
const TOAST_RESUME_MIN_MS = 1200;

let toastSeq = 0;
let toastTimer: ReturnType<typeof setTimeout> | null = null;
let toastExitTimer: ReturnType<typeof setTimeout> | null = null;
let toastDeadlineAt = 0;
let toastRemainingMs = 0;
let toastPaused = false;
let clockTimer: ReturnType<typeof setTimeout> | null = null;
let clockIntervalMs = 0;
let clockRunning = false;
let localPulseSeq = 0;
let eventLoopGen = 0;
let eventLoopActive = false;

function scheduleClockTick(): void {
  if (!clockRunning) return;
  const now = Date.now();
  const hasActive = peekAllNodes().some((n) => isActiveStatus(n.status));
  let intervalMs = hasActive ? 1000 : 30_000;
  if (!hasActive) {
    // Wake up cleanly right after a settled native node crosses the 60s auto-stack grace window.
    let minRemaining = Infinity;
    const consider = (engine: string | undefined, status: NodeStatus, finishedAt: number | null | undefined, updatedAt: number) => {
      if (engine !== "agy_native" || isActiveStatus(status)) return;
      const settledAt = finishedAt ?? updatedAt;
      if (!settledAt) return;
      const rem = settledAt + NATIVE_AUTO_STACK_IDLE_MS - now;
      if (rem > 0 && rem < minRemaining) {
        minRemaining = rem;
      }
    };
    for (const n of peekAllNodes()) {
      consider(n.engine, n.status, n.finishedAt, n.updatedAt);
    }
    for (const b of boardsList.peek()) {
      if (!b.nodes) continue;
      for (const n of b.nodes) {
        consider(n.engine, n.status, n.finishedAt, n.updatedAt);
      }
    }
    if (minRemaining < 30_000) {
      intervalMs = Math.min(intervalMs, Math.max(250, minRemaining + 80));
    }
  }
  if (clockTimer !== null && clockIntervalMs === intervalMs) {
    return;
  }
  const switchingToFast = hasActive && clockIntervalMs === 30_000;
  if (clockTimer !== null) {
    clearTimeout(clockTimer);
    clockTimer = null;
  }
  if (switchingToFast) {
    clockNow.value = now;
  }
  clockIntervalMs = intervalMs;
  clockTimer = setTimeout(() => {
    clockTimer = null;
    clockIntervalMs = 0;
    if (!clockRunning) return;
    clockNow.value = Date.now();
    scheduleClockTick();
  }, intervalMs);
}

function startClock(): void {
  if (clockRunning) {
    scheduleClockTick();
    return;
  }
  clockRunning = true;
  clockNow.value = Date.now();
  scheduleClockTick();
}

function stopClock(): void {
  clockRunning = false;
  clockIntervalMs = 0;
  if (clockTimer !== null) {
    clearTimeout(clockTimer);
    clockTimer = null;
  }
}

// ============================================================================
// Status Helpers
// ============================================================================

export function isActiveStatus(status: NodeStatus): boolean {
  return (
    status === "spawning" || status === "running" || status === "compacting"
  );
}

export function isSettledStatus(status: NodeStatus): boolean {
  return !isActiveStatus(status);
}

export function isNativeNode(
  node: Pick<AgentNodeSummary, "engine"> | null | undefined,
): boolean {
  return node?.engine === "agy_native";
}

/** Canonical sort within a hub group: active → Pi before Native → updatedAt desc → handle asc. */
export function compareNodesCanonical(
  a: AgentNodeSummary,
  b: AgentNodeSummary,
): number {
  const aAct = isActiveStatus(a.status) ? 1 : 0;
  const bAct = isActiveStatus(b.status) ? 1 : 0;
  if (aAct !== bAct) return bAct - aAct;
  const aEng = isNativeNode(a) ? 1 : 0;
  const bEng = isNativeNode(b) ? 1 : 0;
  if (aEng !== bEng) return aEng - bEng;
  if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
  return a.handle.localeCompare(b.handle);
}

/**
 * Top-to-bottom visual tree order matching RelationshipGraph:
 * AGY roots (canonical) with DFS children (createdAt asc), then Direct roots (canonical) with DFS children.
 */
export function orderNodesVisually(nodes: AgentNodeSummary[]): AgentNodeSummary[] {
  if (nodes.length <= 1) return nodes;
  const byId = new Map<string, AgentNodeSummary>();
  for (const n of nodes) byId.set(n.nodeId, n);

  const agyRoots: AgentNodeSummary[] = [];
  const directRoots: AgentNodeSummary[] = [];
  const childrenByParent = new Map<string, AgentNodeSummary[]>();

  for (const n of nodes) {
    if (n.parent.kind === "node" && byId.has(n.parent.id)) {
      const list = childrenByParent.get(n.parent.id) ?? [];
      list.push(n);
      childrenByParent.set(n.parent.id, list);
    } else if (n.parent.kind === "direct") {
      directRoots.push(n);
    } else {
      agyRoots.push(n);
    }
  }

  agyRoots.sort(compareNodesCanonical);
  directRoots.sort(compareNodesCanonical);

  const out: AgentNodeSummary[] = [];
  const visited = new Set<string>();
  const visit = (node: AgentNodeSummary) => {
    if (visited.has(node.nodeId)) return;
    visited.add(node.nodeId);
    out.push(node);
    const kids = childrenByParent.get(node.nodeId);
    if (kids && kids.length > 0) {
      const sortedKids = [...kids].sort((a, b) => a.createdAt - b.createdAt);
      for (const kid of sortedKids) {
        visit(kid);
      }
    }
  };

  for (const r of agyRoots) visit(r);
  for (const r of directRoots) visit(r);
  for (const n of nodes) visit(n);
  return out;
}

// ============================================================================
// Per-Node Isolated Signal Accessors
// ============================================================================

function ensureNodeSignal(nodeId: string): Signal<AgentNodeSummary | null> {
  let sig = nodeSignals.get(nodeId);
  if (!sig) {
    sig = signal<AgentNodeSummary | null>(null);
    nodeSignals.set(nodeId, sig);
  }
  return sig;
}

/**
 * Returns the isolated signal for a single AgentNodeSummary.
 * Updating node A never notifies subscribers of node B.
 */
export function getNodeSignal(
  nodeId: string,
): ReadonlySignal<AgentNodeSummary | null> {
  return ensureNodeSignal(nodeId);
}

/** Non-reactive snapshot read for a single node. */
export function getNodeSnapshot(nodeId: string): AgentNodeSummary | null {
  return nodeSignals.get(nodeId)?.peek() ?? null;
}

/** Reactive read of all nodes on the current board in board order. */
export function getAllNodes(): AgentNodeSummary[] {
  const ids = nodeOrder.value;
  const result: AgentNodeSummary[] = [];
  for (const id of ids) {
    const node = ensureNodeSignal(id).value;
    if (node) result.push(node);
  }
  return result;
}

/** Non-reactive read of all nodes on the current board. */
export function peekAllNodes(): AgentNodeSummary[] {
  const ids = nodeOrder.peek();
  const result: AgentNodeSummary[] = [];
  for (const id of ids) {
    const node = nodeSignals.get(id)?.peek();
    if (node) result.push(node);
  }
  return result;
}

export function findNodeByHandle(handle: string): AgentNodeSummary | null {
  const normalized = handle.trim().replace(/^@/, "").toLowerCase();
  if (!normalized) return null;
  for (const node of peekAllNodes()) {
    if (
      node.handle.toLowerCase() === normalized ||
      node.nodeId === normalized
    ) {
      return node;
    }
  }
  return null;
}

// ============================================================================
// UI State & Feedback Helpers
// ============================================================================

function clearToastTimers(): void {
  if (toastTimer !== null) {
    clearTimeout(toastTimer);
    toastTimer = null;
  }
  if (toastExitTimer !== null) {
    clearTimeout(toastExitTimer);
    toastExitTimer = null;
  }
}

function startToastExit(id: number): void {
  if (toastTimer !== null) {
    clearTimeout(toastTimer);
    toastTimer = null;
  }
  if (toastExitTimer !== null) {
    clearTimeout(toastExitTimer);
    toastExitTimer = null;
  }
  const cur = toastMessage.peek();
  if (!cur || cur.id !== id) return;
  toastPaused = false;
  toastDeadlineAt = 0;
  toastRemainingMs = 0;
  toastMessage.value = { ...cur, exiting: true };
  toastExitTimer = setTimeout(() => {
    if (toastMessage.peek()?.id === id) {
      toastMessage.value = null;
    }
    toastExitTimer = null;
  }, TOAST_EXIT_MS);
}

function scheduleToastHide(id: number, delayMs: number): void {
  if (toastTimer !== null) {
    clearTimeout(toastTimer);
    toastTimer = null;
  }
  toastPaused = false;
  toastRemainingMs = delayMs;
  toastDeadlineAt = Date.now() + delayMs;
  toastTimer = setTimeout(() => {
    toastTimer = null;
    startToastExit(id);
  }, delayMs);
}

export function showToast(
  level: NoticeLevel,
  message: string,
  durationMs = 3400,
  action?: { actionLabel: string; onAction: () => void },
): void {
  const trimmed = message.trim();
  if (!trimmed) return;
  clearToastTimers();
  toastPaused = false;
  toastDeadlineAt = 0;
  toastRemainingMs = durationMs;
  const id = ++toastSeq;
  toastMessage.value = {
    id,
    level,
    message: trimmed,
    exiting: false,
    ...(action ? { actionLabel: action.actionLabel, onAction: action.onAction } : {}),
  };
  if (durationMs > 0) {
    scheduleToastHide(id, durationMs);
  }
}

export function pauseToastTimer(): void {
  const cur = toastMessage.peek();
  if (!cur || cur.exiting || toastPaused || toastTimer === null) return;
  clearTimeout(toastTimer);
  toastTimer = null;
  toastRemainingMs = Math.max(0, toastDeadlineAt - Date.now());
  toastPaused = true;
}

export function resumeToastTimer(): void {
  const cur = toastMessage.peek();
  if (!cur || cur.exiting || !toastPaused) return;
  scheduleToastHide(cur.id, Math.max(toastRemainingMs, TOAST_RESUME_MIN_MS));
}

export function dismissToast(): void {
  const cur = toastMessage.peek();
  if (!cur) return;
  startToastExit(cur.id);
}

export function markNodesArrived(
  entries: ReadonlyArray<{ nodeId: string; origin: "agy" | "direct" }>,
): void {
  if (entries.length === 0) return;
  let hasAgy = false;
  const next = { ...justArrivedIds.peek() };
  for (const { nodeId, origin } of entries) {
    seenNodeIds.add(nodeId);
    next[nodeId] = origin;
    if (origin === "agy") hasAgy = true;
    const prev = arrivalTimers.get(nodeId);
    if (prev) clearTimeout(prev);
    const timer = setTimeout(() => {
      arrivalTimers.delete(nodeId);
      const cur = justArrivedIds.peek();
      if (cur[nodeId]) {
        const copy = { ...cur };
        delete copy[nodeId];
        justArrivedIds.value = copy;
      }
    }, ARRIVAL_TTL_MS);
    arrivalTimers.set(nodeId, timer);
  }
  justArrivedIds.value = next;
  if (hasAgy) {
    portalFlashSeq.value = portalFlashSeq.peek() + 1;
  }
}

export function clearSeenNodes(): void {
  seenNodeIds.clear();
  for (const timer of arrivalTimers.values()) {
    clearTimeout(timer);
  }
  arrivalTimers.clear();
  if (Object.keys(justArrivedIds.peek()).length > 0) {
    justArrivedIds.value = {};
  }
}

export function openGlobalView(): void {
  hoveredNodeId.value = null;
  navDirection.value = "zoom-out";
  activeView.value = "global";
}

export function openNodeDetail(nodeId: string): void {
  const curView = activeView.peek();
  const prevId = selectedNodeId.peek();
  if (curView === "detail" && prevId && prevId !== nodeId) {
    const ordered = orderNodesVisually(peekAllNodes());
    const prevIdx = ordered.findIndex((n) => n.nodeId === prevId);
    const nextIdx = ordered.findIndex((n) => n.nodeId === nodeId);
    navDirection.value =
      prevIdx >= 0 && nextIdx >= 0 && nextIdx < prevIdx ? "sib-prev" : "sib-next";
  } else if (curView === "global") {
    navDirection.value = "zoom-in";
  } else {
    navDirection.value = "drill-in";
  }
  selectedNodeId.value = nodeId;
  activeView.value = "detail";
  const curBoardId = boardMeta.peek()?.boardId;
  if (curBoardId) rememberNode(curBoardId, nodeId);
}

export function backToOverview(): void {
  const curView = activeView.peek();
  navDirection.value = curView === "global" ? "zoom-in" : "drill-out";
  activeView.value = "overview";
}

export function clearActiveBoard(preserveGlobal = false): void {
  batch(() => {
    boardMeta.value = null;
    for (const [id, sig] of nodeSignals.entries()) {
      sig.value = null;
      nodeSignals.delete(id);
      removeNodeStream(id);
    }
    nodeOrder.value = [];
    peerEdges.value = [];
    clearAllBeamPulses();
    hoveredNodeId.value = null;
    selectedNodeId.value = null;
    if (!(preserveGlobal && activeView.peek() === "global")) {
      activeView.value = "overview";
    }
  });
}

export function setNodesDockedOptimistic(
  nodeIds: string[],
  docked = true,
): void {
  batch(() => {
    for (const nodeId of nodeIds) {
      const sig = nodeSignals.get(nodeId);
      const current = sig?.peek();
      if (sig && current && current.dockedToAgy !== docked) {
        sig.value = { ...current, dockedToAgy: docked };
      }
    }
  });
}

// ============================================================================
// Beam Pulses (Auto-Expiring after 950ms)
// ============================================================================

function clearAllBeamPulses(): void {
  for (const timer of pulseTimers.values()) {
    clearTimeout(timer);
  }
  pulseTimers.clear();
  if (beamPulses.peek().length > 0) {
    beamPulses.value = [];
  }
}

function addBeamPulse(pulse: BeamPulse): void {
  const existingTimer = pulseTimers.get(pulse.id);
  if (existingTimer) {
    clearTimeout(existingTimer);
  }

  const prev = beamPulses.peek();
  const filtered = prev.filter((p) => p.id !== pulse.id);
  beamPulses.value = [...filtered, pulse];

  const timer = setTimeout(() => {
    pulseTimers.delete(pulse.id);
    const cur = beamPulses.peek();
    if (cur.some((p) => p.id === pulse.id)) {
      beamPulses.value = cur.filter((p) => p.id !== pulse.id);
    }
  }, PULSE_TTL_MS);

  pulseTimers.set(pulse.id, timer);
}

/**
 * Triggers an instant 0ms local visual beam pulse (e.g., reverse Beam-to-AGY
 * light flow immediately when the user clicks the Beam-to-AGY glyph).
 */
export function triggerLocalBeamPulse(
  fromNodeId: string,
  toTarget = "agy",
  kind: PeerEdgeKind = "beam_agy",
): void {
  const currentBoardId = boardMeta.peek()?.boardId ?? "";
  const id = `local-pulse-${++localPulseSeq}-${Date.now()}`;
  addBeamPulse({
    id,
    boardId: currentBoardId,
    fromNodeId,
    toTarget,
    kind,
    timestamp: Date.now(),
  });
  if (toTarget === "agy") {
    const next = { ...beamSweepIds.peek(), [fromNodeId]: true };
    beamSweepIds.value = next;
    const prev = beamSweepTimers.get(fromNodeId);
    if (prev) clearTimeout(prev);
    const timer = setTimeout(() => {
      beamSweepTimers.delete(fromNodeId);
      const cur = beamSweepIds.peek();
      if (cur[fromNodeId]) {
        const copy = { ...cur };
        delete copy[fromNodeId];
        beamSweepIds.value = copy;
      }
    }, BEAM_SWEEP_TTL_MS);
    beamSweepTimers.set(fromNodeId, timer);
  }
}

/**
 * Briefly marks nodes as attached (2s transient confirmation checkmark) without
 * persisting a permanently-lit `dockedToAgy` state, since Antigravity does not
 * notify MCP Apps when the user dismisses or consumes a model-context pill.
 */
export function markNodesRecentlyBeamed(nodeIds: readonly string[]): void {
  if (nodeIds.length === 0) return;
  const next = { ...recentlyBeamedIds.peek() };
  for (const id of nodeIds) {
    next[id] = true;
    const prevTimer = beamConfirmTimers.get(id);
    if (prevTimer) clearTimeout(prevTimer);
    const timer = setTimeout(() => {
      beamConfirmTimers.delete(id);
      const cur = recentlyBeamedIds.peek();
      if (cur[id]) {
        const copy = { ...cur };
        delete copy[id];
        recentlyBeamedIds.value = copy;
      }
    }, BEAM_CONFIRM_TTL_MS);
    beamConfirmTimers.set(id, timer);
  }
  recentlyBeamedIds.value = next;
}

// ============================================================================
// Snapshot & Incremental Event Reconciliation
// ============================================================================

function arraysEqual(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function sortNodeIdsNewestFirst(nodes: readonly AgentNodeSummary[]): string[] {
  return [...nodes]
    .sort((a, b) => {
      if (b.createdAt !== a.createdAt) return b.createdAt - a.createdAt;
      return a.handle.localeCompare(b.handle);
    })
    .map((n) => n.nodeId);
}

export function upsertNodeSummary(node: AgentNodeSummary): void {
  const wasUnseen = !seenNodeIds.has(node.nodeId);
  const sig = ensureNodeSignal(node.nodeId);
  sig.value = node;

  const order = nodeOrder.peek();
  if (!order.includes(node.nodeId)) {
    nodeOrder.value = [node.nodeId, ...order];
  }
  if (wasUnseen) {
    markNodesArrived([
      {
        nodeId: node.nodeId,
        origin: node.parent.kind === "direct" ? "direct" : "agy",
      },
    ]);
  }
  if (clockRunning && isActiveStatus(node.status)) {
    scheduleClockTick();
  }
}

export function removeNodeSummary(nodeId: string): void {
  batch(() => {
    const order = nodeOrder.peek();
    if (order.includes(nodeId)) {
      nodeOrder.value = order.filter((id) => id !== nodeId);
    }

    const sig = nodeSignals.get(nodeId);
    if (sig) {
      sig.value = null;
      nodeSignals.delete(nodeId);
    }

    removeNodeStream(nodeId);

    const edges = peerEdges.peek();
    if (
      edges.some(
        (edge) => edge.fromNodeId === nodeId || edge.toNodeId === nodeId,
      )
    ) {
      peerEdges.value = edges.filter(
        (edge) => edge.fromNodeId !== nodeId && edge.toNodeId !== nodeId,
      );
    }

    if (hoveredNodeId.peek() === nodeId) {
      hoveredNodeId.value = null;
    }

    if (selectedNodeId.peek() === nodeId) {
      selectedNodeId.value = null;
      activeView.value = "overview";
    }
  });
}

export function applyBoardSnapshot(
  snapshot: BoardSnapshot,
  preserveSelection = true,
  preserveView = false,
): void {
  const newlyArrived: Array<{ nodeId: string; origin: "agy" | "direct" }> = [];
  batch(() => {
    const prevBoardId = boardMeta.peek()?.boardId;
    const switchedBoard =
      prevBoardId !== undefined && prevBoardId !== snapshot.boardId;

    if (switchedBoard) {
      clearSeenNodes();
    }

    boardMeta.value = {
      boardId: snapshot.boardId,
      workspaceCwd: snapshot.workspaceCwd,
      pending: snapshot.pending,
      title: snapshot.title,
      createdAt: snapshot.createdAt,
      updatedAt: snapshot.updatedAt,
      revision: snapshot.revision,
      boundConversationId: snapshot.boundConversationId ?? null,
      boundConversationTitle: snapshot.boundConversationTitle ?? null,
      boundConversationStale: Boolean(snapshot.boundConversationStale),
      boundConversationState: snapshot.boundConversationState ?? "unknown",
      ...(snapshot.titleSource ? { titleSource: snapshot.titleSource } : {}),
      archived: Boolean(snapshot.archived),
      archivedAt: snapshot.archivedAt ?? null,
      archiveReason: snapshot.archiveReason ?? null,
    };

    const incomingIds = new Set<string>();
    for (const node of snapshot.nodes) {
      incomingIds.add(node.nodeId);
      if (!seenNodeIds.has(node.nodeId)) {
        newlyArrived.push({
          nodeId: node.nodeId,
          origin: node.parent.kind === "direct" ? "direct" : "agy",
        });
      }
      const sig = ensureNodeSignal(node.nodeId);
      sig.value = node;
    }

    // Prune stale node signals & streams no longer present on this board
    for (const [id, sig] of nodeSignals.entries()) {
      if (!incomingIds.has(id)) {
        sig.value = null;
        nodeSignals.delete(id);
        seenNodeIds.delete(id);
        removeNodeStream(id);
      }
    }

    const nextOrder = sortNodeIdsNewestFirst(snapshot.nodes);
    if (!arraysEqual(nodeOrder.peek(), nextOrder)) {
      nodeOrder.value = nextOrder;
    }

    peerEdges.value = snapshot.edges;
    hiddenNativeCount.value = snapshot.hiddenNativeCount ?? 0;

    if (switchedBoard) {
      clearAllBeamPulses();
      hoveredNodeId.value = null;
    }

    const curSelected = selectedNodeId.peek();
    if (!preserveSelection || (curSelected && !incomingIds.has(curSelected))) {
      selectedNodeId.value = null;
      if (!preserveView) {
        activeView.value = "overview";
      }
    }
  });
  if (newlyArrived.length > 0) {
    markNodesArrived(newlyArrived);
  }
  if (clockRunning) {
    scheduleClockTick();
  }
}

export function hydrateBootstrap(res: UiBootstrapResponse): void {
  batch(() => {
    applyBoardSnapshot(res.board, true);
    boardsList.value = res.boards;
    if (Array.isArray(res.agyConversations)) {
      agyConversations.value = res.agyConversations;
    }
    if (res.agySyncStatus) {
      agySyncStatus.value = res.agySyncStatus;
    }

    if (res.models.length > 0 || modelsCatalog.peek().length === 0) {
      modelsCatalog.value = res.models;
    }
    if (Array.isArray(res.scopedModels)) {
      scopedModels.value = res.scopedModels;
    }
    if (Array.isArray(res.piCommands)) {
      piCommands.value = res.piCommands;
    }
    if (res.defaultModel !== undefined) {
      defaultModel.value = res.defaultModel;
    }
    if (res.defaultThinking !== undefined) {
      defaultThinking.value = res.defaultThinking;
    }

    eventCursor.value = res.eventCursor;
    connectionState.value = "connected";

    if (res.focusNodeId && nodeSignals.has(res.focusNodeId)) {
      selectedNodeId.value = res.focusNodeId;
      activeView.value = "detail";
    }
  });
}

function applySingleBoardEvent(event: BoardEvent): void {
  const currentBoardId = boardMeta.peek()?.boardId;

  switch (event.type) {
    // Fast-path Level-2 stream events: NEVER touch nodeOrder or sibling nodeSignals!
    case "item_upsert": {
      if (currentBoardId && event.boardId !== currentBoardId) return;
      applyItemUpsert(event.nodeId, event.item, event.revision);
      return;
    }
    case "item_delta": {
      if (currentBoardId && event.boardId !== currentBoardId) return;
      applyItemDelta(
        event.nodeId,
        event.itemId,
        event.blockIndex,
        event.field,
        event.delta,
        event.revision,
      );
      return;
    }
    case "queue_updated": {
      if (currentBoardId && event.boardId !== currentBoardId) return;
      applyQueueUpdate(
        event.nodeId,
        event.queuedSteer,
        event.queuedFollowUp,
        event.revision,
      );
      return;
    }

    // Level-1 isolated node summary update
    case "node_upsert": {
      if (currentBoardId && event.boardId !== currentBoardId) return;
      upsertNodeSummary(event.node);
      return;
    }
    case "node_removed": {
      if (currentBoardId && event.boardId !== currentBoardId) return;
      removeNodeSummary(event.nodeId);
      return;
    }
    case "board_snapshot": {
      applyBoardSnapshot(event.snapshot, true);
      return;
    }
    case "board_rebound": {
      batch(() => {
        applyBoardSnapshot(event.snapshot, true);
        const list = boardsList.peek();
        const previews: BoardNodePreview[] = event.snapshot.nodes.map((n) => ({
          nodeId: n.nodeId,
          handle: n.handle,
          parent: n.parent,
          brand: n.brand,
          model: n.model,
          thinking: n.thinking,
          mode: n.mode,
          status: n.status,
          activityKind: n.activity.kind,
          activitySummary: n.activity.summary.slice(0, 80),
          startedAt: n.startedAt,
          finishedAt: n.finishedAt ?? null,
          contextPct: n.contextPct,
          decodeTps: n.decodeTps,
          updatedAt: n.updatedAt,
          engine: n.engine ?? "pi",
          subagentType: n.nativeMeta?.subagentType ?? null,
          displayName: n.nativeMeta?.roleLabel ?? (n.engine === "agy_native" ? n.title : null),
        }));
        const nextEntry: BoardListEntry = {
          boardId: event.snapshot.boardId,
          workspaceCwd: event.snapshot.workspaceCwd,
          title: event.snapshot.title,
          pending: event.snapshot.pending,
          nodeCount: event.snapshot.nodes.length,
          runningCount: event.snapshot.nodes.filter((n) =>
            isActiveStatus(n.status),
          ).length,
          updatedAt: event.snapshot.updatedAt,
          nodes: previews,
          boundConversationId: event.snapshot.boundConversationId ?? null,
          boundConversationTitle: event.snapshot.boundConversationTitle ?? null,
          boundConversationStale: Boolean(event.snapshot.boundConversationStale),
          boundConversationState: event.snapshot.boundConversationState ?? "unknown",
          ...(event.snapshot.titleSource ? { titleSource: event.snapshot.titleSource } : {}),
          archived: Boolean(event.snapshot.archived),
          archivedAt: event.snapshot.archivedAt ?? null,
          archiveReason: event.snapshot.archiveReason ?? null,
        };
        const filtered = list.filter(
          (b) =>
            b.boardId !== event.oldBoardId && b.boardId !== event.newBoardId,
        );
        boardsList.value = [nextEntry, ...filtered];
      });
      return;
    }
    case "agy_conversations_updated": {
      agyConversations.value = event.conversations;
      if (event.syncStatus) {
        agySyncStatus.value = event.syncStatus;
      }
      return;
    }
    case "peer_edge_upsert": {
      if (currentBoardId && event.boardId !== currentBoardId) return;
      const prev = peerEdges.peek();
      const idx = prev.findIndex((e) => e.id === event.edge.id);
      if (idx >= 0) {
        const next = prev.slice();
        next[idx] = event.edge;
        peerEdges.value = next;
      } else {
        peerEdges.value = [...prev, event.edge];
      }
      return;
    }
    case "beam_pulse": {
      if (currentBoardId && event.pulse.boardId !== currentBoardId) return;
      addBeamPulse(event.pulse);
      return;
    }
    case "catalog_updated": {
      modelsCatalog.value = event.models;
      return;
    }
    case "auth_state": {
      authState.value = event.state;
      return;
    }
    case "boards_updated": {
      boardsList.value = event.boards;
      if (currentBoardId) {
        const curMeta = boardMeta.peek();
        const curEntry = event.boards.find((b) => b.boardId === currentBoardId);
        if (curMeta && curEntry) {
          const nextStale = Boolean(curEntry.boundConversationStale);
          const nextState = curEntry.boundConversationState ?? "unknown";
          const nextBoundTitle = curEntry.boundConversationTitle ?? null;
          const nextArchived = Boolean(curEntry.archived);
          const nextArchivedAt = curEntry.archivedAt ?? null;
          const nextArchiveReason = curEntry.archiveReason ?? null;
          if (
            curMeta.boundConversationStale !== nextStale ||
            curMeta.boundConversationState !== nextState ||
            curMeta.boundConversationTitle !== nextBoundTitle ||
            curMeta.title !== curEntry.title ||
            curMeta.titleSource !== curEntry.titleSource ||
            curMeta.archived !== nextArchived ||
            curMeta.archiveReason !== nextArchiveReason
          ) {
            boardMeta.value = {
              ...curMeta,
              title: curEntry.title,
              ...(curEntry.titleSource ? { titleSource: curEntry.titleSource } : {}),
              boundConversationTitle: nextBoundTitle,
              boundConversationStale: nextStale,
              boundConversationState: nextState,
              archived: nextArchived,
              archivedAt: nextArchivedAt,
              archiveReason: nextArchiveReason,
            };
          }
        }
      }
      if (event.activeBoardId && event.activeBoardId !== currentBoardId) {
        const label = event.activeBoardTitle || event.activeBoardId;
        const hasLocalRunning = peekAllNodes().some((n) =>
          isActiveStatus(n.status),
        );
        if (!currentBoardId || !hasLocalRunning) {
          pendingAutoFollowBoard.value = {
            boardId: event.activeBoardId,
            title: label,
            seq: Date.now(),
          };
        } else {
          showToast("info", `Dispatched on ${label}`);
        }
      }
      return;
    }
    case "focus_node": {
      pendingFocusEvent.value = {
        boardId: event.boardId,
        nodeId: event.nodeId,
        handle: event.handle,
        seq: Date.now(),
      };
      return;
    }
    case "notice": {
      if (event.boardId && currentBoardId && event.boardId !== currentBoardId) {
        return;
      }
      showToast(event.level, event.message);
      return;
    }
  }
}

export function applyBoardEvents(events: BoardEvent[]): void {
  if (events.length === 0) return;

  // Pure stream delta batches avoid outer board-level batching overhead
  const streamOnly = events.every(
    (ev) =>
      ev.type === "item_delta" ||
      ev.type === "item_upsert" ||
      ev.type === "queue_updated",
  );

  if (streamOnly) {
    for (const ev of events) {
      applySingleBoardEvent(ev);
    }
    return;
  }

  batch(() => {
    for (const ev of events) {
      applySingleBoardEvent(ev);
    }
  });
}

// ============================================================================
// Long-Poll Event Loop with Exponential Backoff & Auto-Rebootstrap
// ============================================================================

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export function startEventLoop(options: EventLoopOptions = {}): void {
  const gen = ++eventLoopGen;
  eventLoopActive = true;
  startClock();
  const waitMs = options.waitMs ?? DEFAULT_WAIT_MS;

  void (async () => {
    let backoffMs = 500;

    while (eventLoopActive && gen === eventLoopGen) {
      const boardId = boardMeta.peek()?.boardId;
      const cursor = eventCursor.peek();

      try {
        const res = await callUiEvents({
          ...(boardId ? { boardId } : {}),
          cursor,
          waitMs,
          client: "panel",
        });

        if (!eventLoopActive || gen !== eventLoopGen) return;

        connectionState.value = "connected";
        backoffMs = 500;

        if (res.reset) {
          if (options.onRebootstrap) {
            await options.onRebootstrap(res.boardId || boardId);
          } else {
            const boot = await callUiBootstrap({
              boardId: res.boardId || boardId,
              includeModels: false,
            });
            if (!eventLoopActive || gen !== eventLoopGen) return;
            hydrateBootstrap(boot);
          }
          continue;
        }

        // Guard against stale response from a previously selected board
        const latestBoardId = boardMeta.peek()?.boardId;
        if (latestBoardId && res.boardId && res.boardId !== latestBoardId) {
          continue;
        }

        eventCursor.value = res.cursor;
        if (res.events.length > 0) {
          applyBoardEvents(res.events);
        }
      } catch {
        if (!eventLoopActive || gen !== eventLoopGen) return;
        connectionState.value = "reconnecting";
        await sleep(backoffMs);
        backoffMs = Math.min(backoffMs * 2, 10_000);
      }
    }
  })();
}

export function stopEventLoop(): void {
  eventLoopActive = false;
  eventLoopGen += 1;
  stopClock();
}
