import { useComputed } from "@preact/signals";
import type { JSX } from "preact";
import { useState } from "preact/hooks";
import { HistoryIcon, MoveIcon, PiMark, PlusIcon, TrashIcon } from "../icons";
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
  onMoveNode?: (nodeId: string, targetBoardId: string) => void;
  onQuickCommand?: (cmd: string) => void;
  onOpenFile: (filePath: string, cwd?: string) => void;
}

function ActiveSummaryPill(): JSX.Element | null {
  const countsSig = useComputed(() => {
    const all = getAllNodes();
    const active = all.filter((n) => isActiveStatus(n.status)).length;
    return { total: all.length, active };
  });
  const { total, active } = countsSig.value;
  if (total === 0) return null;

  return (
    <span class={`ov-count-pill${active > 0 ? " is-live" : ""}`}>
      {active > 0 ? (
        <>
          <span class="pi-led pi-led-sm is-thinking" />
          <span>{active} active</span>
        </>
      ) : (
        <span>{total} {total === 1 ? "agent" : "agents"}</span>
      )}
    </span>
  );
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
  onMoveNode,
  onQuickCommand,
  onOpenFile,
}: OverviewViewProps): JSX.Element {
  const meta = boardMeta.value;
  const boards = boardsList.value;
  const globalMode = isGlobalSurface.value;
  const conn = connectionState.value;
  const ids = nodeOrder.value;
  const [draggingNodeId, setDraggingNodeId] = useState<string | null>(null);
  const [dropHoverId, setDropHoverId] = useState<string | null>(null);

  const effectiveCanDock = canDockToAgy && !globalMode;
  const agyIds = ids.filter((id) => getNodeSnapshot(id)?.parent.kind !== "direct");
  const piIds = ids.filter((id) => getNodeSnapshot(id)?.parent.kind === "direct");
  const hasBothGroups = agyIds.length > 0 && piIds.length > 0;
  const otherBoards = boards.filter((b) => b.boardId !== (meta?.boardId ?? ""));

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
      onMoveNode={onMoveNode}
      onDragStartNode={(nid) => setDraggingNodeId(nid)}
      onDragEndNode={() => {
        setDraggingNodeId(null);
        setDropHoverId(null);
      }}
      onOpenFile={onOpenFile}
    />
  );

  return (
    <div class="overview-view">
      <header class="overview-header">
        <div class="overview-header-left">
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
              <PiMark size={28} />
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
        ) : (
          <div class="overview-content">
            <RelationshipGraph onSelectNode={onSelectNode} />

            {hasBothGroups ? (
              <div class="subagent-groups">
                <section class="subagent-list" aria-label="Antigravity subagents">
                  <div class="ov-section-label">Antigravity</div>
                  {agyIds.map(renderCard)}
                </section>
                <section class="subagent-list" aria-label="Pi sessions">
                  <div class="ov-section-label">Pi</div>
                  {piIds.map(renderCard)}
                </section>
              </div>
            ) : (
              <section class="subagent-list" aria-label="Subagents on this board">
                {ids.map(renderCard)}
              </section>
            )}
          </div>
        )}
      </div>

      {draggingNodeId && onMoveNode ? (
        <div
          class="board-drop-dock"
          aria-label="Drop card to move to another board"
        >
          <span class="board-drop-title">
            <MoveIcon size={14} />
            <span>Move to</span>
          </span>
          <div class="board-drop-pills">
            {otherBoards.map((b) => (
              <button
                key={b.boardId}
                type="button"
                class={`board-drop-pill${dropHoverId === b.boardId ? " is-over" : ""}`}
                onDragOver={(e) => {
                  e.preventDefault();
                  setDropHoverId(b.boardId);
                }}
                onDragLeave={() => {
                  if (dropHoverId === b.boardId) setDropHoverId(null);
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  const nid = draggingNodeId;
                  setDraggingNodeId(null);
                  setDropHoverId(null);
                  if (nid) onMoveNode(nid, b.boardId);
                }}
              >
                {b.title}
              </button>
            ))}
            <button
              type="button"
              class={`board-drop-pill is-new${dropHoverId === "__new__" ? " is-over" : ""}`}
              onDragOver={(e) => {
                e.preventDefault();
                setDropHoverId("__new__");
              }}
              onDragLeave={() => {
                if (dropHoverId === "__new__") setDropHoverId(null);
              }}
              onDrop={(e) => {
                e.preventDefault();
                const nid = draggingNodeId;
                setDraggingNodeId(null);
                setDropHoverId(null);
                if (nid) onMoveNode(nid, "__new__");
              }}
            >
              <PlusIcon size={13} />
              <span>New board</span>
            </button>
          </div>
        </div>
      ) : null}
    </div>
  );
}
