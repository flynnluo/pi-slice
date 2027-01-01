import type { JSX } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import {
  ArchiveIcon,
  CheckIcon,
  ChevronIcon,
  CloseIcon,
  DynamicLinkIcon,
  PencilIcon,
  PlusIcon,
  TrashIcon,
} from "../icons";
import { nowTick } from "../store/board";
import type { BoardListEntry } from "../types";

export interface BoardSwitcherProps {
  currentBoardId: string;
  boards: BoardListEntry[];
  fallbackTitle?: string;
  onSwitchBoard: (boardId: string) => void;
  onDeleteBoard?: (boardId: string) => void;
  onArchiveBoard?: (boardId: string) => void;
  onCreateBoard?: () => void;
  onRenameBoard?: (boardId: string, title: string) => void;
  onPruneEmptyBoards?: () => void;
}

function folderBasename(cwd: string): string {
  const cleaned = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
  if (!cleaned) return "";
  const idx = cleaned.lastIndexOf("/");
  return idx >= 0 ? cleaned.slice(idx + 1) : cleaned;
}

function formatRelativeTime(ts: number, now: number): string {
  if (!ts) return "";
  const diffSec = Math.max(0, Math.floor((now - ts) / 1000));
  if (diffSec < 45) return "just now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  return `${days}d ago`;
}

function boardDisplayLabel(entry: BoardListEntry): string {
  if (entry.title && entry.title.trim()) {
    const cleaned = entry.title.trim().replace(/\s*\(pending\)\s*$/i, "").trim();
    if (cleaned) return cleaned;
  }
  const base = folderBasename(entry.workspaceCwd);
  if (base) return base;
  return entry.boardId.slice(0, 12);
}

export function BoardSwitcher({
  currentBoardId,
  boards,
  fallbackTitle,
  onSwitchBoard,
  onDeleteBoard,
  onArchiveBoard,
  onCreateBoard,
  onRenameBoard,
  onPruneEmptyBoards,
}: BoardSwitcherProps): JSX.Element {
  const now = nowTick.value;
  const [open, setOpen] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const rootRef = useRef<HTMLDivElement>(null);
  const renameInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) {
      setConfirmDeleteId(null);
      setRenamingId(null);
      return;
    }

    const handlePointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (renamingId) {
          setRenamingId(null);
        } else {
          setOpen(false);
        }
      }
    };

    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [open, renamingId]);

  useEffect(() => {
    if (renamingId && renameInputRef.current) {
      renameInputRef.current.focus();
      renameInputRef.current.select();
    }
  }, [renamingId]);

  const sortedBoards = [...boards]
    .filter((b) => !b.archived)
    .sort((a, b) => b.updatedAt - a.updatedAt);
  const activeBoard =
    sortedBoards.find((b) => b.boardId === currentBoardId) ?? sortedBoards[0];
  const triggerLabel = activeBoard
    ? boardDisplayLabel(activeBoard)
    : fallbackTitle?.trim().replace(/\s*\(pending\)\s*$/i, "").trim() || "Boards";
  const triggerFolder = activeBoard ? folderBasename(activeBoard.workspaceCwd) : "";
  const triggerWs =
    triggerFolder && triggerFolder.toLowerCase() !== triggerLabel.toLowerCase() ? triggerFolder : "";
  const hasPrunableEmpty = sortedBoards.some(
    (b) => b.boardId !== currentBoardId && b.nodeCount === 0,
  );

  const startRename = (entry: BoardListEntry) => {
    setConfirmDeleteId(null);
    setRenameDraft(boardDisplayLabel(entry));
    setRenamingId(entry.boardId);
  };

  const commitRename = (boardId: string, prevLabel: string) => {
    const cleaned = renameDraft.trim();
    setRenamingId(null);
    if (cleaned.length > 0 && cleaned !== prevLabel && onRenameBoard) {
      onRenameBoard(boardId, cleaned);
    }
  };

  return (
    <div class="board-switcher" ref={rootRef}>
      <button
        type="button"
        class={`board-switcher-trigger${open ? " is-open" : ""}`}
        aria-haspopup="listbox"
        aria-expanded={open}
        data-tip="Manage & switch boards"
        onClick={() => setOpen((prev) => !prev)}
      >
        <span class="board-switcher-label">{triggerLabel}</span>
        {triggerWs ? <span class="board-switcher-ws">{triggerWs}</span> : null}
        <ChevronIcon size={13} direction={open ? "up" : "down"} />
      </button>

      {open ? (
        <div class="board-switcher-menu" role="listbox" aria-label="Conversation boards">
          <div class="board-switcher-menu-header">
            <span class="board-switcher-header-title">
              <span>Boards</span>
              <span class="board-switcher-count">{sortedBoards.length}</span>
            </span>
            <span class="board-switcher-header-actions">
              {hasPrunableEmpty && onPruneEmptyBoards ? (
                <button
                  type="button"
                  class="board-switcher-prune-btn"
                  data-tip="Delete empty inactive boards"
                  onClick={() => onPruneEmptyBoards()}
                >
                  Clear empty
                </button>
              ) : null}
              {onCreateBoard ? (
                <button
                  type="button"
                  class="board-switcher-add-btn"
                  data-tip="New board"
                  aria-label="Create new board"
                  onClick={() => {
                    setOpen(false);
                    onCreateBoard();
                  }}
                >
                  <PlusIcon size={15} />
                </button>
              ) : null}
            </span>
          </div>
          {sortedBoards.length === 0 ? (
            <div class="board-switcher-empty">No persisted boards yet.</div>
          ) : (
            <div class="board-switcher-list">
              {sortedBoards.map((entry) => {
                const isSelected = entry.boardId === currentBoardId;
                const isConfirming = confirmDeleteId === entry.boardId;
                const isRenaming = renamingId === entry.boardId;
                const label = boardDisplayLabel(entry);
                const folder = folderBasename(entry.workspaceCwd);
                const showFolder =
                  folder.length > 0 &&
                  folder.toLowerCase() !== label.toLowerCase();
                return (
                  <div
                    key={entry.boardId}
                    class={`board-switcher-item${isSelected ? " is-selected" : ""}`}
                    role="option"
                    aria-selected={isSelected}
                  >
                    {isRenaming ? (
                      <div class="board-switcher-rename-wrap">
                        <input
                          ref={renameInputRef}
                          type="text"
                          class="board-switcher-rename-input"
                          value={renameDraft}
                          aria-label="Rename board"
                          onInput={(e) =>
                            setRenameDraft((e.target as HTMLInputElement).value)
                          }
                          onBlur={() => commitRename(entry.boardId, label)}
                          onKeyDown={(e) => {
                            if (e.isComposing || e.keyCode === 229) return;
                            if (e.key === "Enter") {
                              e.preventDefault();
                              commitRename(entry.boardId, label);
                            } else if (e.key === "Escape") {
                              e.preventDefault();
                              setRenamingId(null);
                            }
                          }}
                        />
                      </div>
                    ) : (
                      <button
                        type="button"
                        class="board-switcher-item-main"
                        onClick={() => {
                          setOpen(false);
                          if (entry.boardId !== currentBoardId) {
                            onSwitchBoard(entry.boardId);
                          }
                        }}
                        onDblClick={(e) => {
                          if (!onRenameBoard) return;
                          e.stopPropagation();
                          startRename(entry);
                        }}
                      >
                        <div class="board-switcher-item-top">
                          <span class="board-switcher-item-title">{label}</span>
                          <span class="board-switcher-item-right">
                            {entry.boundConversationId ? (
                              <span
                                class={`board-switcher-bound-chip${
                                  entry.boundConversationState === "deleted"
                                    ? " is-deleted"
                                    : entry.boundConversationState === "archived" ||
                                        entry.boundConversationStale
                                      ? " is-archived"
                                      : ""
                                }`}
                                data-tip={
                                  entry.boundConversationState === "deleted"
                                    ? `AGY deleted: ${entry.boundConversationTitle || entry.boundConversationId}`
                                    : entry.boundConversationState === "archived" ||
                                        entry.boundConversationStale
                                      ? `AGY archived: ${entry.boundConversationTitle || entry.boundConversationId}`
                                      : `Bound to AGY: ${entry.boundConversationTitle || entry.boundConversationId}`
                                }
                              >
                                <DynamicLinkIcon linked={true} size={11} />
                                <span>
                                  {entry.boundConversationTitle ||
                                    entry.boundConversationId.slice(0, 8)}
                                </span>
                              </span>
                            ) : null}
                            {entry.runningCount > 0 ? (
                              <span class="board-switcher-badge-active">
                                {entry.runningCount} live
                              </span>
                            ) : null}
                            {isSelected ? (
                              <CheckIcon size={15} className="board-switcher-check" />
                            ) : null}
                          </span>
                        </div>
                        <div class="board-switcher-item-meta">
                          <span>
                            {entry.nodeCount}{" "}
                            {entry.nodeCount === 1 ? "agent" : "agents"}
                          </span>
                          {showFolder ? (
                            <>
                              <span class="meta-sep">·</span>
                              <span class="board-switcher-folder" data-tip={entry.workspaceCwd}>
                                {folder}
                              </span>
                            </>
                          ) : null}
                          {entry.updatedAt ? (
                            <>
                              <span class="meta-sep">·</span>
                              <span>{formatRelativeTime(entry.updatedAt, now)}</span>
                            </>
                          ) : null}
                        </div>
                      </button>
                    )}

                    {!isRenaming ? (
                      isConfirming ? (
                        <div class="pi-del-confirm-icons">
                          <button
                            type="button"
                            class="pi-del-cancel-btn"
                            data-tip="Cancel"
                            aria-label="Cancel delete"
                            onClick={(e) => {
                              e.stopPropagation();
                              setConfirmDeleteId(null);
                            }}
                          >
                            <CloseIcon size={13} />
                          </button>
                          <button
                            type="button"
                            class="pi-del-confirm-pill"
                            data-tip={`Confirm delete "${label}"`}
                            aria-label={`Confirm delete board ${label}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              setConfirmDeleteId(null);
                              onDeleteBoard?.(entry.boardId);
                            }}
                          >
                            Confirm
                          </button>
                        </div>
                      ) : (
                        <div class="board-switcher-row-actions">
                          {onRenameBoard ? (
                            <button
                              type="button"
                              class="board-switcher-act-btn"
                              data-tip={`Rename board "${label}"`}
                              aria-label={`Rename board ${label}`}
                              onClick={(e) => {
                                e.stopPropagation();
                                startRename(entry);
                              }}
                            >
                              <PencilIcon size={15} />
                            </button>
                          ) : null}
                          {onArchiveBoard ? (
                            <button
                              type="button"
                              class="board-switcher-act-btn"
                              data-tip={`Archive board "${label}"`}
                              aria-label={`Archive board ${label}`}
                              onClick={(e) => {
                                e.stopPropagation();
                                setOpen(false);
                                onArchiveBoard(entry.boardId);
                              }}
                            >
                              <ArchiveIcon size={14} />
                            </button>
                          ) : null}
                          {onDeleteBoard ? (
                            <button
                              type="button"
                              class="board-switcher-del-btn"
                              data-tip={`Delete board "${label}"`}
                              aria-label={`Delete board ${label}`}
                              onClick={(e) => {
                                e.stopPropagation();
                                setConfirmDeleteId(entry.boardId);
                              }}
                            >
                              <TrashIcon size={15} />
                            </button>
                          ) : null}
                        </div>
                      )
                    ) : null}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      ) : null}
    </div>
  );
}
