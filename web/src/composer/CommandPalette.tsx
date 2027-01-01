import type { ComponentChildren } from "preact";
import { useCallback, useEffect, useRef } from "preact/hooks";
import { CheckIcon, ProviderIcon, StatusLed } from "../icons";
import type {
  AgentNodeSummary,
  AuthProviderInfo,
  ModelCatalogEntry,
  PiSlashCommandEntry,
  ProviderBrand,
  SessionTreeEntry,
  ThinkingEffort,
} from "../types";

export type PaletteMode =
  | "command"
  | "model"
  | "scoped_models"
  | "thinking"
  | "mode"
  | "spawn"
  | "mention"
  | "tree"
  | "move"
  | "bind"
  | "fanout"
  | "auth_login"
  | "auth_logout";

export type CommandCategory = "model" | "session" | "workspace";

export interface SlashCommandDef {
  name: string;
  aliases: string[];
  usage: string;
  argHint?: string;
  description: string;
  insertText: string;
  category: CommandCategory;
  immediate?: boolean;
}

export const THINKING_LEVELS: readonly ThinkingEffort[] = [
  "off",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
] as const;

/**
 * Ensures the selected effort is strictly legal for the target model's supported thinking list.
 */
export function snapEffortForModel(
  desired: ThinkingEffort,
  supported: readonly ThinkingEffort[],
  defaultEffort?: ThinkingEffort | null,
): ThinkingEffort {
  if (supported.length === 0) return desired;
  if (supported.includes(desired)) return desired;
  if (defaultEffort && supported.includes(defaultEffort)) return defaultEffort;
  if (supported.includes("high")) return "high";
  return supported[supported.length - 1];
}

function formatThinkingRange(levels: readonly ThinkingEffort[]): string | null {
  if (levels.length === 0) return null;
  if (levels.length === 1) return levels[0];
  if (levels.length === 2) return `${levels[0]}·${levels[1]}`;
  return `${levels[0]}–${levels[levels.length - 1]}`;
}

export const SLASH_COMMANDS: readonly SlashCommandDef[] = [
  // Model
  {
    name: "/model",
    aliases: ["/m"],
    usage: "/model [spec[:thinking]]",
    argHint: "[model]",
    description: "Switch model & effort",
    insertText: "/model ",
    category: "model",
  },
  {
    name: "/scoped-models",
    aliases: ["/scoped"],
    usage: "/scoped-models",
    description: "Edit enabledModels in settings.json",
    insertText: "/scoped-models",
    category: "model",
    immediate: true,
  },
  {
    name: "/thinking",
    aliases: ["/t"],
    usage: "/thinking <level>",
    argHint: "<level>",
    description: "Set reasoning effort",
    insertText: "/thinking ",
    category: "model",
  },
  {
    name: "/mode",
    aliases: [],
    usage: "/mode <ro|write>",
    argHint: "<ro|write>",
    description: "Switch readonly or write mode",
    insertText: "/mode ",
    category: "model",
  },
  // Session
  {
    name: "/spawn",
    aliases: ["/s"],
    usage: "/spawn [worker|reviewer] [model]",
    argHint: "[role] [model]",
    description: "Spawn a new subagent",
    insertText: "/spawn ",
    category: "session",
  },
  {
    name: "/fanout",
    aliases: ["/fo"],
    usage: "/fanout [reviewer|worker] <m1,m2> <prompt>",
    argHint: "[role] <models> <prompt>",
    description: "Fan out one prompt across models",
    insertText: "/fanout ",
    category: "session",
  },
  {
    name: "/fork",
    aliases: [],
    usage: "/fork [name]",
    argHint: "[name]",
    description: "Fork current session",
    insertText: "/fork",
    category: "session",
    immediate: true,
  },
  {
    name: "/tree",
    aliases: [],
    usage: "/tree",
    description: "Browse branches & fork turn",
    insertText: "/tree",
    category: "session",
    immediate: true,
  },
  {
    name: "/session",
    aliases: ["/stats"],
    usage: "/session",
    description: "Tokens, cache & context %",
    insertText: "/session",
    category: "session",
    immediate: true,
  },
  {
    name: "/diff",
    aliases: [],
    usage: "/diff",
    description: "Git diff & merge command",
    insertText: "/diff",
    category: "session",
    immediate: true,
  },
  {
    name: "/resume",
    aliases: ["/r"],
    usage: "/resume",
    description: "Open Session History (⌘K)",
    insertText: "/resume",
    category: "session",
    immediate: true,
  },
  {
    name: "/new",
    aliases: [],
    usage: "/new",
    description: "Create a new conversation node",
    insertText: "/new",
    category: "session",
    immediate: true,
  },
  {
    name: "/reset",
    aliases: [],
    usage: "/reset",
    description: "Reset current node session in place",
    insertText: "/reset",
    category: "session",
    immediate: true,
  },
  {
    name: "/compact",
    aliases: [],
    usage: "/compact [instructions]",
    argHint: "[hint]",
    description: "Compact session context",
    insertText: "/compact ",
    category: "session",
  },
  {
    name: "/stop",
    aliases: ["/abort"],
    usage: "/stop",
    description: "Abort running turn",
    insertText: "/stop",
    category: "session",
    immediate: true,
  },
  // Board & Auth
  {
    name: "/name",
    aliases: [],
    usage: "/name <handle>",
    argHint: "<handle>",
    description: "Rename current node",
    insertText: "/name ",
    category: "workspace",
  },
  {
    name: "/move",
    aliases: ["/mv"],
    usage: "/move <board>",
    argHint: "<board>",
    description: "Move node to another board",
    insertText: "/move ",
    category: "workspace",
  },
  {
    name: "/delete",
    aliases: [],
    usage: "/delete [@handle]",
    argHint: "[@handle]",
    description: "Remove node & worktree",
    insertText: "/delete ",
    category: "workspace",
  },
  {
    name: "/clear",
    aliases: [],
    usage: "/clear",
    description: "Clear settled nodes",
    insertText: "/clear",
    category: "workspace",
    immediate: true,
  },
  {
    name: "/ctx",
    aliases: [],
    usage: "/ctx [@handle|all]",
    argHint: "[@handle]",
    description: "Attach summary to Antigravity",
    insertText: "/ctx",
    category: "workspace",
    immediate: true,
  },
  {
    name: "/bind",
    aliases: [],
    usage: "/bind [query]",
    argHint: "[conversation]",
    description: "Bind board to an AGY conversation",
    insertText: "/bind ",
    category: "workspace",
  },
  {
    name: "/unbind",
    aliases: [],
    usage: "/unbind",
    description: "Unbind board from AGY conversation",
    insertText: "/unbind",
    category: "workspace",
    immediate: true,
  },
  {
    name: "/back",
    aliases: [],
    usage: "/back",
    description: "Back (⌥[)",
    insertText: "/back",
    category: "workspace",
    immediate: true,
  },
  {
    name: "/forward",
    aliases: [],
    usage: "/forward",
    description: "Forward (⌥])",
    insertText: "/forward",
    category: "workspace",
    immediate: true,
  },
  {
    name: "/global",
    aliases: ["/boards"],
    usage: "/global",
    description: "Global multi-board topology",
    insertText: "/global",
    category: "workspace",
    immediate: true,
  },
  {
    name: "/login",
    aliases: [],
    usage: "/login [provider]",
    argHint: "[provider]",
    description: "Sign in via OAuth or API key",
    insertText: "/login ",
    category: "workspace",
  },
  {
    name: "/logout",
    aliases: [],
    usage: "/logout [provider]",
    argHint: "[provider]",
    description: "Remove stored credentials",
    insertText: "/logout ",
    category: "workspace",
  },
  {
    name: "/reload",
    aliases: [],
    usage: "/reload",
    description: "Reload models & skills",
    insertText: "/reload",
    category: "workspace",
    immediate: true,
  },
];

export type PaletteItem =
  | {
      kind: "command";
      id: string;
      command: SlashCommandDef;
    }
  | {
      kind: "pi_command";
      id: string;
      entry: PiSlashCommandEntry;
    }
  | {
      kind: "model";
      id: string;
      entry: ModelCatalogEntry;
      supportedThinking: ThinkingEffort[];
      section?: "scoped" | "all";
    }
  | {
      kind: "expand_all_models";
      id: string;
      hiddenCount: number;
    }
  | {
      kind: "scoped_toggle";
      id: string;
      entry: ModelCatalogEntry;
      enabled: boolean;
    }
  | {
      kind: "thinking";
      id: string;
      level: ThinkingEffort;
      active: boolean;
    }
  | {
      kind: "mode";
      id: string;
      mode: "readonly" | "write";
      label: string;
      description: string;
      active: boolean;
    }
  | {
      kind: "spawn";
      id: string;
      label: string;
      insertText: string;
      description: string;
      badge?: string;
      brand?: ProviderBrand;
    }
  | {
      kind: "mention_node";
      id: string;
      node: AgentNodeSummary;
    }
  | {
      kind: "mention_special";
      id: string;
      handle: "all" | "agy";
      label: string;
      description: string;
    }
  | {
      kind: "tree_entry";
      id: string;
      entry: SessionTreeEntry;
    }
  | {
      kind: "move_target";
      id: string;
      boardId: string;
      label: string;
      meta: string;
    }
  | {
      kind: "bind_target";
      id: string;
      conversationId: string;
      title: string;
      workspaceCwd: string;
      meta: string;
      boundOther: boolean;
      active: boolean;
    }
  | {
      kind: "fanout_model";
      id: string;
      modelId: string;
      brand: ProviderBrand;
      label: string;
      selected: boolean;
      insertText: string;
    }
  | {
      kind: "auth_provider";
      id: string;
      provider: AuthProviderInfo;
      mode: "login" | "logout";
      section?: "signed_in" | "available";
    };

export interface CommandPaletteProps {
  open: boolean;
  mode: PaletteMode;
  items: PaletteItem[];
  selectedIndex: number;
  selectedEffort: ThinkingEffort;
  selectedAuthMethod?: "oauth" | "api_key";
  loadingMessage?: string | null;
  scopedCount?: number;
  scopedSaved?: boolean;
  onSelectIndex: (index: number) => void;
  onChooseItem: (item: PaletteItem, effort?: ThinkingEffort) => void;
  onChooseAuthMethod?: (provider: AuthProviderInfo, method: "oauth" | "api_key") => void;
  onChangeEffort: (effort: ThinkingEffort) => void;
  onClose: () => void;
  renderBrandIcon?: (brand: ProviderBrand, size?: number) => ComponentChildren;
}

function formatContextWindow(tokens: number | null): string | null {
  if (!tokens || tokens <= 0) return null;
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  if (tokens >= 1_000) return `${Math.round(tokens / 1_000)}k`;
  return String(tokens);
}

function formatShortModel(model: string | null): string {
  if (!model) return "default";
  const slash = model.lastIndexOf("/");
  return slash >= 0 ? model.slice(slash + 1) : model;
}

function modeTitle(mode: PaletteMode): string {
  switch (mode) {
    case "command":
      return "Commands";
    case "model":
      return "Models";
    case "scoped_models":
      return "Scoped Models";
    case "thinking":
      return "Thinking Effort";
    case "mode":
      return "Execution Mode";
    case "spawn":
      return "Spawn Subagent";
    case "mention":
      return "Route Target";
    case "tree":
      return "Session Tree";
    case "move":
      return "Move to Board";
    case "bind":
      return "Bind to AGY Conversation";
    case "fanout":
      return "Fan Out Models";
    case "auth_login":
      return "Sign In";
    case "auth_logout":
      return "Log Out";
  }
}

export function CommandPalette({
  open,
  mode,
  items,
  selectedIndex,
  selectedEffort,
  selectedAuthMethod = "oauth",
  loadingMessage,
  scopedCount,
  scopedSaved,
  onSelectIndex,
  onChooseItem,
  onChooseAuthMethod,
  onChangeEffort,
  onClose,
  renderBrandIcon,
}: CommandPaletteProps) {
  const listRef = useRef<HTMLDivElement>(null);
  const lastPointerRef = useRef<{ x: number; y: number } | null>(null);

  // Instant scroll prevents smooth-scroll lag & keeps keyboard navigation razor-sharp
  useEffect(() => {
    if (!open || !listRef.current) return;
    const activeEl = listRef.current.querySelector<HTMLElement>(".cp-item.is-selected");
    if (activeEl) {
      activeEl.scrollIntoView({ block: "nearest", behavior: "instant" });
    }
  }, [open, selectedIndex, items.length]);

  // Only select via mouse when cursor genuinely moved (prevents stationary mouse hijacking ↑/↓)
  const handleItemPointerMove = useCallback(
    (idx: number, e: MouseEvent) => {
      const prev = lastPointerRef.current;
      if (prev && prev.x === e.clientX && prev.y === e.clientY) return;
      lastPointerRef.current = { x: e.clientX, y: e.clientY };
      if (idx !== selectedIndex) {
        onSelectIndex(idx);
      }
    },
    [selectedIndex, onSelectIndex],
  );

  if (!open) return null;

  const selectedItem = items[selectedIndex];
  const activeModelItem =
    mode === "model" && selectedItem?.kind === "model" ? selectedItem : null;
  const activeEffortLevels = activeModelItem
    ? activeModelItem.supportedThinking.length > 0
      ? activeModelItem.supportedThinking
      : activeModelItem.entry.reasoning
        ? THINKING_LEVELS
        : []
    : null;
  const activeEffectiveEffort =
    activeModelItem && activeEffortLevels && activeEffortLevels.length > 0
      ? snapEffortForModel(
          selectedEffort,
          activeEffortLevels,
          activeModelItem.entry.defaultThinking,
        )
      : selectedEffort;

  let prevModelSection: string | undefined;
  let prevAuthSection: string | undefined;
  let prevCmdSection: string | undefined;
  let emittedCmdSection = false;
  const commandSections = new Set<string>();
  if (mode === "command") {
    for (const it of items) {
      if (it.kind === "command") commandSections.add(it.command.category);
      else if (it.kind === "pi_command") commandSections.add("skills");
    }
  }
  const showCommandSections = mode === "command" && commandSections.size > 1;
  const commandSectionLabel = (cat: string) => {
    switch (cat) {
      case "model":
        return "Model";
      case "session":
        return "Session";
      case "workspace":
        return "Board & Auth";
      default:
        return "Skills & Prompts";
    }
  };

  return (
    <div
      class="cp-popover"
      role="listbox"
      aria-label={modeTitle(mode)}
      onMouseDown={(e) => {
        e.preventDefault();
      }}
    >
      {mode !== "command" ? (
        <div class="cp-header">
          <span class="cp-title">{modeTitle(mode)}</span>
        </div>
      ) : null}

      <div class="cp-list" ref={listRef}>
        {loadingMessage ? (
          <div class="cp-empty">{loadingMessage}</div>
        ) : items.length === 0 ? (
          <div class="cp-empty">
            {mode === "auth_logout"
              ? "No stored credentials saved via /login."
              : `No matching ${modeTitle(mode).toLowerCase()} found.`}{" "}
            <button type="button" class="cp-dismiss-inline" onClick={onClose}>
              Dismiss
            </button>
          </div>
        ) : (
          items.map((item, idx) => {
            const isSelected = idx === selectedIndex;

            if (item.kind === "command") {
              const { command } = item;
              const showSection =
                showCommandSections && command.category !== prevCmdSection;
              const isFirstSection = showSection && !emittedCmdSection;
              if (showSection) {
                prevCmdSection = command.category;
                emittedCmdSection = true;
              }
              return (
                <>
                  {showSection ? (
                    <div
                      key={`sec-${command.category}`}
                      class={`cp-section-label${isFirstSection ? " is-first" : ""}`}
                    >
                      {commandSectionLabel(command.category)}
                    </div>
                  ) : null}
                  <button
                    key={item.id}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    class={`cp-item cp-item-cmd${isSelected ? " is-selected" : ""}`}
                    onMouseMove={(e) => handleItemPointerMove(idx, e)}
                    onClick={() => onChooseItem(item)}
                  >
                    <div class="cp-cmd-left">
                      <span class="cp-cmd-usage">{command.name}</span>
                      {command.argHint && (
                        <span class="cp-cmd-arg">{command.argHint}</span>
                      )}
                    </div>
                    <span class="cp-item-desc">{command.description}</span>
                  </button>
                </>
              );
            }

            if (item.kind === "pi_command") {
              const { entry } = item;
              const showSection =
                showCommandSections && prevCmdSection !== "skills";
              const isFirstSection = showSection && !emittedCmdSection;
              if (showSection) {
                prevCmdSection = "skills";
                emittedCmdSection = true;
              }
              return (
                <>
                  {showSection ? (
                    <div
                      key="sec-skills"
                      class={`cp-section-label${isFirstSection ? " is-first" : ""}`}
                    >
                      {commandSectionLabel("skills")}
                    </div>
                  ) : null}
                  <button
                    key={item.id}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    class={`cp-item cp-item-cmd${isSelected ? " is-selected" : ""}`}
                    onMouseMove={(e) => handleItemPointerMove(idx, e)}
                    onClick={() => onChooseItem(item)}
                  >
                    <div class="cp-cmd-left">
                      <span class="cp-cmd-usage">{entry.name}</span>
                      <span class="cp-badge">{entry.source}</span>
                    </div>
                    <span class="cp-item-desc">{entry.description}</span>
                  </button>
                </>
              );
            }

            if (item.kind === "model") {
              const { entry } = item;
              const ctx = formatContextWindow(entry.contextWindow);
              const rangeLabel = formatThinkingRange(item.supportedThinking);
              const showSectionHeader =
                item.section && item.section !== prevModelSection;
              prevModelSection = item.section;

              return (
                <div key={item.id} class="cp-model-group-item">
                  {showSectionHeader ? (
                    <div class="cp-section-label">
                      {item.section === "scoped" ? "Scoped Models" : "All Models"}
                    </div>
                  ) : null}
                  <button
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    class={`cp-item cp-item-model-row${isSelected ? " is-selected" : ""}`}
                    onMouseMove={(e) => handleItemPointerMove(idx, e)}
                    onClick={() =>
                      onChooseItem(
                        item,
                        item.supportedThinking.length > 0
                          ? snapEffortForModel(
                              isSelected ? activeEffectiveEffort : selectedEffort,
                              item.supportedThinking,
                              entry.defaultThinking,
                            )
                          : entry.defaultThinking ?? selectedEffort,
                      )
                    }
                  >
                    <div class="cp-model-id-group">
                      {renderBrandIcon && (
                        <span class="cp-brand-slot">
                          {renderBrandIcon(entry.brand, 15)}
                        </span>
                      )}
                      <span class="cp-model-label">{entry.label || entry.modelId}</span>
                      <span class="cp-model-provider">{entry.provider}</span>
                    </div>
                    <div class="cp-model-meta">
                      {entry.isDefault && <span class="cp-badge">default</span>}
                      {rangeLabel && <span class="cp-ctx-badge">{rangeLabel}</span>}
                      {ctx && <span class="cp-ctx-badge">{ctx}</span>}
                    </div>
                  </button>
                </div>
              );
            }

            if (item.kind === "expand_all_models") {
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item cp-expand-row${isSelected ? " is-selected" : ""}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <span class="cp-expand-label">
                    Show all {item.hiddenCount} other models…
                  </span>
                  <span class="cp-badge">Tab</span>
                </button>
              );
            }

            if (item.kind === "scoped_toggle") {
              const { entry, enabled } = item;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item cp-item-scoped${isSelected ? " is-selected" : ""}${enabled ? "" : " is-unscoped"}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    <span class="cp-check-slot" aria-hidden="true">
                      {enabled ? <CheckIcon size={14} /> : null}
                    </span>
                    {renderBrandIcon && (
                      <span class="cp-brand-slot">
                        {renderBrandIcon(entry.brand, 15)}
                      </span>
                    )}
                    <span class="cp-model-label">{entry.label || entry.modelId}</span>
                    <span class="cp-model-provider">{entry.provider}</span>
                  </div>
                </button>
              );
            }

            if (item.kind === "thinking") {
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item${isSelected ? " is-selected" : ""}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    <span class="cp-cmd-usage">{item.level}</span>
                    {item.active && <span class="cp-badge cp-badge-accent">current</span>}
                  </div>
                  <span class="cp-item-desc">
                    {item.level === "off"
                      ? "Disable extended reasoning"
                      : `Set thinking effort to ${item.level}`}
                  </span>
                </button>
              );
            }

            if (item.kind === "mode") {
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item${isSelected ? " is-selected" : ""}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    <span class="cp-cmd-usage">{item.label}</span>
                    {item.active && <span class="cp-badge cp-badge-accent">current</span>}
                  </div>
                  <span class="cp-item-desc">{item.description}</span>
                </button>
              );
            }

            if (item.kind === "spawn") {
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item${isSelected ? " is-selected" : ""}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    {item.brand && renderBrandIcon && (
                      <span class="cp-brand-slot">
                        {renderBrandIcon(item.brand, 14)}
                      </span>
                    )}
                    <span class="cp-cmd-usage">{item.label}</span>
                    {item.badge && <span class="cp-badge">{item.badge}</span>}
                  </div>
                  <span class="cp-item-desc">{item.description}</span>
                </button>
              );
            }

            if (item.kind === "tree_entry") {
              const { entry } = item;
              const indent = Math.min(entry.depth, 6) * 10;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item cp-tree-item${isSelected ? " is-selected" : ""}`}
                  style={{ paddingLeft: `${8 + indent}px` }}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    <span
                      class={`cp-tree-dot${entry.onActiveBranch ? " is-active" : ""}`}
                      title={entry.onActiveBranch ? "Active branch" : "Alternate branch"}
                    />
                    <span class="cp-badge">{entry.role}</span>
                    <span class="cp-item-desc">{entry.preview || entry.id}</span>
                  </div>
                  <span class="cp-ctx-badge">Fork</span>
                </button>
              );
            }

            if (item.kind === "auth_provider") {
              const { provider: p, mode: authMode } = item;
              const showSection =
                item.section && item.section !== prevAuthSection;
              prevAuthSection = item.section;
              const bothMethods = authMode === "login" && p.hasOauth && p.hasApiKey;
              const activeMethod: "oauth" | "api_key" = bothMethods
                ? selectedAuthMethod
                : p.hasOauth
                  ? "oauth"
                  : "api_key";

              return (
                <div key={item.id} class="cp-model-group-item">
                  {showSection ? (
                    <div class="cp-section-label">
                      {item.section === "signed_in" ? "Signed In" : "Available"}
                    </div>
                  ) : null}
                  <div
                    role="option"
                    aria-selected={isSelected}
                    class={`cp-item cp-item-auth${isSelected ? " is-selected" : ""}`}
                    onMouseMove={(e) => handleItemPointerMove(idx, e)}
                    onClick={() => onChooseItem(item)}
                  >
                    <div class="cp-model-id-group">
                      <span class="cp-brand-slot">
                        <ProviderIcon
                          providerId={p.id}
                          name={p.name}
                          brand={p.brand}
                          size={15}
                        />
                      </span>
                      <span class="cp-model-label">{p.name}</span>
                      {p.stored ? (
                        <span class="cp-auth-badge is-ok">
                          {p.storedType === "oauth" ? "OAuth" : "API Key"}
                        </span>
                      ) : p.configured ? (
                        <span class="cp-auth-badge is-env">
                          {p.configuredType === "oauth" ? "OAuth" : "Env"}
                        </span>
                      ) : null}
                    </div>
                    <div class="cp-auth-actions">
                      {authMode === "login" ? (
                        <>
                          {p.hasOauth ? (
                            <button
                              type="button"
                              class={`cp-auth-method${isSelected && activeMethod === "oauth" ? " is-active" : ""}`}
                              onClick={(e) => {
                                e.stopPropagation();
                                onChooseAuthMethod?.(p, "oauth");
                              }}
                            >
                              Account
                            </button>
                          ) : null}
                          {p.hasApiKey ? (
                            <button
                              type="button"
                              class={`cp-auth-method${isSelected && activeMethod === "api_key" ? " is-active" : ""}`}
                              onClick={(e) => {
                                e.stopPropagation();
                                onChooseAuthMethod?.(p, "api_key");
                              }}
                            >
                              API Key
                            </button>
                          ) : null}
                        </>
                      ) : (
                        <button
                          type="button"
                          class={`cp-auth-method is-danger${isSelected ? " is-active-danger" : ""}`}
                          onClick={(e) => {
                            e.stopPropagation();
                            onChooseItem(item);
                          }}
                        >
                          Log out
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              );
            }

            if (item.kind === "move_target") {
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item${isSelected ? " is-selected" : ""}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    <span class="cp-cmd-usage">{item.label}</span>
                  </div>
                  <span class="cp-item-desc">{item.meta}</span>
                </button>
              );
            }

            if (item.kind === "bind_target") {
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item${isSelected ? " is-selected" : ""}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    <span class={`agy-bind-dot${item.active ? " is-active" : ""}`} />
                    <span class="cp-cmd-usage">{item.title}</span>
                    {item.boundOther ? <span class="cp-badge">rebind</span> : null}
                  </div>
                  <span class="cp-item-desc">{item.meta}</span>
                </button>
              );
            }

            if (item.kind === "fanout_model") {
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item${isSelected ? " is-selected" : ""}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    {renderBrandIcon && (
                      <span class="cp-brand-slot">
                        {renderBrandIcon(item.brand, 14)}
                      </span>
                    )}
                    <span class="cp-cmd-usage">{item.label}</span>
                    {item.selected ? <CheckIcon size={13} /> : null}
                  </div>
                  <span class="cp-item-desc">{item.selected ? "Selected" : "Append"}</span>
                </button>
              );
            }

            if (item.kind === "mention_node") {
              const { node } = item;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  class={`cp-item${isSelected ? " is-selected" : ""}`}
                  onMouseMove={(e) => handleItemPointerMove(idx, e)}
                  onClick={() => onChooseItem(item)}
                >
                  <div class="cp-item-main">
                    <StatusLed
                      status={node.status}
                      activityKind={node.activity.kind}
                      size="sm"
                    />
                    {renderBrandIcon && (
                      <span class="cp-brand-slot">
                        {renderBrandIcon(node.brand, 14)}
                      </span>
                    )}
                    <span class="cp-mention-handle">@{node.handle}</span>
                    {node.role && (
                      <span class="cp-badge">{node.role}</span>
                    )}
                    <span class="cp-badge">
                      {node.mode === "readonly" ? "RO" : "WRITE"}
                    </span>
                  </div>
                  <span class="cp-item-desc">
                    {formatShortModel(node.model)} · {node.status}
                  </span>
                </button>
              );
            }

            // mention_special (@all / @agy)
            return (
              <button
                key={item.id}
                type="button"
                role="option"
                aria-selected={isSelected}
                class={`cp-item${isSelected ? " is-selected" : ""}`}
                onMouseMove={(e) => handleItemPointerMove(idx, e)}
                onClick={() => onChooseItem(item)}
              >
                <div class="cp-item-main">
                  <span class="cp-mention-handle">@{item.handle}</span>
                  <span class="cp-badge">{item.label}</span>
                </div>
                <span class="cp-item-desc">{item.description}</span>
              </button>
            );
          })
        )}
      </div>

      {/* Live dynamic thinking effort bar showing strictly the highlighted model's supported levels */}
      {activeModelItem && activeEffortLevels && activeEffortLevels.length > 0 ? (
        <div class="cp-sticky-effort-bar" onClick={(e) => e.stopPropagation()}>
          <span class="cp-effort-label">Thinking</span>
          <div class="cp-effort-pills">
            {activeEffortLevels.map((lvl) => (
              <button
                key={lvl}
                type="button"
                class={`cp-effort-pill${activeEffectiveEffort === lvl ? " is-active" : ""}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onChangeEffort(lvl);
                }}
              >
                {lvl}
              </button>
            ))}
          </div>
        </div>
      ) : null}

      {/* Instant-save status footer for /scoped-models */}
      {mode === "scoped_models" ? (
        <div class="cp-scoped-footer">
          <span class="cp-hint">{scopedCount ?? 0} selected</span>
          {scopedSaved ? (
            <span class="cp-scoped-saved">Saved ✓</span>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
