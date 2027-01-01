import {
  McpHostClient,
  applyDocumentTheme,
  applyHostFonts,
  applyHostStyleVariables,
  type McpUiHostCapabilities,
  type McpUiHostContext,
} from "./mcp-host";
import type {
  AgentNodeSummary,
  NodeDetailStream,
  PiOpenHint,
  UiBootstrapRequest,
  UiBootstrapResponse,
  UiDispatchRequest,
  UiDispatchResponse,
  UiEventsRequest,
  UiEventsResponse,
} from "./types";

export type DisplaySurface = "aux_pane" | "global";

export function formatContextPct(
  contextPct: number | null | undefined,
  tokenTotal?: number | null,
  withSuffix = true,
): string | null {
  if (contextPct == null || !Number.isFinite(contextPct)) return null;
  const rounded = Math.round(contextPct);
  if (rounded === 0 && (contextPct > 0 || (tokenTotal != null && tokenTotal > 0))) {
    return withSuffix ? "<1% ctx" : "<1%";
  }
  return withSuffix ? `${rounded}% ctx` : `${rounded}%`;
}

export interface AgyPillBlock {
  nodeId: string;
  handle: string;
  shortModel: string;
  preview160: string;
  formattedContext: string;
}

export interface ConnectAppHandlers {
  onHostContext?: (
    ctx: McpUiHostContext,
    surface: DisplaySurface,
    capabilities: McpUiHostCapabilities | undefined,
  ) => void;
  onOpenHint?: (hint: PiOpenHint) => void;
  onToolCancelled?: (reason?: string) => void;
}

export interface ConnectedAppInfo {
  app: McpHostClient;
  hostContext: McpUiHostContext | undefined;
  hostCapabilities: McpUiHostCapabilities | undefined;
  surface: DisplaySurface;
}

let appInstance: McpHostClient | null = null;
let connected = false;
let currentSurface: DisplaySurface = "aux_pane";
let activeHandlers: ConnectAppHandlers = {};

function detectSurface(
  ctx: McpUiHostContext | undefined,
  caps: McpUiHostCapabilities | undefined,
): DisplaySurface {
  const rec = ctx as Record<string, unknown> | undefined;
  if (rec) {
    const rawSurface =
      typeof rec.surface === "string"
        ? rec.surface
        : typeof rec.entrypoint === "string"
          ? rec.entrypoint
          : undefined;
    if (rawSurface === "global") return "global";
    if (rawSurface === "aux_pane") return "aux_pane";
  }
  if (caps && !caps.message && !caps.updateModelContext) {
    return "global";
  }
  return "aux_pane";
}

function applyHostStyling(ctx: McpUiHostContext | undefined): void {
  if (!ctx) return;
  if (ctx.theme) {
    applyDocumentTheme(ctx.theme);
  }
  if (ctx.styles?.variables) {
    applyHostStyleVariables(ctx.styles.variables);
  }
  if (ctx.styles?.css?.fonts) {
    applyHostFonts(ctx.styles.css.fonts);
  }
}

function parseOpenHintFromRecord(raw: unknown): PiOpenHint | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const boardId =
    typeof obj.boardId === "string"
      ? obj.boardId
      : typeof obj.conversation_id === "string"
        ? obj.conversation_id
        : typeof obj.conversationId === "string"
          ? obj.conversationId
          : "";
  const workspaceCwd =
    typeof obj.workspaceCwd === "string"
      ? obj.workspaceCwd
      : typeof obj.workspace_cwd === "string"
        ? obj.workspace_cwd
        : undefined;
  const focusNodeId =
    typeof obj.focusNodeId === "string"
      ? obj.focusNodeId
      : typeof obj.focus_node_id === "string"
        ? obj.focus_node_id
        : undefined;
  const focusHandle =
    typeof obj.focusHandle === "string"
      ? obj.focusHandle
      : typeof obj.focus_handle === "string"
        ? obj.focus_handle
        : undefined;

  const conversationId =
    typeof obj.conversation_id === "string" && obj.conversation_id
      ? obj.conversation_id
      : typeof obj.conversationId === "string" && obj.conversationId
        ? obj.conversationId
        : undefined;

  if (!boardId && !workspaceCwd && !focusNodeId && !focusHandle) {
    return null;
  }
  return {
    boardId,
    ...(conversationId ? { conversationId } : {}),
    ...(workspaceCwd ? { workspaceCwd } : {}),
    ...(focusNodeId ? { focusNodeId } : {}),
    ...(focusHandle ? { focusHandle } : {}),
  };
}

function extractOpenHintFromToolResult(result: {
  structuredContent?: Record<string, unknown>;
  content?: Array<{ type: string; text?: string }>;
}): PiOpenHint | null {
  if (result.structuredContent) {
    const parsed = parseOpenHintFromRecord(result.structuredContent);
    if (parsed) return parsed;
  }
  if (Array.isArray(result.content)) {
    for (const block of result.content) {
      if (block.type === "text" && typeof block.text === "string") {
        const trimmed = block.text.trim();
        if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
          try {
            const parsed = parseOpenHintFromRecord(JSON.parse(trimmed));
            if (parsed) return parsed;
          } catch {
            // Non-JSON summary text; ignore
          }
        }
      }
    }
  }
  return null;
}

export async function connectApp(
  handlers: ConnectAppHandlers = {},
): Promise<ConnectedAppInfo> {
  activeHandlers = { ...activeHandlers, ...handlers };

  if (appInstance && connected) {
    const ctx = appInstance.getHostContext();
    const caps = appInstance.getHostCapabilities();
    currentSurface = detectSurface(ctx, caps);
    if (ctx) {
      activeHandlers.onHostContext?.(ctx, currentSurface, caps);
    }
    return {
      app: appInstance,
      hostContext: ctx,
      hostCapabilities: caps,
      surface: currentSurface,
    };
  }

  const app = new McpHostClient({ name: "Pi Slice", version: "0.4.0" }, {}, { autoResize: false });
  appInstance = app;

  // Register notification handlers BEFORE connect() so initial host events are never missed.
  app.onhostcontextchanged = (ctx) => {
    const merged: McpUiHostContext = {
      ...(app.getHostContext() ?? {}),
      ...ctx,
    };
    applyHostStyling(merged);
    const caps = app.getHostCapabilities();
    currentSurface = detectSurface(merged, caps);
    activeHandlers.onHostContext?.(merged, currentSurface, caps);
  };

  app.ontoolinput = (params) => {
    const hint = parseOpenHintFromRecord(params.arguments);
    if (hint) {
      activeHandlers.onOpenHint?.(hint);
    }
  };

  app.ontoolresult = (result) => {
    const hint = extractOpenHintFromToolResult(
      result as {
        structuredContent?: Record<string, unknown>;
        content?: Array<{ type: string; text?: string }>;
      },
    );
    if (hint) {
      activeHandlers.onOpenHint?.(hint);
    }
  };

  app.ontoolcancelled = (params) => {
    activeHandlers.onToolCancelled?.(params.reason);
  };

  await app.connect();
  connected = true;

  const ctx = app.getHostContext();
  const caps = app.getHostCapabilities();
  applyHostStyling(ctx);
  currentSurface = detectSurface(ctx, caps);

  if (ctx) {
    activeHandlers.onHostContext?.(ctx, currentSurface, caps);
  }

  return {
    app,
    hostContext: ctx,
    hostCapabilities: caps,
    surface: currentSurface,
  };
}

export function getApp(): McpHostClient | null {
  return appInstance;
}

export function isAppConnected(): boolean {
  return connected && appInstance !== null;
}

export function getHostCapabilities(): McpUiHostCapabilities | undefined {
  return appInstance?.getHostCapabilities();
}

export function getHostContext(): McpUiHostContext | undefined {
  return appInstance?.getHostContext();
}

export function getDisplaySurface(): DisplaySurface {
  return currentSurface;
}

export function canUpdateModelContext(): boolean {
  if (!connected || !appInstance) return false;
  return Boolean(appInstance.getHostCapabilities()?.updateModelContext);
}

export function canSendMessage(): boolean {
  if (!connected || !appInstance) return false;
  return Boolean(appInstance.getHostCapabilities()?.message);
}

/** Sends a plain user chat message to the host agent (requires `message` capability). */
export async function sendChatMessage(text: string): Promise<void> {
  const app = requireApp();
  if (!app.getHostCapabilities()?.message) {
    throw new Error("Sending messages to Antigravity is unavailable in this view.");
  }
  const result = await app.sendMessage({
    role: "user",
    content: [{ type: "text", text }],
  });
  if (result.isError) {
    throw new Error("Antigravity declined the message request.");
  }
}

function requireApp(): McpHostClient {
  if (!appInstance || !connected) {
    throw new Error("Pi Slice host bridge is not connected.");
  }
  return appInstance;
}

function extractToolPayload<T>(result: {
  isError?: boolean;
  structuredContent?: Record<string, unknown>;
  content?: Array<{ type: string; text?: string }>;
}): T {
  const firstText = Array.isArray(result.content)
    ? result.content.find((b) => b.type === "text" && typeof b.text === "string")?.text
    : undefined;

  if (result.isError) {
    throw new Error(firstText || "Server tool execution failed.");
  }

  if (result.structuredContent !== undefined) {
    return result.structuredContent as unknown as T;
  }

  if (firstText) {
    try {
      return JSON.parse(firstText) as T;
    } catch {
      throw new Error(`Invalid JSON payload returned by server tool: ${firstText.slice(0, 160)}`);
    }
  }

  throw new Error("Server tool returned an empty response.");
}

async function callAppTool<T>(
  name: string,
  args: Record<string, unknown>,
  timeoutMs?: number,
): Promise<T> {
  const app = requireApp();
  const result = await app.callServerTool(
    { name, arguments: args },
    timeoutMs ? { timeout: timeoutMs } : undefined,
  );
  return extractToolPayload<T>(
    result as {
      isError?: boolean;
      structuredContent?: Record<string, unknown>;
      content?: Array<{ type: string; text?: string }>;
    },
  );
}

export async function callUiBootstrap(
  req: UiBootstrapRequest = {},
): Promise<UiBootstrapResponse> {
  return callAppTool<UiBootstrapResponse>(
    "ui_bootstrap",
    req as Record<string, unknown>,
    20_000,
  );
}

export async function callUiEvents(
  req: UiEventsRequest,
): Promise<UiEventsResponse> {
  const waitMs = req.waitMs ?? 25_000;
  return callAppTool<UiEventsResponse>(
    "ui_events",
    req as unknown as Record<string, unknown>,
    waitMs + 15_000,
  );
}

export async function callUiDispatch(
  req: UiDispatchRequest,
): Promise<UiDispatchResponse> {
  return callAppTool<UiDispatchResponse>(
    "ui_dispatch",
    req as unknown as Record<string, unknown>,
    30_000,
  );
}

export function shortModelName(model: string | null | undefined): string {
  if (!model) return "default";
  const slashIdx = model.lastIndexOf("/");
  const base = slashIdx >= 0 ? model.slice(slashIdx + 1) : model;
  return base.trim() || "default";
}

const NATIVE_MODEL_TIER_MAP: Record<string, string> = {
  pro: "pro tier",
  flash: "flash tier",
  flash_lite: "flash-lite tier",
  "flash-lite": "flash-lite tier",
};

const KNOWN_NATIVE_SUBAGENT_TYPES = new Set([
  "research",
  "image-generator",
  "browser",
  "self",
]);

/** Filters placeholder native model names (`inherit`/`default`/`auto`) and subagent types mistaken as models, and normalizes enum labels like `Gemini Carbon (High)` -> `gemini-carbon · high`. */
export function formatNativeModelMeta(
  model: string | null | undefined,
  fallbackType?: string | null,
): { model: string; thinking: string | null; isFallback: boolean; isTier?: boolean } {
  const raw = model?.trim() ?? "";
  const lower = raw.toLowerCase();
  const fallbackTrim = fallbackType?.trim() || "";
  const fallbackLow = fallbackTrim.toLowerCase();

  if (
    !raw ||
    lower === "inherit" ||
    lower === "default" ||
    lower === "auto" ||
    lower === "agy-native" ||
    (fallbackLow.length > 0 && lower === fallbackLow) ||
    KNOWN_NATIVE_SUBAGENT_TYPES.has(lower)
  ) {
    return {
      model: fallbackTrim || "subagent",
      thinking: null,
      isFallback: true,
    };
  }

  const tierLabel = NATIVE_MODEL_TIER_MAP[lower];
  if (tierLabel) {
    return { model: tierLabel, thinking: null, isFallback: false, isTier: true };
  }

  const slashIdx = raw.lastIndexOf("/");
  const base = (slashIdx >= 0 ? raw.slice(slashIdx + 1) : raw).trim();
  const parenMatch = /^(.+?)\s*\(([^)]+)\)\s*$/.exec(base);
  if (parenMatch) {
    const stem = parenMatch[1]
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9.]+/g, "-")
      .replace(/^-+|-+$/g, "");
    const tier = parenMatch[2].trim().toLowerCase() || null;
    return {
      model: stem || fallbackTrim || "subagent",
      thinking: tier,
      isFallback: !stem,
    };
  }
  if (/\s/.test(base)) {
    const slug = base
      .toLowerCase()
      .replace(/[^a-z0-9.]+/g, "-")
      .replace(/^-+|-+$/g, "");
    return {
      model: slug || fallbackTrim || "subagent",
      thinking: null,
      isFallback: !slug,
    };
  }
  return { model: base, thinking: null, isFallback: false };
}

function collapseWhitespace(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

function truncateText(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text;
  return `${text.slice(0, Math.max(0, maxChars - 1)).trimEnd()}…`;
}

function extractLatestAssistantText(stream?: NodeDetailStream | null): string | null {
  if (!stream || stream.items.length === 0) return null;
  for (let i = stream.items.length - 1; i >= 0; i -= 1) {
    const item = stream.items[i];
    if (item.role !== "assistant") continue;
    const textParts: string[] = [];
    for (const block of item.blocks) {
      if (block.type === "text" && block.text.trim()) {
        textParts.push(block.text.trim());
      }
    }
    if (textParts.length > 0) {
      return textParts.join("\n\n");
    }
  }
  return null;
}

export function buildAgyPillBlock(
  node: AgentNodeSummary,
  stream?: NodeDetailStream | null,
): AgyPillBlock {
  const shortModel = shortModelName(node.model);
  const roleLabel = node.role ? node.role.toUpperCase() : "DIRECT";
  const modeLabel = node.mode === "readonly" ? "RO" : "WRITE";
  const modelSpec =
    node.thinking && node.thinking !== "off"
      ? `${shortModel}:${node.thinking}`
      : shortModel;

  const headerParts = [roleLabel, modelSpec, modeLabel];
  if (node.worktree && !node.worktree.mergedOrCleaned) {
    headerParts.push(`worktree: ${node.worktree.branch} @ ${node.worktree.path}`);
  }

  const lines: string[] = [`@${node.handle} [${headerParts.join(" · ")}]`];

  const brief = node.taskBrief.trim() || node.title.trim();
  if (brief) {
    lines.push(`Task: ${truncateText(collapseWhitespace(brief), 240)}`);
  }

  if (node.interventions.length > 0) {
    lines.push(`Human notes: ${node.interventions.join("; ")}`);
  }

  const streamText = extractLatestAssistantText(stream);
  const conclusion =
    streamText ||
    node.conclusionPreview?.trim() ||
    node.lastError?.trim() ||
    node.activity.summary.trim() ||
    `Status: ${node.status}`;

  lines.push("");
  lines.push(truncateText(conclusion, 8000));

  if (node.touchedFiles.length > 0) {
    lines.push("");
    const shownFiles = node.touchedFiles.slice(0, 12).join(", ");
    const overflow =
      node.touchedFiles.length > 12
        ? ` (+${node.touchedFiles.length - 12} more)`
        : "";
    lines.push(`Touched files: ${shownFiles}${overflow}`);
  }

  if (node.diffStat) {
    lines.push(`Diff: ${collapseWhitespace(node.diffStat)}`);
  }

  const previewSource =
    node.conclusionPreview?.trim() ||
    streamText ||
    node.activity.summary.trim() ||
    brief ||
    `@${node.handle} (${node.status})`;

  return {
    nodeId: node.nodeId,
    handle: node.handle,
    shortModel,
    preview160: truncateText(collapseWhitespace(previewSource), 160),
    formattedContext: lines.join("\n"),
  };
}

export async function dockNodesToAgyPill(blocks: AgyPillBlock[]): Promise<void> {
  const app = requireApp();
  const caps = app.getHostCapabilities();
  if (!caps?.updateModelContext) {
    throw new Error("Antigravity context docking is unavailable in this view.");
  }

  if (blocks.length === 0) {
    await app.updateModelContext({ content: [] });
    return;
  }

  await app.updateModelContext({
    content: blocks.map((b) => ({
      type: "text" as const,
      text: b.formattedContext,
      _meta: {
        "com.google.antigravity/ui": {
          label: `@${b.handle} · ${b.shortModel}`,
          description: b.preview160,
          ...(blocks.length > 1
            ? { group: { label: `Pi Subagents (${blocks.length})` } }
            : {}),
        },
      },
    })),
  });
}

export async function sendToAgyWithPill(
  blocks: AgyPillBlock[],
  shortMessage: string,
): Promise<void> {
  const app = requireApp();
  const caps = app.getHostCapabilities();

  if (blocks.length > 0 && caps?.updateModelContext) {
    await dockNodesToAgyPill(blocks);
  }

  if (!caps?.message) {
    throw new Error("Sending messages to Antigravity is unavailable in this view.");
  }

  const trimmed = shortMessage.trim();
  const text =
    trimmed ||
    (blocks.length === 1
      ? `Review @${blocks[0].handle}'s summary attached above.`
      : `Review the ${blocks.length} attached Pi subagent summaries.`);

  const result = await app.sendMessage({
    role: "user",
    content: [{ type: "text", text }],
  });

  if (result.isError) {
    throw new Error("Antigravity declined the message request.");
  }
}

function stripFileLineAnchor(rawPath: string): string {
  let cleaned = rawPath.trim();
  if (cleaned.startsWith("file://")) {
    cleaned = cleaned.replace(/^file:\/\//, "");
    try {
      cleaned = decodeURIComponent(cleaned);
    } catch {
      // Keep as-is if already unencoded
    }
  }
  // Remove #L10 or #L10-L20 GitHub/IDE anchors
  cleaned = cleaned.replace(/#L\d+(?:C\d+)?(?:-L?\d+(?:C\d+)?)?$/i, "");
  // Remove trailing :line or :line:col (preserve Windows drive letter C:\)
  cleaned = cleaned.replace(/(?<!^[A-Za-z]):\d+(?::\d+)?$/, "");
  return cleaned;
}

function normalizePosixPath(input: string): string {
  const isAbs = input.startsWith("/");
  const segments = input.split("/");
  const out: string[] = [];
  for (const seg of segments) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") {
        out.pop();
      } else if (!isAbs) {
        out.push("..");
      }
    } else {
      out.push(seg);
    }
  }
  return (isAbs ? "/" : "") + out.join("/");
}

export function resolveFileUri(
  absOrRelPath: string,
  workspaceCwd?: string,
): string | null {
  const stripped = stripFileLineAnchor(absOrRelPath).replace(/\\/g, "/");
  if (!stripped) return null;

  let resolved: string;
  if (stripped.startsWith("/") || /^[A-Za-z]:\//.test(stripped)) {
    resolved = stripped.startsWith("/")
      ? normalizePosixPath(stripped)
      : `/${stripped}`;
  } else if (workspaceCwd) {
    const base = workspaceCwd.replace(/\\/g, "/").replace(/\/+$/, "");
    const joined = `${base}/${stripped}`;
    resolved = joined.startsWith("/")
      ? normalizePosixPath(joined)
      : `/${normalizePosixPath(joined)}`;
  } else {
    return null;
  }

  const encoded = resolved
    .split("/")
    .map((seg, idx) => (idx === 1 && /^[A-Za-z]:$/.test(seg) ? seg : encodeURIComponent(seg)))
    .join("/");

  return `file://${encoded.startsWith("/") ? encoded : `/${encoded}`}`;
}

export async function openFileInSidePane(
  absOrRelPath: string,
  workspaceCwd?: string,
): Promise<void> {
  const uri = resolveFileUri(absOrRelPath, workspaceCwd);
  if (!uri || !appInstance || !connected) return;

  try {
    await appInstance.request({
      method: "com.google.antigravity/toggle-aux-pane",
      params: { tabType: "fileView", uri },
    });
  } catch {
    // Gracefully ignore hosts without toggle-aux-pane (-32601) or global surface
  }
}

export async function openExternalUrl(url: string): Promise<void> {
  const trimmed = url.trim();
  if (!/^https?:\/\//i.test(trimmed)) return;

  if (appInstance && connected && appInstance.getHostCapabilities()?.openLinks) {
    try {
      const res = await appInstance.openLink({ url: trimmed });
      if (!res.isError) return;
    } catch {
      // Fall through to safe window.open fallback
    }
  }

  try {
    window.open(trimmed, "_blank", "noopener,noreferrer");
  } catch {
    // Blocked by iframe sandbox; nothing more to do
  }
}
