import type { ComponentChildren } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { formatNativeModelMeta } from "../bridge";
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
import { classifyNodeError } from "./errorKind";
import { cleanPreviewText } from "./previewText";
import { SmoothCollapse } from "./SmoothCollapse";
import {
  PromptOriginHeader,
  UserPromptBody,
  type PromptOriginKind,
} from "./UserPromptBody";

export interface HistorySheetProps {
  open: boolean;
  isWide?: boolean;
  sessions: HistorySessionMeta[];
  loading: boolean;
  preview: HistoryPreview | null;
  previewLoading: boolean;
  workspaceCwd: string;
  currentBoundConversationId?: string | null;
  onClose: () => void;
  onSearch: (query: string) => void;
  onSelectPreview: (filePath: string) => void;
  onPull: (filePath: string, mode: PullMode) => void;
  onRestoreNative?: (conversationId: string, nodeId: string) => void;
  onClearNativeHistory?: (target: {
    conversationIds?: string[];
    conversationId?: string;
    nodeId?: string;
  }) => void;
  onRestoreNativeHistory?: (target: {
    conversationIds?: string[];
    conversationId?: string;
    nodeId?: string;
  }) => void;
  onJumpToNode?: (boardId: string, nodeId: string) => void;
  onDeleteSession?: (filePath: string) => Promise<void> | void;
  onTriggerLogin?: (provider?: string) => void;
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

/** Delegates to shared preview sanitizer so History, Overview cards, and decks stay consistent. */
function cleanMarkdownSnippet(raw: string): string {
  return cleanPreviewText(raw);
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
          direction="down"
          className={`dv-chevron-svg dv-ghost-chevron pi-chevron-rot${open ? " is-open" : ""}`}
        />
      </button>
      <SmoothCollapse open={open && text.length > 0}>
        <pre class="dv-thinking-body">{text}</pre>
      </SmoothCollapse>
    </div>
  );
}

const PREVIEW_EXPLORE_TOOLS = new Set([
  "read",
  "read_file",
  "view_file",
  "view_file_outline",
  "view_code_item",
  "grep",
  "grep_search",
  "find",
  "find_by_name",
  "ls",
  "list_dir",
  "glob",
  "list",
  "search",
  "cat",
  "head",
  "tail",
  "rg",
  "fd",
  "run_command",
]);

function summarizePreviewToolArg(
  block: Extract<TimelineBlock, { type: "tool_call" }>,
  cwd: string,
): string {
  const shorten = (raw: string) => {
    const normRaw = raw.replace(/\\/g, "/");
    const normCwd = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
    let s = normRaw;
    if (normCwd && normRaw.startsWith(`${normCwd}/`)) {
      s = normRaw.slice(normCwd.length + 1);
    }
    return s.length > 64 ? `${s.slice(0, 63)}…` : s;
  };
  if (block.filePath) return shorten(block.filePath);
  if (block.args && typeof block.args === "object") {
    const obj = block.args as Record<string, unknown>;
    if (typeof obj.toolSummary === "string" && obj.toolSummary.trim()) {
      return shorten(obj.toolSummary.trim());
    }
    for (const k of ["Path", "path", "filePath", "file_path", "CommandLine", "command", "query", "pattern"]) {
      const v = obj[k];
      if (typeof v === "string" && v.trim()) {
        return shorten(v.replace(/\s+/g, " ").trim());
      }
    }
  }
  return "";
}

function isPreviewExploreBlock(block: TimelineBlock): boolean {
  if (block.type === "thinking") return true;
  if (block.type === "tool_call") {
    return !block.isError && PREVIEW_EXPLORE_TOOLS.has(block.toolName.trim().toLowerCase());
  }
  return false;
}

function PreviewExploreGroup({
  blocks,
  cwd,
}: {
  blocks: TimelineBlock[];
  cwd: string;
}) {
  const [open, setOpen] = useState(false);
  const toolCount = blocks.filter((b) => b.type === "tool_call").length;
  const thoughtCount = blocks.filter((b) => b.type === "thinking").length;
  const parts: string[] = [];
  if (thoughtCount > 0) parts.push(`${thoughtCount} ${thoughtCount === 1 ? "thought" : "thoughts"}`);
  if (toolCount > 0) parts.push(`${toolCount} ${toolCount === 1 ? "step" : "steps"}`);
  const label =
    toolCount === 0 && thoughtCount === 1
      ? "Thought process"
      : `Explored ${parts.join(" · ") || `${blocks.length} steps`}`;

  return (
    <div class={`hs-preview-exp-group${open ? " is-open" : ""}`}>
      <button
        type="button"
        class="hs-preview-exp-toggle"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span>{label}</span>
        <ChevronIcon
          size={11}
          direction="down"
          className={`dv-ghost-chevron pi-chevron-rot${open ? " is-open" : ""}`}
        />
      </button>
      <SmoothCollapse open={open}>
        <div class="hs-preview-exp-body">
          {blocks.map((b, i) => renderPreviewBlock(b, i, cwd))}
        </div>
      </SmoothCollapse>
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
    case "tool_call": {
      const argSummary = summarizePreviewToolArg(block, cwd);
      return (
        <div key={idx} class={`hs-preview-pill${block.isError ? " is-error" : ""}`}>
          <span class="hs-preview-pill-name">{block.toolName}</span>
          {argSummary ? <span class="hs-preview-pill-path">{argSummary}</span> : null}
        </div>
      );
    }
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

function formatPreviewTimestamp(ts: number): string {
  if (!ts) return "";
  try {
    return new Date(ts).toLocaleTimeString(undefined, {
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "";
  }
}

function PreviewItem({
  item,
  cwd,
  promptOrigin,
  onTriggerLogin,
}: {
  item: TimelineItem;
  cwd: string;
  promptOrigin: PromptOriginKind;
  onTriggerLogin?: (provider?: string) => void;
}) {
  const showRoleHeader =
    item.role !== "user" && item.role !== "assistant";
  const roleLabel =
    item.role === "bash"
      ? "Shell"
      : item.role === "peer"
        ? "Peer"
        : "System";

  const nodes: ComponentChildren[] = [];
  let i = 0;
  while (i < item.blocks.length) {
    if (isPreviewExploreBlock(item.blocks[i])) {
      const run: TimelineBlock[] = [];
      while (i < item.blocks.length && isPreviewExploreBlock(item.blocks[i])) {
        run.push(item.blocks[i]);
        i += 1;
      }
      if (run.length === 1 && run[0].type === "thinking") {
        nodes.push(renderPreviewBlock(run[0], i, cwd));
      } else {
        nodes.push(<PreviewExploreGroup key={`exp-${i}`} blocks={run} cwd={cwd} />);
      }
    } else if (item.role === "user" && item.blocks[i].type === "text") {
      const blk = item.blocks[i] as Extract<TimelineBlock, { type: "text" }>;
      nodes.push(<UserPromptBody key={`up-${i}`} text={blk.text} cwd={cwd} />);
      i += 1;
    } else {
      nodes.push(renderPreviewBlock(item.blocks[i], i, cwd));
      i += 1;
    }
  }

  const formatMsgModel = (raw: string | null | undefined): string => {
    const trimmed = raw?.trim() || "";
    if (!trimmed || /^(inherit|default|auto|agy-native)$/i.test(trimmed)) return "";
    if (/^gemini\s+/i.test(trimmed)) {
      const info = formatNativeModelMeta(trimmed);
      if (info.isFallback) return "";
      return info.thinking ? `${info.model} · ${info.thinking}` : info.model;
    }
    return shortModel(trimmed);
  };
  const msgModel = formatMsgModel(item.model);

  return (
    <div class={`hs-msg hs-msg-${item.role}`}>
      {item.role === "user" ? (
        <PromptOriginHeader
          origin={promptOrigin}
          timeLabel={formatPreviewTimestamp(item.createdAt)}
        />
      ) : null}
      {showRoleHeader ? (
        <div class="hs-msg-role">
          {roleLabel}
          {msgModel ? <span class="hs-msg-model">{msgModel}</span> : null}
        </div>
      ) : null}
      <div class="hs-msg-body">
        {nodes}
        {item.errorMessage && (() => {
          const classified = classifyNodeError(item.errorMessage, item.model);
          return (
            <div class="hs-preview-notice is-error">
              {classified?.badge ? (
                <div class="hs-err-row">
                  <span class="dv-err-badge">{classified.badge}</span>
                  {classified.kind === "auth_expired" && onTriggerLogin ? (
                    <button
                      type="button"
                      class="dv-err-cta"
                      onClick={() => onTriggerLogin(classified.provider)}
                    >
                      {classified.actionLabel || "Sign in"}
                    </button>
                  ) : null}
                </div>
              ) : null}
              <span>{item.errorMessage}</span>
            </div>
          );
        })()}
      </div>
      {item.role === "assistant" && msgModel ? (
        <div class="hs-msg-meta-foot">{msgModel}</div>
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
  currentBoundConversationId = null,
  onClose,
  onSearch,
  onSelectPreview,
  onPull,
  onRestoreNative,
  onClearNativeHistory,
  onRestoreNativeHistory,
  onJumpToNode,
  onDeleteSession,
  onTriggerLogin,
  renderBrandIcon,
}: HistorySheetProps) {
  const [query, setQuery] = useState("");
  const [engineTab, setEngineTab] = useState<"pi" | "native">("pi");
  const [scopeMode, setScopeMode] = useState<"all" | "current">("all");
  const [scopeMenuOpen, setScopeMenuOpen] = useState(false);
  const [issuesOnly, setIssuesOnly] = useState(false);
  const [pastOpen, setPastOpen] = useState(false);
  const [showClearedNative, setShowClearedNative] = useState(false);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [confirmDeletePath, setConfirmDeletePath] = useState<string | null>(null);
  const [deletingPath, setDeletingPath] = useState<string | null>(null);
  const [expandedGroups, setExpandedGroups] = useState<Record<string, boolean>>({});
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const scopeWrapRef = useRef<HTMLDivElement>(null);
  const debounceRef = useRef<number | null>(null);
  const prevOpenRef = useRef<boolean>(false);

  useEffect(() => {
    const justOpened = open && !prevOpenRef.current;
    prevOpenRef.current = open;
    if (!open) {
      setSelectedPath(null);
      setConfirmDeletePath(null);
      setScopeMenuOpen(false);
      return;
    }
    if (justOpened) {
      setScopeMenuOpen(false);
    }
    const raf = requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
    return () => cancelAnimationFrame(raf);
  }, [open]);

  useEffect(() => {
    if (!scopeMenuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (scopeWrapRef.current && !scopeWrapRef.current.contains(e.target as Node)) {
        setScopeMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setScopeMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [scopeMenuOpen]);

  const wsSessions = useMemo(() => {
    if (scopeMode === "current" && workspaceCwd) {
      return sessions.filter((s) => matchesWorkspace(s.cwd, workspaceCwd));
    }
    if (!workspaceCwd) return sessions;
    // In `all` mode, surface current-workspace sessions first while keeping everything visible.
    return [...sessions].sort((a, b) => {
      const aCur = matchesWorkspace(a.cwd, workspaceCwd) ? 0 : 1;
      const bCur = matchesWorkspace(b.cwd, workspaceCwd) ? 0 : 1;
      if (aCur !== bCur) return aCur - bCur;
      return b.updatedAt - a.updatedAt;
    });
  }, [sessions, scopeMode, workspaceCwd]);

  const piScopeSessions = useMemo(
    () => wsSessions.filter((s) => s.engine !== "agy_native"),
    [wsSessions],
  );
  const allNativeScopeSessions = useMemo(
    () => wsSessions.filter((s) => s.engine === "agy_native"),
    [wsSessions],
  );
  const nativeScopeSessions = useMemo(
    () => allNativeScopeSessions.filter((s) => !s.historyHidden),
    [allNativeScopeSessions],
  );
  const clearedNativeSessions = useMemo(
    () => allNativeScopeSessions.filter((s) => Boolean(s.historyHidden)),
    [allNativeScopeSessions],
  );

  useEffect(() => {
    if (showClearedNative && (engineTab !== "native" || clearedNativeSessions.length === 0 || query.trim().length > 0)) {
      setShowClearedNative(false);
    }
  }, [showClearedNative, engineTab, clearedNativeSessions.length, query]);

  const scopeSessions = engineTab === "pi" ? piScopeSessions : nativeScopeSessions;
  const otherTabMatches =
    query.trim().length > 0
      ? engineTab === "pi"
        ? nativeScopeSessions.length
        : piScopeSessions.length
      : 0;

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

  const pastPiSessions = useMemo(
    () =>
      engineTab === "pi"
        ? filteredSessions.filter((s) => !(s.boardId && s.nodeId))
        : [],
    [engineTab, filteredSessions],
  );
  const mountedPiSessions = useMemo(
    () =>
      engineTab === "pi"
        ? filteredSessions.filter((s) => Boolean(s.boardId && s.nodeId))
        : [],
    [engineTab, filteredSessions],
  );

  const nativeGroups = useMemo(() => {
    if (engineTab !== "native") return [];
    const map = new Map<
      string,
      {
        key: string;
        conversationId: string | null;
        title: string;
        isCurrentBoard: boolean;
        parentState: "live" | "archived" | "deleted";
        latestUpdatedAt: number;
        items: HistorySessionMeta[];
      }
    >();
    for (const s of filteredSessions) {
      const key = s.conversationId || s.conversationTitle || "other";
      const isCurrentBoard = Boolean(
        currentBoundConversationId && s.conversationId === currentBoundConversationId,
      );
      const itemState: "live" | "archived" | "deleted" =
        s.conversationState === "deleted"
          ? "deleted"
          : s.conversationState === "archived"
            ? "archived"
            : "live";
      const existing = map.get(key);
      if (existing) {
        existing.items.push(s);
        if (s.updatedAt > existing.latestUpdatedAt) {
          existing.latestUpdatedAt = s.updatedAt;
        }
        if (isCurrentBoard) existing.isCurrentBoard = true;
        if (itemState === "deleted") existing.parentState = "deleted";
        else if (itemState === "archived" && existing.parentState === "live") {
          existing.parentState = "archived";
        }
      } else {
        map.set(key, {
          key,
          conversationId: s.conversationId ?? null,
          title:
            s.conversationTitle?.trim() ||
            s.boardTitle?.trim() ||
            (s.conversationId ? `AGY ${s.conversationId.slice(0, 8)}` : "AGY Conversation"),
          isCurrentBoard,
          parentState: itemState,
          latestUpdatedAt: s.updatedAt,
          items: [s],
        });
      }
    }
    const groups = Array.from(map.values());
    groups.sort((a, b) => {
      if (a.isCurrentBoard !== b.isCurrentBoard) return a.isCurrentBoard ? -1 : 1;
      return b.latestUpdatedAt - a.latestUpdatedAt;
    });
    return groups;
  }, [engineTab, filteredSessions, currentBoundConversationId]);

  const liveNativeGroups = useMemo(
    () => nativeGroups.filter((g) => g.parentState === "live"),
    [nativeGroups],
  );
  const pastNativeGroups = useMemo(
    () => nativeGroups.filter((g) => g.parentState !== "live"),
    [nativeGroups],
  );

  const orderedVisibleSessions = useMemo(() => {
    if (engineTab === "native") {
      if (showClearedNative) {
        return clearedNativeSessions.filter((s) => !s.filePath.startsWith("native-group://"));
      }
      const includePast =
        query.trim().length > 0 || pastOpen || liveNativeGroups.length === 0;
      const groups = includePast
        ? [...liveNativeGroups, ...pastNativeGroups]
        : liveNativeGroups;
      return groups.flatMap((g) => g.items);
    }
    return [...pastPiSessions, ...mountedPiSessions];
  }, [
    engineTab,
    showClearedNative,
    clearedNativeSessions,
    query,
    pastOpen,
    liveNativeGroups,
    pastNativeGroups,
    pastPiSessions,
    mountedPiSessions,
  ]);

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
      if (orderedVisibleSessions.length === 0) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const curIdx = selectedPath
          ? orderedVisibleSessions.findIndex((s) => s.filePath === selectedPath)
          : -1;
        const nextIdx =
          e.key === "ArrowDown"
            ? curIdx < 0
              ? 0
              : (curIdx + 1) % orderedVisibleSessions.length
            : curIdx < 0
              ? orderedVisibleSessions.length - 1
              : (curIdx - 1 + orderedVisibleSessions.length) % orderedVisibleSessions.length;
        const target = orderedVisibleSessions[nextIdx];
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
      } else if (e.key === "Enter" && selectedPath) {
        if (!isWide) {
          e.preventDefault();
          onSelectPreview(selectedPath);
        } else {
          const chosen = orderedVisibleSessions.find((s) => s.filePath === selectedPath);
          if (chosen && chosen.boardId && chosen.nodeId && onJumpToNode) {
            e.preventDefault();
            onJumpToNode(chosen.boardId, chosen.nodeId);
            onClose();
          }
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, isWide, onClose, selectedPath, confirmDeletePath, orderedVisibleSessions, onSelectPreview, onJumpToNode]);

  useEffect(() => {
    if (!open || !isWide) return;
    if (selectedPath && orderedVisibleSessions.some((s) => s.filePath === selectedPath)) {
      return;
    }
    if (orderedVisibleSessions.length > 0) {
      const first = orderedVisibleSessions[0].filePath;
      setSelectedPath(first);
      onSelectPreview(first);
    } else if (selectedPath) {
      setSelectedPath(null);
    }
  }, [open, isWide, orderedVisibleSessions, selectedPath, onSelectPreview]);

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

  const renderSessionCard = (session: HistorySessionMeta) => {
    const isConfirming = confirmDeletePath === session.filePath;
    const isDeleting = deletingPath === session.filePath;
    const isSelected = selectedPath === session.filePath;
    const snippet = cleanMarkdownSnippet(session.preview);
    const isMounted = Boolean(session.boardId && session.nodeId);
    const isNativeRow = session.engine === "agy_native";
    const isArchivedNative = isNativeRow && Boolean(session.archived);
    const effectiveStatus = resolveEffectiveStatus(session);
    const isLiveRunning =
      !isArchivedNative &&
      session.liveStatus != null &&
      isActiveStatus(session.liveStatus);
    const showStatusLed =
      !isArchivedNative &&
      (isLiveRunning || effectiveStatus === "error" || effectiveStatus === "aborted");
    const metaParts: string[] = [];
    if (isNativeRow) {
      const info = formatNativeModelMeta(session.model, session.subagentType);
      if (!info.isFallback && info.model) {
        metaParts.push(info.thinking ? `${info.model} · ${info.thinking}` : info.model);
      }
      metaParts.push(
        `${session.messageCount} ${session.messageCount === 1 ? "msg" : "msgs"}`,
      );
    } else {
      metaParts.push(shortModel(session.model));
      metaParts.push(
        session.messageCount === 0
          ? "Ready"
          : `${session.messageCount} ${session.messageCount === 1 ? "msg" : "msgs"}`,
      );
      if (session.cwd) {
        metaParts.push(compactCwd(session.cwd));
      }
    }

    return (
      <div
        key={session.filePath}
        data-session-path={session.filePath}
        class={`hs-session-card${isNativeRow ? " is-native-row" : ""}${isSelected ? " is-selected" : ""}${effectiveStatus === "error" && !isArchivedNative ? " is-err-card" : effectiveStatus === "aborted" && !isArchivedNative ? " is-abort-card" : ""}${isConfirming ? " is-confirming" : ""}${isConfirming && isLiveRunning ? " is-confirm-running" : ""}`}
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
                  <AntigravityHubIcon size={14} />
                </span>
              ) : renderBrandIcon ? (
                <span class="hs-brand-icon">
                  {renderBrandIcon(session.brand, 15)}
                </span>
              ) : null}
              <span class="hs-session-title">
                {session.title || session.sessionId.slice(0, 8)}
              </span>
              {isNativeRow && session.subagentType ? (
                <span class="hs-native-tag">{session.subagentType}</span>
              ) : null}
              {isArchivedNative ? (
                <span class="hs-archived-tag" title="Hidden from board">Hidden</span>
              ) : null}
              {showStatusLed && effectiveStatus ? (
                <StatusLed
                  status={effectiveStatus}
                  activityKind={session.liveActivityKind}
                  isNative={isNativeRow}
                  size="sm"
                />
              ) : null}
              {!isNativeRow && isMounted && session.boardTitle ? (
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

          <div class="hs-session-meta" title={!isNativeRow ? session.cwd || undefined : undefined}>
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

        <div
          class={`hs-row-action-overlay${isConfirming ? " is-confirming" : ""}`}
          onClick={(e) => e.stopPropagation()}
        >
          {isConfirming && onDeleteSession ? (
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
          ) : isNativeRow ? (
            <div class="hs-row-quick-btns">
              {isArchivedNative && onRestoreNative && session.conversationId && session.nodeId ? (
                <button
                  type="button"
                  class="hs-row-act-btn"
                  title="Restore to board"
                  aria-label={`Restore ${session.title}`}
                  onClick={() => onRestoreNative(session.conversationId!, session.nodeId!)}
                >
                  <ResumeIcon size={13} />
                </button>
              ) : null}
              <button
                type="button"
                class="hs-row-act-btn"
                title="Fork conclusion to a Pi node"
                aria-label={`Fork ${session.title} to Pi`}
                onClick={() => onPull(session.filePath, "fork")}
              >
                <ForkIcon size={13} />
              </button>
              {onClearNativeHistory && session.conversationId && session.nodeId ? (
                <button
                  type="button"
                  class="hs-row-act-btn is-hide"
                  title="Hide from history (keeps local snapshot)"
                  aria-label={`Hide ${session.title} from history`}
                  onClick={() =>
                    onClearNativeHistory({
                      conversationId: session.conversationId!,
                      nodeId: session.nodeId!,
                    })
                  }
                >
                  <CloseIcon size={12} />
                </button>
              ) : null}
            </div>
          ) : (
            <div class="hs-row-quick-btns">
              <button
                type="button"
                class="hs-row-act-btn"
                title={
                  isMounted
                    ? `Jump to ${session.boardTitle || "board"}`
                    : "Resume session"
                }
                aria-label={`Resume ${session.title}`}
                onClick={() => {
                  if (isMounted && onJumpToNode) {
                    onJumpToNode(session.boardId!, session.nodeId!);
                  } else {
                    onPull(session.filePath, "adopt");
                  }
                }}
              >
                <ResumeIcon size={13} />
              </button>
              <button
                type="button"
                class="hs-row-act-btn"
                title="Fork into a new session"
                aria-label={`Fork ${session.title}`}
                onClick={() => onPull(session.filePath, "fork")}
              >
                <ForkIcon size={13} />
              </button>
              {onDeleteSession ? (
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
                  <TrashIcon size={13} />
                </button>
              ) : null}
            </div>
          )}
        </div>
      </div>
    );
  };

  const crossTabHint =
    otherTabMatches > 0 ? (
      <button
        type="button"
        class="hs-cross-tab-hint"
        onClick={() => setEngineTab(engineTab === "pi" ? "native" : "pi")}
      >
        <span>
          Also {otherTabMatches} {otherTabMatches === 1 ? "match" : "matches"} in{" "}
          {engineTab === "pi" ? "Native" : "Pi"}
        </span>
        <span aria-hidden="true">→</span>
      </button>
    ) : null;

  const renderNativeGroupCard = (
    group: (typeof nativeGroups)[number],
    idx: number,
    defaultFirstOpen: boolean,
  ) => {
    const isSearching = query.trim().length > 0;
    const defaultOpen =
      isSearching ||
      group.isCurrentBoard ||
      (defaultFirstOpen &&
        (liveNativeGroups.length === 1 ||
          (idx === 0 && !liveNativeGroups.some((g) => g.isCurrentBoard))));
    const isOpen = isSearching
      ? true
      : expandedGroups[group.key] !== undefined
        ? expandedGroups[group.key]
        : defaultOpen;
    return (
      <div key={group.key} class="hs-native-group">
        <div class="hs-native-group-head">
          <button
            type="button"
            class="hs-native-group-toggle"
            aria-expanded={isOpen}
            onClick={() =>
              setExpandedGroups((prev) => ({
                ...prev,
                [group.key]: !isOpen,
              }))
            }
          >
            <ChevronIcon
              size={11}
              direction="down"
              className={`hs-native-group-chev pi-chevron-rot${isOpen ? " is-open" : ""}`}
            />
            <AntigravityHubIcon size={12} />
            <span class="hs-native-group-title">{group.title}</span>
            {group.parentState === "deleted" ? (
              <span
                class="hs-parent-state-tag is-deleted"
                title="Parent conversation was deleted"
              >
                Deleted
              </span>
            ) : group.parentState === "archived" ? (
              <span
                class="hs-parent-state-tag is-archived"
                title="Parent conversation is archived"
              >
                Archived
              </span>
            ) : null}
            {group.isCurrentBoard ? (
              <span class="hs-native-group-cur">Current</span>
            ) : null}
            <span class="hs-section-count">{group.items.length}</span>
            <span class="hs-native-group-time">
              {formatRelativeTime(group.latestUpdatedAt)}
            </span>
          </button>
          {onClearNativeHistory && group.conversationId ? (
            <button
              type="button"
              class="hs-native-group-clear"
              title="Clear from history (keeps local snapshot)"
              aria-label={`Clear ${group.title} from history`}
              onClick={(e) => {
                e.stopPropagation();
                onClearNativeHistory({ conversationId: group.conversationId! });
              }}
            >
              <CloseIcon size={12} />
            </button>
          ) : null}
        </div>
        <SmoothCollapse open={isOpen}>
          <div class="hs-native-group-body">
            {group.items.map(renderSessionCard)}
          </div>
        </SmoothCollapse>
      </div>
    );
  };

  const listPane = (
    <div
      ref={listRef}
      key={`hs-list-${engineTab}-${showClearedNative ? "cleared" : "main"}`}
      class={`hs-list hs-pane-enter${isWide ? " is-wide" : ""}`}
      role="listbox"
      aria-label={
        engineTab === "pi"
          ? "Pi sessions"
          : showClearedNative
            ? "Cleared native history"
            : "Native subagents"
      }
    >
      {showClearedNative && engineTab === "native" ? (
        <div class="hs-cleared-wrap">
          <div class="hs-cleared-bar">
            <span class="hs-cleared-note">Cleared from view · local snapshots kept</span>
            {onRestoreNativeHistory && clearedNativeSessions.length > 1 ? (
              <button
                type="button"
                class="hs-text-act-btn"
                onClick={() => onRestoreNativeHistory({})}
              >
                Restore all
              </button>
            ) : null}
          </div>
          {clearedNativeSessions.map((item) => {
            const isGroupStub = item.filePath.startsWith("native-group://");
            const isSelected = !isGroupStub && selectedPath === item.filePath;
            return (
              <div
                key={item.filePath}
                class={`hs-cleared-card${isSelected ? " is-selected" : ""}`}
              >
                <button
                  type="button"
                  class="hs-cleared-main"
                  disabled={isGroupStub}
                  onClick={() => {
                    if (!isGroupStub) handleOpenPreview(item.filePath);
                  }}
                >
                  <div class="hs-session-top">
                    <div class="hs-session-brand">
                      <span class="hs-brand-icon">
                        <AntigravityHubIcon size={13} />
                      </span>
                      <span class="hs-session-title">
                        {item.title || item.sessionId.slice(0, 8)}
                      </span>
                      {item.conversationState === "deleted" ? (
                        <span class="hs-parent-state-tag is-deleted">Deleted</span>
                      ) : item.conversationState === "archived" ? (
                        <span class="hs-parent-state-tag is-archived">Archived</span>
                      ) : null}
                      {!isGroupStub && item.subagentType ? (
                        <span class="hs-native-tag">{item.subagentType}</span>
                      ) : null}
                    </div>
                    <span class="hs-session-time">
                      {formatRelativeTime(item.updatedAt)}
                    </span>
                  </div>
                  <div class="hs-session-meta">
                    {isGroupStub
                      ? `${item.messageCount} ${item.messageCount === 1 ? "subagent" : "subagents"}${item.cwd ? ` · ${compactCwd(item.cwd)}` : ""}`
                      : `${item.conversationTitle || "Native"}${item.cwd ? ` · ${compactCwd(item.cwd)}` : ""}`}
                  </div>
                </button>
                {onRestoreNativeHistory && item.conversationId ? (
                  <button
                    type="button"
                    class="hs-restore-btn"
                    onClick={() =>
                      onRestoreNativeHistory(
                        isGroupStub
                          ? { conversationId: item.conversationId! }
                          : {
                              conversationId: item.conversationId!,
                              nodeId: item.nodeId || undefined,
                            },
                      )
                    }
                  >
                    Restore
                  </button>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : loading && filteredSessions.length === 0 ? (
        <div class="hs-empty">Loading local sessions…</div>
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
          ) : scopeMode === "current" && sessions.length > 0 ? (
            <>
              No {engineTab === "pi" ? "Pi" : "Native"} sessions in current workspace.{" "}
              <button
                type="button"
                class="hs-link-btn"
                onClick={() => setScopeMode("all")}
              >
                Show All
              </button>
            </>
          ) : (
            `No ${engineTab === "pi" ? "Pi sessions" : "Native subagents"} found.`
          )}
          {crossTabHint}
        </div>
      ) : engineTab === "pi" ? (
        <>
          {pastPiSessions.length > 0 ? (
            <div class="hs-section">
              {mountedPiSessions.length > 0 ? (
                <div class="hs-section-head">
                  <span>Past Sessions</span>
                  <span class="hs-section-count">{pastPiSessions.length}</span>
                </div>
              ) : null}
              {pastPiSessions.map(renderSessionCard)}
            </div>
          ) : null}
          {mountedPiSessions.length > 0 ? (
            <div class="hs-section">
              <div class="hs-section-head is-subtle">
                <span>On Board</span>
                <span class="hs-section-count">{mountedPiSessions.length}</span>
              </div>
              {mountedPiSessions.map(renderSessionCard)}
            </div>
          ) : null}
          {crossTabHint}
        </>
      ) : (
        <>
          {liveNativeGroups.map((group, idx) =>
            renderNativeGroupCard(group, idx, true),
          )}
          {pastNativeGroups.length > 0 ? (() => {
            const isSearching = query.trim().length > 0;
            const isPastExpanded =
              isSearching || pastOpen || liveNativeGroups.length === 0;
            const pastConvIds = pastNativeGroups
              .map((g) => g.conversationId)
              .filter((id): id is string => Boolean(id));
            return (
              <div class="hs-past-section">
                <div class="hs-past-head">
                  <button
                    type="button"
                    class="hs-past-toggle"
                    aria-expanded={isPastExpanded}
                    onClick={() => setPastOpen((v) => !v)}
                  >
                    <ChevronIcon
                      size={11}
                      direction="down"
                      className={`hs-native-group-chev pi-chevron-rot${isPastExpanded ? " is-open" : ""}`}
                    />
                    <span>Past</span>
                    <span class="hs-section-count">{pastNativeGroups.length}</span>
                  </button>
                  {onClearNativeHistory && pastConvIds.length > 0 ? (
                    <button
                      type="button"
                      class="hs-past-clear-btn"
                      title="Clear archived and deleted groups from history (keeps local snapshots)"
                      onClick={(e) => {
                        e.stopPropagation();
                        onClearNativeHistory({ conversationIds: pastConvIds });
                      }}
                    >
                      Clear
                    </button>
                  ) : null}
                </div>
                <SmoothCollapse open={isPastExpanded}>
                  <div class="hs-past-body">
                    {pastNativeGroups.map((group, idx) =>
                      renderNativeGroupCard(group, idx, false),
                    )}
                  </div>
                </SmoothCollapse>
              </div>
            );
          })() : null}
          {crossTabHint}
        </>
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
                  selectedMeta?.historyHidden ? (
                    onRestoreNativeHistory && selectedMeta.conversationId && selectedMeta.nodeId ? (
                      <button
                        type="button"
                        class="hs-restore-btn"
                        onClick={() =>
                          onRestoreNativeHistory({
                            conversationId: selectedMeta.conversationId!,
                            nodeId: selectedMeta.nodeId!,
                          })
                        }
                      >
                        Restore
                      </button>
                    ) : null
                  ) : (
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
                      {onClearNativeHistory && selectedMeta?.conversationId && selectedMeta?.nodeId ? (
                        <button
                          type="button"
                          class="hs-preview-act-btn is-hide"
                          title="Hide from history (keeps local snapshot)"
                          aria-label="Hide native subagent from history"
                          onClick={() =>
                            onClearNativeHistory({
                              conversationId: selectedMeta.conversationId!,
                              nodeId: selectedMeta.nodeId!,
                            })
                          }
                        >
                          <CloseIcon size={14} />
                        </button>
                      ) : null}
                    </>
                  )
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
        <div
          key={preview.meta.filePath}
          class="hs-preview-content hs-pane-enter"
          onClick={handlePreviewClick}
        >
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
                  ? (() => {
                      const info = formatNativeModelMeta(
                        preview.meta.model,
                        preview.meta.subagentType,
                      );
                      if (!info.isFallback && info.model) {
                        return info.thinking ? `${info.model} · ${info.thinking}` : info.model;
                      }
                      return preview.meta.subagentType || "AGY Native";
                    })()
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

          <div class="hs-preview-scroll">
            {preview.items.length === 0 ? (
              <div class="hs-preview-empty">This session has no messages yet.</div>
            ) : (
              <div class="hs-preview-list">
                {(() => {
                  const previewOrigin: PromptOriginKind =
                    preview.meta.engine === "agy_native" || preview.meta.conversationId
                      ? "agy"
                      : "prompt";
                  const out: ComponentChildren[] = [];
                  let i = 0;
                  while (i < preview.items.length) {
                    const it = preview.items[i];
                    const allExplore =
                      it.role === "assistant" &&
                      !it.errorMessage &&
                      it.blocks.length > 0 &&
                      it.blocks.every(isPreviewExploreBlock);
                    if (allExplore) {
                      const collected: TimelineBlock[] = [];
                      while (i < preview.items.length) {
                        const c = preview.items[i];
                        if (
                          c.role === "assistant" &&
                          !c.errorMessage &&
                          c.blocks.length > 0 &&
                          c.blocks.every(isPreviewExploreBlock)
                        ) {
                          collected.push(...c.blocks);
                          i += 1;
                        } else {
                          break;
                        }
                      }
                      if (collected.length === 1 && collected[0].type === "thinking") {
                        out.push(renderPreviewBlock(collected[0], i, preview.meta.cwd || workspaceCwd));
                      } else {
                        out.push(
                          <PreviewExploreGroup
                            key={`pexp-${i}`}
                            blocks={collected}
                            cwd={preview.meta.cwd || workspaceCwd}
                          />,
                        );
                      }
                    } else {
                      out.push(
                        <PreviewItem
                          key={it.id}
                          item={it}
                          cwd={preview.meta.cwd || workspaceCwd}
                          promptOrigin={previewOrigin}
                          onTriggerLogin={onTriggerLogin}
                        />,
                      );
                      i += 1;
                    }
                  }
                  return out;
                })()}
                {preview.truncated && (
                  <div class="hs-preview-notice">
                    Showing most recent turns. Fork or Resume to load full history.
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      ) : (
        <div class="hs-preview-empty">
          {selectedMeta
            ? "Preview unavailable for this session file."
            : showClearedNative && engineTab === "native"
              ? "Cleared from view · click Restore to return a group or subagent."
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
              {loading
                ? "Scanning…"
                : showClearedNative
                  ? `${clearedNativeSessions.length}`
                  : `${filteredSessions.length}`}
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
                <div
                  class="hs-filter-tabs"
                  role="tablist"
                  aria-label="Session engine filter"
                  style={{ "--hs-tab-idx": engineTab === "pi" ? "0" : "1" } as Record<string, string>}
                >
                  <span class="hs-filter-tab-indicator" aria-hidden="true" />
                  <button
                    type="button"
                    role="tab"
                    aria-selected={engineTab === "pi"}
                    class={`hs-filter-tab${engineTab === "pi" ? " is-active" : ""}`}
                    onClick={() => setEngineTab("pi")}
                  >
                    <span>Pi</span>
                    <span class="hs-tab-count">{piScopeSessions.length}</span>
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={engineTab === "native"}
                    class={`hs-filter-tab is-secondary${engineTab === "native" ? " is-active" : ""}`}
                    onClick={() => setEngineTab("native")}
                  >
                    <span>Native</span>
                    <span class="hs-tab-count">{nativeScopeSessions.length}</span>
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

              <div class="hs-toolbar-right">
                {engineTab === "native" && clearedNativeSessions.length > 0 && !query.trim() ? (
                  <button
                    type="button"
                    class={`hs-cleared-toggle${showClearedNative ? " is-active" : ""}`}
                    aria-pressed={showClearedNative}
                    onClick={() => setShowClearedNative((v) => !v)}
                    title={
                      showClearedNative
                        ? "Back to native history"
                        : "View cleared native history"
                    }
                  >
                    Cleared {clearedNativeSessions.length}
                  </button>
                ) : null}
                <div class="hs-scope-wrap" ref={scopeWrapRef}>
                  <button
                    type="button"
                    class={`hs-scope-btn${scopeMode === "current" ? " is-current" : ""}`}
                    aria-haspopup="menu"
                    aria-expanded={scopeMenuOpen}
                    title={
                      workspaceCwd
                        ? scopeMode === "current"
                          ? `Current workspace: ${workspaceCwd}`
                          : `All workspaces (prioritizing ${workspaceCwd})`
                        : "All workspaces"
                    }
                    onClick={() => setScopeMenuOpen((v) => !v)}
                  >
                    <span>{scopeMode === "current" ? "Current" : "All"}</span>
                    <ChevronIcon size={10} direction="down" />
                  </button>
                  {scopeMenuOpen ? (
                    <div class="hs-scope-menu" role="menu">
                      <button
                        type="button"
                        role="menuitemradio"
                        aria-checked={scopeMode === "all"}
                        class={`hs-scope-item${scopeMode === "all" ? " is-active" : ""}`}
                        onClick={() => {
                          setScopeMode("all");
                          setScopeMenuOpen(false);
                        }}
                      >
                        <span class="hs-scope-item-title">All</span>
                        <span class="hs-scope-item-sub">Current workspace first</span>
                      </button>
                      <button
                        type="button"
                        role="menuitemradio"
                        aria-checked={scopeMode === "current"}
                        disabled={!workspaceCwd}
                        class={`hs-scope-item${scopeMode === "current" ? " is-active" : ""}`}
                        onClick={() => {
                          setScopeMode("current");
                          setScopeMenuOpen(false);
                        }}
                      >
                        <span class="hs-scope-item-title">Current</span>
                        <span class="hs-scope-item-sub">Current workspace only</span>
                      </button>
                    </div>
                  ) : null}
                </div>
                <span class="hs-count">⌘K</span>
              </div>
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
