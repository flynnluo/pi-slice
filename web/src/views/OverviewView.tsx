import { useComputed } from "@preact/signals";
import type { JSX } from "preact";
import { useState } from "preact/hooks";
import {
  AntigravityHubIcon,
  DirectHubIcon,
  GridOverviewIcon,
  HistoryIcon,
  PiMark,
  TrashIcon,
} from "../icons";
import {
  boardMeta,
  boardsList,
  connectionState,
  getAllNodes,
  getNodeSignal,
  getNodeSnapshot,
  isActiveStatus,
  isGlobalSurface,
  isSettledStatus,
  nodeOrder,
} from "../store/board";
import { BoardSwitcher } from "./BoardSwitcher";
import { RelationshipGraph } from "./RelationshipGraph";
import { SubagentCard } from "./SubagentCard";

export interface OverviewViewProps {
  isWide?: boolean;
  canDockToAgy?: boolean;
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
  onForkNode?: (nodeId: string, targetBoardId?: string) => void;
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
  const errCount = items.filter((n) => n.status === "error").length;
  const idleCount = items.filter((n) => n.status === "idle").length;

  let tone = "is-sleeping";
  let ledTone = "is-hibernated";
  let label = `${total} ${total === 1 ? "agent" : "agents"}`;

  if (streamingCount > 0) {
    tone = "is-streaming";
    ledTone = "is-streaming";
    label =
      streamingCount === activeItems.length
        ? `${streamingCount} streaming`
        : `${activeItems.length} active`;
  } else if (activeItems.length > 0) {
    tone = "is-active";
    ledTone = "is-thinking";
    label = `${activeItems.length} active`;
  } else if (errCount > 0) {
    tone = "is-error";
    ledTone = "is-error";
    label = compact
      ? `${errCount} err`
      : `${total} ${total === 1 ? "agent" : "agents"} · ${errCount} err`;
  } else if (idleCount > 0) {
    tone = "is-ready";
    ledTone = "is-idle";
    label = `${total} ${total === 1 ? "agent" : "agents"}`;
  }

  return (
    <span class={`ov-count-pill ${tone}`}>
      <span class={`pi-led pi-led-sm ${ledTone}`} />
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

/** Isolated header action button so settled count updates never re-render OverviewView's card stack. */
function ClearSettledButton({
  onClearSettled,
}: {
  onClearSettled: () => void;
}): JSX.Element | null {
  const settledCountSig = useComputed(
    () => getAllNodes().filter((n) => isSettledStatus(n.status)).length,
  );
  const count = settledCountSig.value;
  if (count === 0) return null;

  return (
    <button
      type="button"
      class="pi-icon-btn ov-clear-btn"
      title={`Clear ${count} settled ${count === 1 ? "subagent" : "subagents"}`}
      aria-label={`Clear ${count} settled subagents`}
      onClick={onClearSettled}
    >
      <TrashIcon size={16} />
    </button>
  );
}

export function OverviewView({
  isWide = false,
  canDockToAgy = true,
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
  onForkNode,
  onOpenGlobal,
  onQuickCommand,
  onOpenFile,
}: OverviewViewProps): JSX.Element {
  const meta = boardMeta.value;
  const boards = boardsList.value;
  const globalMode = isGlobalSurface.value;
  const conn = connectionState.value;
  const ids = nodeOrder.value;
  const [foldedDomains, setFoldedDomains] = useState<{ agy: boolean; direct: boolean }>({
    agy: false,
    direct: false,
  });

  const toggleDomainFold = (d: "agy" | "direct") => {
    setFoldedDomains((prev) => ({ ...prev, [d]: !prev[d] }));
  };

  const effectiveCanDock = canDockToAgy && !globalMode;
  const agyIds = ids.filter((id) => getNodeSnapshot(id)?.parent.kind !== "direct");
  const piIds = ids.filter((id) => getNodeSnapshot(id)?.parent.kind === "direct");
  const hasBothGroups = agyIds.length > 0 && piIds.length > 0;
  const singleDomain: "agy" | "direct" = piIds.length > 0 && agyIds.length === 0 ? "direct" : "agy";

  const renderCard = (id: string) => (
    <SubagentCard
      key={id}
      nodeSignal={getNodeSignal(id)}
      canDockToAgy={effectiveCanDock}
      boards={boards}
      currentBoardId={meta?.boardId ?? ""}
      onSelect={onSelectNode}
      onBeamToAgy={onBeamToAgy}
      onAbort={onAbortNode}
      onDelete={onDeleteNode}
      onForkNode={onForkNode}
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
        {ids.length === 0 ? (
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
            <div class="overview-dual-bands">
              <div class="overview-band-topo is-agy">
                <RelationshipGraph
                  domain="agy"
                  onSelectNode={onSelectNode}
                  foldedDomains={foldedDomains}
                  onToggleDomainFold={toggleDomainFold}
                />
              </div>

              <div class="overview-band-topo is-direct">
                <RelationshipGraph
                  domain="direct"
                  onSelectNode={onSelectNode}
                  foldedDomains={foldedDomains}
                  onToggleDomainFold={toggleDomainFold}
                />
              </div>

              <div class="overview-band-cards is-agy">
                {foldedDomains.agy ? (
                  <button
                    type="button"
                    class="ov-domain-folded-pill"
                    onClick={() => toggleDomainFold("agy")}
                  >
                    AGY collapsed · {agyIds.length} {agyIds.length === 1 ? "agent" : "agents"} — click to expand
                  </button>
                ) : (
                  <section class="subagent-list" aria-label="Antigravity subagents">
                    {agyIds.map(renderCard)}
                  </section>
                )}
              </div>

              <div class="overview-band-cards is-direct">
                {foldedDomains.direct ? (
                  <button
                    type="button"
                    class="ov-domain-folded-pill"
                    onClick={() => toggleDomainFold("direct")}
                  >
                    Pi collapsed · {piIds.length} {piIds.length === 1 ? "agent" : "agents"} — click to expand
                  </button>
                ) : (
                  <section class="subagent-list" aria-label="Pi sessions">
                    {piIds.map(renderCard)}
                  </section>
                )}
              </div>
            </div>
          </div>
        ) : isWide ? (
          <div class="overview-content is-single-wide">
            <div class="overview-single-graph">
              <RelationshipGraph
                onSelectNode={onSelectNode}
                foldedDomains={foldedDomains}
                onToggleDomainFold={toggleDomainFold}
              />
            </div>
            {foldedDomains[singleDomain] ? (
              <button
                type="button"
                class="ov-domain-folded-pill"
                onClick={() => toggleDomainFold(singleDomain)}
              >
                {singleDomain === "agy" ? "AGY" : "Pi"} collapsed · {ids.length} {ids.length === 1 ? "agent" : "agents"} — click to expand
              </button>
            ) : (
              <section class="subagent-list is-grid" aria-label="Subagents on this board">
                {ids.map(renderCard)}
              </section>
            )}
          </div>
        ) : (
          <div class="overview-content">
            <RelationshipGraph
              onSelectNode={onSelectNode}
              foldedDomains={foldedDomains}
              onToggleDomainFold={toggleDomainFold}
            />

            {hasBothGroups ? (
              <div class="subagent-groups">
                <section class="subagent-list" aria-label="Antigravity subagents">
                  <div class="ov-section-label" title="AGY" aria-label={`AGY ${agyIds.length}`}>
                    <AntigravityHubIcon size={14} />
                    <span class="ov-section-count">{agyIds.length}</span>
                  </div>
                  {foldedDomains.agy ? (
                    <button
                      type="button"
                      class="ov-domain-folded-pill"
                      onClick={() => toggleDomainFold("agy")}
                    >
                      Collapsed — click to expand
                    </button>
                  ) : (
                    agyIds.map(renderCard)
                  )}
                </section>
                <section class="subagent-list" aria-label="Pi sessions">
                  <div class="ov-section-label" title="Pi" aria-label={`Pi ${piIds.length}`}>
                    <DirectHubIcon size={14} />
                    <span class="ov-section-count">{piIds.length}</span>
                  </div>
                  {foldedDomains.direct ? (
                    <button
                      type="button"
                      class="ov-domain-folded-pill"
                      onClick={() => toggleDomainFold("direct")}
                    >
                      Collapsed — click to expand
                    </button>
                  ) : (
                    piIds.map(renderCard)
                  )}
                </section>
              </div>
            ) : foldedDomains[singleDomain] ? (
              <button
                type="button"
                class="ov-domain-folded-pill"
                onClick={() => toggleDomainFold(singleDomain)}
              >
                {singleDomain === "agy" ? "AGY" : "Pi"} collapsed · {ids.length} {ids.length === 1 ? "agent" : "agents"} — click to expand
              </button>
            ) : (
              <section class="subagent-list" aria-label="Subagents on this board">
                {ids.map(renderCard)}
              </section>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
