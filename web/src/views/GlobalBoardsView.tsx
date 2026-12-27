import type { JSX } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { shortModelName } from "../bridge";
import {
  AntigravityHubIcon,
  BrandIcon,
  ChevronIcon,
  DirectHubIcon,
  GridOverviewIcon,
  HistoryIcon,
  PencilIcon,
  PlusIcon,
  StatusLed,
  TrashIcon,
  brandColorVar,
} from "../icons";
import { isActiveStatus } from "../store/board";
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
  onMoveNode: (srcBoardId: string, nodeId: string, targetBoardId: string) => void;
  onForkNode: (srcBoardId: string, nodeId: string, targetBoardId: string) => void;
}

interface DragPayload {
  srcBoardId: string;
  nodeId: string;
  handle: string;
}

const BOARD_ORDER_KEY = "pi-slice-board-order";
const MAX_MINI_ROWS = 5;
const MINI_HUB_SIZE = 28;
const MINI_HUB_X = 0;
const MINI_ROW_H = 30;
const MINI_ROW_GAP = 6;
const MINI_PILL_X = 50;

function readSavedOrder(): string[] {
  try {
    const raw = window.localStorage.getItem(BOARD_ORDER_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string") : [];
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

function MiniGroup({
  kind,
  boardId,
  nodes,
  draggingNodeId,
  onOpenNode,
  onStartDrag,
  onEndDrag,
}: {
  kind: "agy" | "direct";
  boardId: string;
  nodes: BoardNodePreview[];
  draggingNodeId: string | null;
  onOpenNode: (boardId: string, nodeId: string) => void;
  onStartDrag: (payload: DragPayload, e: DragEvent) => void;
  onEndDrag: () => void;
}): JSX.Element {
  const visible = nodes.slice(0, MAX_MINI_ROWS);
  const overflow = Math.max(0, nodes.length - visible.length);
  const slotCount = visible.length + (overflow > 0 ? 1 : 0);
  const totalH = Math.max(
    MINI_HUB_SIZE,
    slotCount * MINI_ROW_H + Math.max(0, slotCount - 1) * MINI_ROW_GAP,
  );
  const hubY = (totalH - MINI_HUB_SIZE) / 2;
  const hubRightX = MINI_HUB_X + MINI_HUB_SIZE;
  const hubMidY = hubY + MINI_HUB_SIZE / 2;

  const activeNode = nodes.find((n) => isActiveStatus(n.status));
  const emitColor = activeNode
    ? brandColorVar(activeNode.brand)
    : kind === "agy"
      ? "#3186FF"
      : "#4D9ABF";
  const activeKind = activeNode?.activityKind ?? "thinking";
  const isStreaming = activeKind === "streaming";

  return (
    <div
      class="gb-mini-group"
      style={
        {
          height: `${totalH}px`,
          "--gb-emit": emitColor,
        } as JSX.CSSProperties
      }
    >
      <svg
        class="gb-mini-svg"
        width={MINI_PILL_X}
        height={totalH}
        viewBox={`0 0 ${MINI_PILL_X} ${totalH}`}
        aria-hidden="true"
      >
        {Array.from({ length: slotCount }).map((_, idx) => {
          const ty = idx * (MINI_ROW_H + MINI_ROW_GAP) + MINI_ROW_H / 2;
          const dx = (MINI_PILL_X - hubRightX) * 0.55;
          const d = `M ${hubRightX} ${hubMidY.toFixed(1)} C ${(hubRightX + dx).toFixed(1)} ${hubMidY.toFixed(1)}, ${(MINI_PILL_X - dx).toFixed(1)} ${ty.toFixed(1)}, ${MINI_PILL_X} ${ty.toFixed(1)}`;
          const n = visible[idx];
          const isAct = n ? isActiveStatus(n.status) : false;
          return (
            <path
              key={n ? n.nodeId : "overflow"}
              d={d}
              class={`gb-mini-edge${isAct ? " is-active" : ""}`}
              style={isAct && n ? ({ stroke: brandColorVar(n.brand) } as JSX.CSSProperties) : undefined}
            />
          );
        })}
      </svg>

      <div
        class={`gb-mini-hub${activeNode ? " is-active" : ""}${isStreaming ? " is-streaming" : ""}`}
        style={{ left: `${MINI_HUB_X}px`, top: `${hubY}px` }}
        title={kind === "agy" ? "AGY" : "Pi"}
        aria-label={kind === "agy" ? "AGY" : "Pi"}
      >
        <span class="gb-mini-hub-halo" aria-hidden="true" />
        {activeNode ? <span class="gb-mini-hub-wave" aria-hidden="true" /> : null}
        <span class="gb-mini-hub-icon">
          {kind === "agy" ? <AntigravityHubIcon size={17} /> : <DirectHubIcon size={17} />}
        </span>
      </div>

      <div class="gb-mini-list" style={{ left: `${MINI_PILL_X}px` }}>
        {visible.map((node) => {
          const act = isActiveStatus(node.status);
          const isDragging = draggingNodeId === node.nodeId;
          const modelLabel = shortModelName(node.model);
          const thinkingTag =
            node.thinking && node.thinking !== "off" ? ` · ${node.thinking}` : "";
          return (
            <button
              key={node.nodeId}
              type="button"
              draggable={true}
              class={`gb-node-pill${act ? " is-active" : ""}${isDragging ? " is-dragging" : ""}`}
              style={
                {
                  height: `${MINI_ROW_H}px`,
                  "--gb-brand": brandColorVar(node.brand),
                } as JSX.CSSProperties
              }
              title={`@${node.handle} · ${modelLabel}${thinkingTag} — click to open, drag to move (⌥ Option to fork)`}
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
              <BrandIcon brand={node.brand} size={15} className="gb-node-icon" />
              <span class="gb-node-handle">@{node.handle}</span>
              <span class="gb-node-model">
                {modelLabel}
                {thinkingTag}
              </span>
              <span class="gb-node-spacer" />
              <StatusLed
                status={node.status}
                activityKind={node.activityKind}
                size="sm"
              />
            </button>
          );
        })}
        {overflow > 0 ? (
          <div class="gb-node-overflow" style={{ height: `${MINI_ROW_H}px` }}>
            +{overflow} more
          </div>
        ) : null}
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
  onMoveNode,
  onForkNode,
}: GlobalBoardsViewProps): JSX.Element {
  const [boardOrder, setBoardOrder] = useState<string[]>(() => readSavedOrder());
  const [deckExpanded, setDeckExpanded] = useState(false);
  const [deckHovering, setDeckHovering] = useState(false);
  const deckHoverTimerRef = useRef<number | null>(null);

  const [drag, setDrag] = useState<DragPayload | null>(null);
  const [dragBoardId, setDragBoardId] = useState<string | null>(null);
  const [reorderTargetId, setReorderTargetId] = useState<string | null>(null);
  const [dropTargetId, setDropTargetId] = useState<string | null>(null);
  const [altPressed, setAltPressed] = useState(false);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const renameInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (renamingId && renameInputRef.current) {
      renameInputRef.current.focus();
      renameInputRef.current.select();
    }
  }, [renamingId]);

  useEffect(() => {
    if (!drag) {
      setAltPressed(false);
      if (deckHoverTimerRef.current !== null) {
        window.clearTimeout(deckHoverTimerRef.current);
        deckHoverTimerRef.current = null;
      }
      setDeckHovering(false);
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
      if (deckHoverTimerRef.current !== null) {
        window.clearTimeout(deckHoverTimerRef.current);
      }
    };
  }, []);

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

  const hasOverflowDeck = orderedBoards.length > 4;
  const visibleBoards =
    hasOverflowDeck && !deckExpanded ? orderedBoards.slice(0, 3) : orderedBoards;
  const overflowBoards =
    hasOverflowDeck && !deckExpanded ? orderedBoards.slice(3) : [];
  const showInlineNewCard = orderedBoards.length <= 3;

  const totalActive = boards.reduce((sum, b) => sum + b.runningCount, 0);
  const emptyCount = boards.filter((b) => b.nodeCount === 0).length;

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
    setDropTargetId(null);
    setAltPressed(false);
    setDeckHovering(false);
    if (deckHoverTimerRef.current !== null) {
      window.clearTimeout(deckHoverTimerRef.current);
      deckHoverTimerRef.current = null;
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

  const canDropOn = (targetBoardId: string, isFork: boolean): boolean => {
    if (!drag) return false;
    if (targetBoardId === "__new__") return true;
    if (targetBoardId === drag.srcBoardId) return isFork;
    return true;
  };

  const handleCardDragOver = (targetBoardId: string, e: DragEvent) => {
    if (drag) {
      const isFork = e.altKey || altPressed;
      if (e.altKey !== altPressed) setAltPressed(e.altKey);
      if (!canDropOn(targetBoardId, isFork)) return;
      e.preventDefault();
      if (e.dataTransfer) {
        e.dataTransfer.dropEffect = isFork ? "copy" : "move";
      }
      if (dropTargetId !== targetBoardId) setDropTargetId(targetBoardId);
      return;
    }
    if (dragBoardId && targetBoardId !== "__new__" && targetBoardId !== dragBoardId) {
      e.preventDefault();
      if (e.dataTransfer) {
        e.dataTransfer.dropEffect = "move";
      }
      if (reorderTargetId !== targetBoardId) setReorderTargetId(targetBoardId);
    }
  };

  const handleCardDrop = (targetBoardId: string, e: DragEvent) => {
    e.preventDefault();
    if (drag) {
      const isFork = e.altKey || altPressed;
      const payload = drag;
      handleEndDrag();
      if (!canDropOn(targetBoardId, isFork)) return;
      if (isFork) {
        onForkNode(payload.srcBoardId, payload.nodeId, targetBoardId);
      } else {
        onMoveNode(payload.srcBoardId, payload.nodeId, targetBoardId);
      }
      return;
    }
    if (dragBoardId && targetBoardId !== "__new__") {
      const src = dragBoardId;
      handleBoardDragEnd();
      commitBoardReorder(src, targetBoardId);
    }
  };

  const handleDeckDragOver = (e: DragEvent) => {
    if (!drag) return;
    e.preventDefault();
    if (!deckHovering) {
      setDeckHovering(true);
      if (deckHoverTimerRef.current === null) {
        deckHoverTimerRef.current = window.setTimeout(() => {
          deckHoverTimerRef.current = null;
          setDeckExpanded(true);
          setDeckHovering(false);
        }, 450);
      }
    }
  };

  const handleDeckDragLeave = (e: DragEvent) => {
    const related = e.relatedTarget as Node | null;
    if (related && (e.currentTarget as HTMLElement).contains(related)) return;
    setDeckHovering(false);
    if (deckHoverTimerRef.current !== null) {
      window.clearTimeout(deckHoverTimerRef.current);
      deckHoverTimerRef.current = null;
    }
  };

  const overflowActiveCount = overflowBoards.reduce((sum, b) => sum + b.runningCount, 0);

  return (
    <div class="gb-view">
      <header class="gb-header">
        <div class="gb-header-left">
          <span class="gb-header-icon" title="Global" aria-label="Global">
            <GridOverviewIcon size={15} />
          </span>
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
          {hasOverflowDeck && deckExpanded ? (
            <button
              type="button"
              class="gb-prune-btn gb-collapse-btn"
              title="Collapse back to 2×2 quad"
              onClick={() => setDeckExpanded(false)}
            >
              <span>Collapse</span>
              <ChevronIcon size={12} direction="up" />
            </button>
          ) : null}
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

      <div class="gb-scroll">
        <div class="gb-grid">
          {visibleBoards.map((board) => {
            const isCurrent = board.boardId === currentBoardId;
            const isRenaming = renamingId === board.boardId;
            const isConfirming = confirmDeleteId === board.boardId;
            const isBoardDragging = dragBoardId === board.boardId;
            const isReorderOver = reorderTargetId === board.boardId && dragBoardId !== null;
            const isDropOver =
              dropTargetId === board.boardId && canDropOn(board.boardId, altPressed);
            const nodes = board.nodes ?? [];
            const { agy, direct } = groupBoardNodes(nodes);
            const folder = folderLabel(board.workspaceCwd);
            const showFolder =
              folder.length > 0 && folder.toLowerCase() !== board.title.trim().toLowerCase();

            return (
              <div
                key={board.boardId}
                draggable={!isRenaming && !isConfirming}
                class={`gb-card${isCurrent ? " is-current" : ""}${isBoardDragging ? " is-board-dragging" : ""}${isReorderOver ? " is-reorder-target" : ""}${isDropOver ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
                onClick={() => {
                  if (!isRenaming && !isConfirming) {
                    onSelectBoard(board.boardId);
                  }
                }}
                onDragStart={(e) => handleBoardDragStart(board.boardId, e)}
                onDragEnd={handleBoardDragEnd}
                onDragOver={(e) => handleCardDragOver(board.boardId, e)}
                onDragLeave={(e) => {
                  const related = e.relatedTarget as Node | null;
                  if (related && (e.currentTarget as HTMLElement).contains(related)) {
                    return;
                  }
                  if (dropTargetId === board.boardId) setDropTargetId(null);
                  if (reorderTargetId === board.boardId) setReorderTargetId(null);
                }}
                onDrop={(e) => handleCardDrop(board.boardId, e)}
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
                        onInput={(e) =>
                          setRenameDraft((e.target as HTMLInputElement).value)
                        }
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
                      <span class="gb-card-title">{board.title}</span>
                    )}
                  </div>

                  {isConfirming ? (
                    <div
                      class="board-switcher-confirm"
                      onClick={(e) => e.stopPropagation()}
                    >
                      <button
                        type="button"
                        class="board-switcher-confirm-no"
                        onClick={() => setConfirmDeleteId(null)}
                      >
                        Cancel
                      </button>
                      <button
                        type="button"
                        class="board-switcher-confirm-yes"
                        onClick={() => {
                          setConfirmDeleteId(null);
                          onDeleteBoard(board.boardId);
                        }}
                      >
                        Delete
                      </button>
                    </div>
                  ) : (
                    <div
                      class="gb-card-right-slot"
                      onClick={(e) => e.stopPropagation()}
                    >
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
                    </div>
                  )}
                </div>

                {showFolder ? <div class="gb-card-folder">{folder}</div> : null}

                <div class="gb-mini-topo">
                  {agy.length === 0 && direct.length === 0 ? (
                    <div class="gb-empty-board">
                      {drag ? "Drop here" : "No agents yet"}
                    </div>
                  ) : (
                    <>
                      {agy.length > 0 ? (
                        <MiniGroup
                          kind="agy"
                          boardId={board.boardId}
                          nodes={agy}
                          draggingNodeId={drag?.nodeId ?? null}
                          onOpenNode={onOpenNode}
                          onStartDrag={handleStartDrag}
                          onEndDrag={handleEndDrag}
                        />
                      ) : null}
                      {direct.length > 0 ? (
                        <MiniGroup
                          kind="direct"
                          boardId={board.boardId}
                          nodes={direct}
                          draggingNodeId={drag?.nodeId ?? null}
                          onOpenNode={onOpenNode}
                          onStartDrag={handleStartDrag}
                          onEndDrag={handleEndDrag}
                        />
                      ) : null}
                    </>
                  )}
                </div>

                {isDropOver && drag ? (
                  <div class={`gb-drop-banner${altPressed ? " is-fork" : ""}`}>
                    {altPressed
                      ? `Fork @${drag.handle} here`
                      : `Move @${drag.handle} here · ⌥ Fork`}
                  </div>
                ) : null}
              </div>
            );
          })}

          {overflowBoards.length > 0 ? (
            <button
              type="button"
              class={`gb-deck-card${deckHovering ? " is-drag-hover" : ""}`}
              onClick={() => setDeckExpanded(true)}
              onDragOver={handleDeckDragOver}
              onDragLeave={handleDeckDragLeave}
              aria-expanded={false}
              aria-label={`Expand ${overflowBoards.length} more boards`}
            >
              <div class="gb-deck-thumbs">
                {overflowBoards.slice(0, 4).map((b) => {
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
                          <BrandIcon key={n.nodeId} brand={n.brand} size={12} />
                        ))}
                        <span class="gb-deck-thumb-count">{b.nodeCount}</span>
                      </div>
                    </div>
                  );
                })}
              </div>
              <div class="gb-deck-footer">
                <span>
                  {deckHovering
                    ? "Hold to expand stack…"
                    : `+${overflowBoards.length} ${overflowBoards.length === 1 ? "board" : "boards"}`}
                </span>
                {overflowActiveCount > 0 && !deckHovering ? (
                  <span class="ov-count-pill is-active">
                    <span class="pi-led pi-led-sm is-thinking" />
                    <span>{overflowActiveCount} active</span>
                  </span>
                ) : null}
                <ChevronIcon size={13} direction="down" />
              </div>
            </button>
          ) : null}

          {showInlineNewCard ? (
            <button
              type="button"
              class={`gb-new-card${dropTargetId === "__new__" ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
              onClick={onCreateBoard}
              onDragOver={(e) => handleCardDragOver("__new__", e)}
              onDragLeave={(e) => {
                const related = e.relatedTarget as Node | null;
                if (
                  dropTargetId === "__new__" &&
                  (!related || !(e.currentTarget as HTMLElement).contains(related))
                ) {
                  setDropTargetId(null);
                }
              }}
              onDrop={(e) => handleCardDrop("__new__", e)}
            >
              <PlusIcon size={18} />
              <span>
                {dropTargetId === "__new__" && drag
                  ? altPressed
                    ? `Fork @${drag.handle} to new board`
                    : `Move @${drag.handle} to new board`
                  : "New board"}
              </span>
            </button>
          ) : null}
        </div>
      </div>

      {drag && !showInlineNewCard ? (
        <div
          class={`gb-new-drop-bar${dropTargetId === "__new__" ? (altPressed ? " is-drop-fork" : " is-drop-move") : ""}`}
          onDragOver={(e) => handleCardDragOver("__new__", e)}
          onDragLeave={() => {
            if (dropTargetId === "__new__") setDropTargetId(null);
          }}
          onDrop={(e) => handleCardDrop("__new__", e)}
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
