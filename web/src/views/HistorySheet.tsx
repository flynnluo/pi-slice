import type { ComponentChildren } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { BackIcon, CloseIcon, StatusLed, TrashIcon } from "../icons";
import { isActiveStatus } from "../store/board";
import type {
  HistoryPreview,
  HistorySessionMeta,
  ProviderBrand,
  PullMode,
  TimelineBlock,
  TimelineItem,
} from "../types";
import { MarkdownBlock } from "./MarkdownBlock";

export interface HistorySheetProps {
  open: boolean;
  isWide?: boolean;
  sessions: HistorySessionMeta[];
  loading: boolean;
  preview: HistoryPreview | null;
  previewLoading: boolean;
  workspaceCwd: string;
  onClose: () => void;
  onSearch: (query: string) => void;
  onSelectPreview: (filePath: string) => void;
  onPull: (filePath: string, mode: PullMode) => void;
  onJumpToNode?: (boardId: string, nodeId: string) => void;
  onDeleteSession?: (filePath: string) => Promise<void> | void;
  renderBrandIcon?: (brand: ProviderBrand, size?: number) => ComponentChildren;
}

function normalizePath(p: string): string {
  return p.replace(/\/+$/, "").toLowerCase();
}

function matchesWorkspace(sessionCwd: string, workspaceCwd: string): boolean {
  if (!workspaceCwd) return true;
  const a = normalizePath(sessionCwd);
  const b = normalizePath(workspaceCwd);
  if (!a || !b) return true;
  return a === b || a.startsWith(`${b}/`) || b.startsWith(`${a}/`);
}

function formatRelativeTime(ts: number): string {
  if (!ts) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return "just now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  if (days < 14) return `${days}d ago`;
  try {
    return new Date(ts).toLocaleDateString(undefined, {
      month: "short",
      day: "numeric",
    });
  } catch {
    return "";
  }
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function shortModel(model: string | null): string {
  if (!model) return "default";
  const idx = model.lastIndexOf("/");
  return idx >= 0 ? model.slice(idx + 1) : model;
}

function compactCwd(cwd: string): string {
  if (!cwd) return "";
  const parts = cwd.split("/").filter(Boolean);
  if (parts.length <= 2) return cwd;
  return `…/${parts.slice(-2).join("/")}`;
}

/** Strips raw markdown tokens (`###`, `**`, backticks, list prefixes) for crisp card snippets. */
function cleanMarkdownSnippet(raw: string): string {
  if (!raw) return "";
  return raw
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/^#{1,6}\s+/gm, "")
    .replace(/^\s*[-*+>]+\s+/gm, "")
    .replace(/[*_`~]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

async function copyPreviewText(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fallback below
    }
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "true");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    ta.style.left = "-9999px";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

function renderPreviewBlock(block: TimelineBlock, idx: number, cwd: string) {
  switch (block.type) {
    case "text":
      return <MarkdownBlock key={idx} text={block.text} cwd={cwd} />;
    case "thinking":
      return (
        <details key={idx} class="hs-preview-thinking">
          <summary>Thinking ({block.text.length} chars)</summary>
          <pre class="hs-preview-pre">{block.text}</pre>
        </details>
      );
    case "tool_call":
      return (
        <div key={idx} class={`hs-preview-pill${block.isError ? " is-error" : ""}`}>
          <span class="hs-preview-pill-name">{block.toolName}</span>
          {block.filePath && <span class="hs-preview-pill-path">{block.filePath}</span>}
        </div>
      );
    case "bash":
      return (
        <div key={idx} class={`hs-preview-bash${block.isError ? " is-error" : ""}`}>
          <code>$ {block.command}</code>
        </div>
      );
    case "peer_message":
      return (
        <div key={idx} class="hs-preview-pill">
          <span>
            {block.direction === "in" ? "←" : "→"} @{block.peerHandle}
          </span>
        </div>
      );
    case "compaction":
      return (
        <div key={idx} class="hs-preview-notice">
          Compacted context{block.summary ? `: ${block.summary.slice(0, 120)}` : ""}
        </div>
      );
    case "system_notice":
      return (
        <div key={idx} class={`hs-preview-notice is-${block.level}`}>
          {block.text}
        </div>
      );
    case "image":
      return (
        <div key={idx} class="hs-preview-pill">
          <span>Image ({block.mimeType})</span>
        </div>
      );
  }
}

function PreviewItem({ item, cwd }: { item: TimelineItem; cwd: string }) {
  return (
    <div class={`hs-msg hs-msg-${item.role}`}>
      <div class="hs-msg-role">
        {item.role === "user"
          ? "User"
          : item.role === "assistant"
            ? "Assistant"
            : item.role === "bash"
              ? "Shell"
              : item.role === "peer"
                ? "Peer"
                : "System"}
        {item.model && <span class="hs-msg-model">{shortModel(item.model)}</span>}
      </div>
      <div class="hs-msg-body">
        {item.blocks.map((block, idx) => renderPreviewBlock(block, idx, cwd))}
        {item.errorMessage && (
          <div class="hs-preview-notice is-error">{item.errorMessage}</div>
        )}
      </div>
    </div>
  );
}

export function HistorySheet({
  open,
  isWide = false,
  sessions,
  loading,
  preview,
  previewLoading,
  workspaceCwd,
  onClose,
  onSearch,
  onSelectPreview,
  onPull,
  onJumpToNode,
  onDeleteSession,
  renderBrandIcon,
}: HistorySheetProps) {
  const [query, setQuery] = useState("");
  const [workspaceOnly, setWorkspaceOnly] = useState(Boolean(workspaceCwd));
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [confirmDeletePath, setConfirmDeletePath] = useState<string | null>(null);
  const [deletingPath, setDeletingPath] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const debounceRef = useRef<number | null>(null);

  useEffect(() => {
    if (!open) {
      setSelectedPath(null);
      setConfirmDeletePath(null);
      return;
    }
    const raf = requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
    return () => cancelAnimationFrame(raf);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") {
        e.preventDefault();
        if (confirmDeletePath) {
          setConfirmDeletePath(null);
        } else if (!isWide && selectedPath) {
          setSelectedPath(null);
        } else {
          onClose();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, isWide, onClose, selectedPath, confirmDeletePath]);

  useEffect(() => {
    return () => {
      if (debounceRef.current !== null) {
        window.clearTimeout(debounceRef.current);
      }
    };
  }, []);

  const filteredSessions = useMemo(() => {
    if (!workspaceOnly || !workspaceCwd) return sessions;
    return sessions.filter((s) => matchesWorkspace(s.cwd, workspaceCwd));
  }, [sessions, workspaceOnly, workspaceCwd]);

  useEffect(() => {
    if (!open || !isWide) return;
    if (selectedPath && filteredSessions.some((s) => s.filePath === selectedPath)) {
      return;
    }
    if (filteredSessions.length > 0) {
      const first = filteredSessions[0].filePath;
      setSelectedPath(first);
      onSelectPreview(first);
    }
  }, [open, isWide, filteredSessions, selectedPath, onSelectPreview]);

  const selectedMeta = useMemo(() => {
    if (!selectedPath) return null;
    return (
      sessions.find((s) => s.filePath === selectedPath) ??
      (preview?.meta.filePath === selectedPath ? preview.meta : null)
    );
  }, [sessions, selectedPath, preview]);

  const handleQueryChange = (val: string) => {
    setQuery(val);
    if (debounceRef.current !== null) {
      window.clearTimeout(debounceRef.current);
    }
    debounceRef.current = window.setTimeout(() => {
      onSearch(val.trim());
    }, 180);
  };

  const handleOpenPreview = (filePath: string) => {
    setConfirmDeletePath(null);
    setSelectedPath(filePath);
    onSelectPreview(filePath);
  };

  const handleConfirmDelete = async (filePath: string) => {
    if (!onDeleteSession) return;
    setDeletingPath(filePath);
    try {
      await onDeleteSession(filePath);
      if (selectedPath === filePath) {
        setSelectedPath(null);
      }
    } finally {
      setDeletingPath(null);
      setConfirmDeletePath(null);
    }
  };

  const handlePreviewClick = (e: MouseEvent) => {
    if (!(e.target instanceof HTMLElement)) return;
    const copyBtn = e.target.closest<HTMLElement>(".code-copy-btn");
    if (copyBtn) {
      e.preventDefault();
      const code =
        copyBtn.dataset.code ??
        copyBtn.closest(".md-code-block")?.querySelector("pre code")?.textContent ??
        "";
      void copyPreviewText(code).then((ok) => {
        if (!ok) return;
        copyBtn.classList.add("is-copied");
        copyBtn.textContent = "Copied";
        window.setTimeout(() => {
          copyBtn.classList.remove("is-copied");
          copyBtn.textContent = "Copy";
        }, 1500);
      });
      return;
    }
    const wrapBtn = e.target.closest<HTMLElement>(".code-wrap-btn");
    if (wrapBtn) {
      e.preventDefault();
      const block = wrapBtn.closest(".md-code-block");
      if (block) {
        const wrapped = block.classList.toggle("is-wrapped");
        wrapBtn.setAttribute("aria-pressed", String(wrapped));
      }
    }
  };

  const inPreview = Boolean(selectedPath);
  const showList = isWide || !inPreview;
  const showPreview = isWide || inPreview;

  const listPane = (
    <div
      class={`hs-list${isWide ? " is-wide" : ""}`}
      role="listbox"
      aria-label="Archived pi sessions"
    >
      {loading && filteredSessions.length === 0 ? (
        <div class="hs-empty">Loading local pi sessions…</div>
      ) : filteredSessions.length === 0 ? (
        <div class="hs-empty">
          {workspaceOnly && sessions.length > 0 ? (
            <>
              No sessions matched this workspace.{" "}
              <button
                type="button"
                class="hs-link-btn"
                onClick={() => setWorkspaceOnly(false)}
              >
                Show all ({sessions.length})
              </button>
            </>
          ) : (
            "No archived pi sessions found."
          )}
        </div>
      ) : (
        filteredSessions.map((session) => {
          const isConfirming = confirmDeletePath === session.filePath;
          const isDeleting = deletingPath === session.filePath;
          const isSelected = selectedPath === session.filePath;
          const snippet = cleanMarkdownSnippet(session.preview);
          const isMounted = Boolean(session.boardId && session.nodeId);
          const isLiveRunning =
            session.liveStatus != null && isActiveStatus(session.liveStatus);
          const metaParts: string[] = [shortModel(session.model)];
          metaParts.push(
            `${session.messageCount} ${session.messageCount === 1 ? "msg" : "msgs"}`,
          );
          if (session.cwd) metaParts.push(compactCwd(session.cwd));

          return (
            <div
              key={session.filePath}
              class={`hs-session-card${isSelected ? " is-selected" : ""}${isConfirming ? " is-confirming" : ""}${isConfirming && isLiveRunning ? " is-confirm-running" : ""}`}
            >
              <button
                type="button"
                role="option"
                aria-selected={isSelected}
                class="hs-session-row"
                onClick={() => handleOpenPreview(session.filePath)}
              >
                <div class="hs-session-top">
                  <div class="hs-session-brand">
                    {renderBrandIcon && (
                      <span class="hs-brand-icon">
                        {renderBrandIcon(session.brand, 15)}
                      </span>
                    )}
                    <span class="hs-session-title">
                      {session.title || session.sessionId.slice(0, 8)}
                    </span>
                    {session.liveStatus ? (
                      <StatusLed
                        status={session.liveStatus}
                        activityKind={session.liveActivityKind}
                        size="sm"
                      />
                    ) : (
                      <span
                        class="hs-archived-dot"
                        title="Archived (not mounted on any board)"
                        aria-label="Archived"
                      />
                    )}
                    {isMounted && session.boardTitle ? (
                      <span class="hs-board-tag" title={`Mounted on ${session.boardTitle}`}>
                        {session.boardTitle}
                      </span>
                    ) : null}
                  </div>
                  <div class="hs-card-right-slot" aria-hidden={isConfirming || undefined}>
                    <span class="hs-session-time">
                      {formatRelativeTime(session.updatedAt)}
                    </span>
                  </div>
                </div>

                {isConfirming && isLiveRunning ? (
                  <div class="hs-live-warn-strip" role="alert">
                    Running on {session.boardTitle || "a board"} — stop &amp; delete?
                  </div>
                ) : null}

                <div class="hs-session-meta" title={session.cwd || undefined}>
                  {metaParts.join(" · ")}
                </div>

                {snippet ? (
                  <div class="hs-session-snippet">{snippet}</div>
                ) : null}
              </button>

              {onDeleteSession ? (
                <div
                  class={`hs-row-action-overlay${isConfirming ? " is-confirming" : ""}`}
                  onClick={(e) => e.stopPropagation()}
                >
                  {isConfirming ? (
                    <div class="pi-del-confirm-icons">
                      <button
                        type="button"
                        class="pi-del-cancel-btn"
                        disabled={isDeleting}
                        title="Cancel"
                        aria-label="Cancel delete"
                        onClick={() => setConfirmDeletePath(null)}
                      >
                        <CloseIcon size={13} />
                      </button>
                      <button
                        type="button"
                        class="pi-del-confirm-pill"
                        disabled={isDeleting}
                        title={
                          isLiveRunning
                            ? "Stop running agent and delete session"
                            : "Confirm delete session file"
                        }
                        aria-label={`Confirm delete ${session.title}`}
                        onClick={() => void handleConfirmDelete(session.filePath)}
                      >
                        {isDeleting ? "…" : "Confirm"}
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      class="hs-row-del-btn"
                      title={
                        isLiveRunning
                          ? "Running — click to confirm stop & delete"
                          : "Delete session file"
                      }
                      aria-label={`Delete session ${session.title}`}
                      onClick={() => setConfirmDeletePath(session.filePath)}
                    >
                      <TrashIcon size={14} />
                    </button>
                  )}
                </div>
              ) : null}
            </div>
          );
        })
      )}
    </div>
  );

  const selectedIsMounted = Boolean(
    selectedMeta?.boardId && selectedMeta?.nodeId && onJumpToNode,
  );

  const footerActions = inPreview && selectedPath ? (
    <div class={`hs-footer${isWide ? " is-wide" : ""}`}>
      <div class="hs-footer-hint">
        {selectedIsMounted
          ? `Mounted on ${selectedMeta?.boardTitle || "board"}. Jump or Fork a copy.`
          : "Fork clones safely; Resume opens original."}
      </div>
      <div class="hs-footer-actions">
        {selectedIsMounted ? (
          <button
            type="button"
            class="hs-btn hs-btn-secondary"
            onClick={() => onJumpToNode?.(selectedMeta!.boardId!, selectedMeta!.nodeId!)}
            title={`Jump to live session on ${selectedMeta?.boardTitle || "board"}`}
          >
            Jump to Board
          </button>
        ) : (
          <button
            type="button"
            class="hs-btn hs-btn-secondary"
            onClick={() => onPull(selectedPath, "adopt")}
            title="Attach and continue the original .jsonl session directly"
          >
            Resume
          </button>
        )}
        <button
          type="button"
          class="hs-btn hs-btn-primary"
          onClick={() => onPull(selectedPath, "fork")}
          title="Clone into a safe independent copy on this board"
        >
          Fork
        </button>
      </div>
    </div>
  ) : null;

  const previewPane = (
    <div class="hs-preview-pane">
      {!isWide || selectedPath ? (
        <div class={`hs-preview-nav${isWide ? " is-wide" : ""}`}>
          {!isWide ? (
            <button
              type="button"
              class="hs-back-btn"
              onClick={() => {
                setConfirmDeletePath(null);
                setSelectedPath(null);
              }}
            >
              <BackIcon size={15} />
              <span>Sessions</span>
            </button>
          ) : (
            <span class="hs-preview-nav-label">Preview</span>
          )}

          {onDeleteSession && selectedPath ? (
            confirmDeletePath === selectedPath ? (
              <div class="pi-del-confirm-icons">
                <button
                  type="button"
                  class="pi-del-cancel-btn"
                  disabled={deletingPath === selectedPath}
                  title="Cancel"
                  aria-label="Cancel delete"
                  onClick={() => setConfirmDeletePath(null)}
                >
                  <CloseIcon size={13} />
                </button>
                <button
                  type="button"
                  class="pi-del-confirm-pill"
                  disabled={deletingPath === selectedPath}
                  title="Confirm delete archived session"
                  aria-label="Confirm delete session"
                  onClick={() => void handleConfirmDelete(selectedPath)}
                >
                  {deletingPath === selectedPath ? "…" : "Confirm"}
                </button>
              </div>
            ) : (
              <button
                type="button"
                class="hs-row-del-btn is-preview"
                title="Delete archived .jsonl session"
                aria-label="Delete session"
                onClick={() => setConfirmDeletePath(selectedPath)}
              >
                <TrashIcon size={14} />
              </button>
            )
          ) : null}
        </div>
      ) : null}

      {previewLoading && preview?.meta.filePath !== selectedPath ? (
        <div class="hs-preview-empty">Loading transcript…</div>
      ) : preview && preview.meta.filePath === selectedPath ? (
        <>
          <div class="hs-preview-header">
            <div class="hs-preview-title">
              {renderBrandIcon && renderBrandIcon(preview.meta.brand, 15)}
              <span>{preview.meta.title || preview.meta.sessionId}</span>
            </div>
            <div class="hs-preview-sub">
              <span>{shortModel(preview.meta.model)}</span>
              <span>·</span>
              <span>{preview.meta.messageCount} messages</span>
              <span>·</span>
              <span>{formatBytes(preview.meta.fileSize)}</span>
            </div>
            {preview.meta.cwd && (
              <div class="hs-preview-cwd" title={preview.meta.cwd}>
                {preview.meta.cwd}
              </div>
            )}
          </div>

          <div class="hs-preview-scroll" onClick={handlePreviewClick}>
            {preview.items.length === 0 ? (
              <div class="hs-preview-empty">This session has no messages yet.</div>
            ) : (
              preview.items.map((item) => (
                <PreviewItem
                  key={item.id}
                  item={item}
                  cwd={preview.meta.cwd || workspaceCwd}
                />
              ))
            )}
            {preview.truncated && (
              <div class="hs-preview-notice">
                Showing most recent turns. Fork or Resume to load full history.
              </div>
            )}
          </div>
        </>
      ) : (
        <div class="hs-preview-empty">
          {selectedMeta
            ? "Preview unavailable for this session file."
            : "Select a session to preview."}
        </div>
      )}

      {isWide ? footerActions : null}
    </div>
  );

  return (
    <div
      class={`hs-backdrop${open ? " is-open" : ""}${isWide ? " is-wide" : ""}`}
      aria-hidden={!open}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <aside
        class={`hs-drawer${open ? " is-open" : ""}${isWide ? " is-wide" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label="Session History"
      >
        <div class="hs-header">
          <div class="hs-header-title-group">
            <h2 class="hs-title">Session History</h2>
            <span class="hs-count">
              {loading ? "Scanning…" : `${filteredSessions.length}`}
            </span>
          </div>
          <button
            type="button"
            class="hs-close-btn"
            onClick={onClose}
            aria-label="Close session history"
            title="Close (Esc)"
          >
            <CloseIcon size={16} />
          </button>
        </div>

        {showList ? (
          <div class="hs-toolbar">
            <div class="hs-search-wrap">
              <input
                ref={inputRef}
                type="search"
                class="hs-search-input"
                placeholder="Search by title, model, or content…"
                value={query}
                onInput={(e) => handleQueryChange((e.target as HTMLInputElement).value)}
              />
              {query.length > 0 && (
                <button
                  type="button"
                  class="hs-search-clear"
                  onClick={() => handleQueryChange("")}
                  aria-label="Clear search"
                >
                  <CloseIcon size={14} />
                </button>
              )}
            </div>

            <div class="hs-toolbar-row2">
              <div class="hs-filter-tabs" role="tablist" aria-label="Workspace filter">
                <button
                  type="button"
                  role="tab"
                  aria-selected={workspaceOnly}
                  class={`hs-filter-tab${workspaceOnly ? " is-active" : ""}`}
                  onClick={() => setWorkspaceOnly(true)}
                  disabled={!workspaceCwd}
                >
                  This workspace
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={!workspaceOnly}
                  class={`hs-filter-tab${!workspaceOnly ? " is-active" : ""}`}
                  onClick={() => setWorkspaceOnly(false)}
                >
                  All
                </button>
              </div>
              <span class="hs-count">⌘K</span>
            </div>
          </div>
        ) : null}

        <div class={`hs-body${isWide ? " is-wide" : ""}`}>
          {showList ? listPane : null}
          {showPreview ? previewPane : null}
        </div>

        {!isWide ? footerActions : null}
      </aside>
    </div>
  );
}
