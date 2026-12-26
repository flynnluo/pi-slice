import type { ComponentChildren } from "preact";
import { useCallback, useEffect, useMemo, useRef, useState } from "preact/hooks";
import { CloseIcon, SendArrowIcon, StopIcon } from "../icons";
import { authState, defaultModel as defaultModelSignal, defaultThinking as defaultThinkingSignal } from "../store/board";
import type {
  AgentNodeSummary,
  AgentRole,
  AuthProviderInfo,
  BoardListEntry,
  ExecMode,
  ModelCatalogEntry,
  NodeStatus,
  PiSettingsInfo,
  PiSlashCommandEntry,
  ProviderBrand,
  SessionStatsInfo,
  SessionTreeEntry,
  ThinkingEffort,
  TimelineItem,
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

function formatTranscriptMarkdown(node: AgentNodeSummary, items: TimelineItem[]): string {
  const lines: string[] = [
    `# @${node.handle} (${node.model ?? "default"})`,
    "",
    `- Workspace: \`${node.cwd}\``,
    `- Session: \`${node.sessionId}\``,
    "",
  ];
  for (const item of items) {
    const heading =
      item.role === "user"
        ? "## User"
        : item.role === "assistant"
          ? "## Assistant"
          : item.role === "bash"
            ? "## Shell"
            : item.role === "peer"
              ? "## Peer"
              : "## System";
    lines.push(heading, "");
    for (const block of item.blocks) {
      if (block.type === "text" && block.text.trim()) {
        lines.push(block.text.trim(), "");
      } else if (block.type === "tool_call") {
        lines.push(`- Tool \`${block.toolName}\`${block.filePath ? ` (${block.filePath})` : ""}: ${block.status}`, "");
      } else if (block.type === "bash") {
        lines.push("```bash", `$ ${block.command}`, block.output.trim(), "```", "");
      } else if (block.type === "peer_message") {
        lines.push(`> ${block.direction === "in" ? "←" : "→"} @${block.peerHandle}: ${block.text}`, "");
      }
    }
  }
  return lines.join("\n").trim();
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
        description: "Send or steer every node on this board",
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

  // Root slash command picker (built-in commands + discovered local pi skills & prompts)
  if (!text.includes(" ")) {
    const q = text.toLowerCase();
    const builtinItems: PaletteItem[] = SLASH_COMMANDS.filter(
      (cmd) =>
        cmd.name.startsWith(q) ||
        cmd.aliases.some((al) => al.startsWith(q)) ||
        cmd.description.toLowerCase().includes(q.slice(1)),
    ).map((command) => ({
      kind: "command",
      id: `cmd-${command.name}`,
      command,
    }));

    const localItems: PaletteItem[] = piCommands
      .filter(
        (pc) =>
          pc.name.toLowerCase().includes(q.slice(1)) ||
          pc.description.toLowerCase().includes(q.slice(1)),
      )
      .slice(0, 16)
      .map((entry) => ({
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
  const [attachments, setAttachments] = useState<UiImageAttachment[]>([]);
  const [submitting, setSubmitting] = useState(false);
  const [paletteDismissed, setPaletteDismissed] = useState(false);
  const [showAllModels, setShowAllModels] = useState(false);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [selectedEffort, setSelectedEffort] = useState<ThinkingEffort>(
    activeNode?.thinking ?? defaultThinking ?? "high",
  );
  const [isMultiline, setIsMultiline] = useState(false);
  const [helpOpen, setHelpOpen] = useState(false);
  const [hotkeysOpen, setHotkeysOpen] = useState(false);

  // Interactive overlay modes triggered by /login, /logout, /settings, /scoped-models, /tree, /session, /diff
  const [authOverlay, setAuthOverlay] = useState<"login" | "logout" | null>(null);
  const [authProviders, setAuthProviders] = useState<AuthProviderInfo[]>([]);
  const [authLoading, setAuthLoading] = useState(false);
  const [authFilter, setAuthFilter] = useState("");
  const [authApiKeyTarget, setAuthApiKeyTarget] = useState<AuthProviderInfo | null>(null);
  const [authApiKeyValue, setAuthApiKeyValue] = useState("");
  const [authOauthInput, setAuthOauthInput] = useState("");
  const [authBusy, setAuthBusy] = useState(false);
  const openedAuthUrlRef = useRef<string>("");

  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsLoading, setSettingsLoading] = useState(false);
  const [settingsInfo, setSettingsInfo] = useState<PiSettingsInfo | null>(null);
  const [settingsModelDraft, setSettingsModelDraft] = useState<string>("");
  const [settingsThinkingDraft, setSettingsThinkingDraft] = useState<string>("");
  const [settingsSaving, setSettingsSaving] = useState(false);

  const [scopedModalOpen, setScopedModalOpen] = useState(false);
  const [scopedDraft, setScopedDraft] = useState<Set<string>>(() => new Set());
  const [scopedSaved, setScopedSaved] = useState(false);
  const scopedSaveSeqRef = useRef(0);
  const scopedSavedTimerRef = useRef<number | null>(null);
  const [treeEntries, setTreeEntries] = useState<SessionTreeEntry[] | null>(null);
  const [statsCard, setStatsCard] = useState<SessionStatsInfo | null>(null);
  const [diffCard, setDiffCard] = useState<{
    handle: string;
    branch?: string | null;
    diff: string;
  } | null>(null);

  // Overview draft overrides (set via /model, /thinking, /mode in Overview)
  const [draftModel, setDraftModel] = useState<string | null>(null);
  const [draftThinking, setDraftThinking] = useState<ThinkingEffort | null>(null);
  const [draftMode, setDraftMode] = useState<ExecMode | null>(null);

  const historyRef = useRef<string[]>([]);
  const historyIdxRef = useRef<number>(-1);
  const historyDraftRef = useRef<string>("");
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  const liveAuthState = authState.value;

  const closeAllOverlays = useCallback(() => {
    setHelpOpen(false);
    setHotkeysOpen(false);
    setAuthOverlay(null);
    setAuthApiKeyTarget(null);
    setAuthApiKeyValue("");
    setAuthOauthInput("");
    setSettingsOpen(false);
    setScopedModalOpen(false);
    setTreeEntries(null);
    setStatsCard(null);
    setDiffCard(null);
  }, []);

  // Auto-open browser URL once per OAuth session + handle completion toast
  useEffect(() => {
    if (!liveAuthState) return;
    if (liveAuthState.authUrl) {
      const key = `${liveAuthState.sessionId}:${liveAuthState.authUrl}`;
      if (openedAuthUrlRef.current !== key) {
        openedAuthUrlRef.current = key;
        onOpenExternal?.(liveAuthState.authUrl);
      }
    }
    if (authOverlay === "login" && liveAuthState.phase === "completed") {
      onNotify?.("info", liveAuthState.message || `Signed in to ${liveAuthState.providerName}.`);
      setAuthOverlay(null);
      setAuthApiKeyTarget(null);
      setAuthOauthInput("");
    }
  }, [liveAuthState, authOverlay, onOpenExternal, onNotify]);

  const openAuthOverlay = useCallback(
    async (mode: "login" | "logout", filterArg?: string) => {
      closeAllOverlays();
      setAuthOverlay(mode);
      setAuthFilter(filterArg?.trim() ?? "");
      setAuthLoading(true);
      try {
        const res = await onDispatch({ action: "auth_list_providers" });
        if (!res.ok) {
          onNotify?.("error", res.error || "Failed to read provider auth status");
          setAuthProviders([]);
          return;
        }
        const list = res.authProviders ?? [];
        setAuthProviders(list);

        if (filterArg && filterArg.trim().length > 0) {
          const q = filterArg.trim().toLowerCase();
          const matches = list.filter(
            (p) =>
              p.id.toLowerCase() === q ||
              p.name.toLowerCase() === q ||
              p.id.toLowerCase().includes(q) ||
              p.name.toLowerCase().includes(q),
          );
          if (mode === "login" && matches.length === 1) {
            const p = matches[0];
            if (p.hasOauth && !p.hasApiKey) {
              const startRes = await onDispatch({ action: "auth_start_oauth", providerId: p.id });
              if (!startRes.ok) {
                onNotify?.("error", startRes.error || "Failed to start OAuth sign-in");
              }
            } else if (!p.hasOauth && p.hasApiKey) {
              setAuthApiKeyTarget(p);
            }
          } else if (mode === "logout") {
            const storedMatches = matches.filter((p) => p.stored);
            if (storedMatches.length === 1) {
              const p = storedMatches[0];
              setAuthBusy(true);
              const outRes = await onDispatch({ action: "auth_logout", providerId: p.id });
              setAuthBusy(false);
              if (outRes.ok) {
                onNotify?.("info", outRes.message || `Logged out of ${p.name}`);
                setAuthOverlay(null);
              } else {
                onNotify?.("error", outRes.error || "Logout failed");
              }
            }
          }
        }
      } finally {
        setAuthLoading(false);
      }
    },
    [closeAllOverlays, onDispatch, onNotify],
  );

  const openSettingsOverlay = useCallback(async () => {
    closeAllOverlays();
    setSettingsOpen(true);
    setSettingsLoading(true);
    try {
      const res = await onDispatch({ action: "get_settings" });
      if (!res.ok) {
        onNotify?.("error", res.error || "Failed to read settings.json");
        return;
      }
      const info = res.settings ?? null;
      setSettingsInfo(info);
      setSettingsModelDraft(info?.canonicalDefaultModel ?? "");
      setSettingsThinkingDraft(info?.defaultThinkingLevel ?? "");
    } finally {
      setSettingsLoading(false);
    }
  }, [closeAllOverlays, onDispatch, onNotify]);

  // Handle prefill from Overview empty-state chips
  useEffect(() => {
    if (!prefillCommand) return;
    setText(prefillCommand.text);
    setPaletteDismissed(false);
    setHelpOpen(false);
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
    () => resolveTargetInfo(text, activeView, activeNode, nodes),
    [text, activeView, activeNode, nodes],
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

    return derivePalette(
      text,
      paletteDismissed,
      showAllModels,
      nodes,
      models,
      boards,
      currentBoardId,
      piCommands,
      activeNode,
      draftThinking,
      draftMode,
    );
  }, [
    scopedModalOpen,
    scopedDraft,
    treeEntries,
    text,
    paletteDismissed,
    showAllModels,
    nodes,
    models,
    boards,
    currentBoardId,
    piCommands,
    activeNode,
    draftThinking,
    draftMode,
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
  // ⌘[/⌘] (switch sibling handle in Detail), Esc (back to Overview)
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

      // ⌘[ / ⌘] or Alt+ArrowLeft/Right -> Switch sibling @handle in Detail view
      if (
        activeView === "detail" &&
        activeNode &&
        nodes.length > 1 &&
        (((e.metaKey || e.ctrlKey) && !e.altKey && (e.key === "[" || e.key === "]")) ||
          (e.altKey && !e.metaKey && !e.ctrlKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")))
      ) {
        e.preventDefault();
        const idx = nodes.findIndex((n) => n.nodeId === activeNode.nodeId);
        if (idx >= 0) {
          const dir = e.key === "[" || e.key === "ArrowLeft" ? -1 : 1;
          const next = nodes[(idx + dir + nodes.length) % nodes.length];
          if (next) onSelectNode(next.nodeId);
        }
        return;
      }

      // Esc -> Return to Overview when in Detail view and no overlay/text active
      if (
        e.key === "Escape" &&
        activeView === "detail" &&
        !palette.open &&
        !helpOpen &&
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
    helpOpen,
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
          const settled = nodes
            .filter((n) => isSettledStatus(n.status))
            .map((n) => n.nodeId);
          return settled.length > 0 ? settled : nodes.map((n) => n.nodeId);
        }
        const matched = nodes.find(
          (n) => n.handle.toLowerCase() === clean || n.nodeId === clean,
        );
        return matched ? [matched.nodeId] : [];
      }
      if (activeView === "detail" && activeNode) {
        return [activeNode.nodeId];
      }
      const settled = nodes
        .filter((n) => isSettledStatus(n.status))
        .map((n) => n.nodeId);
      return settled.length > 0 ? settled : nodes.map((n) => n.nodeId);
    },
    [activeView, activeNode, nodes],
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
      setHelpOpen(false);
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
            case "/help": {
              pushHistory(trimmed);
              setText("");
              setHelpOpen((prev) => !prev);
              return;
            }

            case "/hotkeys":
            case "/keys": {
              pushHistory(trimmed);
              setText("");
              const next = !hotkeysOpen;
              closeAllOverlays();
              setHotkeysOpen(next);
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
              pushHistory(trimmed);
              setText("");
              void openAuthOverlay("login", rest || undefined);
              return;
            }

            case "/logout": {
              pushHistory(trimmed);
              setText("");
              void openAuthOverlay("logout", rest || undefined);
              return;
            }

            case "/settings": {
              pushHistory(trimmed);
              setText("");
              void openSettingsOverlay();
              return;
            }

            case "/clone": {
              if (!activeNode) {
                onNotify?.("warning", "Open a session to clone it");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "fork_node",
                nodeId: activeNode.nodeId,
                targetBoardId: currentBoardId || undefined,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to clone session");
                return;
              }
              setText("");
              onNotify?.("info", res.message || `Cloned @${activeNode.handle}`);
              if (res.node) onSelectNode(res.node.nodeId);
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
              const targetNode = activeNode ?? nodes[0] ?? null;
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
              const targetNode = activeNode ?? nodes[0] ?? null;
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
                handle: targetNode.handle,
                branch: targetNode.worktree?.branch ?? null,
                diff: diffText,
              });
              setText("");
              return;
            }

            case "/export": {
              const targetNode = activeNode ?? nodes[0] ?? null;
              if (!targetNode) {
                onNotify?.("warning", "No session available to export");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "load_detail",
                nodeId: targetNode.nodeId,
              });
              if (!res.ok || !res.detail) {
                onNotify?.("error", res.error || "Failed to load transcript");
                return;
              }
              const md = formatTranscriptMarkdown(targetNode, res.detail.items);
              const ok = await copyText(md);
              onNotify?.(
                ok ? "info" : "error",
                ok
                  ? `Exported @${targetNode.handle} transcript (${res.detail.items.length} items) to clipboard`
                  : "Failed to copy exported Markdown",
              );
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
              if (activeNode) {
                const res = await onDispatch({
                  action: "new_session",
                  nodeId: activeNode.nodeId,
                });
                if (!res.ok) {
                  onNotify?.("error", res.error || "Failed to reset session");
                  return;
                }
                onNotify?.("info", `Started fresh session on @${activeNode.handle}`);
              } else {
                const res = await onDispatch({
                  action: "spawn_direct",
                  workspaceCwd,
                  mode: draftMode ?? "write",
                  model: draftModel ?? undefined,
                  thinking: draftThinking ?? undefined,
                });
                if (!res.ok) {
                  onNotify?.("error", res.error || "Failed to create session");
                  return;
                }
                if (res.node) onSelectNode(res.node.nodeId);
              }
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
              if (!activeNode) {
                onNotify?.("warning", "Open a node to rename its handle");
                return;
              }
              const handle = rest.replace(/^@+/, "").trim();
              if (!handle) {
                onNotify?.("warning", "Usage: /name <handle>");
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
              setText("");
              return;
            }

            case "/steer": {
              if (!activeNode) {
                onNotify?.("warning", "Open a node to steer");
                return;
              }
              if (!rest) {
                onNotify?.("warning", "Usage: /steer <message>");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "steer",
                nodeId: activeNode.nodeId,
                message: rest,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to steer");
                return;
              }
              setText("");
              return;
            }

            case "/queue":
            case "/q": {
              if (!activeNode) {
                onNotify?.("warning", "Open a node to queue a follow-up");
                return;
              }
              if (!rest) {
                onNotify?.("warning", "Usage: /queue <message>");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "follow_up",
                nodeId: activeNode.nodeId,
                message: rest,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to queue follow-up");
                return;
              }
              onNotify?.("info", `Queued follow-up for @${activeNode.handle}`);
              setText("");
              return;
            }

            case "/clear-queue": {
              if (!activeNode) {
                onNotify?.("warning", "Open a node to clear its queue");
                return;
              }
              pushHistory(trimmed);
              const res = await onDispatch({
                action: "clear_queue",
                nodeId: activeNode.nodeId,
              });
              if (!res.ok) {
                onNotify?.("error", res.error || "Failed to clear queue");
                return;
              }
              onNotify?.("info", res.message || "Cleared queue");
              setText("");
              return;
            }

            case "/stop":
            case "/abort": {
              const targetNode = activeNode ?? nodes.find((n) => isRunningStatus(n.status)) ?? null;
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
              const targetNode = activeNode ?? nodes[0] ?? null;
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
                ? nodes.find(
                    (n) =>
                      n.handle.toLowerCase() === rest.replace(/^@+/, "").toLowerCase() ||
                      n.nodeId === rest,
                  ) ?? null
                : activeNode;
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

            case "/copy": {
              pushHistory(trimmed);
              const copyTarget = activeNode ?? nodes[0] ?? null;
              if (!copyTarget) {
                onNotify?.("warning", "No node response available to copy");
                return;
              }
              let copyPayload = copyTarget.conclusionPreview ?? "";
              try {
                const detailRes = await onDispatch({
                  action: "load_detail",
                  nodeId: copyTarget.nodeId,
                });
                const items = detailRes.detail?.items ?? [];
                for (let i = items.length - 1; i >= 0; i--) {
                  if (items[i].role !== "assistant") continue;
                  const texts = items[i].blocks
                    .filter((b): b is { type: "text"; text: string } => b.type === "text")
                    .map((b) => b.text.trim())
                    .filter(Boolean);
                  if (texts.length > 0) {
                    copyPayload = texts.join("\n\n");
                    break;
                  }
                }
              } catch {
                // fallback
              }
              if (!copyPayload.trim()) {
                onNotify?.("warning", `No assistant response yet for @${copyTarget.handle}`);
                return;
              }
              const ok = await copyText(copyPayload);
              onNotify?.(
                ok ? "info" : "error",
                ok ? `Copied @${copyTarget.handle} response` : "Clipboard copy failed",
              );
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
            const targets = nodes.filter((n) => n.status !== "error");
            if (targets.length === 0) {
              onNotify?.("warning", "No active or idle nodes to broadcast to");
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
              onNotify?.("info", `Broadcasted to ${targets.length} nodes`);
            }
            setText("");
            setAttachments([]);
            return;
          }

          const matchedNode = nodes.find((n) => n.handle.toLowerCase() === handleToken);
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
      openAuthOverlay,
      openSettingsOverlay,
      hotkeysOpen,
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
        case "move_target": {
          const targetNode = activeNode ?? nodes[0] ?? null;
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
    [selectedEffort, applyModelSelection, submitInput, activeNode, nodes, scopedDraft, persistScopedDraft, onDispatch, onNotify, onSelectNode],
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
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSelectedIndex((prev) => (prev + 1) % palette.items.length);
        return;
      }
      if (e.key === "ArrowUp") {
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
        else setPaletteDismissed(true);
        return;
      }
    } else if (e.key === "Escape") {
      if (helpOpen) {
        e.preventDefault();
        setHelpOpen(false);
        return;
      }
      if (hotkeysOpen) {
        e.preventDefault();
        setHotkeysOpen(false);
        return;
      }
      if (authOverlay) {
        e.preventDefault();
        setAuthOverlay(null);
        setAuthApiKeyTarget(null);
        setAuthApiKeyValue("");
        return;
      }
      if (settingsOpen) {
        e.preventDefault();
        setSettingsOpen(false);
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
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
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
        scopedCount={scopedDraft.size}
        scopedSaved={scopedSaved}
        onSelectIndex={setSelectedIndex}
        onChooseItem={handleChoosePaletteItem}
        onChangeEffort={setSelectedEffort}
        onClose={() => {
          setScopedModalOpen(false);
          setTreeEntries(null);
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
            <div><span class="cli-stats-k">Cache</span> <code>read {formatNumber(statsCard.cacheRead)} / write {formatNumber(statsCard.cacheWrite)}</code></div>
            <div><span class="cli-stats-k">Context</span> <code>{statsCard.contextPct != null ? `${Math.round(statsCard.contextPct)}%` : "—"}</code> · {statsCard.messageCount} msgs</div>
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
            <DiffView unified={diffCard.diff} />
          </div>
        </div>
      )}

      {/* Inline /login & /logout auth card */}
      {authOverlay && (() => {
        const oauthActive =
          authOverlay === "login" &&
          liveAuthState &&
          (liveAuthState.phase === "starting" ||
            liveAuthState.phase === "waiting" ||
            liveAuthState.phase === "awaiting_input" ||
            liveAuthState.phase === "error");
        const q = authFilter.trim().toLowerCase();
        const visibleProviders = authProviders.filter((p) => {
          if (authOverlay === "logout" && !p.stored) return false;
          if (!q) return true;
          return p.id.toLowerCase().includes(q) || p.name.toLowerCase().includes(q);
        });

        return (
          <div class="cli-overlay-card cli-auth-card" role="dialog" aria-label={authOverlay === "login" ? "Provider Sign-in" : "Provider Logout"}>
            <div class="cli-help-header">
              <span class="cli-help-title">
                {authOverlay === "login"
                  ? authApiKeyTarget
                    ? `API Key · ${authApiKeyTarget.name}`
                    : oauthActive
                      ? `Sign in · ${liveAuthState.providerName}`
                      : "Sign in to a Provider"
                  : "Stored Provider Credentials"}
              </span>
              <button
                type="button"
                class="cli-help-close"
                onClick={() => {
                  setAuthOverlay(null);
                  setAuthApiKeyTarget(null);
                  setAuthApiKeyValue("");
                  setAuthOauthInput("");
                }}
                aria-label="Close auth panel"
              >
                <CloseIcon size={16} />
              </button>
            </div>

            {authOverlay === "login" && authApiKeyTarget ? (
              <form
                class="cli-auth-form"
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
                    setAuthOverlay(null);
                  });
                }}
              >
                <input
                  type="password"
                  class="cli-auth-input"
                  placeholder={`Paste ${authApiKeyTarget.name} API key…`}
                  value={authApiKeyValue}
                  autoFocus
                  onInput={(e) => setAuthApiKeyValue((e.target as HTMLInputElement).value)}
                />
                <div class="cli-auth-form-actions">
                  <button
                    type="button"
                    class="cli-mini-btn"
                    onClick={() => {
                      setAuthApiKeyTarget(null);
                      setAuthApiKeyValue("");
                    }}
                  >
                    Back
                  </button>
                  <button
                    type="submit"
                    class="cli-mini-btn is-primary"
                    disabled={authBusy || !authApiKeyValue.trim()}
                  >
                    {authBusy ? "Saving…" : "Save key"}
                  </button>
                </div>
              </form>
            ) : oauthActive && liveAuthState ? (
              <div class="cli-auth-oauth-body">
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
                      class="cli-mini-btn"
                      onClick={() => {
                        void copyText(liveAuthState.deviceCode!.userCode).then((ok) =>
                          onNotify?.("info", ok ? "Copied device code" : liveAuthState.deviceCode!.userCode),
                        );
                      }}
                    >
                      Copy code
                    </button>
                  </div>
                ) : null}

                {liveAuthState.authUrl ? (
                  <div class="cli-auth-form-actions">
                    <button
                      type="button"
                      class="cli-mini-btn is-primary"
                      onClick={() => onOpenExternal?.(liveAuthState.authUrl!)}
                    >
                      Open Browser ↗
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
                          class="cli-mini-btn"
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
                      class="cli-auth-form"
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
                      <input
                        type="text"
                        class="cli-auth-input"
                        placeholder={liveAuthState.prompt.placeholder || "Paste code or URL…"}
                        value={authOauthInput}
                        autoFocus
                        onInput={(e) => setAuthOauthInput((e.target as HTMLInputElement).value)}
                      />
                      <div class="cli-auth-form-actions">
                        <button type="submit" class="cli-mini-btn is-primary">
                          Submit
                        </button>
                      </div>
                    </form>
                  )
                ) : null}

                <div class="cli-auth-form-actions">
                  <button
                    type="button"
                    class="cli-mini-btn"
                    onClick={() => {
                      void onDispatch({
                        action: "auth_cancel",
                        sessionId: liveAuthState.sessionId,
                      });
                    }}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            ) : (
              <div class="cli-auth-list-wrap">
                <input
                  type="text"
                  class="cli-auth-input"
                  placeholder="Filter providers…"
                  value={authFilter}
                  autoFocus
                  onInput={(e) => setAuthFilter((e.target as HTMLInputElement).value)}
                />
                {authLoading ? (
                  <div class="cli-auth-empty">Reading local pi credentials…</div>
                ) : visibleProviders.length === 0 ? (
                  <div class="cli-auth-empty">
                    {authOverlay === "logout"
                      ? "No stored credentials saved via /login. Environment variables and models.json remain unchanged."
                      : "No matching providers."}
                  </div>
                ) : (
                  <div class="cli-auth-list">
                    {visibleProviders.map((p) => (
                      <div key={p.id} class="cli-auth-row">
                        <div class="cli-auth-row-left">
                          {renderBrandIcon ? renderBrandIcon(p.brand, 15) : null}
                          <span class="cli-auth-name">{p.name}</span>
                          {p.stored ? (
                            <span class="cli-auth-badge is-ok">
                              {p.storedType === "oauth" ? "OAuth" : "API Key"}
                            </span>
                          ) : p.configured ? (
                            <span class="cli-auth-badge is-env">
                              {p.configuredType === "oauth" ? "OAuth" : "Env"}
                            </span>
                          ) : (
                            <span class="cli-auth-badge">Not signed in</span>
                          )}
                        </div>
                        <div class="cli-auth-row-actions">
                          {authOverlay === "login" ? (
                            <>
                              {p.hasOauth ? (
                                <button
                                  type="button"
                                  class="cli-mini-btn is-primary"
                                  onClick={() => {
                                    openedAuthUrlRef.current = "";
                                    void onDispatch({
                                      action: "auth_start_oauth",
                                      providerId: p.id,
                                    }).then((res) => {
                                      if (!res.ok) {
                                        onNotify?.("error", res.error || "Failed to start OAuth sign-in");
                                      }
                                    });
                                  }}
                                >
                                  Account
                                </button>
                              ) : null}
                              {p.hasApiKey ? (
                                <button
                                  type="button"
                                  class="cli-mini-btn"
                                  onClick={() => {
                                    setAuthApiKeyValue("");
                                    setAuthApiKeyTarget(p);
                                  }}
                                >
                                  API Key
                                </button>
                              ) : null}
                            </>
                          ) : (
                            <button
                              type="button"
                              class="cli-mini-btn is-danger"
                              disabled={authBusy}
                              onClick={() => {
                                setAuthBusy(true);
                                void onDispatch({
                                  action: "auth_logout",
                                  providerId: p.id,
                                }).then((res) => {
                                  setAuthBusy(false);
                                  if (!res.ok) {
                                    onNotify?.("error", res.error || "Logout failed");
                                    return;
                                  }
                                  onNotify?.("info", res.message || `Logged out of ${p.name}`);
                                  setAuthProviders((prev) =>
                                    prev.map((item) =>
                                      item.id === p.id
                                        ? { ...item, stored: false, storedType: null }
                                        : item,
                                    ),
                                  );
                                });
                              }}
                            >
                              Log out
                            </button>
                          )}
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        );
      })()}

      {/* Inline /settings card */}
      {settingsOpen && (
        <div class="cli-overlay-card cli-settings-card" role="dialog" aria-label="Pi Settings">
          <div class="cli-help-header">
            <span class="cli-help-title">Pi Default Settings</span>
            <button
              type="button"
              class="cli-help-close"
              onClick={() => setSettingsOpen(false)}
              aria-label="Close settings"
            >
              <CloseIcon size={16} />
            </button>
          </div>
          {settingsLoading ? (
            <div class="cli-auth-empty">Loading settings.json…</div>
          ) : (
            <div class="cli-settings-body">
              <label class="cli-settings-field">
                <span class="cli-stats-k">Default model</span>
                <select
                  class="cli-auth-input"
                  value={settingsModelDraft}
                  onChange={(e) => setSettingsModelDraft((e.target as HTMLSelectElement).value)}
                >
                  <option value="">(Auto)</option>
                  {models.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.label} ({m.provider})
                    </option>
                  ))}
                </select>
              </label>

              <label class="cli-settings-field">
                <span class="cli-stats-k">Default thinking</span>
                <select
                  class="cli-auth-input"
                  value={settingsThinkingDraft}
                  onChange={(e) => setSettingsThinkingDraft((e.target as HTMLSelectElement).value)}
                >
                  <option value="">(Auto)</option>
                  {THINKING_LEVELS.map((lvl) => (
                    <option key={lvl} value={lvl}>
                      {lvl}
                    </option>
                  ))}
                </select>
              </label>

              <div class="cli-settings-quick">
                <button
                  type="button"
                  class="cli-mini-btn"
                  onClick={() => {
                    setSettingsOpen(false);
                    openScopedEditor();
                  }}
                >
                  Edit Scoped Models ({settingsInfo?.scopedCount ?? scopedModels.length})
                </button>
                <button
                  type="button"
                  class="cli-mini-btn"
                  onClick={() => {
                    void onDispatch({ action: "reload_catalog", workspaceCwd }).then((res) => {
                      if (res.ok) onNotify?.("info", res.message || "Reloaded catalog");
                      else onNotify?.("error", res.error || "Reload failed");
                    });
                  }}
                >
                  Reload Catalog
                </button>
              </div>

              <div class="cli-auth-form-actions">
                <button
                  type="button"
                  class="cli-mini-btn"
                  onClick={() => setSettingsOpen(false)}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  class="cli-mini-btn is-primary"
                  disabled={settingsSaving}
                  onClick={() => {
                    setSettingsSaving(true);
                    void onDispatch({
                      action: "update_settings",
                      defaultModel: settingsModelDraft || undefined,
                      clearDefaultModel: settingsModelDraft === "",
                      defaultThinking: (settingsThinkingDraft || undefined) as ThinkingEffort | undefined,
                      clearDefaultThinking: settingsThinkingDraft === "",
                    }).then((res) => {
                      setSettingsSaving(false);
                      if (!res.ok) {
                        onNotify?.("error", res.error || "Failed to save settings");
                        return;
                      }
                      if (res.defaultModel !== undefined) {
                        defaultModelSignal.value = res.defaultModel;
                      }
                      if (res.defaultThinking !== undefined) {
                        defaultThinkingSignal.value = res.defaultThinking;
                      }
                      onNotify?.("info", res.message || "Saved settings.json");
                      setSettingsOpen(false);
                    });
                  }}
                >
                  {settingsSaving ? "Saving…" : "Save"}
                </button>
              </div>
            </div>
          )}
        </div>
      )}

      {/* Inline /hotkeys card */}
      {hotkeysOpen && (
        <div class="cli-overlay-card" role="dialog" aria-label="Keyboard shortcuts">
          <div class="cli-help-header">
            <span class="cli-help-title">Keyboard Shortcuts</span>
            <button
              type="button"
              class="cli-help-close"
              onClick={() => setHotkeysOpen(false)}
              aria-label="Close shortcuts"
            >
              <CloseIcon size={16} />
            </button>
          </div>
          <div class="cli-help-grid">
            <div><code>⌘K</code> Session History</div>
            <div><code>Ctrl+P</code> Cycle scoped model</div>
            <div><code>Shift+Tab</code> Cycle thinking effort</div>
            <div><code>⌘[</code> / <code>⌘]</code> Switch sibling</div>
            <div><code>Enter</code> Send / Steer</div>
            <div><code>⇧Enter</code> New line</div>
            <div><code>⌥+Drag</code> Fork node in Global</div>
            <div><code>Esc</code> Close overlay / Back</div>
          </div>
        </div>
      )}

      {/* Inline /help quick reference */}
      {helpOpen && (
        <div class="cli-overlay-card" role="dialog" aria-label="Pi CLI commands">
          <div class="cli-help-header">
            <span class="cli-help-title">Pi CLI Commands &amp; Shortcuts</span>
            <button
              type="button"
              class="cli-help-close"
              onClick={() => setHelpOpen(false)}
              aria-label="Close help"
            >
              <CloseIcon size={16} />
            </button>
          </div>
          <div class="cli-help-grid">
            <div><code>/model</code> / <code>Ctrl+P</code> Switch scoped model</div>
            <div><code>/scoped-models</code> Edit settings.json scope</div>
            <div><code>/thinking</code> / <code>Shift+Tab</code> Cycle effort</div>
            <div><code>/spawn</code> Spawn worker/reviewer</div>
            <div><code>/fork</code> &amp; <code>/tree</code> Branch session</div>
            <div><code>/session</code> &amp; <code>/diff</code> Stats &amp; git diff</div>
            <div><code>/resume</code> / <code>⌘K</code> History drawer</div>
            <div><code>/export</code> &amp; <code>/copy</code> Export Markdown</div>
            <div><code>/delete</code> &amp; <code>/move</code> Remove or transfer node</div>
            <div><code>/ctx</code> &amp; <code>@agy</code> Beam to Antigravity</div>
            <div><code>!&lt;cmd&gt;</code> / <code>!!&lt;cmd&gt;</code> Run shell</div>
            <div><code>⌘[</code> / <code>⌘]</code> Switch sibling · <code>Esc</code> Back</div>
          </div>
        </div>
      )}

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
          {showStopButton ? <StopIcon size={14} /> : <SendArrowIcon size={16} />}
        </button>
      </div>
      </div>
    </div>
  );
}
