use serde::{Deserialize, Serialize};
use serde_json::Value;

// ============================================================================
// Core Enums & Role Specifications
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentRole {
    Reviewer,
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecMode {
    Readonly,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingEffort {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderBrand {
    Openai,
    Gemini,
    Claude,
    Deepseek,
    Qwen,
    Kimi,
    Grok,
    Meta,
    Xiaomi,
    Glm,
    Minimax,
    Mistral,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Spawning,
    Running,
    Compacting,
    Idle,
    Hibernated,
    Aborted,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum ParentKind {
    Agy,
    Direct,
    Node(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullMode {
    Fork,
    Adopt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NodeEngine {
    #[default]
    Pi,
    AgyNative,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeNodeMeta {
    pub subagent_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_conversation_id: Option<String>,
    /// "child_transcript" | "parent_only" | "hooks_only"
    pub data_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_mode: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleSpec {
    pub role: AgentRole,
    pub default_mode: ExecMode,
    pub default_thinking: ThinkingEffort,
    pub system_prompt: &'static str,
}

pub const REVIEWER_SYSTEM_PROMPT: &str = "\
You are a read-only Reviewer subagent dispatched by Antigravity via Pi Slice. \
Inspect the codebase using read-only tools without modifying files or running mutating commands. \
Cite exact file paths and symbols, surface concrete bugs, edge cases, and design risks, \
and finish with a concise, high-signal English summary of findings and recommendations.";

pub const WORKER_SYSTEM_PROMPT: &str = "\
You are a write-enabled Worker subagent dispatched by Antigravity via Pi Slice. \
Implement the requested changes cleanly within your assigned workspace or git worktree, \
avoid unrelated edits, run relevant checks or tests to verify your work, \
and finish with a concise English summary of changed files and verification results.";

impl AgentRole {
    pub const fn spec(self) -> RoleSpec {
        match self {
            AgentRole::Reviewer => RoleSpec {
                role: AgentRole::Reviewer,
                default_mode: ExecMode::Readonly,
                default_thinking: ThinkingEffort::High,
                system_prompt: REVIEWER_SYSTEM_PROMPT,
            },
            AgentRole::Worker => RoleSpec {
                role: AgentRole::Worker,
                default_mode: ExecMode::Write,
                default_thinking: ThinkingEffort::High,
                system_prompt: WORKER_SYSTEM_PROMPT,
            },
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            AgentRole::Reviewer => "reviewer",
            AgentRole::Worker => "worker",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "reviewer" | "review" | "ro" => Some(AgentRole::Reviewer),
            "worker" | "work" | "impl" => Some(AgentRole::Worker),
            _ => None,
        }
    }
}

impl ExecMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            ExecMode::Readonly => "readonly",
            ExecMode::Write => "write",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "readonly" | "read-only" | "read_only" | "ro" => Some(ExecMode::Readonly),
            "write" | "rw" | "readwrite" | "read-write" => Some(ExecMode::Write),
            _ => None,
        }
    }
}

impl ThinkingEffort {
    pub const ALL: &'static [ThinkingEffort] = &[
        ThinkingEffort::Off,
        ThinkingEffort::Minimal,
        ThinkingEffort::Low,
        ThinkingEffort::Medium,
        ThinkingEffort::High,
        ThinkingEffort::Xhigh,
        ThinkingEffort::Max,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ThinkingEffort::Off => "off",
            ThinkingEffort::Minimal => "minimal",
            ThinkingEffort::Low => "low",
            ThinkingEffort::Medium => "medium",
            ThinkingEffort::High => "high",
            ThinkingEffort::Xhigh => "xhigh",
            ThinkingEffort::Max => "max",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "0" => Some(ThinkingEffort::Off),
            "minimal" | "min" => Some(ThinkingEffort::Minimal),
            "low" => Some(ThinkingEffort::Low),
            "medium" | "med" => Some(ThinkingEffort::Medium),
            "high" => Some(ThinkingEffort::High),
            "xhigh" | "x-high" | "x_high" | "extra_high" => Some(ThinkingEffort::Xhigh),
            "max" => Some(ThinkingEffort::Max),
            _ => None,
        }
    }
}

impl ProviderBrand {
    pub const fn as_str(self) -> &'static str {
        match self {
            ProviderBrand::Openai => "openai",
            ProviderBrand::Gemini => "gemini",
            ProviderBrand::Claude => "claude",
            ProviderBrand::Deepseek => "deepseek",
            ProviderBrand::Qwen => "qwen",
            ProviderBrand::Kimi => "kimi",
            ProviderBrand::Grok => "grok",
            ProviderBrand::Meta => "meta",
            ProviderBrand::Xiaomi => "xiaomi",
            ProviderBrand::Glm => "glm",
            ProviderBrand::Minimax => "minimax",
            ProviderBrand::Mistral => "mistral",
            ProviderBrand::Other => "other",
        }
    }
}

impl NodeStatus {
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            NodeStatus::Spawning | NodeStatus::Running | NodeStatus::Compacting
        )
    }

    pub const fn is_settled(self) -> bool {
        !self.is_active()
    }
}

impl PullMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            PullMode::Fork => "fork",
            PullMode::Adopt => "adopt",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fork" => Some(PullMode::Fork),
            "adopt" => Some(PullMode::Adopt),
            _ => None,
        }
    }
}

// ============================================================================
// Core Domain Entities
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeInfo {
    pub branch: String,
    pub path: String,
    pub base_commit: String,
    pub merged_or_cleaned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveActivity {
    /// One of: "thinking" | "tool" | "bash" | "peer" | "settled" | "error"
    pub kind: String,
    /// Single-line rolling ticker text, e.g. "Reading src/engine/pool.rs"
    pub summary: String,
    pub updated_at: i64,
}

impl LiveActivity {
    pub fn new(kind: impl Into<String>, summary: impl Into<String>, updated_at: i64) -> Self {
        Self {
            kind: kind.into(),
            summary: summary.into(),
            updated_at,
        }
    }

    pub fn settled(summary: impl Into<String>, updated_at: i64) -> Self {
        Self::new("settled", summary, updated_at)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNodeSummary {
    pub node_id: String,
    pub board_id: String,
    /// Pure model-family handle, e.g. "gpt", "gemini", "gpt-2"
    pub handle: String,
    pub handle_locked: bool,
    pub title: String,
    pub task_brief: String,
    pub parent: ParentKind,
    /// 0 for AGY-dispatched or Direct CLI nodes; 1 for subagents spawned by a depth-0 Direct node.
    pub depth: u8,
    pub role: Option<AgentRole>,
    pub mode: ExecMode,
    pub brand: ProviderBrand,
    pub model: Option<String>,
    pub thinking: Option<ThinkingEffort>,
    pub cwd: String,
    pub worktree: Option<WorktreeInfo>,
    pub session_id: String,
    pub session_file: Option<String>,
    pub status: NodeStatus,
    pub docked_to_agy: bool,
    pub activity: LiveActivity,
    pub conclusion_preview: Option<String>,
    pub touched_files: Vec<String>,
    pub diff_stat: Option<String>,
    pub interventions: Vec<String>,
    pub context_from: Vec<String>,
    pub started_at: Option<i64>,
    #[serde(default)]
    pub finished_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub token_total: u64,
    pub context_pct: Option<f32>,
    pub decode_tps: Option<f32>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub engine: NodeEngine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_meta: Option<NativeNodeMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_context: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEdge {
    pub id: String,
    pub from_node_id: String,
    pub from_handle: String,
    pub to_node_id: String,
    pub to_handle: String,
    /// One of: "context_relay" | "peer_send" | "beam_agy"
    pub kind: String,
    pub active: bool,
    pub label: Option<String>,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeamPulse {
    pub id: String,
    pub board_id: String,
    pub from_node_id: String,
    /// "agy" or target node_id
    pub to_target: String,
    /// One of: "beam_agy" | "peer_send" | "context_relay"
    pub kind: String,
    pub timestamp: i64,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardArchiveReason {
    Manual,
    AgyArchived,
    AgyDeleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BoundConversationState {
    #[default]
    Unknown,
    Live,
    Archived,
    Deleted,
}

fn is_unknown_conv_state(s: &BoundConversationState) -> bool {
    *s == BoundConversationState::Unknown
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BoardTitleSource {
    /// Workspace basename (or other default placeholder).
    #[default]
    Default,
    /// Bound AGY conversation title derived from the cleaned first prompt.
    BoundFallback,
    /// Bound AGY conversation title sourced from LS (live or cached).
    BoundLive,
    /// User renamed the board manually; never overwritten automatically.
    Manual,
}

impl BoardTitleSource {
    pub fn is_default(&self) -> bool {
        matches!(self, BoardTitleSource::Default)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardSnapshot {
    pub board_id: String,
    pub workspace_cwd: String,
    pub pending: bool,
    pub title: String,
    pub nodes: Vec<AgentNodeSummary>,
    pub edges: Vec<PeerEdge>,
    pub created_at: i64,
    pub updated_at: i64,
    pub revision: u64,
    #[serde(default)]
    pub hidden_native_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_conversation_title: Option<String>,
    #[serde(default, skip_serializing_if = "BoardTitleSource::is_default")]
    pub title_source: BoardTitleSource,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bound_conversation_stale: bool,
    #[serde(default, skip_serializing_if = "is_unknown_conv_state")]
    pub bound_conversation_state: BoundConversationState,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_reason: Option<BoardArchiveReason>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardNodePreview {
    pub node_id: String,
    pub handle: String,
    pub parent: ParentKind,
    pub brand: ProviderBrand,
    pub model: Option<String>,
    pub thinking: Option<ThinkingEffort>,
    pub mode: ExecMode,
    pub status: NodeStatus,
    pub activity_kind: String,
    #[serde(default)]
    pub activity_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_pct: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode_tps: Option<f32>,
    pub updated_at: i64,
    #[serde(default)]
    pub engine: NodeEngine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardListEntry {
    pub board_id: String,
    pub workspace_cwd: String,
    pub title: String,
    pub pending: bool,
    pub node_count: usize,
    pub running_count: usize,
    pub updated_at: i64,
    #[serde(default)]
    pub nodes: Vec<BoardNodePreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_conversation_title: Option<String>,
    #[serde(default, skip_serializing_if = "BoardTitleSource::is_default")]
    pub title_source: BoardTitleSource,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bound_conversation_stale: bool,
    #[serde(default, skip_serializing_if = "is_unknown_conv_state")]
    pub bound_conversation_state: BoundConversationState,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_reason: Option<BoardArchiveReason>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgySyncStatus {
    /// "live" | "snapshot_augmented" | "snapshot_stale" | "local_only"
    pub mode: String,
    /// "conversation_service" | "live_cache" | "hint"
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_age_ms: Option<i64>,
    #[serde(default)]
    pub added_from_hints: usize,
    #[serde(default)]
    pub hidden_count: usize,
    /// "live" | "recent" | "aged" | "never"
    #[serde(default)]
    pub freshness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyConversationSummary {
    pub conversation_id: String,
    pub title: String,
    pub workspace_cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_state_source: Option<String>,
    pub updated_at: i64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub native_subagent_count: usize,
    #[serde(default)]
    pub active_native_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_board_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_board_title: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub augmented: bool,
    /// Locally-augmented row whose last activity is older than 12h.
    #[serde(default, skip_serializing_if = "is_false")]
    pub older: bool,
    /// "conversation_service" | "live_cache" | "hint" | "brain"
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrphanWorktreeInfo {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub board_hint: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnTelemetry {
    pub turn_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total_tokens: u64,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogEntry {
    /// Canonical provider/model_id identifier, e.g. "openai/gpt-5"
    pub id: String,
    pub provider: String,
    pub model_id: String,
    pub label: String,
    pub brand: ProviderBrand,
    pub family_slug: String,
    pub pinned: bool,
    pub is_default: bool,
    pub reasoning: bool,
    pub default_thinking: Option<ThinkingEffort>,
    pub supported_thinking: Vec<ThinkingEffort>,
    pub context_window: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySessionMeta {
    pub session_id: String,
    pub file_path: String,
    pub title: String,
    pub cwd: String,
    pub model: Option<String>,
    pub brand: ProviderBrand,
    pub message_count: usize,
    pub preview: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub file_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_status: Option<NodeStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_activity_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_status: Option<NodeStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<NodeEngine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_state: Option<BoundConversationState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_hidden: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiSlashCommandEntry {
    /// Leading-slash command name, e.g. "/skill:my-skill" or "/review-pr"
    pub name: String,
    pub description: String,
    /// "skill" | "prompt" | "extension"
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTreeEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub role: String,
    pub preview: String,
    pub timestamp: i64,
    pub on_active_branch: bool,
    pub depth: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatsInfo {
    pub node_id: String,
    pub handle: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingEffort>,
    pub cwd: String,
    pub token_total: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_pct: Option<f32>,
    pub message_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_stat: Option<String>,
    #[serde(default)]
    pub touched_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_rate: Option<f32>,
    #[serde(default)]
    pub turns: Vec<TurnTelemetry>,
}

// ============================================================================
// Timeline & Node Detail Stream
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineRole {
    User,
    Assistant,
    Peer,
    Bash,
    System,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDiff {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum TimelineBlock {
    Text {
        text: String,
    },
    Thinking {
        text: String,
        #[serde(default)]
        collapsed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    ToolCall {
        tool_call_id: String,
        tool_name: String,
        #[serde(default)]
        args: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<String>,
        #[serde(default)]
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff: Option<ToolDiff>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_path: Option<String>,
        /// One of: "running" | "done" | "error"
        #[serde(default)]
        status: String,
    },
    Bash {
        command: String,
        #[serde(default)]
        output: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        running: bool,
        #[serde(default)]
        exclude_from_context: bool,
    },
    PeerMessage {
        /// "in" | "out"
        direction: String,
        peer_node_id: String,
        peer_handle: String,
        text: String,
        #[serde(default)]
        hop_count: u8,
    },
    SystemNotice {
        /// "info" | "warning" | "error"
        level: String,
        text: String,
    },
    Compaction {
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens_before: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens_after: Option<u64>,
        #[serde(default)]
        in_progress: bool,
    },
    Image {
        mime_type: String,
        data: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineItem {
    pub id: String,
    pub role: TimelineRole,
    pub blocks: Vec<TimelineBlock>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub streaming: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeDetailStream {
    pub node_id: String,
    pub items: Vec<TimelineItem>,
    #[serde(default)]
    pub queued_steer: Vec<String>,
    #[serde(default)]
    pub queued_follow_up: Vec<String>,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPreview {
    pub meta: HistorySessionMeta,
    pub items: Vec<TimelineItem>,
    pub truncated: bool,
}

// ============================================================================
// Event Bus & RPC Wire Contracts
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum BoardEvent {
    BoardSnapshot {
        snapshot: BoardSnapshot,
    },
    BoardRebound {
        old_board_id: String,
        new_board_id: String,
        snapshot: BoardSnapshot,
    },
    NodeUpsert {
        board_id: String,
        node: AgentNodeSummary,
    },
    NodeRemoved {
        board_id: String,
        node_id: String,
    },
    ItemUpsert {
        board_id: String,
        node_id: String,
        item: TimelineItem,
        revision: u64,
    },
    ItemDelta {
        board_id: String,
        node_id: String,
        item_id: String,
        block_index: usize,
        /// One of: "text" | "thinking" | "output" | "tool_partial"
        field: String,
        delta: String,
        revision: u64,
    },
    QueueUpdated {
        board_id: String,
        node_id: String,
        queued_steer: Vec<String>,
        queued_follow_up: Vec<String>,
        revision: u64,
    },
    PeerEdgeUpsert {
        board_id: String,
        edge: PeerEdge,
    },
    BeamPulse {
        pulse: BeamPulse,
    },
    CatalogUpdated {
        models: Vec<ModelCatalogEntry>,
    },
    AuthState {
        state: AuthLoginState,
    },
    BoardsUpdated {
        boards: Vec<BoardListEntry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_board_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_board_title: Option<String>,
    },
    AgyConversationsUpdated {
        conversations: Vec<AgyConversationSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sync_status: Option<AgySyncStatus>,
    },
    FocusNode {
        board_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<String>,
    },
    Notice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board_id: Option<String>,
        /// "info" | "warning" | "error"
        level: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnTaskInput {
    pub task: String,
    #[serde(default)]
    pub role: Option<AgentRole>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking: Option<ThinkingEffort>,
    #[serde(default)]
    pub mode: Option<ExecMode>,
    #[serde(default)]
    pub isolated: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, alias = "context_from")]
    pub context_from: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiImageAttachment {
    pub mime_type: String,
    /// Base64-encoded image bytes
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiOpenHint {
    pub board_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_handle: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiBootstrapRequest {
    #[serde(default)]
    pub board_id: Option<String>,
    #[serde(default)]
    pub workspace_cwd: Option<String>,
    #[serde(default)]
    pub include_models: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiBootstrapResponse {
    pub board: BoardSnapshot,
    pub boards: Vec<BoardListEntry>,
    pub models: Vec<ModelCatalogEntry>,
    #[serde(default)]
    pub scoped_models: Vec<String>,
    #[serde(default)]
    pub pi_commands: Vec<PiSlashCommandEntry>,
    pub default_model: Option<String>,
    pub default_thinking: Option<ThinkingEffort>,
    pub event_cursor: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_node_id: Option<String>,
    pub server_version: String,
    #[serde(default)]
    pub agy_conversations: Vec<AgyConversationSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agy_sync_status: Option<AgySyncStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiEventsRequest {
    #[serde(default)]
    pub board_id: Option<String>,
    #[serde(default)]
    pub cursor: u64,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiEventsResponse {
    pub board_id: String,
    pub cursor: u64,
    #[serde(default)]
    pub reset: bool,
    pub events: Vec<BoardEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum UiDispatchRequest {
    SpawnDirect {
        #[serde(default)]
        board_id: Option<String>,
        #[serde(default)]
        workspace_cwd: Option<String>,
        #[serde(default)]
        prompt: Option<String>,
        #[serde(default)]
        role: Option<AgentRole>,
        #[serde(default)]
        mode: Option<ExecMode>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        thinking: Option<ThinkingEffort>,
        #[serde(default)]
        isolated: Option<bool>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        images: Vec<UiImageAttachment>,
    },
    Send {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        message: String,
        #[serde(default)]
        images: Vec<UiImageAttachment>,
    },
    Steer {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        message: String,
    },
    FollowUp {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        message: String,
    },
    Abort {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    Bash {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        command: String,
        #[serde(default)]
        exclude_from_context: bool,
    },
    SetModel {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        model: String,
        #[serde(default)]
        thinking: Option<ThinkingEffort>,
    },
    SetThinking {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        thinking: ThinkingEffort,
    },
    SetMode {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        mode: ExecMode,
    },
    Rename {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        handle: String,
    },
    NewSession {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    Compact {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        #[serde(default)]
        instructions: Option<String>,
    },
    MarkDocked {
        #[serde(default)]
        board_id: Option<String>,
        node_ids: Vec<String>,
        #[serde(default)]
        docked: Option<bool>,
    },
    DeleteNode {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    ClearSettled {
        #[serde(default)]
        board_id: Option<String>,
    },
    HideNative {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    ArchiveNative {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    RestoreNative {
        #[serde(default)]
        board_id: Option<String>,
        #[serde(default)]
        node_id: Option<String>,
        #[serde(default)]
        conversation_id: Option<String>,
    },
    ListAgyConversations,
    HideAgyConversation {
        conversation_id: String,
    },
    RestoreAgyConversations {
        #[serde(default)]
        conversation_id: Option<String>,
    },
    BindBoard {
        board_id: String,
        conversation_id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        workspace_cwd: Option<String>,
    },
    UnbindBoard {
        board_id: String,
    },
    SyncBoards,
    ForkNativeToPi {
        #[serde(default)]
        board_id: Option<String>,
        #[serde(default)]
        conversation_id: Option<String>,
        node_id: String,
        #[serde(default)]
        target_board_id: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        name: Option<String>,
    },
    Fanout {
        #[serde(default)]
        board_id: Option<String>,
        #[serde(default)]
        workspace_cwd: Option<String>,
        prompt: String,
        models: Vec<String>,
        #[serde(default)]
        role: Option<AgentRole>,
        #[serde(default)]
        mode: Option<ExecMode>,
        #[serde(default)]
        thinking: Option<ThinkingEffort>,
        #[serde(default)]
        isolated: Option<bool>,
    },
    RetryWithModel {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        model: String,
        #[serde(default)]
        thinking: Option<ThinkingEffort>,
    },
    ApplyWorktree {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        /// "apply" | "commit_merge"
        mode: String,
        #[serde(default)]
        cleanup: Option<bool>,
    },
    ListOrphanWorktrees,
    PruneOrphanWorktrees {
        #[serde(default)]
        paths: Vec<String>,
    },
    ListHistory {
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        cwd_filter: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    PreviewHistory {
        file_path: String,
        #[serde(default)]
        max_items: Option<usize>,
    },
    PullHistory {
        #[serde(default)]
        board_id: Option<String>,
        #[serde(default)]
        workspace_cwd: Option<String>,
        file_path: String,
        mode: PullMode,
        #[serde(default)]
        name: Option<String>,
    },
    SwitchBoard {
        board_id: String,
    },
    DeleteBoard {
        board_id: String,
    },
    ArchiveBoard {
        board_id: String,
    },
    RestoreBoard {
        board_id: String,
        #[serde(default)]
        unbind: bool,
    },
    CreateBoard {
        #[serde(default)]
        workspace_cwd: Option<String>,
        #[serde(default)]
        title: Option<String>,
    },
    RenameBoard {
        board_id: String,
        title: String,
    },
    PruneEmptyBoards {
        #[serde(default)]
        keep_board_id: Option<String>,
    },
    LoadDetail {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    DeleteHistory {
        file_path: String,
    },
    ClearNativeHistory {
        #[serde(default)]
        conversation_ids: Vec<String>,
        #[serde(default)]
        conversation_id: Option<String>,
        #[serde(default)]
        node_id: Option<String>,
    },
    RestoreNativeHistory {
        #[serde(default)]
        conversation_ids: Vec<String>,
        #[serde(default)]
        conversation_id: Option<String>,
        #[serde(default)]
        node_id: Option<String>,
    },
    ForkNode {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        #[serde(default)]
        target_board_id: Option<String>,
        #[serde(default)]
        target_parent: Option<String>,
        #[serde(default)]
        entry_id: Option<String>,
        #[serde(default)]
        name: Option<String>,
    },
    GetTree {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    GetStats {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    GetDiff {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    ClearQueue {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
    },
    ReloadCatalog {
        #[serde(default)]
        workspace_cwd: Option<String>,
    },
    SetScopedModels {
        models: Vec<String>,
    },
    AuthListProviders,
    AuthStartOauth {
        provider_id: String,
    },
    AuthSubmitInput {
        session_id: String,
        value: String,
    },
    AuthCancel {
        session_id: String,
    },
    AuthSaveApiKey {
        provider_id: String,
        api_key: String,
    },
    AuthLogout {
        provider_id: String,
    },
    MoveNode {
        #[serde(default)]
        board_id: Option<String>,
        node_id: String,
        target_board_id: String,
        #[serde(default)]
        target_parent: Option<String>,
    },
    FocusPanel {
        #[serde(default)]
        board_id: Option<String>,
        #[serde(default)]
        node_id: Option<String>,
        #[serde(default)]
        handle: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSelectOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthProviderInfo {
    pub id: String,
    pub name: String,
    pub brand: ProviderBrand,
    pub has_oauth: bool,
    pub has_api_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_label: Option<String>,
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_source: Option<String>,
    pub stored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPromptInfo {
    pub kind: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub options: Vec<AuthSelectOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthDeviceCodeInfo {
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthLoginState {
    pub session_id: String,
    pub provider_id: String,
    pub provider_name: String,
    /// "starting" | "waiting" | "awaiting_input" | "completed" | "cancelled" | "error"
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_code: Option<AuthDeviceCodeInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<AuthPromptInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDispatchResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<AgentNodeSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<NodeDetailStream>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<BoardSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boards: Option<Vec<BoardListEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<HistorySessionMeta>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<HistoryPreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<Vec<SessionTreeEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<SessionStatsInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<ModelCatalogEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoped_models: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_commands: Option<Vec<PiSlashCommandEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_providers: Option<Vec<AuthProviderInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_state: Option<AuthLoginState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<AgentNodeSummary>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agy_conversations: Option<Vec<AgyConversationSummary>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agy_sync_status: Option<AgySyncStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphan_worktrees: Option<Vec<OrphanWorktreeInfo>>,
}

impl UiDispatchResponse {
    pub fn ok() -> Self {
        Self {
            ok: true,
            ..Default::default()
        }
    }

    pub fn ok_message(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: Some(message.into()),
            ..Default::default()
        }
    }

    pub fn err(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn role_specs_match_locked_defaults() {
        let reviewer = AgentRole::Reviewer.spec();
        assert_eq!(reviewer.role, AgentRole::Reviewer);
        assert_eq!(reviewer.default_mode, ExecMode::Readonly);
        assert_eq!(reviewer.default_thinking, ThinkingEffort::High);
        assert!(reviewer.system_prompt.contains("read-only"));

        let worker = AgentRole::Worker.spec();
        assert_eq!(worker.role, AgentRole::Worker);
        assert_eq!(worker.default_mode, ExecMode::Write);
        assert_eq!(worker.default_thinking, ThinkingEffort::High);
        assert!(worker.system_prompt.contains("Worker"));
    }

    #[test]
    fn parent_kind_serializes_with_expected_tag_shape() {
        assert_eq!(serde_json::to_value(ParentKind::Agy).unwrap(), json!({ "kind": "agy" }));
        assert_eq!(serde_json::to_value(ParentKind::Direct).unwrap(), json!({ "kind": "direct" }));
        assert_eq!(
            serde_json::to_value(ParentKind::Node("node-1".to_string())).unwrap(),
            json!({ "kind": "node", "id": "node-1" })
        );
    }

    #[test]
    fn timeline_block_and_board_event_use_snake_tag_and_camel_fields() {
        let block = TimelineBlock::ToolCall {
            tool_call_id: "tc_1".to_string(),
            tool_name: "edit".to_string(),
            args: json!({ "path": "src/main.rs" }),
            result: Some("ok".to_string()),
            is_error: false,
            duration_ms: Some(42),
            diff: Some(ToolDiff {
                before: Some("a".to_string()),
                after: Some("b".to_string()),
                unified: None,
                file_path: Some("src/main.rs".to_string()),
            }),
            file_path: Some("src/main.rs".to_string()),
            status: "done".to_string(),
        };
        let v = serde_json::to_value(&block).unwrap();
        assert_eq!(v["type"], "tool_call");
        assert_eq!(v["toolCallId"], "tc_1");
        assert_eq!(v["toolName"], "edit");
        assert_eq!(v["isError"], false);
        assert_eq!(v["durationMs"], 42);
        assert_eq!(v["filePath"], "src/main.rs");
        assert_eq!(v["diff"]["filePath"], "src/main.rs");

        let ev = BoardEvent::ItemDelta {
            board_id: "conv-1".to_string(),
            node_id: "n-1".to_string(),
            item_id: "it-1".to_string(),
            block_index: 0,
            field: "text".to_string(),
            delta: "hello".to_string(),
            revision: 7,
        };
        let ev_json = serde_json::to_value(&ev).unwrap();
        assert_eq!(ev_json["type"], "item_delta");
        assert_eq!(ev_json["boardId"], "conv-1");
        assert_eq!(ev_json["nodeId"], "n-1");
        assert_eq!(ev_json["itemId"], "it-1");
        assert_eq!(ev_json["blockIndex"], 0);
        assert_eq!(ev_json["revision"], 7);
    }

    #[test]
    fn dispatch_request_and_spawn_task_round_trip() {
        let raw = json!({
            "action": "pull_history",
            "boardId": "conv-a",
            "filePath": "/tmp/s.jsonl",
            "mode": "fork",
            "name": "gemini"
        });
        let req: UiDispatchRequest = serde_json::from_value(raw).unwrap();
        match req {
            UiDispatchRequest::PullHistory {
                board_id,
                file_path,
                mode,
                name,
                ..
            } => {
                assert_eq!(board_id.as_deref(), Some("conv-a"));
                assert_eq!(file_path, "/tmp/s.jsonl");
                assert_eq!(mode, PullMode::Fork);
                assert_eq!(name.as_deref(), Some("gemini"));
            }
            other => panic!("unexpected dispatch variant: {other:?}"),
        }

        let task: SpawnTaskInput = serde_json::from_value(json!({
            "task": "Review parser",
            "role": "reviewer",
            "thinking": "xhigh",
            "context_from": ["@gpt"]
        }))
        .unwrap();
        assert_eq!(task.role, Some(AgentRole::Reviewer));
        assert_eq!(task.thinking, Some(ThinkingEffort::Xhigh));
        assert_eq!(task.context_from, vec!["@gpt"]);

        let fork_req: UiDispatchRequest = serde_json::from_value(json!({
            "action": "fork_node",
            "boardId": "board-a",
            "nodeId": "node-1",
            "targetBoardId": "board-b"
        }))
        .unwrap();
        match fork_req {
            UiDispatchRequest::ForkNode {
                board_id,
                node_id,
                target_board_id,
                ..
            } => {
                assert_eq!(board_id.as_deref(), Some("board-a"));
                assert_eq!(node_id, "node-1");
                assert_eq!(target_board_id.as_deref(), Some("board-b"));
            }
            other => panic!("unexpected fork variant: {other:?}"),
        }
    }
}
