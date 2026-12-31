import { useComputed } from "@preact/signals";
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
  IssuesSplitLed,
  PiMark,
  TrashIcon,
} from "../icons";
import {
  agyConversations,
  boardMeta,
  boardsList,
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
} from "../store/board";
import type { AgyConversationSummary, ModelCatalogEntry } from "../types";
import { AgyBindPopover } from "./AgyBindPopover";
import { BoardSwitcher } from "./BoardSwitcher";
import { RelationshipGraph } from "./RelationshipGraph";
import { SubagentCard } from "./SubagentCard";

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
  onCreateBoard?: () => void;
  onRenameBoard?: (boardId: string, title: string) => void;
  onPruneEmptyBoards?: () => void;
  onBindBoard?: (boardId: string, conv: AgyConversationSummary) => void;
  onUnbindBoard?: (boardId: string) => void;
  onRefreshConversations?: () => Promise<void> | void;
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
}

export function BoardStatusCapsule({
  items,
  compact = false,
}: {
  items: readonly BoardStatusItem[];
  compact?: boolean;
}): JSX.Element | null {
  const total = items.length;
  if (total === 0) return null;

  const activeItems = items.filter((n) => isActiveStatus(n.status));
  const streamingCount = activeItems.filter(
    (n) => n.status === "running" && n.activityKind === "streaming",
  ).length;
  const toolingCount = activeItems.filter(
    (n) =>
      n.status === "compacting" ||
      (n.status === "running" &&
        (n.activityKind === "tool" ||
          n.activityKind === "bash" ||
          n.activityKind === "peer")),
  ).length;
  const thinkingCount = activeItems.length - streamingCount - toolingCount;
  const errCount = items.filter((n) => n.status === "error").length;
  const abortedCount = items.filter((n) => n.status === "aborted").length;
  const idleCount = items.filter((n) => n.status === "idle").length;

  let tone = "is-sleeping";
  let ledTone = "is-hibernated";
  let mixedIssues = false;
  let label = `${total} ${total === 1 ? "agent" : "agents"}`;

  if (streamingCount > 0) {
    tone = "is-streaming";
    ledTone = "is-streaming";
    label =
      streamingCount === activeItems.length
        ? `${streamingCount} streaming`
        : `${activeItems.length} active`;
  } else if (activeItems.length > 0) {
    if (toolingCount > 0 && thinkingCount === 0) {
      tone = "is-tooling";
      ledTone = "is-tooling";
    } else {
      tone = "is-active";
      ledTone = "is-thinking";
    }
    label = `${activeItems.length} active`;
  } else if (errCount > 0 && abortedCount > 0) {
    tone = "is-mixed-issue";
    mixedIssues = true;
    label = compact
      ? `${errCount} err · ${abortedCount} abort`
      : `${total} ${total === 1 ? "agent" : "agents"} · ${errCount} err · ${abortedCount} abort`;
  } else if (errCount > 0) {
    tone = "is-error";
    ledTone = "is-error";
    label = compact
      ? `${errCount} err`
      : `${total} ${total === 1 ? "agent" : "agents"} · ${errCount} err`;
  } else if (abortedCount > 0) {
    tone = "is-aborted";
    ledTone = "is-aborted";
    label = compact
      ? `${abortedCount} abort`
      : `${total} ${total === 1 ? "agent" : "agents"} · ${abortedCount} abort`;
  } else if (idleCount > 0) {
    tone = "is-ready";
    ledTone = "is-idle";
    label = `${total} ${total === 1 ? "agent" : "agents"}`;
  }

  return (
    <span class={`ov-count-pill ${tone}`}>
      {mixedIssues ? (
        <IssuesSplitLed hasError hasAborted size="sm" />
      ) : (
        <span class={`pi-led pi-led-sm ${ledTone}`} />
      )}
      <span>{label}</span>
    </span>
  );
}

export function ActiveSummaryPill(): JSX.Element | null {
  const itemsSig = useComputed<BoardStatusItem[]>(() =>
    getAllNodes().map((n) => ({ status: n.status, activityKind: n.activity.kind })),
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
  onCreateBoard,
  onRenameBoard,
  onPruneEmptyBoards,
  onBindBoard,
  onUnbindBoard,
  onRefreshConversations,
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
  const prevBoundRef = useRef<string | null>(meta?.boundConversationId ?? null);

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
    const aEng = isNativeNode(a) ? 1 : 0;
    const bEng = isNativeNode(b) ? 1 : 0;
    if (aEng !== bEng) return aEng - bEng;
    const aAct = isActiveStatus(a.status) ? 1 : 0;
    const bAct = isActiveStatus(b.status) ? 1 : 0;
    if (aAct !== bAct) return bAct - aAct;
    if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
    return a.handle.localeCompare(b.handle);
  });

  const hasUnboundActiveNative = convs.some(
    (c) => !c.boundBoardId && c.activeNativeCount > 0,
  );
  const boundId = meta?.boundConversationId ?? null;
  const boundStale = Boolean(meta?.boundConversationStale && boundId);
  const boundTitle = meta?.boundConversationTitle || (boundId ? boundId.slice(0, 8) : null);

  const effectiveCanDock = canDockToAgy && !globalMode;
  const agyIds = ids.filter((id) => getNodeSnapshot(id)?.parent.kind !== "direct");
  const piIds = ids.filter((id) => getNodeSnapshot(id)?.parent.kind === "direct");
  const hasBothGroups = agyIds.length > 0 && piIds.length > 0;
  const activeCount = ids.filter((id) => {
    const s = getNodeSnapshot(id)?.status;
    return s ? isActiveStatus(s) : false;
  }).length;

  const renderCard = (id: string, idx: number) => (
    <SubagentCard
      key={id}
      nodeSignal={getNodeSignal(id)}
      arrivalIndex={idx}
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

  return (
    <div class="overview-view">
      <header class="overview-header">
        <div class="overview-header-left">
          <button
            type="button"
            class="pi-icon-btn pi-global-crumb-btn"
            title="Global"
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
            onCreateBoard={onCreateBoard}
            onRenameBoard={onRenameBoard}
            onPruneEmptyBoards={onPruneEmptyBoards}
          />

          {meta && onBindBoard ? (
            <div class="ov-bind-wrap">
              <button
                type="button"
                class={`ov-bind-btn${boundId ? " is-linked" : " is-unlinked"}${boundStale ? " is-stale" : ""}${justBound ? " is-just-bound" : ""}`}
                title={
                  boundId
                    ? boundStale
                      ? `Bound AGY conversation "${boundTitle}" was archived or deleted — click to rebind or unbind`
                      : `Bound to AGY: ${boundTitle} (${boundId.slice(0, 8)}) — click to manage`
                    : "Standalone Pi board — click to bind an AGY conversation"
                }
                aria-label={
                  boundId
                    ? boundStale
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
                  currentBoardId={meta.boardId}
                  align="left"
                  onSelectConversation={(conv) => onBindBoard(meta.boardId, conv)}
                  onUnbind={onUnbindBoard ? () => onUnbindBoard(meta.boardId) : undefined}
                  onRefresh={onRefreshConversations}
                  onClose={() => setBindOpen(false)}
                />
              ) : null}
            </div>
          ) : null}

          <ActiveSummaryPill />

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
            title="Session History (⌘K)"
            aria-label="Open Session History"
            onClick={onOpenHistory}
          >
            <HistoryIcon size={16} />
          </button>
        </div>
      </header>

      <div class="overview-scroll">
        {allIds.length === 0 ? (
          <div class="pi-empty-state">
            <div class="pi-empty-emblem">
              <PiMark size={24} />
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
                      {agyIds.map(renderCard)}
                    </section>
                  </div>
                  <div class="overview-band-cards is-direct">
                    <section class="subagent-list" aria-label="Pi sessions">
                      {piIds.map(renderCard)}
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
                    {agyIds.map(renderCard)}
                  </section>
                </div>

                <div class="overview-band-cards is-direct">
                  <section class="subagent-list" aria-label="Pi sessions">
                    {piIds.map(renderCard)}
                  </section>
                </div>
              </div>
            )}
          </div>
        ) : isWide ? (
          <div class="overview-content is-single-wide">
            <div class="overview-single-graph">
              <RelationshipGraph onSelectNode={onSelectNode} />
            </div>
            {!isGraphCollapsed ? <div class="ov-topo-sep" aria-hidden="true" /> : null}
            <section class="subagent-list is-grid" aria-label="Subagents on this board">
              {ids.map(renderCard)}
            </section>
          </div>
        ) : (
          <div class="overview-content">
            <RelationshipGraph onSelectNode={onSelectNode} />

            {hasBothGroups ? (
              <div class="subagent-groups">
                <section class="subagent-list" aria-label="Antigravity subagents">
                  <div class="ov-section-label" title="AGY" aria-label={`AGY ${agyIds.length}`}>
                    <AntigravityHubIcon size={14} />
                    <span class="ov-section-count">{agyIds.length}</span>
                  </div>
                  {agyIds.map(renderCard)}
                </section>
                <section class="subagent-list" aria-label="Pi sessions">
                  <div class="ov-section-label" title="Pi" aria-label={`Pi ${piIds.length}`}>
                    <DirectHubIcon size={13} />
                    <span class="ov-section-count">{piIds.length}</span>
                  </div>
                  {piIds.map(renderCard)}
                </section>
              </div>
            ) : (
              <>
                {!isGraphCollapsed ? <div class="ov-topo-sep" aria-hidden="true" /> : null}
                <section class="subagent-list" aria-label="Subagents on this board">
                  {ids.map(renderCard)}
                </section>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
