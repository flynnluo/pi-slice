// Frozen 1:1 TypeScript wire contracts mirroring src/domain.rs.
// All JSON object keys use camelCase; tagged enums use snake_case discriminants.

// ============================================================================
// Core Enums
// ============================================================================

export type AgentRole = "reviewer" | "worker";

export type ExecMode = "readonly" | "write";

export type ThinkingEffort =
  | "off"
  | "minimal"
  | "low"
  | "medium"
  | "high"
  | "xhigh"
  | "max";

export type ProviderBrand =
  | "openai"
  | "gemini"
  | "claude"
  | "deepseek"
  | "qwen"
  | "kimi"
  | "grok"
  | "meta"
  | "xiaomi"
  | "glm"
  | "minimax"
  | "mistral"
  | "other";

export type NodeStatus =
  | "spawning"
  | "running"
  | "compacting"
  | "idle"
  | "hibernated"
  | "aborted"
  | "error";

export type ParentKind =
  | { kind: "agy" }
  | { kind: "direct" }
  | { kind: "node"; id: string };

export type PullMode = "fork" | "adopt";

export type NodeEngine = "pi" | "agy_native";

export interface NativeNodeMeta {
  subagentType: string;
  roleLabel?: string | null;
  childConversationId?: string | null;
  dataSource: "child_transcript" | "parent_only" | "hooks_only" | (string & {});
  degradedReason?: string | null;
  workspaceMode?: string | null;
}

export type LiveActivityKind =
  | "thinking"
  | "streaming"
  | "tool"
  | "bash"
  | "peer"
  | "settled"
  | "error"
  | (string & {});

export type PeerEdgeKind =
  | "context_relay"
  | "peer_send"
  | "beam_agy"
  | (string & {});

export type TimelineRole = "user" | "assistant" | "peer" | "bash" | "system";

export type NoticeLevel = "info" | "warning" | "error" | (string & {});

// ============================================================================
// Core Domain Entities
// ============================================================================

export interface WorktreeInfo {
  branch: string;
  path: string;
  baseCommit: string;
  mergedOrCleaned: boolean;
}

export interface LiveActivity {
  kind: LiveActivityKind;
  summary: string;
  updatedAt: number;
}

export interface AgentNodeSummary {
  nodeId: string;
  boardId: string;
  handle: string;
  handleLocked: boolean;
  title: string;
  taskBrief: string;
  parent: ParentKind;
  depth: number;
  role: AgentRole | null;
  mode: ExecMode;
  brand: ProviderBrand;
  model: string | null;
  thinking: ThinkingEffort | null;
  cwd: string;
  worktree: WorktreeInfo | null;
  sessionId: string;
  sessionFile: string | null;
  status: NodeStatus;
  dockedToAgy: boolean;
  activity: LiveActivity;
  conclusionPreview: string | null;
  touchedFiles: string[];
  diffStat: string | null;
  interventions: string[];
  contextFrom: string[];
  startedAt: number | null;
  finishedAt?: number | null;
  createdAt: number;
  updatedAt: number;
  tokenTotal: number;
  contextPct: number | null;
  decodeTps: number | null;
  lastError: string | null;
  engine?: NodeEngine;
  nativeMeta?: NativeNodeMeta | null;
  handoffContext?: string | null;
}

export interface PeerEdge {
  id: string;
  fromNodeId: string;
  fromHandle: string;
  toNodeId: string;
  toHandle: string;
  kind: PeerEdgeKind;
  active: boolean;
  label: string | null;
  timestamp: number;
}

export interface BeamPulse {
  id: string;
  boardId: string;
  fromNodeId: string;
  /** "agy" or target nodeId */
  toTarget: string;
  kind: PeerEdgeKind;
  timestamp: number;
}

export type BoardArchiveReason = "manual" | "agy_archived" | "agy_deleted";
export type BoundConversationState = "unknown" | "live" | "archived" | "deleted";
export type BoardTitleSource = "default" | "boundFallback" | "boundLive" | "manual";
export type AgySyncFreshness = "live" | "recent" | "aged" | "never";

export interface BoardSnapshot {
  boardId: string;
  workspaceCwd: string;
  pending: boolean;
  title: string;
  nodes: AgentNodeSummary[];
  edges: PeerEdge[];
  createdAt: number;
  updatedAt: number;
  revision: number;
  hiddenNativeCount?: number;
  boundConversationId?: string | null;
  boundConversationTitle?: string | null;
  boundConversationStale?: boolean;
  boundConversationState?: BoundConversationState;
  titleSource?: BoardTitleSource;
  archived?: boolean;
  archivedAt?: number | null;
  archiveReason?: BoardArchiveReason | null;
}

export interface BoardNodePreview {
  nodeId: string;
  handle: string;
  parent: ParentKind;
  brand: ProviderBrand;
  model: string | null;
  thinking: ThinkingEffort | null;
  mode: ExecMode;
  status: NodeStatus;
  activityKind: string;
  activitySummary?: string;
  startedAt?: number | null;
  finishedAt?: number | null;
  contextPct?: number | null;
  decodeTps?: number | null;
  updatedAt: number;
  engine?: NodeEngine;
  subagentType?: string | null;
  displayName?: string | null;
}

export interface BoardListEntry {
  boardId: string;
  workspaceCwd: string;
  title: string;
  pending: boolean;
  nodeCount: number;
  runningCount: number;
  updatedAt: number;
  nodes?: BoardNodePreview[];
  boundConversationId?: string | null;
  boundConversationTitle?: string | null;
  boundConversationStale?: boolean;
  boundConversationState?: BoundConversationState;
  titleSource?: BoardTitleSource;
  archived?: boolean;
  archivedAt?: number | null;
  archiveReason?: BoardArchiveReason | null;
}

export interface AgySyncStatus {
  mode: "live" | "snapshot_augmented" | "snapshot_stale" | "local_only" | (string & {});
  source: "conversation_service" | "live_cache" | "hint" | (string & {});
  syncedAt?: number | null;
  snapshotAgeMs?: number | null;
  addedFromHints?: number;
  freshness?: AgySyncFreshness;
  /** Union of bind-hidden + History-hidden conversations. */
  hiddenCount?: number;
  reason?: string | null;
  detail?: string | null;
}

export interface AgyConversationSummary {
  conversationId: string;
  title: string;
  workspaceCwd: string;
  runState?: string | null;
  runStateSource?: "live" | "local" | "snapshot" | (string & {}) | null;
  updatedAt: number;
  pinned?: boolean;
  nativeSubagentCount: number;
  activeNativeCount: number;
  boundBoardId?: string | null;
  boundBoardTitle?: string | null;
  augmented?: boolean;
  /** Augmented local row with last activity > 12h. */
  older?: boolean;
  source: "conversation_service" | "live_cache" | "hint" | "brain" | (string & {});
}

export interface OrphanWorktreeInfo {
  path: string;
  branch?: string | null;
  boardHint: string;
  updatedAt: number;
}

export interface TurnTelemetry {
  turnIndex: number;
  model?: string | null;
  inputTokens: number;
  outputTokens: number;
  cacheRead: number;
  cacheWrite: number;
  totalTokens: number;
  timestamp: number;
}

export interface ModelCatalogEntry {
  id: string;
  provider: string;
  modelId: string;
  label: string;
  brand: ProviderBrand;
  familySlug: string;
  pinned: boolean;
  isDefault: boolean;
  reasoning: boolean;
  defaultThinking: ThinkingEffort | null;
  supportedThinking: ThinkingEffort[];
  contextWindow: number | null;
}

export interface HistorySessionMeta {
  sessionId: string;
  filePath: string;
  title: string;
  cwd: string;
  model: string | null;
  brand: ProviderBrand;
  messageCount: number;
  preview: string;
  createdAt: number;
  updatedAt: number;
  fileSize: number;
  liveStatus?: NodeStatus | null;
  liveActivityKind?: string | null;
  terminalStatus?: NodeStatus | null;
  lastError?: string | null;
  boardOnly?: boolean | null;
  boardId?: string | null;
  boardTitle?: string | null;
  nodeId?: string | null;
  engine?: NodeEngine | null;
  archived?: boolean | null;
  subagentType?: string | null;
  conversationId?: string | null;
  conversationTitle?: string | null;
  conversationState?: BoundConversationState | null;
  historyHidden?: boolean | null;
}

export interface PiSlashCommandEntry {
  name: string;
  description: string;
  source: "skill" | "prompt" | "extension" | (string & {});
  path?: string | null;
}

export interface SessionTreeEntry {
  id: string;
  parentId?: string | null;
  role: string;
  preview: string;
  timestamp: number;
  onActiveBranch: boolean;
  depth: number;
}

export interface SessionStatsInfo {
  nodeId: string;
  handle: string;
  sessionId: string;
  sessionFile?: string | null;
  model?: string | null;
  thinking?: ThinkingEffort | null;
  cwd: string;
  tokenTotal: number;
  inputTokens: number;
  outputTokens: number;
  cacheRead: number;
  cacheWrite: number;
  contextPct?: number | null;
  messageCount: number;
  worktreeBranch?: string | null;
  worktreePath?: string | null;
  diffStat?: string | null;
  touchedFiles: string[];
  cacheHitRate?: number | null;
  turns?: TurnTelemetry[];
}

// ============================================================================
// Timeline & Node Detail Stream
// ============================================================================

export interface TokenUsage {
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  total: number;
}

export interface ToolDiff {
  before?: string | null;
  after?: string | null;
  unified?: string | null;
  filePath?: string | null;
}

export type TimelineBlock =
  | {
      type: "text";
      text: string;
    }
  | {
      type: "thinking";
      text: string;
      collapsed?: boolean;
      durationMs?: number | null;
    }
  | {
      type: "tool_call";
      toolCallId: string;
      toolName: string;
      args: unknown;
      result?: string | null;
      isError: boolean;
      durationMs?: number | null;
      diff?: ToolDiff | null;
      filePath?: string | null;
      status: "running" | "done" | "error" | (string & {});
    }
  | {
      type: "bash";
      command: string;
      output: string;
      exitCode?: number | null;
      isError: boolean;
      running: boolean;
      excludeFromContext: boolean;
    }
  | {
      type: "peer_message";
      direction: "in" | "out" | (string & {});
      peerNodeId: string;
      peerHandle: string;
      text: string;
      hopCount: number;
    }
  | {
      type: "system_notice";
      level: NoticeLevel;
      text: string;
    }
  | {
      type: "compaction";
      summary: string;
      tokensBefore?: number | null;
      tokensAfter?: number | null;
      inProgress: boolean;
    }
  | {
      type: "image";
      mimeType: string;
      data: string;
    };

export interface TimelineItem {
  id: string;
  role: TimelineRole;
  blocks: TimelineBlock[];
  createdAt: number;
  updatedAt: number;
  streaming: boolean;
  model?: string | null;
  errorMessage?: string | null;
  usage?: TokenUsage | null;
}

export interface NodeDetailStream {
  nodeId: string;
  items: TimelineItem[];
  queuedSteer: string[];
  queuedFollowUp: string[];
  revision: number;
}

export interface HistoryPreview {
  meta: HistorySessionMeta;
  items: TimelineItem[];
  truncated: boolean;
}

// ============================================================================
// Event Bus & RPC Wire Contracts
// ============================================================================

export type ItemDeltaField =
  | "text"
  | "thinking"
  | "output"
  | "tool_partial"
  | (string & {});

export type BoardEvent =
  | {
      type: "board_snapshot";
      snapshot: BoardSnapshot;
    }
  | {
      type: "board_rebound";
      oldBoardId: string;
      newBoardId: string;
      snapshot: BoardSnapshot;
    }
  | {
      type: "node_upsert";
      boardId: string;
      node: AgentNodeSummary;
    }
  | {
      type: "node_removed";
      boardId: string;
      nodeId: string;
    }
  | {
      type: "item_upsert";
      boardId: string;
      nodeId: string;
      item: TimelineItem;
      revision: number;
    }
  | {
      type: "item_delta";
      boardId: string;
      nodeId: string;
      itemId: string;
      blockIndex: number;
      field: ItemDeltaField;
      delta: string;
      revision: number;
    }
  | {
      type: "queue_updated";
      boardId: string;
      nodeId: string;
      queuedSteer: string[];
      queuedFollowUp: string[];
      revision: number;
    }
  | {
      type: "peer_edge_upsert";
      boardId: string;
      edge: PeerEdge;
    }
  | {
      type: "beam_pulse";
      pulse: BeamPulse;
    }
  | {
      type: "catalog_updated";
      models: ModelCatalogEntry[];
    }
  | {
      type: "auth_state";
      state: AuthLoginState;
    }
  | {
      type: "boards_updated";
      boards: BoardListEntry[];
      activeBoardId?: string | null;
      activeBoardTitle?: string | null;
    }
  | {
      type: "agy_conversations_updated";
      conversations: AgyConversationSummary[];
      syncStatus?: AgySyncStatus | null;
    }
  | {
      type: "focus_node";
      boardId: string;
      nodeId?: string | null;
      handle?: string | null;
    }
  | {
      type: "notice";
      boardId?: string | null;
      level: NoticeLevel;
      message: string;
    };

export interface SpawnTaskInput {
  task: string;
  role?: AgentRole;
  model?: string;
  thinking?: ThinkingEffort;
  mode?: ExecMode;
  isolated?: boolean;
  name?: string;
  contextFrom?: string[];
}

export interface UiImageAttachment {
  mimeType: string;
  data: string;
}

export interface PiOpenHint {
  boardId: string;
  workspaceCwd?: string;
  focusNodeId?: string;
  focusHandle?: string;
  /** Owning AGY conversation id (pi_open hint; accepts conversation_id / conversationId). */
  conversationId?: string;
}

export interface UiBootstrapRequest {
  boardId?: string;
  workspaceCwd?: string;
  includeModels?: boolean;
}

export interface UiBootstrapResponse {
  board: BoardSnapshot;
  boards: BoardListEntry[];
  models: ModelCatalogEntry[];
  scopedModels?: string[];
  piCommands?: PiSlashCommandEntry[];
  defaultModel: string | null;
  defaultThinking: ThinkingEffort | null;
  eventCursor: number;
  focusNodeId?: string;
  serverVersion: string;
  agyConversations?: AgyConversationSummary[];
  agySyncStatus?: AgySyncStatus | null;
}

export interface UiEventsRequest {
  boardId?: string;
  cursor: number;
  waitMs?: number;
  client?: "panel" | "inline";
}

export interface UiEventsResponse {
  boardId: string;
  cursor: number;
  reset?: boolean;
  events: BoardEvent[];
}

export type UiDispatchRequest =
  | {
      action: "spawn_direct";
      boardId?: string;
      workspaceCwd?: string;
      prompt?: string;
      role?: AgentRole;
      mode?: ExecMode;
      model?: string;
      thinking?: ThinkingEffort;
      isolated?: boolean;
      name?: string;
      images?: UiImageAttachment[];
    }
  | {
      action: "send";
      boardId?: string;
      nodeId: string;
      message: string;
      images?: UiImageAttachment[];
    }
  | {
      action: "steer";
      boardId?: string;
      nodeId: string;
      message: string;
    }
  | {
      action: "follow_up";
      boardId?: string;
      nodeId: string;
      message: string;
    }
  | {
      action: "abort";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "bash";
      boardId?: string;
      nodeId: string;
      command: string;
      excludeFromContext?: boolean;
    }
  | {
      action: "set_model";
      boardId?: string;
      nodeId: string;
      model: string;
      thinking?: ThinkingEffort;
    }
  | {
      action: "set_thinking";
      boardId?: string;
      nodeId: string;
      thinking: ThinkingEffort;
    }
  | {
      action: "set_mode";
      boardId?: string;
      nodeId: string;
      mode: ExecMode;
    }
  | {
      action: "rename";
      boardId?: string;
      nodeId: string;
      handle: string;
    }
  | {
      action: "new_session";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "compact";
      boardId?: string;
      nodeId: string;
      instructions?: string;
    }
  | {
      action: "mark_docked";
      boardId?: string;
      nodeIds: string[];
      docked?: boolean;
    }
  | {
      action: "delete_node";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "clear_settled";
      boardId?: string;
    }
  | {
      action: "hide_native";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "archive_native";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "restore_native";
      boardId?: string;
      nodeId?: string;
      conversationId?: string;
    }
  | {
      action: "list_agy_conversations";
    }
  | {
      action: "hide_agy_conversation";
      conversationId: string;
    }
  | {
      action: "restore_agy_conversations";
      conversationId?: string;
    }
  | {
      action: "bind_board";
      boardId: string;
      conversationId: string;
      title?: string;
      workspaceCwd?: string;
    }
  | {
      action: "unbind_board";
      boardId: string;
    }
  | {
      action: "sync_boards";
    }
  | {
      action: "fork_native_to_pi";
      boardId?: string;
      conversationId?: string;
      nodeId: string;
      targetBoardId?: string;
      model?: string;
      name?: string;
    }
  | {
      action: "fanout";
      boardId?: string;
      workspaceCwd?: string;
      prompt: string;
      models: string[];
      role?: AgentRole;
      mode?: ExecMode;
      thinking?: ThinkingEffort;
      isolated?: boolean;
    }
  | {
      action: "retry_with_model";
      boardId?: string;
      nodeId: string;
      model: string;
      thinking?: ThinkingEffort;
    }
  | {
      action: "apply_worktree";
      boardId?: string;
      nodeId: string;
      mode: "apply" | "commit_merge";
      cleanup?: boolean;
    }
  | {
      action: "list_orphan_worktrees";
    }
  | {
      action: "prune_orphan_worktrees";
      paths?: string[];
    }
  | {
      action: "list_history";
      query?: string;
      cwdFilter?: string;
      limit?: number;
    }
  | {
      action: "preview_history";
      filePath: string;
      maxItems?: number;
    }
  | {
      action: "pull_history";
      boardId?: string;
      workspaceCwd?: string;
      filePath: string;
      mode: PullMode;
      name?: string;
    }
  | {
      action: "switch_board";
      boardId: string;
    }
  | {
      action: "delete_board";
      boardId: string;
    }
  | {
      action: "archive_board";
      boardId: string;
    }
  | {
      action: "restore_board";
      boardId: string;
      unbind?: boolean;
    }
  | {
      action: "create_board";
      workspaceCwd?: string;
      title?: string;
    }
  | {
      action: "rename_board";
      boardId: string;
      title: string;
    }
  | {
      action: "prune_empty_boards";
      keepBoardId?: string;
    }
  | {
      action: "load_detail";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "delete_history";
      filePath: string;
    }
  | {
      action: "clear_native_history";
      conversationIds?: string[];
      conversationId?: string;
      nodeId?: string;
    }
  | {
      action: "restore_native_history";
      conversationIds?: string[];
      conversationId?: string;
      nodeId?: string;
    }
  | {
      action: "fork_node";
      boardId?: string;
      nodeId: string;
      targetBoardId?: string;
      targetParent?: "agy" | "direct";
      entryId?: string;
      name?: string;
    }
  | {
      action: "get_tree";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "get_stats";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "get_diff";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "clear_queue";
      boardId?: string;
      nodeId: string;
    }
  | {
      action: "reload_catalog";
      workspaceCwd?: string;
    }
  | {
      action: "set_scoped_models";
      models: string[];
    }
  | {
      action: "auth_list_providers";
    }
  | {
      action: "auth_start_oauth";
      providerId: string;
    }
  | {
      action: "auth_submit_input";
      sessionId: string;
      value: string;
    }
  | {
      action: "auth_cancel";
      sessionId: string;
    }
  | {
      action: "auth_save_api_key";
      providerId: string;
      apiKey: string;
    }
  | {
      action: "auth_logout";
      providerId: string;
    }
  | {
      action: "move_node";
      boardId?: string;
      nodeId: string;
      targetBoardId: string;
      targetParent?: "agy" | "direct";
    }
  | {
      action: "focus_panel";
      boardId?: string;
      nodeId?: string;
      handle?: string;
    };

export interface AuthSelectOption {
  id: string;
  label: string;
}

export interface AuthProviderInfo {
  id: string;
  name: string;
  brand: ProviderBrand;
  hasOauth: boolean;
  hasApiKey: boolean;
  oauthLabel?: string | null;
  configured: boolean;
  configuredType?: string | null;
  configuredSource?: string | null;
  stored: boolean;
  storedType?: string | null;
}

export interface AuthPromptInfo {
  kind: string;
  message: string;
  placeholder?: string | null;
  options: AuthSelectOption[];
}

export interface AuthDeviceCodeInfo {
  userCode: string;
  verificationUri: string;
  instructions?: string | null;
}

export interface AuthLoginState {
  sessionId: string;
  providerId: string;
  providerName: string;
  phase: "starting" | "waiting" | "awaiting_input" | "completed" | "cancelled" | "error" | (string & {});
  message?: string | null;
  authUrl?: string | null;
  instructions?: string | null;
  deviceCode?: AuthDeviceCodeInfo | null;
  prompt?: AuthPromptInfo | null;
}

export interface UiDispatchResponse {
  ok: boolean;
  message?: string;
  error?: string;
  node?: AgentNodeSummary;
  detail?: NodeDetailStream;
  board?: BoardSnapshot;
  boards?: BoardListEntry[];
  history?: HistorySessionMeta[];
  preview?: HistoryPreview;
  tree?: SessionTreeEntry[];
  stats?: SessionStatsInfo;
  diff?: string;
  models?: ModelCatalogEntry[];
  scopedModels?: string[];
  piCommands?: PiSlashCommandEntry[];
  authProviders?: AuthProviderInfo[];
  authState?: AuthLoginState;
  eventCursor?: number;
  nodes?: AgentNodeSummary[];
  agyConversations?: AgyConversationSummary[];
  agySyncStatus?: AgySyncStatus | null;
  orphanWorktrees?: OrphanWorktreeInfo[];
}
