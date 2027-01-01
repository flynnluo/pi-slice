import type { ComponentChildren } from "preact";
import { useCallback, useEffect, useMemo, useRef, useState } from "preact/hooks";
import { formatContextPct } from "../bridge";
import { requestNav } from "../navKeys";
import { CloseIcon, ComposerStopIcon, ProviderIcon, SendArrowIcon } from "../icons";
import { authState, agyConversations, clockNow, isNativeNode, pendingComposerCommand } from "../store/board";
import type {
  AgentNodeSummary,
  AgentRole,
  AuthProviderInfo,
  BoardListEntry,
  ExecMode,
  ModelCatalogEntry,
  NodeStatus,
  PiSlashCommandEntry,
  ProviderBrand,
  SessionStatsInfo,
  SessionTreeEntry,
  ThinkingEffort,
  UiDispatchRequest,
  UiDispatchResponse,
  UiImageAttachment,
} from "../types";
import { DiffView } from "../views/DiffView";
import {
  CommandPalette,
  SLASH_COMMANDS,
  THINKING_LEVELS,
  snapEffortForModel,
  type PaletteItem,
  type PaletteMode,
} from "./CommandPalette";

export interface CliComposerProps {
  activeView: "overview" | "detail";
  activeNode: AgentNodeSummary | null;
  nodes: AgentNodeSummary[];
  models: ModelCatalogEntry[];
  scopedModels?: string[];
  boards?: BoardListEntry[];
  currentBoardId?: string;
  piCommands?: PiSlashCommandEntry[];
  defaultModel: string | null;
  defaultThinking: ThinkingEffort | null;
  workspaceCwd: string;
  prefillCommand?: { text: string; seq: number } | null;
  onDispatch: (req: UiDispatchRequest) => Promise<UiDispatchResponse>;
  onBeamToAgy: (nodeIds: string[]) => Promise<void>;
  onSendToAgy: (nodeIds: string[], shortMessage: string) => Promise<void>;
  onOpenHistory: () => void;
  onOpenGlobal?: () => void;
  onOpenExternal?: (url: string) => void;
  onSelectNode: (nodeId: string) => void;
  onBackToOverview?: () => void;
  onNotify?: (level: "info" | "warning" | "error", msg: string) => void;
  renderBrandIcon?: (brand: ProviderBrand, size?: number) => ComponentChildren;
}

interface PaletteState {
  open: boolean;
  mode: PaletteMode;
  items: PaletteItem[];
}

interface TargetInfo {
  glyph: string;
  kind: "new" | "node" | "all" | "agy" | "cmd" | "bash";
  targetNode: AgentNodeSummary | null;
  targetRunning: boolean;
}

const MAX_HISTORY = 100;
const MAX_IMAGES = 6;
const MAX_IMAGE_BYTES = 8 * 1024 * 1024;

function isRunningStatus(status: NodeStatus): boolean {
  return status === "spawning" || status === "running" || status === "compacting";
}

function isSettledStatus(status: NodeStatus): boolean {
  return (
    status === "idle" ||
    status === "hibernated" ||
    status === "aborted" ||
    status === "error"
  );
}

function isThinkingEffort(raw: string): raw is ThinkingEffort {
  return (THINKING_LEVELS as readonly string[]).includes(raw.toLowerCase());
}

function parseModelAndThinking(spec: string): {
  model: string;
  thinking?: ThinkingEffort;
} {
  const colonIdx = spec.lastIndexOf(":");
  if (colonIdx > 0) {
    const tail = spec.slice(colonIdx + 1).trim().toLowerCase();
    if (isThinkingEffort(tail)) {
      return {
        model: spec.slice(0, colonIdx).trim(),
        thinking: tail,
      };
    }
  }
  return { model: spec.trim() };
}

function shortModelName(model: string | null | undefined): string {
  if (!model) return "";
  const idx = model.lastIndexOf("/");
  return idx >= 0 ? model.slice(idx + 1) : model;
}

function formatNumber(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

function formatElapsedShort(startedAt: number | null, now: number): string {
  if (!startedAt) return "0s";
  const sec = Math.max(0, Math.floor((now - startedAt) / 1000));
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  const rem = sec % 60;
  if (min < 60) return rem > 0 ? `${min}m ${rem}s` : `${min}m`;
  const hr = Math.floor(min / 60);
  return `${hr}h ${min % 60}m`;
}

/** Isolated 1s clock subscriber so elapsed ticks never re-render CliComposer. */
function DetailElapsedTime({ startedAt }: { startedAt: number | null }) {
  return <span class="cli-status-elapsed">{formatElapsedShort(startedAt, clockNow.value)}</span>;
}

function formatDetailPhase(
  node: AgentNodeSummary,
): {
  label: string;
  tone:
    | "thinking"
    | "compacting"
    | "streaming"
    | "tool"
    | "idle"
    | "hibernated"
    | "aborted"
    | "error";
} {
  if (node.status === "spawning") return { label: "Starting…", tone: "thinking" };
  if (node.status === "compacting") return { label: "Compacting…", tone: "compacting" };
  if (node.status === "running") {
    const kind = node.activity.kind;
    if (kind === "streaming") return { label: "Responding…", tone: "streaming" };
    if (kind === "bash") return { label: "Running shell…", tone: "tool" };
    if (kind === "peer") return { label: "Syncing peer…", tone: "tool" };
    if (kind === "tool") {
      const cleaned = (node.activity.summary || "")
        .replace(/`/g, "")
        .replace(/^calling\s+/i, "")
        .replace(/\s+/g, " ")
        .trim();
      const label = cleaned
        ? cleaned.length > 34
          ? `${cleaned.slice(0, 33)}…`
          : cleaned
        : "Running tool…";
      return { label, tone: "tool" };
    }
    return { label: "Thinking…", tone: "thinking" };
  }
  if (node.status === "idle") return { label: "Ready", tone: "idle" };
  if (node.status === "hibernated") return { label: "Sleeping", tone: "hibernated" };
  if (node.status === "aborted") return { label: "Aborted", tone: "aborted" };
  return { label: "Error", tone: "error" };
}

async function copyText(text: string): Promise<boolean> {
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

function readBlobAsBase64(file: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const res = typeof reader.result === "string" ? reader.result : "";
      const comma = res.indexOf(",");
      resolve(comma >= 0 ? res.slice(comma + 1) : res);
    };
    reader.onerror = () => reject(new Error("Failed to read image blob"));
    reader.readAsDataURL(file);
  });
}

function derivePalette(
  text: string,
  dismissed: boolean,
  showAllModels: boolean,
  nodes: AgentNodeSummary[],
  models: ModelCatalogEntry[],
  boards: BoardListEntry[],
  currentBoardId: string,
  piCommands: PiSlashCommandEntry[],
  activeNode: AgentNodeSummary | null,
  draftThinking: ThinkingEffort | null,
  draftMode: ExecMode | null,
): PaletteState {
  if (dismissed || text.length === 0 || text.includes("\n")) {
    return { open: false, mode: "command", items: [] };
  }

  // @mention routing palette
  if (text.startsWith("@")) {
    const mentionMatch = /^@([^\s]*)$/.exec(text);
    if (!mentionMatch) {
      return { open: false, mode: "mention", items: [] };
    }
    const q = mentionMatch[1].toLowerCase();
    const items: PaletteItem[] = [];

    for (const node of nodes) {
      if (
        !q ||
        node.handle.toLowerCase().includes(q) ||
        (node.model && node.model.toLowerCase().includes(q))
      ) {
        items.push({ kind: "mention_node", id: `node-${node.nodeId}`, node });
      }
    }

    if (!q || "all".includes(q)) {
      items.push({
        kind: "mention_special",
        id: "special-all",
        handle: "all",
        label: "Broadcast",
        description: "Send or steer every Pi node on this board",
      });
    }
    if (!q || "agy".includes(q) || "antigravity".includes(q)) {
      items.push({
        kind: "mention_special",
        id: "special-agy",
        handle: "agy",
        label: "Beam + Send",
        description: "Dock summary pill and send short message to Antigravity",
      });
    }

    return { open: true, mode: "mention", items };
  }

  if (!text.startsWith("/")) {
    return { open: false, mode: "command", items: [] };
  }

  // /move or /mv target board picker
  const moveCmd = /^\/(?:move|mv)\s+(.*)$/i.exec(text);
  if (moveCmd) {
    const q = moveCmd[1].trim().toLowerCase();
    const items: PaletteItem[] = boards
      .filter(
        (b) =>
          b.boardId !== currentBoardId &&
          (!q || b.title.toLowerCase().includes(q)),
      )
      .map((b) => ({
        kind: "move_target",
        id: `move-${b.boardId}`,
        boardId: b.boardId,
        label: b.title,
        meta: `${b.nodeCount} ${b.nodeCount === 1 ? "agent" : "agents"}`,
      }));
    if (!q || "new".includes(q)) {
      items.push({
        kind: "move_target",
        id: "move-__new__",
        boardId: "__new__",
        label: "+ New board",
        meta: "Create & move",
      });
    }
    return { open: items.length > 0, mode: "move", items };
  }

  // /model or /m argument picker (Scoped Models first; All Models collapsed until search or Tab)
  const modelCmd = /^\/(?:model|m)\s+(.*)$/i.exec(text);
  if (modelCmd) {
    const rawArg = modelCmd[1].trim();
    const { model: filterRaw } = parseModelAndThinking(rawArg);
    const q = filterRaw.toLowerCase();

    const matchesFilter = (m: ModelCatalogEntry) => {
      if (!q) return true;
      return (
        m.id.toLowerCase().includes(q) ||
        m.label.toLowerCase().includes(q) ||
        m.provider.toLowerCase().includes(q) ||
        m.familySlug.toLowerCase().includes(q)
      );
    };

    const scopedList = models.filter((m) => m.pinned && matchesFilter(m));
    const otherList = models
      .filter((m) => !m.pinned && matchesFilter(m))
      .sort((a, b) => {
        if (a.isDefault !== b.isDefault) return a.isDefault ? -1 : 1;
        return a.label.localeCompare(b.label);
      });

    const items: PaletteItem[] = [];
    const hasScoped = scopedList.length > 0;
    const expandAll = showAllModels || q.length > 0 || !hasScoped;

    for (const entry of scopedList) {
      items.push({
        kind: "model",
        id: `model-${entry.id}`,
        entry,
        supportedThinking:
          entry.supportedThinking.length > 0
            ? entry.supportedThinking
            : [...THINKING_LEVELS],
        section: "scoped",
      });
    }

    if (expandAll) {
      for (const entry of otherList.slice(0, 40)) {
        items.push({
          kind: "model",
          id: `model-${entry.id}`,
          entry,
          supportedThinking:
            entry.supportedThinking.length > 0
              ? entry.supportedThinking
              : [...THINKING_LEVELS],
          section: hasScoped ? "all" : undefined,
        });
      }
    } else if (otherList.length > 0) {
      items.push({
        kind: "expand_all_models",
        id: "__expand_all_models__",
        hiddenCount: otherList.length,
      });
    }

    return { open: true, mode: "model", items };
  }

  // /thinking or /t argument picker (strictly filtered to active model's real supportedThinking)
  const thinkingCmd = /^\/(?:thinking|t)\s+(.*)$/i.exec(text);
  if (thinkingCmd) {
    const q = thinkingCmd[1].trim().toLowerCase();
    const currentEffort = activeNode?.thinking ?? draftThinking;
    const targetSpec = activeNode?.model ?? "";
    const currentModelEntry = targetSpec
      ? models.find(
          (m) =>
            m.id.toLowerCase() === targetSpec.toLowerCase() ||
            m.modelId.toLowerCase() === targetSpec.toLowerCase(),
        )
      : undefined;
    const available =
      currentModelEntry && currentModelEntry.supportedThinking.length > 0
        ? currentModelEntry.supportedThinking
        : THINKING_LEVELS;
    const items: PaletteItem[] = available
      .filter((lvl) => !q || lvl.includes(q))
      .map((level) => ({
        kind: "thinking",
        id: `thinking-${level}`,
        level,
        active: currentEffort === level,
      }));
    return { open: true, mode: "thinking", items };
  }

  // /mode argument picker
  const modeCmd = /^\/mode\s+(.*)$/i.exec(text);
  if (modeCmd) {
    const q = modeCmd[1].trim().toLowerCase();
    const currentMode = activeNode?.mode ?? draftMode ?? "write";
    const candidates: Array<{
      mode: ExecMode;
      label: string;
      description: string;
    }> = [
      {
        mode: "readonly",
        label: "ro (readonly)",
        description: "Inspection tools only (read, grep, find, ls); no edits or shell",
      },
      {
        mode: "write",
        label: "write",
        description: "Full file editing and shell execution",
      },
    ];
    const items: PaletteItem[] = candidates
      .filter(
        (c) =>
          !q ||
          c.mode.includes(q) ||
          c.label.toLowerCase().includes(q),
      )
      .map((c) => ({
        kind: "mode",
        id: `mode-${c.mode}`,
        mode: c.mode,
        label: c.label,
        description: c.description,
        active: currentMode === c.mode,
      }));
    return { open: true, mode: "mode", items };
  }

  // /spawn or /s suggestions
  const spawnCmd = /^\/(?:spawn|s)\s+(.*)$/i.exec(text);
  if (spawnCmd) {
    const arg = spawnCmd[1];
    const parts = arg.trim().split(/\s+/).filter(Boolean);
    const trailingSpace = /\s$/.test(arg);
    const items: PaletteItem[] = [];

    if (parts.length === 0 || (parts.length === 1 && !trailingSpace)) {
      const q = (parts[0] ?? "").toLowerCase();
      if (!q || "reviewer".includes(q)) {
        items.push({
          kind: "spawn",
          id: "spawn-reviewer",
          label: "/spawn reviewer",
          insertText: "/spawn reviewer ",
          badge: "RO · high",
          description: "Read-only analysis & review subagent",
        });
      }
      if (!q || "worker".includes(q)) {
        items.push({
          kind: "spawn",
          id: "spawn-worker",
          label: "/spawn worker",
          insertText: "/spawn worker ",
          badge: "WRITE · high",
          description: "Full implementation & editing subagent",
        });
      }
      const pinned = models.filter((m) => m.pinned);
      for (const m of pinned) {
        if (
          !q ||
          m.id.toLowerCase().includes(q) ||
          m.label.toLowerCase().includes(q) ||
          m.familySlug.includes(q)
        ) {
          items.push({
            kind: "spawn",
            id: `spawn-model-${m.id}`,
            label: `/spawn ${m.id}`,
            insertText: `/spawn ${m.id} `,
            badge: "scoped",
            brand: m.brand,
            description: m.label,
          });
        }
      }
      return { open: items.length > 0, mode: "spawn", items };
    }

    if (
      (parts[0] === "worker" || parts[0] === "reviewer") &&
      (parts.length === 1 || (parts.length === 2 && !trailingSpace))
    ) {
      const role = parts[0];
      const q = (parts[1] ?? "").toLowerCase();
      const sorted = [...models].sort((a, b) =>
        a.pinned === b.pinned ? a.label.localeCompare(b.label) : a.pinned ? -1 : 1,
      );
      for (const m of sorted) {
        if (
          !q ||
          m.id.toLowerCase().includes(q) ||
          m.label.toLowerCase().includes(q) ||
          m.familySlug.includes(q)
        ) {
          items.push({
            kind: "spawn",
            id: `spawn-${role}-${m.id}`,
            label: `/spawn ${role} ${m.id}`,
            insertText: `/spawn ${role} ${m.id} `,
            badge: m.pinned ? "scoped" : undefined,
            brand: m.brand,
            description: m.label,
          });
        }
        if (items.length >= 16) break;
      }
      return { open: items.length > 0, mode: "spawn", items };
    }

    return { open: false, mode: "spawn", items: [] };
  }

  // Root slash command picker (name & alias match only, ranked exact > prefix > alias > substring)
  if (!text.includes(" ")) {
    const q = text.toLowerCase();
    const qRaw = q.slice(1);

    const builtinRanked = SLASH_COMMANDS.map((cmd, idx) => {
      if (qRaw.length === 0) return { cmd, idx, rank: 0 };
      const name = cmd.name.toLowerCase();
      const aliases = cmd.aliases.map((al) => al.toLowerCase());
      let rank = -1;
      if (name === q || aliases.some((al) => al === q)) {
        rank = 0;
      } else if (name.startsWith(q)) {
        rank = 1;
      } else if (aliases.some((al) => al.startsWith(q))) {
        rank = 2;
      } else if (
        name.slice(1).includes(qRaw) ||
        aliases.some((al) => al.slice(1).includes(qRaw))
      ) {
        rank = 3;
      }
      return { cmd, idx, rank };
    })
      .filter((item) => item.rank >= 0)
      .sort((a, b) => (a.rank !== b.rank ? a.rank - b.rank : a.idx - b.idx));

    const builtinItems: PaletteItem[] = builtinRanked.map(({ cmd: command }) => ({
      kind: "command",
      id: `cmd-${command.name}`,
      command:
        command.name === "/name" && !activeNode
          ? {
              ...command,
              usage: "/name <board title>",
              argHint: "<board name>",
              description: "Rename current board",
            }
          : command,
    }));

    const localRanked = piCommands
      .map((entry, idx) => {
        if (qRaw.length === 0) return { entry, idx, rank: 0 };
        const name = entry.name.toLowerCase();
        let rank = -1;
        if (name === qRaw) rank = 0;
        else if (name.startsWith(qRaw)) rank = 1;
        else if (name.includes(qRaw)) rank = 2;
        return { entry, idx, rank };
      })
      .filter((item) => item.rank >= 0)
      .sort((a, b) => (a.rank !== b.rank ? a.rank - b.rank : a.idx - b.idx))
      .slice(0, 16);

    const localItems: PaletteItem[] = localRanked.map(({ entry }) => ({
      kind: "pi_command",
      id: `pi-cmd-${entry.name}`,
      entry,
    }));

    const items = [...builtinItems, ...localItems];
    return { open: items.length > 0, mode: "command", items };
  }

  return { open: false, mode: "command", items: [] };
}

function resolveTargetInfo(
  text: string,
  activeView: "overview" | "detail",
  activeNode: AgentNodeSummary | null,
  nodes: AgentNodeSummary[],
): TargetInfo {
  const trimmed = text.trimStart();

  if (trimmed.startsWith("!!")) {
    return { glyph: "!!", kind: "bash", targetNode: activeNode, targetRunning: false };
  }
  if (trimmed.startsWith("!")) {
    return { glyph: "!", kind: "bash", targetNode: activeNode, targetRunning: false };
  }
  if (trimmed.startsWith("/")) {
    return { glyph: "/", kind: "cmd", targetNode: activeNode, targetRunning: false };
  }

  const mentionMatch = /^@([a-zA-Z0-9_-]+)(?:\s|$)/.exec(trimmed);
  if (mentionMatch) {
    const token = mentionMatch[1].toLowerCase();
    if (token === "agy") {
      return { glyph: "⇠", kind: "agy", targetNode: null, targetRunning: false };
    }
    if (token === "all") {
      return {
        glyph: "@all",
        kind: "all",
        targetNode: null,
        targetRunning: nodes.some((n) => isRunningStatus(n.status)),
      };
    }
    const matched = nodes.find((n) => n.handle.toLowerCase() === token);
    if (matched) {
      return {
        glyph: `@${matched.handle}`,
        kind: "node",
        targetNode: matched,
        targetRunning: isRunningStatus(matched.status),
      };
    }
  }

  if (activeView === "detail" && activeNode) {
    return {
      glyph: "›",
      kind: "node",
      targetNode: activeNode,
      targetRunning: isRunningStatus(activeNode.status),
    };
  }

  return { glyph: "›", kind: "new", targetNode: null, targetRunning: false };
}

export function CliComposer({
  activeView,
  activeNode,
  nodes,
  models,
  scopedModels = [],
  boards = [],
  currentBoardId = "",
  piCommands = [],
  defaultModel,
  defaultThinking,
  workspaceCwd,
  prefillCommand,
  onDispatch,
  onBeamToAgy,
  onSendToAgy,
  onOpenHistory,
  onOpenGlobal,
  onOpenExternal,
  onSelectNode,
  onBackToOverview,
  onNotify,
  renderBrandIcon,
}: CliComposerProps) {
  const [text, setText] = useState("");
  const piNodes = useMemo(
    () => nodes.filter((n) => !isNativeNode(n)),
    [nodes],
  );
  const activePiNode = activeNode && !isNativeNode(activeNode) ? activeNode : null;
  const [attachments, setAttachments] = useState<UiImageAttachment[]>([]);
  const [submitting, setSubmitting] = useState(false);
  const [paletteDismissed, setPaletteDismissed] = useState(false);
  const [showAllModels, setShowAllModels] = useState(false);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [selectedEffort, setSelectedEffort] = useState<ThinkingEffort>(
    activeNode?.thinking ?? defaultThinking ?? "high",
  );
  const [isMultiline, setIsMultiline] = useState(false);

  // Interactive overlay modes triggered by /login, /logout, /scoped-models, /tree, /session, /diff
  const [authProviders, setAuthProviders] = useState<AuthProviderInfo[]>([]);
  const [authLoaded, setAuthLoaded] = useState(false);
  const [authLoading, setAuthLoading] = useState(false);
  const [selectedAuthMethod, setSelectedAuthMethod] = useState<"oauth" | "api_key">("oauth");
  const [authApiKeyTarget, setAuthApiKeyTarget] = useState<AuthProviderInfo | null>(null);
  const [authApiKeyValue, setAuthApiKeyValue] = useState("");
  const [authOauthOpen, setAuthOauthOpen] = useState(false);
  const [authOauthInput, setAuthOauthInput] = useState("");
  const [authBusy, setAuthBusy] = useState(false);
  const openedAuthUrlRef = useRef<string>("");
  const authFetchInFlightRef = useRef(false);

  const [scopedModalOpen, setScopedModalOpen] = useState(false);
  const [scopedDraft, setScopedDraft] = useState<Set<string>>(() => new Set());
  const [scopedSaved, setScopedSaved] = useState(false);
  const scopedSaveSeqRef = useRef(0);
  const scopedSavedTimerRef = useRef<number | null>(null);
  const [treeEntries, setTreeEntries] = useState<SessionTreeEntry[] | null>(null);
  const [statsCard, setStatsCard] = useState<SessionStatsInfo | null>(null);
  const [diffCard, setDiffCard] = useState<{
    nodeId: string;
    handle: string;
    branch?: string | null;
    diff: string;
  } | null>(null);
  const [worktreeBusy, setWorktreeBusy] = useState(false);

  // Overview draft overrides (set via /model, /thinking, /mode in Overview)
  const [draftModel, setDraftModel] = useState<string | null>(null);
  const [draftThinking, setDraftThinking] = useState<ThinkingEffort | null>(null);
  const [draftMode, setDraftMode] = useState<ExecMode | null>(null);

  const historyRef = useRef<string[]>([]);
  const historyIdxRef = useRef<number>(-1);
  const historyDraftRef = useRef<string>("");
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  const liveAuthState = authState.value;
  const liveAgyConvs = agyConversations.value;

  const closeAllOverlays = useCallback(() => {
    setAuthApiKeyTarget(null);
    setAuthApiKeyValue("");
    setAuthOauthOpen(false);
    setAuthOauthInput("");
    setScopedModalOpen(false);
    setTreeEntries(null);
    setStatsCard(null);
    setDiffCard(null);
  }, []);

  const refreshAuthProviders = useCallback(async () => {
    if (authFetchInFlightRef.current) return;
    authFetchInFlightRef.current = true;
    setAuthLoading(true);
    try {
      const res = await onDispatch({ action: "auth_list_providers" });
      if (!res.ok) {
        onNotify?.("error", res.error || "Failed to read provider auth status");
        setAuthProviders([]);
        return;
      }
      setAuthProviders(res.authProviders ?? []);
      setAuthLoaded(true);
    } finally {
      authFetchInFlightRef.current = false;
      setAuthLoading(false);
    }
  }, [onDispatch, onNotify]);

  // Consume one-shot composer commands dispatched from error CTAs (e.g. Sign in -> /login <provider>)
  const pendingCmd = pendingComposerCommand.value;
  useEffect(() => {
    if (!pendingCmd) return;
    pendingComposerCommand.value = null;
    closeAllOverlays();
    setText(pendingCmd.endsWith(" ") ? pendingCmd : `${pendingCmd} `);
    setSelectedIndex(0);
    window.requestAnimationFrame(() => {
      textareaRef.current?.focus();
    });
  }, [pendingCmd, closeAllOverlays]);

  // Detect live /login or /logout typing so CommandPalette switches seamlessly
  const authTextMatch = /^\/(login|logout)(?:\s+(.*))?$/i.exec(text);
  const activeAuthMode: "login" | "logout" | null = authTextMatch
    ? (authTextMatch[1].toLowerCase() as "login" | "logout")
    : null;
  const activeAuthFilter = (authTextMatch?.[2] ?? "").trim().toLowerCase();

  useEffect(() => {
    if (activeAuthMode && !authLoaded && !authLoading) {
      void refreshAuthProviders();
    }
    if (!activeAuthMode && !authApiKeyTarget && !authOauthOpen && authLoaded) {
      // Mark stale so next /login reads fresh credentials
      setAuthLoaded(false);
    }
  }, [activeAuthMode, authLoaded, authLoading, authApiKeyTarget, authOauthOpen, refreshAuthProviders]);

  // Auto-open browser URL once per OAuth session + handle completion toast
  useEffect(() => {
    if (!liveAuthState) return;
    if (liveAuthState.authUrl && authOauthOpen) {
      const key = `${liveAuthState.sessionId}:${liveAuthState.authUrl}`;
      if (openedAuthUrlRef.current !== key) {
        openedAuthUrlRef.current = key;
        onOpenExternal?.(liveAuthState.authUrl);
      }
    }
    if (authOauthOpen && liveAuthState.phase === "completed") {
      onNotify?.("info", liveAuthState.message || `Signed in to ${liveAuthState.providerName}.`);
      setAuthOauthOpen(false);
      setAuthOauthInput("");
      setAuthLoaded(false);
      setText("");
    }
  }, [liveAuthState, authOauthOpen, onOpenExternal, onNotify]);

  const startProviderAuth = useCallback(
    async (provider: AuthProviderInfo, method: "oauth" | "api_key") => {
      if (method === "api_key") {
        setAuthOauthOpen(false);
        setAuthApiKeyValue("");
        setAuthApiKeyTarget(provider);
        setPaletteDismissed(true);
        return;
      }
      setAuthApiKeyTarget(null);
      openedAuthUrlRef.current = "";
      setAuthOauthOpen(true);
      setPaletteDismissed(true);
      const res = await onDispatch({
        action: "auth_start_oauth",
        providerId: provider.id,
      });
      if (!res.ok) {
        setAuthOauthOpen(false);
        onNotify?.("error", res.error || "Failed to start OAuth sign-in");
      }
    },
    [onDispatch, onNotify],
  );

  const performProviderLogout = useCallback(
    async (provider: AuthProviderInfo) => {
      if (authBusy) return;
      setAuthBusy(true);
      try {
        const res = await onDispatch({
          action: "auth_logout",
          providerId: provider.id,
        });
        if (!res.ok) {
          onNotify?.("error", res.error || "Logout failed");
          return;
        }
        onNotify?.("info", res.message || `Logged out of ${provider.name}`);
        setAuthProviders((prev) =>
          prev.map((item) =>
            item.id === provider.id
              ? { ...item, stored: false, storedType: null }
              : item,
          ),
        );
      } finally {
        setAuthBusy(false);
      }
    },
    [authBusy, onDispatch, onNotify],
  );

  // Handle prefill from Overview empty-state chips
  useEffect(() => {
    if (!prefillCommand) return;
    setText(prefillCommand.text);
    setPaletteDismissed(false);
    requestAnimationFrame(() => {
      const ta = textareaRef.current;
      if (ta) {
        ta.focus();
        ta.setSelectionRange(prefillCommand.text.length, prefillCommand.text.length);
      }
    });
  }, [prefillCommand]);

  // Reset expand-all when leaving /model
  useEffect(() => {
    if (!/^\/(?:model|m)\s/i.test(text)) {
      setShowAllModels(false);
    }
  }, [text]);

  useEffect(() => {
    setSelectedEffort(activeNode?.thinking ?? draftThinking ?? defaultThinking ?? "high");
  }, [activeNode?.nodeId, activeNode?.thinking, draftThinking, defaultThinking]);

  // Smooth auto-resize textarea (single-line optically centered, grows smoothly up to 140px)
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    const next = Math.min(140, Math.max(22, el.scrollHeight));
    el.style.height = `${next}px`;
    setIsMultiline(text.includes("\n") || el.scrollHeight > 30);
  }, [text]);

  const target = useMemo(
    () => resolveTargetInfo(text, activeView, activePiNode, piNodes),
    [text, activeView, activePiNode, piNodes],
  );

  // Compose unified palette (overlay modes take precedence over text-driven palette)
  const palette: PaletteState = useMemo(() => {
    if (scopedModalOpen) {
      const q = text.startsWith("/scoped") ? text.replace(/^\/scoped(?:-models)?\s*/i, "").trim().toLowerCase() : "";
      const sorted = [...models].sort((a, b) => {
        const aEn = scopedDraft.has(a.id.toLowerCase());
        const bEn = scopedDraft.has(b.id.toLowerCase());
        if (aEn !== bEn) return aEn ? -1 : 1;
        return a.label.localeCompare(b.label);
      });
      const items: PaletteItem[] = sorted
        .filter(
          (m) =>
            !q ||
            m.id.toLowerCase().includes(q) ||
            m.label.toLowerCase().includes(q) ||
            m.provider.toLowerCase().includes(q),
        )
        .slice(0, 45)
        .map((entry) => ({
          kind: "scoped_toggle",
          id: `scoped-${entry.id}`,
          entry,
          enabled: scopedDraft.has(entry.id.toLowerCase()),
        }));
      return { open: true, mode: "scoped_models", items };
    }

    if (treeEntries) {
      const items: PaletteItem[] = treeEntries.map((entry) => ({
        kind: "tree_entry",
        id: `tree-${entry.id}`,
        entry,
      }));
      return { open: true, mode: "tree", items };
    }

    if (
      activeAuthMode &&
      !paletteDismissed &&
      !authApiKeyTarget &&
      !authOauthOpen
    ) {
      const filtered = authProviders.filter((p) => {
        if (activeAuthMode === "logout" && !p.stored) return false;
        if (!activeAuthFilter) return true;
        return (
          p.id.toLowerCase().includes(activeAuthFilter) ||
          p.name.toLowerCase().includes(activeAuthFilter)
        );
      });
      const items: PaletteItem[] = filtered.map((provider) => ({
        kind: "auth_provider",
        id: `auth-${activeAuthMode}-${provider.id}`,
        provider,
        mode: activeAuthMode,
        section:
          activeAuthMode === "login"
            ? provider.stored || provider.configured
              ? "signed_in"
              : "available"
            : undefined,
      }));
      return {
        open: true,
        mode: activeAuthMode === "login" ? "auth_login" : "auth_logout",
        items,
      };
    }

    const trimmedCmd = text.trimStart();
    if (!paletteDismissed && !authApiKeyTarget && !authOauthOpen) {
      const bindMatch = /^\/bind(?:\s+(.*))?$/i.exec(trimmedCmd);
      if (bindMatch && /^\/bind\s/i.test(trimmedCmd)) {
        const q = (bindMatch[1] ?? "").trim().toLowerCase();
        const filtered = liveAgyConvs
          .filter((c) => {
            if (!q) return true;
            return (
              c.title.toLowerCase().includes(q) ||
              c.conversationId.toLowerCase().includes(q) ||
              c.workspaceCwd.toLowerCase().includes(q)
            );
          })
          .sort((a, b) => {
            const aFree = !a.boundBoardId || a.boundBoardId === currentBoardId ? 0 : 1;
            const bFree = !b.boundBoardId || b.boundBoardId === currentBoardId ? 0 : 1;
            if (aFree !== bFree) return aFree - bFree;
            return b.updatedAt - a.updatedAt;
          });
        const items: PaletteItem[] = filtered.map((c) => {
          const wsParts = c.workspaceCwd.replace(/\\/g, "/").split("/").filter(Boolean);
          const wsName = wsParts.length > 0 ? wsParts[wsParts.length - 1] : "";
          const parts: string[] = [];
          if (wsName) parts.push(wsName);
          if (c.nativeSubagentCount > 0) parts.push(`${c.nativeSubagentCount} native`);
          return {
            kind: "bind_target",
            id: `bind-${c.conversationId}`,
            conversationId: c.conversationId,
            title: c.title,
            workspaceCwd: c.workspaceCwd,
            meta: parts.join(" · ") || c.conversationId.slice(0, 8),
            boundOther: Boolean(c.boundBoardId && c.boundBoardId !== currentBoardId),
            active: c.activeNativeCount > 0 || c.runState === "RUN_STATE_RUNNING",
          };
        });
        return { open: true, mode: "bind", items };
      }

      const fanMatch = /^(\/(?:fanout|fo)\s+(?:(reviewer|worker)\s+)?)([^\s]*)$/i.exec(trimmedCmd);
      if (fanMatch) {
        const prefix = fanMatch[1];
        const rawList = fanMatch[3] ?? "";
        const tokens = rawList.split(",");
        const already = new Set(
          tokens
            .slice(0, -1)
            .map((t) => t.trim().toLowerCase())
            .filter(Boolean),
        );
        const curFrag = (tokens[tokens.length - 1] ?? "").trim().toLowerCase();
        const items: PaletteItem[] = models
          .filter((m) => {
            if (!curFrag) return true;
            return (
              m.id.toLowerCase().includes(curFrag) ||
              m.modelId.toLowerCase().includes(curFrag) ||
              m.familySlug.toLowerCase().includes(curFrag)
            );
          })
          .slice(0, 12)
          .map((m) => {
            const short = m.familySlug || shortModelName(m.id);
            const selected = already.has(m.id.toLowerCase()) || already.has(short.toLowerCase());
            const prev = tokens.slice(0, -1).map((t) => t.trim()).filter((t) => t.length > 0);
            const nextTokens = selected
              ? prev.filter(
                  (t) =>
                    t.toLowerCase() !== m.id.toLowerCase() &&
                    t.toLowerCase() !== short.toLowerCase(),
                )
              : [...prev, m.id];
            const nextList = nextTokens.join(",");
            return {
              kind: "fanout_model",
              id: `fo-${m.id}`,
              modelId: m.id,
              brand: m.brand,
              label: shortModelName(m.id),
              selected,
              insertText: nextList ? `${prefix}${nextList},` : prefix,
            };
          });
        return { open: items.length > 0, mode: "fanout", items };
      }
    }

    return derivePalette(
      text,
      paletteDismissed,
      showAllModels,
      piNodes,
      models,
      boards,
      currentBoardId,
      piCommands,
      activePiNode,
      draftThinking,
      draftMode,
    );
  }, [
    scopedModalOpen,
    scopedDraft,
    treeEntries,
    activeAuthMode,
    activeAuthFilter,
    authProviders,
    authApiKeyTarget,
    authOauthOpen,
    text,
    paletteDismissed,
    showAllModels,
    piNodes,
    models,
    boards,
    currentBoardId,
    piCommands,
    activePiNode,
    draftThinking,
    draftMode,
    liveAgyConvs,
  ]);

  useEffect(() => {
    setSelectedIndex((prev) => {
      if (palette.items.length === 0) return 0;
      return Math.min(prev, palette.items.length - 1);
    });
  }, [palette.items.length, palette.mode]);

  // Fluidly snap selectedEffort to a strictly legal level as ↑/↓ moves across models
  useEffect(() => {
    if (!palette.open || palette.mode !== "model") return;
    const item = palette.items[selectedIndex];
    if (item?.kind !== "model") return;
    const levels =
      item.supportedThinking.length > 0 ? item.supportedThinking : THINKING_LEVELS;
    const snapped = snapEffortForModel(
      selectedEffort,
      levels,
      item.entry.defaultThinking,
    );
    if (snapped !== selectedEffort) {
      setSelectedEffort(snapped);
    }
  }, [palette.open, palette.mode, palette.items, selectedIndex, selectedEffort]);

  const applyModelSelection = useCallback(
    async (modelSpec: string, thinking?: ThinkingEffort): Promise<boolean> => {
      if (activeNode) {
        const res = await onDispatch({
          action: "set_model",
          nodeId: activeNode.nodeId,
          model: modelSpec,
          thinking,
        });
        if (!res.ok) {
          onNotify?.("error", res.error || "Failed to switch model");
          return false;
        }
        onNotify?.(
          "info",
          `Switched @${activeNode.handle} to ${shortModelName(modelSpec)}${thinking ? `:${thinking}` : ""}`,
        );
        return true;
      }

      setDraftModel(modelSpec);
      if (thinking) setDraftThinking(thinking);
      onNotify?.(
        "info",
        `Next pi session: ${shortModelName(modelSpec)}${thinking ? `:${thinking}` : ""}`,
      );
      return true;
    },
    [activeNode, onDispatch, onNotify],
  );

  // Native pi shortcuts: ⌘K (history), Ctrl+P (cycle scoped models), Shift+Tab (cycle thinking),
  // Esc (back to Overview). ⌥[ / ⌥] hierarchical navigation lives in navKeys.ts
  useEffect(() => {
    const onGlobalKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;

      // ⌘K / Ctrl+K -> History drawer
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        onOpenHistory();
        return;
      }

      // Ctrl+P / Ctrl+Shift+P -> Cycle Scoped Models (native pi shortcut)
      if (e.ctrlKey && !e.metaKey && !e.altKey && e.key.toLowerCase() === "p") {
        const pool = models.filter((m) => m.pinned);
        const list = pool.length > 0 ? pool : models.slice(0, 8);
        if (list.length === 0) return;
        e.preventDefault();
        const curModel = activeNode?.model ?? draftModel ?? defaultModel ?? "";
        const curIdx = list.findIndex(
          (m) =>
            m.id.toLowerCase() === curModel.toLowerCase() ||
            m.modelId.toLowerCase() === curModel.toLowerCase(),
        );
        const delta = e.shiftKey ? -1 : 1;
        const nextIdx =
          curIdx < 0
            ? 0
            : (curIdx + delta + list.length) % list.length;
        const chosen = list[nextIdx];
        if (chosen) {
          void applyModelSelection(
            chosen.id,
            chosen.defaultThinking ?? activeNode?.thinking ?? draftThinking ?? undefined,
          );
        }
        return;
      }

      // Esc -> Return to Overview when in Detail view and no overlay/text active
      if (
        e.key === "Escape" &&
        activeView === "detail" &&
        !palette.open &&
        !statsCard &&
        !diffCard &&
        !scopedModalOpen &&
        !treeEntries &&
        text.trim().length === 0
      ) {
        onBackToOverview?.();
      }
    };

    window.addEventListener("keydown", onGlobalKey);
    return () => window.removeEventListener("keydown", onGlobalKey);
  }, [
    activeView,
    activeNode,
    nodes,
    models,
    draftModel,
    draftThinking,
    defaultModel,
    palette.open,
    statsCard,
    diffCard,
    scopedModalOpen,
    treeEntries,
    text,
    applyModelSelection,
    onOpenHistory,
    onSelectNode,
    onBackToOverview,
  ]);

  const pushHistory = (entry: string) => {
    const trimmed = entry.trim();
    if (!trimmed) return;
    const hist = historyRef.current;
    if (hist[hist.length - 1] !== trimmed) {
      hist.push(trimmed);
      if (hist.length > MAX_HISTORY) hist.shift();
    }
    historyIdxRef.current = -1;
    historyDraftRef.current = "";
  };

  const resolveContextNodeIds = useCallback(
    (arg?: string): string[] => {
      if (arg && arg.trim().length > 0) {
        const clean = arg.trim().replace(/^@+/, "").toLowerCase();
        if (clean === "all") {
          const settled = piNodes
            .filter((n) => isSettledStatus(n.status))
            .map((n) => n.nodeId);
          return settled.length > 0 ? settled : piNodes.map((n) => n.nodeId);
        }
        const matched = piNodes.find(
          (n) => n.handle.toLowerCase() === clean || n.nodeId === clean,
        );
        return matched ? [matched.nodeId] : [];
      }
      if (activeView === "detail" && activePiNode) {
        return [activePiNode.nodeId];
      }
      const settled = piNodes
        .filter((n) => isSettledStatus(n.status))
        .map((n) => n.nodeId);
      return settled.length > 0 ? settled : piNodes.map((n) => n.nodeId);
    },
    [activeView, activePiNode, piNodes],
  );

  const openScopedEditor = useCallback(() => {
    const initial = new Set<string>();
    for (const m of models) {
      if (m.pinned) initial.add(m.id.toLowerCase());
    }
    for (const raw of scopedModels) {
      const cleaned = raw.trim().toLowerCase();
      if (cleaned) initial.add(cleaned);
    }
    setScopedDraft(initial);
    setScopedModalOpen(true);
    setSelectedIndex(0);
    setText("");
  }, [models, scopedModels]);

  const persistScopedDraft = useCallback(
    (nextDraft: Set<string>) => {
      const seq = ++scopedSaveSeqRef.current;
      const canonicalIds: string[] = [];
      for (const m of models) {
        if (nextDraft.has(m.id.toLowerCase())) {
          canonicalIds.push(m.id);
        }
      }
      void onDispatch({
        action: "set_scoped_models",
        models: canonicalIds,
      }).then((res) => {
        if (seq !== scopedSaveSeqRef.current) return;
        if (!res.ok) {
          onNotify?.("error", res.error || "Failed to save scoped models");
          return;
        }
        setScopedSaved(true);
        if (scopedSavedTimerRef.current !== null) {
          window.clearTimeout(scopedSavedTimerRef.current);
        }
        scopedSavedTimerRef.current = window.setTimeout(() => {
          setScopedSaved(false);
          scopedSavedTimerRef.current = null;
        }, 1600);
      });
    },
    [models, onDispatch, onNotify],
  );

  const submitInput = useCallback(
    async (rawOverride?: string) => {
      if (submitting) return;
      const raw = rawOverride !== undefined ? rawOverride : text;
      const trimmed = raw.trim();

      // Empty input + running node => Stop action
      if (trimmed.length === 0 && attachments.length === 0) {
        if (target.targetRunning && target.targetNode) {
          setSubmitting(true);
          try {
            const res = await onDispatch({
              action: "abort",
              nodeId: target.targetNode.nodeId,
            });
            if (!res.ok) onNotify?.("error", res.error || "Failed to abort");
          } finally {
            setSubmitting(false);
          }
        }
        return;
      }

      setSubmitting(true);
      setStatsCard(null);
      setDiffCard(null);
      const currentImages = [...attachments];

      try {
        // 1. Bash execution: !<cmd> or !!<cmd> (excluded from context)
        if (trimmed.startsWith("!")) {
          const excludeFromContext = trimmed.startsWith("!!");
          const command = trimmed.slice(excludeFromContext ? 2 : 1).trim();
          if (!command) {
            onNotify?.("warning", "Enter a shell command after !");
            return;
          }
          pushHistory(trimmed);
          let targetNodeId = activeNode?.nodeId;
          if (!targetNodeId) {
            const spawned = await onDispatch({
              action: "spawn_direct",
              workspaceCwd,
              mode: "write",
              model: draftModel ?? undefined,
              thinking: draftThinking ?? undefined,
            });
            if (!spawned.ok || !spawned.node) {
              onNotify?.("error", spawned.error || "Failed to start session for shell");
              return;
            }
            targetNodeId = spawned.node.nodeId;
            onSelectNode(targetNodeId);
          }
          const res = await onDispatch({
            action: "bash",
            nodeId: targetNodeId,
            command,
            excludeFromContext,
          });
          if (!res.ok) {
            onNotify?.("error", res.error || "Shell command failed");
            return;
          }
          setText("");
          setAttachments([]);
          return;
        }

        // 2. Slash commands
        if (trimmed.startsWith("/")) {
          const spaceIdx = trimmed.search(/\s/);
          const cmd = (spaceIdx >= 0 ? trimmed.slice(0, spaceIdx) : trimmed).toLowerCase();
          const rest = spaceIdx >= 0 ? trimmed.slice(spaceIdx + 1).trim() : "";

          switch (cmd) {
            case "/back":
            case "/forward": {
              pushHistory(trimmed);
              setText("");
              closeAllOverlays();
              requestNav(cmd === "/back" ? "up" : "down");
              return;
            }

            case "/global":
            case "/boards": {
              pushHistory(trimmed);
              setText("");
              closeAllOverlays();
              onOpenGlobal?.();
              return;
            }

            case "/login": {
              if (!rest) {
                setText("/login ");
                setPaletteDismissed(false);
                textareaRef.current?.focus();
                return;
              }
              pushHistory(trimmed);
              const q = rest.toLowerCase();
              const matches = authProviders.filter(
                (p) =>
                  p.id.toLowerCase() === q ||
                  p.name.toLowerCase() === q ||
                  p.id.toLowerCase().includes(q) ||
                  p.name.toLowerCase().includes(q),
              );
              if (matches.length === 1) {
                const p = matches[0];
                const method: "oauth" | "api_key" =
                  p.hasOauth && p.hasApiKey
                    ? selectedAuthMethod
                    : p.hasOauth
                      ? "oauth"
                      : "api_key";
                void startProviderAuth(p, method);
              } else {
                setPaletteDismissed(false);
              }
              return;
            }

            case "/logout": {
              if (!rest) {
                setText("/logout ");
                setPaletteDismissed(false);
                textareaRef.current?.focus();
                return;
              }
              pushHistory(trimmed);
              const q = rest.toLowerCase();
              const storedMatches = authProviders.filter(
                (p) =>
                  p.stored &&
                  (p.id.toLowerCase() === q ||
                    p.name.toLowerCase() === q ||
                    p.id.toLowerCase().includes(q) ||
                    p.name.toLowerCase().includes(q)),
              );
              if (storedMatches.length === 1) {
                void performProviderLogout(storedMatches[0]);
                setText("");
              } else {
                setPaletteDismissed(false);
              }
              return;
            }

            case "/resume":
            case "/r": {
              pushHistory(trimmed);
              setText("");
              onOpenHistory();
              return;
            }

            case "/scoped-models":
            case "/scoped": {
              pushHistory(trimmed);
              openScopedEditor();
              return;
            }

            case "/ctx": {
              pushHistory(trimmed);
              const ids = resolveContextNodeIds(rest || undefined);
              if (ids.length === 0) {
                onNotify?.("warning", rest ? `No node matching ${rest}` : "No subagents to dock");
                return;
              }
              await onBeamToAgy(ids);
              setText("");
              return;
            }

            case "/spawn":
            case "/s": {
              pushHistory(trimmed);
              const tokens = rest.length > 0 ? rest.split(/\s+/) : [];
              let role: AgentRole | undefined;
              let mode: ExecMode | undefined;
              let isolated = false;
              let modelSpec: string | undefined;
              let thinking: ThinkingEffort | undefined;
              const promptParts: string[] = [];
              let parsingOptions = true;

              for (let idx = 0; idx < tokens.length; idx++) {
                const tok = tokens[idx];
                const lower = tok.toLowerCase();
                if (parsingOptions) {
                  if (tok === "--") {
                    parsingOptions = false;
                    continue;
                  }
                  if (!role && (lower === "worker" || lower === "reviewer")) {
                    role = lower;
                    mode = role === "reviewer" ? "readonly" : "write";
                    continue;
                  }
                  if (lower === "--isolated" || lower === "isolated") {
                    isolated = true;
                    continue;
                  }
                  if (lower === "ro" || lower === "readonly") {
                    mode = "readonly";
                    continue;
                  }
                  if (lower === "write") {
                    mode = "write";
                    continue;
                  }
                  if (!modelSpec) {
                    const parsed = parseModelAndThinking(tok);
                    const catalogMatch = models.some(
                      (m) =>
                        m.id.toLowerCase() === parsed.model.toLowerCase() ||
                        m.modelId.toLowerCase() === parsed.model.toLowerCase() ||
                        m.familySlug.toLowerCase() === parsed.model.toLowerCase(),
                    );
                    const looksLikeModel =
                      catalogMatch ||
                      parsed.model.includes("/") ||
                      /^(gpt|o3|o4|gemini|claude|deepseek|qwen|kimi|grok|llama)/i.test(
                        parsed.model,
                      );
                    if (looksLikeModel) {
                      modelSpec = parsed.model;
                      if (parsed.thinking) thinking = parsed.thinking;
                      continue;
                    }
                  }
                  parsingOptions = false;
                }
                promptParts.push(tok);
              }

              const res = await onDispatch({
                action: "spawn_direct",
                workspaceCwd,
                role,
                mode: mode ?? (role === "reviewer" ? "readonly" : "write"),
                model: modelSpec ?? draftModel ?? undefined,
                thinking: thinking ?? draftThinking ?? undefined,
                isolated: isolated || undefined,
                prompt: promptParts.length > 0 ? promptParts.join(" ") : undefined,
                images: currentImages.length > 0 ? currentImages : undefined,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to spawn session");
                return;
              }
              setText("");
              setAttachments([]);
              if (res.node) onSelectNode(res.node.nodeId);
              return;
            }

            case "/model":
            case "/m": {
              if (!rest) {
                setText("/model ");
                setPaletteDismissed(false);
                textareaRef.current?.focus();
                return;
              }
              pushHistory(trimmed);
              const { model, thinking } = parseModelAndThinking(rest);
              const ok = await applyModelSelection(model, thinking);
              if (ok) setText("");
              return;
            }

            case "/thinking":
            case "/t": {
              if (!rest) {
                setText("/thinking ");
                setPaletteDismissed(false);
                textareaRef.current?.focus();
                return;
              }
              const lvl = rest.toLowerCase();
              if (!isThinkingEffort(lvl)) {
                onNotify?.("warning", `Use one of: ${THINKING_LEVELS.join(", ")}`);
                return;
              }
              pushHistory(trimmed);
              if (activeNode) {
                const res = await onDispatch({
                  action: "set_thinking",
                  nodeId: activeNode.nodeId,
                  thinking: lvl,
                });
                if (!res.ok) {
                  onNotify?.("error", res.error || "Failed to set thinking level");
                  return;
                }
                onNotify?.("info", `@${activeNode.handle} thinking → ${lvl}`);
              } else {
                setDraftThinking(lvl);
                onNotify?.("info", `Next pi session thinking → ${lvl}`);
              }
              setText("");
              return;
            }

            case "/mode": {
              if (!rest) {
                setText("/mode ");
                setPaletteDismissed(false);
                textareaRef.current?.focus();
                return;
              }
              const norm = rest.toLowerCase();
              const nextMode: ExecMode | null =
                norm === "ro" || norm === "readonly" || norm === "read-only"
                  ? "readonly"
                  : norm === "write" || norm === "rw"
                    ? "write"
                    : null;
              if (!nextMode) {
                onNotify?.("warning", "Usage: /mode ro | write");
                return;
              }
              pushHistory(trimmed);
              if (activeNode) {
                const res = await onDispatch({
                  action: "set_mode",
                  nodeId: activeNode.nodeId,
                  mode: nextMode,
                });
                if (!res.ok) {
                  onNotify?.("error", res.error || "Failed to switch mode");
                  return;
                }
                onNotify?.(
                  "info",
                  `@${activeNode.handle} mode → ${nextMode === "readonly" ? "RO" : "WRITE"}`,
                );
              } else {
                setDraftMode(nextMode);
                onNotify?.(
                  "info",
                  `Next pi session mode → ${nextMode === "readonly" ? "RO" : "WRITE"}`,
                );
              }
              setText("");
              return;
            }

            case "/fork": {
              if (!activeNode) {
                onNotify?.("warning", "Open a node to fork its session");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "fork_node",
                nodeId: activeNode.nodeId,
                ...(rest ? { name: rest.replace(/^@+/, "") } : {}),
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to fork session");
                return;
              }
              setText("");
              if (res.node) {
                onNotify?.("info", res.message || `Forked into @${res.node.handle}`);
                onSelectNode(res.node.nodeId);
              }
              return;
            }

            case "/tree": {
              if (!activeNode) {
                onNotify?.("warning", "Open a node to inspect its session tree");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "get_tree",
                nodeId: activeNode.nodeId,
              });
              if (!res.ok || !res.tree) {
                onNotify?.("error", res.error || "Unable to load session tree");
                return;
              }
              if (res.tree.length === 0) {
                onNotify?.("info", "No recorded turns in this session tree yet");
                return;
              }
              setTreeEntries(res.tree);
              setSelectedIndex(Math.max(0, res.tree.length - 1));
              setText("");
              return;
            }

            case "/session":
            case "/stats": {
              const targetNode = activePiNode ?? piNodes[0] ?? null;
              if (!targetNode) {
                onNotify?.("warning", "No active session on this board");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "get_stats",
                nodeId: targetNode.nodeId,
              });
              if (!res.ok || !res.stats) {
                onNotify?.("error", res.error || "Failed to load session stats");
                return;
              }
              setStatsCard(res.stats);
              setText("");
              return;
            }

            case "/diff": {
              const targetNode = activePiNode ?? piNodes[0] ?? null;
              if (!targetNode) {
                onNotify?.("warning", "No node on this board to diff");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "get_diff",
                nodeId: targetNode.nodeId,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to load git diff");
                return;
              }
              const diffText = (res.diff ?? "").trim();
              if (!diffText) {
                onNotify?.("info", `No uncommitted git diff for @${targetNode.handle}`);
                setText("");
                return;
              }
              setDiffCard({
                nodeId: targetNode.nodeId,
                handle: targetNode.handle,
                branch: targetNode.worktree?.branch ?? null,
                diff: diffText,
              });
              setText("");
              return;
            }

            case "/bind": {
              const boardId = currentBoardId;
              if (!boardId) {
                onNotify?.("warning", "No active board to bind");
                return;
              }
              const convs = agyConversations.peek();
              const q = rest.trim().toLowerCase();
              const match = q
                ? convs.find(
                    (c) =>
                      c.conversationId.toLowerCase() === q ||
                      c.title.toLowerCase().includes(q) ||
                      c.workspaceCwd.toLowerCase().includes(q),
                  )
                : convs.find((c) => !c.boundBoardId) ?? convs[0];
              if (!match) {
                onNotify?.("warning", q ? `No AGY conversation matched "${rest.trim()}"` : "No AGY conversations found");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "bind_board",
                boardId,
                conversationId: match.conversationId,
                title: match.title,
                ...(match.workspaceCwd ? { workspaceCwd: match.workspaceCwd } : {}),
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to bind board");
                return;
              }
              onNotify?.("info", res.message || `Bound to ${match.title}`);
              setText("");
              return;
            }

            case "/unbind": {
              if (!currentBoardId) {
                onNotify?.("warning", "No active board to unbind");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "unbind_board",
                boardId: currentBoardId,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to unbind board");
                return;
              }
              onNotify?.("info", res.message || "Unbound from AGY conversation");
              setText("");
              return;
            }

            case "/fanout":
            case "/fo": {
              const parts = rest.trim().split(/\s+/).filter(Boolean);
              if (parts.length < 2) {
                onNotify?.(
                  "warning",
                  "Usage: /fanout [reviewer|worker] model1,model2 <prompt>",
                );
                return;
              }
              let role: AgentRole = "reviewer";
              let idx = 0;
              if (parts[0] === "reviewer" || parts[0] === "worker") {
                role = parts[0];
                idx = 1;
              }
              if (idx >= parts.length - 1) {
                onNotify?.(
                  "warning",
                  "Usage: /fanout [reviewer|worker] model1,model2 <prompt>",
                );
                return;
              }
              const rawModels = parts[idx]
                .split(",")
                .map((m) => m.trim())
                .filter(Boolean);
              const fanPrompt = parts.slice(idx + 1).join(" ").trim();
              if (rawModels.length === 0 || !fanPrompt) {
                onNotify?.("warning", "Provide at least one model and a prompt");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "fanout",
                workspaceCwd,
                prompt: fanPrompt,
                models: rawModels,
                role,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Fanout failed");
                return;
              }
              onNotify?.("info", res.message || `Fanned out to ${rawModels.length} models`);
              setText("");
              return;
            }

            case "/reload": {
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "reload_catalog",
                workspaceCwd,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Reload failed");
                return;
              }
              onNotify?.("info", res.message || "Reloaded models and commands");
              setText("");
              return;
            }

            case "/new": {
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "spawn_direct",
                workspaceCwd,
                mode: activeNode?.mode ?? draftMode ?? "write",
                model: activeNode?.model ?? draftModel ?? undefined,
                thinking: activeNode?.thinking ?? draftThinking ?? undefined,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to create new conversation");
                return;
              }
              if (res.node) {
                onNotify?.("info", `Created @${res.node.handle}`);
                onSelectNode(res.node.nodeId);
              }
              setText("");
              return;
            }

            case "/reset": {
              if (!activeNode) {
                onNotify?.("warning", "Open a node to reset its conversation");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "new_session",
                nodeId: activeNode.nodeId,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to reset conversation");
                return;
              }
              onNotify?.("info", `Reset @${activeNode.handle} to a clean session`);
              setText("");
              return;
            }

            case "/compact": {
              if (!activeNode) {
                onNotify?.("warning", "Open a node to compact its context");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "compact",
                nodeId: activeNode.nodeId,
                instructions: rest || undefined,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Compaction failed");
                return;
              }
              onNotify?.("info", `Compacting @${activeNode.handle}…`);
              setText("");
              return;
            }

            case "/name": {
              if (/^board(?:\s+|$)/i.test(rest)) {
                const title = rest.replace(/^board\s*/i, "").trim();
                if (!title) {
                  onNotify?.("warning", "Usage: /name board <title>");
                  return;
                }
                if (!currentBoardId) {
                  onNotify?.("warning", "No active board to rename");
                  return;
                }
                pushHistory(trimmed);
                const res = await onDispatch({
                  action: "rename_board",
                  boardId: currentBoardId,
                  title,
                });
                if (!res.ok) {
                  onNotify?.("error", res.error || "Failed to rename board");
                  return;
                }
                onNotify?.("info", res.message || `Renamed board → ${title}`);
                setText("");
                return;
              }
              if (!activeNode) {
                const title = rest.trim();
                if (!title) {
                  onNotify?.("warning", "Usage: /name <board title>");
                  return;
                }
                if (!currentBoardId) {
                  onNotify?.("warning", "No active board to rename");
                  return;
                }
                pushHistory(trimmed);
                const res = await onDispatch({
                  action: "rename_board",
                  boardId: currentBoardId,
                  title,
                });
                if (!res.ok) {
                  onNotify?.("error", res.error || "Failed to rename board");
                  return;
                }
                onNotify?.("info", res.message || `Renamed board → ${title}`);
                setText("");
                return;
              }
              const handle = rest.replace(/^@+/, "").trim();
              if (!handle) {
                onNotify?.("warning", "Usage: /name <handle> or /name board <title>");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "rename",
                nodeId: activeNode.nodeId,
                handle,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to rename node");
                return;
              }
              onNotify?.("info", res.message || `Renamed node → @${handle}`);
              setText("");
              return;
            }

            case "/stop":
            case "/abort": {
              const targetNode = activePiNode ?? piNodes.find((n) => isRunningStatus(n.status)) ?? null;
              if (!targetNode) {
                onNotify?.("info", "No running node to stop");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "abort",
                nodeId: targetNode.nodeId,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to abort");
                return;
              }
              onNotify?.("info", `Stopped @${targetNode.handle}`);
              setText("");
              return;
            }

            case "/move":
            case "/mv": {
              const targetNode = activePiNode ?? piNodes[0] ?? null;
              if (!targetNode) {
                onNotify?.("warning", "No node selected to move");
                return;
              }
              const q = rest.trim().toLowerCase();
              const dest =
                q === "new" || q === "+new"
                  ? "__new__"
                  : boards.find(
                      (b) =>
                        b.boardId !== currentBoardId &&
                        (b.boardId.toLowerCase() === q ||
                          b.title.toLowerCase().includes(q)),
                    )?.boardId;
              if (!dest) {
                onNotify?.("warning", "Usage: /move <board> or /move new");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "move_node",
                nodeId: targetNode.nodeId,
                targetBoardId: dest,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to move node");
                return;
              }
              onNotify?.("info", res.message || `Moved @${targetNode.handle}`);
              setText("");
              return;
            }

            case "/delete": {
              const targetNode = rest
                ? piNodes.find(
                    (n) =>
                      n.handle.toLowerCase() === rest.replace(/^@+/, "").toLowerCase() ||
                      n.nodeId === rest,
                  ) ?? null
                : activePiNode;
              if (!targetNode) {
                onNotify?.("warning", rest ? `Node "${rest}" not found` : "Open a node or specify /delete @handle");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "delete_node",
                nodeId: targetNode.nodeId,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to delete node");
                return;
              }
              onNotify?.("info", `Deleted @${targetNode.handle}`);
              setText("");
              return;
            }

            case "/clear": {
              pushHistory(trimmed);
              const res = await onDispatch({ action: "clear_settled" });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to clear settled nodes");
                return;
              }
              onNotify?.("info", res.message || "Cleared settled nodes");
              setText("");
              return;
            }

            default: {
              // Native pi passthrough: forward /skill:*, prompt templates, and extension commands!
              pushHistory(trimmed);
              if (activeNode) {
                const action = isRunningStatus(activeNode.status) ? "steer" : "send";
                const res = await onDispatch(
                  action === "steer"
                    ? { action: "steer", nodeId: activeNode.nodeId, message: trimmed }
                    : {
                        action: "send",
                        nodeId: activeNode.nodeId,
                        message: trimmed,
                        images: currentImages.length > 0 ? currentImages : undefined,
                      },
                );
                if (!res.ok) {
                  onNotify?.("error", res.error || `Failed to forward ${cmd}`);
                  return;
                }
                setText("");
                setAttachments([]);
                return;
              }
              const spawned = await onDispatch({
                action: "spawn_direct",
                workspaceCwd,
                mode: draftMode ?? "write",
                model: draftModel ?? undefined,
                thinking: draftThinking ?? undefined,
                prompt: trimmed,
                images: currentImages.length > 0 ? currentImages : undefined,
              });
              if (!spawned.ok) {
                onNotify?.("error", spawned.error || `Failed to run ${cmd}`);
                return;
              }
              setText("");
              setAttachments([]);
              if (spawned.node) onSelectNode(spawned.node.nodeId);
              return;
            }
          }
        }

        // 3. @mention routing (@agy, @all, @<handle>)
        const mentionMatch = /^@([a-zA-Z0-9_-]+)(?:\s+([\s\S]*))?$/.exec(trimmed);
        if (mentionMatch) {
          const handleToken = mentionMatch[1].toLowerCase();
          const body = (mentionMatch[2] ?? "").trim();

          if (handleToken === "agy") {
            if (!body) {
              onNotify?.("warning", "Usage: @agy <short message>");
              return;
            }
            pushHistory(trimmed);
            const ids = resolveContextNodeIds();
            await onSendToAgy(ids, body);
            setText("");
            setAttachments([]);
            return;
          }

          if (handleToken === "all") {
            if (!body && currentImages.length === 0) {
              onNotify?.("warning", "Usage: @all <message>");
              return;
            }
            const targets = piNodes.filter((n) => n.status !== "error");
            if (targets.length === 0) {
              onNotify?.("warning", "No active or idle Pi nodes to broadcast to");
              return;
            }
            pushHistory(trimmed);
            const results = await Promise.all(
              targets.map((n) =>
                onDispatch(
                  isRunningStatus(n.status)
                    ? { action: "steer", nodeId: n.nodeId, message: body }
                    : {
                        action: "send",
                        nodeId: n.nodeId,
                        message: body,
                        images: currentImages.length > 0 ? currentImages : undefined,
                      },
                ),
              ),
            );
            const failed = results.filter((r) => !r.ok).length;
            if (failed > 0) {
              onNotify?.("warning", `Broadcast delivered to ${targets.length - failed}/${targets.length}`);
            } else {
              onNotify?.("info", `Broadcasted to ${targets.length} Pi ${targets.length === 1 ? "node" : "nodes"}`);
            }
            setText("");
            setAttachments([]);
            return;
          }

          const matchedNode = piNodes.find((n) => n.handle.toLowerCase() === handleToken);
          if (matchedNode) {
            if (!body && currentImages.length === 0) {
              onSelectNode(matchedNode.nodeId);
              setText("");
              return;
            }
            pushHistory(trimmed);
            const running = isRunningStatus(matchedNode.status);
            const res = await onDispatch(
              running
                ? { action: "steer", nodeId: matchedNode.nodeId, message: body }
                : {
                    action: "send",
                    nodeId: matchedNode.nodeId,
                    message: body,
                    images: currentImages.length > 0 ? currentImages : undefined,
                  },
            );
            if (!res.ok) {
              onNotify?.("error", res.error || `Failed to message @${matchedNode.handle}`);
              return;
            }
            setText("");
            setAttachments([]);
            return;
          }
        }

        // 4. Plain message
        pushHistory(trimmed);
        if (activeView === "detail" && activeNode) {
          const running = isRunningStatus(activeNode.status);
          const res = await onDispatch(
            running
              ? { action: "steer", nodeId: activeNode.nodeId, message: trimmed }
              : {
                  action: "send",
                  nodeId: activeNode.nodeId,
                  message: trimmed,
                  images: currentImages.length > 0 ? currentImages : undefined,
                },
          );
          if (!res.ok) {
            onNotify?.("error", res.error || "Failed to send message");
            return;
          }
          setText("");
          setAttachments([]);
          return;
        }

        // Overview default: spawn new direct write pi session and slide straight into DetailView
        const res = await onDispatch({
          action: "spawn_direct",
          workspaceCwd,
          mode: draftMode ?? "write",
          model: draftModel ?? undefined,
          thinking: draftThinking ?? undefined,
          prompt: trimmed,
          images: currentImages.length > 0 ? currentImages : undefined,
        });
        if (!res.ok) {
          onNotify?.("error", res.error || "Failed to start pi session");
          return;
        }
        setText("");
        setAttachments([]);
        if (res.node) {
          onSelectNode(res.node.nodeId);
        }
      } finally {
        setSubmitting(false);
      }
    },
    [
      submitting,
      text,
      attachments,
      target,
      activeView,
      activeNode,
      nodes,
      models,
      workspaceCwd,
      draftModel,
      draftThinking,
      draftMode,
      applyModelSelection,
      openScopedEditor,
      closeAllOverlays,
      authProviders,
      selectedAuthMethod,
      startProviderAuth,
      performProviderLogout,
      currentBoardId,
      resolveContextNodeIds,
      onDispatch,
      onBeamToAgy,
      onSendToAgy,
      onOpenHistory,
      onOpenGlobal,
      onSelectNode,
      onNotify,
    ],
  );

  const handleChoosePaletteItem = useCallback(
    (item: PaletteItem, effortOverride?: ThinkingEffort) => {
      switch (item.kind) {
        case "command": {
          if (item.command.immediate) {
            void submitInput(item.command.name);
          } else {
            setText(item.command.insertText);
            setPaletteDismissed(false);
            setSelectedIndex(0);
            textareaRef.current?.focus();
          }
          return;
        }
        case "pi_command": {
          setText(`${item.entry.name} `);
          setPaletteDismissed(true);
          textareaRef.current?.focus();
          return;
        }
        case "expand_all_models": {
          setShowAllModels(true);
          return;
        }
        case "model": {
          const effort = item.entry.reasoning
            ? effortOverride ?? selectedEffort
            : undefined;
          void applyModelSelection(item.entry.id, effort).then((ok) => {
            if (ok) {
              setText("");
              setPaletteDismissed(false);
            }
          });
          return;
        }
        case "scoped_toggle": {
          const key = item.entry.id.toLowerCase();
          const next = new Set(scopedDraft);
          if (next.has(key)) next.delete(key);
          else next.add(key);
          setScopedDraft(next);
          persistScopedDraft(next);
          return;
        }
        case "auth_provider": {
          if (item.mode === "logout") {
            void performProviderLogout(item.provider);
            return;
          }
          const p = item.provider;
          const method: "oauth" | "api_key" =
            p.hasOauth && p.hasApiKey
              ? selectedAuthMethod
              : p.hasOauth
                ? "oauth"
                : "api_key";
          void startProviderAuth(p, method);
          return;
        }
        case "bind_target": {
          if (!currentBoardId) {
            onNotify?.("warning", "No active board to bind");
            return;
          }
          void onDispatch({
            action: "bind_board",
            boardId: currentBoardId,
            conversationId: item.conversationId,
            title: item.title,
            ...(item.workspaceCwd ? { workspaceCwd: item.workspaceCwd } : {}),
          }).then((res) => {
            if (!res.ok) {
              onNotify?.("error", res.error || "Failed to bind board");
              return;
            }
            onNotify?.("info", res.message || `Bound to ${item.title}`);
            setText("");
            setPaletteDismissed(false);
          });
          return;
        }
        case "fanout_model": {
          setText(item.insertText);
          setPaletteDismissed(false);
          requestAnimationFrame(() => textareaRef.current?.focus());
          return;
        }
        case "move_target": {
          const targetNode = activePiNode ?? piNodes[0] ?? null;
          if (!targetNode) {
            onNotify?.("warning", "No node selected to move");
            return;
          }
          void onDispatch({
            action: "move_node",
            nodeId: targetNode.nodeId,
            targetBoardId: item.boardId,
          }).then((res) => {
            if (!res.ok) {
              onNotify?.("error", res.error || "Failed to move node");
              return;
            }
            onNotify?.("info", res.message || `Moved @${targetNode.handle}`);
            setText("");
            setPaletteDismissed(false);
          });
          return;
        }
        case "tree_entry": {
          if (!activeNode) return;
          setTreeEntries(null);
          void onDispatch({
            action: "fork_node",
            nodeId: activeNode.nodeId,
            entryId: item.entry.id,
          }).then((res) => {
            if (!res.ok) {
              onNotify?.("error", res.error || "Failed to fork from turn");
              return;
            }
            if (res.node) {
              onNotify?.("info", `Forked branch into @${res.node.handle}`);
              onSelectNode(res.node.nodeId);
            }
          });
          return;
        }
        case "thinking": {
          void submitInput(`/thinking ${item.level}`);
          return;
        }
        case "mode": {
          void submitInput(`/mode ${item.mode === "readonly" ? "ro" : "write"}`);
          return;
        }
        case "spawn": {
          setText(item.insertText);
          setPaletteDismissed(false);
          setSelectedIndex(0);
          textareaRef.current?.focus();
          return;
        }
        case "mention_node": {
          setText(`@${item.node.handle} `);
          setPaletteDismissed(true);
          textareaRef.current?.focus();
          return;
        }
        case "mention_special": {
          setText(`@${item.handle} `);
          setPaletteDismissed(true);
          textareaRef.current?.focus();
          return;
        }
      }
    },
    [selectedEffort, selectedAuthMethod, startProviderAuth, performProviderLogout, applyModelSelection, submitInput, activeNode, nodes, scopedDraft, persistScopedDraft, onDispatch, onNotify, onSelectNode],
  );

  const handleKeyDown = (e: KeyboardEvent) => {
    // Strict CJK IME composition guard
    if (e.isComposing || e.keyCode === 229) return;

    // Shift+Tab cycles thinking effort (native pi shortcut) when palette is closed
    if (e.key === "Tab" && e.shiftKey && !palette.open) {
      e.preventDefault();
      const curModel = activeNode?.model ?? draftModel ?? defaultModel ?? "";
      const modelEntry = models.find(
        (m) =>
          m.id.toLowerCase() === curModel.toLowerCase() ||
          m.modelId.toLowerCase() === curModel.toLowerCase(),
      );
      const levels =
        modelEntry && modelEntry.supportedThinking.length > 0
          ? modelEntry.supportedThinking
          : THINKING_LEVELS;
      const curEffort = activeNode?.thinking ?? draftThinking ?? defaultThinking ?? "high";
      const curIdx = levels.indexOf(curEffort);
      const nextEffort = levels[(curIdx + 1) % levels.length];
      if (activeNode) {
        void onDispatch({
          action: "set_thinking",
          nodeId: activeNode.nodeId,
          thinking: nextEffort,
        }).then((res) => {
          if (res.ok) onNotify?.("info", `@${activeNode.handle} thinking → ${nextEffort}`);
        });
      } else {
        setDraftThinking(nextEffort);
        onNotify?.("info", `Next pi session thinking → ${nextEffort}`);
      }
      return;
    }

    if (palette.open && palette.items.length > 0) {
      if (e.key === "ArrowDown" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        setSelectedIndex((prev) => (prev + 1) % palette.items.length);
        return;
      }
      if (e.key === "ArrowUp" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        setSelectedIndex((prev) => (prev - 1 + palette.items.length) % palette.items.length);
        return;
      }
      if (
        palette.mode === "model" &&
        (e.key === "ArrowLeft" || e.key === "ArrowRight")
      ) {
        const curItem = palette.items[selectedIndex];
        if (curItem?.kind === "model" && curItem.entry.reasoning) {
          e.preventDefault();
          const levels =
            curItem.supportedThinking.length > 0
              ? curItem.supportedThinking
              : THINKING_LEVELS;
          const curIdx = Math.max(0, levels.indexOf(selectedEffort));
          const delta = e.key === "ArrowRight" ? 1 : -1;
          const next = levels[(curIdx + delta + levels.length) % levels.length];
          setSelectedEffort(next);
          return;
        }
      }
      if (
        palette.mode === "auth_login" &&
        (e.key === "ArrowLeft" || e.key === "ArrowRight")
      ) {
        const curItem = palette.items[selectedIndex];
        if (curItem?.kind === "auth_provider" && curItem.provider.hasOauth && curItem.provider.hasApiKey) {
          e.preventDefault();
          setSelectedAuthMethod((prev) => (prev === "oauth" ? "api_key" : "oauth"));
          return;
        }
      }
      if (e.key === "Tab") {
        e.preventDefault();
        if (palette.mode === "model" && !showAllModels) {
          setShowAllModels(true);
          return;
        }
        const curItem = palette.items[selectedIndex];
        if (curItem) {
          if (curItem.kind === "command") {
            setText(curItem.command.insertText);
            setSelectedIndex(0);
          } else if (curItem.kind === "pi_command") {
            setText(`${curItem.entry.name} `);
            setPaletteDismissed(true);
          } else if (curItem.kind === "model") {
            setText(
              `/model ${curItem.entry.id}${curItem.entry.reasoning ? `:${selectedEffort}` : ""}`,
            );
            setPaletteDismissed(true);
          } else if (curItem.kind === "spawn") {
            setText(curItem.insertText);
            setSelectedIndex(0);
          } else {
            handleChoosePaletteItem(curItem);
          }
        }
        return;
      }
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        const curItem = palette.items[selectedIndex];
        if (curItem) {
          handleChoosePaletteItem(curItem, selectedEffort);
        }
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        if (scopedModalOpen) setScopedModalOpen(false);
        else if (treeEntries) setTreeEntries(null);
        else if (activeAuthMode) {
          setText("");
          setPaletteDismissed(false);
        } else setPaletteDismissed(true);
        return;
      }
    } else if (e.key === "Escape") {
      if (authApiKeyTarget || authOauthOpen) {
        e.preventDefault();
        if (authOauthOpen && liveAuthState && liveAuthState.phase !== "completed") {
          void onDispatch({ action: "auth_cancel", sessionId: liveAuthState.sessionId });
        }
        setAuthOauthOpen(false);
        setAuthApiKeyTarget(null);
        setAuthApiKeyValue("");
        setAuthOauthInput("");
        return;
      }
      if (statsCard) {
        e.preventDefault();
        setStatsCard(null);
        return;
      }
      if (diffCard) {
        e.preventDefault();
        setDiffCard(null);
        return;
      }
      if (scopedModalOpen) {
        e.preventDefault();
        setScopedModalOpen(false);
        return;
      }
      if (treeEntries) {
        e.preventDefault();
        setTreeEntries(null);
        return;
      }
    }

    // Multiline-aware prompt history navigation
    if (
      (e.key === "ArrowUp" || e.key === "ArrowDown") &&
      !e.metaKey &&
      !e.ctrlKey &&
      !e.altKey
    ) {
      const ta = textareaRef.current;
      const hist = historyRef.current;
      if (ta && hist.length > 0 && ta.selectionStart === ta.selectionEnd) {
        const pos = ta.selectionStart;
        const onFirstLine = text.lastIndexOf("\n", Math.max(0, pos - 1)) === -1;
        const onLastLine = text.indexOf("\n", pos) === -1;

        if (e.key === "ArrowUp" && onFirstLine) {
          e.preventDefault();
          if (historyIdxRef.current === -1) {
            historyDraftRef.current = text;
            historyIdxRef.current = hist.length - 1;
          } else if (historyIdxRef.current > 0) {
            historyIdxRef.current--;
          }
          setText(hist[historyIdxRef.current]);
          setPaletteDismissed(true);
          return;
        }
        if (e.key === "ArrowDown" && onLastLine && historyIdxRef.current !== -1) {
          e.preventDefault();
          if (historyIdxRef.current < hist.length - 1) {
            historyIdxRef.current++;
            setText(hist[historyIdxRef.current]);
          } else {
            historyIdxRef.current = -1;
            setText(historyDraftRef.current);
          }
          setPaletteDismissed(true);
          return;
        }
      }
    }

    // Enter submits; Shift+Enter inserts newline
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void submitInput();
    }
  };

  const handlePaste = (e: ClipboardEvent) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    const imageFiles: File[] = [];
    for (let i = 0; i < items.length; i++) {
      const item = items[i];
      if (item.kind === "file" && item.type.startsWith("image/")) {
        const file = item.getAsFile();
        if (file) imageFiles.push(file);
      }
    }
    if (imageFiles.length === 0) return;

    e.preventDefault();
    void (async () => {
      const added: UiImageAttachment[] = [];
      for (const file of imageFiles) {
        if (file.size > MAX_IMAGE_BYTES) {
          onNotify?.("warning", `Skipped "${file.name}" (> 8 MiB limit)`);
          continue;
        }
        try {
          const data = await readBlobAsBase64(file);
          added.push({ mimeType: file.type || "image/png", data });
        } catch {
          onNotify?.("error", `Failed to read pasted image`);
        }
      }
      if (added.length > 0) {
        setAttachments((prev) => [...prev, ...added].slice(0, MAX_IMAGES));
      }
    })();
  };

  const showStopButton =
    text.trim().length === 0 &&
    attachments.length === 0 &&
    target.targetRunning &&
    target.targetNode !== null;

  const canSubmit =
    !submitting &&
    (showStopButton || text.trim().length > 0 || attachments.length > 0);

  const placeholder =
    activeView === "detail" && activeNode
      ? isRunningStatus(activeNode.status)
        ? `Steer @${activeNode.handle}…`
        : `Message @${activeNode.handle}…`
      : "Ask pi…";

  const hasDraftOverrides =
    activeView === "overview" && (draftModel || draftThinking || draftMode);

  return (
    <div class="cli-composer-wrap">
      <div class="cli-composer-inner">
        <CommandPalette
        open={palette.open}
        mode={palette.mode}
        items={palette.items}
        selectedIndex={selectedIndex}
        selectedEffort={selectedEffort}
        selectedAuthMethod={selectedAuthMethod}
        loadingMessage={
          activeAuthMode && authLoading ? "Reading local pi credentials…" : null
        }
        scopedCount={scopedDraft.size}
        scopedSaved={scopedSaved}
        onSelectIndex={setSelectedIndex}
        onChooseItem={handleChoosePaletteItem}
        onChooseAuthMethod={(provider, method) => {
          setSelectedAuthMethod(method);
          void startProviderAuth(provider, method);
        }}
        onChangeEffort={setSelectedEffort}
        onClose={() => {
          setScopedModalOpen(false);
          setTreeEntries(null);
          if (activeAuthMode) setText("");
          setPaletteDismissed(true);
        }}
        renderBrandIcon={renderBrandIcon}
      />

      {/* Inline /session /stats telemetry card */}
      {statsCard && (
        <div class="cli-overlay-card" role="dialog" aria-label="Session stats">
          <div class="cli-help-header">
            <span class="cli-help-title">
              @{statsCard.handle} · Session Stats
            </span>
            <button
              type="button"
              class="cli-help-close"
              onClick={() => setStatsCard(null)}
              aria-label="Close stats"
            >
              <CloseIcon size={16} />
            </button>
          </div>
          <div class="cli-stats-grid">
            <div><span class="cli-stats-k">Model</span> <code>{statsCard.model ?? "default"}{statsCard.thinking ? `:${statsCard.thinking}` : ""}</code></div>
            <div><span class="cli-stats-k">Tokens</span> <code>{formatNumber(statsCard.tokenTotal)}</code> (in {formatNumber(statsCard.inputTokens)} / out {formatNumber(statsCard.outputTokens)})</div>
            <div>
              <span class="cli-stats-k">Cache</span>{" "}
              <code>
                read {formatNumber(statsCard.cacheRead)} / write {formatNumber(statsCard.cacheWrite)}
                {statsCard.cacheHitRate != null
                  ? ` (${Math.round(statsCard.cacheHitRate)}% hit)`
                  : ""}
              </code>
            </div>
            <div><span class="cli-stats-k">Context</span> <code>{formatContextPct(statsCard.contextPct, statsCard.tokenTotal, false) ?? "—"}</code> · {statsCard.messageCount} msgs</div>
            {statsCard.turns && statsCard.turns.length > 0 ? (
              <div class="cli-stats-wide cli-stats-turns">
                <div class="cli-stats-turns-head">
                  <span>Turn</span>
                  <span>In</span>
                  <span>Cache</span>
                  <span>Out</span>
                </div>
                {statsCard.turns.slice(-6).map((t) => (
                  <div key={t.turnIndex} class="cli-stats-turns-row">
                    <span>#{t.turnIndex}</span>
                    <span>{formatNumber(t.inputTokens)}</span>
                    <span>{formatNumber(t.cacheRead)}</span>
                    <span>{formatNumber(t.outputTokens)}</span>
                  </div>
                ))}
              </div>
            ) : null}
            {statsCard.worktreeBranch && (
              <div><span class="cli-stats-k">Worktree</span> <code>{statsCard.worktreeBranch}</code></div>
            )}
            {statsCard.sessionFile && (
              <div class="cli-stats-wide"><span class="cli-stats-k">File</span> <code>{statsCard.sessionFile}</code></div>
            )}
          </div>
        </div>
      )}

      {/* Inline /diff card */}
      {diffCard && (
        <div class="cli-overlay-card cli-diff-card" role="dialog" aria-label="Git diff">
          <div class="cli-help-header">
            <span class="cli-help-title">
              @{diffCard.handle} · Git Diff{diffCard.branch ? ` (${diffCard.branch})` : ""}
            </span>
            <div class="cli-diff-actions">
              <button
                type="button"
                class="cli-mini-btn"
                title="Scan and remove orphaned worktree directories"
                onClick={() => {
                  void onDispatch({ action: "prune_orphan_worktrees", paths: [] }).then((r) => {
                    if (!r.ok && r.error) onNotify?.("error", r.error);
                    else if (r.message) onNotify?.("info", r.message);
                  });
                }}
              >
                Prune orphans
              </button>
              {diffCard.branch && (
                <button
                  type="button"
                  class="cli-mini-btn"
                  onClick={() => {
                    const cmd = `git merge --no-ff ${diffCard.branch}`;
                    void copyText(cmd).then((ok) =>
                      onNotify?.("info", ok ? `Copied: ${cmd}` : cmd),
                    );
                  }}
                >
                  Copy merge cmd
                </button>
              )}
              <button
                type="button"
                class="cli-help-close"
                onClick={() => setDiffCard(null)}
                aria-label="Close diff"
              >
                <CloseIcon size={16} />
              </button>
            </div>
          </div>
          <div class="cli-diff-scroll">
            <DiffView
              unified={diffCard.diff}
              worktreeBranch={diffCard.branch}
              worktreeBusy={worktreeBusy}
              onApplyWorktree={(mode, cleanup) => {
                setWorktreeBusy(true);
                void onDispatch({
                  action: "apply_worktree",
                  nodeId: diffCard.nodeId,
                  mode,
                  cleanup,
                })
                  .then((r) => {
                    if (!r.ok) {
                      onNotify?.("error", r.error || "Worktree operation failed");
                      return;
                    }
                    onNotify?.("info", r.message || "Worktree changes applied");
                    if (cleanup) setDiffCard(null);
                  })
                  .finally(() => setWorktreeBusy(false));
              }}
            />
          </div>
        </div>
      )}

      {/* Compact frosted inline form ONLY during API key entry or active OAuth flow */}
      {(authApiKeyTarget || authOauthOpen) && (() => {
        if (authApiKeyTarget) {
          return (
            <div class="cp-popover cp-auth-form-popover" role="dialog" aria-label={`API Key for ${authApiKeyTarget.name}`}>
              <div class="cp-header">
                <span class="cp-title">API Key · {authApiKeyTarget.name}</span>
              </div>
              <form
                class="cp-auth-form-body"
                onSubmit={(e) => {
                  e.preventDefault();
                  const key = authApiKeyValue.trim();
                  if (!key || authBusy) return;
                  setAuthBusy(true);
                  void onDispatch({
                    action: "auth_save_api_key",
                    providerId: authApiKeyTarget.id,
                    apiKey: key,
                  }).then((res) => {
                    setAuthBusy(false);
                    setAuthApiKeyValue("");
                    if (!res.ok) {
                      onNotify?.("error", res.error || "Failed to save API key");
                      return;
                    }
                    onNotify?.("info", res.message || `Saved API key for ${authApiKeyTarget.name}.`);
                    setAuthApiKeyTarget(null);
                    setAuthLoaded(false);
                    setText("");
                  });
                }}
              >
                <div class="cp-auth-input-row">
                  <ProviderIcon
                    providerId={authApiKeyTarget.id}
                    name={authApiKeyTarget.name}
                    brand={authApiKeyTarget.brand}
                    size={16}
                  />
                  <input
                    type="password"
                    class="cp-auth-bare-input"
                    placeholder={`Paste ${authApiKeyTarget.name} API key…`}
                    value={authApiKeyValue}
                    autoFocus
                    onInput={(e) => setAuthApiKeyValue((e.target as HTMLInputElement).value)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.preventDefault();
                        setAuthApiKeyTarget(null);
                        setAuthApiKeyValue("");
                        setPaletteDismissed(false);
                        textareaRef.current?.focus();
                      }
                    }}
                  />
                </div>
                <div class="cp-auth-form-footer">
                  <button
                    type="button"
                    class="cp-auth-method"
                    onClick={() => {
                      setAuthApiKeyTarget(null);
                      setAuthApiKeyValue("");
                      setPaletteDismissed(false);
                      textareaRef.current?.focus();
                    }}
                  >
                    Back
                  </button>
                  <button
                    type="submit"
                    class="cp-auth-method is-active"
                    disabled={authBusy || !authApiKeyValue.trim()}
                  >
                    {authBusy ? "Saving…" : "Save"}
                  </button>
                </div>
              </form>
            </div>
          );
        }

        if (authOauthOpen && liveAuthState) {
          return (
            <div class="cp-popover cp-auth-form-popover" role="dialog" aria-label={`Sign in to ${liveAuthState.providerName}`}>
              <div class="cp-header">
                <span class="cp-title">Sign In · {liveAuthState.providerName}</span>
              </div>
              <div class="cp-auth-form-body">
                {liveAuthState.message ? (
                  <p class={`cli-auth-msg${liveAuthState.phase === "error" ? " is-err" : ""}`}>
                    {liveAuthState.message}
                  </p>
                ) : null}

                {liveAuthState.deviceCode ? (
                  <div class="cli-auth-device-code">
                    <code>{liveAuthState.deviceCode.userCode}</code>
                    <button
                      type="button"
                      class="cp-auth-method"
                      onClick={() => {
                        void copyText(liveAuthState.deviceCode!.userCode).then((ok) =>
                          onNotify?.("info", ok ? "Copied device code" : liveAuthState.deviceCode!.userCode),
                        );
                      }}
                    >
                      Copy
                    </button>
                  </div>
                ) : null}

                {liveAuthState.prompt ? (
                  liveAuthState.prompt.kind === "select" ? (
                    <div class="cli-auth-options">
                      {liveAuthState.prompt.options.map((opt) => (
                        <button
                          key={opt.id}
                          type="button"
                          class="cp-auth-method"
                          onClick={() => {
                            void onDispatch({
                              action: "auth_submit_input",
                              sessionId: liveAuthState.sessionId,
                              value: opt.id,
                            });
                          }}
                        >
                          {opt.label}
                        </button>
                      ))}
                    </div>
                  ) : (
                    <form
                      class="cp-auth-input-col"
                      onSubmit={(e) => {
                        e.preventDefault();
                        const val = authOauthInput.trim();
                        if (!val) return;
                        void onDispatch({
                          action: "auth_submit_input",
                          sessionId: liveAuthState.sessionId,
                          value: val,
                        }).then(() => setAuthOauthInput(""));
                      }}
                    >
                      <span class="cli-auth-hint">{liveAuthState.prompt.message}</span>
                      <div class="cp-auth-input-row">
                        <input
                          type="text"
                          class="cp-auth-bare-input"
                          placeholder={liveAuthState.prompt.placeholder || "Paste code or URL…"}
                          value={authOauthInput}
                          autoFocus
                          onInput={(e) => setAuthOauthInput((e.target as HTMLInputElement).value)}
                        />
                        <button type="submit" class="cp-auth-method is-active">
                          Submit
                        </button>
                      </div>
                    </form>
                  )
                ) : null}

                <div class="cp-auth-form-footer">
                  {liveAuthState.authUrl ? (
                    <button
                      type="button"
                      class="cp-auth-method is-active"
                      onClick={() => onOpenExternal?.(liveAuthState.authUrl!)}
                    >
                      Open Browser ↗
                    </button>
                  ) : null}
                  <button
                    type="button"
                    class="cp-auth-method"
                    onClick={() => {
                      void onDispatch({
                        action: "auth_cancel",
                        sessionId: liveAuthState.sessionId,
                      });
                      setAuthOauthOpen(false);
                      setAuthOauthInput("");
                      setPaletteDismissed(false);
                      textareaRef.current?.focus();
                    }}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            </div>
          );
        }

        return null;
      })()}

      {attachments.length > 0 && (
        <div class="cli-attachments" aria-label="Attached images">
          {attachments.map((att, idx) => (
            <div key={idx} class="cli-att-chip">
              <img
                src={`data:${att.mimeType};base64,${att.data}`}
                alt={`Attachment ${idx + 1}`}
                class="cli-att-thumb"
              />
              <span class="cli-att-label">Image {idx + 1}</span>
              <button
                type="button"
                class="cli-att-remove"
                aria-label={`Remove image ${idx + 1}`}
                onClick={() =>
                  setAttachments((prev) => prev.filter((_, i) => i !== idx))
                }
              >
                <CloseIcon size={12} />
              </button>
            </div>
          ))}
        </div>
      )}

      {hasDraftOverrides && (() => {
        const matchedDraft = draftModel
          ? models.find(
              (m) =>
                m.id.toLowerCase() === draftModel.toLowerCase() ||
                m.modelId.toLowerCase() === draftModel.toLowerCase(),
            )
          : undefined;
        return (
          <div class="cli-draft-bar">
            <div class="cli-draft-capsule">
              <button
                type="button"
                class="cli-draft-capsule-main"
                title="Click to change next session model or effort"
                onClick={() => {
                  setText("/model ");
                  setPaletteDismissed(false);
                  textareaRef.current?.focus();
                }}
              >
                {matchedDraft && renderBrandIcon && (
                  <span class="cli-draft-brand">
                    {renderBrandIcon(matchedDraft.brand, 13)}
                  </span>
                )}
                <span>
                  {draftModel ? shortModelName(draftModel) : "Default"}
                  {draftThinking ? ` · ${draftThinking}` : ""}
                  {draftMode ? ` · ${draftMode === "readonly" ? "Read Only" : "Write"}` : ""}
                </span>
              </button>
              <button
                type="button"
                class="cli-draft-capsule-clear"
                aria-label="Clear next session overrides"
                title="Clear overrides"
                onClick={() => {
                  setDraftModel(null);
                  setDraftThinking(null);
                  setDraftMode(null);
                }}
              >
                <CloseIcon size={12} />
              </button>
            </div>
          </div>
        );
      })()}

      {activeView === "detail" && activeNode && (() => {
        const phase = formatDetailPhase(activeNode);
        const isLive = isRunningStatus(activeNode.status);
        const hasTokens = activeNode.tokenTotal > 0;
        const hasCtx =
          activeNode.contextPct != null && Number.isFinite(activeNode.contextPct);
        const hasTps =
          isLive && activeNode.decodeTps != null && activeNode.decodeTps > 0;
        const ctxLabel = formatContextPct(
          activeNode.contextPct,
          activeNode.tokenTotal,
        );
        const ctxPct = hasCtx ? Math.round(activeNode.contextPct!) : 0;
        return (
          <div class="cli-detail-status-strip" aria-live="polite">
            <span class={`cli-status-phase is-${phase.tone}`}>
              {isLive && <span class={`cli-status-dot is-${phase.tone}`} aria-hidden="true" />}
              <span>{phase.label}</span>
            </span>
            {(isLive || hasTokens || hasCtx || hasTps) && (
              <span class="cli-status-metrics">
                {isLive && (
                  <DetailElapsedTime startedAt={activeNode.startedAt ?? activeNode.createdAt} />
                )}
                {isLive && (hasTokens || hasCtx || hasTps) && (
                  <span aria-hidden="true">·</span>
                )}
                {hasTokens && <span>{formatNumber(activeNode.tokenTotal)} tok</span>}
                {hasTokens && (hasCtx || hasTps) && (
                  <span aria-hidden="true">·</span>
                )}
                {hasCtx && (
                  <button
                    type="button"
                    class={`cli-status-ctx${ctxPct >= 80 ? " is-high" : ""}`}
                    title={
                      ctxPct >= 80
                        ? "Context usage is high — click to prefill /compact"
                        : "Click to prefill /compact"
                    }
                    onClick={() => {
                      setText("/compact ");
                      setPaletteDismissed(false);
                      requestAnimationFrame(() => {
                        const ta = textareaRef.current;
                        if (ta) {
                          ta.focus();
                          ta.setSelectionRange(9, 9);
                        }
                      });
                    }}
                  >
                    {ctxLabel}
                  </button>
                )}
                {hasCtx && hasTps && <span aria-hidden="true">·</span>}
                {hasTps && <span>{Math.round(activeNode.decodeTps!)} tok/s</span>}
              </span>
            )}
          </div>
        );
      })()}

      {/* Minimal single-line optically centered auto-growing CLI shell */}
      <div class={`cli-input-shell is-kind-${target.kind}${isMultiline ? " is-multiline" : ""}`}>
        <textarea
          ref={textareaRef}
          class="cli-textarea"
          rows={1}
          value={text}
          placeholder={placeholder}
          aria-label="Pi CLI composer"
          onInput={(e) => {
            const val = (e.target as HTMLTextAreaElement).value;
            setText(val);
            setPaletteDismissed(false);
            if (val.length === 0) {
              historyIdxRef.current = -1;
            }
          }}
          onKeyDown={handleKeyDown}
          onPaste={handlePaste}
        />

        <button
          type="button"
          class={`cli-icon-submit${showStopButton ? " is-stop" : ""}`}
          disabled={!canSubmit}
          aria-label={showStopButton ? "Stop running subagent" : "Send"}
          title={showStopButton ? "Stop (Enter)" : "Send (Enter)"}
          onClick={() => void submitInput()}
        >
          {showStopButton ? <ComposerStopIcon size={16} /> : <SendArrowIcon size={16} />}
        </button>
      </div>
      </div>
    </div>
  );
}
