import { useComputed } from "@preact/signals";
import { formatNativeModelMeta } from "../bridge";
import type { JSX } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import {
  AntigravityHubIcon,
  ChevronIcon,
  CloseIcon,
  DirectHubIcon,
  DynamicLinkIcon,
  GridOverviewIcon,
  HistoryIcon,
  PiMark,
  PiSliceMark,
  TrashIcon,
} from "../icons";
import {
  agyConversations,
  boardMeta,
  boardsList,
  clockNow,
  compareNodesCanonical,
  connectionState,
  getAllNodes,
  getNodeSignal,
  getNodeSnapshot,
  graphCollapsed,
  isActiveStatus,
  isGlobalSurface,
  isNativeNode,
  isSettledStatus,
  nodeOrder,
  ownerConversationId,
  partitionNativeStackNodes,
} from "../store/board";
import type { AgyConversationSummary, AgentNodeSummary, ModelCatalogEntry } from "../types";
import { AgyBindPopover } from "./AgyBindPopover";
import { BoardSwitcher } from "./BoardSwitcher";
import { CardStackDeck } from "./CardStackDeck";
import { cleanPreviewText } from "./previewText";
import { RelationshipGraph } from "./RelationshipGraph";
import { SubagentCard } from "./SubagentCard";

function formatDeckAge(ts: number, now: number): string {
  if (!ts) return "";
  const sec = Math.max(0, Math.floor((now - ts) / 1000));
  if (sec < 10) return "just now";
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  const hr = Math.floor(min / 60);
  if (hr < 24) return `${hr}h ago`;
  return `${Math.floor(hr / 24)}d ago`;
}

const DECK_PLACEHOLDER_RE =
  /^(completed|done|idle|finished|settled|ready|ok|running|running natively|launching native subagent|thinking)[.…!]*$/i;

function pickDeckLeadPreview(lead: AgentNodeSummary | undefined): string {
  if (!lead) return "";
  for (const raw of [lead.conclusionPreview, lead.taskBrief, lead.activity.summary]) {
    if (!raw) continue;
    const cleaned = cleanPreviewText(raw);
    if (cleaned && !DECK_PLACEHOLDER_RE.test(cleaned.trim())) {
      return cleaned;
    }
  }
  return "";
}

export interface OverviewViewProps {
  isWide?: boolean;
  canDockToAgy?: boolean;
  models?: ModelCatalogEntry[];
  onSelectNode: (nodeId: string) => void;
  onBeamToAgy: (nodeId: string) => void;
  onAbortNode: (nodeId: string) => void;
  onDeleteNode: (nodeId: string) => void;
  onClearSettled: () => void;
  onOpenHistory: () => void;
  onSwitchBoard: (boardId: string) => void;
  onDeleteBoard?: (boardId: string) => void;
  onArchiveBoard?: (boardId: string) => void;
  onCreateBoard?: () => void;
  onRenameBoard?: (boardId: string, title: string) => void;
  onPruneEmptyBoards?: () => void;
  onBindBoard?: (boardId: string, conv: AgyConversationSummary) => void;
  onUnbindBoard?: (boardId: string) => void;
  onRefreshConversations?: () => Promise<void> | void;
  onHideConversation?: (conversationId: string) => Promise<void> | void;
  onRestoreHidden?: () => Promise<void> | void;
  onForkNode?: (nodeId: string, targetBoardId?: string) => void;
  onForkNativeToPi?: (nodeId: string) => void;
  onRetryWithModel?: (nodeId: string, model: string) => void;
  onOpenGlobal: () => void;
  onQuickCommand?: (cmd: string) => void;
  onOpenFile: (filePath: string, cwd?: string) => void;
}

import type { NodeStatus } from "../types";

export interface BoardStatusItem {
  status: NodeStatus;
  activityKind?: string | null;
  engine?: "pi" | "agy_native";
}

export function BoardStatusCapsule({
  items,
  compact: _compact = false,
}: {
  items: readonly BoardStatusItem[];
  compact?: boolean;
}): JSX.Element | null {
  const total = items.length;
  if (total === 0) return null;

  const piCount = items.filter((n) => n.engine !== "agy_native").length;
  const nativeCount = items.filter((n) => n.engine === "agy_native").length;

  return (
    <span class="ov-count-pill" aria-label={`${piCount} Pi, ${nativeCount} Native`}>
      {piCount > 0 ? (
        <span
          class="ov-count-seg"
          data-tip={`${piCount} Pi ${piCount === 1 ? "agent" : "agents"}`}
        >
          <PiMark size={13} />
          <span>{piCount}</span>
        </span>
      ) : null}
      {piCount > 0 && nativeCount > 0 ? (
        <span class="ov-count-sep" aria-hidden="true" />
      ) : null}
      {nativeCount > 0 ? (
        <span
          class="ov-count-seg"
          data-tip={`${nativeCount} native ${nativeCount === 1 ? "subagent" : "subagents"}`}
        >
          <AntigravityHubIcon size={12} />
          <span>{nativeCount}</span>
        </span>
      ) : null}
    </span>
  );
}

export function ActiveSummaryPill(_props: {
  interactiveNative?: boolean;
}): JSX.Element | null {
  const itemsSig = useComputed<BoardStatusItem[]>(() =>
    getAllNodes().map((n) => ({
      status: n.status,
      activityKind: n.activity.kind,
      engine: n.engine ?? "pi",
    })),
  );
  return <BoardStatusCapsule items={itemsSig.value} />;
}

/** Isolated header action button with unified [✕] [Confirm] guard to avoid wiping unread errors. */
function ClearSettledButton({
  onClearSettled,
}: {
  onClearSettled: () => void;
}): JSX.Element | null {
  const [confirming, setConfirming] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  const settledPiSig = useComputed(
    () =>
      getAllNodes().filter((n) => isSettledStatus(n.status) && !isNativeNode(n))
        .length,
  );
  const settledNativeSig = useComputed(
    () =>
      getAllNodes().filter((n) => isSettledStatus(n.status) && isNativeNode(n))
        .length,
  );
  const piCount = settledPiSig.value;
  const nativeCount = settledNativeSig.value;
  const count = piCount + nativeCount;
  const actionLabel =
    nativeCount === 0
      ? `Clear ${piCount} settled ${piCount === 1 ? "subagent" : "subagents"}`
      : piCount === 0
        ? `Archive ${nativeCount} settled native ${nativeCount === 1 ? "subagent" : "subagents"}`
        : `Clear ${piCount} settled & archive ${nativeCount} native`;

  useEffect(() => {
    if (!confirming) return;
    if (count === 0) {
      setConfirming(false);
      return;
    }
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setConfirming(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setConfirming(false);
      }
    };
    const timer = window.setTimeout(() => setConfirming(false), 4000);
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [confirming, count]);

  if (count === 0) return null;

  return (
    <div class="ov-clear-wrap" ref={wrapRef}>
      {confirming ? (
        <div class="pi-del-confirm-icons">
          <button
            type="button"
            class="pi-del-cancel-btn"
            title="Cancel clear"
            aria-label="Cancel clear settled"
            onClick={() => setConfirming(false)}
          >
            <CloseIcon size={13} />
          </button>
          <button
            type="button"
            class="pi-del-confirm-pill"
            title={actionLabel}
            onClick={() => {
              setConfirming(false);
              onClearSettled();
            }}
          >
            Confirm
          </button>
        </div>
      ) : (
        <button
          type="button"
          class="pi-icon-btn ov-clear-btn"
          title={actionLabel}
          aria-label={actionLabel}
          onClick={() => setConfirming(true)}
        >
          <TrashIcon size={16} />
        </button>
      )}
    </div>
  );
}

export function HiddenNativeBar(_props: {
  onRestoreNative?: () => void;
  disabled?: boolean;
}): JSX.Element | null {
  return null;
}

/**
 * "Bind to this conversation" capsule for the sidebar top bar. Shown only on the sidebar surface
 * when the owning AGY conversation is known (pi_open hint) and the board is still unbound.
 */
export function BindHereCapsule({
  boardId,
  boundId,
  onBind,
}: {
  boardId: string;
  boundId: string | null;
  onBind?: (boardId: string, conv: AgyConversationSummary) => void;
}): JSX.Element | null {
  const ownerId = ownerConversationId.value;
  const convs = agyConversations.value;
  if (!onBind || !ownerId || boundId || isGlobalSurface.value) return null;
  const found = convs.find((c) => c.conversationId === ownerId);
  return (
    <button
      type="button"
      class="ov-bind-here"
      aria-label="Bind this board to this conversation"
      onClick={() =>
        onBind(
          boardId,
          found ?? {
            conversationId: ownerId,
            title: "",
            workspaceCwd: "",
            updatedAt: 0,
            nativeSubagentCount: 0,
            activeNativeCount: 0,
            source: "hint",
          },
        )
      }
    >
      <DynamicLinkIcon linked={false} size={11} />
      <span class="ov-bind-here-long">Bind to this conversation</span>
      <span class="ov-bind-here-short">Bind here</span>
    </button>
  );
}

export function OverviewView({
  isWide = false,
  canDockToAgy = true,
  models = [],
  onSelectNode,
  onBeamToAgy,
  onAbortNode,
  onDeleteNode,
  onClearSettled,
  onOpenHistory,
  onSwitchBoard,
  onDeleteBoard,
  onArchiveBoard,
  onCreateBoard,
  onRenameBoard,
  onPruneEmptyBoards,
  onBindBoard,
  onUnbindBoard,
  onRefreshConversations,
  onHideConversation,
  onRestoreHidden,
  onForkNode,
  onForkNativeToPi,
  onRetryWithModel,
  onOpenGlobal,
  onQuickCommand,
  onOpenFile,
}: OverviewViewProps): JSX.Element {
  const meta = boardMeta.value;
  const boards = boardsList.value;
  const convs = agyConversations.value;
  const globalMode = isGlobalSurface.value;
  const conn = connectionState.value;
  const allIds = nodeOrder.value;
  const isGraphCollapsed = graphCollapsed.value;
  const [bindOpen, setBindOpen] = useState(false);
  const [justBound, setJustBound] = useState(false);
  const [hoverFrozenNow, setHoverFrozenNow] = useState<number | null>(null);
  // Local to Overview big cards only — intentionally decoupled from RelationshipGraph topology.
  const [expandedNativeCards, setExpandedNativeCards] = useState<Record<string, boolean>>({});
  const prevBoundRef = useRef<string | null>(meta?.boundConversationId ?? null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const liveNow = clockNow.value;
  const effectiveNow = hoverFrozenNow ?? liveNow;

  useEffect(() => {
    const cur = meta?.boundConversationId ?? null;
    if (prevBoundRef.current !== cur) {
      prevBoundRef.current = cur;
      setJustBound(true);
      const t = window.setTimeout(() => setJustBound(false), 480);
      return () => window.clearTimeout(t);
    }
  }, [meta?.boundConversationId]);

  const ids = [...allIds].sort((idA, idB) => {
    const a = getNodeSnapshot(idA);
    const b = getNodeSnapshot(idB);
    if (!a || !b) return 0;
    return compareNodesCanonical(a, b);
  });

  const hasUnboundActiveNative = convs.some(
    (c) => !c.boundBoardId && c.activeNativeCount > 0,
  );
  const boundId = meta?.boundConversationId ?? null;
  const boundState = meta?.boundConversationState ?? "unknown";
  const boundStale = Boolean(
    boundId && (boundState === "archived" || boundState === "deleted" || meta?.boundConversationStale),
  );
  const boundDeleted = Boolean(boundId && boundState === "deleted");
  const boundTitle = meta?.boundConversationTitle || (boundId ? boundId.slice(0, 8) : null);

  const effectiveCanDock = canDockToAgy && !globalMode;
  const agyIds = ids.filter((id) => getNodeSnapshot(id)?.parent.kind !== "direct");
  const piIds = ids.filter((id) => getNodeSnapshot(id)?.parent.kind === "direct");
  const hasBothGroups = agyIds.length > 0 && piIds.length > 0;
  const activeCount = ids.filter((id) => {
    const s = getNodeSnapshot(id)?.status;
    return s ? isActiveStatus(s) : false;
  }).length;

  const topology = <RelationshipGraph onSelectNode={onSelectNode} />;
  const gridCount = ids.length;
  const gridCols = gridCount <= 3 ? Math.max(gridCount, 1) : gridCount === 4 ? 2 : 3;

  const hasBoardPi = ids.some((id) => !isNativeNode(getNodeSnapshot(id)));
  const nativeExpanded = meta ? Boolean(expandedNativeCards[meta.boardId]) : false;
  const setCardNativeExpanded = (boardId: string, expanded: boolean) => {
    setExpandedNativeCards((cur) =>
      Boolean(cur[boardId]) === expanded ? cur : { ...cur, [boardId]: expanded },
    );
  };

  const agyHasStackToggle = (() => {
    if (!meta || !nativeExpanded) return false;
    const groupNodes = agyIds
      .map((id) => getNodeSnapshot(id))
      .filter((n): n is AgentNodeSummary => Boolean(n));
    const { stackableNative } = partitionNativeStackNodes(groupNodes, {
      hasBoardPi,
      nowMs: effectiveNow,
      manuallyExpanded: nativeExpanded,
    });
    return stackableNative.length > 0;
  })();

  const renderSectionBar = (
    kind: "agy" | "direct",
    count: number,
    showStackBtn = false,
  ) => (
    <div
      class="ov-section-label"
      aria-label={`${kind === "agy" ? "AGY" : "Pi"} ${count}`}
    >
      <span
        class="ov-section-label-head"
        data-tip={kind === "agy" ? "AGY" : "Pi"}
      >
        {kind === "agy" ? (
          <AntigravityHubIcon size={14} />
        ) : (
          <DirectHubIcon size={13} />
        )}
        <span class="ov-section-count">{count}</span>
      </span>
      {showStackBtn && meta ? (
        <button
          type="button"
          class="rel-deck-collapse-stack-btn ov-section-stack-btn"
          onClick={() => setCardNativeExpanded(meta.boardId, false)}
        >
          <span>Stack</span>
          <ChevronIcon size={11} direction="up" />
        </button>
      ) : null}
    </div>
  );

  const renderCard = (id: string, idx: number, unfoldIdx: number | null = null) => (
    <SubagentCard
      key={id}
      nodeSignal={getNodeSignal(id)}
      arrivalIndex={idx}
      unfoldIndex={unfoldIdx}
      canDockToAgy={effectiveCanDock}
      boards={boards}
      models={models}
      currentBoardId={meta?.boardId ?? ""}
      onSelect={onSelectNode}
      onBeamToAgy={onBeamToAgy}
      onAbort={onAbortNode}
      onDelete={onDeleteNode}
      onForkNode={onForkNode}
      onForkNativeToPi={onForkNativeToPi}
      onRetryWithModel={onRetryWithModel}
      onOpenFile={onOpenFile}
    />
  );

  const renderCardsWithNativeStack = (groupIds: string[], showCollapseBar = true) => {
    const groupNodes = groupIds
      .map((id) => getNodeSnapshot(id))
      .filter((n): n is AgentNodeSummary => Boolean(n));
    const {
      piNodes,
      activeOrRecentNative,
      stackableNative,
      stackedNative,
    } = partitionNativeStackNodes(groupNodes, {
      hasBoardPi,
      nowMs: effectiveNow,
      manuallyExpanded: nativeExpanded,
    });

    if (stackableNative.length === 0) {
      return groupNodes.map((n, i) => renderCard(n.nodeId, i));
    }

    const lead = stackedNative[0];
    const anyActive = stackedNative.some((n) => isActiveStatus(n.status));
    const ledNode =
      stackedNative.find((n) => isActiveStatus(n.status)) ??
      stackedNative.find((n) => n.status === "idle") ??
      null;
    const leadTitle =
      lead?.nativeMeta?.roleLabel?.trim() ||
      lead?.title.trim() ||
      lead?.nativeMeta?.subagentType ||
      "Native subagents";
    const leadSub = (() => {
      const info = formatNativeModelMeta(lead?.model, lead?.nativeMeta?.subagentType);
      if (info.isFallback) return "";
      return info.thinking ? `${info.model} · ${info.thinking}` : info.model;
    })();
    const leadType = lead?.nativeMeta?.subagentType || "Native";
    const leadPreview = pickDeckLeadPreview(lead);
    const leadTime = lead ? formatDeckAge(lead.finishedAt ?? lead.updatedAt, liveNow) : "";

    const visibleHead = [...piNodes, ...activeOrRecentNative].sort(compareNodesCanonical);

    return (
      <>
        {visibleHead.map((n, i) => renderCard(n.nodeId, i))}
        {stackedNative.length > 0 && lead ? (
          <CardStackDeck
            variant="card"
            count={stackedNative.length}
            leadTitle={leadTitle}
            leadSub={leadSub}
            leadType={leadType}
            leadTime={leadTime}
            leadPreview={leadPreview}
            leadIsNative={true}
            hasActive={anyActive}
            showLed={Boolean(ledNode)}
            leadStatus={ledNode?.status ?? lead.status}
            leadActivityKind={ledNode?.activity.kind ?? lead.activity.kind}
            layers={stackedNative.slice(0, 3).map((n) => ({
              nodeId: n.nodeId,
              engine: "agy_native",
              brand: n.brand,
              title: n.nativeMeta?.roleLabel?.trim() || n.title.trim() || n.handle,
              status: n.status,
              activityKind: n.activity.kind,
            }))}
            ariaLabel={`Expand ${stackedNative.length} idle native subagents`}
            onClick={() => meta && setCardNativeExpanded(meta.boardId, true)}
            onMouseEnter={() => {
              if (hoverFrozenNow === null) setHoverFrozenNow(liveNow);
            }}
            onMouseLeave={() => setHoverFrozenNow(null)}
          />
        ) : (
          <>
            {showCollapseBar ? (
              <div class="ov-section-label" aria-label={`Native ${stackableNative.length}`}>
                <span class="ov-section-label-head" data-tip="Native subagents">
                  <AntigravityHubIcon size={13} />
                  <span class="ov-section-count">{stackableNative.length}</span>
                </span>
                <button
                  type="button"
                  class="rel-deck-collapse-stack-btn ov-section-stack-btn"
                  onClick={() => meta && setCardNativeExpanded(meta.boardId, false)}
                >
                  <span>Stack</span>
                  <ChevronIcon size={11} direction="up" />
                </button>
              </div>
            ) : null}
            {stackableNative.map((n, i) =>
              renderCard(n.nodeId, visibleHead.length + i, i),
            )}
          </>
        )}
      </>
    );
  };

  return (
    <div class="overview-view">
      <header class="overview-header">
        <div class="overview-header-left">
          <button
            type="button"
            class="pi-icon-btn pi-global-crumb-btn"
            data-tip="Global (⌥[)"
            aria-label="Global boards overview"
            onClick={onOpenGlobal}
          >
            <GridOverviewIcon size={15} />
          </button>
          <span class="pi-crumb-sep" aria-hidden="true">/</span>
          <BoardSwitcher
            currentBoardId={meta?.boardId ?? ""}
            boards={boards}
            fallbackTitle={meta?.title}
            onSwitchBoard={onSwitchBoard}
            onDeleteBoard={onDeleteBoard}
            onArchiveBoard={onArchiveBoard}
            onCreateBoard={onCreateBoard}
            onRenameBoard={onRenameBoard}
            onPruneEmptyBoards={onPruneEmptyBoards}
          />

          {meta && onBindBoard ? (
            <div class="ov-bind-wrap">
              <button
                type="button"
                class={`ov-bind-btn${boundId ? " is-linked" : " is-unlinked"}${boundDeleted ? " is-deleted" : boundStale ? " is-stale" : ""}${justBound ? " is-just-bound" : ""}`}
                data-tip={
                  boundId
                    ? boundDeleted
                      ? `Bound AGY conversation "${boundTitle}" was deleted — click to rebind or unbind`
                      : boundStale
                        ? `Bound AGY conversation "${boundTitle}" is archived — click to rebind or unbind`
                        : `Bound to AGY: ${boundTitle} (${boundId.slice(0, 8)}) — click to manage`
                    : "Standalone Pi board — click to bind an AGY conversation"
                }
                aria-label={
                  boundId
                    ? boundDeleted
                      ? `Deleted AGY binding ${boundTitle}`
                      : boundStale
                        ? `Archived AGY binding ${boundTitle}`
                        : `Bound to AGY ${boundTitle}`
                    : "Bind to AGY conversation"
                }
                aria-haspopup="dialog"
                aria-expanded={bindOpen}
                onClick={() => setBindOpen((v) => !v)}
              >
                <DynamicLinkIcon linked={Boolean(boundId)} size={13} />
                {!boundId && hasUnboundActiveNative ? (
                  <span class="ov-bind-dot" aria-label="Unbound active native subagents" />
                ) : null}
              </button>
              {bindOpen ? (
                <AgyBindPopover
                  conversations={convs}
                  currentBoundConversationId={boundId}
                  currentBoundStale={boundStale}
                  currentBoundState={boundState}
                  currentBoardId={meta.boardId}
                  align="left"
                  onSelectConversation={(conv) => onBindBoard(meta.boardId, conv)}
                  onUnbind={onUnbindBoard ? () => onUnbindBoard(meta.boardId) : undefined}
                  onRefresh={onRefreshConversations}
                  onHideConversation={onHideConversation}
                  onRestoreHidden={onRestoreHidden}
                  onClose={() => setBindOpen(false)}
                />
              ) : null}
            </div>
          ) : null}

          {meta ? (
            <BindHereCapsule boardId={meta.boardId} boundId={boundId} onBind={onBindBoard} />
          ) : null}

          <ActiveSummaryPill interactiveNative={true} />

          {conn === "reconnecting" || conn === "offline" ? (
            <span class={`conn-pill is-${conn}`}>
              {conn === "reconnecting" ? "Reconnecting…" : "Offline"}
            </span>
          ) : null}
        </div>

        <div class="overview-header-actions">
          <ClearSettledButton onClearSettled={onClearSettled} />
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

      <div
        class="overview-scroll"
        ref={scrollRef}
        onMouseLeave={() => {
          if (hoverFrozenNow !== null) setHoverFrozenNow(null);
        }}
      >
        {allIds.length === 0 ? (
          <div class="pi-empty-state">
            <div class="pi-empty-emblem">
              <PiSliceMark size={24} />
            </div>
            <h2 class="pi-empty-title">Ready for subagents</h2>
            <p class="pi-empty-desc">
              Use <code>/pi</code> in Antigravity or type below to start a direct session.
            </p>
            <div class="pi-empty-hints">
              <button
                type="button"
                class="pi-hint-chip"
                onClick={() => onQuickCommand?.("/spawn reviewer ")}
              >
                <code>/spawn reviewer</code>
              </button>
              <button
                type="button"
                class="pi-hint-chip"
                onClick={() => onQuickCommand?.("/spawn worker ")}
              >
                <code>/spawn worker</code>
              </button>
              <button
                type="button"
                class="pi-hint-chip"
                onClick={() => onOpenHistory()}
              >
                <code>/resume</code>
              </button>
            </div>
          </div>
        ) : isWide && hasBothGroups ? (
          <div class="overview-content is-dual-wide">
            {isGraphCollapsed ? (
              <>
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
                    <AntigravityHubIcon size={14} />
                    <DirectHubIcon size={13} />
                    <span class="rel-graph-expand-meta">
                      · {activeCount > 0 ? `${activeCount} active` : `${ids.length} agents`}
                    </span>
                    <ChevronIcon size={14} direction="down" />
                  </button>
                </div>
                <div class="overview-dual-cards">
                  <div class="overview-band-cards is-agy">
                    <section class="subagent-list" aria-label="Antigravity subagents">
                      {renderSectionBar("agy", agyIds.length, agyHasStackToggle)}
                      {renderCardsWithNativeStack(agyIds, false)}
                    </section>
                  </div>
                  <div class="overview-band-cards is-direct">
                    <section class="subagent-list" aria-label="Pi sessions">
                      {renderSectionBar("direct", piIds.length)}
                      {renderCardsWithNativeStack(piIds, false)}
                    </section>
                  </div>
                </div>
              </>
            ) : (
              <div class="overview-dual-bands">
                <div class="overview-band-topo is-agy">
                  <RelationshipGraph
                    domain="agy"
                    onSelectNode={onSelectNode}
                  />
                </div>

                <div class="overview-band-topo is-direct">
                  <RelationshipGraph
                    domain="direct"
                    onSelectNode={onSelectNode}
                  />
                </div>

                <div class="overview-band-cards is-agy">
                  <section class="subagent-list" aria-label="Antigravity subagents">
                    {renderSectionBar("agy", agyIds.length, agyHasStackToggle)}
                    {renderCardsWithNativeStack(agyIds, false)}
                  </section>
                </div>

                <div class="overview-band-cards is-direct">
                  <section class="subagent-list" aria-label="Pi sessions">
                    {renderSectionBar("direct", piIds.length)}
                    {renderCardsWithNativeStack(piIds, false)}
                  </section>
                </div>
              </div>
            )}
          </div>
        ) : isWide ? (
          <div
            class={`overview-content is-single-wide is-cols-${gridCols}`}
            style={{ "--cols": String(gridCols) } as JSX.CSSProperties}
          >
            <div class="overview-single-graph">{topology}</div>
            {!isGraphCollapsed ? <div class="ov-topo-sep" aria-hidden="true" /> : null}
            <section class="subagent-list is-grid" aria-label="Subagents on this board">
              {renderCardsWithNativeStack(ids)}
            </section>
          </div>
        ) : (
          <div class="overview-content">
            {topology}

            {hasBothGroups ? (
              <div class="subagent-groups">
                <section class="subagent-list" aria-label="Antigravity subagents">
                  {renderSectionBar("agy", agyIds.length, agyHasStackToggle)}
                  {renderCardsWithNativeStack(agyIds, false)}
                </section>
                <section class="subagent-list" aria-label="Pi sessions">
                  {renderSectionBar("direct", piIds.length)}
                  {renderCardsWithNativeStack(piIds, false)}
                </section>
              </div>
            ) : (
              <>
                {!isGraphCollapsed ? <div class="ov-topo-sep" aria-hidden="true" /> : null}
                <section class="subagent-list" aria-label="Subagents on this board">
                  {renderCardsWithNativeStack(ids)}
                </section>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
