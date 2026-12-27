import type { ReadonlySignal } from "@preact/signals";
import type { ComponentChildren } from "preact";
import { useCallback, useEffect, useRef, useState } from "preact/hooks";
import type {
  AgentNodeSummary,
  BoardListEntry,
  NodeDetailStream,
  NodeStatus,
  ProviderBrand,
  TimelineBlock,
  TimelineItem,
} from "../types";
import {
  BackIcon,
  BeamToAgyIcon,
  CheckIcon,
  ChevronIcon,
  CopyIcon,
  ForkIcon,
  PlusIcon,
  StatusLed,
  TrashIcon,
  WorktreeBranchIcon,
} from "../icons";
import { recentlyBeamedIds } from "../store/board";
import { DiffView } from "./DiffView";
import { MarkdownBlock } from "./MarkdownBlock";

export interface DetailViewProps {
  nodeSignal: ReadonlySignal<AgentNodeSummary | null>;
  streamSignal: ReadonlySignal<NodeDetailStream | null>;
  siblings: AgentNodeSummary[];
  loading: boolean;
  hideSiblings?: boolean;
  onBack: () => void;
  onSelectNode: (nodeId: string) => void;
  onBeamToAgy: (nodeId: string) => void;
  onAbort: (nodeId: string) => void;
  onDelete: (nodeId: string) => void;
  onRename: (nodeId: string, newHandle: string) => void;
  onForkNode?: (nodeId: string, targetBoardId?: string) => void;
  boards?: BoardListEntry[];
  currentBoardId?: string;
  onOpenFile: (fileRef: string) => void;
  onOpenExternal: (url: string) => void;
  onNotify?: (level: "info" | "warning" | "error", msg: string) => void;
  renderBrandIcon?: (brand: ProviderBrand, size?: number) => ComponentChildren;
  renderBeamIcon?: (size?: number) => ComponentChildren;
}

type ToolCallBlock = Extract<TimelineBlock, { type: "tool_call" }>;

type BlockRun =
  | { kind: "single"; block: TimelineBlock; index: number }
  | { kind: "tool_group"; tools: Array<{ block: ToolCallBlock; index: number }> };

const copyResetTimers = new WeakMap<HTMLElement, number>();

function isActiveStatus(status: NodeStatus): boolean {
  return status === "spawning" || status === "running" || status === "compacting";
}

function shortModelLabel(model: string | null | undefined): string {
  if (!model) return "default";
  const slash = model.lastIndexOf("/");
  return slash >= 0 ? model.slice(slash + 1) : model;
}

function formatDuration(ms: number | null | undefined): string | null {
  if (ms == null || ms < 0) return null;
  if (ms < 1000) return `${Math.round(ms)}ms`;
  return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)}s`;
}

function formatTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

function formatTimestamp(ts: number): string {
  if (!ts) return "";
  try {
    return new Date(ts).toLocaleTimeString(undefined, {
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
  } catch {
    return "";
  }
}

function summarizeToolArgs(toolName: string, args: unknown, filePath?: string | null): string {
  if (filePath) return filePath;
  if (!args || typeof args !== "object") {
    return typeof args === "string" ? args.slice(0, 100) : "";
  }
  const obj = args as Record<string, unknown>;
  const priorityKeys = [
    "path",
    "file_path",
    "filePath",
    "command",
    "cmd",
    "pattern",
    "query",
    "target",
    "url",
    "glob",
  ];
  for (const key of priorityKeys) {
    const val = obj[key];
    if (typeof val === "string" && val.trim().length > 0) {
      return val.trim().length > 100 ? `${val.trim().slice(0, 100)}…` : val.trim();
    }
  }
  if (toolName.toLowerCase().includes("peer") && typeof obj.message === "string") {
    return obj.message.slice(0, 90);
  }
  const keys = Object.keys(obj);
  if (keys.length === 0) return "";
  return keys.slice(0, 3).join(", ");
}

function formatJsonPretty(value: unknown): string {
  if (value == null) return "";
  if (typeof value === "string") return value;
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

function groupTimelineBlocks(blocks: TimelineBlock[]): BlockRun[] {
  const runs: BlockRun[] = [];
  let i = 0;
  while (i < blocks.length) {
    const cur = blocks[i];
    if (cur.type === "tool_call") {
      const tools: Array<{ block: ToolCallBlock; index: number }> = [];
      while (i < blocks.length) {
        const candidate = blocks[i];
        if (candidate.type !== "tool_call") break;
        tools.push({ block: candidate, index: i });
        i++;
      }
      runs.push({ kind: "tool_group", tools });
    } else {
      runs.push({ kind: "single", block: cur, index: i });
      i++;
    }
  }
  return runs;
}

async function copyTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fallback to textarea copy below (common in sandboxed iframes)
    }
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "true");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    ta.style.pointerEvents = "none";
    ta.style.left = "-9999px";
    document.body.appendChild(ta);
    ta.select();
    ta.setSelectionRange(0, text.length);
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

const READONLY_SEARCH_TOOLS = new Set([
  "read",
  "grep",
  "find",
  "ls",
  "glob",
  "list",
  "search",
  "cat",
  "head",
  "tail",
  "rg",
  "fd",
]);

function isReadonlySearchTool(toolName: string): boolean {
  return READONLY_SEARCH_TOOLS.has(toolName.trim().toLowerCase());
}

function formatRelativeToolPath(
  raw: string,
  cwd: string,
): { dir: string; base: string } | null {
  const cleaned = raw.trim();
  if (!cleaned || cleaned.includes("\n")) return null;
  const normRaw = cleaned.replace(/\\/g, "/");
  const normCwd = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
  let rel = normRaw;
  if (normCwd && (normRaw === normCwd || normRaw.startsWith(`${normCwd}/`))) {
    rel = normRaw.slice(normCwd.length).replace(/^\/+/, "");
  }
  const slash = rel.lastIndexOf("/");
  if (slash < 0) {
    return { dir: "", base: rel };
  }
  return { dir: rel.slice(0, slash + 1), base: rel.slice(slash + 1) };
}

function formatBurstSummary(tools: Array<{ block: ToolCallBlock; index: number }>): string {
  const counts = new Map<string, number>();
  let totalMs = 0;
  for (const { block } of tools) {
    const k = block.toolName.trim().toLowerCase();
    counts.set(k, (counts.get(k) ?? 0) + 1);
    if (block.durationMs != null && block.durationMs > 0) {
      totalMs += block.durationMs;
    }
  }
  const dur = totalMs > 0 ? ` · ${formatDuration(totalMs)}` : "";
  if (counts.size === 1) {
    const [[name, count]] = Array.from(counts.entries());
    const label =
      name === "read"
        ? `Read ${count} files`
        : name === "grep" || name === "rg"
          ? `Searched ${count} times`
          : name === "find" || name === "glob" || name === "fd"
            ? `Found ${count} paths`
            : `${name} ×${count}`;
    return `${label}${dur}`;
  }
  const parts = Array.from(counts.entries())
    .sort((a, b) => b[1] - a[1])
    .slice(0, 3)
    .map(([k, v]) => `${v} ${k}`)
    .join(", ");
  return `Explored ${tools.length} steps (${parts})${dur}`;
}

type ToolSegment =
  | { kind: "single"; block: ToolCallBlock; index: number }
  | { kind: "burst"; tools: Array<{ block: ToolCallBlock; index: number }> };

function splitToolSegments(tools: Array<{ block: ToolCallBlock; index: number }>): ToolSegment[] {
  const out: ToolSegment[] = [];
  let i = 0;
  while (i < tools.length) {
    const entry = tools[i];
    const hasDiff = Boolean(
      entry.block.diff &&
        (entry.block.diff.unified ||
          entry.block.diff.before != null ||
          entry.block.diff.after != null),
    );
    const collapsible =
      isReadonlySearchTool(entry.block.toolName) &&
      entry.block.status !== "running" &&
      !entry.block.isError &&
      !hasDiff;
    if (!collapsible) {
      out.push({ kind: "single", ...entry });
      i += 1;
      continue;
    }
    let j = i;
    while (j < tools.length) {
      const cand = tools[j];
      const candDiff = Boolean(
        cand.block.diff &&
          (cand.block.diff.unified ||
            cand.block.diff.before != null ||
            cand.block.diff.after != null),
      );
      if (
        !isReadonlySearchTool(cand.block.toolName) ||
        cand.block.status === "running" ||
        cand.block.isError ||
        candDiff
      ) {
        break;
      }
      j += 1;
    }
    if (j - i >= 3) {
      out.push({ kind: "burst", tools: tools.slice(i, j) });
    } else {
      for (let k = i; k < j; k += 1) {
        out.push({ kind: "single", ...tools[k] });
      }
    }
    i = j;
  }
  return out;
}

function ToolBurstRow({
  tools,
  cwd,
  onOpenFile,
}: {
  tools: Array<{ block: ToolCallBlock; index: number }>;
  cwd: string;
  onOpenFile: (fileRef: string) => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div class={`dv-tool-burst${open ? " is-open" : ""}`}>
      <button
        type="button"
        class="dv-tool-burst-toggle"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        <span class="dv-tool-dot is-done" aria-hidden="true" />
        <span class="dv-tool-burst-label">{formatBurstSummary(tools)}</span>
        <span class="dv-tool-spacer" />
        <span class="dv-tool-chevron" aria-hidden="true">
          {open ? "▾" : "▸"}
        </span>
      </button>
      {open ? (
        <div class="dv-tool-burst-body">
          {tools.map(({ block, index }) => (
            <ToolCallCard
              key={block.toolCallId || `tc-${index}`}
              block={block}
              cwd={cwd}
              onOpenFile={onOpenFile}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}

const SEARCH_TOOLS = new Set(["grep", "rg", "search", "find", "glob", "fd"]);

interface ToolCallDisplay {
  query: string | null;
  pathParts: { dir: string; base: string } | null;
  fallback: string;
}

function describeToolCall(
  toolName: string,
  args: unknown,
  filePath: string | null | undefined,
  cwd: string,
): ToolCallDisplay {
  const lower = toolName.trim().toLowerCase();
  if (SEARCH_TOOLS.has(lower) && args && typeof args === "object") {
    const obj = args as Record<string, unknown>;
    const rawQuery = ["pattern", "query", "glob", "regex"]
      .map((k) => obj[k])
      .find((v): v is string => typeof v === "string" && v.trim().length > 0);
    const rawPath =
      filePath ||
      (["path", "file_path", "filePath", "directory", "dir"]
        .map((k) => obj[k])
        .find((v): v is string => typeof v === "string" && v.trim().length > 0) ??
        null);
    if (rawQuery) {
      const cleaned = rawQuery.trim().replace(/\s+/g, " ");
      const clipped = cleaned.length > 52 ? `${cleaned.slice(0, 52)}…` : cleaned;
      const shouldQuote =
        (lower === "grep" || lower === "rg" || lower === "search") &&
        !/^["'].*["']$/.test(clipped);
      const query = shouldQuote ? `"${clipped}"` : clipped;
      const pathParts = rawPath ? formatRelativeToolPath(rawPath, cwd) : null;
      return { query, pathParts, fallback: "" };
    }
  }

  const summary = summarizeToolArgs(toolName, args, filePath);
  const isPathLike =
    Boolean(filePath) || (summary.includes("/") && !summary.includes(" "));
  const pathParts = isPathLike ? formatRelativeToolPath(summary, cwd) : null;
  return {
    query: null,
    pathParts,
    fallback: pathParts ? "" : summary,
  };
}

function hasToolDiff(block: ToolCallBlock): boolean {
  return Boolean(
    block.diff &&
      (block.diff.unified ||
        block.diff.before != null ||
        block.diff.after != null),
  );
}

function isPureExplorationItem(item: TimelineItem): boolean {
  if (
    item.role !== "assistant" ||
    item.streaming ||
    item.errorMessage ||
    item.blocks.length === 0
  ) {
    return false;
  }
  return item.blocks.every((b) => {
    if (b.type === "thinking") return true;
    if (b.type === "tool_call") {
      return (
        isReadonlySearchTool(b.toolName) &&
        b.status !== "running" &&
        !b.isError &&
        !hasToolDiff(b)
      );
    }
    return false;
  });
}

type TimelineEntry =
  | { kind: "item"; item: TimelineItem; index: number }
  | { kind: "exploration_bundle"; id: string; items: TimelineItem[] };

function groupTimelineEntries(items: TimelineItem[]): TimelineEntry[] {
  const entries: TimelineEntry[] = [];
  let i = 0;
  while (i < items.length) {
    if (!isPureExplorationItem(items[i])) {
      entries.push({ kind: "item", item: items[i], index: i });
      i += 1;
      continue;
    }
    let j = i;
    while (j < items.length && isPureExplorationItem(items[j])) {
      j += 1;
    }
    const run = items.slice(i, j);
    const totalBlocks = run.reduce((acc, it) => acc + it.blocks.length, 0);
    const followedByAssistant = j < items.length && items[j].role === "assistant";
    if (run.length >= 2 || (totalBlocks >= 3 && followedByAssistant)) {
      entries.push({
        kind: "exploration_bundle",
        id: `exp-${run[0].id}`,
        items: run,
      });
    } else {
      for (let k = i; k < j; k += 1) {
        entries.push({ kind: "item", item: items[k], index: k });
      }
    }
    i = j;
  }
  return entries;
}

function formatExplorationSummary(items: TimelineItem[]): string {
  let thoughts = 0;
  let reads = 0;
  let searches = 0;
  let finds = 0;
  let otherTools = 0;
  let totalMs = 0;

  for (const item of items) {
    for (const block of item.blocks) {
      if (block.type === "thinking") {
        if (block.text.trim().length > 0) thoughts += 1;
      } else if (block.type === "tool_call") {
        const k = block.toolName.trim().toLowerCase();
        if (k === "read" || k === "cat" || k === "head" || k === "tail") reads += 1;
        else if (k === "grep" || k === "rg" || k === "search") searches += 1;
        else if (k === "find" || k === "glob" || k === "fd" || k === "ls" || k === "list") finds += 1;
        else otherTools += 1;
        if (block.durationMs != null && block.durationMs > 0) {
          totalMs += block.durationMs;
        }
      }
    }
  }

  const totalSteps = thoughts + reads + searches + finds + otherTools;
  const parts: string[] = [];
  if (thoughts > 0) parts.push(`${thoughts} ${thoughts === 1 ? "thought" : "thoughts"}`);
  if (reads > 0) parts.push(`${reads} ${reads === 1 ? "read" : "reads"}`);
  if (searches > 0) parts.push(`${searches} ${searches === 1 ? "search" : "searches"}`);
  if (finds > 0) parts.push(`${finds} ${finds === 1 ? "find" : "finds"}`);
  if (otherTools > 0) parts.push(`${otherTools} ${otherTools === 1 ? "step" : "steps"}`);
  const dur = totalMs > 0 ? ` · ${formatDuration(totalMs)}` : "";
  const detail = parts.length > 0 ? ` · ${parts.join(", ")}` : "";
  return `Explored ${totalSteps} ${totalSteps === 1 ? "step" : "steps"}${detail}${dur}`;
}

function ExplorationBundle({
  items,
  cwd,
  onOpenFile,
}: {
  items: TimelineItem[];
  cwd: string;
  onOpenFile: (fileRef: string) => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div class={`dv-work-bundle${open ? " is-open" : ""}`}>
      <button
        type="button"
        class="dv-work-bundle-toggle"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        <span class="dv-tool-chevron" aria-hidden="true">
          {open ? "▾" : "▸"}
        </span>
        <span class="dv-tool-dot is-done" aria-hidden="true" />
        <span class="dv-work-bundle-label">{formatExplorationSummary(items)}</span>
      </button>
      {open ? (
        <div class="dv-work-rail dv-work-bundle-body">
          {items.flatMap((item, itemIdx) =>
            item.blocks.map((block, bIdx) => {
              if (block.type === "thinking") {
                return (
                  <ThinkingCard
                    key={`${item.id}-thk-${itemIdx}-${bIdx}`}
                    text={block.text}
                    defaultCollapsed={true}
                    streaming={false}
                  />
                );
              }
              if (block.type === "tool_call") {
                return (
                  <ToolCallCard
                    key={block.toolCallId || `${item.id}-tc-${itemIdx}-${bIdx}`}
                    block={block}
                    cwd={cwd}
                    onOpenFile={onOpenFile}
                  />
                );
              }
              return null;
            }),
          )}
        </div>
      ) : null}
    </div>
  );
}

function ToolCallCard({
  block,
  cwd,
  onOpenFile,
}: {
  block: ToolCallBlock;
  cwd: string;
  onOpenFile: (fileRef: string) => void;
}) {
  const hasDiff = hasToolDiff(block);
  const [expanded, setExpanded] = useState(hasDiff || block.isError);
  const [showErrorArgs, setShowErrorArgs] = useState(false);
  const info = describeToolCall(block.toolName, block.args, block.filePath, cwd);
  const dur = formatDuration(block.durationMs);
  const statusClass = block.isError
    ? "is-error"
    : block.status === "running"
      ? "is-running"
      : "is-done";

  return (
    <div class={`dv-tool-card ${statusClass}`}>
      <div class="dv-tool-header">
        <button
          type="button"
          class="dv-tool-toggle"
          aria-expanded={expanded}
          onClick={() => setExpanded((prev) => !prev)}
        >
          <span class={`dv-tool-dot ${statusClass}`} aria-hidden="true" />
          <span class="dv-tool-name">{block.toolName}</span>
          {info.query ? (
            <>
              <span class={`dv-tool-query${block.status === "running" ? " dv-shimmer" : ""}`}>
                {info.query}
              </span>
              {info.pathParts ? (
                <>
                  <span class="dv-tool-path-sep" aria-hidden="true">·</span>
                  <span class="dv-tool-path">
                    {info.pathParts.dir ? (
                      <span class="dv-tool-path-dir">{info.pathParts.dir}</span>
                    ) : null}
                    <span class="dv-tool-path-base">{info.pathParts.base}</span>
                  </span>
                </>
              ) : null}
            </>
          ) : info.pathParts ? (
            <span class={`dv-tool-path${block.status === "running" ? " dv-shimmer" : ""}`}>
              {info.pathParts.dir ? (
                <span class="dv-tool-path-dir">{info.pathParts.dir}</span>
              ) : null}
              <span class="dv-tool-path-base">{info.pathParts.base}</span>
            </span>
          ) : info.fallback ? (
            <span class={`dv-tool-summary${block.status === "running" ? " dv-shimmer" : ""}`}>
              {info.fallback}
            </span>
          ) : null}
          <span class="dv-tool-spacer" />
          {dur && <span class="dv-tool-dur">{dur}</span>}
          <span class="dv-tool-chevron" aria-hidden="true">
            {expanded ? "▾" : "▸"}
          </span>
        </button>

        {block.filePath && (
          <button
            type="button"
            class="dv-tool-open-file"
            onClick={() => onOpenFile(block.filePath!)}
            title={`Open ${block.filePath}`}
          >
            Open
          </button>
        )}
      </div>

      {hasDiff && (
        <div class="dv-tool-diff-wrap">
          <DiffView
            diff={block.diff}
            filePath={block.filePath}
            onOpenFile={onOpenFile}
          />
        </div>
      )}

      {expanded && (
        <div class="dv-tool-details">
          {block.isError ? (
            <>
              {block.result != null && block.result.length > 0 && (
                <div class="dv-tool-section">
                  <div class="dv-tool-section-label">Error Output</div>
                  <pre class="dv-tool-pre is-error">{block.result}</pre>
                </div>
              )}
              {block.args != null && (
                <div class="dv-tool-section">
                  <button
                    type="button"
                    class="dv-tool-args-toggle"
                    aria-expanded={showErrorArgs}
                    onClick={() => setShowErrorArgs((v) => !v)}
                  >
                    <span>{showErrorArgs ? "▾" : "▸"}</span>
                    <span>Arguments</span>
                  </button>
                  {showErrorArgs ? (
                    <pre class="dv-tool-pre">{formatJsonPretty(block.args)}</pre>
                  ) : null}
                </div>
              )}
            </>
          ) : (
            <>
              {block.args != null && (
                <div class="dv-tool-section">
                  <div class="dv-tool-section-label">Arguments</div>
                  <pre class="dv-tool-pre">{formatJsonPretty(block.args)}</pre>
                </div>
              )}
              {block.result != null && block.result.length > 0 && (
                <div class="dv-tool-section">
                  <div class="dv-tool-section-label">Result</div>
                  <pre class="dv-tool-pre">{block.result}</pre>
                </div>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}

function ThinkingCard({
  text,
  defaultCollapsed,
  streaming,
}: {
  text: string;
  defaultCollapsed: boolean;
  streaming: boolean;
}) {
  const [open, setOpen] = useState(!defaultCollapsed);
  if (!streaming && text.trim().length === 0) {
    return null;
  }
  const lineCount = text.length > 0 ? text.split("\n").length : 0;

  return (
    <div class={`dv-thinking${open ? " is-open" : ""}${streaming ? " is-streaming" : ""}`}>
      <button
        type="button"
        class="dv-thinking-toggle"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        <span class="dv-thinking-chevron" aria-hidden="true">
          {open ? "▾" : "▸"}
        </span>
        <span class={`dv-thinking-label${streaming ? " dv-shimmer" : ""}`}>
          {streaming ? "Thinking…" : "Thought process"}
        </span>
        {text.length > 0 && (
          <span class="dv-thinking-meta">
            {lineCount > 1 ? `${lineCount} lines` : `${text.length} chars`}
          </span>
        )}
      </button>
      {open && text.length > 0 && <pre class="dv-thinking-body">{text}</pre>}
    </div>
  );
}

function BashCard({
  block,
}: {
  block: Extract<TimelineBlock, { type: "bash" }>;
}) {
  return (
    <div class={`dv-bash-card${block.isError ? " is-error" : ""}${block.running ? " is-running" : ""}`}>
      <div class="dv-bash-header">
        <code class="dv-bash-cmd">
          <span class="dv-bash-prompt">$</span> {block.command}
        </code>
        <div class="dv-bash-badges">
          {block.excludeFromContext && (
            <span class="dv-pill dv-pill-muted" title="Excluded from LLM context">
              no-ctx
            </span>
          )}
          {block.running ? (
            <span class="dv-pill dv-pill-running">running</span>
          ) : block.exitCode != null ? (
            <span
              class={`dv-pill ${block.exitCode === 0 ? "dv-pill-ok" : "dv-pill-error"}`}
            >
              exit {block.exitCode}
            </span>
          ) : null}
          {block.output.length > 0 && (
            <button
              type="button"
              class="code-copy-btn"
              data-code={block.output}
              title="Copy terminal output"
            >
              Copy
            </button>
          )}
        </div>
      </div>
      {block.output.length > 0 && (
        <pre class="dv-bash-output">{block.output}</pre>
      )}
    </div>
  );
}

function extractAssistantCopyText(item: TimelineItem): string {
  const parts: string[] = [];
  for (const b of item.blocks) {
    if (b.type === "text" && b.text.trim().length > 0) {
      parts.push(b.text.trim());
    }
  }
  return parts.join("\n\n");
}

function ChangedFilesBar({
  files,
  diffStat,
  onOpenFile,
}: {
  files: string[];
  diffStat: string | null | undefined;
  onOpenFile: (fileRef: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const cleanStat = diffStat?.trim() || "";
  if (files.length === 0 && !cleanStat) return null;

  const summary = cleanStat
    ? cleanStat.includes("\n")
      ? cleanStat.split("\n").filter(Boolean).pop()?.trim() || `${files.length} files`
      : cleanStat
    : `${files.length} ${files.length === 1 ? "file" : "files"}`;

  return (
    <div class={`dv-changed-bar${open ? " is-open" : ""}`}>
      <button
        type="button"
        class="dv-changed-toggle"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
        disabled={files.length === 0}
      >
        <span class="dv-changed-chevron" aria-hidden="true">
          {files.length > 0 ? (open ? "▾" : "▸") : "·"}
        </span>
        <span class="dv-changed-label">Changed files</span>
        <span class="dv-changed-stat">{summary}</span>
      </button>
      {open && files.length > 0 && (
        <div class="dv-touched-files">
          {files.map((file) => (
            <button
              key={file}
              type="button"
              class="dv-file-chip"
              onClick={() => onOpenFile(file)}
              title={`Open ${file} in side pane`}
            >
              {file}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

function UserPromptBody({ text, cwd }: { text: string; cwd: string }) {
  const lineCount = text.split("\n").length;
  const isLong = lineCount > 6 || text.length > 420;
  const [expanded, setExpanded] = useState(false);

  if (!isLong) {
    return <MarkdownBlock text={text} cwd={cwd} />;
  }

  return (
    <div class={`dv-user-prompt${expanded ? " is-expanded" : " is-clamped"}`}>
      <div class="dv-user-prompt-inner">
        <MarkdownBlock text={text} cwd={cwd} />
      </div>
      <button
        type="button"
        class="dv-user-prompt-toggle"
        aria-expanded={expanded}
        onClick={() => setExpanded((v) => !v)}
      >
        {expanded ? "Show less" : "Show more"}
      </button>
    </div>
  );
}

function TimelineItemView({
  item,
  cwd,
  isLastItem,
  onOpenFile,
  onNotify,
}: {
  item: TimelineItem;
  cwd: string;
  isLastItem: boolean;
  onOpenFile: (fileRef: string) => void;
  onNotify?: (level: "info" | "warning" | "error", msg: string) => void;
}) {
  const runs = groupTimelineBlocks(item.blocks);
  const [copied, setCopied] = useState(false);
  const showMetaHeader =
    item.role !== "user" && item.role !== "assistant";
  const assistantText =
    item.role === "assistant" ? extractAssistantCopyText(item) : "";
  const timeLabel = formatTimestamp(item.createdAt);
  const showAssistantFooter =
    item.role === "assistant" &&
    !item.streaming &&
    (assistantText.length > 0 || isLastItem || Boolean(item.errorMessage));

  const handleCopyReply = () => {
    if (!assistantText) return;
    void copyTextToClipboard(assistantText).then((ok) => {
      if (!ok) {
        onNotify?.("error", "Unable to copy response");
        return;
      }
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <article
      class={`dv-item dv-item-${item.role}${item.streaming ? " is-streaming" : ""}`}
      title={item.role === "user" && timeLabel ? timeLabel : undefined}
    >
      {showMetaHeader && (
        <div class="dv-item-meta">
          <span class="dv-item-role">
            {item.role === "peer"
              ? "Peer"
              : item.role === "bash"
                ? "Shell"
                : "System"}
          </span>
          {item.streaming && (
            <span class="dv-streaming-pill">streaming</span>
          )}
          <span class="dv-item-time">{timeLabel}</span>
        </div>
      )}

      <div class="dv-item-body">
        {(() => {
          const isWorkRun = (r: BlockRun): boolean =>
            r.kind === "tool_group" || r.block.type === "thinking";
          const hasProseText =
            item.role === "assistant" &&
            runs.some((r) => r.kind === "single" && r.block.type === "text");

          const renderRun = (run: BlockRun, rIdx: number) => {
            if (run.kind === "tool_group") {
              const segments = splitToolSegments(run.tools);
              return (
                <div key={`tg-${rIdx}`} class="dv-tool-group">
                  {segments.map((seg, sIdx) =>
                    seg.kind === "burst" ? (
                      <ToolBurstRow
                        key={
                          seg.tools[0]?.block.toolCallId
                            ? `burst-${seg.tools[0].block.toolCallId}`
                            : `burst-${rIdx}-${sIdx}`
                        }
                        tools={seg.tools}
                        cwd={cwd}
                        onOpenFile={onOpenFile}
                      />
                    ) : (
                      <ToolCallCard
                        key={seg.block.toolCallId || `tc-${seg.index}`}
                        block={seg.block}
                        cwd={cwd}
                        onOpenFile={onOpenFile}
                      />
                    ),
                  )}
                </div>
              );
            }

            const { block, index } = run;
            switch (block.type) {
              case "text":
                return item.role === "user" ? (
                  <UserPromptBody key={`txt-${index}`} text={block.text} cwd={cwd} />
                ) : (
                  <MarkdownBlock
                    key={`txt-${index}`}
                    text={block.text}
                    streaming={item.streaming}
                    cwd={cwd}
                  />
                );
              case "thinking":
                return (
                  <ThinkingCard
                    key={`thk-${index}`}
                    text={block.text}
                    defaultCollapsed={block.collapsed !== false}
                    streaming={item.streaming}
                  />
                );
              case "bash":
                return <BashCard key={`bash-${index}`} block={block} />;
              case "peer_message":
                return (
                  <div
                    key={`peer-${index}`}
                    class={`dv-peer-card is-${block.direction}`}
                  >
                    <div class="dv-peer-header">
                      <span class="dv-peer-dir">
                        {block.direction === "in" ? "← from" : "→ to"} @{block.peerHandle}
                      </span>
                      <span class="dv-pill dv-pill-muted">
                        hop {block.hopCount}
                      </span>
                    </div>
                    <MarkdownBlock
                      text={block.text}
                      streaming={item.streaming}
                      cwd={cwd}
                    />
                  </div>
                );
              case "compaction":
                return (
                  <div
                    key={`cmp-${index}`}
                    class={`dv-compaction${block.inProgress ? " is-running" : ""}`}
                  >
                    <div class="dv-compaction-header">
                      <span>
                        {block.inProgress
                          ? "Compacting conversation context…"
                          : "Context compacted"}
                      </span>
                      {block.tokensBefore != null && block.tokensAfter != null && (
                        <span class="dv-compaction-tokens">
                          {formatTokens(block.tokensBefore)} →{" "}
                          {formatTokens(block.tokensAfter)} tokens
                        </span>
                      )}
                    </div>
                    {block.summary && (
                      <details class="dv-compaction-details">
                        <summary>View summary</summary>
                        <MarkdownBlock text={block.summary} cwd={cwd} />
                      </details>
                    )}
                  </div>
                );
              case "system_notice":
                return (
                  <div
                    key={`sys-${index}`}
                    class={`dv-notice is-${block.level}`}
                  >
                    {block.text}
                  </div>
                );
              case "image":
                return (
                  <div key={`img-${index}`} class="dv-image-wrap">
                    <img
                      class="dv-image"
                      src={`data:${block.mimeType};base64,${block.data}`}
                      alt="Attached image"
                    />
                  </div>
                );
              case "tool_call":
                return null;
            }
          };

          if (item.role !== "assistant" || !hasProseText) {
            return runs.map((run, rIdx) => renderRun(run, rIdx));
          }

          // Wrap contiguous thinking + tool runs inside a delicate left guide rail so prose shines
          const nodes: ComponentChildren[] = [];
          let r = 0;
          while (r < runs.length) {
            if (isWorkRun(runs[r])) {
              const start = r;
              const railChildren: ComponentChildren[] = [];
              while (r < runs.length && isWorkRun(runs[r])) {
                railChildren.push(renderRun(runs[r], r));
                r += 1;
              }
              nodes.push(
                <div key={`rail-${start}`} class="dv-work-rail">
                  {railChildren}
                </div>,
              );
            } else {
              nodes.push(renderRun(runs[r], r));
              r += 1;
            }
          }
          return nodes;
        })()}

        {item.errorMessage && (
          <div class="dv-notice is-error">{item.errorMessage}</div>
        )}
      </div>

      {showAssistantFooter && (
        <div class="dv-assistant-footer">
          <span class="dv-assistant-meta">
            {shortModelLabel(item.model)}
            {item.usage && item.usage.total > 0
              ? ` · ${formatTokens(item.usage.total)} tok`
              : ""}
            {item.usage && item.usage.cacheRead > 0
              ? ` · ${formatTokens(item.usage.cacheRead)} cached`
              : ""}
          </span>
          {assistantText.length > 0 && (
            <button
              type="button"
              class={`dv-reply-copy-btn${copied ? " is-copied" : ""}`}
              onClick={handleCopyReply}
              title={copied ? "Copied" : "Copy response"}
              aria-label="Copy response"
            >
              {copied ? <CheckIcon size={13} /> : <CopyIcon size={13} />}
            </button>
          )}
        </div>
      )}

      {item.role !== "assistant" && !item.streaming && item.usage && item.usage.total > 0 && (
        <div class="dv-item-usage">
          <span>{formatTokens(item.usage.total)} tok</span>
          {item.usage.cacheRead > 0 && (
            <span>· {formatTokens(item.usage.cacheRead)} cached</span>
          )}
        </div>
      )}
    </article>
  );
}

interface DetailTimelineProps {
  node: AgentNodeSummary;
  streamSignal: ReadonlySignal<NodeDetailStream | null>;
  loading: boolean;
  onOpenFile: (fileRef: string) => void;
  onOpenExternal: (url: string) => void;
  onOpenModelPicker?: () => void;
  onNotify?: (level: "info" | "warning" | "error", msg: string) => void;
}

/**
 * Isolated signal boundary for high-frequency token streaming.
 * Subscribes to `streamSignal.value` directly so token deltas re-render ONLY
 * this timeline, never the header, sibling switcher, or other board cards.
 */
function DetailTimeline({
  node,
  streamSignal,
  loading,
  onOpenFile,
  onOpenExternal,
  onNotify,
}: DetailTimelineProps) {
  const stream = streamSignal.value;
  const timelineRef = useRef<HTMLDivElement>(null);
  const pinnedRef = useRef(true);

  // Reset stick-to-bottom when navigating to another node
  useEffect(() => {
    pinnedRef.current = true;
    const raf = requestAnimationFrame(() => {
      const el = timelineRef.current;
      if (el) {
        el.scrollTop = el.scrollHeight;
      }
    });
    return () => cancelAnimationFrame(raf);
  }, [node.nodeId]);

  const revision = stream?.revision ?? 0;
  const itemCount = stream?.items.length ?? 0;
  const queueLen =
    (stream?.queuedSteer.length ?? 0) + (stream?.queuedFollowUp.length ?? 0);

  // Auto-scroll smoothly when pinned to bottom
  useEffect(() => {
    if (!pinnedRef.current) return;
    const raf = requestAnimationFrame(() => {
      const el = timelineRef.current;
      if (el && pinnedRef.current) {
        el.scrollTop = el.scrollHeight;
      }
    });
    return () => cancelAnimationFrame(raf);
  }, [revision, itemCount, queueLen, node.status]);

  const handleScroll = useCallback(() => {
    const el = timelineRef.current;
    if (!el) return;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    pinnedRef.current = distanceFromBottom <= 48;
  }, []);

  const scrollToLatest = useCallback(() => {
    const el = timelineRef.current;
    if (!el) return;
    pinnedRef.current = true;
    el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
  }, []);

  const scrollToTop = useCallback(() => {
    const el = timelineRef.current;
    if (!el) return;
    pinnedRef.current = false;
    el.scrollTo({ top: 0, behavior: "smooth" });
  }, []);

  // ⌘↓ jumps to latest (re-enables auto-follow); ⌘↑ jumps to top
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (!e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
      const target = e.target as HTMLElement | null;
      if (target) {
        const tag = target.tagName;
        if (tag === "SELECT" || target.isContentEditable) return;
        if (
          (tag === "INPUT" || tag === "TEXTAREA") &&
          (target as HTMLInputElement | HTMLTextAreaElement).value.length > 0
        ) {
          return;
        }
      }
      e.preventDefault();
      if (e.key === "ArrowDown") {
        scrollToLatest();
      } else {
        scrollToTop();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [scrollToLatest, scrollToTop]);

  const executeDelegatedAction = useCallback(
    (targetEl: HTMLElement, event: Event): boolean => {
      // 1. Copy button on fenced code blocks & bash output
      const copyBtn = targetEl.closest<HTMLElement>(".code-copy-btn");
      if (copyBtn) {
        event.preventDefault();
        const codeText =
          copyBtn.dataset.code ??
          copyBtn
            .closest(".md-code-block")
            ?.querySelector("pre code")
            ?.textContent ??
          "";
        void copyTextToClipboard(codeText).then((ok) => {
          if (!ok) {
            onNotify?.("error", "Unable to copy to clipboard");
            return;
          }
          const existingTimer = copyResetTimers.get(copyBtn);
          if (existingTimer !== undefined) {
            window.clearTimeout(existingTimer);
          }
          copyBtn.classList.add("is-copied");
          copyBtn.textContent = "Copied";
          const timer = window.setTimeout(() => {
            copyBtn.classList.remove("is-copied");
            copyBtn.textContent = "Copy";
            copyResetTimers.delete(copyBtn);
          }, 1500);
          copyResetTimers.set(copyBtn, timer);
        });
        return true;
      }

      // 2. Wrap toggle button on fenced code blocks
      const wrapBtn = targetEl.closest<HTMLElement>(".code-wrap-btn");
      if (wrapBtn) {
        event.preventDefault();
        const block = wrapBtn.closest(".md-code-block");
        if (block) {
          const wrapped = block.classList.toggle("is-wrapped");
          wrapBtn.setAttribute("aria-pressed", String(wrapped));
        }
        return true;
      }

      // 3. Clickable workspace file references inside markdown
      const fileBtn = targetEl.closest<HTMLElement>(
        ".md-file-code[data-file-ref]",
      );
      if (fileBtn) {
        const ref = fileBtn.getAttribute("data-file-ref");
        if (ref) {
          event.preventDefault();
          onOpenFile(ref);
          return true;
        }
      }

      // 4. External links
      const extLink = targetEl.closest<HTMLAnchorElement>(
        "a[data-external-href]",
      );
      if (extLink) {
        const href = extLink.getAttribute("data-external-href");
        if (href) {
          event.preventDefault();
          onOpenExternal(href);
          return true;
        }
      }

      return false;
    },
    [onOpenFile, onOpenExternal, onNotify],
  );

  // Single root delegated click handler (Core Gate 10)
  const handleTimelineClick = useCallback(
    (e: MouseEvent) => {
      if (!(e.target instanceof HTMLElement)) return;
      executeDelegatedAction(e.target, e);
    },
    [executeDelegatedAction],
  );

  // Single root delegated keydown handler (Core Gate 10)
  const handleTimelineKeyDown = useCallback(
    (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key !== "Enter" && e.key !== " ") return;
      if (!(e.target instanceof HTMLElement)) return;
      // Native buttons already convert Enter/Space into click; handle anchors or non-button targets explicitly
      if (e.target.tagName === "BUTTON") return;
      executeDelegatedAction(e.target, e);
    },
    [executeDelegatedAction],
  );

  const items = stream?.items ?? [];
  const queuedSteer = stream?.queuedSteer ?? [];
  const queuedFollowUp = stream?.queuedFollowUp ?? [];

  return (
    <div class="dv-timeline-shell">
      <div
        ref={timelineRef}
        class="dv-timeline"
        onScroll={handleScroll}
        onClick={handleTimelineClick}
        onKeyDown={handleTimelineKeyDown}
      >
        {loading && items.length === 0 ? (
          <div class="dv-empty-state">
            <div class="dv-spinner" aria-hidden="true" />
            <span>Loading session timeline…</span>
          </div>
        ) : items.length === 0 ? (
          <div class="dv-empty-state">
            {node.taskBrief && (
              <div class="dv-empty-brief">{node.taskBrief}</div>
            )}
            <div class="dv-empty-sub">
              {isActiveStatus(node.status)
                ? node.activity.summary || "Starting subagent turn…"
                : node.status === "hibernated"
                  ? "Session is hibernated. Send a message below to wake it transparently."
                  : "Send a message below to start working with this session."}
            </div>
          </div>
        ) : (
          <div class="dv-timeline-list">
            {groupTimelineEntries(items).map((entry) =>
              entry.kind === "exploration_bundle" ? (
                <ExplorationBundle
                  key={entry.id}
                  items={entry.items}
                  cwd={node.cwd}
                  onOpenFile={onOpenFile}
                />
              ) : (
                <TimelineItemView
                  key={entry.item.id}
                  item={entry.item}
                  cwd={node.cwd}
                  isLastItem={entry.index === items.length - 1}
                  onOpenFile={onOpenFile}
                  onNotify={onNotify}
                />
              ),
            )}
          </div>
        )}

        {node.lastError && (
          <div class="dv-notice is-error dv-node-error">
            <strong>Error:</strong> {node.lastError}
          </div>
        )}

        <ChangedFilesBar
          files={node.touchedFiles}
          diffStat={node.diffStat}
          onOpenFile={onOpenFile}
        />

        {(queuedSteer.length > 0 || queuedFollowUp.length > 0) && (
          <div class="dv-queue-strip">
            {queuedSteer.map((msg, idx) => (
              <div key={`qs-${idx}`} class="dv-queue-chip is-steer">
                <span class="dv-queue-tag">Queued steer</span>
                <span class="dv-queue-text">{msg}</span>
              </div>
            ))}
            {queuedFollowUp.map((msg, idx) => (
              <div key={`qf-${idx}`} class="dv-queue-chip is-followup">
                <span class="dv-queue-tag">Queued follow-up</span>
                <span class="dv-queue-text">{msg}</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

export function DetailView({
  nodeSignal,
  streamSignal,
  siblings,
  loading,
  hideSiblings = false,
  onBack,
  onSelectNode,
  onBeamToAgy,
  onAbort: _onAbort,
  onDelete,
  onRename,
  onForkNode,
  boards = [],
  currentBoardId = "",
  onOpenFile,
  onOpenExternal,
  onNotify,
  renderBrandIcon,
  renderBeamIcon,
}: DetailViewProps) {
  const node = nodeSignal.value;
  const justBeamed = node ? Boolean(recentlyBeamedIds.value[node.nodeId]) : false;
  const [renaming, setRenaming] = useState(false);
  const [renameDraft, setRenameDraft] = useState("");
  const [sibDropdownOpen, setSibDropdownOpen] = useState(false);
  const [forkOpen, setForkOpen] = useState(false);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const siblingsRef = useRef<HTMLDivElement>(null);
  const sibDropdownRef = useRef<HTMLDivElement>(null);
  const forkRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setRenaming(false);
    setSibDropdownOpen(false);
    setForkOpen(false);
  }, [node?.nodeId]);

  useEffect(() => {
    if (!forkOpen) return;
    const onDown = (e: MouseEvent) => {
      if (forkRef.current && !forkRef.current.contains(e.target as Node)) {
        setForkOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [forkOpen]);

  useEffect(() => {
    if (renaming && renameInputRef.current) {
      renameInputRef.current.focus();
      renameInputRef.current.select();
    }
  }, [renaming]);

  // Smoothly keep active sibling pill centered in the horizontal strip
  useEffect(() => {
    const strip = siblingsRef.current;
    if (!strip || !node?.nodeId) return;
    const activePill = strip.querySelector<HTMLElement>(".dv-sib-pill.is-active");
    if (activePill) {
      activePill.scrollIntoView({
        inline: "center",
        block: "nearest",
        behavior: "smooth",
      });
    }
  }, [node?.nodeId, siblings.length]);

  useEffect(() => {
    if (!sibDropdownOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (sibDropdownRef.current && !sibDropdownRef.current.contains(e.target as Node)) {
        setSibDropdownOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setSibDropdownOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [sibDropdownOpen]);

  // Quick-switch siblings via Alt+ArrowUp / Alt+ArrowDown
  useEffect(() => {
    if (siblings.length <= 1 || !node?.nodeId) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229 || renaming) return;
      if (!e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
      if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
      const idx = siblings.findIndex((s) => s.nodeId === node.nodeId);
      if (idx < 0) return;
      e.preventDefault();
      const delta = e.key === "ArrowDown" ? 1 : -1;
      const next = siblings[(idx + delta + siblings.length) % siblings.length];
      if (next && next.nodeId !== node.nodeId) {
        onSelectNode(next.nodeId);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [siblings, node?.nodeId, renaming, onSelectNode]);

  if (!node) {
    return (
      <section class="dv-root">
        <header class="dv-header">
          <div class="dv-nav-row">
            <button
              type="button"
              class="dv-icon-btn dv-back-icon-btn"
              onClick={onBack}
              aria-label="Back to overview"
              title="Back to overview (Esc)"
            >
              <BackIcon size={16} />
            </button>
          </div>
        </header>
        <div class="dv-empty-state">
          <span>Session not found or was removed.</span>
        </div>
      </section>
    );
  }

  const startRename = () => {
    setRenameDraft(node.handle);
    setRenaming(true);
  };

  const commitRename = () => {
    const cleaned = renameDraft.trim().replace(/^@+/, "");
    setRenaming(false);
    if (cleaned.length > 0 && cleaned !== node.handle) {
      onRename(node.nodeId, cleaned);
    }
  };

  const modelBadge = node.thinking
    ? `${shortModelLabel(node.model)}:${node.thinking}`
    : shortModelLabel(node.model);

  const identityBadgesEl = (
    <div class="dv-identity">
      <span
        class="dv-badge dv-badge-model"
        title={node.model ?? "Default model"}
      >
        {modelBadge}
      </span>

      {node.role && (
        <span class={`dv-badge dv-badge-role is-${node.role}`}>
          {node.role === "worker" ? "Worker" : "Reviewer"}
        </span>
      )}

      <span class={`dv-badge dv-badge-mode is-${node.mode}`}>
        {node.mode === "readonly" ? "Read Only" : "Write"}
      </span>

      {node.worktree && (
        <button
          type="button"
          class="dv-badge dv-badge-worktree"
          title={`Isolated worktree: ${node.worktree.path} — click to copy git merge command`}
          onClick={() => {
            const cmd = `git merge --no-ff ${node.worktree!.branch}`;
            void copyTextToClipboard(cmd).then((ok) => {
              onNotify?.("info", ok ? `Copied: ${cmd}` : cmd);
            });
          }}
        >
          <WorktreeBranchIcon size={12} />
          <span>{node.worktree.branch}</span>
        </button>
      )}
    </div>
  );

  const actionsEl = (
    <div class="dv-actions">
      <button
        type="button"
        class={`dv-icon-btn dv-beam-btn${justBeamed ? " is-beamed" : ""}`}
        onClick={() => onBeamToAgy(node.nodeId)}
        title={
          justBeamed
            ? "Attached to Antigravity"
            : "Attach summary to Antigravity context (/ctx)"
        }
        aria-label="Attach summary to Antigravity"
      >
        {justBeamed ? (
          <CheckIcon size={16} />
        ) : renderBeamIcon ? (
          renderBeamIcon(16)
        ) : (
          <BeamToAgyIcon size={16} />
        )}
      </button>

      {onForkNode ? (() => {
        const otherBoards = boards.filter(
          (b) => b.boardId !== (currentBoardId || node.boardId),
        );
        return (
          <div class="move-pop-wrap" ref={forkRef}>
            <button
              type="button"
              class="dv-icon-btn"
              title="Fork conversation"
              aria-label={`Fork @${node.handle}`}
              aria-haspopup="menu"
              aria-expanded={forkOpen}
              onClick={() => setForkOpen((prev) => !prev)}
            >
              <ForkIcon size={15} />
            </button>
            {forkOpen ? (
              <div class="move-popover" role="menu">
                <button
                  type="button"
                  class="move-pop-item"
                  onClick={() => {
                    setForkOpen(false);
                    onForkNode(node.nodeId);
                  }}
                >
                  <ForkIcon size={13} />
                  <span>This board</span>
                </button>
                {otherBoards.length > 0 ? (
                  <div class="move-pop-sep" role="separator" />
                ) : null}
                {otherBoards.map((b) => (
                  <button
                    key={b.boardId}
                    type="button"
                    class="move-pop-item"
                    onClick={() => {
                      setForkOpen(false);
                      onForkNode(node.nodeId, b.boardId);
                    }}
                  >
                    <span>{b.title}</span>
                  </button>
                ))}
                <button
                  type="button"
                  class="move-pop-item is-new"
                  onClick={() => {
                    setForkOpen(false);
                    onForkNode(node.nodeId, "__new__");
                  }}
                >
                  <PlusIcon size={13} />
                  <span>New board</span>
                </button>
              </div>
            ) : null}
          </div>
        );
      })() : null}

      <button
        type="button"
        class="dv-icon-btn dv-delete-btn"
        onClick={() => onDelete(node.nodeId)}
        aria-label={`Delete @${node.handle}`}
        title="Delete node from board"
      >
        <TrashIcon size={16} />
      </button>
    </div>
  );

  return (
    <section class="dv-root" aria-label={`Detail view for @${node.handle}`}>
      {hideSiblings ? (
        <header class="dv-header is-single-row">
          <div class="dv-single-row">
            <button
              type="button"
              class="dv-icon-btn dv-back-icon-btn"
              onClick={onBack}
              aria-label="Back to overview"
              title="Back to overview (Esc)"
            >
              <BackIcon size={16} />
            </button>
            <div class="dv-active-title">
              <StatusLed
                status={node.status}
                activityKind={node.activity.kind}
                size="sm"
              />
              {renderBrandIcon && (
                <span class="dv-active-brand">
                  {renderBrandIcon(node.brand, 17)}
                </span>
              )}
              {renaming ? (
                <input
                  ref={renameInputRef}
                  type="text"
                  class="dv-rename-input"
                  value={renameDraft}
                  aria-label="Rename handle"
                  onInput={(e) =>
                    setRenameDraft((e.target as HTMLInputElement).value)
                  }
                  onBlur={commitRename}
                  onKeyDown={(e) => {
                    if (e.isComposing || e.keyCode === 229) return;
                    if (e.key === "Enter") {
                      e.preventDefault();
                      commitRename();
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      setRenaming(false);
                    }
                  }}
                />
              ) : (
                <button
                  type="button"
                  class="dv-active-handle"
                  title={`@${node.handle} · double-click to rename`}
                  onDblClick={startRename}
                >
                  @{node.handle}
                </button>
              )}
            </div>
            {identityBadgesEl}
            {actionsEl}
          </div>
        </header>
      ) : (
        <header class="dv-header">
          {/* Row 1: Compact 28px back button + full-width subagent strip + count jump dropdown */}
          <div class="dv-nav-row">
            <button
              type="button"
              class="dv-icon-btn dv-back-icon-btn"
              onClick={onBack}
              aria-label="Back to overview"
              title="Back to overview (Esc)"
            >
              <BackIcon size={16} />
            </button>

            <div class="dv-siblings-wrap">
              <div
                ref={siblingsRef}
                class="dv-siblings"
                role="tablist"
                aria-label="Board subagents"
                onWheel={(e) => {
                  const strip = siblingsRef.current;
                  if (!strip) return;
                  if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
                    strip.scrollLeft += e.deltaY;
                    e.preventDefault();
                  }
                }}
              >
                {siblings.map((sib) => {
                  const active = sib.nodeId === node.nodeId;
                  if (active && renaming) {
                    return (
                      <div key={sib.nodeId} class="dv-sib-pill is-active is-renaming">
                        <StatusLed
                          status={sib.status}
                          activityKind={sib.activity.kind}
                          size="sm"
                        />
                        {renderBrandIcon && (
                          <span class="dv-sib-brand">
                            {renderBrandIcon(sib.brand, 14)}
                          </span>
                        )}
                        <input
                          ref={renameInputRef}
                          type="text"
                          class="dv-rename-input"
                          value={renameDraft}
                          aria-label="Rename handle"
                          onInput={(e) =>
                            setRenameDraft((e.target as HTMLInputElement).value)
                          }
                          onBlur={commitRename}
                          onKeyDown={(e) => {
                            if (e.isComposing || e.keyCode === 229) return;
                            if (e.key === "Enter") {
                              e.preventDefault();
                              commitRename();
                            } else if (e.key === "Escape") {
                              e.preventDefault();
                              setRenaming(false);
                            }
                          }}
                        />
                      </div>
                    );
                  }
                  return (
                    <button
                      key={sib.nodeId}
                      type="button"
                      role="tab"
                      aria-selected={active}
                      class={`dv-sib-pill${active ? " is-active" : ""}`}
                      onClick={() => {
                        if (!active) onSelectNode(sib.nodeId);
                      }}
                      onDblClick={active ? startRename : undefined}
                      title={
                        active
                          ? `@${sib.handle} · double-click to rename`
                          : `@${sib.handle} · ${shortModelLabel(sib.model)} (${sib.status})`
                      }
                    >
                      <StatusLed
                        status={sib.status}
                        activityKind={sib.activity.kind}
                        size="sm"
                      />
                      {renderBrandIcon && (
                        <span class="dv-sib-brand">
                          {renderBrandIcon(sib.brand, 14)}
                        </span>
                      )}
                      <span class="dv-sib-handle">@{sib.handle}</span>
                    </button>
                  );
                })}
              </div>
            </div>

            {siblings.length > 1 && (
              <div class="dv-sib-jump-wrap" ref={sibDropdownRef}>
                <button
                  type="button"
                  class={`dv-sib-jump-btn${sibDropdownOpen ? " is-open" : ""}`}
                  aria-haspopup="listbox"
                  aria-expanded={sibDropdownOpen}
                  title="Jump to any subagent on this board"
                  onClick={() => setSibDropdownOpen((prev) => !prev)}
                >
                  <span>{siblings.length}</span>
                  <ChevronIcon size={13} direction={sibDropdownOpen ? "up" : "down"} />
                </button>

                {sibDropdownOpen && (
                  <div class="dv-sib-dropdown" role="listbox" aria-label="All subagents">
                    {siblings.map((sib) => {
                      const active = sib.nodeId === node.nodeId;
                      return (
                        <button
                          key={sib.nodeId}
                          type="button"
                          role="option"
                          aria-selected={active}
                          class={`dv-sib-dd-item${active ? " is-active" : ""}`}
                          onClick={() => {
                            setSibDropdownOpen(false);
                            if (!active) onSelectNode(sib.nodeId);
                          }}
                        >
                          <StatusLed
                            status={sib.status}
                            activityKind={sib.activity.kind}
                            size="sm"
                          />
                          {renderBrandIcon && renderBrandIcon(sib.brand, 15)}
                          <span class="dv-sib-dd-handle">@{sib.handle}</span>
                          {sib.role && (
                            <span class={`dv-badge dv-badge-role is-${sib.role}`}>
                              {sib.role === "worker" ? "Worker" : "Reviewer"}
                            </span>
                          )}
                          <span class="dv-sib-dd-check" aria-hidden="true">
                            {active ? <CheckIcon size={13} /> : null}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
          </div>

          {/* Row 2: Strictly single-row static uniform capsules + 28×28 action icons */}
          <div class="dv-meta-row">
            {identityBadgesEl}
            {actionsEl}
          </div>
        </header>
      )}

      <DetailTimeline
        node={node}
        streamSignal={streamSignal}
        loading={loading}
        onOpenFile={onOpenFile}
        onOpenExternal={onOpenExternal}
        onNotify={onNotify}
      />
    </section>
  );
}
