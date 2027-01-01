import type { ReadonlySignal } from "@preact/signals";
import type { ComponentChildren } from "preact";
import { useCallback, useEffect, useRef, useState } from "preact/hooks";
import { formatNativeModelMeta } from "../bridge";
import type {
  AgentNodeSummary,
  BoardListEntry,
  ModelCatalogEntry,
  NodeDetailStream,
  NodeStatus,
  ProviderBrand,
  TimelineBlock,
  TimelineItem,
} from "../types";
import {
  AntigravityHubIcon,
  ArchiveIcon,
  ArrowDownIcon,
  BackIcon,
  BeamToAgyIcon,
  BrandIcon,
  CheckIcon,
  ChevronIcon,
  CloseIcon,
  CopyIcon,
  ExportIcon,
  ForkIcon,
  PlusIcon,
  RetryIcon,
  SearchIcon,
  StatusLed,
  ToolGlyph,
  TrashIcon,
  WorktreeBranchIcon,
} from "../icons";
import {
  beamSweepIds,
  clockNow,
  isNativeNode,
  justArrivedIds,
  navDirection,
  pendingComposerCommand,
  recentlyBeamedIds,
} from "../store/board";
import { DiffView } from "./DiffView";
import { classifyNodeError } from "./errorKind";
import { MarkdownBlock } from "./MarkdownBlock";
import { SmoothCollapse } from "./SmoothCollapse";
import {
  PromptOriginHeader,
  UserPromptBody,
  type PromptOriginKind,
} from "./UserPromptBody";
import { splitXmlToolCalls } from "./xmlToolSanitizer";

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
  onRetry?: (nodeId: string, promptText: string) => void;
  onRetryWithModel?: (nodeId: string, model: string) => void;
  onForkNode?: (nodeId: string, targetBoardId?: string) => void;
  onForkNativeToPi?: (nodeId: string) => void;
  models?: ModelCatalogEntry[];
  boards?: BoardListEntry[];
  currentBoardId?: string;
  onOpenFile: (fileRef: string) => void;
  onOpenExternal: (url: string) => void;
  onNotify?: (level: "info" | "warning" | "error", msg: string) => void;
  renderBrandIcon?: (brand: ProviderBrand, size?: number) => ComponentChildren;
  renderBeamIcon?: (size?: number) => ComponentChildren;
}

type ToolCallBlock = Extract<TimelineBlock, { type: "tool_call" }>;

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

function formatThoughtDuration(ms: number): string {
  if (ms < 1000) return "<1s";
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return rem > 0 ? `${m}m ${rem}s` : `${m}m`;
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

function displayNodeName(node: AgentNodeSummary): string {
  if (isNativeNode(node)) {
    return (
      node.nativeMeta?.roleLabel?.trim() ||
      node.title.trim() ||
      node.nativeMeta?.subagentType ||
      node.handle
    );
  }
  return `@${node.handle}`;
}

function shortenPathForWorkspace(textOrPath: string, workspaceCwd?: string): string {
  if (!textOrPath || !workspaceCwd) return textOrPath;
  const normWs = workspaceCwd.replace(/\\/g, "/").replace(/\/+$/, "");
  if (!normWs || normWs === "/") return textOrPath;
  const normVal = textOrPath.replace(/\\/g, "/");
  if (normVal === normWs) {
    const base = normWs.split("/").pop();
    return base || textOrPath;
  }
  const prefix = `${normWs}/`;
  if (normVal.startsWith(prefix)) {
    return normVal.slice(prefix.length);
  }
  return textOrPath;
}

function summarizeToolArgs(
  toolName: string,
  args: unknown,
  filePath?: string | null,
  workspaceCwd?: string,
): string {
  if (filePath) return shortenPathForWorkspace(filePath, workspaceCwd);
  if (!args || typeof args !== "object") {
    return typeof args === "string" ? args.slice(0, 100) : "";
  }
  const obj = args as Record<string, unknown>;
  const lowerTool = toolName.trim().toLowerCase();
  // AGY send_message: show concise report preview instead of raw field keys.
  if (lowerTool === "send_message") {
    const msg = typeof obj.Message === "string" ? obj.Message : typeof obj.message === "string" ? obj.message : "";
    const trimmed = msg.replace(/\s+/g, " ").trim();
    if (trimmed) {
      return trimmed.length > 96 ? `${trimmed.slice(0, 96)}…` : trimmed;
    }
  }
  // Prefer human-friendly AGY toolSummary when available (e.g. run_command).
  if (typeof obj.toolSummary === "string" && obj.toolSummary.trim().length > 0) {
    const s = obj.toolSummary.trim();
    return s.length > 100 ? `${s.slice(0, 100)}…` : s;
  }
  const priorityKeys = [
    "path",
    "Path",
    "file_path",
    "filePath",
    "AbsolutePath",
    "command",
    "CommandLine",
    "cmd",
    "pattern",
    "query",
    "Query",
    "target",
    "Target",
    "Recipient",
    "url",
    "Url",
    "glob",
  ];
  for (const key of priorityKeys) {
    const val = obj[key];
    if (typeof val === "string" && val.trim().length > 0) {
      const cleaned = shortenPathForWorkspace(
        val.replace(/\s+/g, " ").trim(),
        workspaceCwd,
      );
      return cleaned.length > 100 ? `${cleaned.slice(0, 100)}…` : cleaned;
    }
  }
  if (lowerTool.includes("peer") && typeof obj.message === "string") {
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
]);

function isReadonlySearchTool(toolName: string): boolean {
  return READONLY_SEARCH_TOOLS.has(toolName.trim().toLowerCase());
}

function isReadonlyExplorationTool(
  block: ToolCallBlock,
  isNativeReadonly = false,
): boolean {
  if (block.isError || hasToolDiff(block)) return false;
  if (isReadonlySearchTool(block.toolName)) return true;
  if (isNativeReadonly) {
    const k = block.toolName.trim().toLowerCase();
    if (k === "run_command") return true;
  }
  return false;
}

function MalformedToolCallChip({
  toolName,
  summary,
  raw,
}: {
  toolName: string;
  summary: string;
  raw: string;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div class={`dv-malformed-xml${open ? " is-open" : ""}`}>
      <button
        type="button"
        class="dv-malformed-xml-toggle"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <ChevronIcon
          size={11}
          direction={open ? "down" : "right"}
          className="dv-chevron-svg"
        />
        <span class="dv-malformed-xml-badge">Raw tool call · {toolName}</span>
        <span class="dv-malformed-xml-summary">{summary.replace(/^Attempted [^:]+:\s*/, "")}</span>
      </button>
      <SmoothCollapse open={open}>
        <pre class="dv-malformed-xml-pre">{raw}</pre>
      </SmoothCollapse>
    </div>
  );
}

function AssistantTextBlock({
  text,
  streaming,
  cwd,
  interstitial,
}: {
  text: string;
  streaming: boolean;
  cwd: string;
  interstitial: boolean;
}) {
  const segments = splitXmlToolCalls(text);
  const hasXml = segments.some((s) => s.kind === "xml_tool_call");
  if (!hasXml) {
    return interstitial ? (
      <div class="dv-prose-interstitial">
        <MarkdownBlock text={text} streaming={streaming} cwd={cwd} />
      </div>
    ) : (
      <MarkdownBlock text={text} streaming={streaming} cwd={cwd} />
    );
  }
  return (
    <>
      {segments.map((seg, i) =>
        seg.kind === "xml_tool_call" ? (
          <MalformedToolCallChip
            key={`xml-${i}`}
            toolName={seg.toolName}
            summary={seg.summary}
            raw={seg.raw}
          />
        ) : interstitial ? (
          <div key={`md-${i}`} class="dv-prose-interstitial">
            <MarkdownBlock text={seg.text} streaming={streaming} cwd={cwd} />
          </div>
        ) : (
          <MarkdownBlock
            key={`md-${i}`}
            text={seg.text}
            streaming={streaming}
            cwd={cwd}
          />
        ),
      )}
    </>
  );
}

function toolAccentClass(toolName: string, isError: boolean): string {
  if (isError) return "is-accent-error";
  const lower = toolName.trim().toLowerCase();
  if (lower === "edit" || lower === "write" || lower === "str_replace" || lower === "patch") {
    return "is-accent-write";
  }
  return "is-accent-action";
}

function lastUserPromptText(items: TimelineItem[], fallbackBrief: string): string {
  for (let i = items.length - 1; i >= 0; i -= 1) {
    const it = items[i];
    if (it.role === "user") {
      const txt = it.blocks
        .filter((b): b is Extract<TimelineBlock, { type: "text" }> => b.type === "text")
        .map((b) => b.text)
        .join("\n")
        .trim();
      if (txt) return txt;
    }
  }
  return fallbackBrief.trim();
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

function shortTargetLabel(raw: string, cwd: string): string {
  const rel = formatRelativeToolPath(raw, cwd);
  if (rel) {
    return rel.base || rel.dir;
  }
  const trimmed = raw.trim().replace(/\s+/g, " ");
  return trimmed.length > 36 ? `${trimmed.slice(0, 35)}…` : trimmed;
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

  const summary = summarizeToolArgs(toolName, args, filePath, cwd);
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

function isExplorationBlock(
  block: TimelineBlock,
  isNativeReadonly = false,
): boolean {
  if (block.type === "thinking") return true;
  if (block.type === "tool_call") {
    return isReadonlyExplorationTool(block, isNativeReadonly);
  }
  return false;
}

function isExplorationItem(
  item: TimelineItem,
  isNativeReadonly = false,
): boolean {
  if (item.role !== "assistant" || item.errorMessage) return false;
  if (item.blocks.length === 0) return false;
  return item.blocks.every((b) => isExplorationBlock(b, isNativeReadonly));
}

type TimelineEntry =
  | { kind: "item"; item: TimelineItem; index: number }
  | { kind: "exploration_group"; id: string; items: TimelineItem[] };

function groupTimelineEntries(
  items: TimelineItem[],
  isNativeReadonly = false,
): TimelineEntry[] {
  const entries: TimelineEntry[] = [];
  let i = 0;
  while (i < items.length) {
    if (!isExplorationItem(items[i], isNativeReadonly)) {
      entries.push({ kind: "item", item: items[i], index: i });
      i += 1;
      continue;
    }
    const run: TimelineItem[] = [];
    while (i < items.length) {
      const cand = items[i];
      if (isExplorationItem(cand, isNativeReadonly)) {
        run.push(cand);
        i += 1;
        continue;
      }
      // Absorb a freshly-started empty streaming assistant shell into the active exploration run
      if (
        cand.role === "assistant" &&
        cand.streaming &&
        !cand.errorMessage &&
        cand.blocks.length === 0
      ) {
        run.push(cand);
        i += 1;
        continue;
      }
      break;
    }
    const totalBlocks = run.reduce((acc, it) => acc + it.blocks.length, 0);
    if (totalBlocks > 0) {
      entries.push({
        kind: "exploration_group",
        id: `exp-${run[0].id}`,
        items: run,
      });
    } else {
      for (let k = 0; k < run.length; k += 1) {
        entries.push({ kind: "item", item: run[k], index: i - run.length + k });
      }
    }
  }
  return entries;
}

interface ExplorationBlockEntry {
  key: string;
  block: TimelineBlock;
  streaming: boolean;
  startedAt?: number;
}

function summarizeExplorationEntries(
  entries: ExplorationBlockEntry[],
  cwd: string,
  isLive: boolean,
  nowMs: number,
): {
  mode: "thought" | "live" | "settled";
  label: string;
  meta: string | null;
  tooltip?: string;
} {
  let thoughts = 0;
  let reads = 0;
  let searches = 0;
  let finds = 0;
  let commands = 0;
  let otherTools = 0;
  let totalMs = 0;
  let latestRunningTool: ToolCallBlock | null = null;
  let latestBlock: TimelineBlock | null = null;
  let singleThoughtText = "";
  let singleThoughtDurationMs: number | null = null;
  let singleThoughtStartedAt: number | null = null;

  for (const { block, startedAt } of entries) {
    latestBlock = block;
    if (block.type === "thinking") {
      if (block.text.trim().length > 0 || isLive) {
        thoughts += 1;
        singleThoughtText = block.text;
        singleThoughtDurationMs = block.durationMs ?? null;
        singleThoughtStartedAt = startedAt ?? null;
      }
    } else if (block.type === "tool_call") {
      const k = block.toolName.trim().toLowerCase();
      if (
        k === "read" ||
        k === "cat" ||
        k === "head" ||
        k === "tail" ||
        k === "read_file" ||
        k === "view_file" ||
        k === "view_file_outline" ||
        k === "view_code_item"
      ) {
        reads += 1;
      } else if (k === "grep" || k === "grep_search" || k === "rg" || k === "search") {
        searches += 1;
      } else if (
        k === "find" ||
        k === "find_by_name" ||
        k === "glob" ||
        k === "fd" ||
        k === "ls" ||
        k === "list" ||
        k === "list_dir"
      ) {
        finds += 1;
      } else if (k === "run_command") {
        commands += 1;
      } else {
        otherTools += 1;
      }
      if (block.durationMs != null && block.durationMs > 0) {
        totalMs += block.durationMs;
      }
      if (block.status === "running") {
        latestRunningTool = block;
      }
    }
  }

  const totalTools = reads + searches + finds + commands + otherTools;
  const totalSteps = thoughts + totalTools;

  if (totalTools === 0 && thoughts === 1) {
    const lineCount = singleThoughtText.length > 0 ? singleThoughtText.split("\n").length : 0;
    const tooltip =
      singleThoughtText.length > 0
        ? lineCount > 1
          ? `${lineCount} lines`
          : `${singleThoughtText.length} chars`
        : undefined;
    if (isLive) {
      const liveElapsed =
        singleThoughtStartedAt != null && nowMs > singleThoughtStartedAt
          ? nowMs - singleThoughtStartedAt
          : 0;
      return {
        mode: "live",
        label:
          liveElapsed >= 1000
            ? `Thinking for ${formatThoughtDuration(liveElapsed)}…`
            : "Thinking…",
        meta: null,
        tooltip,
      };
    }
    return {
      mode: "thought",
      label:
        singleThoughtDurationMs != null && singleThoughtDurationMs > 0
          ? `Thought for ${formatThoughtDuration(singleThoughtDurationMs)}`
          : "Thought process",
      meta: null,
      tooltip,
    };
  }

  if (isLive) {
    const stepBadge = totalSteps > 0 ? `${totalSteps} ${totalSteps === 1 ? "step" : "steps"}` : null;
    if (latestRunningTool) {
      const rawArg = summarizeToolArgs(
        latestRunningTool.toolName,
        latestRunningTool.args,
        latestRunningTool.filePath,
        cwd,
      );
      const target = rawArg ? ` ${shortTargetLabel(rawArg, cwd)}` : "";
      return {
        mode: "live",
        label: `Exploring · ${latestRunningTool.toolName}${target}`,
        meta: stepBadge,
      };
    }
    if (latestBlock?.type === "thinking") {
      return {
        mode: "live",
        label: totalSteps > 1 ? `Thinking · ${totalSteps} steps` : "Thinking…",
        meta: totalSteps > 1 ? null : stepBadge,
      };
    }
    return {
      mode: "live",
      label: "Exploring…",
      meta: stepBadge,
    };
  }

  const parts: string[] = [];
  if (thoughts > 0) parts.push(`${thoughts} ${thoughts === 1 ? "thought" : "thoughts"}`);
  if (reads > 0) parts.push(`${reads} ${reads === 1 ? "read" : "reads"}`);
  if (searches > 0) parts.push(`${searches} ${searches === 1 ? "search" : "searches"}`);
  if (finds > 0) parts.push(`${finds} ${finds === 1 ? "find" : "finds"}`);
  if (commands > 0) parts.push(`${commands} ${commands === 1 ? "command" : "commands"}`);
  if (otherTools > 0) parts.push(`${otherTools} ${otherTools === 1 ? "step" : "steps"}`);
  const detail = parts.length > 0 ? ` · ${parts.join(", ")}` : "";
  return {
    mode: "settled",
    label: `Explored ${totalSteps} ${totalSteps === 1 ? "step" : "steps"}${detail}`,
    meta: totalMs > 0 ? formatDuration(totalMs) : null,
  };
}

function ExplorationBlocksGroup({
  entries,
  isLive,
  cwd,
  onOpenFile,
}: {
  entries: ExplorationBlockEntry[];
  isLive: boolean;
  cwd: string;
  onOpenFile: (fileRef: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const nowMs = isLive ? clockNow.value : 0;
  const summary = summarizeExplorationEntries(entries, cwd, isLive, nowMs);

  // Single thinking-only entry renders its thought text directly without double nesting
  const isSingleThought =
    entries.length === 1 && entries[0].block.type === "thinking";
  const singleThoughtText =
    isSingleThought && entries[0].block.type === "thinking"
      ? entries[0].block.text
      : "";

  if (isSingleThought && !isLive && singleThoughtText.trim().length === 0) {
    return null;
  }

  return (
    <div class={`dv-work-bundle${open ? " is-open" : ""}${isLive ? " is-live" : ""}`}>
      <button
        type="button"
        class="dv-work-bundle-toggle"
        aria-expanded={open}
        title={summary.tooltip}
        onClick={() => setOpen((prev) => !prev)}
      >
        {summary.mode === "live" ? (
          <span class="dv-exp-live-dot" aria-hidden="true" />
        ) : null}
        <span
          class={`dv-work-bundle-label${isLive ? " dv-shimmer" : ""}`}
        >
          {summary.label}
        </span>
        {summary.meta ? (
          <span class="dv-ghost-meta">· {summary.meta}</span>
        ) : null}
        <ChevronIcon
          size={11}
          direction={open ? "down" : "right"}
          className="dv-chevron-svg dv-ghost-chevron"
        />
      </button>
      <SmoothCollapse open={open}>
        {isSingleThought ? (
          singleThoughtText.length > 0 ? (
            <pre class="dv-thinking-body">{singleThoughtText}</pre>
          ) : null
        ) : (
          <div class="dv-work-rail dv-work-bundle-body">
            {entries.map((entry) => {
              if (entry.block.type === "thinking") {
                return (
                  <ThinkingCard
                    key={entry.key}
                    text={entry.block.text}
                    streaming={entry.streaming}
                    durationMs={entry.block.durationMs}
                    startedAt={entry.startedAt}
                  />
                );
              }
              if (entry.block.type === "tool_call") {
                return (
                  <ToolCallCard
                    key={entry.key}
                    block={entry.block}
                    cwd={cwd}
                    onOpenFile={onOpenFile}
                  />
                );
              }
              return null;
            })}
          </div>
        )}
      </SmoothCollapse>
    </div>
  );
}

function ExplorationGroup({
  items,
  cwd,
  onOpenFile,
}: {
  items: TimelineItem[];
  cwd: string;
  onOpenFile: (fileRef: string) => void;
}) {
  const isLive = items.some(
    (it) =>
      it.streaming ||
      it.blocks.some(
        (b) => b.type === "tool_call" && b.status === "running",
      ),
  );
  const entries: ExplorationBlockEntry[] = [];
  for (let itemIdx = 0; itemIdx < items.length; itemIdx += 1) {
    const item = items[itemIdx];
    for (let bIdx = 0; bIdx < item.blocks.length; bIdx += 1) {
      const block = item.blocks[bIdx];
      if (block.type === "thinking") {
        entries.push({
          key: `${item.id}-thk-${itemIdx}-${bIdx}`,
          block,
          streaming: item.streaming && itemIdx === items.length - 1,
          startedAt: item.createdAt,
        });
      } else if (block.type === "tool_call") {
        entries.push({
          key: block.toolCallId || `${item.id}-tc-${itemIdx}-${bIdx}`,
          block,
          streaming: block.status === "running",
        });
      }
    }
  }
  return (
    <ExplorationBlocksGroup
      entries={entries}
      isLive={isLive}
      cwd={cwd}
      onOpenFile={onOpenFile}
    />
  );
}

function extractSendMessageText(toolName: string, args: unknown): { message: string; recipient: string | null } | null {
  if (toolName.trim().toLowerCase() !== "send_message") return null;
  if (!args || typeof args !== "object") return null;
  const obj = args as Record<string, unknown>;
  const rawMsg = typeof obj.Message === "string" ? obj.Message : typeof obj.message === "string" ? obj.message : "";
  const msg = rawMsg.trim();
  if (!msg) return null;
  const rawRec = typeof obj.Recipient === "string" ? obj.Recipient : typeof obj.recipient === "string" ? obj.recipient : "";
  const recipient = rawRec.trim() || null;
  return { message: msg, recipient };
}

function isMetaSendAckText(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed || trimmed.length > 280) return false;
  if (
    trimmed.includes("\n- ") ||
    trimmed.includes("\n* ") ||
    trimmed.includes("\n1. ") ||
    trimmed.includes("\n\n")
  ) {
    return false;
  }
  const lower = trimmed.toLowerCase();
  const zhMarkers = [
    "已发送",
    "已经发送",
    "已通过",
    "已回复",
    "已发给",
    "已回传",
    "结果已发送",
    "报告已发送",
    "冷笑话已发送",
    "消息已发送",
  ];
  const enMarkers = [
    "sent ",
    "sent.",
    "i sent ",
    "i have sent",
    "message sent",
    "reply sent",
    "results sent",
    "report sent",
    "delivered ",
    "reported ",
    "forwarded ",
    "returned ",
  ];
  const hasDeliveryVerb =
    zhMarkers.some((m) => trimmed.includes(m)) ||
    enMarkers.some((m) => lower.includes(m)) ||
    lower.includes("sent the ") ||
    lower.includes("sent back");
  const referencesCaller =
    lower.includes("parent") ||
    lower.includes("caller") ||
    lower.includes("调用方") ||
    lower.includes("主代理") ||
    lower.includes("send_message") ||
    lower.includes("back to the ") ||
    lower.includes("concise bullet");
  if (trimmed.length <= 120 && hasDeliveryVerb) return true;
  return referencesCaller && (hasDeliveryVerb || lower.includes("send_message"));
}

function ToolCallCard({
  block,
  cwd,
  standalone = false,
  onOpenFile,
}: {
  block: ToolCallBlock;
  cwd: string;
  standalone?: boolean;
  onOpenFile: (fileRef: string) => void;
}) {
  const hasDiff = hasToolDiff(block);
  const [expanded, setExpanded] = useState(block.isError);
  const [showErrorArgs, setShowErrorArgs] = useState(false);
  const sendMsg = extractSendMessageText(block.toolName, block.args);

  if (sendMsg && !block.isError) {
    return (
      <div class={`dv-peer-card is-out${expanded ? " is-open" : ""}`}>
        <div class="dv-peer-header">
          <span class="dv-peer-dir">→ to caller</span>
          <button
            type="button"
            class="dv-peer-raw-btn"
            aria-expanded={expanded}
            onClick={() => setExpanded((prev) => !prev)}
          >
            <span>Raw</span>
            <ChevronIcon
              size={11}
              direction={expanded ? "down" : "right"}
              className="dv-chevron-svg"
            />
          </button>
        </div>
        <MarkdownBlock text={sendMsg.message} cwd={cwd} />
        <SmoothCollapse open={expanded}>
          <div class="dv-tool-details">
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
          </div>
        </SmoothCollapse>
      </div>
    );
  }

  const info = describeToolCall(block.toolName, block.args, block.filePath, cwd);
  const dur = formatDuration(block.durationMs);
  const statusClass = block.isError
    ? "is-error"
    : block.status === "running"
      ? "is-running"
      : "is-done";
  const cardCls = standalone
    ? `dv-tool-card is-standalone ${toolAccentClass(block.toolName, block.isError)} ${statusClass}`
    : `dv-tool-card ${statusClass}`;

  return (
    <div class={cardCls}>
      <div class="dv-tool-header">
        <button
          type="button"
          class="dv-tool-toggle"
          aria-expanded={expanded}
          onClick={() => setExpanded((prev) => !prev)}
        >
          <span class={`dv-tool-icon ${statusClass}`} aria-hidden="true">
            <ToolGlyph toolName={block.toolName} size={13} />
          </span>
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
          <ChevronIcon
            size={12}
            direction={expanded ? "down" : "right"}
            className="dv-chevron-svg"
          />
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

      <SmoothCollapse open={expanded}>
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
                    <ChevronIcon
                      size={11}
                      direction={showErrorArgs ? "down" : "right"}
                      className="dv-chevron-svg"
                    />
                    <span>Arguments</span>
                  </button>
                  <SmoothCollapse open={showErrorArgs}>
                    <pre class="dv-tool-pre">{formatJsonPretty(block.args)}</pre>
                  </SmoothCollapse>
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
      </SmoothCollapse>
    </div>
  );
}

function ThinkingCard({
  text,
  streaming,
  durationMs,
  startedAt,
}: {
  text: string;
  streaming: boolean;
  durationMs?: number | null;
  startedAt?: number;
}) {
  const [open, setOpen] = useState(false);
  const nowMs = streaming ? clockNow.value : 0;
  if (!streaming && text.trim().length === 0) {
    return null;
  }
  const lineCount = text.length > 0 ? text.split("\n").length : 0;
  const tooltip =
    text.length > 0
      ? lineCount > 1
        ? `${lineCount} lines`
        : `${text.length} chars`
      : undefined;
  const liveElapsed =
    streaming && startedAt != null && nowMs > startedAt ? nowMs - startedAt : 0;
  const label = streaming
    ? liveElapsed >= 1000
      ? `Thinking for ${formatThoughtDuration(liveElapsed)}…`
      : "Thinking…"
    : durationMs != null && durationMs > 0
      ? `Thought for ${formatThoughtDuration(durationMs)}`
      : "Thought process";

  return (
    <div class={`dv-thinking${open ? " is-open" : ""}${streaming ? " is-streaming" : ""}`}>
      <button
        type="button"
        class="dv-thinking-toggle"
        aria-expanded={open}
        title={tooltip}
        onClick={() => setOpen((prev) => !prev)}
      >
        {streaming ? <span class="dv-exp-live-dot" aria-hidden="true" /> : null}
        <span class={`dv-thinking-label${streaming ? " dv-shimmer" : ""}`}>
          {label}
        </span>
        <ChevronIcon
          size={11}
          direction={open ? "down" : "right"}
          className="dv-chevron-svg dv-ghost-chevron"
        />
      </button>
      <SmoothCollapse open={open && text.length > 0}>
        <pre class="dv-thinking-body">{text}</pre>
      </SmoothCollapse>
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
        {files.length > 0 ? (
          <ChevronIcon
            size={12}
            direction={open ? "down" : "right"}
            className="dv-chevron-svg"
          />
        ) : (
          <span class="dv-changed-chevron" aria-hidden="true">·</span>
        )}
        <span class="dv-changed-label">Changed files</span>
        <span class="dv-changed-stat">{summary}</span>
      </button>
      <SmoothCollapse open={open && files.length > 0}>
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
      </SmoothCollapse>
    </div>
  );
}

function TimelineItemView({
  item,
  cwd,
  promptOrigin,
  isInterstitial,
  isTurnFinalAssistant,
  isArriveAgy,
  turnUsage,
  turnModel,
  allowUsage = true,
  dimMetaAck = false,
  onOpenFile,
  onNotify,
}: {
  item: TimelineItem;
  cwd: string;
  promptOrigin: PromptOriginKind;
  isInterstitial: boolean;
  isTurnFinalAssistant: boolean;
  isArriveAgy: boolean;
  turnUsage: TimelineItem["usage"];
  turnModel: string | null | undefined;
  allowUsage?: boolean;
  dimMetaAck?: boolean;
  onOpenFile: (fileRef: string) => void;
  onNotify?: (level: "info" | "warning" | "error", msg: string) => void;
}) {
  const [copied, setCopied] = useState(false);
  const showMetaHeader =
    item.role !== "user" && item.role !== "assistant";
  const assistantText =
    item.role === "assistant" ? extractAssistantCopyText(item) : "";
  const timeLabel = formatTimestamp(item.createdAt);
  const showAssistantFooter =
    item.role === "assistant" &&
    !item.streaming &&
    (isTurnFinalAssistant || Boolean(item.errorMessage));
  const effectiveUsage = turnUsage ?? item.usage;
  const effectiveModel = turnModel ?? item.model;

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
      class={`dv-item dv-item-${item.role}${item.streaming ? " is-streaming" : ""}${isInterstitial ? " is-interstitial" : ""}${isArriveAgy ? " is-arrive-agy" : ""}`}
    >
      {item.role === "user" && (
        <PromptOriginHeader origin={promptOrigin} timeLabel={timeLabel} />
      )}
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
          const renderStandaloneBlock = (block: TimelineBlock, index: number) => {
            switch (block.type) {
              case "text":
                return item.role === "user" ? (
                  <UserPromptBody key={`txt-${index}`} text={block.text} cwd={cwd} />
                ) : item.role === "assistant" ? (
                  dimMetaAck && !item.streaming && isMetaSendAckText(block.text) ? (
                    <div key={`txt-${index}`} class="dv-meta-ack-text">
                      {block.text}
                    </div>
                  ) : (
                    <AssistantTextBlock
                      key={`txt-${index}`}
                      text={block.text}
                      streaming={item.streaming}
                      cwd={cwd}
                      interstitial={isInterstitial}
                    />
                  )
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
                    streaming={item.streaming}
                    durationMs={block.durationMs}
                    startedAt={item.createdAt}
                  />
                );
              case "tool_call":
                return (
                  <ToolCallCard
                    key={block.toolCallId || `tc-${index}`}
                    block={block}
                    cwd={cwd}
                    standalone
                    onOpenFile={onOpenFile}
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
            }
          };

          if (item.role !== "assistant") {
            return item.blocks.map((block, index) => renderStandaloneBlock(block, index));
          }

          // Partition assistant blocks into stable exploration groups + standalone write/bash/error/prose blocks
          const nodes: ComponentChildren[] = [];
          let idx = 0;
          while (idx < item.blocks.length) {
            if (isExplorationBlock(item.blocks[idx])) {
              const startIdx = idx;
              const expEntries: ExplorationBlockEntry[] = [];
              let groupLive = false;
              while (idx < item.blocks.length && isExplorationBlock(item.blocks[idx])) {
                const b = item.blocks[idx];
                const bLive =
                  (b.type === "tool_call" && b.status === "running") ||
                  (b.type === "thinking" && item.streaming && idx === item.blocks.length - 1);
                if (bLive) groupLive = true;
                expEntries.push({
                  key:
                    b.type === "tool_call"
                      ? b.toolCallId || `${item.id}-tc-${idx}`
                      : `${item.id}-thk-${idx}`,
                  block: b,
                  streaming: bLive,
                  startedAt: item.createdAt,
                });
                idx += 1;
              }
              nodes.push(
                <ExplorationBlocksGroup
                  key={`${item.id}-exp-${startIdx}`}
                  entries={expEntries}
                  isLive={groupLive}
                  cwd={cwd}
                  onOpenFile={onOpenFile}
                />,
              );
            } else {
              nodes.push(renderStandaloneBlock(item.blocks[idx], idx));
              idx += 1;
            }
          }
          return nodes;
        })()}

        {item.errorMessage && (() => {
          const classified = classifyNodeError(item.errorMessage, effectiveModel);
          return (
            <div class="dv-notice is-error dv-err-classified">
              {classified?.badge ? (
                <span class="dv-err-badge">{classified.badge}</span>
              ) : null}
              <span class="dv-err-msg">{item.errorMessage}</span>
              {classified?.kind === "auth_expired" ? (
                <button
                  type="button"
                  class="dv-err-cta"
                  onClick={() => {
                    pendingComposerCommand.value = classified.provider
                      ? `/login ${classified.provider}`
                      : "/login";
                  }}
                >
                  {classified.actionLabel || "Sign in"}
                </button>
              ) : null}
            </div>
          );
        })()}
      </div>

      {showAssistantFooter && (
        <div class="dv-assistant-footer">
          <span class="dv-assistant-meta">
            {(() => {
              const raw = effectiveModel?.trim() || "";
              const isPlaceholder = !raw || /^(inherit|default|auto|agy-native)$/i.test(raw);
              let modelPart = "";
              if (!isPlaceholder) {
                if (/^gemini\s+/i.test(raw)) {
                  const info = formatNativeModelMeta(raw);
                  modelPart = info.isFallback
                    ? ""
                    : info.thinking
                      ? `${info.model} · ${info.thinking}`
                      : info.model;
                } else {
                  modelPart = shortModelLabel(raw);
                }
              } else if (allowUsage) {
                modelPart = "default";
              }
              const parts: string[] = [];
              if (modelPart) parts.push(modelPart);
              if (allowUsage && effectiveUsage && effectiveUsage.total > 0) {
                parts.push(`${formatTokens(effectiveUsage.total)} tok`);
              }
              if (allowUsage && effectiveUsage && effectiveUsage.cacheRead > 0) {
                parts.push(`${formatTokens(effectiveUsage.cacheRead)} cached`);
              }
              return parts.join(" · ");
            })()}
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

      {allowUsage && item.role !== "assistant" && !item.streaming && item.usage && item.usage.total > 0 && (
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
  onRetry?: (nodeId: string, promptText: string) => void;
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
  onRetry,
  onOpenFile,
  onOpenExternal,
  onNotify,
}: DetailTimelineProps) {
  const stream = streamSignal.value;
  const dir = navDirection.value;
  const arrivedOrigin = justArrivedIds.value[node.nodeId];
  const timelineRef = useRef<HTMLDivElement>(null);
  const pinnedRef = useRef(true);
  const [showLatestPill, setShowLatestPill] = useState(false);
  const [recoveryDismissedKey, setRecoveryDismissedKey] = useState<string | null>(null);
  const [retrying, setRetrying] = useState(false);

  // Reset stick-to-bottom when navigating to another node
  useEffect(() => {
    pinnedRef.current = true;
    setShowLatestPill(false);
    setRetrying(false);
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
    setShowLatestPill(distanceFromBottom > 96);
  }, []);

  const scrollToLatest = useCallback(() => {
    const el = timelineRef.current;
    if (!el) return;
    pinnedRef.current = true;
    setShowLatestPill(false);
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
  const isNativeReadonly = isNativeNode(node) && node.mode === "readonly";
  const groupedEntries = groupTimelineEntries(items, isNativeReadonly);
  const nodeIsLive = isActiveStatus(node.status);
  const lastEntry = groupedEntries[groupedEntries.length - 1];
  const lastEntryIsVisiblyLive = Boolean(
    lastEntry &&
      (lastEntry.kind === "exploration_group"
        ? lastEntry.items.some(
            (it) =>
              it.streaming ||
              it.blocks.some((b) => b.type === "tool_call" && b.status === "running"),
          )
        : lastEntry.item.streaming &&
          lastEntry.item.blocks.some((b) =>
            b.type === "text"
              ? b.text.length > 0
              : b.type === "bash" || b.type === "tool_call" || b.type === "thinking",
          )),
  );
  const showLiveTail = nodeIsLive && items.length > 0 && !lastEntryIsVisiblyLive;
  const liveTailText =
    node.activity.summary?.trim() ||
    (node.status === "spawning"
      ? "Starting subagent…"
      : node.status === "compacting"
        ? "Compacting context…"
        : "Thinking…");

  // Compute turn-level interstitial flags & final-assistant token consolidation
  const interstitialByIdx = new Map<number, boolean>();
  const finalAssistantByIdx = new Set<number>();
  const turnUsageByIdx = new Map<number, TimelineItem["usage"]>();
  const turnModelByIdx = new Map<number, string | null | undefined>();
  const hasPriorSendMessageByIdx = new Map<number, boolean>();
  {
    let turnStart = 0;
    const finalizeTurn = (endExclusive: number) => {
      const assistantIdxs: number[] = [];
      let totalIn = 0;
      let totalOut = 0;
      let totalCacheR = 0;
      let totalCacheW = 0;
      let totalAll = 0;
      let hasUsage = false;
      let lastModel: string | null | undefined = null;
      let seenSendMsg = false;
      for (let k = turnStart; k < endExclusive; k += 1) {
        const it = items[k];
        if (seenSendMsg) {
          hasPriorSendMessageByIdx.set(k, true);
        }
        if (it.role === "assistant") {
          assistantIdxs.push(k);
          if (
            it.blocks.some(
              (b) =>
                b.type === "tool_call" &&
                extractSendMessageText(b.toolName, b.args) !== null,
            )
          ) {
            seenSendMsg = true;
          }
          if (it.model) lastModel = it.model;
          if (it.usage && it.usage.total > 0) {
            hasUsage = true;
            totalIn = it.usage.input;
            totalOut = it.usage.output;
            totalCacheR = it.usage.cacheRead;
            totalCacheW = it.usage.cacheWrite;
            totalAll = Math.max(totalAll, it.usage.total);
          }
        }
      }
      if (assistantIdxs.length === 0) return;
      const lastIdx = assistantIdxs[assistantIdxs.length - 1];
      finalAssistantByIdx.add(lastIdx);
      if (hasUsage) {
        turnUsageByIdx.set(lastIdx, {
          input: totalIn,
          output: totalOut,
          cacheRead: totalCacheR,
          cacheWrite: totalCacheW,
          total: totalAll,
        });
      }
      turnModelByIdx.set(lastIdx, lastModel);
      for (let j = 0; j < assistantIdxs.length - 1; j += 1) {
        const idx = assistantIdxs[j];
        const hasActionBlock = items[idx].blocks.some(
          (b) => b.type === "tool_call" || b.type === "bash" || b.type === "thinking",
        );
        if (hasActionBlock || assistantIdxs.length > 1) {
          interstitialByIdx.set(idx, true);
        }
      }
    };
    for (let k = 0; k < items.length; k += 1) {
      if (items[k].role === "user") {
        finalizeTurn(k);
        turnStart = k + 1;
      }
    }
    finalizeTurn(items.length);
  }

  const firstUserIdx = items.findIndex((it) => it.role === "user");
  const slideCls =
    dir === "sib-next"
      ? " is-slide-next"
      : dir === "sib-prev"
        ? " is-slide-prev"
        : "";
  const recoveryKey = `${node.nodeId}:${node.status}:${node.updatedAt}`;
  const isNative = isNativeNode(node);
  const retryPrompt = lastUserPromptText(items, node.taskBrief);
  const allowNativeUsage = !isNative || node.nativeMeta?.dataSource === "child_transcript";
  const showRecoveryBanner =
    !isNative &&
    !nodeIsLive &&
    (node.status === "error" || node.status === "aborted") &&
    recoveryDismissedKey !== recoveryKey;
  const recoveryText =
    node.status === "error"
      ? node.lastError?.trim() || "Subagent exited with an error."
      : "Run aborted before completion.";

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
          <div class={`dv-empty-state${slideCls}`}>
            {node.taskBrief && (
              <div class="dv-empty-brief">
                <PromptOriginHeader
                  origin={
                    isNative || node.parent.kind === "agy"
                      ? "agy"
                      : node.parent.kind === "direct"
                        ? "direct"
                        : "node"
                  }
                />
                <UserPromptBody text={node.taskBrief} cwd={node.cwd} />
              </div>
            )}
            <div class="dv-empty-sub">
              {isNative
                ? nodeIsLive
                  ? node.activity.summary || "Waiting for transcript events…"
                  : node.nativeMeta?.dataSource === "hooks_only"
                    ? "Summary only — parent transcript unavailable."
                    : "No child transcript available."
                : nodeIsLive
                  ? node.activity.summary || "Starting subagent turn…"
                  : node.status === "hibernated"
                    ? "Session is hibernated. Send a message below to wake it transparently."
                    : node.status === "error" || node.status === "aborted"
                      ? "Use Retry below or send a new message."
                      : "Send a message below to start working with this session."}
            </div>
          </div>
        ) : (
          <div key={node.nodeId} class={`dv-timeline-list${slideCls}`}>
            {groupedEntries.map((entry) =>
              entry.kind === "exploration_group" ? (
                <ExplorationGroup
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
                  promptOrigin={
                    isNative || node.parent.kind === "agy"
                      ? "agy"
                      : node.parent.kind === "direct"
                        ? "direct"
                        : "node"
                  }
                  isInterstitial={Boolean(interstitialByIdx.get(entry.index))}
                  isTurnFinalAssistant={finalAssistantByIdx.has(entry.index)}
                  isArriveAgy={
                    entry.index === firstUserIdx &&
                    (arrivedOrigin === "agy" ||
                      (node.parent.kind !== "direct" && dir === "drill-in"))
                  }
                  turnUsage={turnUsageByIdx.get(entry.index)}
                  turnModel={turnModelByIdx.get(entry.index)}
                  allowUsage={allowNativeUsage}
                  dimMetaAck={isNative && Boolean(hasPriorSendMessageByIdx.get(entry.index))}
                  onOpenFile={onOpenFile}
                  onNotify={onNotify}
                />
              ),
            )}
            {showLiveTail && (
              <div class="dv-live-tail" aria-live="polite">
                <StatusLed
                  status={node.status}
                  activityKind={node.activity.kind}
                  isNative={isNative}
                  size="sm"
                />
                <span class="dv-live-tail-text dv-shimmer">{liveTailText}</span>
              </div>
            )}
          </div>
        )}

        {node.lastError && !showRecoveryBanner && (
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

      {showRecoveryBanner && (() => {
        const classified =
          node.status === "error"
            ? classifyNodeError(recoveryText, node.model)
            : null;
        return (
          <div
            class={`dv-recovery-banner is-${node.status}`}
            role="alert"
          >
            <StatusLed status={node.status} isNative={isNative} size="sm" />
            {classified?.badge ? (
              <span class="dv-err-badge">{classified.badge}</span>
            ) : null}
            <span class="dv-recovery-text" title={recoveryText}>
              {recoveryText}
            </span>
            {classified?.kind === "auth_expired" ? (
              <button
                type="button"
                class="dv-recovery-retry-btn"
                onClick={() => {
                  pendingComposerCommand.value = classified.provider
                    ? `/login ${classified.provider}`
                    : "/login";
                }}
                title="Re-authenticate provider credentials"
              >
                {classified.actionLabel || "Sign in"}
              </button>
            ) : onRetry && retryPrompt ? (
              <button
                type="button"
                class="dv-recovery-retry-btn"
                disabled={retrying}
                onClick={() => {
                  setRetrying(true);
                  onRetry(node.nodeId, retryPrompt);
                }}
                title="Retry last prompt with the current model"
              >
                {retrying ? "Retrying…" : "Retry"}
              </button>
            ) : null}
            <button
              type="button"
              class="dv-recovery-dismiss"
              onClick={() => setRecoveryDismissedKey(recoveryKey)}
              aria-label="Dismiss banner"
              title="Dismiss"
            >
              <CloseIcon size={12} />
            </button>
          </div>
        );
      })()}

      {showLatestPill && (
        <button
          type="button"
          class={`dv-latest-pill${nodeIsLive ? " is-live" : ""}${showRecoveryBanner ? " above-recovery" : ""}`}
          onClick={scrollToLatest}
          title={nodeIsLive ? "Jump to new output (⌘↓)" : "Jump to latest (⌘↓)"}
          aria-label="Jump to latest message"
        >
          <ArrowDownIcon size={15} />
          {nodeIsLive && <span class="dv-latest-dot" aria-hidden="true" />}
        </button>
      )}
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
  onRetry,
  onRetryWithModel,
  onForkNode,
  onForkNativeToPi,
  models = [],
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
  const isBeamSweeping = node ? Boolean(beamSweepIds.value[node.nodeId]) : false;
  const [renaming, setRenaming] = useState(false);
  const [renameDraft, setRenameDraft] = useState("");
  const [sibDropdownOpen, setSibDropdownOpen] = useState(false);
  const [forkOpen, setForkOpen] = useState(false);
  const [retryOpen, setRetryOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchMatchIdx, setSearchMatchIdx] = useState(0);
  const [searchMatchCount, setSearchMatchCount] = useState(0);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const siblingsRef = useRef<HTMLDivElement>(null);
  const sibDropdownRef = useRef<HTMLDivElement>(null);
  const forkRef = useRef<HTMLDivElement>(null);
  const retryRef = useRef<HTMLDivElement>(null);
  const deleteWrapRef = useRef<HTMLDivElement>(null);
  const detailRootRef = useRef<HTMLElement>(null);

  useEffect(() => {
    setRenaming(false);
    setSibDropdownOpen(false);
    setForkOpen(false);
    setRetryOpen(false);
    setConfirmDelete(false);
  }, [node?.nodeId]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        setSearchOpen(true);
        requestAnimationFrame(() => searchInputRef.current?.focus());
      } else if (e.key === "Escape" && searchOpen) {
        e.preventDefault();
        setSearchOpen(false);
        setSearchQuery("");
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [searchOpen]);

  useEffect(() => {
    const root = detailRootRef.current;
    if (!root) return;
    const turns = Array.from(root.querySelectorAll<HTMLElement>(".dv-turn, .dv-item"));
    if (!searchOpen) {
      for (const el of turns) {
        el.classList.remove("is-search-match", "is-search-current");
      }
      setSearchMatchCount(0);
      return;
    }
    const q = searchQuery.trim().toLowerCase();
    const matches: HTMLElement[] = [];
    for (const el of turns) {
      el.classList.remove("is-search-match", "is-search-current");
      if (q && (el.textContent ?? "").toLowerCase().includes(q)) {
        el.classList.add("is-search-match");
        matches.push(el);
      }
    }
    setSearchMatchCount(matches.length);
    if (matches.length > 0) {
      const idx = ((searchMatchIdx % matches.length) + matches.length) % matches.length;
      const cur = matches[idx];
      cur.classList.add("is-search-current");
      cur.scrollIntoView({ block: "center", behavior: "smooth" });
    }
  }, [searchOpen, searchQuery, searchMatchIdx]);

  const handleExportMarkdown = () => {
    if (!node) return;
    const stream = streamSignal.peek();
    const lines: string[] = [
      `# ${displayNodeName(node)}`,
      "",
      `- **Model:** ${node.model ?? "default"}${node.thinking ? ` (${node.thinking})` : ""}`,
      `- **Status:** ${node.status}`,
      `- **Workspace:** ${node.cwd}`,
      "",
    ];
    for (const it of stream?.items ?? []) {
      const heading =
        it.role === "user"
          ? "## User"
          : it.role === "assistant"
            ? `## Assistant${it.model ? ` (${shortModelLabel(it.model)})` : ""}`
            : `## ${it.role}`;
      lines.push(heading, "");
      for (const b of it.blocks) {
        if (b.type === "text") {
          lines.push(b.text, "");
        } else if (b.type === "thinking") {
          lines.push("<details><summary>Thinking</summary>\n", b.text, "\n</details>\n");
        } else if (b.type === "tool_call") {
          lines.push(`> **Tool:** \`${b.toolName}\` (${b.status})${b.filePath ? ` — \`${b.filePath}\`` : ""}`, "");
        } else if (b.type === "bash") {
          lines.push("```sh", `$ ${b.command}`, b.output.slice(0, 1200), "```", "");
        } else if (b.type === "system_notice") {
          lines.push(`> ${b.text}`, "");
        }
      }
      if (it.errorMessage) {
        lines.push(`> **Error:** ${it.errorMessage}`, "");
      }
    }
    const md = lines.join("\n");
    void copyTextToClipboard(md).then((ok) => {
      onNotify?.("info", ok ? "Exported timeline Markdown to clipboard" : "Copy failed");
    });
  };

  useEffect(() => {
    if (!confirmDelete) return;
    const onDown = (e: MouseEvent) => {
      if (deleteWrapRef.current && !deleteWrapRef.current.contains(e.target as Node)) {
        setConfirmDelete(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setConfirmDelete(false);
    };
    const timer = window.setTimeout(() => setConfirmDelete(false), 4000);
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [confirmDelete]);

  useEffect(() => {
    if (!forkOpen && !retryOpen) return;
    const onDown = (e: MouseEvent) => {
      if (forkOpen && forkRef.current && !forkRef.current.contains(e.target as Node)) {
        setForkOpen(false);
      }
      if (retryOpen && retryRef.current && !retryRef.current.contains(e.target as Node)) {
        setRetryOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setForkOpen(false);
        setRetryOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [forkOpen, retryOpen]);

  useEffect(() => {
    if (renaming && renameInputRef.current) {
      renameInputRef.current.focus();
      renameInputRef.current.select();
    }
  }, [renaming]);

  // Smoothly keep active sibling pill centered in the horizontal strip & track scroll fade edges
  const [sibScrollMask, setSibScrollMask] = useState<{ left: boolean; right: boolean }>({
    left: false,
    right: false,
  });
  const updateSibScrollMask = useCallback(() => {
    const strip = siblingsRef.current;
    if (!strip) return;
    const left = strip.scrollLeft > 2;
    const right = strip.scrollLeft + strip.clientWidth < strip.scrollWidth - 2;
    setSibScrollMask((prev) =>
      prev.left === left && prev.right === right ? prev : { left, right },
    );
  }, []);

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
    updateSibScrollMask();
    const raf = requestAnimationFrame(updateSibScrollMask);
    const t = window.setTimeout(updateSibScrollMask, 260);
    const ro =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(updateSibScrollMask)
        : null;
    ro?.observe(strip);
    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(t);
      ro?.disconnect();
    };
  }, [node?.nodeId, siblings.length, updateSibScrollMask]);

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

  // Quick-switch siblings via Ctrl+Tab / Ctrl+Shift+Tab
  useEffect(() => {
    if (siblings.length <= 1 || !node?.nodeId) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229 || renaming) return;
      const isCtrlTab =
        e.ctrlKey && !e.metaKey && !e.altKey && e.key === "Tab";
      if (!isCtrlTab) return;
      const idx = siblings.findIndex((s) => s.nodeId === node.nodeId);
      if (idx < 0) return;
      e.preventDefault();
      const delta = e.shiftKey ? -1 : 1;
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
              data-tip="Back to overview (Esc / ⌥[)"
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

  const isNative = isNativeNode(node);
  const nativeMeta = node.nativeMeta ?? null;

  const startRename = () => {
    if (isNative) return;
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

  const modelBadge = isNative
    ? (() => {
        const info = formatNativeModelMeta(node.model, node.nativeMeta?.subagentType);
        if (info.isFallback || !info.model) return null;
        return info.thinking ? `${info.model} · ${info.thinking}` : info.model;
      })()
    : node.model
      ? node.thinking && node.thinking !== "off"
        ? `${shortModelLabel(node.model)} · ${node.thinking}`
        : shortModelLabel(node.model)
      : shortModelLabel(node.model);

  const identityBadgesEl = (
    <div class="dv-identity">
      {modelBadge ? (
        <span
          class="dv-badge dv-badge-model"
          title={node.model ?? "Default model"}
        >
          {modelBadge}
        </span>
      ) : null}

      {isNative ? (
        <>
          <span class="dv-badge dv-badge-role is-native">Native</span>
          {node.nativeMeta?.subagentType ? (
            <span class="dv-badge dv-badge-mode">{node.nativeMeta.subagentType}</span>
          ) : null}
        </>
      ) : (
        <>
          {node.role ? (
            <span class={`dv-badge dv-badge-role is-${node.role}`}>
              {node.role === "worker" ? "Worker" : "Reviewer"}
            </span>
          ) : null}
          <span class={`dv-badge dv-badge-mode is-${node.mode}`}>
            {node.mode === "readonly" ? "Read Only" : "Write"}
          </span>
        </>
      )}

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

  const actionsEl = isNative ? (
    <div class="dv-actions">
      <button
        type="button"
        class="dv-icon-btn"
        onClick={() => {
          setSearchOpen((v) => !v);
          requestAnimationFrame(() => searchInputRef.current?.focus());
        }}
        aria-label="Search timeline"
        title="Search timeline (⌘F)"
      >
        <SearchIcon size={15} />
      </button>
      <button
        type="button"
        class="dv-icon-btn"
        onClick={handleExportMarkdown}
        aria-label="Export timeline as Markdown"
        title="Copy timeline as Markdown"
      >
        <ExportIcon size={15} />
      </button>
      {onForkNativeToPi ? (
        <button
          type="button"
          class="dv-icon-btn"
          onClick={() => onForkNativeToPi(node.nodeId)}
          aria-label={`Fork ${displayNodeName(node)} to Pi`}
          title="Fork conclusion to a ready Pi node"
        >
          <ForkIcon size={15} />
        </button>
      ) : null}
      <button
        type="button"
        class="dv-icon-btn dv-delete-btn"
        onClick={() => onDelete(node.nodeId)}
        aria-label={`Archive ${displayNodeName(node)}`}
        title="Archive to History → Native"
      >
        <ArchiveIcon size={15} />
      </button>
    </div>
  ) : (
    <div class="dv-actions">
      <button
        type="button"
        class="dv-icon-btn"
        onClick={() => {
          setSearchOpen((v) => !v);
          requestAnimationFrame(() => searchInputRef.current?.focus());
        }}
        aria-label="Search timeline"
        title="Search timeline (⌘F)"
      >
        <SearchIcon size={15} />
      </button>
      <button
        type="button"
        class="dv-icon-btn"
        onClick={handleExportMarkdown}
        aria-label="Export timeline as Markdown"
        title="Copy timeline as Markdown"
      >
        <ExportIcon size={15} />
      </button>
      {(node.status === "error" || node.status === "aborted") &&
      onRetryWithModel &&
      models.length > 0 ? (
        <div class="move-pop-wrap" ref={retryRef}>
          <button
            type="button"
            class="dv-icon-btn"
            title="Retry with another model"
            aria-label="Retry with model"
            aria-haspopup="menu"
            aria-expanded={retryOpen}
            onClick={() => setRetryOpen((v) => !v)}
          >
            <RetryIcon size={15} />
          </button>
          {retryOpen ? (
            <div class="move-popover" role="menu">
              {models.slice(0, 12).map((m) => (
                <button
                  key={m.id}
                  type="button"
                  class="move-pop-item"
                  onClick={() => {
                    setRetryOpen(false);
                    onRetryWithModel(node.nodeId, m.id);
                  }}
                >
                  <BrandIcon brand={m.brand} size={13} />
                  <span>{shortModelLabel(m.id)}</span>
                </button>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}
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

      <div class="dv-delete-wrap" ref={deleteWrapRef}>
        {confirmDelete ? (
          <div class="pi-del-confirm-icons">
            <button
              type="button"
              class="pi-del-cancel-btn"
              title="Cancel delete"
              aria-label="Cancel delete"
              onClick={() => setConfirmDelete(false)}
            >
              <CloseIcon size={13} />
            </button>
            <button
              type="button"
              class="pi-del-confirm-pill"
              onClick={() => {
                setConfirmDelete(false);
                onDelete(node.nodeId);
              }}
            >
              Confirm
            </button>
          </div>
        ) : (
          <button
            type="button"
            class="dv-icon-btn dv-delete-btn"
            onClick={() => setConfirmDelete(true)}
            aria-label={`Delete @${node.handle}`}
            title="Delete node from board"
          >
            <TrashIcon size={16} />
          </button>
        )}
      </div>
    </div>
  );

  return (
    <section
      ref={detailRootRef}
      class={`dv-root${isBeamSweeping ? " is-beam-sweeping" : ""}`}
      aria-label={`Detail view for @${node.handle}`}
    >
      {hideSiblings ? (
        <header class="dv-header is-single-row">
          <div class="dv-single-row">
            <button
              type="button"
              class="dv-icon-btn dv-back-icon-btn"
              onClick={onBack}
              aria-label="Back to overview"
              data-tip="Back to overview (Esc / ⌥[)"
            >
              <BackIcon size={16} />
            </button>
            <div class="dv-active-title">
              <StatusLed
                status={node.status}
                activityKind={node.activity.kind}
                isNative={isNative}
                size="sm"
              />
              {isNative ? (
                <span class="dv-active-brand">
                  <AntigravityHubIcon size={16} />
                </span>
              ) : renderBrandIcon ? (
                <span class="dv-active-brand">
                  {renderBrandIcon(node.brand, 16)}
                </span>
              ) : null}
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
                  title={
                    isNative
                      ? `${displayNodeName(node)} · native AGY subagent (read-only)`
                      : `@${node.handle} · double-click to rename`
                  }
                  onDblClick={isNative ? undefined : startRename}
                >
                  {displayNodeName(node)}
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
              data-tip="Back to overview (Esc / ⌥[)"
            >
              <BackIcon size={16} />
            </button>

            <div
              class={`dv-siblings-wrap${sibScrollMask.left ? " has-scroll-left" : ""}${sibScrollMask.right ? " has-scroll-right" : ""}`}
            >
              <div
                ref={siblingsRef}
                class="dv-siblings"
                role="tablist"
                aria-label="Board subagents"
                onScroll={updateSibScrollMask}
                onWheel={(e) => {
                  const strip = siblingsRef.current;
                  if (!strip) return;
                  if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
                    strip.scrollLeft += e.deltaY;
                    updateSibScrollMask();
                    e.preventDefault();
                  }
                }}
              >
                {siblings.map((sib) => {
                  const active = sib.nodeId === node.nodeId;
                  const sibIsNative = isNativeNode(sib);
                  const sibLabel = displayNodeName(sib);
                  if (active && renaming && !sibIsNative) {
                    return (
                      <div key={sib.nodeId} class="dv-sib-pill is-active is-renaming">
                        <StatusLed
                          status={sib.status}
                          activityKind={sib.activity.kind}
                          isNative={sibIsNative}
                          size="sm"
                        />
                        {renderBrandIcon && (
                          <span class="dv-sib-brand">
                            {renderBrandIcon(sib.brand, 15)}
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
                      onDblClick={active && !sibIsNative ? startRename : undefined}
                      title={
                        sibIsNative
                          ? `${sibLabel} · native read-only (${sib.status})`
                          : active
                            ? `@${sib.handle} · double-click to rename`
                            : `@${sib.handle} · ${shortModelLabel(sib.model)} (${sib.status})`
                      }
                    >
                      <StatusLed
                        status={sib.status}
                        activityKind={sib.activity.kind}
                        isNative={sibIsNative}
                        size="sm"
                      />
                      {sibIsNative ? (
                        <span class="dv-sib-brand">
                          <AntigravityHubIcon size={15} />
                        </span>
                      ) : renderBrandIcon ? (
                        <span class="dv-sib-brand">
                          {renderBrandIcon(sib.brand, 15)}
                        </span>
                      ) : null}
                      <span class="dv-sib-handle">{sibLabel}</span>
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
                  data-tip="Switch conversation (Ctrl+Tab)"
                  onClick={() => setSibDropdownOpen((prev) => !prev)}
                >
                  <span>{siblings.length}</span>
                  <ChevronIcon size={13} direction={sibDropdownOpen ? "up" : "down"} />
                </button>

                {sibDropdownOpen && (
                  <div class="dv-sib-dropdown" role="listbox" aria-label="All subagents">
                    {siblings.map((sib) => {
                      const active = sib.nodeId === node.nodeId;
                      const sibIsNative = isNativeNode(sib);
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
                            isNative={sibIsNative}
                            size="sm"
                          />
                          {sibIsNative
                            ? <AntigravityHubIcon size={15} />
                            : renderBrandIcon && renderBrandIcon(sib.brand, 15)}
                          <span class="dv-sib-dd-handle">{displayNodeName(sib)}</span>
                          {sibIsNative ? (
                            <span class="dv-badge dv-badge-role is-native">Native</span>
                          ) : sib.role ? (
                            <span class={`dv-badge dv-badge-role is-${sib.role}`}>
                              {sib.role === "worker" ? "Worker" : "Reviewer"}
                            </span>
                          ) : null}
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

      {searchOpen ? (
        <div class="dv-search-bar" role="search">
          <SearchIcon size={13} />
          <input
            ref={searchInputRef}
            type="text"
            class="dv-search-input"
            value={searchQuery}
            placeholder="Search timeline… (Enter next, Esc close)"
            onInput={(e) => {
              setSearchQuery((e.target as HTMLInputElement).value);
              setSearchMatchIdx(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                setSearchMatchIdx((i) => i + (e.shiftKey ? -1 : 1));
              } else if (e.key === "Escape") {
                e.preventDefault();
                setSearchOpen(false);
                setSearchQuery("");
              }
            }}
          />
          {searchQuery.trim().length > 0 ? (
            <>
              <span class="dv-search-count">
                {searchMatchCount > 0
                  ? `${(((searchMatchIdx % searchMatchCount) + searchMatchCount) % searchMatchCount) + 1} / ${searchMatchCount}`
                  : "0 / 0"}
              </span>
              <button
                type="button"
                class="dv-search-nav-btn"
                disabled={searchMatchCount === 0}
                aria-label="Previous match"
                title="Previous match (Shift+Enter)"
                onClick={() => setSearchMatchIdx((i) => i - 1)}
              >
                ↑
              </button>
              <button
                type="button"
                class="dv-search-nav-btn"
                disabled={searchMatchCount === 0}
                aria-label="Next match"
                title="Next match (Enter)"
                onClick={() => setSearchMatchIdx((i) => i + 1)}
              >
                ↓
              </button>
            </>
          ) : null}
          <button
            type="button"
            class="dv-search-close"
            aria-label="Close search"
            onClick={() => {
              setSearchOpen(false);
              setSearchQuery("");
            }}
          >
            <CloseIcon size={13} />
          </button>
        </div>
      ) : null}

      <DetailTimeline
        node={node}
        streamSignal={streamSignal}
        loading={loading}
        onRetry={isNative ? undefined : onRetry}
        onOpenFile={onOpenFile}
        onOpenExternal={onOpenExternal}
        onNotify={onNotify}
      />

      {isNative && (
        <footer class="dv-native-footer" role="status">
          <span class="dv-native-footer-left">
            <AntigravityHubIcon size={13} />
            <span>Read-only transcript</span>
          </span>
          <span
            class={`dv-native-footer-source${nativeMeta?.dataSource === "child_transcript" ? " is-live" : " is-degraded"}`}
            title={nativeMeta?.degradedReason ?? "Synced from local child transcript"}
          >
            {nativeMeta?.dataSource === "child_transcript"
              ? "Live transcript"
              : nativeMeta?.dataSource === "hooks_only"
                ? "Hooks only · transcript unavailable"
                : "Parent summary · child transcript unavailable"}
          </span>
        </footer>
      )}
    </section>
  );
}
