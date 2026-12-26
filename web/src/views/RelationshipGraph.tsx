import type { JSX } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { shortModelName } from "../bridge";
import {
  AntigravityHubIcon,
  BrandIcon,
  ChevronIcon,
  CollapseIcon,
  DirectHubIcon,
  StatusLed,
  brandColorVar,
} from "../icons";
import {
  beamPulses,
  getAllNodes,
  graphCollapsed,
  hoveredNodeId,
  isActiveStatus,
  peerEdges,
} from "../store/board";
import type { AgentNodeSummary, BeamPulse, PeerEdge, ProviderBrand } from "../types";

export interface RelationshipGraphProps {
  onSelectNode: (nodeId: string) => void;
}

const MAX_VISIBLE_TOP_TILES = 8;
const DECK_ID = "__stacked_deck__";

const HUB_Y = 8;
const HUB_H = 28;
const ROW_H = 34;
const ROW_GAP = 10;
const CHILD_GAP_Y = 24;
const CHILD_H = 32;
const TREE_GAP_Y = 18;
const MIN_PILL_W = 136;

interface Point {
  x: number;
  y: number;
}

interface PositionedNode {
  node: AgentNodeSummary;
  cx: number;
  y: number;
  width: number;
  height: number;
  row: number;
}

interface DeckSlot {
  nodes: AgentNodeSummary[];
  cx: number;
  y: number;
  width: number;
  height: number;
  row: number;
}

interface GraphLayout {
  width: number;
  height: number;
  agyHub: Point | null;
  directHub: Point | null;
  topNodes: PositionedNode[];
  deck: DeckSlot | null;
  childNodes: PositionedNode[];
  posById: Map<string, PositionedNode>;
  archivedIdSet: Set<string>;
}

function clamp(val: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, val));
}

function beamTimingVars(nodeId: string, color: string): JSX.CSSProperties {
  let hash = 2166136261;
  for (let i = 0; i < nodeId.length; i += 1) {
    hash ^= nodeId.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  const u = Math.abs(hash);
  const durFactor = 0.82 + (u % 37) / 100; // 0.82..1.18 (±18% organic variation)
  const delaySec = -((u % 24) * 0.1).toFixed(2);
  return {
    "--beam-color": color,
    "--beam-dur": `${durFactor.toFixed(2)}`,
    "--beam-delay": `${delaySec}s`,
  } as JSX.CSSProperties;
}

function resolveBeamMode(node: AgentNodeSummary): string {
  if (node.status === "spawning") return "is-beam-spawning";
  const kind = node.activity.kind;
  if (kind === "streaming") return "is-beam-streaming";
  if (kind === "tool" || kind === "bash" || kind === "peer") return "is-beam-tool";
  return "is-beam-thinking";
}

function verticalBezier(from: Point, to: Point): string {
  const dy = Math.max(18, (to.y - from.y) * 0.52);
  return `M ${from.x.toFixed(1)} ${from.y.toFixed(1)} C ${from.x.toFixed(1)} ${(from.y + dy).toFixed(1)}, ${to.x.toFixed(1)} ${(to.y - dy).toFixed(1)}, ${to.x.toFixed(1)} ${to.y.toFixed(1)}`;
}

function peerArcPath(a: Point, b: Point, lift: number): string {
  const midX = (a.x + b.x) / 2;
  const dist = Math.abs(b.x - a.x);
  const sag = clamp(dist * 0.16 + lift, 14, 28);
  const ctrlY = Math.max(a.y, b.y) + sag;
  return `M ${a.x.toFixed(1)} ${a.y.toFixed(1)} Q ${midX.toFixed(1)} ${ctrlY.toFixed(1)}, ${b.x.toFixed(1)} ${b.y.toFixed(1)}`;
}

/** Splits `count` items into balanced rows each <= `maxCols` (e.g., 4 with maxCols=2 -> [2, 2], 5 with maxCols=3 -> [3, 2]). */
function balancedRowSizes(count: number, maxCols: number): number[] {
  if (count <= 0) return [];
  const numRows = Math.ceil(count / maxCols);
  const base = Math.floor(count / numRows);
  const extra = count % numRows;
  const sizes: number[] = [];
  for (let r = 0; r < numRows; r += 1) {
    sizes.push(base + (r < extra ? 1 : 0));
  }
  return sizes;
}

function layoutSubtree(
  regionX: number,
  regionW: number,
  startY: number,
  nodes: AgentNodeSummary[],
  deckNodes: AgentNodeSummary[],
  childrenByParent: Map<string, AgentNodeSummary[]>,
  posById: Map<string, PositionedNode>,
  outTop: PositionedNode[],
  outChildren: PositionedNode[],
): { hub: Point; deck: DeckSlot | null; bottomY: number } {
  const colGap = 10;
  const padX = 4;
  const availW = Math.max(140, regionW - padX * 2);
  const hub: Point = { x: regionX + regionW / 2, y: startY };
  const firstRowY = startY + HUB_H + 24;

  const hasDeck = deckNodes.length > 0;
  const totalSlots = nodes.length + (hasDeck ? 1 : 0);
  if (totalSlots === 0) {
    return { hub, deck: null, bottomY: startY + HUB_H + 10 };
  }

  const maxCols = Math.max(
    1,
    Math.min(totalSlots, Math.floor((availW + colGap) / (MIN_PILL_W + colGap))),
  );
  const rowSizes = balancedRowSizes(totalSlots, Math.max(1, maxCols));

  let cursor = 0;
  let lastBottomY = firstRowY + ROW_H;
  let deck: DeckSlot | null = null;
  const placedTop: PositionedNode[] = [];

  rowSizes.forEach((colsInRow, rowIdx) => {
    const rowY = firstRowY + rowIdx * (ROW_H + ROW_GAP);
    lastBottomY = rowY + ROW_H;
    const pillW = clamp(
      Math.floor((availW - colGap * Math.max(0, colsInRow - 1)) / colsInRow),
      112,
      180,
    );
    const rowSpan = colsInRow * pillW + Math.max(0, colsInRow - 1) * colGap;
    const rowStartX = regionX + (regionW - rowSpan) / 2;

    for (let c = 0; c < colsInRow; c += 1) {
      const cx = rowStartX + c * (pillW + colGap) + pillW / 2;
      if (cursor < nodes.length) {
        const node = nodes[cursor];
        const pos: PositionedNode = {
          node,
          cx,
          y: rowY,
          width: pillW,
          height: ROW_H,
          row: rowIdx,
        };
        placedTop.push(pos);
        outTop.push(pos);
        posById.set(node.nodeId, pos);
      } else if (hasDeck) {
        deck = {
          nodes: deckNodes,
          cx,
          y: rowY,
          width: pillW,
          height: ROW_H,
          row: rowIdx,
        };
      }
      cursor += 1;
    }
  });

  const flatKids: AgentNodeSummary[] = [];
  for (const parentPos of placedTop) {
    const kids = childrenByParent.get(parentPos.node.nodeId);
    if (kids && kids.length > 0) {
      kids.sort((a, b) => a.createdAt - b.createdAt);
      flatKids.push(...kids);
    }
  }

  let bottomY = lastBottomY + 10;
  if (flatKids.length > 0) {
    const kidStartY = lastBottomY + CHILD_GAP_Y;
    const kidMaxCols = Math.max(
      1,
      Math.min(flatKids.length, Math.floor((availW + colGap) / (118 + colGap))),
    );
    const kidRowSizes = balancedRowSizes(flatKids.length, kidMaxCols);
    let kCursor = 0;
    kidRowSizes.forEach((cols, rIdx) => {
      const y = kidStartY + rIdx * (CHILD_H + ROW_GAP);
      bottomY = y + CHILD_H + 10;
      const w = clamp(
        Math.floor((availW - colGap * Math.max(0, cols - 1)) / cols),
        96,
        156,
      );
      const span = cols * w + Math.max(0, cols - 1) * colGap;
      const kStartX = regionX + (regionW - span) / 2;
      for (let c = 0; c < cols; c += 1) {
        const node = flatKids[kCursor++];
        const pos: PositionedNode = {
          node,
          cx: kStartX + c * (w + colGap) + w / 2,
          y,
          width: w,
          height: CHILD_H,
          row: rowSizes.length + rIdx,
        };
        outChildren.push(pos);
        posById.set(node.nodeId, pos);
      }
    });
  }

  return { hub, deck, bottomY };
}

function computeGraphLayout(
  canvasWidth: number,
  nodes: AgentNodeSummary[],
  agyReceivingBeam: boolean,
): GraphLayout {
  const width = Math.max(260, Math.round(canvasWidth));
  const nodeById = new Map<string, AgentNodeSummary>();
  for (const n of nodes) {
    nodeById.set(n.nodeId, n);
  }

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

  const splitVisible = (list: AgentNodeSummary[], limit: number) => {
    const active = list
      .filter((n) => isActiveStatus(n.status))
      .sort((a, b) => a.createdAt - b.createdAt);
    const settled = list
      .filter((n) => !isActiveStatus(n.status))
      .sort((a, b) => b.updatedAt - a.updatedAt);
    const rem = Math.max(0, limit - active.length);
    const visible = [...active, ...settled.slice(0, rem)].sort(
      (a, b) => a.createdAt - b.createdAt,
    );
    return { visible, archived: settled.slice(rem) };
  };

  const agySplit = splitVisible(agyCandidates, MAX_VISIBLE_TOP_TILES);
  const directSplit = splitVisible(directCandidates, MAX_VISIBLE_TOP_TILES);
  const hasAgyRoot =
    agyCandidates.length > 0 || agySplit.archived.length > 0 || agyReceivingBeam;
  const hasDirectRoot = directCandidates.length > 0;

  const topNodes: PositionedNode[] = [];
  const childNodes: PositionedNode[] = [];
  const posById = new Map<string, PositionedNode>();
  const archivedIdSet = new Set<string>();
  for (const a of agySplit.archived) archivedIdSet.add(a.nodeId);

  let agyHub: Point | null = null;
  let directHub: Point | null = null;
  let deck: DeckSlot | null = null;
  let height = 78;

  if (hasAgyRoot && hasDirectRoot) {
    if (width >= 460) {
      const gap = 16;
      const halfW = (width - gap) / 2;
      const left = layoutSubtree(
        0,
        halfW,
        HUB_Y,
        agySplit.visible,
        agySplit.archived,
        childrenByParent,
        posById,
        topNodes,
        childNodes,
      );
      const right = layoutSubtree(
        halfW + gap,
        halfW,
        HUB_Y,
        directSplit.visible,
        [],
        childrenByParent,
        posById,
        topNodes,
        childNodes,
      );
      agyHub = left.hub;
      deck = left.deck;
      directHub = right.hub;
      height = Math.max(left.bottomY, right.bottomY);
    } else {
      const top = layoutSubtree(
        0,
        width,
        HUB_Y,
        agySplit.visible,
        agySplit.archived,
        childrenByParent,
        posById,
        topNodes,
        childNodes,
      );
      const bot = layoutSubtree(
        0,
        width,
        top.bottomY + TREE_GAP_Y,
        directSplit.visible,
        [],
        childrenByParent,
        posById,
        topNodes,
        childNodes,
      );
      agyHub = top.hub;
      deck = top.deck;
      directHub = bot.hub;
      height = bot.bottomY;
    }
  } else if (!hasAgyRoot && hasDirectRoot) {
    const only = layoutSubtree(
      0,
      width,
      HUB_Y,
      directSplit.visible,
      [],
      childrenByParent,
      posById,
      topNodes,
      childNodes,
    );
    directHub = only.hub;
    height = only.bottomY;
  } else {
    const only = layoutSubtree(
      0,
      width,
      HUB_Y,
      agySplit.visible,
      agySplit.archived,
      childrenByParent,
      posById,
      topNodes,
      childNodes,
    );
    agyHub = only.hub;
    deck = only.deck;
    height = only.bottomY;
  }

  return {
    width,
    height,
    agyHub,
    directHub,
    topNodes,
    deck,
    childNodes,
    posById,
    archivedIdSet,
  };
}

function getDistinctBrands(nodes: AgentNodeSummary[], max = 3): ProviderBrand[] {
  const seen = new Set<ProviderBrand>();
  const out: ProviderBrand[] = [];
  for (const n of nodes) {
    if (!seen.has(n.brand)) {
      seen.add(n.brand);
      out.push(n.brand);
      if (out.length >= max) break;
    }
  }
  return out;
}

export function RelationshipGraph({
  onSelectNode,
}: RelationshipGraphProps): JSX.Element {
  const canvasRef = useRef<HTMLDivElement>(null);
  const [canvasWidth, setCanvasWidth] = useState(380);
  const [deckExpanded, setDeckExpanded] = useState(false);

  const nodes = getAllNodes();
  const edges = peerEdges.value;
  const pulses = beamPulses.value;
  const collapsed = graphCollapsed.value;
  const hovered = hoveredNodeId.value;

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
  }, [collapsed]);

  const activeCount = nodes.filter((n) => isActiveStatus(n.status)).length;
  const agyReceivingBeam = pulses.some(
    (p) => p.kind === "beam_agy" || p.toTarget === "agy",
  );
  const layout = computeGraphLayout(canvasWidth, nodes, agyReceivingBeam);

  useEffect(() => {
    if (!layout.deck && deckExpanded) {
      setDeckExpanded(false);
    }
  }, [layout.deck, deckExpanded]);

  const highlightedIds = new Set<string>();
  let deckHighlighted = false;
  if (hovered) {
    highlightedIds.add(hovered);
    const hoveredNode = nodes.find((n) => n.nodeId === hovered);
    if (hoveredNode?.parent.kind === "node") {
      highlightedIds.add(hoveredNode.parent.id);
    }
    if (layout.archivedIdSet.has(hovered)) {
      deckHighlighted = true;
    }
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
    const toPos = layout.posById.get(edge.toNodeId);
    const fromPt = fromPos
      ? { x: fromPos.cx, y: fromPos.y + fromPos.height }
      : layout.deck && layout.archivedIdSet.has(edge.fromNodeId)
        ? { x: layout.deck.cx, y: layout.deck.y + layout.deck.height }
        : null;
    const toPt = toPos
      ? { x: toPos.cx, y: toPos.y + toPos.height }
      : layout.deck && layout.archivedIdSet.has(edge.toNodeId)
        ? { x: layout.deck.cx, y: layout.deck.y + layout.deck.height }
        : null;
    if (!fromPt || !toPt || (fromPt.x === toPt.x && fromPt.y === toPt.y)) {
      continue;
    }
    visiblePeerEdges.push({
      edge,
      fromPt,
      toPt,
      isHighlighted: hovered === edge.fromNodeId || hovered === edge.toNodeId,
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
    const srcPt = srcPos
      ? { x: srcPos.cx, y: srcPos.y }
      : layout.deck && layout.archivedIdSet.has(pulse.fromNodeId)
        ? { x: layout.deck.cx, y: layout.deck.y }
        : null;
    if (!srcPt) continue;
    const color = srcNode ? brandColorVar(srcNode.brand) : "var(--ring-primary)";

    if (pulse.kind === "beam_agy" || pulse.toTarget === "agy") {
      const rawHub = layout.agyHub ?? layout.directHub ?? { x: layout.width / 2, y: HUB_Y };
      renderedPulses.push({
        pulse,
        d: verticalBezier(srcPt, { x: rawHub.x, y: rawHub.y + HUB_H }),
        color,
        isReverseToAgy: true,
      });
    } else {
      const dstPos = layout.posById.get(pulse.toTarget);
      if (dstPos) {
        const fromBottom = {
          x: srcPos ? srcPos.cx : srcPt.x,
          y: srcPos ? srcPos.y + srcPos.height : srcPt.y + ROW_H,
        };
        const toBottom = { x: dstPos.cx, y: dstPos.y + dstPos.height };
        renderedPulses.push({
          pulse,
          d: peerArcPath(fromBottom, toBottom, 8),
          color,
          isReverseToAgy: false,
        });
      }
    }
  }

  if (collapsed) {
    const directOnly = layout.agyHub === null && layout.directHub !== null;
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
          {directOnly ? (
            <>
              <DirectHubIcon size={14} />
              <span>pi</span>
            </>
          ) : (
            <>
              <AntigravityHubIcon size={14} />
              <span>Antigravity</span>
            </>
          )}
          <span class="rel-graph-expand-meta">
            · {activeCount > 0 ? `${activeCount} active` : `${nodes.length} agents`}
          </span>
          <ChevronIcon size={14} direction="down" />
        </button>
      </div>
    );
  }

  return (
    <section
      class="rel-graph"
      aria-label="Agent relationship topology"
    >
      <button
        type="button"
        class="rel-graph-collapse-btn"
        aria-expanded={true}
        title="Collapse topology"
        aria-label="Collapse topology"
        onClick={() => {
          graphCollapsed.value = true;
        }}
      >
        <CollapseIcon size={14} />
      </button>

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
          {layout.topNodes.map((pos) => {
            const { node } = pos;
            const rawOrigin =
              node.parent.kind === "direct" && layout.directHub
                ? layout.directHub
                : layout.agyHub ?? layout.directHub ?? { x: layout.width / 2, y: HUB_Y };
            const d = verticalBezier(
              { x: rawOrigin.x, y: rawOrigin.y + HUB_H },
              { x: pos.cx, y: pos.y },
            );
            const active = isActiveStatus(node.status);
            const isError = node.status === "error";
            const isAborted = node.status === "aborted";
            const isHi = highlightedIds.has(node.nodeId);
            const color = brandColorVar(node.brand);
            const secondaryRow = pos.row > 0;
            const beamMode = resolveBeamMode(node);

            return (
              <g
                key={`edge-top-${node.nodeId}`}
                class={active ? beamMode : undefined}
                style={beamTimingVars(node.nodeId, color)}
              >
                {active ? (
                  <>
                    <path d={d} class="graph-beam-active-base" />
                    <path d={d} pathLength={100} class="graph-beam-active" />
                    {beamMode === "is-beam-streaming" ? (
                      <path d={d} pathLength={100} class="graph-beam-active-secondary" />
                    ) : null}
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
                    class={`graph-beam-resting${secondaryRow ? " is-secondary-row" : ""}${isHi ? " is-highlighted" : ""}`}
                  />
                )}
              </g>
            );
          })}

          {layout.deck ? (
            <g style={{ "--beam-color": "var(--ring-primary)" } as JSX.CSSProperties}>
              <path
                d={verticalBezier(
                  (() => {
                    const raw = layout.agyHub ?? layout.directHub ?? { x: layout.width / 2, y: HUB_Y };
                    return { x: raw.x, y: raw.y + HUB_H };
                  })(),
                  {
                    x: layout.deck.cx,
                    y: layout.deck.y,
                  },
                )}
                class={`graph-beam-resting graph-beam-deck${
                  layout.deck.row > 0 ? " is-secondary-row" : ""
                }${deckHighlighted || deckExpanded ? " is-highlighted" : ""}`}
              />
            </g>
          ) : null}

          {layout.childNodes.map((childPos) => {
            const { node } = childPos;
            if (node.parent.kind !== "node") return null;
            const parentPos = layout.posById.get(node.parent.id);
            if (!parentPos) return null;

            const d = verticalBezier(
              { x: parentPos.cx, y: parentPos.y + parentPos.height },
              { x: childPos.cx, y: childPos.y },
            );
            const active = isActiveStatus(node.status);
            const isError = node.status === "error";
            const isAborted = node.status === "aborted";
            const isHi = highlightedIds.has(node.nodeId);
            const color = brandColorVar(node.brand);
            const beamMode = resolveBeamMode(node);

            return (
              <g
                key={`edge-child-${node.nodeId}`}
                class={active ? beamMode : undefined}
                style={beamTimingVars(node.nodeId, color)}
              >
                {active ? (
                  <>
                    <path d={d} class="graph-beam-active-base" />
                    <path d={d} pathLength={100} class="graph-beam-active" />
                    {beamMode === "is-beam-streaming" ? (
                      <path d={d} pathLength={100} class="graph-beam-active-secondary" />
                    ) : null}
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
                    class={`graph-beam-resting is-secondary-row${isHi ? " is-highlighted" : ""}`}
                  />
                )}
              </g>
            );
          })}

          {visiblePeerEdges.map(({ edge, fromPt, toPt, isHighlighted }, idx) => {
            const d = peerArcPath(fromPt, toPt, 6 + (idx % 2) * 6);
            return (
              <g key={`peer-${edge.id}`}>
                {edge.active ? (
                  <>
                    <path d={d} class="graph-beam-peer-active-base" />
                    <path d={d} class="graph-beam-peer-active" />
                    <path d={d} class="graph-beam-peer-active-rev" />
                  </>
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

        {/* Root Hub Pills */}
        {layout.agyHub ? (
          <div
            class={`rel-hub rel-hub-agy${agyReceivingBeam ? " is-receiving-beam" : ""}`}
            style={{
              left: `${layout.agyHub.x}px`,
              top: `${layout.agyHub.y}px`,
            }}
            title="Antigravity Primary Orchestrator"
          >
            <AntigravityHubIcon size={15} />
            <span class="rel-hub-label">Antigravity</span>
          </div>
        ) : null}

        {layout.directHub ? (
          <div
            class="rel-hub rel-hub-direct"
            style={{
              left: `${layout.directHub.x}px`,
              top: `${layout.directHub.y}px`,
            }}
            title="Pi standalone sessions"
          >
            <DirectHubIcon size={15} />
            <span class="rel-hub-label">Pi</span>
          </div>
        ) : null}

        {/* Adaptive Wrapping Capsule Nodes */}
        {layout.topNodes.map((pos) => {
          const { node } = pos;
          const active = isActiveStatus(node.status);
          const isHi = hovered === node.nodeId;
          const color = brandColorVar(node.brand);

          return (
            <button
              key={node.nodeId}
              type="button"
              class={`rel-tile${active ? " is-active" : ""}${isHi ? " is-hovered" : ""}${node.status === "error" ? " is-error" : ""}${node.status === "aborted" ? " is-aborted" : ""}`}
              style={
                {
                  left: `${pos.cx - pos.width / 2}px`,
                  top: `${pos.y}px`,
                  width: `${pos.width}px`,
                  height: `${pos.height}px`,
                  "--tile-brand": color,
                } as JSX.CSSProperties
              }
              title={`@${node.handle} · ${shortModelName(node.model)} (${node.status})`}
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
              <BrandIcon brand={node.brand} size={15} />
              <span class="rel-tile-handle">@{node.handle}</span>
              <StatusLed
                status={node.status}
                activityKind={node.activity.kind}
                size="sm"
              />
            </button>
          );
        })}

        {/* Stacked Card Deck */}
        {layout.deck ? (
          <button
            key={DECK_ID}
            type="button"
            class={`rel-deck-tile${deckExpanded ? " is-expanded" : ""}${deckHighlighted ? " is-hovered" : ""}`}
            style={{
              left: `${layout.deck.cx - layout.deck.width / 2}px`,
              top: `${layout.deck.y}px`,
              width: `${layout.deck.width}px`,
              height: `${layout.deck.height}px`,
            }}
            aria-expanded={deckExpanded}
            title={`${layout.deck.nodes.length} older settled subagents — click to ${deckExpanded ? "collapse" : "expand"}`}
            onClick={() => setDeckExpanded((prev) => !prev)}
          >
            <span class="rel-deck-brands">
              {getDistinctBrands(layout.deck.nodes, 3).map((brand) => (
                <span key={brand} class="rel-deck-brand-chip">
                  <BrandIcon brand={brand} size={12} />
                </span>
              ))}
            </span>
            <span class="rel-deck-count">×{layout.deck.nodes.length}</span>
          </button>
        ) : null}

        {/* Depth-1 Child Nodes */}
        {layout.childNodes.map((pos) => {
          const { node } = pos;
          const active = isActiveStatus(node.status);
          const isHi = hovered === node.nodeId;
          const color = brandColorVar(node.brand);

          return (
            <button
              key={node.nodeId}
              type="button"
              class={`rel-tile rel-tile-child${active ? " is-active" : ""}${isHi ? " is-hovered" : ""}${node.status === "error" ? " is-error" : ""}${node.status === "aborted" ? " is-aborted" : ""}`}
              style={
                {
                  left: `${pos.cx - pos.width / 2}px`,
                  top: `${pos.y}px`,
                  width: `${pos.width}px`,
                  height: `${pos.height}px`,
                  "--tile-brand": color,
                } as JSX.CSSProperties
              }
              title={`@${node.handle} (child) · ${shortModelName(node.model)}`}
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
              <BrandIcon brand={node.brand} size={14} />
              <span class="rel-tile-handle">@{node.handle}</span>
              <StatusLed
                status={node.status}
                activityKind={node.activity.kind}
                size="sm"
              />
            </button>
          );
        })}
      </div>

      {layout.deck && deckExpanded ? (
        <div class="rel-deck-tray" aria-label="Archived settled subagents">
          <div class="rel-deck-tray-header">
            <span>Archived settled ({layout.deck.nodes.length})</span>
            <button
              type="button"
              class="rel-deck-tray-close"
              onClick={() => setDeckExpanded(false)}
            >
              Fold
            </button>
          </div>
          <div class="rel-deck-tray-grid">
            {layout.deck.nodes.map((node) => {
              const isHi = hovered === node.nodeId;
              return (
                <button
                  key={node.nodeId}
                  type="button"
                  class={`rel-deck-mini-tile${isHi ? " is-hovered" : ""}`}
                  style={
                    {
                      "--tile-brand": brandColorVar(node.brand),
                    } as JSX.CSSProperties
                  }
                  title={`@${node.handle} · ${shortModelName(node.model)} (${node.status})`}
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
                  <BrandIcon brand={node.brand} size={14} />
                  <span class="rel-deck-mini-handle">@{node.handle}</span>
                  <StatusLed
                    status={node.status}
                    activityKind={node.activity.kind}
                    size="sm"
                  />
                </button>
              );
            })}
          </div>
        </div>
      ) : null}
    </section>
  );
}
