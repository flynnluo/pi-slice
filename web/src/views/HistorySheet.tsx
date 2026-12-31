import type { ComponentChildren } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  AntigravityHubIcon,
  BackIcon,
  ChevronIcon,
  CloseIcon,
  ForkIcon,
  IssuesSplitLed,
  ResumeIcon,
  StatusLed,
  TrashIcon,
} from "../icons";
import { isActiveStatus } from "../store/board";
import type {
  HistoryPreview,
  HistorySessionMeta,
  NodeStatus,
  ProviderBrand,
  PullMode,
  TimelineBlock,
  TimelineItem,
} from "../types";
import { MarkdownBlock } from "./MarkdownBlock";
import { sanitizeXmlToolCalls } from "./xmlToolSanitizer";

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
  onRestoreNative?: (conversationId: string, nodeId: string) => void;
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

/** Strips raw markdown tokens and leaked XML `<tool_call>` tags for crisp card snippets. */
function cleanMarkdownSnippet(raw: string): string {
  if (!raw) return "";
  return sanitizeXmlToolCalls(raw)
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/^#{1,6}\s+/gm, "")
    .replace(/^\s*[-*+>]+\s+/gm, "")
    .replace(/[*_`~]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function resolveEffectiveStatus(s: HistorySessionMeta): NodeStatus | null {
  return s.liveStatus ?? s.terminalStatus ?? null;
}

function isIssueSession(s: HistorySessionMeta): boolean {
  const st = resolveEffectiveStatus(s);
  return st === "error" || st === "aborted";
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

function formatThoughtDuration(ms: number): string {
  if (ms < 1000) return "<1s";
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return rem > 0 ? `${m}m ${rem}s` : `${m}m`;
}

function HistoryThinkingBlock({
  text,
  durationMs,
}: {
  text: string;
  durationMs?: number | null;
}) {
  const [open, setOpen] = useState(false);
  const label =
    durationMs != null && durationMs > 0
      ? `Thought for ${formatThoughtDuration(durationMs)}`
      : "Thought process";
  const lineCount = text.length > 0 ? text.split("\n").length : 0;
  const tooltip =
    text.length > 0
      ? lineCount > 1
        ? `${lineCount} lines`
        : `${text.length} chars`
      : undefined;

  return (
    <div class={`dv-thinking${open ? " is-open" : ""}`}>
      <button
        type="button"
        class="dv-thinking-toggle"
        aria-expanded={open}
        title={tooltip}
        onClick={() => setOpen((v) => !v)}
      >
        <span>{label}</span>
        <ChevronIcon
          size={11}
          direction={open ? "down" : "right"}
          className="dv-chevron-svg dv-ghost-chevron"
        />
      </button>
      {open && text.length > 0 ? (
        <pre class="dv-thinking-body">{text}</pre>
      ) : null}
    </div>
  );
}

function renderPreviewBlock(block: TimelineBlock, idx: number, cwd: string) {
  switch (block.type) {
    case "text":
      return <MarkdownBlock key={idx} text={block.text} cwd={cwd} />;
    case "thinking":
      return (
        <HistoryThinkingBlock
          key={idx}
          text={block.text}
          durationMs={block.durationMs}
        />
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
  const showRoleHeader =
    item.role !== "user" && item.role !== "assistant";
  const roleLabel =
    item.role === "bash"
      ? "Shell"
      : item.role === "peer"
        ? "Peer"
        : "System";

  return (
    <div class={`hs-msg hs-msg-${item.role}`}>
      {showRoleHeader ? (
        <div class="hs-msg-role">
          {roleLabel}
          {item.model && <span class="hs-msg-model">{shortModel(item.model)}</span>}
        </div>
      ) : null}
      <div class="hs-msg-body">
        {item.blocks.map((block, idx) => renderPreviewBlock(block, idx, cwd))}
        {item.errorMessage && (
          <div class="hs-preview-notice is-error">{item.errorMessage}</div>
        )}
      </div>
      {item.role === "assistant" && item.model ? (
        <div class="hs-msg-meta-foot">{shortModel(item.model)}</div>
      ) : null}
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
  onRestoreNative,
  onJumpToNode,
  onDeleteSession,
  renderBrandIcon,
}: HistorySheetProps) {
  const [query, setQuery] = useState("");
  const [engineTab, setEngineTab] = useState<"all" | "pi" | "native">("all");
  const [workspaceOnly, setWorkspaceOnly] = useState(Boolean(workspaceCwd));
  const [issuesOnly, setIssuesOnly] = useState(false);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [confirmDeletePath, setConfirmDeletePath] = useState<string | null>(null);
  const [deletingPath, setDeletingPath] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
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

  const scopeSessions = useMemo(() => {
    const byEngine =
      engineTab === "all"
        ? sessions
        : engineTab === "native"
          ? sessions.filter((s) => s.engine === "agy_native")
          : sessions.filter((s) => s.engine !== "agy_native");
    if (!workspaceOnly || !workspaceCwd) return byEngine;
    return byEngine.filter((s) => matchesWorkspace(s.cwd, workspaceCwd));
  }, [sessions, engineTab, workspaceOnly, workspaceCwd]);

  const issueStats = useMemo(() => {
    let count = 0;
    let hasError = false;
    let hasAborted = false;
    for (const s of scopeSessions) {
      const st = resolveEffectiveStatus(s);
      if (st === "error") {
        count += 1;
        hasError = true;
      } else if (st === "aborted") {
        count += 1;
        hasAborted = true;
      }
    }
    return { count, hasError, hasAborted };
  }, [scopeSessions]);

  useEffect(() => {
    if (issuesOnly && issueStats.count === 0) {
      setIssuesOnly(false);
    }
  }, [issuesOnly, issueStats.count]);

  const filteredSessions = useMemo(() => {
    if (!issuesOnly) return scopeSessions;
    return scopeSessions.filter(isIssueSession);
  }, [scopeSessions, issuesOnly]);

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
        return;
      }
      if (filteredSessions.length === 0) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const curIdx = selectedPath
          ? filteredSessions.findIndex((s) => s.filePath === selectedPath)
          : -1;
        const nextIdx =
          e.key === "ArrowDown"
            ? curIdx < 0
              ? 0
              : (curIdx + 1) % filteredSessions.length
            : curIdx < 0
              ? filteredSessions.length - 1
              : (curIdx - 1 + filteredSessions.length) % filteredSessions.length;
        const target = filteredSessions[nextIdx];
        if (target) {
          setSelectedPath(target.filePath);
          if (isWide) onSelectPreview(target.filePath);
          requestAnimationFrame(() => {
            const card = listRef.current?.querySelector<HTMLElement>(
              `[data-session-path="${CSS.escape(target.filePath)}"]`,
            );
            card?.scrollIntoView({ block: "nearest" });
          });
        }
      } else if (
        e.key === "Enter" &&
        !isWide &&
        selectedPath &&
        document.activeElement !== inputRef.current
      ) {
        e.preventDefault();
        onSelectPreview(selectedPath);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, isWide, onClose, selectedPath, confirmDeletePath, filteredSessions, onSelectPreview]);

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
      ref={listRef}
      class={`hs-list${isWide ? " is-wide" : ""}`}
      role="listbox"
      aria-label="Pi sessions"
    >
      {loading && filteredSessions.length === 0 ? (
        <div class="hs-empty">Loading local pi sessions…</div>
      ) : filteredSessions.length === 0 ? (
        <div class="hs-empty">
          {issuesOnly ? (
            <>
              No issues in this scope.{" "}
              <button
                type="button"
                class="hs-link-btn"
                onClick={() => setIssuesOnly(false)}
              >
                Show all ({scopeSessions.length})
              </button>
            </>
          ) : workspaceOnly && sessions.length > 0 ? (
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
            "No pi sessions found."
          )}
        </div>
      ) : (
        filteredSessions.map((session) => {
          const isConfirming = confirmDeletePath === session.filePath;
          const isDeleting = deletingPath === session.filePath;
          const isSelected = selectedPath === session.filePath;
          const snippet = cleanMarkdownSnippet(session.preview);
          const isMounted = Boolean(session.boardId && session.nodeId);
          const isNativeRow = session.engine === "agy_native";
          const isArchivedNative = isNativeRow && Boolean(session.archived);
          const effectiveStatus = resolveEffectiveStatus(session);
          const isLiveRunning =
            session.liveStatus != null && isActiveStatus(session.liveStatus);
          const metaParts: string[] = [isNativeRow ? (session.subagentType || "native") : shortModel(session.model)];
          metaParts.push(
            `${session.messageCount} ${session.messageCount === 1 ? "msg" : "msgs"}`,
          );
          if (isNativeRow && session.conversationTitle) {
            metaParts.push(session.conversationTitle);
          } else if (session.cwd) {
            metaParts.push(compactCwd(session.cwd));
          }

          return (
            <div
              key={session.filePath}
              data-session-path={session.filePath}
              class={`hs-session-card${isSelected ? " is-selected" : ""}${effectiveStatus === "error" ? " is-err-card" : effectiveStatus === "aborted" ? " is-abort-card" : ""}${isConfirming ? " is-confirming" : ""}${isConfirming && isLiveRunning ? " is-confirm-running" : ""}`}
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
                    {isNativeRow ? (
                      <span class="hs-brand-icon">
                        <AntigravityHubIcon size={15} />
                      </span>
                    ) : renderBrandIcon ? (
                      <span class="hs-brand-icon">
                        {renderBrandIcon(session.brand, 15)}
                      </span>
                    ) : null}
                    <span class="hs-session-title">
                      {session.title || session.sessionId.slice(0, 8)}
                    </span>
                    {isNativeRow ? (
                      <span class="hs-native-tag">
                        {isArchivedNative ? "Archived" : "Native"}
                      </span>
                    ) : null}
                    {effectiveStatus ? (
                      <StatusLed
                        status={effectiveStatus}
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

                {effectiveStatus === "error" && session.lastError ? (
                  <div class="hs-session-error-line">{session.lastError}</div>
                ) : snippet ? (
                  <div class="hs-session-snippet">{snippet}</div>
                ) : effectiveStatus === "aborted" ? (
                  <div class="hs-session-abort-line">Aborted before completion.</div>
                ) : null}
              </button>

              {onDeleteSession && !isNativeRow ? (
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
  const selectedIsNative = selectedMeta?.engine === "agy_native";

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

          {selectedPath ? (
            confirmDeletePath === selectedPath && onDeleteSession ? (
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
              <div class="hs-preview-actions">
                {selectedIsNative ? (
                  <>
                    {selectedMeta?.archived && onRestoreNative && selectedMeta.conversationId && selectedMeta.nodeId ? (
                      <button
                        type="button"
                        class="hs-preview-act-btn"
                        title="Restore to board"
                        aria-label="Restore native subagent"
                        onClick={() =>
                          onRestoreNative(selectedMeta.conversationId!, selectedMeta.nodeId!)
                        }
                      >
                        <ResumeIcon size={15} />
                      </button>
                    ) : null}
                    <button
                      type="button"
                      class="hs-preview-act-btn"
                      title="Fork conclusion to a Pi node"
                      aria-label="Fork native to Pi"
                      onClick={() => onPull(selectedPath, "fork")}
                    >
                      <ForkIcon size={15} />
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      class="hs-preview-act-btn"
                      title={
                        selectedIsMounted
                          ? `Resume on ${selectedMeta?.boardTitle || "board"}`
                          : "Resume original session"
                      }
                      aria-label="Resume session"
                      onClick={() => {
                        if (selectedIsMounted) {
                          onJumpToNode?.(selectedMeta!.boardId!, selectedMeta!.nodeId!);
                        } else {
                          onPull(selectedPath, "adopt");
                        }
                      }}
                    >
                      <ResumeIcon size={15} />
                    </button>
                    <button
                      type="button"
                      class="hs-preview-act-btn"
                      title="Fork into a new copy"
                      aria-label="Fork session"
                      onClick={() => onPull(selectedPath, "fork")}
                    >
                      <ForkIcon size={15} />
                    </button>
                    {onDeleteSession ? (
                      <button
                        type="button"
                        class="hs-preview-act-btn is-del"
                        title="Delete session"
                        aria-label="Delete session"
                        onClick={() => setConfirmDeletePath(selectedPath)}
                      >
                        <TrashIcon size={15} />
                      </button>
                    ) : null}
                  </>
                )}
              </div>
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
              {preview.meta.engine === "agy_native" ? (
                <AntigravityHubIcon size={15} />
              ) : (
                renderBrandIcon && renderBrandIcon(preview.meta.brand, 15)
              )}
              <span>{preview.meta.title || preview.meta.sessionId}</span>
            </div>
            <div class="hs-preview-sub">
              <span>
                {preview.meta.engine === "agy_native"
                  ? preview.meta.subagentType || "AGY Native"
                  : shortModel(preview.meta.model)}
              </span>
              <span>·</span>
              <span>
                {preview.meta.messageCount}{" "}
                {preview.meta.messageCount === 1 ? "message" : "messages"}
              </span>
              {preview.meta.fileSize > 0 ? (
                <>
                  <span>·</span>
                  <span>{formatBytes(preview.meta.fileSize)}</span>
                </>
              ) : (
                <>
                  <span>·</span>
                  <span>
                    {preview.meta.engine === "agy_native"
                      ? preview.meta.conversationTitle || "AGY Native"
                      : "Board only"}
                  </span>
                </>
              )}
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
              <div class="hs-toolbar-filters">
                <div class="hs-filter-tabs" role="tablist" aria-label="Session engine filter">
                  {(["all", "pi", "native"] as const).map((tab) => (
                    <button
                      key={tab}
                      type="button"
                      role="tab"
                      aria-selected={engineTab === tab}
                      class={`hs-filter-tab${engineTab === tab ? " is-active" : ""}`}
                      onClick={() => setEngineTab(tab)}
                    >
                      {tab === "all" ? "All" : tab === "pi" ? "Pi" : "Native"}
                    </button>
                  ))}
                </div>

                <div class="hs-filter-tabs" role="tablist" aria-label="Workspace filter">
                  <button
                    type="button"
                    role="tab"
                    aria-selected={workspaceOnly}
                    class={`hs-filter-tab${workspaceOnly ? " is-active" : ""}`}
                    onClick={() => setWorkspaceOnly(true)}
                    disabled={!workspaceCwd}
                  >
                    Workspace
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

                {issueStats.count > 0 ? (
                  <button
                    type="button"
                    class={`hs-issues-pill${issuesOnly ? " is-active" : ""}${issueStats.hasError && issueStats.hasAborted ? " is-mixed" : issueStats.hasError ? " is-err" : " is-abort"}`}
                    aria-pressed={issuesOnly}
                    onClick={() => setIssuesOnly((v) => !v)}
                    title={
                      issuesOnly
                        ? "Showing error & aborted sessions (click to show all)"
                        : "Filter to error & aborted sessions"
                    }
                  >
                    <IssuesSplitLed
                      hasError={issueStats.hasError}
                      hasAborted={issueStats.hasAborted}
                      size="sm"
                    />
                    <span>Issues · {issueStats.count}</span>
                  </button>
                ) : null}
              </div>
              <span class="hs-count">⌘K</span>
            </div>
          </div>
        ) : null}

        <div class={`hs-body${isWide ? " is-wide" : ""}`}>
          {showList ? listPane : null}
          {showPreview ? previewPane : null}
        </div>
      </aside>
    </div>
  );
}
