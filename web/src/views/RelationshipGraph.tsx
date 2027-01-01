import type { JSX } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { formatContextPct, formatNativeModelMeta, shortModelName } from "../bridge";
import {
  AntigravityHubIcon,
  BrandIcon,
  ChevronIcon,
  DirectHubIcon,
  StatusLed,
  brandColorVar,
  statusOpticColor,
} from "../icons";
import {
  beamPulses,
  boardMeta,
  clockNow,
  compareNodesCanonical,
  getAllNodes,
  graphCollapsed,
  hoveredNodeId,
  isActiveStatus,
  isNativeNode,
  isNativeStackExpanded,
  justArrivedIds,
  partitionNativeStackNodes,
  peerEdges,
  setNativeStackExpanded,
} from "../store/board";
import type { AgentNodeSummary, BeamPulse, NodeStatus, PeerEdge } from "../types";
import { CardStackDeck } from "./CardStackDeck";
import { SmoothCollapse } from "./SmoothCollapse";

export interface RelationshipGraphProps {
  onSelectNode: (nodeId: string) => void;
  domain?: "all" | "agy" | "direct";
  selectedNodeId?: string | null;
  compact?: boolean;
}

const MAX_COLLAPSED_SLOTS = 4;
const DECK_ID = "__stacked_deck__";

const HUB_BADGE = 36;
const HUB_ZONE_W = 36;
const HUB_CAPTION_H = 0;

const CARD_H = 52;
const CARD_GAP = 8;
const DECK_H = 58;
const CHILD_INDENT = 22;
const CHILD_H = 48;
const CHILD_GAP = 6;
const TREE_GAP_Y = 24;
const TOP_PAD = 10;

interface Point {
  x: number;
  y: number;
}

interface PositionedCard {
  node: AgentNodeSummary;
  x: number;
  y: number;
  width: number;
  height: number;
  isChild: boolean;
}

interface DeckSlot {
  key: string;
  hubKind: "agy" | "direct";
  nodes: AgentNodeSummary[];
  x: number;
  y: number;
  width: number;
  height: number;
  hasActive: boolean;
  leadBrand: AgentNodeSummary["brand"];
  isNativeDeck?: boolean;
}

interface HubAnchor {
  kind: "agy" | "direct";
  badgeX: number;
  badgeY: number;
  badgeSize: number;
  rightAnchor: Point;
  bottomAnchor: Point;
}

interface GraphLayout {
  width: number;
  height: number;
  agyHub: HubAnchor | null;
  directHub: HubAnchor | null;
  cards: PositionedCard[];
  decks: DeckSlot[];
  posById: Map<string, PositionedCard>;
  deckByNodeId: Map<string, DeckSlot>;
  hasOverflow: boolean;
  mixedNativeCount: number;
}

interface HubRhythm {
  mode: "idle" | "spawning" | "thinking" | "tool" | "streaming" | "compacting";
  activeCount: number;
  streamingCount: number;
  cleanSettledCount: number;
  errorCount: number;
  abortedCount: number;
  activeBrands: AgentNodeSummary["brand"][];
}

type HubMilestoneKind = "wake" | "done" | "abort" | "error";

interface HubMilestone {
  seq: number;
  kind: HubMilestoneKind;
}

interface HubMotionState {
  haloOn: boolean;
  macroMode: "idle" | "thinking" | "streaming";
  milestone: HubMilestone | null;
}

function resolveHubRhythm(hubNodes: AgentNodeSummary[]): HubRhythm {
  const active = hubNodes.filter((n) => isActiveStatus(n.status));
  const streamingCount = active.filter(
    (n) => n.status === "running" && n.activity.kind === "streaming",
  ).length;
  const errorCount = hubNodes.filter((n) => n.status === "error").length;
  const abortedCount = hubNodes.filter((n) => n.status === "aborted").length;
  const cleanSettledCount = hubNodes.filter(
    (n) => n.status === "idle" || n.status === "hibernated",
  ).length;

  let mode: HubRhythm["mode"] = "idle";
  if (active.length > 0) {
    if (streamingCount > 0) {
      mode = "streaming";
    } else if (
      active.some(
        (n) =>
          n.status === "running" &&
          (n.activity.kind === "tool" ||
            n.activity.kind === "bash" ||
            n.activity.kind === "peer"),
      )
    ) {
      mode = "tool";
    } else if (active.some((n) => n.status === "spawning")) {
      mode = active.some((n) => n.status === "running") ? "thinking" : "spawning";
    } else if (active.every((n) => n.status === "compacting")) {
      mode = "compacting";
    } else {
      mode = "thinking";
    }
  }

  const seenBrands = new Set<AgentNodeSummary["brand"]>();
  const activeBrands: AgentNodeSummary["brand"][] = [];
  for (const n of active) {
    if (!seenBrands.has(n.brand)) {
      seenBrands.add(n.brand);
      activeBrands.push(n.brand);
    }
  }

  return {
    mode,
    activeCount: active.length,
    streamingCount,
    cleanSettledCount,
    errorCount,
    abortedCount,
    activeBrands,
  };
}

function useHubMotion(
  rhythm: HubRhythm,
  enabled: boolean,
): HubMotionState {
  const [macroMode, setMacroMode] = useState<"idle" | "thinking" | "streaming">(
    rhythm.activeCount === 0
      ? "idle"
      : rhythm.streamingCount > 0
        ? "streaming"
        : "thinking",
  );
  const [milestone, setMilestone] = useState<HubMilestone | null>(null);
  const [closingHold, setClosingHold] = useState(false);

  const prevRef = useRef<{
    activeCount: number;
    streamingCount: number;
    cleanSettledCount: number;
    errorCount: number;
    abortedCount: number;
  } | null>(null);
  const seqRef = useRef(0);
  const lastKindAtRef = useRef<Record<HubMilestoneKind, number>>({
    wake: 0,
    done: 0,
    abort: 0,
    error: 0,
  });
  const msTimerRef = useRef<number | null>(null);
  const holdTimerRef = useRef<number | null>(null);

  // Layer 2a: Damped macro state aggregation (~1.2s debounce) so rapid tool toggles never twitch
  const targetMacro: "idle" | "thinking" | "streaming" =
    rhythm.activeCount === 0
      ? "idle"
      : rhythm.streamingCount > 0
        ? "streaming"
        : "thinking";

  useEffect(() => {
    if (targetMacro === macroMode) return;
    if (targetMacro === "idle") {
      setMacroMode("idle");
      return;
    }
    const timer = window.setTimeout(() => {
      setMacroMode(targetMacro);
    }, 1200);
    return () => window.clearTimeout(timer);
  }, [targetMacro, macroMode]);

  // Layer 2b: Dual pre-feathered GPU radiation rings run purely in CSS with irrational-ratio periods.

  // Layer 3: Key-milestone afterglow & variable-speed diffusion (wake / done / abort / error)
  useEffect(() => {
    const prev = prevRef.current;
    const curr = {
      activeCount: rhythm.activeCount,
      streamingCount: rhythm.streamingCount,
      cleanSettledCount: rhythm.cleanSettledCount,
      errorCount: rhythm.errorCount,
      abortedCount: rhythm.abortedCount,
    };
    prevRef.current = curr;

    if (!prev || !enabled) return;

    let kind: HubMilestoneKind | null = null;

    if (curr.errorCount > prev.errorCount) {
      kind = "error";
    } else if (curr.abortedCount > prev.abortedCount) {
      kind = "abort";
    } else if (
      curr.cleanSettledCount > prev.cleanSettledCount ||
      (prev.activeCount > 0 && curr.activeCount === 0)
    ) {
      kind = "done";
    } else if (
      (prev.activeCount === 0 && curr.activeCount > 0) ||
      (prev.streamingCount === 0 && curr.streamingCount > 0)
    ) {
      kind = "wake";
    }

    if (!kind) return;

    const nowMs = Date.now();
    if (nowMs - lastKindAtRef.current[kind] < 1200) return;
    lastKindAtRef.current[kind] = nowMs;

    seqRef.current += 1;
    setMilestone({ seq: seqRef.current, kind });

    if (msTimerRef.current !== null) window.clearTimeout(msTimerRef.current);
    msTimerRef.current = window.setTimeout(() => {
      setMilestone(null);
      msTimerRef.current = null;
    }, 2600);

    if (kind === "done" && curr.activeCount === 0) {
      setClosingHold(true);
      if (holdTimerRef.current !== null) window.clearTimeout(holdTimerRef.current);
      holdTimerRef.current = window.setTimeout(() => {
        setClosingHold(false);
        holdTimerRef.current = null;
      }, 1400);
    }
  }, [
    enabled,
    rhythm.activeCount,
    rhythm.streamingCount,
    rhythm.cleanSettledCount,
    rhythm.errorCount,
    rhythm.abortedCount,
  ]);

  useEffect(() => {
    return () => {
      if (msTimerRef.current !== null) window.clearTimeout(msTimerRef.current);
      if (holdTimerRef.current !== null) window.clearTimeout(holdTimerRef.current);
    };
  }, []);

  return {
    haloOn: enabled && (rhythm.activeCount > 0 || closingHold),
    macroMode,
    milestone,
  };
}

function beamCycleForMode(beamMode?: string): string {
  switch (beamMode) {
    case "is-beam-streaming":
      return "3.2s";
    case "is-beam-tool":
      return "3.8s";
    case "is-beam-thinking":
      return "5.4s";
    case "is-beam-spawning":
      return "6.0s";
    default:
      return "5.2s";
  }
}

function beamTimingVars(
  nodeId: string,
  color: string,
  beamMode?: string,
): JSX.CSSProperties {
  let hash = 2166136261;
  for (let i = 0; i < nodeId.length; i += 1) {
    hash ^= nodeId.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  const u = Math.abs(hash);
  const durFactor = 0.92 + (u % 19) / 100;
  const delaySec = -((u % 28) * 0.16).toFixed(2);
  return {
    "--beam-color": color,
    "--beam-cycle": beamCycleForMode(beamMode),
    "--beam-dur": `${durFactor.toFixed(2)}`,
    "--beam-delay": `${delaySec}s`,
  } as JSX.CSSProperties;
}

function resolveBeamMode(node: AgentNodeSummary): string {
  if (node.status === "spawning") return "is-beam-spawning";
  if (node.status === "compacting") return "is-beam-tool";
  const kind = node.activity.kind;
  if (kind === "streaming") return "is-beam-streaming";
  if (kind === "tool" || kind === "bash" || kind === "peer") return "is-beam-tool";
  return "is-beam-thinking";
}

function horizontalBezier(from: Point, to: Point): string {
  const dx = Math.max(24, (to.x - from.x) * 0.52);
  return `M ${from.x.toFixed(1)} ${from.y.toFixed(1)} C ${(from.x + dx).toFixed(1)} ${from.y.toFixed(1)}, ${(to.x - dx).toFixed(1)} ${to.y.toFixed(1)}, ${to.x.toFixed(1)} ${to.y.toFixed(1)}`;
}

function childBranchPath(parent: PositionedCard, child: PositionedCard): string {
  const sx = parent.x + 12;
  const sy = parent.y + parent.height;
  const tx = child.x;
  const ty = child.y + child.height / 2;
  return `M ${sx.toFixed(1)} ${sy.toFixed(1)} C ${sx.toFixed(1)} ${ty.toFixed(1)}, ${sx.toFixed(1)} ${ty.toFixed(1)}, ${tx.toFixed(1)} ${ty.toFixed(1)}`;
}

function rightEdgePeerArc(a: Point, b: Point, bow: number): string {
  const ctrlX = Math.max(a.x, b.x) + bow;
  return `M ${a.x.toFixed(1)} ${a.y.toFixed(1)} C ${ctrlX.toFixed(1)} ${a.y.toFixed(1)}, ${ctrlX.toFixed(1)} ${b.y.toFixed(1)}, ${b.x.toFixed(1)} ${b.y.toFixed(1)}`;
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

function formatRelativeTime(ts: number, now: number): string {
  const diffSec = Math.max(0, Math.floor((now - ts) / 1000));
  if (diffSec < 45) return "just now";
  const m = Math.floor(diffSec / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  return `${Math.floor(h / 24)}d ago`;
}

function splitSubtreeSlots(
  candidates: AgentNodeSummary[],
  expanded: boolean,
  nativeExpanded: boolean,
  hasBoardPi: boolean,
  nowMs: number,
): {
  visible: AgentNodeSummary[];
  stacked: AgentNodeSummary[];
  nativeStacked: AgentNodeSummary[];
  stackableNativeCount: number;
  overflow: boolean;
} {
  const sorted = [...candidates].sort(compareNodesCanonical);
  const {
    piNodes,
    activeOrRecentNative,
    stackableNative,
    stackedNative,
  } = partitionNativeStackNodes(sorted, {
    hasBoardPi,
    nowMs,
    manuallyExpanded: nativeExpanded,
  });

  // Never trigger a secondary +N stack-in-stack once the user manually expanded Native.
  const base =
    stackedNative.length > 0
      ? [...piNodes, ...activeOrRecentNative]
      : sorted;
  const allowOverflow = !(nativeExpanded && stackableNative.length > 0);
  const overflow = allowOverflow && base.length > MAX_COLLAPSED_SLOTS;
  if (expanded || !overflow) {
    return {
      visible: base,
      stacked: [],
      nativeStacked: stackedNative,
      stackableNativeCount: stackableNative.length,
      overflow,
    };
  }

  return {
    visible: base.slice(0, MAX_COLLAPSED_SLOTS - 1),
    stacked: base.slice(MAX_COLLAPSED_SLOTS - 1),
    nativeStacked: stackedNative,
    stackableNativeCount: stackableNative.length,
    overflow: true,
  };
}

function treeElbowPath(
  trunkX: number,
  startY: number,
  targetX: number,
  targetY: number,
  radius = 9,
): string {
  const dy = Math.max(0, targetY - startY);
  const dx = Math.max(0, targetX - trunkX);
  const r = Math.min(radius, dy, dx);
  if (r < 1) {
    return `M ${trunkX.toFixed(1)} ${startY.toFixed(1)} L ${trunkX.toFixed(1)} ${targetY.toFixed(1)} L ${targetX.toFixed(1)} ${targetY.toFixed(1)}`;
  }
  return `M ${trunkX.toFixed(1)} ${startY.toFixed(1)} L ${trunkX.toFixed(1)} ${(targetY - r).toFixed(1)} Q ${trunkX.toFixed(1)} ${targetY.toFixed(1)} ${(trunkX + r).toFixed(1)} ${targetY.toFixed(1)} L ${targetX.toFixed(1)} ${targetY.toFixed(1)}`;
}

function layoutSubtreeTree(
  kind: "agy" | "direct",
  startY: number,
  canvasWidth: number,
  rightMargin: number,
  candidates: AgentNodeSummary[],
  childrenByParent: Map<string, AgentNodeSummary[]>,
  expanded: boolean,
  nativeExpanded: boolean,
  hasBoardPi: boolean,
  nowMs: number,
  posById: Map<string, PositionedCard>,
  deckByNodeId: Map<string, DeckSlot>,
  outCards: PositionedCard[],
  outDecks: DeckSlot[],
): { hub: HubAnchor; bottomY: number; overflow: boolean; stackableNativeCount: number } {
  const TREE_HUB_X = 12;
  const TREE_HUB_SIZE = 34;
  const TRUNK_X = TREE_HUB_X + TREE_HUB_SIZE / 2; // 29px
  const TREE_CARD_X = 46;
  const TREE_CHILD_INDENT = 14;
  const cardW = Math.max(176, canvasWidth - TREE_CARD_X - rightMargin);
  const { visible, stacked, nativeStacked, stackableNativeCount, overflow } = splitSubtreeSlots(
    candidates,
    expanded,
    nativeExpanded,
    hasBoardPi,
    nowMs,
  );

  const hub: HubAnchor = {
    kind,
    badgeX: TREE_HUB_X,
    badgeY: startY,
    badgeSize: TREE_HUB_SIZE,
    rightAnchor: { x: TREE_HUB_X + TREE_HUB_SIZE, y: startY + TREE_HUB_SIZE / 2 },
    bottomAnchor: { x: TRUNK_X, y: startY + TREE_HUB_SIZE },
  };

  let y = startY + TREE_HUB_SIZE + 10;
  for (const node of visible) {
    const card: PositionedCard = {
      node,
      x: TREE_CARD_X,
      y,
      width: cardW,
      height: CARD_H,
      isChild: false,
    };
    outCards.push(card);
    posById.set(node.nodeId, card);
    y += CARD_H;

    const kids = childrenByParent.get(node.nodeId);
    if (kids && kids.length > 0) {
      const sortedKids = [...kids].sort((a, b) => a.createdAt - b.createdAt);
      for (const kid of sortedKids) {
        y += CHILD_GAP;
        const kidCard: PositionedCard = {
          node: kid,
          x: TREE_CARD_X + TREE_CHILD_INDENT,
          y,
          width: Math.max(150, cardW - TREE_CHILD_INDENT),
          height: CHILD_H,
          isChild: true,
        };
        outCards.push(kidCard);
        posById.set(kid.nodeId, kidCard);
        y += CHILD_H;
      }
    }

    y += CARD_GAP;
  }

  if (stacked.length > 0) {
    const hasActive = stacked.some((n) => isActiveStatus(n.status));
    const lead = stacked.find((n) => isActiveStatus(n.status)) ?? stacked[0];
    const deck: DeckSlot = {
      key: `${DECK_ID}-${kind}`,
      hubKind: kind,
      nodes: stacked,
      x: TREE_CARD_X,
      y,
      width: cardW,
      height: DECK_H,
      hasActive,
      leadBrand: lead.brand,
    };
    outDecks.push(deck);
    for (const s of stacked) {
      deckByNodeId.set(s.nodeId, deck);
    }
    y += DECK_H + CARD_GAP;
  }

  if (nativeStacked.length > 0) {
    const hasActive = nativeStacked.some((n) => isActiveStatus(n.status));
    const lead = nativeStacked.find((n) => isActiveStatus(n.status)) ?? nativeStacked[0];
    const deck: DeckSlot = {
      key: `${DECK_ID}-${kind}-native`,
      hubKind: kind,
      nodes: nativeStacked,
      x: TREE_CARD_X,
      y,
      width: cardW,
      height: DECK_H,
      hasActive,
      leadBrand: lead.brand,
      isNativeDeck: true,
    };
    outDecks.push(deck);
    for (const s of nativeStacked) {
      deckByNodeId.set(s.nodeId, deck);
    }
    y += DECK_H + CARD_GAP;
  }

  const bottomY = visible.length > 0 || stacked.length > 0 || nativeStacked.length > 0 ? y - CARD_GAP : startY + TREE_HUB_SIZE + 4;
  return { hub, bottomY, overflow, stackableNativeCount };
}

function layoutSubtreeLR(
  kind: "agy" | "direct",
  startY: number,
  hubX: number,
  cardX: number,
  cardW: number,
  candidates: AgentNodeSummary[],
  childrenByParent: Map<string, AgentNodeSummary[]>,
  expanded: boolean,
  nativeExpanded: boolean,
  hasBoardPi: boolean,
  nowMs: number,
  posById: Map<string, PositionedCard>,
  deckByNodeId: Map<string, DeckSlot>,
  outCards: PositionedCard[],
  outDecks: DeckSlot[],
): { hub: HubAnchor; bottomY: number; overflow: boolean; stackableNativeCount: number } {
  const { visible, stacked, nativeStacked, stackableNativeCount, overflow } = splitSubtreeSlots(
    candidates,
    expanded,
    nativeExpanded,
    hasBoardPi,
    nowMs,
  );
  const topSlotMidYs: number[] = [];
  let y = startY;

  for (const node of visible) {
    const card: PositionedCard = {
      node,
      x: cardX,
      y,
      width: cardW,
      height: CARD_H,
      isChild: false,
    };
    outCards.push(card);
    posById.set(node.nodeId, card);
    topSlotMidYs.push(y + CARD_H / 2);
    y += CARD_H;

    const kids = childrenByParent.get(node.nodeId);
    if (kids && kids.length > 0) {
      const sortedKids = [...kids].sort((a, b) => a.createdAt - b.createdAt);
      for (const kid of sortedKids) {
        y += CHILD_GAP;
        const kidCard: PositionedCard = {
          node: kid,
          x: cardX + CHILD_INDENT,
          y,
          width: Math.max(140, cardW - CHILD_INDENT),
          height: CHILD_H,
          isChild: true,
        };
        outCards.push(kidCard);
        posById.set(kid.nodeId, kidCard);
        y += CHILD_H;
      }
    }

    y += CARD_GAP;
  }

  if (stacked.length > 0) {
    const hasActive = stacked.some((n) => isActiveStatus(n.status));
    const lead = stacked.find((n) => isActiveStatus(n.status)) ?? stacked[0];
    const deck: DeckSlot = {
      key: `${DECK_ID}-${kind}`,
      hubKind: kind,
      nodes: stacked,
      x: cardX,
      y,
      width: cardW,
      height: DECK_H,
      hasActive,
      leadBrand: lead.brand,
    };
    outDecks.push(deck);
    for (const s of stacked) {
      deckByNodeId.set(s.nodeId, deck);
    }
    topSlotMidYs.push(y + DECK_H / 2);
    y += DECK_H + CARD_GAP;
  }

  if (nativeStacked.length > 0) {
    const hasActive = nativeStacked.some((n) => isActiveStatus(n.status));
    const lead = nativeStacked.find((n) => isActiveStatus(n.status)) ?? nativeStacked[0];
    const deck: DeckSlot = {
      key: `${DECK_ID}-${kind}-native`,
      hubKind: kind,
      nodes: nativeStacked,
      x: cardX,
      y,
      width: cardW,
      height: DECK_H,
      hasActive,
      leadBrand: lead.brand,
      isNativeDeck: true,
    };
    outDecks.push(deck);
    for (const s of nativeStacked) {
      deckByNodeId.set(s.nodeId, deck);
    }
    topSlotMidYs.push(y + DECK_H / 2);
    y += DECK_H + CARD_GAP;
  }

  const minVisualBottom = startY + HUB_BADGE + HUB_CAPTION_H + 4;
  const contentBottom = topSlotMidYs.length > 0 ? y - CARD_GAP : minVisualBottom;
  const bottomY = Math.max(contentBottom, minVisualBottom);

  const hubCenterY =
    topSlotMidYs.length > 0
      ? (topSlotMidYs[0] + topSlotMidYs[topSlotMidYs.length - 1]) / 2
      : startY + HUB_BADGE / 2;
  const badgeY = Math.max(startY, hubCenterY - HUB_BADGE / 2);

  return {
    hub: {
      kind,
      badgeX: hubX + (HUB_ZONE_W - HUB_BADGE) / 2,
      badgeY,
      badgeSize: HUB_BADGE,
      rightAnchor: {
        x: hubX + (HUB_ZONE_W + HUB_BADGE) / 2,
        y: badgeY + HUB_BADGE / 2,
      },
      bottomAnchor: {
        x: hubX + HUB_ZONE_W / 2,
        y: badgeY + HUB_BADGE,
      },
    },
    bottomY,
    overflow,
    stackableNativeCount,
  };
}

function computeGraphLayout(
  canvasWidth: number,
  nodes: AgentNodeSummary[],
  hasPeerEdges: boolean,
  agyReceivingBeam: boolean,
  deckExpanded: boolean,
  nativeExpanded: boolean,
  hasBoardPi: boolean,
  nowMs: number,
  domain: "all" | "agy" | "direct",
  compact: boolean,
): GraphLayout {
  const width = Math.max(260, Math.round(canvasWidth));
  const rightMargin = hasPeerEdges ? 18 : 4;
  const peerReserve = hasPeerEdges ? 18 : 0;
  const usableW = Math.max(240, width - peerReserve);

  let curveGap: number;
  let cardW: number;
  if (usableW >= 500) {
    curveGap = Math.min(76, Math.max(56, Math.round(usableW * 0.115)));
    cardW = Math.min(332, Math.max(296, Math.round(usableW * 0.58)));
  } else if (usableW >= 360) {
    curveGap = Math.min(48, Math.max(38, Math.round(usableW * 0.105)));
    cardW = Math.min(312, Math.max(276, usableW - HUB_ZONE_W - curveGap - 24));
  } else {
    curveGap = Math.max(28, Math.round(usableW * 0.095));
    cardW = Math.max(176, usableW - HUB_ZONE_W - curveGap - 16);
  }
  if (HUB_ZONE_W + curveGap + cardW > usableW - 12) {
    cardW = Math.max(176, usableW - 12 - HUB_ZONE_W - curveGap);
  }
  if (HUB_ZONE_W + curveGap + cardW > usableW - 12) {
    curveGap = Math.max(30, usableW - 12 - HUB_ZONE_W - cardW);
  }
  const diagramW = HUB_ZONE_W + curveGap + cardW;
  const hubX = Math.max(12, Math.round((usableW - diagramW) / 2));
  const cardX = hubX + HUB_ZONE_W + curveGap;

  const nodeById = new Map<string, AgentNodeSummary>();
  for (const n of nodes) nodeById.set(n.nodeId, n);

  const agyCandidates: AgentNodeSummary[] = [];
  const directCandidates: AgentNodeSummary[] = [];
  const childrenByParent = new Map<string, AgentNodeSummary[]>();

  for (const n of nodes) {
    if (n.parent.kind === "node" && nodeById.has(n.parent.id)) {
      const list = childrenByParent.get(n.parent.id) ?? [];
      list.push(n);
      childrenByParent.set(n.parent.id, list);
    } else if (n.parent.kind === "direct") {
      directCandidates.push(n);
    } else {
      agyCandidates.push(n);
    }
  }

  const hasAgyRoot =
    domain !== "direct" &&
    (agyCandidates.length > 0 || agyReceivingBeam || (domain === "agy"));
  const hasDirectRoot =
    domain !== "agy" &&
    (directCandidates.length > 0 || (domain === "direct"));

  const cards: PositionedCard[] = [];
  const decks: DeckSlot[] = [];
  const posById = new Map<string, PositionedCard>();
  const deckByNodeId = new Map<string, DeckSlot>();

  let agyHub: HubAnchor | null = null;
  let directHub: HubAnchor | null = null;
  let cursorY = TOP_PAD;
  let hasOverflow = false;
  let mixedNativeCount = 0;

  if (hasAgyRoot || (domain === "all" && !hasDirectRoot)) {
    const res = compact
      ? layoutSubtreeTree(
          "agy",
          cursorY,
          width,
          rightMargin,
          agyCandidates,
          childrenByParent,
          deckExpanded,
          nativeExpanded,
          hasBoardPi,
          nowMs,
          posById,
          deckByNodeId,
          cards,
          decks,
        )
      : layoutSubtreeLR(
          "agy",
          cursorY,
          hubX,
          cardX,
          cardW,
          agyCandidates,
          childrenByParent,
          deckExpanded,
          nativeExpanded,
          hasBoardPi,
          nowMs,
          posById,
          deckByNodeId,
          cards,
          decks,
        );
    agyHub = res.hub;
    cursorY = res.bottomY;
    hasOverflow = hasOverflow || res.overflow;
    mixedNativeCount += res.stackableNativeCount;
  }

  if (hasDirectRoot) {
    if (agyHub) cursorY += compact ? 18 : TREE_GAP_Y;
    const res = compact
      ? layoutSubtreeTree(
          "direct",
          cursorY,
          width,
          rightMargin,
          directCandidates,
          childrenByParent,
          deckExpanded,
          nativeExpanded,
          hasBoardPi,
          nowMs,
          posById,
          deckByNodeId,
          cards,
          decks,
        )
      : layoutSubtreeLR(
          "direct",
          cursorY,
          hubX,
          cardX,
          cardW,
          directCandidates,
          childrenByParent,
          deckExpanded,
          nativeExpanded,
          hasBoardPi,
          nowMs,
          posById,
          deckByNodeId,
          cards,
          decks,
        );
    directHub = res.hub;
    cursorY = res.bottomY;
    hasOverflow = hasOverflow || res.overflow;
    mixedNativeCount += res.stackableNativeCount;
  }

  return {
    width,
    height: Math.max(60, Math.round(cursorY + 4)),
    agyHub,
    directHub,
    cards,
    decks,
    posById,
    deckByNodeId,
    hasOverflow,
    mixedNativeCount,
  };
}

export function RelationshipGraph({
  onSelectNode,
  domain = "all",
  selectedNodeId = null,
  compact = false,
}: RelationshipGraphProps): JSX.Element {
  const canvasRef = useRef<HTMLDivElement>(null);
  const [canvasWidth, setCanvasWidth] = useState(compact ? 290 : 380);
  const [deckExpanded, setDeckExpanded] = useState(false);
  const [hoverFrozenNow, setHoverFrozenNow] = useState<number | null>(null);
  const now = clockNow.value;
  const effectiveNow = hoverFrozenNow ?? now;
  const [nodeMilestones, setNodeMilestones] = useState<
    Record<string, { seq: number; kind: "done" | "abort" | "error" }>
  >({});
  const prevNodeStatusRef = useRef<Map<string, NodeStatus>>(new Map());
  const nodeMsSeqRef = useRef(0);

  const nodes = getAllNodes();
  const edges = peerEdges.value;
  const pulses = beamPulses.value;
  const collapsed = compact ? false : graphCollapsed.value;
  const hovered = hoveredNodeId.value;
  const domainNodes =
    domain === "all"
      ? nodes
      : (() => {
          const map = new Map<string, AgentNodeSummary>();
          for (const n of nodes) map.set(n.nodeId, n);
          return nodes.filter((n) => {
            let cur: AgentNodeSummary | undefined = n;
            let guard = 0;
            while (cur && cur.parent.kind === "node" && guard < 8) {
              cur = map.get(cur.parent.id);
              guard += 1;
            }
            const isDirect = cur ? cur.parent.kind === "direct" : n.parent.kind === "direct";
            return domain === "direct" ? isDirect : !isDirect;
          });
        })();
  const activeCount = domainNodes.filter((n) => isActiveStatus(n.status)).length;
  void activeCount;

  useEffect(() => {
    if (collapsed) return;
    const el = canvasRef.current;
    if (!el) return;

    const update = () => {
      const rect = el.getBoundingClientRect();
      if (rect.width > 0) {
        setCanvasWidth(Math.round(rect.width));
      }
    };
    update();

    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [collapsed, domain]);

  const nodeMap = new Map<string, AgentNodeSummary>();
  for (const n of nodes) nodeMap.set(n.nodeId, n);
  const agyAllNodes: AgentNodeSummary[] = [];
  const directAllNodes: AgentNodeSummary[] = [];
  for (const n of nodes) {
    let root: AgentNodeSummary = n;
    let guard = 0;
    while (root.parent.kind === "node" && guard < 8) {
      const p = nodeMap.get(root.parent.id);
      if (!p) break;
      root = p;
      guard += 1;
    }
    if (root.parent.kind === "direct") directAllNodes.push(n);
    else agyAllNodes.push(n);
  }

  // Per-node completion / abort / error subtle card edge afterglow
  useEffect(() => {
    const prev = prevNodeStatusRef.current;
    const next = new Map<string, NodeStatus>();
    const newlyTriggered: Array<{ id: string; kind: "done" | "abort" | "error" }> = [];
    for (const n of nodes) {
      next.set(n.nodeId, n.status);
      const old = prev.get(n.nodeId);
      if (old && old !== n.status) {
        const wasActive = isActiveStatus(old);
        if (n.status === "error") newlyTriggered.push({ id: n.nodeId, kind: "error" });
        else if (n.status === "aborted") newlyTriggered.push({ id: n.nodeId, kind: "abort" });
        else if (wasActive && (n.status === "idle" || n.status === "hibernated")) {
          newlyTriggered.push({ id: n.nodeId, kind: "done" });
        }
      }
    }
    prevNodeStatusRef.current = next;
    if (newlyTriggered.length === 0) return;

    const addedSeqs: Array<{ id: string; seq: number }> = [];
    setNodeMilestones((curr) => {
      const updated = { ...curr };
      for (const item of newlyTriggered) {
        nodeMsSeqRef.current += 1;
        updated[item.id] = { seq: nodeMsSeqRef.current, kind: item.kind };
        addedSeqs.push({ id: item.id, seq: nodeMsSeqRef.current });
      }
      return updated;
    });

    const t = window.setTimeout(() => {
      setNodeMilestones((curr) => {
        let changed = false;
        const copy = { ...curr };
        for (const a of addedSeqs) {
          if (copy[a.id]?.seq === a.seq) {
            delete copy[a.id];
            changed = true;
          }
        }
        return changed ? copy : curr;
      });
    }, 2200);
    return () => window.clearTimeout(t);
  }, [nodes]);

  const agyRhythm = resolveHubRhythm(agyAllNodes);
  const directRhythm = resolveHubRhythm(directAllNodes);
  const arrivedMap = justArrivedIds.value;
  const agyHandoff = agyAllNodes.some((n) => arrivedMap[n.nodeId] === "agy");

  const agyMotion = useHubMotion(agyRhythm, !collapsed);
  const directMotion = useHubMotion(directRhythm, !collapsed);

  const agyReceivingBeam =
    domain !== "direct" &&
    pulses.some((p) => p.kind === "beam_agy" || p.toTarget === "agy");
  const curBoardId = boardMeta.value?.boardId ?? "";
  const allBoardNodes = getAllNodes();
  const hasBoardPi = allBoardNodes.some((n) => !isNativeNode(n));
  const selectedIsNative = Boolean(
    compact && selectedNodeId && isNativeNode(nodeMap.get(selectedNodeId)),
  );
  const nativeExpanded = selectedIsNative || isNativeStackExpanded(curBoardId);
  const hasVisiblePeer = edges.some((e) => e.kind !== "beam_agy");
  const layout = computeGraphLayout(
    canvasWidth,
    nodes,
    hasVisiblePeer,
    agyReceivingBeam,
    deckExpanded,
    nativeExpanded,
    hasBoardPi,
    effectiveNow,
    domain,
    compact,
  );

  // Keep selected node scrolled into view inside the compact master-detail rail
  useEffect(() => {
    if (!compact || !selectedNodeId) return;
    const el = canvasRef.current?.querySelector<HTMLElement>(".rel-card.is-selected");
    if (el) {
      el.scrollIntoView({ block: "nearest", behavior: "smooth" });
    }
  }, [compact, selectedNodeId]);

  useEffect(() => {
    if (!layout.hasOverflow && deckExpanded) {
      setDeckExpanded(false);
    }
  }, [layout.hasOverflow, deckExpanded]);

  const hasFocusHover = Boolean(
    hovered &&
      nodes.length >= 2 &&
      (layout.posById.has(hovered) || layout.deckByNodeId.has(hovered)),
  );
  const highlightedIds = new Set<string>();
  const highlightedDecks = new Set<string>();
  let hoveredHubKind: "agy" | "direct" | null = null;
  if (hovered) {
    highlightedIds.add(hovered);
    const hoveredNode = nodeMap.get(hovered);
    if (hoveredNode?.parent.kind === "node") {
      highlightedIds.add(hoveredNode.parent.id);
    }
    for (const n of nodes) {
      if (n.parent.kind === "node" && n.parent.id === hovered) {
        highlightedIds.add(n.nodeId);
      }
    }
    if (hoveredNode) {
      let root: AgentNodeSummary = hoveredNode;
      let guard = 0;
      while (root.parent.kind === "node" && guard < 8) {
        const p = nodeMap.get(root.parent.id);
        if (!p) break;
        root = p;
        guard += 1;
      }
      hoveredHubKind = root.parent.kind === "direct" ? "direct" : "agy";
    }
    const deck = layout.deckByNodeId.get(hovered);
    if (deck) highlightedDecks.add(deck.key);
  }

  const visiblePeerEdges: Array<{
    edge: PeerEdge;
    fromPt: Point;
    toPt: Point;
    isHighlighted: boolean;
  }> = [];

  for (const edge of edges) {
    if (edge.kind === "beam_agy") continue;
    const fromPos = layout.posById.get(edge.fromNodeId);
    const fromDeck = layout.deckByNodeId.get(edge.fromNodeId);
    const toPos = layout.posById.get(edge.toNodeId);
    const toDeck = layout.deckByNodeId.get(edge.toNodeId);

    const fromPt = fromPos
      ? { x: fromPos.x + fromPos.width, y: fromPos.y + fromPos.height / 2 }
      : fromDeck
        ? { x: fromDeck.x + fromDeck.width, y: fromDeck.y + fromDeck.height / 2 }
        : null;
    const toPt = toPos
      ? { x: toPos.x + toPos.width, y: toPos.y + toPos.height / 2 }
      : toDeck
        ? { x: toDeck.x + toDeck.width, y: toDeck.y + toDeck.height / 2 }
        : null;

    if (!fromPt || !toPt || (fromPt.x === toPt.x && fromPt.y === toPt.y)) {
      continue;
    }
    const isHi = hovered === edge.fromNodeId || hovered === edge.toNodeId;
    if (isHi && hovered) {
      highlightedIds.add(edge.fromNodeId);
      highlightedIds.add(edge.toNodeId);
    }
    visiblePeerEdges.push({
      edge,
      fromPt,
      toPt,
      isHighlighted: isHi,
    });
  }

  const renderedPulses: Array<{
    pulse: BeamPulse;
    d: string;
    color: string;
    isReverseToAgy: boolean;
  }> = [];

  for (const pulse of pulses) {
    const srcNode = nodes.find((n) => n.nodeId === pulse.fromNodeId);
    const srcPos = layout.posById.get(pulse.fromNodeId);
    const srcDeck = layout.deckByNodeId.get(pulse.fromNodeId);
    const srcLeft = srcPos
      ? { x: srcPos.x, y: srcPos.y + srcPos.height / 2 }
      : srcDeck
        ? { x: srcDeck.x, y: srcDeck.y + srcDeck.height / 2 }
        : null;
    if (!srcLeft) continue;
    const color = srcNode ? brandColorVar(srcNode.brand) : "var(--ring-primary)";

    if (pulse.kind === "beam_agy" || pulse.toTarget === "agy") {
      const hubAnchor =
        layout.agyHub?.rightAnchor ??
        layout.directHub?.rightAnchor ?? { x: 64, y: layout.height / 2 };
      renderedPulses.push({
        pulse,
        d: horizontalBezier(srcLeft, hubAnchor),
        color,
        isReverseToAgy: true,
      });
    } else {
      const dstPos = layout.posById.get(pulse.toTarget);
      if (dstPos) {
        const fromRight = srcPos
          ? { x: srcPos.x + srcPos.width, y: srcPos.y + srcPos.height / 2 }
          : { x: srcDeck!.x + srcDeck!.width, y: srcDeck!.y + srcDeck!.height / 2 };
        const toRight = { x: dstPos.x + dstPos.width, y: dstPos.y + dstPos.height / 2 };
        renderedPulses.push({
          pulse,
          d: rightEdgePeerArc(fromRight, toRight, 14),
          color,
          isReverseToAgy: false,
        });
      }
    }
  }

  const collapsedBar = (() => {
    const hasAgy = agyAllNodes.length > 0 || agyReceivingBeam;
    const hasDirect = directAllNodes.length > 0;
    const showBoth = hasAgy && hasDirect;
    const directOnly = !hasAgy && hasDirect;
    return (
      <div class="rel-graph-collapsed-bar">
        <button
          type="button"
          class="rel-graph-expand-pill"
          aria-expanded={false}
          title="Expand topology graph"
          onClick={() => {
            graphCollapsed.value = false;
          }}
        >
          {showBoth ? (
            <>
              <AntigravityHubIcon size={14} />
              <DirectHubIcon size={13} />
            </>
          ) : directOnly ? (
            <DirectHubIcon size={13} />
          ) : (
            <AntigravityHubIcon size={14} />
          )}
          <span class="rel-graph-expand-meta">
            · {activeCount > 0 ? `${activeCount} active` : `${nodes.length} nodes`}
          </span>
          <ChevronIcon size={14} direction="down" />
        </button>
      </div>
    );
  })();

  const renderHub = (
    hub: HubAnchor,
    label: string,
    isAgy: boolean,
    rhythm: HubRhythm,
    motion: HubMotionState,
  ) => {
    const isActive = rhythm.activeCount > 0;
    const ms = motion.milestone;
    const badgeClasses = [
      "rel-hub-badge",
      compact ? "is-compact" : "",
      motion.haloOn ? "is-halo-on" : "",
      motion.macroMode === "streaming" ? "is-tempo-streaming" : "",
      isActive ? "is-emitting" : "",
      isAgy && agyReceivingBeam ? "is-receiving-beam" : "",
      isAgy && agyHandoff ? "is-hub-handoff" : "",
      !compact ? "is-interactive" : "",
    ]
      .filter(Boolean)
      .join(" ");

    const inner = (
      <>
        <span class="rel-hub-halo" aria-hidden="true" />
        {isActive ? <span class="rel-hub-wave" aria-hidden="true" /> : null}
        {ms ? (
          <span
            key={`ag-${ms.seq}`}
            class={`rel-hub-afterglow is-ms-${ms.kind}`}
            aria-hidden="true"
          />
        ) : null}
        {ms ? (
          <span
            key={`ms-${ms.seq}`}
            class={`rel-hub-milestone is-ms-${ms.kind}`}
            aria-hidden="true"
          />
        ) : null}
        <span class="rel-hub-core" aria-hidden="true" />
        <span class="rel-hub-rim" aria-hidden="true" />
        <span class="rel-hub-icon">
          {isAgy ? (
            <AntigravityHubIcon size={20} />
          ) : (
            <DirectHubIcon size={compact ? 18 : 19} />
          )}
        </span>
      </>
    );

    const isHubDimmed =
      hasFocusHover &&
      hoveredHubKind !== null &&
      (isAgy ? hoveredHubKind !== "agy" : hoveredHubKind !== "direct");
    return (
      <div
        class={`rel-hub-anchor${isAgy ? " is-agy" : " is-direct"}${compact ? " is-tree-hub" : ""}${isHubDimmed ? " is-dimmed" : ""}`}
        style={
          {
            left: `${hub.badgeX}px`,
            top: `${hub.badgeY}px`,
            width: `${compact ? hub.badgeSize : HUB_ZONE_W}px`,
          } as JSX.CSSProperties
        }
        title={
          !compact
            ? `${label} — click to collapse topology`
            : isAgy
              ? "AGY Primary Orchestrator"
              : "Pi standalone sessions"
        }
      >
        {!compact ? (
          <button
            type="button"
            class={badgeClasses}
            aria-label="Collapse topology"
            onClick={() => {
              graphCollapsed.value = true;
            }}
          >
            {inner}
          </button>
        ) : (
          <div class={badgeClasses} aria-label={label}>
            {inner}
          </div>
        )}
      </div>
    );
  };

  const activeComets: Array<{
    key: string;
    d: string;
    beamMode: string;
    vars: JSX.CSSProperties;
    isDimmed: boolean;
  }> = [];

  const cardPaths = layout.cards.map((pos) => {
    const { node } = pos;
    let d = "";
    if (pos.isChild && node.parent.kind === "node") {
      const parentPos = layout.posById.get(node.parent.id);
      if (!parentPos) return null;
      d = compact
        ? treeElbowPath(parentPos.x + 8, parentPos.y + parentPos.height, pos.x, pos.y + pos.height / 2, 7)
        : childBranchPath(parentPos, pos);
    } else {
      const hub =
        node.parent.kind === "direct" && layout.directHub
          ? layout.directHub
          : layout.agyHub ?? layout.directHub;
      if (!hub) return null;
      d = compact
        ? treeElbowPath(hub.bottomAnchor.x, hub.bottomAnchor.y, pos.x, pos.y + pos.height / 2, 9)
        : horizontalBezier(hub.rightAnchor, {
            x: pos.x,
            y: pos.y + pos.height / 2,
          });
    }
    const active = isActiveStatus(node.status);
    const color = statusOpticColor(node.status, node.activity.kind);
    const beamMode = resolveBeamMode(node);
    const vars = beamTimingVars(node.nodeId, color, beamMode);
    if (active) {
      activeComets.push({
        key: `comet-${node.nodeId}`,
        d,
        beamMode,
        vars,
        isDimmed: hasFocusHover && !highlightedIds.has(node.nodeId),
      });
    }
    return { pos, node, d, active, vars };
  });

  const deckPaths = layout.decks.map((deck) => {
    const hub =
      deck.hubKind === "direct" && layout.directHub
        ? layout.directHub
        : layout.agyHub ?? layout.directHub;
    if (!hub) return null;
    const topPeek = Math.min(2, Math.max(0, deck.nodes.length - 1)) * 4;
    const anchorY = deck.y + (deck.height + topPeek) / 2;
    const d = compact
      ? treeElbowPath(hub.bottomAnchor.x, hub.bottomAnchor.y, deck.x, anchorY, 9)
      : horizontalBezier(hub.rightAnchor, {
          x: deck.x,
          y: anchorY,
        });
    const color =
      deck.leadBrand === "other"
        ? "var(--text-secondary)"
        : brandColorVar(deck.leadBrand);
    const vars = beamTimingVars(deck.key, color, "is-beam-thinking");
    if (deck.hasActive) {
      activeComets.push({
        key: `comet-${deck.key}`,
        d,
        beamMode: "is-beam-thinking",
        vars,
        isDimmed: hasFocusHover && !highlightedDecks.has(deck.key),
      });
    }
    return { deck, d, vars };
  });

  return (
    <section
      class={`rel-graph${compact ? " is-compact" : ""}${domain !== "all" ? ` is-domain-${domain}` : ""}${collapsed ? " is-collapsed" : ""}`}
      aria-label="Agent relationship topology"
      onMouseLeave={() => {
        if (hoverFrozenNow !== null) setHoverFrozenNow(null);
      }}
    >
      {collapsed ? collapsedBar : null}
      <SmoothCollapse open={!collapsed} unmountOnClose={false}>
      <div
        class="rel-graph-canvas"
        ref={canvasRef}
        style={{ height: `${layout.height}px` }}
      >
        <svg
          class="rel-graph-svg"
          viewBox={`0 0 ${layout.width} ${layout.height}`}
          width={layout.width}
          height={layout.height}
          aria-hidden="true"
        >
          {cardPaths.map((entry) => {
            if (!entry) return null;
            const { pos, node, d, active, vars } = entry;
            const isError = node.status === "error";
            const isAborted = node.status === "aborted";
            const isHi = highlightedIds.has(node.nodeId);
            const isDim = hasFocusHover && !isHi;

            return (
              <g key={`edge-${node.nodeId}`} class={isDim ? "is-dimmed" : undefined} style={vars}>
                {active ? (
                  <>
                    <path d={d} class="graph-beam-glow-track" />
                    <path d={d} class="graph-beam-active-base" />
                  </>
                ) : isError ? (
                  <path
                    d={d}
                    class={`graph-beam-error${isHi ? " is-highlighted" : ""}`}
                  />
                ) : isAborted ? (
                  <path
                    d={d}
                    class={`graph-beam-aborted${isHi ? " is-highlighted" : ""}`}
                  />
                ) : (
                  <path
                    d={d}
                    class={`graph-beam-resting${pos.isChild ? " is-secondary-row" : ""}${isHi ? " is-highlighted" : ""}`}
                  />
                )}
              </g>
            );
          })}

          {deckPaths.map((entry) => {
            if (!entry) return null;
            const { deck, d, vars } = entry;
            const isHi = highlightedDecks.has(deck.key);
            const isDim = hasFocusHover && !isHi;
            return (
              <g key={`edge-${deck.key}`} class={isDim ? "is-dimmed" : undefined} style={vars}>
                {deck.hasActive ? (
                  <path d={d} class="graph-beam-active-base" />
                ) : (
                  <path
                    d={d}
                    class={`graph-beam-resting graph-beam-deck${isHi ? " is-highlighted" : ""}`}
                  />
                )}
              </g>
            );
          })}

          {visiblePeerEdges.map(({ edge, fromPt, toPt, isHighlighted }, idx) => {
            const d = rightEdgePeerArc(fromPt, toPt, 12 + (idx % 2) * 5);
            const isDim = hasFocusHover && !isHighlighted;
            return (
              <g key={`peer-${edge.id}`} class={isDim ? "is-dimmed" : undefined}>
                {edge.active ? (
                  <path d={d} class="graph-beam-peer-active-base" />
                ) : (
                  <path
                    d={d}
                    class={`graph-beam-peer-settled${isHighlighted ? " is-highlighted" : ""}`}
                  />
                )}
              </g>
            );
          })}

          {renderedPulses.map(({ pulse, d, color, isReverseToAgy }) => (
            <g
              key={`pulse-${pulse.id}`}
              style={{ "--beam-color": color } as JSX.CSSProperties}
            >
              <path d={d} class="graph-beam-reverse-glow" />
              <path
                d={d}
                pathLength={100}
                class={
                  isReverseToAgy
                    ? "graph-beam-reverse"
                    : "graph-beam-peer-pulse"
                }
              />
            </g>
          ))}
        </svg>

        {activeComets.length > 0 || visiblePeerEdges.some((e) => e.edge.active) ? (
          <div class="rel-beam-layer" aria-hidden="true">
            {activeComets.map((c) => {
              const showP2 =
                c.beamMode === "is-beam-tool" ||
                c.beamMode === "is-beam-streaming";
              const showP3 = c.beamMode === "is-beam-streaming";
              const dimCls = c.isDimmed ? " is-dimmed" : "";
              return (
                <>
                  <span
                    key={c.key}
                    class={`rel-beam-comet is-p1${dimCls}`}
                    style={
                      {
                        ...c.vars,
                        offsetPath: `path("${c.d}")`,
                      } as JSX.CSSProperties
                    }
                  />
                  {showP2 ? (
                    <span
                      key={`${c.key}-p2`}
                      class={`rel-beam-comet is-p2${dimCls}`}
                      style={
                        {
                          ...c.vars,
                          offsetPath: `path("${c.d}")`,
                        } as JSX.CSSProperties
                      }
                    />
                  ) : null}
                  {showP3 ? (
                    <span
                      key={`${c.key}-p3`}
                      class={`rel-beam-comet is-p3${dimCls}`}
                      style={
                        {
                          ...c.vars,
                          offsetPath: `path("${c.d}")`,
                        } as JSX.CSSProperties
                      }
                    />
                  ) : null}
                  {c.beamMode === "is-beam-tool" ? (
                    <span
                      key={`${c.key}-ret`}
                      class={`rel-beam-comet-return${dimCls}`}
                      style={
                        {
                          ...c.vars,
                          offsetPath: `path("${c.d}")`,
                        } as JSX.CSSProperties
                      }
                    />
                  ) : null}
                </>
              );
            })}
            {visiblePeerEdges.map(({ edge, fromPt, toPt }, idx) => {
              if (!edge.active) return null;
              const d = rightEdgePeerArc(fromPt, toPt, 12 + (idx % 2) * 5);
              return (
                <>
                  <span
                    key={`peer-c-fwd-${edge.id}`}
                    class="rel-peer-comet-fwd"
                    style={{ offsetPath: `path("${d}")` } as JSX.CSSProperties}
                  />
                  <span
                    key={`peer-c-rev-${edge.id}`}
                    class="rel-peer-comet-rev"
                    style={{ offsetPath: `path("${d}")` } as JSX.CSSProperties}
                  />
                </>
              );
            })}
          </div>
        ) : null}

        {layout.agyHub
          ? renderHub(layout.agyHub, "AGY", true, agyRhythm, agyMotion)
          : null}
        {layout.directHub
          ? renderHub(layout.directHub, "Pi", false, directRhythm, directMotion)
          : null}

        {layout.cards.map((pos) => {
          const { node } = pos;
          const active = isActiveStatus(node.status);
          const isError = node.status === "error";
          const isAborted = node.status === "aborted";
          const isNative = isNativeNode(node);
          const displayName = isNative
            ? (node.nativeMeta?.roleLabel?.trim() || node.title.trim() || node.nativeMeta?.subagentType || node.handle)
            : `@${node.handle}`;
          const isHi = hovered === node.nodeId;
          const color = isNative && node.brand === "other" ? "var(--text-secondary)" : brandColorVar(node.brand);
          const opticColor = statusOpticColor(node.status, node.activity.kind);
          const beamMode = resolveBeamMode(node);
          const beamVars = beamTimingVars(node.nodeId, opticColor, beamMode);
          const ms = nodeMilestones[node.nodeId];
          const modeLabel = isNative ? "Native" : node.mode === "write" ? "Write" : "Read Only";
          const timeLabel = active
            ? formatDurationCompact((now - (node.startedAt ?? node.createdAt)) / 1000)
            : formatRelativeTime(node.finishedAt ?? node.updatedAt, now);
          const nativeModelInfo = isNative
            ? formatNativeModelMeta(node.model, node.nativeMeta?.subagentType)
            : null;
          const modelLabel = nativeModelInfo ? nativeModelInfo.model : shortModelName(node.model);
          const thinkingLabel = nativeModelInfo
            ? nativeModelInfo.thinking
            : node.thinking && node.thinking !== "off"
              ? node.thinking
              : null;

          let tailText: string | null = null;
          let tailClass = "";
          const ctxLabel = formatContextPct(node.contextPct, node.tokenTotal);
          if (active) {
            const hasTps = node.decodeTps != null && node.decodeTps > 0;
            if (node.activity.kind === "streaming" && hasTps) {
              tailText = `${Math.round(node.decodeTps!)} tok/s`;
              tailClass = " is-live";
            } else if (ctxLabel) {
              tailText = ctxLabel;
              tailClass = " is-live";
            }
          } else if (isError) {
            tailText = "Error";
            tailClass = " is-err";
          } else if (isAborted) {
            tailText = "Aborted";
            tailClass = " is-warn";
          } else if (ctxLabel) {
            tailText = ctxLabel;
          }

          const isSelected = selectedNodeId === node.nodeId;
          const isDim = hasFocusHover && !highlightedIds.has(node.nodeId);
          const arrivedOrigin = arrivedMap[node.nodeId] ?? null;
          return (
            <button
              key={node.nodeId}
              type="button"
              class={`rel-card${isNative ? " is-native" : ""}${pos.isChild ? " is-child" : ""}${active ? " is-active" : ""}${isHi ? " is-hovered" : ""}${isSelected ? " is-selected" : ""}${isDim ? " is-dimmed" : ""}${isError ? " is-error" : ""}${isAborted ? " is-aborted" : ""}${arrivedOrigin === "agy" ? " is-arrive-agy" : arrivedOrigin === "direct" ? " is-arrive-direct" : ""}`}
              style={
                {
                  ...beamVars,
                  left: `${pos.x}px`,
                  top: `${pos.y}px`,
                  width: `${pos.width}px`,
                  height: `${pos.height}px`,
                  "--tile-brand": color,
                  "--optic-color": opticColor,
                } as JSX.CSSProperties
              }
              title={`${displayName} · ${modelLabel}${thinkingLabel ? `:${thinkingLabel}` : ""} (${node.status})`}
              onClick={() => onSelectNode(node.nodeId)}
              onMouseEnter={() => {
                hoveredNodeId.value = node.nodeId;
              }}
              onMouseLeave={() => {
                if (hoveredNodeId.peek() === node.nodeId) {
                  hoveredNodeId.value = null;
                }
              }}
            >
              {active ? (
                <>
                  <span class="rel-card-optics" aria-hidden="true">
                    <span class="rel-card-port-whisper" />
                  </span>
                  <span class="rel-card-rim-breath" aria-hidden="true" />
                </>
              ) : null}
              {ms ? (
                <span
                  key={`cms-${ms.seq}`}
                  class={`rel-card-afterglow is-ms-${ms.kind}`}
                  aria-hidden="true"
                />
              ) : null}
              {isNative ? (
                <AntigravityHubIcon
                  size={pos.isChild ? 15 : 16}
                  className="rel-card-icon is-native-icon"
                />
              ) : (
                <BrandIcon
                  brand={node.brand}
                  size={pos.isChild ? 15 : 16}
                  className="rel-card-icon"
                />
              )}
              <div class="rel-card-body">
                <div class="rel-card-top">
                  <span class="rel-card-handle">{displayName}</span>
                  {compact ? (
                    isNative ? (
                      <span
                        class="rel-card-mode is-native-tag is-compact-tag"
                        title="Native AGY subagent (read-only)"
                      >
                        N
                      </span>
                    ) : node.mode === "write" ? (
                      <span
                        class="rel-card-mode is-write is-compact-tag"
                        title="Write mode"
                      >
                        W
                      </span>
                    ) : null
                  ) : (
                    <span
                      class={`rel-card-mode${isNative ? " is-native-tag" : node.mode === "write" ? " is-write" : ""}`}
                    >
                      {modeLabel}
                    </span>
                  )}
                  <span class="rel-card-spacer" />
                  {active ? <span class="rel-card-time">{timeLabel}</span> : null}
                  <StatusLed
                    status={node.status}
                    activityKind={node.activity.kind}
                    isNative={isNative}
                    size="sm"
                  />
                </div>
                <div class="rel-card-meta">
                  <span class="rel-card-meta-left">
                    <span class={`rel-card-model${nativeModelInfo?.isFallback ? " is-type-fallback" : ""}`}>
                      {modelLabel}
                    </span>
                    {thinkingLabel ? (
                      <span class="rel-card-sep">· {thinkingLabel}</span>
                    ) : null}
                  </span>
                  {tailText ? (
                    <span class={`rel-card-tail${tailClass}`}>{tailText}</span>
                  ) : null}
                </div>
              </div>
            </button>
          );
        })}

        {layout.decks.map((deck) => {
          const isHi = highlightedDecks.has(deck.key);
          const isDim = hasFocusHover && !isHi;
          const leadNode = deck.nodes[0];
          const leadIsNative = Boolean(deck.isNativeDeck || isNativeNode(leadNode));
          const leadTitle = deck.isNativeDeck
            ? leadNode.nativeMeta?.roleLabel?.trim() ||
              leadNode.title.trim() ||
              leadNode.nativeMeta?.subagentType ||
              "Native subagents"
            : `+${deck.nodes.length} more`;
          const leadSub = deck.isNativeDeck
            ? (() => {
                const info = formatNativeModelMeta(leadNode.model, leadNode.nativeMeta?.subagentType);
                return info.thinking ? `${info.model} · ${info.thinking}` : info.model;
              })()
            : null;
          const ledNode = deck.isNativeDeck
            ? deck.nodes.find((n) => isActiveStatus(n.status)) ??
              deck.nodes.find((n) => n.status === "idle") ??
              null
            : null;
          return (
            <CardStackDeck
              key={deck.key}
              variant="topo"
              count={deck.nodes.length}
              leadTitle={leadTitle}
              leadSub={leadSub}
              leadBrand={deck.leadBrand}
              leadIsNative={leadIsNative}
              genericOverflow={!deck.isNativeDeck}
              hasActive={deck.hasActive}
              showLed={deck.isNativeDeck ? Boolean(ledNode) : deck.hasActive}
              leadStatus={ledNode?.status ?? leadNode.status}
              leadActivityKind={ledNode?.activity.kind ?? leadNode.activity.kind}
              layers={deck.nodes.slice(0, 3).map((n) => ({
                nodeId: n.nodeId,
                engine: n.engine ?? "pi",
                brand: n.brand,
                title: isNativeNode(n) ? (n.title || n.handle) : `@${n.handle}`,
                status: n.status,
                activityKind: n.activity.kind,
              }))}
              className={`${isHi ? "is-hovered" : ""}${isDim ? " is-dimmed" : ""}`.trim() || undefined}
              style={{
                left: `${deck.x}px`,
                top: `${deck.y}px`,
                width: `${deck.width}px`,
                height: `${deck.height}px`,
              }}
              title={
                deck.isNativeDeck
                  ? `Expand ${deck.nodes.length} idle native subagents`
                  : `Expand ${deck.nodes.length} stacked agents`
              }
              onClick={() => {
                if (deck.isNativeDeck) {
                  setNativeStackExpanded(curBoardId, true);
                } else {
                  setDeckExpanded(true);
                }
              }}
              onMouseEnter={() => {
                if (hoverFrozenNow === null) setHoverFrozenNow(now);
              }}
              onMouseLeave={() => setHoverFrozenNow(null)}
            />
          );
        })}
      </div>

      {(deckExpanded && layout.hasOverflow) || (compact && nativeExpanded && layout.mixedNativeCount > 0 && !selectedIsNative) ? (
        <div class="rel-deck-collapse-row">
          {compact && nativeExpanded && layout.mixedNativeCount > 0 && !selectedIsNative ? (
            <button
              type="button"
              class="rel-deck-collapse-stack-btn"
              aria-label="Stack native subagents"
              title="Fold native subagents into stack"
              onClick={() => setNativeStackExpanded(curBoardId, false)}
            >
              <AntigravityHubIcon size={11} />
              <span>Stack {layout.mixedNativeCount} native</span>
              <ChevronIcon size={11} direction="up" />
            </button>
          ) : null}
          {deckExpanded && layout.hasOverflow ? (
            <button
              type="button"
              class="rel-deck-collapse-icon-btn"
              aria-label="Collapse stacked agents"
              title="Collapse stack"
              onClick={() => setDeckExpanded(false)}
            >
              <ChevronIcon size={14} direction="up" />
            </button>
          ) : null}
        </div>
      ) : null}
      </SmoothCollapse>
    </section>
  );
}
