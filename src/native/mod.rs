pub mod conversation_service;
pub mod transcript;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::board::BoardManager;
use crate::domain::{
    AgentNodeSummary, AgyConversationSummary, AgySyncStatus, BoardArchiveReason, BoardEvent,
    BoardListEntry, BoundConversationState, ExecMode, HistorySessionMeta, LiveActivity,
    NativeNodeMeta, NodeDetailStream, NodeEngine, NodeStatus, ParentKind, ProviderBrand,
    TimelineBlock, TimelineItem, TimelineRole,
};
use crate::engine::EventHub;
use crate::native::transcript::{
    derive_child_transcript_path, extract_first_user_title_and_is_child, file_fingerprint,
    prefer_compact_transcript_path, read_new_complete_lines, ChildTranscriptState,
    ParentTranscriptState,
};
use crate::util;

pub const NATIVE_NODE_PREFIX: &str = "agy-native:";
const WATCHER_FAST_INTERVAL: Duration = Duration::from_millis(250);
const WATCHER_IDLE_INTERVAL: Duration = Duration::from_millis(1500);
const WATCHER_FAST_BOOST_SECS: u64 = 10;
const HOOKS_ONLY_STALE_MS: i64 = 3 * 60 * 1000;
const CHILD_TRANSCRIPT_STALE_MS: i64 = 10 * 60 * 1000;
const PARENT_IDLE_GRACE_MS: i64 = 15 * 1000;
const PARENT_IDLE_CHILD_GRACE_MS: i64 = 30 * 1000;
const NATIVE_IDLE_HIBERNATE_MS: i64 = 60 * 1000;
const HIDDEN_DELETED_GC_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const HIDDEN_DELETED_GC_INTERVAL_MS: i64 = 60 * 60 * 1000;
const MAX_HANDOFF_CHARS: usize = 8000;

fn normalize_native_model(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "inherit" | "default" | "auto") {
        return None;
    }
    Some(trimmed.to_string())
}

/// Structured handoff payload extracted from a native subagent for `Fork to Pi` / `context_from`.
#[derive(Debug, Clone)]
pub struct NativeHandoffPayload {
    pub conv_id: String,
    pub node_id: String,
    pub title: String,
    pub handle_base: String,
    pub subagent_type: String,
    pub workspace_cwd: String,
    pub handoff_text: String,
}

pub fn is_native_node_id(node_id: &str) -> bool {
    node_id.trim().starts_with(NATIVE_NODE_PREFIX)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedNativeSnapshot {
    #[serde(default)]
    child_conv_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    conclusion_preview: Option<String>,
    #[serde(default)]
    finished_at: Option<i64>,
    #[serde(default)]
    status: Option<NodeStatus>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedNativeState {
    #[serde(default)]
    conversation_id: String,
    #[serde(default)]
    transcript_path: Option<String>,
    #[serde(default)]
    workspace_cwd: Option<String>,
    #[serde(default)]
    dismissed_keys: HashSet<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    snapshots: HashMap<String, PersistedNativeSnapshot>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookHintFile {
    #[serde(default)]
    conversation_id: Option<String>,
    #[serde(default)]
    transcript_path: Option<String>,
    #[serde(default)]
    workspace_cwd: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    fallback_title: Option<String>,
    #[serde(default)]
    parent_conversation_id: Option<String>,
    #[serde(default)]
    run_state: Option<String>,
    #[serde(default)]
    updated_at: Option<i64>,
    #[serde(default)]
    first_seen_at: Option<i64>,
}

/// Quality of a resolved AGY conversation title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleQuality {
    /// Real LS title (live snapshot, cached snapshot, or title cache).
    Live,
    /// Cleaned first-prompt fallback derived from hook hints.
    Fallback,
}

/// Persisted per-conversation LS truth: titles are never erased by a later snapshot that
/// lacks a title, and `archived`/`pinned` stay pinned to the snapshot that last reported them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TitleCacheEntry {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    seen_synced_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TitleCacheFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    entries: HashMap<String, TitleCacheEntry>,
}

#[derive(Debug, Clone)]
struct NativeEntry {
    node_id: String,
    hook_tool_call_id: Option<String>,
    step_idx: Option<u64>,
    subagent_type: String,
    role_label: Option<String>,
    model: Option<String>,
    cached_model: Option<String>,
    workspace_mode: Option<String>,
    prompt: Option<String>,
    child_conv_id: Option<String>,
    status: NodeStatus,
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    updated_at: i64,
    last_error: Option<String>,
    conclusion_preview: Option<String>,
    last_activity: Option<LiveActivity>,
    last_sent_ts: i64,
    last_reply_ts: i64,
    killed: bool,
    child_state: ChildTranscriptState,
    child_data_source: String,
    child_degraded_reason: Option<String>,
    last_summary: Option<AgentNodeSummary>,
    last_detail_rev: u64,
}

impl NativeEntry {
    fn is_dismissed(&self, dismissed: &HashSet<String>) -> bool {
        if dismissed.contains(&self.node_id) {
            return true;
        }
        if let Some(ref cid) = self.child_conv_id {
            if dismissed.contains(cid) {
                return true;
            }
        }
        false
    }

    fn dismiss_keys(&self) -> Vec<String> {
        let mut keys = vec![self.node_id.clone()];
        if let Some(ref cid) = self.child_conv_id {
            keys.push(cid.clone());
        }
        keys
    }
}

#[derive(Default)]
struct ConversationNativeState {
    conv_id: String,
    transcript_path: Option<String>,
    workspace_cwd: String,
    dismissed_keys: HashSet<String>,
    saved_snapshots: HashMap<String, PersistedNativeSnapshot>,
    events_offset: u64,
    events_inode: u64,
    events_mtime_ns: u128,
    events_len: u64,
    parent_transcript: ParentTranscriptState,
    parent_available: bool,
    parent_degraded_reason: Option<String>,
    consumed_invokes: HashSet<usize>,
    last_parent_stop_ts: i64,
    entries: Vec<NativeEntry>,
    state_dirty: bool,
}

impl ConversationNativeState {
    fn ensure_unique_handles(&self) -> HashMap<String, String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = HashMap::new();
        for entry in &self.entries {
            let base_raw = entry
                .role_label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&entry.subagent_type);
            let base = crate::board::sanitize_handle(base_raw);
            let base = if base.is_empty() {
                "subagent".to_string()
            } else {
                base
            };
            let handle = if seen.insert(base.clone()) {
                base
            } else {
                let mut i = 2usize;
                loop {
                    let cand = format!("{base}-{i}");
                    if seen.insert(cand.clone()) {
                        break cand;
                    }
                    i += 1;
                }
            };
            out.insert(entry.node_id.clone(), handle);
        }
        out
    }

    fn build_summary(&self, entry: &NativeEntry, handle: String, target_board_id: &str) -> AgentNodeSummary {
        let data_source = if self.parent_available {
            entry.child_data_source.clone()
        } else {
            "hooks_only".to_string()
        };
        let degraded_reason = if !self.parent_available {
            self.parent_degraded_reason
                .clone()
                .or_else(|| Some("Parent transcript unavailable".to_string()))
        } else {
            entry.child_degraded_reason.clone()
        };

        let model = normalize_native_model(
            entry
                .child_state
                .model
                .as_deref()
                .or(entry.cached_model.as_deref())
                .or(entry.model.as_deref()),
        );
        let brand = model
            .as_deref()
            .map(util::classify_brand)
            .unwrap_or(ProviderBrand::Other);

        let task_brief = entry
            .prompt
            .as_deref()
            .map(|p| util::clean_markdown_snippet(p, 240))
            .unwrap_or_default();
        let title = entry
            .role_label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (!task_brief.is_empty()).then(|| util::truncate_chars(&task_brief, 72)))
            .unwrap_or_else(|| entry.subagent_type.clone());

        let activity = entry.last_activity.clone().unwrap_or_else(|| match entry.status {
            NodeStatus::Spawning | NodeStatus::Running => {
                LiveActivity::new("thinking", "", entry.updated_at)
            }
            NodeStatus::Error => LiveActivity::new(
                "error",
                entry.last_error.clone().unwrap_or_else(|| "Subagent failed".to_string()),
                entry.updated_at,
            ),
            NodeStatus::Aborted => LiveActivity::settled("Stopped via manage_subagents", entry.updated_at),
            _ => {
                let preview = entry
                    .conclusion_preview
                    .clone()
                    .unwrap_or_else(|| "Completed".to_string());
                LiveActivity::settled(util::truncate_chars(&preview, 96), entry.updated_at)
            }
        });

        let session_id = entry
            .child_conv_id
            .clone()
            .unwrap_or_else(|| entry.node_id.clone());

        let token_total = entry.child_state.token_total;

        AgentNodeSummary {
            node_id: entry.node_id.clone(),
            board_id: target_board_id.to_string(),
            handle,
            handle_locked: true,
            title,
            task_brief,
            parent: ParentKind::Agy,
            depth: 0,
            role: None,
            mode: ExecMode::Readonly,
            brand,
            model,
            thinking: None,
            cwd: self.workspace_cwd.clone(),
            worktree: None,
            session_id,
            session_file: None,
            status: entry.status,
            docked_to_agy: false,
            activity,
            conclusion_preview: entry.conclusion_preview.clone(),
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: Vec::new(),
            started_at: entry.started_at,
            finished_at: entry.finished_at,
            created_at: entry.created_at,
            updated_at: entry.updated_at,
            token_total,
            context_pct: None,
            decode_tps: None,
            last_error: entry.last_error.clone(),
            engine: NodeEngine::AgyNative,
            native_meta: Some(NativeNodeMeta {
                subagent_type: entry.subagent_type.clone(),
                role_label: entry.role_label.clone(),
                child_conversation_id: entry.child_conv_id.clone(),
                data_source,
                degraded_reason,
                workspace_mode: entry.workspace_mode.clone(),
            }),
            handoff_context: None,
        }
    }

    fn build_detail(&self, entry: &NativeEntry) -> NodeDetailStream {
        let has_live_child_items = self.parent_available
            && entry.child_data_source == "child_transcript"
            && !entry.child_state.items.is_empty();
        let items = if has_live_child_items {
            entry.child_state.items.clone()
        } else {
            let mut fallback = Vec::new();
            if let Some(ref prompt) = entry.prompt {
                if !prompt.trim().is_empty() {
                    fallback.push(TimelineItem {
                        id: format!("{}-prompt", entry.node_id),
                        role: TimelineRole::User,
                        blocks: vec![TimelineBlock::Text {
                            text: prompt.clone(),
                        }],
                        created_at: entry.created_at,
                        updated_at: entry.created_at,
                        streaming: false,
                        model: None,
                        error_message: None,
                        usage: None,
                    });
                }
            }
            if let Some(ref conclusion) = entry.conclusion_preview {
                if !conclusion.trim().is_empty() {
                    fallback.push(TimelineItem {
                        id: format!("{}-reply", entry.node_id),
                        role: TimelineRole::Assistant,
                        blocks: vec![TimelineBlock::Text {
                            text: conclusion.clone(),
                        }],
                        created_at: entry.finished_at.unwrap_or(entry.updated_at),
                        updated_at: entry.updated_at,
                        streaming: entry.status.is_active(),
                        model: entry.model.clone(),
                        error_message: entry.last_error.clone(),
                        usage: None,
                    });
                }
            }
            if let Some(ref err) = entry.last_error {
                if entry.conclusion_preview.is_none() {
                    fallback.push(TimelineItem {
                        id: format!("{}-error", entry.node_id),
                        role: TimelineRole::System,
                        blocks: vec![TimelineBlock::SystemNotice {
                            level: "error".to_string(),
                            text: err.clone(),
                        }],
                        created_at: entry.updated_at,
                        updated_at: entry.updated_at,
                        streaming: false,
                        model: None,
                        error_message: Some(err.clone()),
                        usage: None,
                    });
                }
            }
            fallback
        };

        NodeDetailStream {
            node_id: entry.node_id.clone(),
            items,
            queued_steer: Vec::new(),
            queued_follow_up: Vec::new(),
            revision: entry.child_state.revision.max(1),
        }
    }
}

#[derive(Debug, Default)]
pub struct NativeSyncDelta {
    pub upserts: Vec<(String, AgentNodeSummary)>,
    pub detail_changed: Vec<(String, String, TimelineItem, u64)>,
    pub board_changed: bool,
}

/// Lightweight display-visibility record persisted in `${PLUGIN_DATA}/native/history_visibility.json`.
/// Decouples History UI visibility from local sidecar files (`.events.jsonl`, `.hint.json`, `.state.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HiddenConversationRecord {
    hidden_at: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    item_count: usize,
    #[serde(default)]
    latest_updated_at: i64,
    #[serde(default)]
    conversation_state: Option<BoundConversationState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryVisibilityState {
    #[serde(default)]
    hidden_conversations: HashMap<String, HiddenConversationRecord>,
    #[serde(default)]
    hidden_nodes: HashMap<String, HashSet<String>>,
    /// First observed timestamp (ms) when an authoritative complete snapshot reported `Deleted`.
    #[serde(default)]
    deleted_since: HashMap<String, i64>,
    /// Conversations manually hidden from the `Bind to AGY Conversation` popover while LS is offline.
    #[serde(default)]
    hidden_bind_conversations: HashSet<String>,
}

/// Manages read-only projections of AGY native `invoke_subagent` calls backed by
/// `${PLUGIN_DATA}/native/` sidecar files without polluting `boards/*.json`.
pub struct NativeManager {
    data_dir: PathBuf,
    convs: RwLock<HashMap<String, ConversationNativeState>>,
    /// Authoritative set of live non-archived top-level AGY conversation IDs (`None` when
    /// neither direct `ConversationService` nor `live_conversations.json` is available).
    live_authoritative_ids: RwLock<Option<HashSet<String>>>,
    /// Authoritative set of archived top-level AGY conversation IDs (when `has_archived_snapshot` is true).
    archived_authoritative_ids: RwLock<HashSet<String>>,
    /// Authoritative AGY conversation titles for both live and archived conversations.
    authoritative_titles: RwLock<HashMap<String, String>>,
    /// True when the current authoritative snapshot included `includeArchived: true` (`schemaVersion >= 2`).
    has_archived_snapshot: RwLock<bool>,
    live_run_states: RwLock<HashMap<String, String>>,
    history_visibility: RwLock<Option<HistoryVisibilityState>>,
    last_sync_status: RwLock<AgySyncStatus>,
    /// `(syncedAt, is_live_api)` of the snapshot currently backing `live_authoritative_ids`.
    snapshot_meta: RwLock<(Option<i64>, bool)>,
    /// Lazily loaded persistent title cache (`native/conversation_titles.json`).
    title_cache: RwLock<Option<HashMap<String, TitleCacheEntry>>>,
    /// Conversation that most recently opened Pi Slice (`pi_open`), always kept in Bind lists.
    owner_conversation_id: RwLock<Option<String>>,
    /// Memoized `brain/` directory listing (2s TTL) used by `transcript_missing`.
    brain_listing: RwLock<Option<(Instant, PathBuf, HashSet<String>)>>,
    last_hint_prune_ms: AtomicI64,
    last_sidecar_gc_ms: AtomicI64,
}

fn brain_root_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = util::home_dir() {
        let g = home.join(".gemini");
        for flavor in ["antigravity", "antigravity-cli", "antigravity-ide"] {
            let brain = g.join(flavor).join("brain");
            if brain.is_dir() {
                dirs.push(brain);
            }
        }
    }
    dirs
}

fn find_brain_transcript(conv_id: &str) -> Option<PathBuf> {
    if !transcript::is_safe_conversation_id(conv_id) {
        return None;
    }
    for brain in brain_root_dirs() {
        let logs = brain.join(conv_id).join(".system_generated").join("logs");
        let compact = logs.join("transcript.jsonl");
        if compact.is_file() {
            return Some(compact);
        }
        let full = logs.join("transcript_full.jsonl");
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

fn dir_mtime_ns(path: &Path) -> u128 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Computes a lightweight change signature across `native/` so in-place `.events.jsonl`
/// appends and atomic `.hint.json` writes wake the watcher within < 2s.
fn native_dir_signature(native_dir: &Path, live_cache_path: &Path) -> (u128, u128, usize, u128) {
    let dir_mt = dir_mtime_ns(native_dir);
    let live_mt = dir_mtime_ns(live_cache_path);
    let mut count = 0usize;
    let mut max_file_mt = 0u128;
    if let Ok(entries) = fs::read_dir(native_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".hint.json") || name.ends_with(".events.jsonl") {
                count += 1;
                if let Ok(meta) = entry.metadata() {
                    if let Ok(mod_t) = meta.modified() {
                        if let Ok(dur) = mod_t.duration_since(std::time::UNIX_EPOCH) {
                            max_file_mt = max_file_mt.max(dur.as_nanos());
                        }
                    }
                }
            }
        }
    }
    (dir_mt, live_mt, count, max_file_mt)
}

const LOCAL_EVENT_ACTIVE_WINDOW_MS: i64 = 5 * 60 * 1000;
const STALE_RUNNING_DECAY_MS: i64 = 90 * 1000;
const SNAPSHOT_REFERENCE_MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// A snapshot with at least this many rows may be truncated, so it cannot prove deletion.
const SNAPSHOT_TRUNCATION_LIMIT: usize = 500;
const SNAPSHOT_LIVE_FRESH_MS: i64 = 10 * 60 * 1000;
const SNAPSHOT_RECENT_MS: i64 = 24 * 60 * 60 * 1000;
const LOCAL_OLDER_MS: i64 = 12 * 60 * 60 * 1000;

/// Reads the tail of `<conv_id>.events.jsonl` (max 4 KiB) to derive hook-driven liveness
/// and last local activity timestamp without touching `ConversationService`.
fn derive_local_event_liveness(events_path: &Path, now_ms: i64) -> (Option<String>, i64) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = fs::File::open(events_path) else {
        return (None, 0);
    };
    let Ok(meta) = file.metadata() else {
        return (None, 0);
    };
    let len = meta.len();
    if len == 0 {
        return (None, 0);
    }
    let start = len.saturating_sub(4096);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return (None, 0);
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return (None, 0);
    }
    let text = String::from_utf8_lossy(&buf);
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let ts = v.get("ts").and_then(Value::as_i64).unwrap_or(0);
        let ev = v.get("event").and_then(Value::as_str).unwrap_or("");
        let state = match ev {
            "stop" => Some("RUN_STATE_IDLE".to_string()),
            "session_start" | "pre_tool_use" | "post_tool_use" | "post_invocation"
                if ts > 0 && now_ms.saturating_sub(ts) <= LOCAL_EVENT_ACTIVE_WINDOW_MS =>
            {
                Some("RUN_STATE_RUNNING".to_string())
            }
            _ => None,
        };
        return (state, ts);
    }
    (None, 0)
}

/// Returns `(event, ts)` of the last JSON line in the tail of an `.events.jsonl` file.
fn last_event_of(events_path: &Path) -> Option<(String, i64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(events_path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    file.seek(SeekFrom::Start(len.saturating_sub(4096))).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines().rev().find_map(|line| {
        let v = serde_json::from_str::<Value>(line.trim()).ok()?;
        Some((
            v.get("event").and_then(Value::as_str)?.to_string(),
            v.get("ts").and_then(Value::as_i64).unwrap_or(0),
        ))
    })
}

fn format_handoff_text(
    display_name: &str,
    subagent_type: &str,
    model: Option<&str>,
    entry: &NativeEntry,
    detail: &NodeDetailStream,
) -> String {
    let mut sections = Vec::new();
    let model_tag = model.unwrap_or("agy-native");
    sections.push(format!(
        "[Upstream AGY native subagent context: {display_name} ({subagent_type} · {model_tag})]"
    ));
    if let Some(ref prompt) = entry.prompt {
        let trimmed = prompt.trim();
        if !trimmed.is_empty() {
            sections.push(format!("Original Task:\n{}", util::truncate_chars(trimmed, 2400)));
        }
    }
    let conclusion = entry
        .conclusion_preview
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            detail
                .items
                .iter()
                .rev()
                .find(|it| it.role == TimelineRole::Assistant)
                .and_then(|it| {
                    it.blocks.iter().find_map(|b| match b {
                        TimelineBlock::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
                        _ => None,
                    })
                })
        });
    if let Some(c) = conclusion {
        sections.push(format!("Conclusion:\n{}", util::truncate_chars(c.trim(), 4000)));
    }
    let mut tool_notes = Vec::new();
    for item in &detail.items {
        for block in &item.blocks {
            if let TimelineBlock::ToolCall {
                tool_name,
                file_path,
                status,
                ..
            } = block
            {
                let label = match file_path.as_deref() {
                    Some(fp) if !fp.is_empty() => format!("{tool_name}({fp}) [{status}]"),
                    _ => format!("{tool_name} [{status}]"),
                };
                if !tool_notes.contains(&label) {
                    tool_notes.push(label);
                }
            }
        }
    }
    if !tool_notes.is_empty() {
        let limited = tool_notes.into_iter().take(16).collect::<Vec<_>>().join(", ");
        sections.push(format!("Tools used: {limited}"));
    }
    if let Some(ref err) = entry.last_error {
        if !err.trim().is_empty() {
            sections.push(format!("Error: {}", util::truncate_chars(err.trim(), 400)));
        }
    }
    util::truncate_chars(&sections.join("\n\n"), MAX_HANDOFF_CHARS)
}

impl NativeManager {
    pub fn open(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            convs: RwLock::new(HashMap::new()),
            live_authoritative_ids: RwLock::new(None),
            archived_authoritative_ids: RwLock::new(HashSet::new()),
            authoritative_titles: RwLock::new(HashMap::new()),
            has_archived_snapshot: RwLock::new(false),
            live_run_states: RwLock::new(HashMap::new()),
            history_visibility: RwLock::new(None),
            last_sync_status: RwLock::new(AgySyncStatus {
                mode: "local_only".to_string(),
                source: "hint".to_string(),
                freshness: "never".to_string(),
                ..Default::default()
            }),
            snapshot_meta: RwLock::new((None, false)),
            title_cache: RwLock::new(None),
            owner_conversation_id: RwLock::new(None),
            brain_listing: RwLock::new(None),
            last_hint_prune_ms: AtomicI64::new(0),
            last_sidecar_gc_ms: AtomicI64::new(0),
        }
    }

    pub fn last_sync_status(&self) -> AgySyncStatus {
        self.last_sync_status
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn hide_bind_conversation(&self, conv_id: &str) -> bool {
        let cid = conv_id.trim();
        if cid.is_empty() {
            return false;
        }
        self.with_history_visibility_mut(|vis| {
            let changed = vis.hidden_bind_conversations.insert(cid.to_string());
            (changed, changed)
        })
    }

    /// Restores Bind-popover hides: the union of offline manual hides AND History-level
    /// conversation hides (`None` restores everything).
    pub fn restore_bind_conversations(&self, conv_id: Option<&str>) -> usize {
        self.with_history_visibility_mut(|vis| match conv_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cid) => {
                let removed = usize::from(vis.hidden_bind_conversations.remove(cid))
                    + usize::from(vis.hidden_conversations.remove(cid).is_some());
                (removed > 0, removed)
            }
            None => {
                let mut ids: HashSet<String> = vis.hidden_bind_conversations.drain().collect();
                ids.extend(vis.hidden_conversations.drain().map(|(k, _)| k));
                let n = ids.len();
                (n > 0, n)
            }
        })
    }

    /// Zero-secret diagnostics for `pi-slice doctor` (counts, ages and booleans only).
    pub fn doctor_report(&self) -> Value {
        let now = util::now_ms();
        let snapshot = fs::read_to_string(self.live_cache_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .map(|v| {
                let synced_at = v.get("syncedAt").and_then(Value::as_i64).unwrap_or(0);
                serde_json::json!({
                    "syncedAt": synced_at,
                    "ageMs": now.saturating_sub(synced_at),
                    "count": v.get("conversations").and_then(Value::as_array).map_or(0, Vec::len),
                    "schemaVersion": v.get("schemaVersion").and_then(Value::as_u64).unwrap_or(1),
                })
            })
            .unwrap_or(Value::Null);
        let (bind_hidden, history_hidden, deleted_since) = self.with_history_visibility(|vis| {
            (
                vis.hidden_bind_conversations.len(),
                vis.hidden_conversations.len(),
                vis.deleted_since.len(),
            )
        });
        let mut last_events: std::collections::BTreeMap<String, i64> = Default::default();
        let mut hints_total = 0usize;
        let mut hints_without_title = 0usize;
        if let Ok(entries) = fs::read_dir(self.native_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.ends_with(".hint.json") {
                    hints_total += 1;
                    let has_title = fs::read_to_string(&path)
                        .ok()
                        .and_then(|raw| serde_json::from_str::<HookHintFile>(&raw).ok())
                        .and_then(|h| h.title)
                        .is_some_and(|t| !t.trim().is_empty());
                    if !has_title {
                        hints_without_title += 1;
                    }
                } else if name.ends_with(".events.jsonl") {
                    if let Some((ev, ts)) = last_event_of(&path) {
                        let slot = last_events.entry(ev).or_insert(0);
                        *slot = (*slot).max(ts);
                    }
                }
            }
        }
        serde_json::json!({
            "snapshot": snapshot,
            "titleCacheEntries": self.title_cache_len(),
            "hidden": {
                "bind": bind_hidden,
                "history": history_hidden,
                "deletedSince": deleted_since,
            },
            "hooks": { "lastEventTsByType": last_events },
            "hints": { "total": hints_total, "withoutTitle": hints_without_title },
        })
    }

    /// Remembers the conversation that opened the Pi Slice pane so it is never hidden from Bind.
    pub fn set_owner_conversation(&self, conv_id: &str) {
        let cid = conv_id.trim();
        if cid.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.owner_conversation_id.write() {
            if guard.as_deref() != Some(cid) {
                *guard = Some(cid.to_string());
            }
        }
    }

    // ---- v0.5.0-rc1 truth model helpers -------------------------------------------------

    fn title_cache_path(&self) -> PathBuf {
        self.native_dir().join("conversation_titles.json")
    }

    fn with_title_cache<R>(
        &self,
        f: impl FnOnce(&mut HashMap<String, TitleCacheEntry>) -> (bool, R),
    ) -> R {
        let mut guard = self.title_cache.write().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let loaded = fs::read_to_string(self.title_cache_path())
                .ok()
                .and_then(|raw| serde_json::from_str::<TitleCacheFile>(&raw).ok())
                .map(|f| f.entries)
                .unwrap_or_default();
            *guard = Some(loaded);
        }
        let map = guard.as_mut().unwrap();
        let (dirty, res) = f(map);
        if dirty {
            let dir = self.native_dir();
            if util::ensure_private_dir(&dir).is_ok() {
                let file = TitleCacheFile {
                    schema_version: 1,
                    entries: map.clone(),
                };
                if let Ok(bytes) = serde_json::to_vec(&file) {
                    let _ = util::atomic_write_file(&self.title_cache_path(), &bytes);
                }
            }
        }
        res
    }

    /// Merges one snapshot into the persistent title cache (newer snapshots win; titles are
    /// never erased by a snapshot that simply lacks one).
    fn merge_snapshot_into_title_cache(
        &self,
        list: &[conversation_service::RemoteConversationMeta],
        synced_at: i64,
    ) {
        self.with_title_cache(|map| {
            let mut dirty = false;
            for rem in list {
                if rem.parent_conversation_id.is_some() {
                    continue;
                }
                let entry = map.entry(rem.id.clone()).or_insert_with(|| {
                    dirty = true;
                    TitleCacheEntry::default()
                });
                if synced_at < entry.seen_synced_at {
                    continue;
                }
                if let Some(t) = rem.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                    if entry.title.as_deref() != Some(t) {
                        entry.title = Some(t.to_string());
                        dirty = true;
                    }
                }
                if entry.archived != rem.archived || entry.pinned != rem.pinned {
                    entry.archived = rem.archived;
                    entry.pinned = rem.pinned;
                    dirty = true;
                }
                if entry.seen_synced_at != synced_at {
                    entry.seen_synced_at = synced_at;
                    dirty = true;
                }
            }
            (dirty, ())
        });
    }

    fn cached_title(&self, cid: &str) -> Option<String> {
        self.with_title_cache(|map| {
            (
                false,
                map.get(cid)
                    .and_then(|e| e.title.clone())
                    .filter(|t| !t.trim().is_empty()),
            )
        })
    }

    /// Number of cached LS titles (diagnostics).
    pub fn title_cache_len(&self) -> usize {
        self.with_title_cache(|map| (false, map.values().filter(|e| e.title.is_some()).count()))
    }

    /// Resolves the best known title for `cid`: real LS title (current snapshot, then the
    /// persistent title cache, then a hint title) before the cleaned first-prompt fallback.
    pub fn resolve_conversation_title(&self, cid: &str) -> Option<(String, TitleQuality)> {
        self.ensure_authoritative_titles_seeded();
        let auth = self
            .authoritative_titles
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(cid)
            .cloned()
            .filter(|t| !t.trim().is_empty());
        if let Some(t) = auth.or_else(|| self.cached_title(cid)) {
            return Some((t, TitleQuality::Live));
        }
        let hint = self.read_hint(cid)?;
        if let Some(t) = hint
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !transcript::is_low_signal_title(s))
        {
            return Some((t.to_string(), TitleQuality::Live));
        }
        hint.fallback_title
            .as_deref()
            .and_then(transcript::clean_fallback_title)
            .map(|t| (t, TitleQuality::Fallback))
    }

    /// Pushes resolved conversation titles into every bound board (`titleSource` aware).
    /// Returns `true` when any board changed.
    pub fn backfill_board_titles(
        &self,
        board: &BoardManager,
        convs: &[AgyConversationSummary],
    ) -> bool {
        let mut changed = false;
        for conv in convs {
            let Some(ref bid) = conv.bound_board_id else {
                continue;
            };
            if let Some((title, quality)) = self.resolve_conversation_title(&conv.conversation_id) {
                if board.update_bound_title(bid, &title, quality == TitleQuality::Live) {
                    changed = true;
                }
            }
        }
        changed
    }

    /// Earliest local evidence (`firstSeenAt` hint field, first hook event, or hint mtime).
    pub fn first_local_seen_at(&self, cid: &str) -> Option<i64> {
        if let Some(t) = self.read_hint(cid).and_then(|h| h.first_seen_at) {
            return Some(t);
        }
        let events_path = self
            .native_dir()
            .join(format!("{}.events.jsonl", util::sanitize_id(cid)));
        if let Ok(mut f) = fs::File::open(&events_path) {
            use std::io::Read;
            let mut buf = vec![0u8; 4096];
            if let Ok(n) = f.read(&mut buf) {
                let text = String::from_utf8_lossy(&buf[..n]);
                if let Some(line) = text.lines().find(|l| l.trim_start().starts_with('{')) {
                    if let Some(ts) = serde_json::from_str::<Value>(line.trim())
                        .ok()
                        .and_then(|v| v.get("ts").and_then(Value::as_i64))
                        .filter(|t| *t > 0)
                    {
                        return Some(ts);
                    }
                }
            }
        }
        fs::metadata(self.hint_path(cid))
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
    }

    /// `true` only when a hint recorded a `brain/` transcript for `cid`, the `brain/` root is
    /// readable and non-empty, and `brain/<cid>/` no longer exists (AGY deleted the chat).
    fn transcript_missing(&self, cid: &str) -> bool {
        if !transcript::is_safe_conversation_id(cid) {
            return false;
        }
        let Some(hint) = self.read_hint(cid) else {
            return false;
        };
        let Some(tp) = hint
            .transcript_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        let tp_path = Path::new(tp);
        let Some(brain_root) = tp_path
            .ancestors()
            .find(|a| a.file_name().and_then(|n| n.to_str()) == Some("brain"))
        else {
            return false;
        };
        match self.brain_names(brain_root) {
            Some(names) => !names.contains(cid),
            None => false,
        }
    }

    /// Returns the (2s memoized) entry names under `brain_root`, or `None` when the directory is
    /// unreadable or empty (unreadable must never be interpreted as "conversation deleted").
    fn brain_names(&self, brain_root: &Path) -> Option<HashSet<String>> {
        const TTL: Duration = Duration::from_secs(2);
        if let Ok(guard) = self.brain_listing.read() {
            if let Some((at, root, names)) = guard.as_ref() {
                if root == brain_root && at.elapsed() < TTL {
                    return Some(names.clone());
                }
            }
        }
        let rd = fs::read_dir(brain_root).ok()?;
        let names: HashSet<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(ToString::to_string))
            .collect();
        if names.is_empty() {
            return None;
        }
        if let Ok(mut guard) = self.brain_listing.write() {
            *guard = Some((Instant::now(), brain_root.to_path_buf(), names.clone()));
        }
        Some(names)
    }

    /// Drops `deletedSince` entries (and stale `deleted` history records) for conversations
    /// that are no longer authoritatively `Deleted` (e.g. created after a cached snapshot).
    fn reconcile_deleted_since(&self) {
        if !self.has_authoritative_snapshot() {
            return;
        }
        self.with_history_visibility_mut(|vis| {
            let mut dirty = false;
            let keys: Vec<String> = vis.deleted_since.keys().cloned().collect();
            for cid in keys {
                if self.conversation_state(&cid) != BoundConversationState::Deleted {
                    vis.deleted_since.remove(&cid);
                    dirty = true;
                }
            }
            let hidden: Vec<String> = vis.hidden_conversations.keys().cloned().collect();
            for cid in hidden {
                let recorded = vis
                    .hidden_conversations
                    .get(&cid)
                    .and_then(|r| r.conversation_state);
                if recorded == Some(BoundConversationState::Deleted)
                    && self.conversation_state(&cid) != BoundConversationState::Deleted
                {
                    if let Some(rec) = vis.hidden_conversations.get_mut(&cid) {
                        rec.conversation_state = None;
                        dirty = true;
                    }
                }
            }
            (dirty, ())
        });
    }

    fn history_visibility_path(&self) -> PathBuf {
        self.native_dir().join("history_visibility.json")
    }

    fn with_history_visibility<R>(&self, f: impl FnOnce(&HistoryVisibilityState) -> R) -> R {
        {
            let guard = self
                .history_visibility
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(ref st) = *guard {
                return f(st);
            }
        }
        let loaded = fs::read_to_string(self.history_visibility_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<HistoryVisibilityState>(&raw).ok())
            .unwrap_or_default();
        let mut guard = self
            .history_visibility
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(loaded);
        }
        f(guard.as_ref().unwrap())
    }

    fn with_history_visibility_mut<R>(
        &self,
        f: impl FnOnce(&mut HistoryVisibilityState) -> (bool, R),
    ) -> R {
        let mut guard = self
            .history_visibility
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let loaded = fs::read_to_string(self.history_visibility_path())
                .ok()
                .and_then(|raw| serde_json::from_str::<HistoryVisibilityState>(&raw).ok())
                .unwrap_or_default();
            *guard = Some(loaded);
        }
        let st = guard.as_mut().unwrap();
        let (dirty, res) = f(st);
        if dirty {
            let dir = self.native_dir();
            if util::ensure_private_dir(&dir).is_ok() {
                if let Ok(bytes) = serde_json::to_vec_pretty(st) {
                    let _ = util::atomic_write_file(&self.history_visibility_path(), &bytes);
                }
            }
        }
        res
    }

    fn ensure_authoritative_titles_seeded(&self) {
        let empty = self
            .authoritative_titles
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if !empty {
            return;
        }
        let Some((seed_synced_at, schema_v2, list)) = self.read_live_conversations_cache() else {
            return;
        };
        let remote_len = list.len();
        self.merge_snapshot_into_title_cache(&list, seed_synced_at);
        let mut titles = HashMap::with_capacity(remote_len);
        let mut live_ids = HashSet::with_capacity(remote_len);
        let mut archived_ids = HashSet::new();
        for rem in list {
            if rem.parent_conversation_id.is_some() {
                continue;
            }
            if let Some(t) = rem.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                titles.insert(rem.id.clone(), t.to_string());
            }
            if rem.archived {
                archived_ids.insert(rem.id);
            } else {
                live_ids.insert(rem.id);
            }
        }
        if let Ok(mut guard) = self.authoritative_titles.write() {
            if guard.is_empty() {
                *guard = titles;
            }
        }
        let needs_ids = self
            .live_authoritative_ids
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_none();
        if needs_ids {
            if let Ok(mut guard) = self.live_authoritative_ids.write() {
                *guard = Some(live_ids);
            }
            if let Ok(mut guard) = self.archived_authoritative_ids.write() {
                *guard = archived_ids;
            }
            if let Ok(mut guard) = self.has_archived_snapshot.write() {
                *guard = schema_v2 && remote_len < SNAPSHOT_TRUNCATION_LIMIT;
            }
            if let Ok(mut guard) = self.snapshot_meta.write() {
                *guard = (Some(seed_synced_at), false);
            }
        }
    }

    fn resolve_conv_title(
        &self,
        cid: &str,
        btitle: Option<&str>,
        bound_title: Option<&str>,
        workspace_cwd: &str,
    ) -> Option<String> {
        let auth_title = self
            .authoritative_titles
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(cid)
            .cloned()
            .filter(|t| !t.trim().is_empty());
        auth_title
            .or_else(|| self.cached_title(cid))
            .or_else(|| {
                bound_title
                    .map(str::trim)
                    .filter(|t| !t.is_empty() && !transcript::is_low_signal_title(t))
                    .map(ToString::to_string)
            })
            .or_else(|| {
                btitle
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(ToString::to_string)
            })
            .or_else(|| {
                self.read_hint(cid).and_then(|h| {
                    h.title
                        .filter(|s| !s.trim().is_empty() && !transcript::is_low_signal_title(s))
                        .or_else(|| {
                            h.fallback_title.filter(|s| {
                                !s.trim().is_empty() && !transcript::is_low_signal_title(s)
                            })
                        })
                })
            })
            .or_else(|| {
                (!workspace_cwd.is_empty()).then(|| {
                    Path::new(workspace_cwd)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(ToString::to_string)
                }).flatten()
            })
            .map(|t| util::truncate_chars(t.trim(), 48))
    }

    /// Hides one native subagent node or one/more whole conversation groups from History UI
    /// without deleting local sidecar files or touching AGY data.
    pub fn clear_native_history(
        &self,
        conversation_ids: &[String],
        conversation_id: Option<&str>,
        node_id: Option<&str>,
        boards: &[BoardListEntry],
    ) -> usize {
        self.ensure_authoritative_titles_seeded();
        let now = util::now_ms();
        let single_cid = conversation_id.map(str::trim).filter(|s| !s.is_empty());
        let single_nid = node_id.map(str::trim).filter(|s| !s.is_empty());

        if let (Some(cid), Some(nid)) = (single_cid, single_nid) {
            let keys = {
                let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
                guard
                    .get(cid)
                    .and_then(|st| st.entries.iter().find(|e| e.node_id == nid))
                    .map(|e| e.dismiss_keys())
                    .unwrap_or_else(|| vec![nid.to_string()])
            };
            return self.with_history_visibility_mut(|vis| {
                if vis.hidden_conversations.contains_key(cid) {
                    return (false, 0);
                }
                let set = vis.hidden_nodes.entry(cid.to_string()).or_default();
                let mut added = false;
                for k in keys {
                    if set.insert(k) {
                        added = true;
                    }
                }
                (added, usize::from(added))
            });
        }

        let mut target_cids: Vec<String> = conversation_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(cid) = single_cid {
            if !target_cids.iter().any(|c| c == cid) {
                target_cids.push(cid.to_string());
            }
        }
        if target_cids.is_empty() {
            return 0;
        }

        let mut board_by_conv: HashMap<&str, &BoardListEntry> = HashMap::new();
        for b in boards {
            if let Some(ref cid) = b.bound_conversation_id {
                board_by_conv.insert(cid.as_str(), b);
            }
        }

        let mut records: Vec<(String, HiddenConversationRecord)> = Vec::new();
        for cid in target_cids {
            let b_opt = board_by_conv.get(cid.as_str()).copied();
            let (cwd, item_count, latest_updated_at) = {
                let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
                if let Some(st) = guard.get(&cid) {
                    let count = st.entries.len();
                    let latest = st
                        .entries
                        .iter()
                        .map(|e| e.finished_at.unwrap_or(e.updated_at))
                        .max()
                        .unwrap_or(0);
                    (st.workspace_cwd.clone(), count, latest)
                } else {
                    (
                        b_opt.map(|b| b.workspace_cwd.clone()).unwrap_or_default(),
                        0,
                        b_opt.map(|b| b.updated_at).unwrap_or(now),
                    )
                }
            };
            let title = self
                .resolve_conv_title(
                    &cid,
                    b_opt.map(|b| b.title.as_str()),
                    b_opt.and_then(|b| b.bound_conversation_title.as_deref()),
                    &cwd,
                )
                .unwrap_or_else(|| format!("AGY {}", util::truncate_chars(&cid, 8)));
            let cs = self.conversation_state(&cid);
            let conv_state = matches!(
                cs,
                BoundConversationState::Archived | BoundConversationState::Deleted
            )
            .then_some(cs);
            records.push((
                cid,
                HiddenConversationRecord {
                    hidden_at: now,
                    title,
                    cwd,
                    item_count,
                    latest_updated_at,
                    conversation_state: conv_state,
                },
            ));
        }

        self.with_history_visibility_mut(|vis| {
            let mut count = 0usize;
            let mut dirty = false;
            for (cid, rec) in records {
                if rec.conversation_state == Some(BoundConversationState::Deleted) {
                    vis.deleted_since.entry(cid.clone()).or_insert(now);
                }
                if !vis.hidden_conversations.contains_key(&cid) {
                    count += 1;
                }
                vis.hidden_conversations.insert(cid.clone(), rec);
                vis.hidden_nodes.remove(&cid);
                dirty = true;
            }
            (dirty, count)
        })
    }

    /// Restores one hidden native subagent node or one/more hidden conversation groups back into History UI.
    pub fn restore_native_history(
        &self,
        conversation_ids: &[String],
        conversation_id: Option<&str>,
        node_id: Option<&str>,
    ) -> usize {
        let single_cid = conversation_id.map(str::trim).filter(|s| !s.is_empty());
        let single_nid = node_id.map(str::trim).filter(|s| !s.is_empty());

        if let (Some(cid), Some(nid)) = (single_cid, single_nid) {
            let keys = {
                let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
                guard
                    .get(cid)
                    .and_then(|st| st.entries.iter().find(|e| e.node_id == nid))
                    .map(|e| e.dismiss_keys())
                    .unwrap_or_else(|| vec![nid.to_string()])
            };
            return self.with_history_visibility_mut(|vis| {
                let mut removed = false;
                if let Some(set) = vis.hidden_nodes.get_mut(cid) {
                    for k in keys {
                        if set.remove(&k) {
                            removed = true;
                        }
                    }
                    if set.is_empty() {
                        vis.hidden_nodes.remove(cid);
                    }
                }
                (removed, usize::from(removed))
            });
        }

        let mut target_cids: Vec<String> = conversation_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(cid) = single_cid {
            if !target_cids.iter().any(|c| c == cid) {
                target_cids.push(cid.to_string());
            }
        }

        self.with_history_visibility_mut(|vis| {
            let mut count = 0usize;
            if target_cids.is_empty() {
                count = vis.hidden_conversations.len()
                    + vis.hidden_nodes.values().map(HashSet::len).sum::<usize>();
                let dirty = count > 0;
                vis.hidden_conversations.clear();
                vis.hidden_nodes.clear();
                return (dirty, count);
            }
            for cid in target_cids {
                if vis.hidden_conversations.remove(&cid).is_some() {
                    count += 1;
                }
            }
            (count > 0, count)
        })
    }

    /// Tracks first-observed `Deleted` timestamps for hidden conversations and quietly removes
    /// Pi Slice's own sidecar files ONLY when a conversation is both explicitly hidden from History
    /// AND authoritatively `Deleted` in AGY for >= 30 days (and unbound, with no active nodes).
    fn gc_hidden_deleted_sidecars_at(&self, now_ms: i64, boards: &[BoardListEntry]) -> usize {
        if !self.has_authoritative_snapshot() {
            return 0;
        }
        let bound_ids: HashSet<&str> = boards
            .iter()
            .filter_map(|b| b.bound_conversation_id.as_deref())
            .collect();
        let active_ids: HashSet<String> = {
            let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(_, st)| st.entries.iter().any(|e| e.status.is_active()))
                .map(|(cid, _)| cid.clone())
                .collect()
        };

        let to_purge: Vec<String> = self.with_history_visibility_mut(|vis| {
            let mut dirty = false;
            let mut purge = Vec::new();
            let hidden_keys: Vec<String> = vis.hidden_conversations.keys().cloned().collect();
            for cid in hidden_keys {
                match self.conversation_state(&cid) {
                    BoundConversationState::Deleted => {
                        let first_del = *vis.deleted_since.entry(cid.clone()).or_insert_with(|| {
                            dirty = true;
                            now_ms
                        });
                        if let Some(rec) = vis.hidden_conversations.get(&cid) {
                            let hidden_long_enough =
                                now_ms.saturating_sub(rec.hidden_at) >= HIDDEN_DELETED_GC_AGE_MS;
                            let deleted_long_enough =
                                now_ms.saturating_sub(first_del) >= HIDDEN_DELETED_GC_AGE_MS;
                            if hidden_long_enough
                                && deleted_long_enough
                                && !bound_ids.contains(cid.as_str())
                                && !active_ids.contains(&cid)
                            {
                                purge.push(cid);
                            }
                        }
                    }
                    BoundConversationState::Live | BoundConversationState::Archived => {
                        if vis.deleted_since.remove(&cid).is_some() {
                            dirty = true;
                        }
                    }
                    BoundConversationState::Unknown => {}
                }
            }
            for cid in &purge {
                vis.hidden_conversations.remove(cid);
                vis.hidden_nodes.remove(cid);
                vis.deleted_since.remove(cid);
                dirty = true;
            }
            (dirty, purge)
        });

        for cid in &to_purge {
            let safe = util::sanitize_id(cid);
            for suffix in [".events.jsonl", ".hint.json", ".state.json"] {
                let _ = fs::remove_file(self.native_dir().join(format!("{safe}{suffix}")));
            }
            if let Ok(mut guard) = self.convs.write() {
                guard.remove(cid);
            }
        }
        to_purge.len()
    }

    /// Returns whether an authoritative live snapshot including archived flags is currently loaded.
    pub fn has_authoritative_snapshot(&self) -> bool {
        let has_live = self
            .live_authoritative_ids
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        let has_arch = *self
            .has_archived_snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner());
        has_live && has_arch
    }

    /// Returns the authoritative lifecycle state of top-level AGY conversation `conv_id`:
    /// - `Unknown` when no authoritative snapshot (with archived flags) is loaded (strict fail-open)
    /// - `Live` when present in the live non-archived set
    /// - `Archived` when present in the archived set
    /// - `Deleted` when absent from both sets in a complete `includeArchived: true` snapshot.
    pub fn conversation_state(&self, conv_id: &str) -> BoundConversationState {
        let trimmed = conv_id.trim();
        if trimmed.is_empty() {
            return BoundConversationState::Unknown;
        }
        // Existence truth: a hint-recorded `brain/<id>/` directory that vanished means AGY
        // deleted the conversation, regardless of how old the cached snapshot is.
        if self.transcript_missing(trimmed) {
            return BoundConversationState::Deleted;
        }
        let live_guard = self
            .live_authoritative_ids
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let Some(live_set) = live_guard.as_ref() else {
            return BoundConversationState::Unknown;
        };
        if live_set.contains(trimmed) {
            return BoundConversationState::Live;
        }
        let archived_guard = self
            .archived_authoritative_ids
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if archived_guard.contains(trimmed) {
            return BoundConversationState::Archived;
        }
        let has_arch = *self
            .has_archived_snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if !has_arch {
            return BoundConversationState::Unknown;
        }
        // A conversation first seen locally AFTER a cached (non-live) snapshot was taken cannot
        // be judged by that snapshot: absence is expected, not evidence of deletion.
        let (synced_at, is_live) = *self.snapshot_meta.read().unwrap_or_else(|e| e.into_inner());
        if !is_live {
            if let (Some(sa), Some(first)) = (synced_at, self.first_local_seen_at(trimmed)) {
                if first > sa {
                    return BoundConversationState::Unknown;
                }
            }
        }
        BoundConversationState::Deleted
    }

    /// Returns `true` when an authoritative live AGY conversation list is loaded AND
    /// `conv_id` is absent from it (archived or deleted in AGY).
    pub fn is_conversation_stale(&self, conv_id: &str) -> bool {
        let state = self.conversation_state(conv_id);
        if matches!(state, BoundConversationState::Archived | BoundConversationState::Deleted) {
            return true;
        }
        let trimmed = conv_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        let guard = self
            .live_authoritative_ids
            .read()
            .unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(set) => !set.contains(trimmed),
            None => false,
        }
    }

    /// Returns the most recently updated non-empty `workspace_cwd` from local `hint.json` files.
    pub fn latest_hint_workspace_cwd(&self) -> Option<String> {
        let mut best: Option<(i64, String)> = None;
        let read = fs::read_dir(self.native_dir()).ok()?;
        for entry in read.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".hint.json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(hint) = serde_json::from_str::<HookHintFile>(&raw) else {
                continue;
            };
            let ws = hint
                .workspace_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != ".")
                .map(ToString::to_string);
            let Some(ws) = ws else {
                continue;
            };
            if ws.replace('\\', "/").contains("/.gemini/config/plugins/") {
                continue;
            }
            let ts = hint.updated_at.unwrap_or(0);
            if best.as_ref().is_none_or(|(b_ts, _)| ts > *b_ts) {
                best = Some((ts, ws));
            }
        }
        best.map(|(_, ws)| ws)
    }

    fn live_cache_path(&self) -> PathBuf {
        self.native_dir().join("live_conversations.json")
    }

    fn write_live_conversations_cache(&self, list: &[conversation_service::RemoteConversationMeta]) {
        let dir = self.native_dir();
        if util::ensure_private_dir(&dir).is_err() {
            return;
        }
        let items: Vec<Value> = list
            .iter()
            .map(|c| {
                serde_json::json!({
                    "id": c.id,
                    "title": c.title,
                    "pinned": c.pinned,
                    "archived": c.archived,
                    "runState": c.run_state,
                    "updatedAt": c.updated_at,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "schemaVersion": 2,
            "syncedAt": util::now_ms(),
            "conversations": items,
        });
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            let _ = util::atomic_write_file(&self.live_cache_path(), &bytes);
        }
    }

    fn read_live_conversations_cache(
        &self,
    ) -> Option<(i64, bool, Vec<conversation_service::RemoteConversationMeta>)> {
        let raw = fs::read_to_string(self.live_cache_path()).ok()?;
        let val = serde_json::from_str::<Value>(&raw).ok()?;
        let synced_at = val.get("syncedAt").and_then(Value::as_i64).unwrap_or(0);
        if synced_at <= 0 {
            return None;
        }
        let now = util::now_ms();
        // Keep cached baseline snapshot as a reference watermark for up to 7 days
        // without blocking newer Plane B local events (`.hint.json` / `.events.jsonl`).
        if now.saturating_sub(synced_at) > SNAPSHOT_REFERENCE_MAX_AGE_MS {
            return None;
        }
        let schema_v2 = val
            .get("schemaVersion")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            >= 2;
        let arr = val.get("conversations").and_then(Value::as_array)?;
        let list = arr
            .iter()
            .filter_map(|item| {
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_string();
                let title = item
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let run_state = item
                    .get("runState")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let updated_at = item.get("updatedAt").and_then(Value::as_i64).unwrap_or(0);
                let pinned = item.get("pinned").and_then(Value::as_bool).unwrap_or(false);
                let archived = item.get("archived").and_then(Value::as_bool).unwrap_or(false);
                Some(conversation_service::RemoteConversationMeta {
                    id,
                    title,
                    parent_conversation_id: None,
                    run_state,
                    updated_at,
                    pinned,
                    archived,
                })
            })
            .collect();
        Some((synced_at, schema_v2, list))
    }

    fn maybe_prune_stale_hints(&self, live_ids: &HashSet<String>, boards: &[BoardListEntry]) {
        const PRUNE_INTERVAL_MS: i64 = 5 * 60 * 1000;
        const STALE_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
        let now = util::now_ms();
        let prev = self.last_hint_prune_ms.load(Ordering::Relaxed);
        if prev > 0 && now.saturating_sub(prev) < PRUNE_INTERVAL_MS {
            return;
        }
        self.last_hint_prune_ms.store(now, Ordering::Relaxed);

        let bound_ids: HashSet<&str> = boards
            .iter()
            .filter_map(|b| b.bound_conversation_id.as_deref())
            .collect();
        let active_ids: HashSet<String> = {
            let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(_, st)| st.entries.iter().any(|e| e.status.is_active()))
                .map(|(cid, _)| cid.clone())
                .collect()
        };

        let Ok(read) = fs::read_dir(self.native_dir()) else {
            return;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(cid) = name.strip_suffix(".hint.json") else {
                continue;
            };
            if live_ids.contains(cid)
                || bound_ids.contains(cid)
                || active_ids.contains(cid)
            {
                continue;
            }
            let age_ms = (now.max(0) as u128)
                .saturating_sub(dir_mtime_ns(&path) / 1_000_000) as i64;
            let transcript_missing = find_brain_transcript(cid).is_none();
            if transcript_missing || age_ms > STALE_AGE_MS {
                let _ = fs::remove_file(&path);
            }
        }
    }

    pub fn native_dir(&self) -> PathBuf {
        self.data_dir.join("native")
    }

    fn events_path(&self, conv_id: &str) -> PathBuf {
        self.native_dir()
            .join(format!("{}.events.jsonl", util::sanitize_id(conv_id)))
    }

    fn hint_path(&self, conv_id: &str) -> PathBuf {
        self.native_dir()
            .join(format!("{}.hint.json", util::sanitize_id(conv_id)))
    }

    fn state_path(&self, conv_id: &str) -> PathBuf {
        self.native_dir()
            .join(format!("{}.state.json", util::sanitize_id(conv_id)))
    }

    /// Updates the local fallback alias in `<conv_id>.hint.json` when a user renames a bound
    /// board and no authoritative `ConversationService` title is present.
    pub fn update_hint_alias(&self, conv_id: &str, alias: &str) {
        let trimmed_cid = conv_id.trim();
        let cleaned = util::truncate_chars(alias.trim(), 80);
        if trimmed_cid.is_empty() || cleaned.is_empty() {
            return;
        }
        let path = self.hint_path(trimmed_cid);
        let Ok(raw) = fs::read_to_string(&path) else {
            return;
        };
        let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
            return;
        };
        let Some(obj) = val.as_object_mut() else {
            return;
        };
        let has_auth_title = obj
            .get("title")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty() && !transcript::is_low_signal_title(s));
        if has_auth_title {
            return;
        }
        if obj.get("fallbackTitle").and_then(Value::as_str) == Some(cleaned.as_str()) {
            return;
        }
        obj.insert("fallbackTitle".to_string(), Value::String(cleaned));
        if let Ok(bytes) = serde_json::to_vec(&val) {
            let _ = util::atomic_write_file(&path, &bytes);
        }
    }

    fn read_hint(&self, conv_id: &str) -> Option<HookHintFile> {
        let raw = fs::read_to_string(self.hint_path(conv_id)).ok()?;
        serde_json::from_str::<HookHintFile>(&raw).ok()
    }

    fn load_persisted_state(&self, conv_id: &str, state: &mut ConversationNativeState) {
        if let Ok(raw) = fs::read_to_string(self.state_path(conv_id)) {
            if let Ok(saved) = serde_json::from_str::<PersistedNativeState>(&raw) {
                state.dismissed_keys = saved.dismissed_keys;
                state.saved_snapshots = saved.snapshots;
                if state.transcript_path.is_none() {
                    state.transcript_path = saved.transcript_path.filter(|s| !s.trim().is_empty());
                }
                if state.workspace_cwd.is_empty() {
                    if let Some(ws) = saved.workspace_cwd.filter(|s| !s.trim().is_empty()) {
                        state.workspace_cwd = ws;
                    }
                }
            }
        }
        if let Some(hint) = self.read_hint(conv_id) {
            if state.transcript_path.is_none() {
                if let Some(tp) = hint.transcript_path.filter(|s| !s.trim().is_empty()) {
                    state.transcript_path = Some(tp);
                    state.state_dirty = true;
                }
            }
            if state.workspace_cwd.is_empty() {
                if let Some(ws) = hint.workspace_cwd.filter(|s| !s.trim().is_empty()) {
                    state.workspace_cwd = ws;
                }
            }
        }
        if state.transcript_path.is_none() {
            if let Some(tp) = find_brain_transcript(conv_id) {
                state.transcript_path = Some(tp.to_string_lossy().into_owned());
                state.state_dirty = true;
            }
        }
    }

    fn save_persisted_state(&self, state: &ConversationNativeState) {
        if state.conv_id.is_empty() {
            return;
        }
        let persisted = PersistedNativeState {
            conversation_id: state.conv_id.clone(),
            transcript_path: state.transcript_path.clone(),
            workspace_cwd: (!state.workspace_cwd.is_empty()).then(|| state.workspace_cwd.clone()),
            dismissed_keys: state.dismissed_keys.clone(),
            snapshots: state.saved_snapshots.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&persisted) {
            let _ = util::atomic_write_file(&self.state_path(&state.conv_id), &bytes);
        }
    }

    /// Clears cached summary diffs for `conv_id` so rebinding to a new `target_board_id`
    /// always emits fresh summaries tagged with the new board.
    pub fn clear_board_summary_cache(&self, conv_id: &str) {
        let mut guard = self.convs.write().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(conv_id.trim()) {
            for entry in &mut state.entries {
                entry.last_summary = None;
            }
        }
    }

    /// Backwards-compatible wrapper syncing when `conv_id == board_id`.
    pub fn sync_board(&self, board_id: &str, workspace_cwd: Option<&str>) -> NativeSyncDelta {
        self.sync_conversation(board_id, board_id, workspace_cwd)
    }

    /// Synchronizes one AGY conversation's hook log, compact parent transcript, and child transcripts,
    /// emitting deltas tagged with `target_board_id`.
    pub fn sync_conversation(
        &self,
        conv_id: &str,
        target_board_id: &str,
        workspace_cwd: Option<&str>,
    ) -> NativeSyncDelta {
        let conv_id = conv_id.trim();
        let target_board_id = target_board_id.trim();
        if conv_id.is_empty() || conv_id.starts_with("pending-") {
            return NativeSyncDelta::default();
        }

        let mut delta = NativeSyncDelta::default();
        let mut guard = self.convs.write().unwrap_or_else(|e| e.into_inner());
        let is_new = !guard.contains_key(conv_id);
        let state = guard.entry(conv_id.to_string()).or_insert_with(|| ConversationNativeState {
            conv_id: conv_id.to_string(),
            workspace_cwd: workspace_cwd.unwrap_or("").trim().to_string(),
            ..Default::default()
        });
        if is_new {
            self.load_persisted_state(conv_id, state);
        }
        if state.workspace_cwd.is_empty() {
            if let Some(ws) = workspace_cwd.map(str::trim).filter(|s| !s.is_empty()) {
                state.workspace_cwd = ws.to_string();
            }
        }

        // Refresh transcript hint (or brain/ fallback) if still missing.
        if state.transcript_path.is_none() {
            if let Some(hint) = self.read_hint(conv_id) {
                if let Some(tp) = hint.transcript_path.filter(|s| !s.trim().is_empty()) {
                    state.transcript_path = Some(tp);
                    state.state_dirty = true;
                }
            }
            if state.transcript_path.is_none() {
                if let Some(tp) = find_brain_transcript(conv_id) {
                    state.transcript_path = Some(tp.to_string_lossy().into_owned());
                    state.state_dirty = true;
                }
            }
        }

        // 1. Read hook events log incrementally.
        let events_file = self.events_path(conv_id);
        if let Some(fp) = file_fingerprint(&events_file) {
            if fp.len != state.events_len
                || fp.mtime_ns != state.events_mtime_ns
                || fp.inode != state.events_inode
            {
                if let Ok((lines, new_offset, reset, next_fp, has_more)) =
                    read_new_complete_lines(&events_file, state.events_offset, state.events_inode)
                {
                    if reset {
                        state.entries.clear();
                        state.consumed_invokes.clear();
                        state.parent_transcript.reset();
                    }
                    state.events_offset = new_offset;
                    state.events_inode = next_fp.inode;
                    if !has_more {
                        state.events_mtime_ns = next_fp.mtime_ns;
                        state.events_len = next_fp.len;
                    } else {
                        state.events_mtime_ns = 0;
                        state.events_len = 0;
                    }
                    for line in lines {
                        if let Ok(ev) = serde_json::from_str::<Value>(&line) {
                            apply_hook_event(state, &ev);
                        }
                    }
                }
            }
        }

        // 2. Read official parent transcript (preferring compact transcript.jsonl over transcript_full.jsonl).
        let effective_parent_path = state
            .transcript_path
            .as_deref()
            .map(|tp| prefer_compact_transcript_path(Path::new(tp)));
        if let Some(ref parent_path) = effective_parent_path {
            match state.parent_transcript.poll_file(parent_path, conv_id) {
                Ok((_, was_reset)) => {
                    if was_reset {
                        state.consumed_invokes.clear();
                        let conv_prefix = format!("{NATIVE_NODE_PREFIX}conv:");
                        state.entries.retain(|e| !e.node_id.starts_with(&conv_prefix));
                    }
                    state.parent_available = true;
                    state.parent_degraded_reason = None;
                    reconcile_parent_transcript(state);
                }
                Err(reason) => {
                    state.parent_available = false;
                    state.parent_degraded_reason = Some(reason);
                }
            }
        } else {
            state.parent_available = false;
            state.parent_degraded_reason = Some("Parent transcript path not recorded yet".to_string());
        }

        // 2b. Hydrate missing childConvId from persisted snapshot before polling child transcripts.
        for entry in &mut state.entries {
            if entry.child_conv_id.is_none() {
                if let Some(cid) = state
                    .saved_snapshots
                    .get(&entry.node_id)
                    .and_then(|s| s.child_conv_id.clone())
                {
                    state.parent_transcript.register_known_child(&cid);
                    entry.child_conv_id = Some(cid);
                }
            }
        }

        // 3. Optional read-only child transcript enhancement.
        for entry in &mut state.entries {
            if !state.parent_available {
                entry.child_data_source = "hooks_only".to_string();
                entry.child_degraded_reason = state
                    .parent_degraded_reason
                    .clone()
                    .or_else(|| Some("Parent transcript unavailable".to_string()));
                continue;
            }
            let Some(ref child_id) = entry.child_conv_id.clone() else {
                entry.child_data_source = "parent_only".to_string();
                entry.child_degraded_reason = Some("Awaiting child conversation ID".to_string());
                continue;
            };
            let Some(ref parent_tp) = effective_parent_path else {
                entry.child_data_source = "hooks_only".to_string();
                entry.child_degraded_reason = Some("Parent transcript unavailable".to_string());
                continue;
            };
            let Some(child_path) = derive_child_transcript_path(parent_tp, child_id) else {
                entry.child_data_source = "parent_only".to_string();
                entry.child_degraded_reason = Some("Child transcript path unavailable".to_string());
                continue;
            };

            match entry.child_state.poll_file(&child_path) {
                Ok((_, was_reset)) => {
                    if was_reset {
                        entry.last_activity = None;
                        entry.conclusion_preview = None;
                        entry.last_detail_rev = 0;
                    }
                    if entry.child_state.items.is_empty() {
                        entry.child_data_source = "parent_only".to_string();
                        entry.child_degraded_reason = Some("Child transcript empty".to_string());
                    } else {
                        entry.child_data_source = "child_transcript".to_string();
                        entry.child_degraded_reason = None;
                    }
                    if let Some(ref act) = entry.child_state.activity {
                        entry.last_activity = Some(act.clone());
                    }
                    if let Some(ref c) = entry.child_state.conclusion_preview {
                        entry.conclusion_preview = Some(c.clone());
                    }
                    if entry.child_state.last_event_ts > entry.updated_at {
                        entry.updated_at = entry.child_state.last_event_ts;
                    }
                    if let Some(ref e) = entry.child_state.last_error {
                        if entry.status == NodeStatus::Error {
                            entry.last_error = Some(e.clone());
                        }
                    }
                    if !entry.killed
                        && entry.status.is_active()
                        && entry.child_state.last_planner_done_no_tools
                        && entry.child_state.last_event_ts >= entry.last_sent_ts
                    {
                        entry.status = NodeStatus::Idle;
                        entry.finished_at = Some(entry.child_state.last_event_ts);
                    } else if !entry.killed
                        && matches!(entry.status, NodeStatus::Idle | NodeStatus::Hibernated)
                        && !entry.child_state.last_planner_done_no_tools
                        && entry.child_state.last_event_ts > entry.finished_at.unwrap_or(0)
                        && util::now_ms().saturating_sub(entry.child_state.last_event_ts)
                            < CHILD_TRANSCRIPT_STALE_MS
                    {
                        entry.status = NodeStatus::Running;
                        entry.finished_at = None;
                    }
                }
                Err(reason) => {
                    entry.child_data_source = "parent_only".to_string();
                    entry.child_degraded_reason = Some(reason);
                }
            }
        }

        // 3a. Hydrate previously observed metadata from persisted snapshot when child transcript
        // is unavailable (e.g., after daemon restart or brain/ cleanup).
        for entry in &mut state.entries {
            let Some(snap) = state.saved_snapshots.get(&entry.node_id) else {
                continue;
            };
            let has_live_child =
                state.parent_available && entry.child_data_source == "child_transcript";
            if entry.child_state.model.is_none() && entry.cached_model.is_none() {
                if let Some(m) = normalize_native_model(snap.model.as_deref()) {
                    entry.cached_model = Some(m);
                }
            }
            if entry.conclusion_preview.is_none() {
                if let Some(ref c) = snap.conclusion_preview {
                    if !c.trim().is_empty() {
                        entry.conclusion_preview = Some(c.clone());
                    }
                }
            }
            if entry.finished_at.is_none() {
                entry.finished_at = snap.finished_at;
            }
            if !has_live_child
                && !entry.killed
                && entry.status.is_active()
                && entry.last_sent_ts <= snap.finished_at.unwrap_or(entry.last_sent_ts)
            {
                if let Some(st) = snap.status {
                    if !st.is_active() {
                        entry.status = st;
                        if let Some(ft) = snap.finished_at {
                            entry.updated_at = entry.updated_at.max(ft);
                        }
                    }
                }
            }
        }

        // 3b. Dual-signal auto-settlement & 60s Idle -> Hibernated transition (syncs with auto-stack).
        let now_ms = util::now_ms();
        let parent_run_state = self
            .live_run_states
            .read()
            .ok()
            .and_then(|m| m.get(conv_id).cloned())
            .or_else(|| self.read_hint(conv_id).and_then(|h| h.run_state));
        let parent_is_idle = parent_run_state.as_deref() == Some("RUN_STATE_IDLE");
        for entry in &mut state.entries {
            if entry.killed {
                continue;
            }
            if entry.status == NodeStatus::Idle {
                let settled_ts = entry.finished_at.unwrap_or(entry.updated_at);
                if settled_ts > 0 && now_ms.saturating_sub(settled_ts) >= NATIVE_IDLE_HIBERNATE_MS {
                    entry.status = NodeStatus::Hibernated;
                }
                continue;
            }
            if !entry.status.is_active() {
                continue;
            }
            let last_ts = entry
                .updated_at
                .max(entry.last_sent_ts)
                .max(entry.child_state.last_event_ts);
            let silent_ms = now_ms.saturating_sub(last_ts);
            let is_child_stream =
                state.parent_available && entry.child_data_source == "child_transcript";
            let parent_stopped =
                state.last_parent_stop_ts > 0 && state.last_parent_stop_ts >= entry.last_sent_ts;
            let should_settle = if !is_child_stream {
                silent_ms >= HOOKS_ONLY_STALE_MS
                    || (parent_is_idle && silent_ms >= PARENT_IDLE_GRACE_MS)
                    || parent_stopped
            } else {
                silent_ms >= CHILD_TRANSCRIPT_STALE_MS
                    || ((parent_is_idle || parent_stopped)
                        && silent_ms >= PARENT_IDLE_CHILD_GRACE_MS)
            };
            if should_settle {
                entry.status = if silent_ms >= NATIVE_IDLE_HIBERNATE_MS {
                    NodeStatus::Hibernated
                } else {
                    NodeStatus::Idle
                };
                entry.finished_at = Some(last_ts);
                entry.updated_at = entry.updated_at.max(last_ts);
            }
        }

        // 3c. Persist compact observed metadata snapshots (only marks dirty on meaningful diff).
        for entry in &state.entries {
            let prev = state.saved_snapshots.get(&entry.node_id);
            let observed_model = normalize_native_model(
                entry
                    .child_state
                    .model
                    .as_deref()
                    .or(entry.cached_model.as_deref()),
            )
            .or_else(|| prev.and_then(|p| p.model.clone()));
            let conclusion_preview = entry
                .conclusion_preview
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| util::truncate_chars(s, 280))
                .or_else(|| prev.and_then(|p| p.conclusion_preview.clone()));
            let child_conv_id = entry
                .child_conv_id
                .clone()
                .or_else(|| prev.and_then(|p| p.child_conv_id.clone()));
            let finished_at = entry
                .finished_at
                .or_else(|| prev.and_then(|p| p.finished_at));
            let status = if !entry.status.is_active() {
                Some(entry.status)
            } else {
                prev.and_then(|p| p.status)
            };
            let snap = PersistedNativeSnapshot {
                child_conv_id,
                model: observed_model,
                conclusion_preview,
                finished_at,
                status,
            };
            let has_data = snap.child_conv_id.is_some()
                || snap.model.is_some()
                || snap.conclusion_preview.is_some()
                || snap.finished_at.is_some()
                || snap.status.is_some();
            if has_data && prev != Some(&snap) {
                state.saved_snapshots.insert(entry.node_id.clone(), snap);
                state.state_dirty = true;
            }
        }

        if state.state_dirty {
            self.save_persisted_state(state);
            state.state_dirty = false;
        }

        // 4. Diff summaries & detail revisions to emit minimal UI updates tagged with target_board_id.
        let handles = state.ensure_unique_handles();
        let dismissed = state.dismissed_keys.clone();
        let mut updates: Vec<(usize, AgentNodeSummary, Option<TimelineItem>, u64)> = Vec::new();
        for (idx, entry) in state.entries.iter().enumerate() {
            if entry.is_dismissed(&dismissed) {
                continue;
            }
            let handle = handles
                .get(&entry.node_id)
                .cloned()
                .unwrap_or_else(|| "subagent".to_string());
            let summary = state.build_summary(entry, handle, target_board_id);
            let changed = entry.last_summary.as_ref() != Some(&summary);
            let detail_rev = entry.child_state.revision;
            let last_item = if detail_rev > entry.last_detail_rev {
                entry.child_state.items.last().cloned()
            } else {
                None
            };
            if changed || last_item.is_some() {
                updates.push((idx, summary, last_item, detail_rev));
            }
        }

        for (idx, summary, last_item, detail_rev) in updates {
            let entry = &mut state.entries[idx];
            if entry.last_summary.as_ref() != Some(&summary) {
                delta.upserts.push((target_board_id.to_string(), summary.clone()));
                entry.last_summary = Some(summary);
                delta.board_changed = true;
            }
            if let Some(item) = last_item {
                delta.detail_changed.push((
                    target_board_id.to_string(),
                    entry.node_id.clone(),
                    item,
                    detail_rev,
                ));
            }
            entry.last_detail_rev = detail_rev;
        }

        delta
    }

    /// Returns visible projected native nodes and archived native count for `conv_id`,
    /// tagging every summary with `target_board_id`.
    pub fn visible_nodes_for_conversation(
        &self,
        conv_id: &str,
        target_board_id: &str,
    ) -> (Vec<AgentNodeSummary>, usize) {
        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get(conv_id.trim()) else {
            return (Vec::new(), 0);
        };
        let handles = state.ensure_unique_handles();
        let mut visible = Vec::new();
        let mut hidden = 0usize;
        for entry in &state.entries {
            if entry.is_dismissed(&state.dismissed_keys) {
                hidden += 1;
                continue;
            }
            let handle = handles
                .get(&entry.node_id)
                .cloned()
                .unwrap_or_else(|| "subagent".to_string());
            visible.push(state.build_summary(entry, handle, target_board_id));
        }
        (visible, hidden)
    }

    /// Backwards-compatible wrapper when `conv_id == board_id`.
    pub fn visible_nodes_for_board(&self, board_id: &str) -> (Vec<AgentNodeSummary>, usize) {
        self.visible_nodes_for_conversation(board_id, board_id)
    }

    /// Returns whether `conv_id` currently has any active native subagent in memory.
    pub fn has_active_native(&self, conv_id: &str) -> bool {
        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        guard.get(conv_id.trim()).is_some_and(|st| {
            st.entries
                .iter()
                .any(|e| !e.is_dismissed(&st.dismissed_keys) && e.status.is_active())
        })
    }

    /// Returns whether `conv_id` has any non-archived native subagents.
    pub fn has_visible_nodes(&self, conv_id: &str) -> bool {
        let (visible, _) = self.visible_nodes_for_conversation(conv_id, conv_id);
        !visible.is_empty()
    }

    /// Returns all conversation IDs that currently have visible native nodes in memory.
    pub fn protected_board_ids(&self) -> HashSet<String> {
        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .filter(|(_, st)| st.entries.iter().any(|e| !e.is_dismissed(&st.dismissed_keys)))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Finds a native node summary and its detail stream by `(conv_id, target_board_id, node_id)`.
    pub fn load_detail_by_conv(
        &self,
        conv_id: Option<&str>,
        target_board_id: &str,
        node_id: &str,
    ) -> Result<(AgentNodeSummary, NodeDetailStream), String> {
        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        let candidates: Vec<&ConversationNativeState> =
            match conv_id.map(str::trim).filter(|s| !s.is_empty()) {
                Some(cid) => guard.get(cid).into_iter().collect(),
                None => guard.values().collect(),
            };
        for state in candidates {
            if let Some(entry) = state.entries.iter().find(|e| e.node_id == node_id) {
                let handles = state.ensure_unique_handles();
                let handle = handles
                    .get(&entry.node_id)
                    .cloned()
                    .unwrap_or_else(|| "subagent".to_string());
                let bid = if target_board_id.trim().is_empty() {
                    &state.conv_id
                } else {
                    target_board_id
                };
                return Ok((
                    state.build_summary(entry, handle, bid),
                    state.build_detail(entry),
                ));
            }
        }
        Err(format!("Native subagent `{node_id}` not found"))
    }

    /// Backwards-compatible wrapper when `conv_id == board_id`.
    pub fn load_detail(
        &self,
        board_id: Option<&str>,
        node_id: &str,
    ) -> Result<(AgentNodeSummary, NodeDetailStream), String> {
        self.load_detail_by_conv(board_id, board_id.unwrap_or(""), node_id)
    }

    /// Archives one native subagent locally (persisted in `<conv_id>.state.json`, never touches AGY).
    pub fn archive_node(&self, conv_id: &str, node_id: &str) -> Result<bool, String> {
        self.hide_node(conv_id, node_id)
    }

    /// Locally hides/archives one native subagent node without touching AGY data.
    pub fn hide_node(&self, conv_id: &str, node_id: &str) -> Result<bool, String> {
        let conv_id = conv_id.trim();
        let mut guard = self.convs.write().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get_mut(conv_id) else {
            return Err(format!("Native state for conversation `{conv_id}` not found"));
        };
        let Some(entry) = state.entries.iter().find(|e| e.node_id == node_id) else {
            return Err(format!("Native subagent `{node_id}` not found"));
        };
        let mut changed = false;
        for key in entry.dismiss_keys() {
            if state.dismissed_keys.insert(key) {
                changed = true;
            }
        }
        if changed {
            self.save_persisted_state(state);
        }
        Ok(changed)
    }

    /// Archives all settled visible native nodes on `conv_id`, returning the archived count.
    pub fn archive_settled(&self, conv_id: &str) -> usize {
        self.hide_settled(conv_id)
    }

    /// Locally hides all settled visible native nodes on `conv_id`, returning the hidden count.
    pub fn hide_settled(&self, conv_id: &str) -> usize {
        let conv_id = conv_id.trim();
        let mut guard = self.convs.write().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get_mut(conv_id) else {
            return 0;
        };
        let mut keys_to_add = Vec::new();
        let mut count = 0usize;
        for entry in &state.entries {
            if !entry.is_dismissed(&state.dismissed_keys) && entry.status.is_settled() {
                count += 1;
                keys_to_add.extend(entry.dismiss_keys());
            }
        }
        for key in keys_to_add {
            state.dismissed_keys.insert(key);
        }
        if count > 0 {
            self.save_persisted_state(state);
        }
        count
    }

    /// Restores one archived native node (when `node_id` is `Some`) or all archived nodes on `conv_id`.
    pub fn restore_native(&self, conv_id: &str, node_id: Option<&str>) -> usize {
        let conv_id = conv_id.trim();
        let mut guard = self.convs.write().unwrap_or_else(|e| e.into_inner());
        if !guard.contains_key(conv_id) {
            let mut st = ConversationNativeState {
                conv_id: conv_id.to_string(),
                ..Default::default()
            };
            self.load_persisted_state(conv_id, &mut st);
            guard.insert(conv_id.to_string(), st);
        }
        let Some(state) = guard.get_mut(conv_id) else {
            return 0;
        };
        match node_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(target_id) => {
                let Some(entry) = state.entries.iter().find(|e| e.node_id == target_id) else {
                    return 0;
                };
                let mut removed = false;
                for key in entry.dismiss_keys() {
                    if state.dismissed_keys.remove(&key) {
                        removed = true;
                    }
                }
                if removed {
                    self.save_persisted_state(state);
                    1
                } else {
                    0
                }
            }
            None => {
                let before = state
                    .entries
                    .iter()
                    .filter(|e| e.is_dismissed(&state.dismissed_keys))
                    .count();
                if !state.dismissed_keys.is_empty() {
                    state.dismissed_keys.clear();
                    self.save_persisted_state(state);
                }
                before
            }
        }
    }

    /// Restores all locally hidden native nodes on `conv_id`, returning the restored count.
    pub fn restore_hidden(&self, conv_id: &str) -> usize {
        self.restore_native(conv_id, None)
    }

    /// Extracts structured handoff context (~8k chars) from a native subagent for `Fork to Pi`
    /// or `context_from` cross-engine relay.
    pub fn build_handoff_context(
        &self,
        conv_id: &str,
        node_ref: &str,
    ) -> Result<NativeHandoffPayload, String> {
        let conv_id = conv_id.trim();
        let needle = node_ref.trim().trim_start_matches('@').to_ascii_lowercase();
        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get(conv_id) else {
            return Err(format!("Native conversation `{conv_id}` not loaded"));
        };
        let handles = state.ensure_unique_handles();
        let entry = state
            .entries
            .iter()
            .find(|e| {
                e.node_id == node_ref.trim()
                    || handles
                        .get(&e.node_id)
                        .is_some_and(|h| h.eq_ignore_ascii_case(&needle))
                    || e.role_label
                        .as_deref()
                        .is_some_and(|r| r.eq_ignore_ascii_case(&needle))
            })
            .ok_or_else(|| format!("Native subagent `{node_ref}` not found"))?;
        let handle = handles
            .get(&entry.node_id)
            .cloned()
            .unwrap_or_else(|| "subagent".to_string());
        let display_name = entry
            .role_label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| entry.subagent_type.clone());
        let model = entry.child_state.model.as_deref().or(entry.model.as_deref());
        let detail = state.build_detail(entry);
        let handoff_text = format_handoff_text(
            &display_name,
            &entry.subagent_type,
            model,
            entry,
            &detail,
        );
        let handle_base = crate::board::sanitize_handle(&format!("{handle}-pi"));
        Ok(NativeHandoffPayload {
            conv_id: conv_id.to_string(),
            node_id: entry.node_id.clone(),
            title: display_name,
            handle_base: if handle_base.is_empty() {
                "native-pi".to_string()
            } else {
                handle_base
            },
            subagent_type: entry.subagent_type.clone(),
            workspace_cwd: state.workspace_cwd.clone(),
            handoff_text,
        })
    }

    /// Dual-plane event-sourced discovery of top-level non-archived AGY conversations:
    /// 1. Plane A (`ConversationService/ListConversations`) — live authoritative titles,
    ///    archive/delete flags, pin state, and run state (refreshes `live_conversations.json`).
    /// 2. Baseline snapshot (`live_conversations.json` with `syncedAt` high-watermark) — preserves
    ///    known titles and archived flags while NEVER blocking newer local conversations.
    /// 3. Plane B (local `*.hint.json` + `*.events.jsonl`) — causally augments conversations
    ///    created or active after `syncedAt`, derives live running/idle state from hooks,
    ///    filters child subagents (memory + disk `.state.json` + transcript), and decays stale
    ///    snapshot `RUN_STATE_RUNNING` flags.
    pub async fn discover_agy_conversations(
        self: &Arc<Self>,
        boards: &[BoardListEntry],
    ) -> Vec<AgyConversationSummary> {
        let direct_remote = conversation_service::list_top_level_conversations_async_result(100).await;
        let boards_owned = boards.to_vec();
        let this = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let now_ms = util::now_ms();
            let (source_tag, snapshot_list, includes_archived, snapshot_synced_at, fetch_err) =
                match direct_remote {
                    Ok(list) => {
                        this.write_live_conversations_cache(&list);
                        (
                            "conversation_service",
                            Some(list),
                            true,
                            Some(now_ms),
                            None,
                        )
                    }
                    Err(err) => match this.read_live_conversations_cache() {
                        Some((synced_at, schema_v2, list)) => (
                            "live_cache",
                            Some(list),
                            schema_v2,
                            Some(synced_at),
                            Some(err),
                        ),
                        None => ("hint", None, false, None, Some(err)),
                    },
                };
            this.merge_discovered_conversations(
                snapshot_list,
                source_tag,
                includes_archived,
                snapshot_synced_at,
                fetch_err,
                &boards_owned,
            )
        })
        .await
        .unwrap_or_default()
    }

    fn merge_discovered_conversations(
        &self,
        authoritative_list: Option<Vec<conversation_service::RemoteConversationMeta>>,
        source_tag: &str,
        includes_archived: bool,
        snapshot_synced_at: Option<i64>,
        fetch_error: Option<conversation_service::ConversationFetchError>,
        boards: &[BoardListEntry],
    ) -> Vec<AgyConversationSummary> {
        let mut by_id: HashMap<String, AgyConversationSummary> = HashMap::new();
        let mut child_ids: HashSet<String> = HashSet::new();
        let is_live_api = source_tag == "conversation_service";
        let now = util::now_ms();
        let snapshot_age_ms = snapshot_synced_at.map(|ts| now.saturating_sub(ts).max(0));
        let snapshot_is_stale = !is_live_api
            && snapshot_age_ms.is_some_and(|age| age > STALE_RUNNING_DECAY_MS);

        // Collect known child subagent conversation IDs from loaded states AND persisted `.state.json`.
        {
            let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
            for st in guard.values() {
                for entry in &st.entries {
                    if let Some(ref cid) = entry.child_conv_id {
                        child_ids.insert(cid.to_ascii_lowercase());
                    }
                }
            }
        }
        if let Ok(entries) = fs::read_dir(self.native_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".state.json"))
                {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(&path) {
                    if let Ok(st) = serde_json::from_str::<PersistedNativeState>(&raw) {
                        for snap in st.snapshots.values() {
                            if let Some(ref cid) = snap.child_conv_id {
                                child_ids.insert(cid.to_ascii_lowercase());
                            }
                        }
                    }
                }
            }
        }

        // Populate baseline snapshot (live API or cached `live_conversations.json`).
        let mut archived_lookup: HashSet<String> = HashSet::new();
        if let Some(remote_list) = authoritative_list {
            let remote_len = remote_list.len();
            self.merge_snapshot_into_title_cache(&remote_list, snapshot_synced_at.unwrap_or(now));
            let mut live_ids = HashSet::with_capacity(remote_len);
            let mut archived_ids = HashSet::new();
            let mut next_titles = HashMap::with_capacity(remote_len);
            let mut next_run_states = HashMap::with_capacity(remote_len);
            for rem in remote_list {
                if rem.parent_conversation_id.is_some() {
                    child_ids.insert(rem.id.to_ascii_lowercase());
                    continue;
                }
                if let Some(t) = rem.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    next_titles.insert(rem.id.clone(), t.to_string());
                }
                if rem.archived {
                    archived_ids.insert(rem.id.clone());
                    archived_lookup.insert(rem.id);
                    continue;
                }
                live_ids.insert(rem.id.clone());
                // Decay stale snapshot `RUN_STATE_RUNNING` so old snapshots don't pin dead chats on top.
                let (effective_run_state, rs_source) = match rem.run_state.as_deref() {
                    Some("RUN_STATE_RUNNING") if snapshot_is_stale => (None, None),
                    Some(rs) if !rs.trim().is_empty() => (
                        Some(rs.trim().to_string()),
                        Some(if is_live_api { "live" } else { "snapshot" }.to_string()),
                    ),
                    _ => (None, None),
                };
                if let Some(ref rs) = effective_run_state {
                    next_run_states.insert(rem.id.clone(), rs.clone());
                }
                let title = rem
                    .title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| self.cached_title(&rem.id))
                    .unwrap_or_else(|| rem.id.chars().take(8).collect());
                by_id.insert(
                    rem.id.clone(),
                    AgyConversationSummary {
                        conversation_id: rem.id,
                        title,
                        workspace_cwd: String::new(),
                        run_state: effective_run_state,
                        run_state_source: rs_source,
                        updated_at: rem.updated_at,
                        pinned: rem.pinned,
                        native_subagent_count: 0,
                        active_native_count: 0,
                        bound_board_id: None,
                        bound_board_title: None,
                        augmented: false,
                        older: false,
                        source: source_tag.to_string(),
                    },
                );
            }
            if let Ok(mut guard) = self.live_authoritative_ids.write() {
                *guard = Some(live_ids.clone());
            }
            if let Ok(mut guard) = self.archived_authoritative_ids.write() {
                *guard = archived_ids.clone();
            }
            if let Ok(mut guard) = self.authoritative_titles.write() {
                *guard = next_titles;
            }
            if let Ok(mut guard) = self.has_archived_snapshot.write() {
                // Only mark the snapshot complete for `Deleted` inference when not truncated at page limit.
                *guard = includes_archived && remote_len < SNAPSHOT_TRUNCATION_LIMIT;
            }
            if let Ok(mut guard) = self.live_run_states.write() {
                *guard = next_run_states;
            }
            if let Ok(mut guard) = self.snapshot_meta.write() {
                *guard = (snapshot_synced_at, is_live_api);
            }
            if is_live_api {
                let mut keep_hints = live_ids.clone();
                keep_hints.extend(archived_ids.iter().cloned());
                self.maybe_prune_stale_hints(&keep_hints, boards);
                // Auto-prune manual offline hides once a live scan confirms archive/deletion.
                let live_snapshot_complete = remote_len < SNAPSHOT_TRUNCATION_LIMIT;
                self.with_history_visibility_mut(|vis| {
                    let before = vis.hidden_bind_conversations.len();
                    vis.hidden_bind_conversations.retain(|id| {
                        if archived_ids.contains(id) {
                            return false;
                        }
                        if live_snapshot_complete && !live_ids.contains(id) {
                            return false;
                        }
                        true
                    });
                    (vis.hidden_bind_conversations.len() != before, ())
                });
            }
            if includes_archived && remote_len < SNAPSHOT_TRUNCATION_LIMIT {
                let prev_gc = self.last_sidecar_gc_ms.load(Ordering::Relaxed);
                if prev_gc == 0 || now.saturating_sub(prev_gc) >= HIDDEN_DELETED_GC_INTERVAL_MS {
                    self.last_sidecar_gc_ms.store(now, Ordering::Relaxed);
                    let _ = self.gc_hidden_deleted_sidecars_at(now, boards);
                }
            }
        } else {
            if let Ok(mut guard) = self.live_authoritative_ids.write() {
                *guard = None;
            }
            if let Ok(mut guard) = self.archived_authoritative_ids.write() {
                guard.clear();
            }
            if let Ok(mut guard) = self.has_archived_snapshot.write() {
                *guard = false;
            }
            if let Ok(mut guard) = self.live_run_states.write() {
                guard.clear();
            }
            if let Ok(mut guard) = self.snapshot_meta.write() {
                *guard = (None, false);
            }
        }
        self.reconcile_deleted_since();

        // Persisted LS archive truth (title cache): archived rows stay hidden until genuinely
        // resumed after the snapshot that reported them.
        let cache_archived: HashMap<String, i64> = self.with_title_cache(|map| {
            (
                false,
                map.iter()
                    .filter(|(_, e)| e.archived)
                    .map(|(id, e)| (id.clone(), e.seen_synced_at))
                    .collect(),
            )
        });
        let owner_conv = self
            .owner_conversation_id
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // Plane B scan: read native/*.hint.json + *.events.jsonl tail liveness.
        // - Live API mode: ONLY enrich workspace_cwd (and never resurrect archived/deleted rows).
        // - Snapshot-stale / local-only mode: causally augment any conversation created or active
        //   after `snapshot_synced_at`, and refresh running/idle state from local hook events.
        let bound_ids: HashSet<&str> = boards
            .iter()
            .filter_map(|b| b.bound_conversation_id.as_deref())
            .collect();
        let board_by_conv: HashMap<&str, &BoardListEntry> = boards
            .iter()
            .filter_map(|b| b.bound_conversation_id.as_deref().map(|cid| (cid, b)))
            .collect();
        const FALLBACK_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;
        let mut added_from_hints = 0usize;
        let watermark = snapshot_synced_at.unwrap_or(0);

        if let Ok(entries) = fs::read_dir(self.native_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !name.ends_with(".hint.json") {
                    continue;
                }
                let Ok(raw) = fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(hint) = serde_json::from_str::<HookHintFile>(&raw) else {
                    continue;
                };
                let cid = hint
                    .conversation_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| name.trim_end_matches(".hint.json").to_string());
                if hint
                    .parent_conversation_id
                    .as_deref()
                    .is_some_and(|p| !p.trim().is_empty())
                {
                    child_ids.insert(cid.to_ascii_lowercase());
                    continue;
                }
                let hint_ws = hint.workspace_cwd.unwrap_or_default();
                let hint_ts = hint.updated_at.unwrap_or(0);
                let events_path = self
                    .native_dir()
                    .join(format!("{}.events.jsonl", util::sanitize_id(&cid)));
                let (local_run_state, local_event_ts) =
                    derive_local_event_liveness(&events_path, now);
                let local_ts = hint_ts.max(local_event_ts);

                if let Some(existing) = by_id.get_mut(&cid) {
                    if existing.workspace_cwd.is_empty() && !hint_ws.is_empty() {
                        existing.workspace_cwd = hint_ws;
                    }
                    if !is_live_api {
                        if local_ts > existing.updated_at {
                            existing.updated_at = local_ts;
                        }
                        if local_event_ts >= watermark || existing.run_state.is_none() {
                            if let Some(rs) = local_run_state {
                                existing.run_state = Some(rs);
                                existing.run_state_source = Some("local".to_string());
                            }
                        }
                    }
                    continue;
                }

                // Live LS answered authoritatively right now — do not resurrect archived/deleted rows.
                if is_live_api {
                    continue;
                }

                // Keep snapshot-archived rows hidden unless genuinely resumed after the snapshot.
                if archived_lookup.contains(&cid) && local_event_ts <= watermark {
                    continue;
                }
                if cache_archived
                    .get(&cid)
                    .is_some_and(|seen| local_event_ts <= *seen)
                {
                    continue;
                }

                let is_bound = bound_ids.contains(cid.as_str());
                let is_newer_than_snapshot = snapshot_synced_at.is_some() && local_ts > watermark;
                if snapshot_synced_at.is_some() && !is_bound && !is_newer_than_snapshot {
                    continue;
                }

                let transcript_fallback = hint
                    .transcript_path
                    .as_deref()
                    .map(|tp| prefer_compact_transcript_path(Path::new(tp)))
                    .filter(|p| p.is_file())
                    .or_else(|| find_brain_transcript(&cid));
                if snapshot_synced_at.is_none() && transcript_fallback.is_none() && !is_bound {
                    continue;
                }
                if snapshot_synced_at.is_none()
                    && !is_bound
                    && local_ts > 0
                    && now.saturating_sub(local_ts) > FALLBACK_MAX_AGE_MS
                {
                    continue;
                }
                let (prefix_title, is_child_tp) = transcript_fallback
                    .as_deref()
                    .map(extract_first_user_title_and_is_child)
                    .unwrap_or((None, false));
                if is_child_tp {
                    child_ids.insert(cid.to_ascii_lowercase());
                    continue;
                }
                if child_ids.contains(&cid.to_ascii_lowercase()) {
                    continue;
                }

                let hint_title = hint
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !transcript::is_low_signal_title(s))
                    .map(ToString::to_string)
                    .or_else(|| {
                        hint.fallback_title
                            .as_deref()
                            .and_then(transcript::clean_fallback_title)
                    });

                // Skip unnamed unreadable hints (commonly child subagents whose PreInvocation never fired).
                if !is_bound
                    && hint_title.is_none()
                    && prefix_title.is_none()
                    && transcript_fallback.is_none()
                {
                    continue;
                }

                let bound_board_title_override = board_by_conv
                    .get(cid.as_str())
                    .and_then(|b| {
                        let t = b.title.trim();
                        let ws_base = Path::new(&b.workspace_cwd)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::trim)
                            .unwrap_or("");
                        if t.is_empty()
                            || transcript::is_low_signal_title(t)
                            || (!ws_base.is_empty() && t.eq_ignore_ascii_case(ws_base))
                        {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    });

                let resolved_live = self.resolve_conversation_title(&cid).map(|(t, _)| t);
                let manual_board_title = board_by_conv
                    .get(cid.as_str())
                    .is_some_and(|b| b.title_source == crate::domain::BoardTitleSource::Manual);
                let resolved_title = if manual_board_title {
                    bound_board_title_override
                        .or(resolved_live)
                        .or(hint_title)
                        .or(prefix_title)
                } else if is_bound {
                    resolved_live
                        .or(bound_board_title_override)
                        .or(hint_title)
                        .or(prefix_title)
                } else {
                    resolved_live.or(hint_title).or(prefix_title)
                }
                .or_else(|| {
                    Path::new(&hint_ws)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| cid.chars().take(8).collect());

                let (run_state, run_state_source) = match local_run_state.or(hint.run_state) {
                    Some(rs) => (Some(rs), Some("local".to_string())),
                    None => (None, None),
                };

                if !by_id.contains_key(&cid) {
                    by_id.insert(
                        cid.clone(),
                        AgyConversationSummary {
                            conversation_id: cid.clone(),
                            title: resolved_title,
                            workspace_cwd: hint_ws,
                            run_state,
                            run_state_source,
                            updated_at: local_ts,
                            pinned: false,
                            native_subagent_count: 0,
                            active_native_count: 0,
                            bound_board_id: None,
                            bound_board_title: None,
                            augmented: snapshot_synced_at.is_some(),
                            older: snapshot_synced_at.is_some()
                                && local_ts > 0
                                && now.saturating_sub(local_ts) > LOCAL_OLDER_MS,
                            source: "hint".to_string(),
                        },
                    );
                    added_from_hints += 1;
                }
            }
        }

        // Remove any conversation identified as a child subagent.
        by_id.retain(|cid, _| !child_ids.contains(&cid.to_ascii_lowercase()));

        // Annotate bound board metadata before applying manual offline hide filter.
        for b in boards {
            if let Some(ref cid) = b.bound_conversation_id {
                if let Some(conv) = by_id.get_mut(cid) {
                    conv.bound_board_id = Some(b.board_id.clone());
                    conv.bound_board_title = Some(b.title.clone());
                    if conv.workspace_cwd.is_empty() && !b.workspace_cwd.is_empty() {
                        conv.workspace_cwd = b.workspace_cwd.clone();
                    }
                }
            }
        }

        // Existence truth: drop unbound rows whose `brain/<id>/` directory vanished (deleted in AGY).
        by_id.retain(|cid, conv| {
            conv.bound_board_id.is_some()
                || owner_conv.as_deref() == Some(cid.as_str())
                || self.conversation_state(cid) != BoundConversationState::Deleted
        });

        // Union of manual offline hides and History-level conversation hides; bound rows and the
        // owning (current) conversation always stay visible.
        let hidden_set: HashSet<String> = self.with_history_visibility(|vis| {
            let mut set = vis.hidden_bind_conversations.clone();
            set.extend(vis.hidden_conversations.keys().cloned());
            set
        });
        let mut hidden_count = 0usize;
        if !hidden_set.is_empty() {
            by_id.retain(|cid, conv| {
                if hidden_set.contains(cid)
                    && conv.bound_board_id.is_none()
                    && owner_conv.as_deref() != Some(cid.as_str())
                {
                    hidden_count += 1;
                    false
                } else {
                    true
                }
            });
        }

        // Persist structured zero-secret sync status.
        let mode = if is_live_api {
            "live"
        } else if snapshot_synced_at.is_some() && added_from_hints > 0 {
            "snapshot_augmented"
        } else if snapshot_synced_at.is_some() {
            "snapshot_stale"
        } else {
            "local_only"
        };
        let freshness = if is_live_api {
            "live"
        } else {
            match snapshot_age_ms {
                None => "never",
                Some(age) if age < SNAPSHOT_LIVE_FRESH_MS => "live",
                Some(age) if age < SNAPSHOT_RECENT_MS => "recent",
                Some(_) => "aged",
            }
        };
        let status = AgySyncStatus {
            mode: mode.to_string(),
            source: source_tag.to_string(),
            synced_at: snapshot_synced_at,
            snapshot_age_ms,
            added_from_hints,
            hidden_count,
            freshness: freshness.to_string(),
            reason: fetch_error.as_ref().map(|e| e.code()),
            detail: fetch_error.as_ref().map(|e| e.detail()),
        };
        if let Ok(mut guard) = self.last_sync_status.write() {
            *guard = status;
        }

        // Annotate native subagent counts from in-memory state.
        {
            let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
            for (cid, conv) in by_id.iter_mut() {
                if let Some(st) = guard.get(cid) {
                    let visible: Vec<&NativeEntry> = st
                        .entries
                        .iter()
                        .filter(|e| !e.is_dismissed(&st.dismissed_keys))
                        .collect();
                    conv.native_subagent_count = visible.len();
                    conv.active_native_count = visible.iter().filter(|e| e.status.is_active()).count();
                    if conv.workspace_cwd.is_empty() && !st.workspace_cwd.is_empty() {
                        conv.workspace_cwd = st.workspace_cwd.clone();
                    }
                }
            }
        }

        let mut list: Vec<AgyConversationSummary> = by_id.into_values().collect();
        list.sort_by(|a, b| {
            let a_pin = u8::from(a.pinned);
            let b_pin = u8::from(b.pinned);
            let a_active = u8::from(a.active_native_count > 0 || a.run_state.as_deref() == Some("RUN_STATE_RUNNING"));
            let b_active = u8::from(b.active_native_count > 0 || b.run_state.as_deref() == Some("RUN_STATE_RUNNING"));
            b_pin
                .cmp(&a_pin)
                .then_with(|| b_active.cmp(&a_active))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.title.cmp(&b.title))
        });
        list
    }

    /// Lists all observed native subagents (live + archived + cleared stubs) for `HistorySheet` Native tab.
    /// Conversations explicitly hidden in `history_visibility.json` are skipped without reading sidecars.
    pub fn list_native_history(
        &self,
        boards: &[BoardListEntry],
        query: Option<&str>,
    ) -> Vec<HistorySessionMeta> {
        self.ensure_authoritative_titles_seeded();
        let q_lower = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());

        // Map conv_id -> (board_id, board_title, bound_title)
        let mut board_by_conv: HashMap<String, (String, String, Option<String>)> = HashMap::new();
        for b in boards {
            if let Some(ref cid) = b.bound_conversation_id {
                board_by_conv.insert(
                    cid.clone(),
                    (b.board_id.clone(), b.title.clone(), b.bound_conversation_title.clone()),
                );
            }
        }

        let (hidden_convs, hidden_nodes) = self.with_history_visibility(|vis| {
            (vis.hidden_conversations.clone(), vis.hidden_nodes.clone())
        });

        // Ensure visible conversations present in native/*.state.json or *.events.jsonl are loaded.
        // Hidden conversations are intentionally skipped so cleared history incurs zero disk scan cost.
        let mut candidate_cids: HashSet<String> = HashSet::new();
        if let Ok(read) = fs::read_dir(self.native_dir()) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(cid) = name.strip_suffix(".state.json") {
                    if !hidden_convs.contains_key(cid) {
                        candidate_cids.insert(cid.to_string());
                    }
                } else if let Some(cid) = name.strip_suffix(".events.jsonl") {
                    if !hidden_convs.contains_key(cid) {
                        candidate_cids.insert(cid.to_string());
                    }
                }
            }
        }
        for cid in board_by_conv.keys() {
            if !hidden_convs.contains_key(cid) {
                candidate_cids.insert(cid.clone());
            }
        }
        for cid in &candidate_cids {
            let target_bid = board_by_conv
                .get(cid)
                .map(|(bid, _, _)| bid.as_str())
                .unwrap_or(cid.as_str());
            let _ = self.sync_conversation(cid, target_bid, None);
        }

        let mut out = Vec::new();

        // Emit lightweight stubs for cleared conversation groups (no sidecar reads).
        if q_lower.is_none() {
            for (cid, rec) in &hidden_convs {
                let live_cs = self.conversation_state(cid);
                let conv_state = match live_cs {
                    BoundConversationState::Archived | BoundConversationState::Deleted => {
                        Some(live_cs)
                    }
                    BoundConversationState::Live => None,
                    BoundConversationState::Unknown => rec.conversation_state,
                };
                let title = self
                    .authoritative_titles
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(cid)
                    .cloned()
                    .filter(|t| !t.trim().is_empty())
                    .map(|t| util::truncate_chars(t.trim(), 48))
                    .unwrap_or_else(|| rec.title.clone());
                out.push(HistorySessionMeta {
                    session_id: cid.clone(),
                    file_path: format!("native-group://{cid}"),
                    title,
                    cwd: rec.cwd.clone(),
                    model: None,
                    brand: ProviderBrand::Other,
                    message_count: rec.item_count,
                    preview: String::new(),
                    created_at: rec.hidden_at,
                    updated_at: rec.latest_updated_at.max(rec.hidden_at),
                    file_size: 0,
                    live_status: None,
                    live_activity_kind: None,
                    terminal_status: None,
                    last_error: None,
                    board_only: Some(true),
                    board_id: None,
                    board_title: None,
                    node_id: None,
                    engine: Some(NodeEngine::AgyNative),
                    archived: Some(false),
                    subagent_type: None,
                    conversation_id: Some(cid.clone()),
                    conversation_title: None,
                    conversation_state: conv_state,
                    history_hidden: Some(true),
                });
            }
        }

        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        for (cid, state) in guard.iter() {
            if hidden_convs.contains_key(cid) {
                continue;
            }
            let (bid, btitle, bound_title) = match board_by_conv.get(cid) {
                Some((id, t, bt)) => (Some(id.clone()), Some(t.clone()), bt.clone()),
                None => (None, None, None),
            };
            let hint_title = self.resolve_conv_title(
                cid,
                btitle.as_deref(),
                bound_title.as_deref(),
                &state.workspace_cwd,
            );
            let conv_hidden_nodes = hidden_nodes.get(cid);
            let handles = state.ensure_unique_handles();
            for entry in &state.entries {
                let is_history_hidden = conv_hidden_nodes.is_some_and(|set| {
                    set.contains(&entry.node_id)
                        || entry
                            .child_conv_id
                            .as_deref()
                            .is_some_and(|child| set.contains(child))
                });
                let archived = entry.is_dismissed(&state.dismissed_keys);
                let handle = handles
                    .get(&entry.node_id)
                    .cloned()
                    .unwrap_or_else(|| "subagent".to_string());
                let summary = state.build_summary(entry, handle, bid.as_deref().unwrap_or(cid));
                let preview = summary
                    .conclusion_preview
                    .clone()
                    .or_else(|| summary.last_error.clone())
                    .unwrap_or_else(|| summary.task_brief.clone());

                if let Some(ref q) = q_lower {
                    if is_history_hidden {
                        continue;
                    }
                    let hit = summary.title.to_ascii_lowercase().contains(q)
                        || preview.to_ascii_lowercase().contains(q)
                        || entry.subagent_type.to_ascii_lowercase().contains(q)
                        || hint_title
                            .as_deref()
                            .is_some_and(|t| t.to_ascii_lowercase().contains(q))
                        || summary
                            .model
                            .as_deref()
                            .is_some_and(|m| m.to_ascii_lowercase().contains(q));
                    if !hit {
                        continue;
                    }
                }

                let display_updated_at = if archived || entry.status.is_settled() {
                    entry.finished_at.unwrap_or(entry.updated_at)
                } else {
                    entry.updated_at
                };
                out.push(HistorySessionMeta {
                    session_id: entry
                        .child_conv_id
                        .clone()
                        .unwrap_or_else(|| entry.node_id.clone()),
                    file_path: format!("native://{cid}/{}", entry.node_id),
                    title: summary.title,
                    cwd: state.workspace_cwd.clone(),
                    model: summary.model,
                    brand: summary.brand,
                    message_count: entry.child_state.items.len().max(1),
                    preview,
                    created_at: entry.created_at,
                    updated_at: display_updated_at,
                    file_size: 0,
                    live_status: Some(entry.status),
                    live_activity_kind: Some(summary.activity.kind),
                    terminal_status: matches!(entry.status, NodeStatus::Error | NodeStatus::Aborted)
                        .then_some(entry.status),
                    last_error: entry.last_error.clone(),
                    board_only: Some(true),
                    board_id: bid.clone(),
                    board_title: btitle.clone(),
                    node_id: Some(entry.node_id.clone()),
                    engine: Some(NodeEngine::AgyNative),
                    archived: Some(archived),
                    subagent_type: Some(entry.subagent_type.clone()),
                    conversation_id: Some(cid.clone()),
                    conversation_title: hint_title.clone(),
                    conversation_state: {
                        let cs = self.conversation_state(cid);
                        matches!(
                            cs,
                            BoundConversationState::Archived | BoundConversationState::Deleted
                        )
                        .then_some(cs)
                    },
                    history_hidden: is_history_hidden.then_some(true),
                });
            }
        }
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        out
    }

    /// Adaptive zero-idle-overhead watcher that syncs bound boards (`250ms` when active,
    /// `1500ms` when quiet), tracks `live_conversations.json`, and periodically refreshes
    /// authoritative AGY conversations every ~6s while a panel poller is connected.
    pub fn spawn_watcher(
        self: &Arc<Self>,
        board: Arc<BoardManager>,
        event_hub: Arc<EventHub>,
        _active_hint: Arc<RwLock<Option<String>>>,
        mut stop_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut last_sig: (u128, u128, usize, u128) = (0, 0, 0, 0);
            let mut last_conv_refresh: Option<Instant> = None;
            let mut last_emitted_convs: Vec<AgyConversationSummary> = Vec::new();
            let mut last_emitted_sync: Option<AgySyncStatus> = None;
            let mut last_emitted_states: Vec<(String, BoundConversationState, bool)> = Vec::new();
            let mut fast_until: Option<Instant> = None;
            loop {
                let is_fast = fast_until.is_some_and(|t| Instant::now() < t);
                let sleep_dur = if is_fast {
                    WATCHER_FAST_INTERVAL
                } else {
                    WATCHER_IDLE_INTERVAL
                };
                tokio::select! {
                    biased;
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(sleep_dur) => {}
                }

                if !event_hub.has_live_panel_poller() {
                    continue;
                }

                let cur_sig = native_dir_signature(&this.native_dir(), &this.live_cache_path());
                let dir_changed = cur_sig != last_sig;
                if dir_changed {
                    last_sig = cur_sig;
                    fast_until = Some(Instant::now() + Duration::from_secs(WATCHER_FAST_BOOST_SECS));
                }
                let periodic_refresh_due =
                    last_conv_refresh.is_none_or(|t| t.elapsed() >= Duration::from_secs(6));

                let board_entries = board.list_boards();
                let targets: Vec<(String, String, String)> = board_entries
                    .iter()
                    .filter(|b| !b.pending && b.bound_conversation_id.is_some())
                    .filter_map(|b| {
                        b.bound_conversation_id
                            .clone()
                            .map(|cid| (cid, b.board_id.clone(), b.workspace_cwd.clone()))
                    })
                    .collect();

                let mut any_board_changed = false;
                let mut any_active = false;
                if !targets.is_empty() {
                    let mgr = Arc::clone(&this);
                    let (deltas, active_found) = tokio::task::spawn_blocking(move || {
                        let mut out = Vec::new();
                        let mut active = false;
                        for (cid, bid, cwd) in targets {
                            let d = mgr.sync_conversation(&cid, &bid, Some(&cwd));
                            if mgr.has_active_native(&cid) {
                                active = true;
                            }
                            if !d.upserts.is_empty() || !d.detail_changed.is_empty() || d.board_changed {
                                out.push(d);
                            }
                        }
                        (out, active)
                    })
                    .await
                    .unwrap_or_default();

                    any_active = active_found;
                    for d in deltas {
                        if d.board_changed {
                            any_board_changed = true;
                        }
                        for (bid, node) in d.upserts {
                            event_hub.publish(BoardEvent::NodeUpsert { board_id: bid, node });
                        }
                        for (bid, node_id, item, revision) in d.detail_changed {
                            event_hub.publish(BoardEvent::ItemUpsert {
                                board_id: bid,
                                node_id,
                                item,
                                revision,
                            });
                        }
                    }
                }

                if any_active {
                    fast_until = Some(Instant::now() + Duration::from_secs(WATCHER_FAST_BOOST_SECS));
                }

                if any_board_changed || dir_changed || periodic_refresh_due {
                    last_conv_refresh = Some(Instant::now());
                    let build_boards = |b_mgr: &BoardManager, n_mgr: &NativeManager| {
                        let mut list = b_mgr.list_boards();
                        for entry in &mut list {
                            if let Some(ref cid) = entry.bound_conversation_id {
                                let (native_nodes, _) =
                                    n_mgr.visible_nodes_for_conversation(cid, &entry.board_id);
                                let conv_state = n_mgr.conversation_state(cid);
                                entry.bound_conversation_state = conv_state;
                                entry.bound_conversation_stale = matches!(
                                    conv_state,
                                    BoundConversationState::Archived | BoundConversationState::Deleted
                                ) || n_mgr.is_conversation_stale(cid);
                                merge_native_into_board_entry(entry, &native_nodes);
                            } else {
                                entry.bound_conversation_state = BoundConversationState::Unknown;
                                entry.bound_conversation_stale = false;
                            }
                        }
                        list.sort_by(|a, b| {
                            b.updated_at
                                .cmp(&a.updated_at)
                                .then_with(|| a.board_id.cmp(&b.board_id))
                        });
                        list
                    };

                    let boards = build_boards(&board, &this);
                    let conversations = this.discover_agy_conversations(&boards).await;
                    let sync_status = this.last_sync_status();
                    let titles_updated = this.backfill_board_titles(&board, &conversations);
                    let lifecycle_changed = reconcile_board_lifecycles(&board, &this);

                    let refreshed = build_boards(&board, &this);
                    let cur_states: Vec<(String, BoundConversationState, bool)> = refreshed
                        .iter()
                        .map(|b| (b.board_id.clone(), b.bound_conversation_state, b.archived))
                        .collect();
                    let state_changed = cur_states != last_emitted_states;

                    if any_board_changed || titles_updated || lifecycle_changed || state_changed {
                        last_emitted_states = cur_states;
                        event_hub.publish(BoardEvent::BoardsUpdated {
                            boards: refreshed,
                            active_board_id: None,
                            active_board_title: None,
                        });
                    }
                    if conversations != last_emitted_convs
                        || last_emitted_sync.as_ref() != Some(&sync_status)
                    {
                        last_emitted_convs = conversations.clone();
                        last_emitted_sync = Some(sync_status.clone());
                        event_hub.publish(BoardEvent::AgyConversationsUpdated {
                            conversations,
                            sync_status: Some(sync_status),
                        });
                    }
                    last_sig = native_dir_signature(&this.native_dir(), &this.live_cache_path());
                }
            }
        })
    }
}

const DELETED_BOARD_GRACE_MS: i64 = 30_000;

/// Synchronizes board archive/delete lifecycle states against the authoritative
/// AGY conversation snapshot (strict fail-open when unavailable):
/// - `AgyArchived` + `Live` => auto-restore board
/// - `AgyArchived` + `Deleted` => upgrade reason to `AgyDeleted` (or delete if empty & past grace)
/// - unarchived + `Archived` => soft-archive if no active Pi nodes remain
/// - unarchived + `Deleted` => delete if no Pi nodes exist & past grace; else soft-archive if no active Pi nodes remain
/// Never interrupts active Pi subagents, never deletes freshly-bound boards, and never touches `Manual` archived boards.
pub fn reconcile_board_lifecycles(board: &BoardManager, native: &NativeManager) -> bool {
    reconcile_board_lifecycles_at(board, native, util::now_ms())
}

fn reconcile_board_lifecycles_at(board: &BoardManager, native: &NativeManager, now_ms: i64) -> bool {
    if !native.has_authoritative_snapshot() {
        return false;
    }
    let boards = board.list_boards();
    let mut changed = false;
    for entry in boards {
        if entry.pending {
            continue;
        }
        let Some(ref conv_id) = entry.bound_conversation_id else {
            continue;
        };
        let state = native.conversation_state(conv_id);
        let has_pi_nodes = entry.node_count > 0;
        let has_active_pi = entry
            .nodes
            .iter()
            .any(|n| n.engine == NodeEngine::Pi && n.status.is_active());
        let past_delete_grace = now_ms.saturating_sub(entry.updated_at) >= DELETED_BOARD_GRACE_MS;

        if entry.archived {
            if entry.archive_reason == Some(BoardArchiveReason::AgyArchived) {
                match state {
                    BoundConversationState::Live => {
                        if board.restore_board(&entry.board_id, false).is_ok() {
                            changed = true;
                        }
                    }
                    BoundConversationState::Deleted => {
                        if !has_pi_nodes && past_delete_grace {
                            native.clear_board_summary_cache(conv_id);
                            if board.delete_board(&entry.board_id).is_ok() {
                                changed = true;
                            }
                        } else if board
                            .update_archive_reason(&entry.board_id, BoardArchiveReason::AgyDeleted)
                        {
                            changed = true;
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }

        match state {
            BoundConversationState::Archived => {
                if !has_active_pi
                    && board
                        .archive_board(&entry.board_id, BoardArchiveReason::AgyArchived)
                        .is_ok()
                {
                    changed = true;
                }
            }
            BoundConversationState::Deleted => {
                if !has_pi_nodes && !has_active_pi {
                    if past_delete_grace {
                        native.clear_board_summary_cache(conv_id);
                        if board.delete_board(&entry.board_id).is_ok() {
                            changed = true;
                        }
                    }
                } else if !has_active_pi
                    && past_delete_grace
                    && board
                        .archive_board(&entry.board_id, BoardArchiveReason::AgyDeleted)
                        .is_ok()
                {
                    changed = true;
                }
            }
            BoundConversationState::Live | BoundConversationState::Unknown => {}
        }
    }
    changed
}

/// Canonical cross-view ordering: Pi nodes always come first, Native AGY nodes always below.
/// Within each engine group: active first, then most recently updated, then handle/display order.
pub fn sort_summaries_pi_first(nodes: &mut [AgentNodeSummary]) {
    nodes.sort_by(|a, b| {
        let a_eng = u8::from(a.engine == NodeEngine::AgyNative);
        let b_eng = u8::from(b.engine == NodeEngine::AgyNative);
        let a_act = u8::from(a.status.is_active());
        let b_act = u8::from(b.status.is_active());
        a_eng
            .cmp(&b_eng)
            .then_with(|| b_act.cmp(&a_act))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.handle.cmp(&b.handle))
    });
}

/// Enriches a `BoardListEntry` with visible native projected nodes.
pub fn merge_native_into_board_entry(
    entry: &mut crate::domain::BoardListEntry,
    native_nodes: &[AgentNodeSummary],
) {
    if native_nodes.is_empty() {
        return;
    }
    entry.node_count += native_nodes.len();
    entry.running_count += native_nodes.iter().filter(|n| n.status.is_active()).count();
    for n in native_nodes {
        entry.updated_at = entry.updated_at.max(n.updated_at);
        entry.nodes.push(crate::domain::BoardNodePreview {
            node_id: n.node_id.clone(),
            handle: n.handle.clone(),
            parent: n.parent.clone(),
            brand: n.brand,
            model: n.model.clone(),
            thinking: n.thinking,
            mode: n.mode,
            status: n.status,
            activity_kind: n.activity.kind.clone(),
            activity_summary: util::truncate_chars(n.activity.summary.trim(), 80),
            started_at: n.started_at,
            finished_at: n.finished_at,
            context_pct: n.context_pct,
            decode_tps: n.decode_tps,
            updated_at: n.updated_at,
            engine: NodeEngine::AgyNative,
            subagent_type: n.native_meta.as_ref().map(|m| m.subagent_type.clone()),
            display_name: Some(
                n.native_meta
                    .as_ref()
                    .and_then(|m| m.role_label.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| n.title.clone()),
            ),
        });
    }
    entry.nodes.sort_by(|a, b| {
        let a_eng = u8::from(a.engine == NodeEngine::AgyNative);
        let b_eng = u8::from(b.engine == NodeEngine::AgyNative);
        let a_act = u8::from(a.status.is_active());
        let b_act = u8::from(b.status.is_active());
        a_eng
            .cmp(&b_eng)
            .then_with(|| b_act.cmp(&a_act))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.handle.cmp(&b.handle))
    });
}

fn apply_hook_event(state: &mut ConversationNativeState, ev: &Value) {
    let ts = ev.get("ts").and_then(Value::as_i64).unwrap_or_else(util::now_ms);
    let event = ev.get("event").and_then(Value::as_str).unwrap_or("");
    if let Some(tp) = ev
        .get("transcriptPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if state.transcript_path.as_deref() != Some(tp) {
            state.transcript_path = Some(tp.to_string());
            state.state_dirty = true;
        }
    }
    if state.workspace_cwd.is_empty() {
        if let Some(ws) = ev
            .get("workspace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            state.workspace_cwd = ws.to_string();
        }
    }

    let tool_name = ev.get("toolName").and_then(Value::as_str).unwrap_or("");
    let tool_call_id = ev
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let step_idx = ev.get("stepIdx").and_then(Value::as_u64);
    let args = ev.get("args");
    let error = ev
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    match (event, tool_name) {
        ("pre_tool_use", "invoke_subagent") => {
            let node_id = match tool_call_id {
                Some(ref id) => format!("{NATIVE_NODE_PREFIX}{id}"),
                None => {
                    let base = step_idx.unwrap_or(ts.max(0) as u64);
                    let seq = state.entries.iter().filter(|e| e.step_idx == step_idx).count();
                    format!("{NATIVE_NODE_PREFIX}step:{base}:{seq}")
                }
            };
            if let Some(existing) = state.entries.iter_mut().find(|e| e.node_id == node_id) {
                existing.updated_at = ts.max(existing.updated_at);
                return;
            }
            let subagent_type = args
                .and_then(|a| a.get("TypeName"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("subagent")
                .to_string();
            let role_label = args
                .and_then(|a| a.get("Role"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let model = normalize_native_model(args.and_then(|a| a.get("Model")).and_then(Value::as_str));
            let workspace_mode = args
                .and_then(|a| a.get("Workspace"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let prompt = args
                .and_then(|a| a.get("Prompt"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            state.entries.push(NativeEntry {
                node_id,
                hook_tool_call_id: tool_call_id,
                step_idx,
                subagent_type,
                role_label,
                model,
                cached_model: None,
                workspace_mode,
                prompt,
                child_conv_id: None,
                status: NodeStatus::Spawning,
                created_at: ts,
                started_at: Some(ts),
                finished_at: None,
                updated_at: ts,
                last_error: None,
                conclusion_preview: None,
                last_activity: None,
                last_sent_ts: ts,
                last_reply_ts: 0,
                killed: false,
                child_state: ChildTranscriptState::default(),
                child_data_source: "hooks_only".to_string(),
                child_degraded_reason: None,
                last_summary: None,
                last_detail_rev: 0,
            });
        }
        ("post_tool_use", "invoke_subagent") => {
            let entry_opt = state.entries.iter_mut().find(|e| {
                (tool_call_id.is_some() && e.hook_tool_call_id == tool_call_id)
                    || (tool_call_id.is_none() && step_idx.is_some() && e.step_idx == step_idx)
            });
            if let Some(entry) = entry_opt {
                entry.updated_at = ts.max(entry.updated_at);
                if let Some(err) = error {
                    entry.status = NodeStatus::Error;
                    entry.last_error = Some(err.clone());
                    entry.finished_at = Some(ts);
                    entry.last_activity = Some(LiveActivity::new("error", util::truncate_chars(&err, 96), ts));
                } else if entry.status == NodeStatus::Spawning {
                    entry.status = NodeStatus::Running;
                    entry.last_activity = None;
                }
            }
        }
        ("pre_tool_use", "send_message") => {
            if let Some(recipient) = args
                .and_then(|a| a.get("Recipient"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
            {
                if let Some(entry) = state
                    .entries
                    .iter_mut()
                    .find(|e| e.child_conv_id.as_deref() == Some(recipient.as_str()))
                {
                    if !entry.killed {
                        entry.status = NodeStatus::Running;
                        entry.started_at = Some(ts);
                        entry.finished_at = None;
                        entry.last_sent_ts = entry.last_sent_ts.max(ts);
                        entry.updated_at = ts.max(entry.updated_at);
                        entry.last_activity = Some(LiveActivity::new("thinking", "Resumed via send_message…", ts));
                    }
                }
            }
        }
        ("pre_tool_use", "manage_subagents") | ("post_tool_use", "manage_subagents") => {
            let action = args
                .and_then(|a| a.get("Action"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            if action == "kill_all" {
                for entry in &mut state.entries {
                    if entry.status.is_active() {
                        entry.killed = true;
                        entry.status = NodeStatus::Aborted;
                        entry.finished_at = Some(ts);
                        entry.updated_at = ts.max(entry.updated_at);
                        entry.last_activity = Some(LiveActivity::settled("Stopped via manage_subagents", ts));
                    }
                }
            } else if action == "kill" {
                let ids: HashSet<String> = args
                    .and_then(|a| a.get("ConversationIds"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .collect()
                    })
                    .unwrap_or_default();
                for entry in &mut state.entries {
                    if let Some(ref cid) = entry.child_conv_id {
                        if ids.contains(cid) {
                            entry.killed = true;
                            entry.status = NodeStatus::Aborted;
                            entry.finished_at = Some(ts);
                            entry.updated_at = ts.max(entry.updated_at);
                            entry.last_activity = Some(LiveActivity::settled("Stopped via manage_subagents", ts));
                        }
                    }
                }
            }
        }
        ("stop", _) => {
            state.last_parent_stop_ts = state.last_parent_stop_ts.max(ts);
            for entry in &mut state.entries {
                if entry.killed || !entry.status.is_active() {
                    continue;
                }
                if entry.child_state.last_planner_done_no_tools
                    && entry.child_state.last_event_ts >= entry.last_sent_ts
                {
                    entry.status = NodeStatus::Idle;
                    entry.finished_at = Some(entry.child_state.last_event_ts.max(ts));
                    entry.updated_at = entry.updated_at.max(ts);
                } else if entry.child_data_source != "child_transcript" && ts >= entry.last_sent_ts {
                    entry.status = NodeStatus::Idle;
                    entry.finished_at = Some(ts);
                    entry.updated_at = entry.updated_at.max(ts);
                } else if entry.child_data_source == "child_transcript"
                    && ts.saturating_sub(entry.child_state.last_event_ts.max(entry.updated_at))
                        >= PARENT_IDLE_CHILD_GRACE_MS
                {
                    let done_ts = entry.child_state.last_event_ts.max(entry.updated_at);
                    entry.status = NodeStatus::Idle;
                    entry.finished_at = Some(done_ts);
                }
            }
        }
        _ => {}
    }
}

fn reconcile_parent_transcript(state: &mut ConversationNativeState) {
    // 1. Bind discovered invokes to existing hook entries (by prompt, step_idx, role/type) or backfill.
    let invokes = state.parent_transcript.invokes.clone();
    for (inv_idx, inv) in invokes.into_iter().enumerate() {
        if state.consumed_invokes.contains(&inv_idx) {
            continue;
        }
        if let Some(ref cid) = inv.child_conv_id {
            if let Some(existing) = state
                .entries
                .iter_mut()
                .find(|e| e.child_conv_id.as_deref() == Some(cid.as_str()))
            {
                if existing.role_label.is_none() {
                    existing.role_label = inv.role.clone();
                }
                if existing.prompt.is_none() {
                    existing.prompt = inv.prompt.clone();
                }
                if let Some(err) = inv.failed_error {
                    existing.status = NodeStatus::Error;
                    existing.last_error = Some(err);
                    existing.finished_at.get_or_insert(inv.ts);
                }
                state.consumed_invokes.insert(inv_idx);
                continue;
            }
        }

        let is_eligible = |e: &NativeEntry| {
            e.child_conv_id.is_none()
                && !e.killed
                && e.status != NodeStatus::Error
                && e.status != NodeStatus::Aborted
        };
        let prompt_matches = |e: &NativeEntry| match (e.prompt.as_deref(), inv.prompt.as_deref()) {
            (Some(a), Some(b)) => {
                let pa = a.trim().chars().take(64).collect::<String>();
                let pb = b.trim().chars().take(64).collect::<String>();
                !pa.is_empty() && pa == pb
            }
            _ => false,
        };
        let type_matches = |e: &NativeEntry| {
            inv.subagent_type.is_none()
                || e.subagent_type
                    .eq_ignore_ascii_case(inv.subagent_type.as_deref().unwrap_or(""))
        };

        let match_idx = state
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| is_eligible(e))
            .find(|(_, e)| prompt_matches(e) && type_matches(e))
            .or_else(|| {
                state
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| is_eligible(e))
                    .find(|(_, e)| {
                        inv.step_index > 0
                            && e.step_idx == Some(inv.step_index)
                            && (inv.role.is_none() || e.role_label == inv.role)
                            && type_matches(e)
                    })
            })
            .or_else(|| {
                state
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| is_eligible(e))
                    .find(|(_, e)| {
                        inv.role.is_some()
                            && e.role_label == inv.role
                            && type_matches(e)
                    })
            })
            .or_else(|| {
                state
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| is_eligible(e))
                    .find(|(_, e)| type_matches(e) && (e.created_at - inv.ts).abs() <= 120_000)
            })
            .map(|(idx, _)| idx);

        if let Some(idx) = match_idx {
            let entry = &mut state.entries[idx];
            if let Some(cid) = inv.child_conv_id.clone() {
                entry.child_conv_id = Some(cid.clone());
                entry.last_sent_ts = inv.ts;
                state.parent_transcript.register_known_child(&cid);
                if entry.status == NodeStatus::Spawning {
                    entry.status = NodeStatus::Running;
                }
                state.consumed_invokes.insert(inv_idx);
            }
            if let Some(err) = inv.failed_error {
                entry.status = NodeStatus::Error;
                entry.last_error = Some(err);
                entry.finished_at.get_or_insert(inv.ts);
                state.consumed_invokes.insert(inv_idx);
            }
            continue;
        }

        // Backfill historical invocation discovered purely from parent transcript.
        if let Some(cid) = inv.child_conv_id {
            let node_id = format!("{NATIVE_NODE_PREFIX}conv:{cid}");
            if state.entries.iter().any(|e| e.node_id == node_id) {
                continue;
            }
            state.parent_transcript.register_known_child(&cid);
            let status = if inv.failed_error.is_some() {
                NodeStatus::Error
            } else {
                NodeStatus::Running
            };
            state.entries.push(NativeEntry {
                node_id,
                hook_tool_call_id: None,
                step_idx: Some(inv.step_index),
                subagent_type: inv.subagent_type.unwrap_or_else(|| "subagent".to_string()),
                role_label: inv.role,
                model: inv.model,
                cached_model: None,
                workspace_mode: inv.workspace,
                prompt: inv.prompt,
                child_conv_id: Some(cid),
                status,
                created_at: inv.ts,
                started_at: Some(inv.ts),
                finished_at: inv.failed_error.as_ref().map(|_| inv.ts),
                updated_at: inv.ts,
                last_error: inv.failed_error,
                conclusion_preview: None,
                last_activity: None,
                last_sent_ts: inv.ts,
                last_reply_ts: 0,
                killed: false,
                child_state: ChildTranscriptState::default(),
                child_data_source: "parent_only".to_string(),
                child_degraded_reason: None,
                last_summary: None,
                last_detail_rev: 0,
            });
        }
    }

    // 2. Apply send_message timestamps from parent transcript.
    for msg in &state.parent_transcript.send_messages {
        if let Some(entry) = state
            .entries
            .iter_mut()
            .find(|e| e.child_conv_id.as_deref() == Some(msg.recipient.as_str()))
        {
            if msg.ts > entry.last_sent_ts && !entry.killed {
                entry.last_sent_ts = msg.ts;
                if msg.ts > entry.last_reply_ts {
                    entry.status = NodeStatus::Running;
                    entry.started_at = Some(msg.ts);
                    entry.finished_at = None;
                }
            }
        }
    }

    // 3. Apply manage_subagents kill events from parent transcript.
    for kill in &state.parent_transcript.kills {
        for entry in &mut state.entries {
            let matches = kill.action == "kill_all"
                || entry
                    .child_conv_id
                    .as_deref()
                    .is_some_and(|cid| kill.ids.iter().any(|k| k == cid));
            if matches && (kill.ts >= entry.created_at || kill.ts >= entry.last_sent_ts) {
                entry.killed = true;
                entry.status = NodeStatus::Aborted;
                entry.finished_at.get_or_insert(kill.ts);
                entry.updated_at = entry.updated_at.max(kill.ts);
                entry.last_activity = Some(LiveActivity::settled("Stopped via manage_subagents", kill.ts));
            }
        }
    }

    // 4. Apply completion replies from parent transcript.
    for reply in &state.parent_transcript.replies {
        if let Some(entry) = state
            .entries
            .iter_mut()
            .find(|e| e.child_conv_id.as_deref() == Some(reply.child_conv_id.as_str()))
        {
            if reply.ts >= entry.last_reply_ts {
                entry.last_reply_ts = reply.ts;
                if !reply.preview.is_empty()
                    && (entry.conclusion_preview.is_none()
                        || entry.child_data_source != "child_transcript")
                {
                    entry.conclusion_preview = Some(reply.preview.clone());
                }
                if !entry.killed && reply.ts >= entry.last_sent_ts && entry.status.is_active() {
                    entry.status = NodeStatus::Idle;
                    entry.finished_at = Some(reply.ts);
                    entry.updated_at = entry.updated_at.max(reply.ts);
                    if !reply.preview.is_empty() {
                        entry.last_activity = Some(LiveActivity::settled(
                            util::truncate_chars(&reply.preview, 96),
                            reply.ts,
                        ));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook::process_hook_payload_with_data_dir;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pi-slice-native-{tag}-{}", util::uuid_v7()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn lifecycle_binding_keeps_stable_node_id_and_supports_hide_restore() {
        let dir = temp_dir("lifecycle");
        let parent_id = "11111111-1111-1111-1111-111111111111";
        let child_id = "22222222-2222-2222-2222-222222222222";
        let brain = dir.join("brain");
        let parent_tp = brain.join(parent_id).join(".system_generated/logs/transcript.jsonl");
        let child_tp = brain.join(child_id).join(".system_generated/logs/transcript.jsonl");
        fs::create_dir_all(parent_tp.parent().unwrap()).unwrap();
        fs::create_dir_all(child_tp.parent().unwrap()).unwrap();

        let pre = json!({
            "hookEventName": "PreToolUse",
            "conversationId": parent_id,
            "cwd": "/repo/app",
            "transcriptPath": parent_tp.to_string_lossy(),
            "stepIdx": 5,
            "toolCall": {
                "id": "call-abc",
                "name": "invoke_subagent",
                "args": {
                    "TypeName": "research",
                    "Role": "Codebase Researcher",
                    "Prompt": "Find auth bug"
                }
            }
        })
        .to_string();
        process_hook_payload_with_data_dir(&pre, Some(&dir));

        let mgr = NativeManager::open(dir.clone());
        let d1 = mgr.sync_board(parent_id, Some("/repo/app"));
        assert_eq!(d1.upserts.len(), 1);
        let original_id = d1.upserts[0].1.node_id.clone();
        assert_eq!(original_id, "agy-native:call-abc");
        assert_eq!(d1.upserts[0].1.status, NodeStatus::Spawning);
        assert_eq!(d1.upserts[0].1.engine, NodeEngine::AgyNative);

        fs::write(
            &parent_tp,
            format!(
                "{}\n{}\n",
                json!({
                    "step_index": 5,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "created_at": "2026-12-30T12:00:00Z",
                    "tool_calls": [{ "name": "invoke_subagent", "args": { "TypeName": "research", "Role": "Codebase Researcher" } }]
                }),
                json!({
                    "step_index": 6,
                    "type": "GENERIC",
                    "status": "DONE",
                    "created_at": "2026-12-30T12:00:01Z",
                    "content": format!("Subagent launched conversationId: {child_id}")
                })
            ),
        )
        .unwrap();

        fs::write(
            &child_tp,
            format!(
                "{}\n{}\n",
                json!({
                    "step_index": 0,
                    "type": "USER_INPUT",
                    "status": "DONE",
                    "created_at": "2026-12-30T12:00:01Z",
                    "content": "<USER_REQUEST>\nFind auth bug\n</USER_REQUEST>"
                }),
                json!({
                    "step_index": 1,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "model": "gemini-helium-xhigh",
                    "created_at": "2026-12-30T12:00:03Z",
                    "content": "Auth bug is in refresh.rs:42"
                })
            ),
        )
        .unwrap();

        let _ = mgr.sync_board(parent_id, Some("/repo/app"));
        let (vis, hidden) = mgr.visible_nodes_for_board(parent_id);
        assert_eq!(vis.len(), 1);
        assert_eq!(hidden, 0);
        assert_eq!(vis[0].node_id, original_id);
        assert_eq!(vis[0].status, NodeStatus::Hibernated);
        assert_eq!(vis[0].native_meta.as_ref().unwrap().data_source, "child_transcript");
        assert_eq!(
            vis[0].native_meta.as_ref().unwrap().child_conversation_id.as_deref(),
            Some(child_id)
        );

        let (_, detail) = mgr.load_detail(Some(parent_id), &original_id).unwrap();
        assert_eq!(detail.items.len(), 2);

        // Hide settled -> persists across fresh NativeManager open -> restore clears it.
        assert_eq!(mgr.hide_settled(parent_id), 1);
        let (vis2, hidden2) = mgr.visible_nodes_for_board(parent_id);
        assert_eq!(vis2.len(), 0);
        assert_eq!(hidden2, 1);

        let mgr_reloaded = NativeManager::open(dir.clone());
        let _ = mgr_reloaded.sync_board(parent_id, Some("/repo/app"));
        assert_eq!(mgr_reloaded.visible_nodes_for_board(parent_id).1, 1);

        assert_eq!(mgr_reloaded.restore_hidden(parent_id), 1);
        assert_eq!(mgr_reloaded.visible_nodes_for_board(parent_id).0.len(), 1);
        assert_eq!(mgr_reloaded.visible_nodes_for_board(parent_id).1, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manage_subagents_kill_marks_active_node_aborted() {
        let dir = temp_dir("kill");
        let parent_id = "11111111-1111-1111-1111-111111111111";
        let pre = json!({
            "hookEventName": "PreToolUse",
            "conversationId": parent_id,
            "cwd": "/repo",
            "stepIdx": 1,
            "toolCall": {
                "id": "call-k1",
                "name": "invoke_subagent",
                "args": { "TypeName": "browser", "Role": "Web Tester", "Prompt": "Open page" }
            }
        })
        .to_string();
        let kill = json!({
            "hookEventName": "PreToolUse",
            "conversationId": parent_id,
            "cwd": "/repo",
            "stepIdx": 2,
            "toolCall": {
                "id": "call-k2",
                "name": "manage_subagents",
                "args": { "Action": "kill_all" }
            }
        })
        .to_string();
        process_hook_payload_with_data_dir(&pre, Some(&dir));
        process_hook_payload_with_data_dir(&kill, Some(&dir));

        let mgr = NativeManager::open(dir.clone());
        let _ = mgr.sync_board(parent_id, Some("/repo"));
        let (vis, _) = mgr.visible_nodes_for_board(parent_id);
        assert_eq!(vis.len(), 1);
        assert_eq!(vis[0].status, NodeStatus::Aborted);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unbound_failed_invoke_does_not_poison_siblings_and_parent_loss_stays_consistent() {
        let dir = temp_dir("regressions");
        let parent_id = "11111111-1111-1111-1111-111111111111";
        let child_id = "22222222-2222-2222-2222-222222222222";
        let brain = dir.join("brain");
        let parent_tp = brain.join(parent_id).join(".system_generated/logs/transcript.jsonl");
        let child_tp = brain.join(child_id).join(".system_generated/logs/transcript.jsonl");
        fs::create_dir_all(parent_tp.parent().unwrap()).unwrap();
        fs::create_dir_all(child_tp.parent().unwrap()).unwrap();

        for (id, role, prompt) in [
            ("call-a", "Worker A", "Task alpha"),
            ("call-b", "Worker B", "Task beta"),
        ] {
            let pre = json!({
                "hookEventName": "PreToolUse",
                "conversationId": parent_id,
                "cwd": "/repo",
                "transcriptPath": parent_tp.to_string_lossy(),
                "stepIdx": 10,
                "toolCall": {
                    "id": id,
                    "name": "invoke_subagent",
                    "args": { "TypeName": "research", "Role": role, "Prompt": prompt }
                }
            })
            .to_string();
            process_hook_payload_with_data_dir(&pre, Some(&dir));
        }

        fs::write(
            &parent_tp,
            format!(
                "{}\n{}\n{}\n",
                json!({
                    "step_index": 10,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "created_at": "2026-12-30T12:00:00Z",
                    "tool_calls": [
                        { "name": "invoke_subagent", "args": { "TypeName": "research", "Role": "Worker A", "Prompt": "Task alpha" } },
                        { "name": "invoke_subagent", "args": { "TypeName": "research", "Role": "Worker B", "Prompt": "Task beta" } }
                    ]
                }),
                json!({
                    "step_index": 11,
                    "type": "GENERIC",
                    "status": "ERROR",
                    "created_at": "2026-12-30T12:00:01Z",
                    "content": "invoke_subagent failed: quota exceeded"
                }),
                json!({
                    "step_index": 12,
                    "type": "GENERIC",
                    "status": "DONE",
                    "created_at": "2026-12-30T12:00:02Z",
                    "content": format!("Started subagent conversationId: {child_id}")
                })
            ),
        )
        .unwrap();
        fs::write(
            &child_tp,
            format!(
                "{}\n",
                json!({
                    "step_index": 0,
                    "type": "USER_INPUT",
                    "status": "DONE",
                    "created_at": "2026-12-30T12:00:02Z",
                    "content": "<USER_REQUEST>Task beta</USER_REQUEST>"
                })
            ),
        )
        .unwrap();

        let mgr = NativeManager::open(dir.clone());
        let _ = mgr.sync_board(parent_id, Some("/repo"));
        let _ = mgr.sync_board(parent_id, Some("/repo"));
        let (vis, _) = mgr.visible_nodes_for_board(parent_id);
        assert_eq!(vis.len(), 2);
        let a = vis.iter().find(|n| n.node_id == "agy-native:call-a").unwrap();
        let b = vis.iter().find(|n| n.node_id == "agy-native:call-b").unwrap();
        assert_eq!(a.status, NodeStatus::Error);
        assert_ne!(b.status, NodeStatus::Error);
        assert_eq!(b.native_meta.as_ref().unwrap().data_source, "child_transcript");

        // Remove parent transcript -> summary AND detail must degrade consistently to hooks_only.
        fs::remove_file(&parent_tp).unwrap();
        let _ = mgr.sync_board(parent_id, Some("/repo"));
        let (summary, detail) = mgr.load_detail(Some(parent_id), "agy-native:call-b").unwrap();
        assert_eq!(summary.native_meta.as_ref().unwrap().data_source, "hooks_only");
        assert!(detail.items.iter().all(|it| it.id != "native-step-0"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pi_always_sorts_before_native_across_summary_and_board_entry() {
        let make_node = |id: &str, handle: &str, engine: NodeEngine, status: NodeStatus, updated_at: i64| AgentNodeSummary {
            node_id: id.to_string(),
            board_id: "b1".to_string(),
            handle: handle.to_string(),
            handle_locked: engine == NodeEngine::AgyNative,
            title: handle.to_string(),
            task_brief: String::new(),
            parent: ParentKind::Agy,
            depth: 0,
            role: (engine == NodeEngine::Pi).then_some(crate::domain::AgentRole::Reviewer),
            mode: ExecMode::Readonly,
            brand: ProviderBrand::Gemini,
            model: Some("gemini-helium-xhigh".to_string()),
            thinking: None,
            cwd: "/repo".to_string(),
            worktree: None,
            session_id: id.to_string(),
            session_file: None,
            status,
            docked_to_agy: false,
            activity: LiveActivity::settled("done", updated_at),
            conclusion_preview: None,
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: Vec::new(),
            started_at: Some(updated_at),
            finished_at: None,
            created_at: updated_at,
            updated_at,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine,
            native_meta: (engine == NodeEngine::AgyNative).then(|| NativeNodeMeta {
                subagent_type: "research".to_string(),
                role_label: Some("Cold Joke Teller".to_string()),
                child_conversation_id: None,
                data_source: "child_transcript".to_string(),
                degraded_reason: None,
                workspace_mode: None,
            }),
            handoff_context: None,
        };

        let mut summaries = vec![
            make_node("agy-native:1", "cold-joke-teller", NodeEngine::AgyNative, NodeStatus::Running, 900),
            make_node("pi-1", "mimo-flash-1", NodeEngine::Pi, NodeStatus::Idle, 100),
        ];
        sort_summaries_pi_first(&mut summaries);
        assert_eq!(summaries[0].node_id, "pi-1");
        assert_eq!(summaries[1].node_id, "agy-native:1");

        let mut entry = crate::domain::BoardListEntry {
            board_id: "b1".to_string(),
            title: "Test".to_string(),
            workspace_cwd: "/repo".to_string(),
            pending: false,
            node_count: 1,
            running_count: 0,
            updated_at: 100,
            nodes: vec![crate::domain::BoardNodePreview {
                node_id: "pi-1".to_string(),
                handle: "mimo-flash-1".to_string(),
                parent: ParentKind::Agy,
                brand: ProviderBrand::Xiaomi,
                model: Some("mimo-v2.6-flash".to_string()),
                thinking: None,
                mode: ExecMode::Readonly,
                status: NodeStatus::Idle,
                activity_kind: "idle".to_string(),
                activity_summary: String::new(),
                started_at: Some(100),
                finished_at: Some(100),
                context_pct: None,
                decode_tps: None,
                updated_at: 100,
                engine: NodeEngine::Pi,
                subagent_type: None,
                display_name: None,
            }],
            bound_conversation_id: None,
            bound_conversation_title: None,
            title_source: crate::domain::BoardTitleSource::Default,
            bound_conversation_stale: false,
            bound_conversation_state: BoundConversationState::Unknown,
            archived: false,
            archived_at: None,
            archive_reason: None,
        };
        let native_only = vec![make_node("agy-native:1", "cold-joke-teller", NodeEngine::AgyNative, NodeStatus::Running, 900)];
        merge_native_into_board_entry(&mut entry, &native_only);
        assert_eq!(entry.nodes[0].node_id, "pi-1");
        assert_eq!(entry.nodes[1].node_id, "agy-native:1");
    }

    #[test]
    fn authoritative_discovery_excludes_stale_hints_and_marks_stale_bindings() {
        let dir = temp_dir("auth-allowlist");
        let native_dir = dir.join("native");
        fs::create_dir_all(&native_dir).unwrap();
        let stale_hint = json!({
            "conversationId": "archived-conv",
            "title": "Old Archived",
            "workspaceCwd": "/repo/old",
            "updatedAt": util::now_ms()
        });
        let live_hint = json!({
            "conversationId": "live-conv",
            "title": "Fallback Live",
            "workspaceCwd": "/repo/live",
            "updatedAt": util::now_ms()
        });
        fs::write(native_dir.join("archived-conv.hint.json"), stale_hint.to_string()).unwrap();
        fs::write(native_dir.join("live-conv.hint.json"), live_hint.to_string()).unwrap();

        let mgr = NativeManager::open(dir.clone());
        let remote = vec![
            conversation_service::RemoteConversationMeta {
                id: "live-conv".to_string(),
                title: Some("Authoritative Title".to_string()),
                parent_conversation_id: None,
                run_state: Some("RUN_STATE_RUNNING".to_string()),
                updated_at: util::now_ms(),
                pinned: true,
                archived: false,
            },
            conversation_service::RemoteConversationMeta {
                id: "archived-conv".to_string(),
                title: Some("Old Archived".to_string()),
                parent_conversation_id: None,
                run_state: Some("RUN_STATE_IDLE".to_string()),
                updated_at: util::now_ms(),
                pinned: false,
                archived: true,
            },
        ];
        let list = mgr.merge_discovered_conversations(Some(remote), "conversation_service", true, Some(util::now_ms()), None, &[]);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].conversation_id, "live-conv");
        assert_eq!(list[0].title, "Authoritative Title");
        assert_eq!(list[0].workspace_cwd, "/repo/live");
        assert!(list[0].pinned);
        assert_eq!(mgr.conversation_state("live-conv"), BoundConversationState::Live);
        assert_eq!(mgr.conversation_state("archived-conv"), BoundConversationState::Archived);
        assert_eq!(mgr.conversation_state("deleted-conv"), BoundConversationState::Deleted);
        assert!(!mgr.is_conversation_stale("live-conv"));
        assert!(mgr.is_conversation_stale("archived-conv"));
        assert!(mgr.is_conversation_stale("deleted-conv"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_board_lifecycles_handles_archive_restore_delete_active_guard_and_fail_open() {
        let dir = temp_dir("lifecycle");
        let bm = BoardManager::open(dir.clone()).unwrap();
        let nm = NativeManager::open(dir.clone());

        let (b_arch, _) = bm.open_or_claim_board("conv-arch", "/repo").unwrap();
        let (b_arch_busy, _) = bm.open_or_claim_board("conv-arch-busy", "/repo").unwrap();
        let (b_del_empty, _) = bm.open_or_claim_board("conv-del-empty", "/repo").unwrap();
        let (b_del_full, _) = bm.open_or_claim_board("conv-del-full", "/repo").unwrap();
        let (b_manual, _) = bm.open_or_claim_board("conv-manual", "/repo").unwrap();

        let make_pi_node = |bid: &str, nid: &str, status: NodeStatus| AgentNodeSummary {
            node_id: nid.to_string(),
            board_id: bid.to_string(),
            handle: nid.to_string(),
            handle_locked: false,
            title: "Task".to_string(),
            task_brief: "Brief".to_string(),
            parent: ParentKind::Agy,
            depth: 0,
            role: Some(crate::domain::AgentRole::Reviewer),
            mode: ExecMode::Readonly,
            brand: ProviderBrand::Xiaomi,
            model: Some("mimo".to_string()),
            thinking: None,
            cwd: "/repo".to_string(),
            worktree: None,
            session_id: nid.to_string(),
            session_file: None,
            status,
            docked_to_agy: false,
            activity: LiveActivity::settled("done", 100),
            conclusion_preview: None,
            touched_files: vec![],
            diff_stat: None,
            interventions: vec![],
            context_from: vec![],
            started_at: Some(100),
            finished_at: None,
            created_at: 100,
            updated_at: 100,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine: NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        };
        bm.add_node(&b_arch_busy.board_id, make_pi_node(&b_arch_busy.board_id, "pi-busy", NodeStatus::Running)).unwrap();
        bm.add_node(&b_del_full.board_id, make_pi_node(&b_del_full.board_id, "pi-done", NodeStatus::Idle)).unwrap();
        bm.archive_board(&b_manual.board_id, BoardArchiveReason::Manual).unwrap();

        // Fail-open when no authoritative snapshot is loaded.
        assert!(!reconcile_board_lifecycles(&bm, &nm));
        assert!(bm.get_snapshot(&b_del_empty.board_id).is_some());

        // Authoritative snapshot: conv-arch & conv-arch-busy archived, conv-manual live, conv-del-* deleted.
        let remote = vec![
            conversation_service::RemoteConversationMeta {
                id: "conv-arch".to_string(),
                title: Some("A".to_string()),
                parent_conversation_id: None,
                run_state: None,
                updated_at: 1,
                pinned: false,
                archived: true,
            },
            conversation_service::RemoteConversationMeta {
                id: "conv-arch-busy".to_string(),
                title: Some("AB".to_string()),
                parent_conversation_id: None,
                run_state: None,
                updated_at: 1,
                pinned: false,
                archived: true,
            },
            conversation_service::RemoteConversationMeta {
                id: "conv-manual".to_string(),
                title: Some("M".to_string()),
                parent_conversation_id: None,
                run_state: None,
                updated_at: 1,
                pinned: false,
                archived: false,
            },
        ];
        let _ = nm.merge_discovered_conversations(Some(remote), "conversation_service", true, Some(util::now_ms()), None, &bm.list_boards());
        // Within 30s grace window, freshly-bound boards are NOT treated as deleted.
        let future_now = util::now_ms() + DELETED_BOARD_GRACE_MS + 1_000;
        assert!(reconcile_board_lifecycles(&bm, &nm));
        assert!(bm.get_snapshot(&b_arch.board_id).unwrap().archived);
        assert!(bm.get_snapshot(&b_del_empty.board_id).is_some());
        assert!(!bm.get_snapshot(&b_del_full.board_id).unwrap().archived);

        // Once past the 30s grace window, deleted empty board cleans up and non-empty archives as AgyDeleted.
        assert!(reconcile_board_lifecycles_at(&bm, &nm, future_now));

        // conv-arch archived automatically; conv-arch-busy stays visible while Running;
        // conv-del-empty deleted; conv-del-full archived as AgyDeleted; conv-manual stays Manual archived.
        let s_arch = bm.get_snapshot(&b_arch.board_id).unwrap();
        assert!(s_arch.archived);
        assert_eq!(s_arch.archive_reason, Some(BoardArchiveReason::AgyArchived));
        assert!(!bm.get_snapshot(&b_arch_busy.board_id).unwrap().archived);
        assert!(bm.get_snapshot(&b_del_empty.board_id).is_none());
        let s_del_full = bm.get_snapshot(&b_del_full.board_id).unwrap();
        assert!(s_del_full.archived);
        assert_eq!(s_del_full.archive_reason, Some(BoardArchiveReason::AgyDeleted));
        let s_manual = bm.get_snapshot(&b_manual.board_id).unwrap();
        assert!(s_manual.archived);
        assert_eq!(s_manual.archive_reason, Some(BoardArchiveReason::Manual));

        // Once conv-arch unarchives in AGY and pi-busy settles:
        bm.update_node(&b_arch_busy.board_id, "pi-busy", |n| { n.status = NodeStatus::Idle; }).unwrap();
        let remote2 = vec![
            conversation_service::RemoteConversationMeta {
                id: "conv-arch".to_string(),
                title: Some("A".to_string()),
                parent_conversation_id: None,
                run_state: None,
                updated_at: 2,
                pinned: false,
                archived: false,
            },
            conversation_service::RemoteConversationMeta {
                id: "conv-arch-busy".to_string(),
                title: Some("AB".to_string()),
                parent_conversation_id: None,
                run_state: None,
                updated_at: 2,
                pinned: false,
                archived: true,
            },
        ];
        let _ = nm.merge_discovered_conversations(Some(remote2), "conversation_service", true, Some(util::now_ms()), None, &bm.list_boards());
        assert!(reconcile_board_lifecycles_at(&bm, &nm, future_now + 1_000));
        assert!(!bm.get_snapshot(&b_arch.board_id).unwrap().archived);
        assert!(bm.get_snapshot(&b_arch_busy.board_id).unwrap().archived);

        // Unbind & restore prevents ping-ponging back into archived.
        let restored = bm.restore_board(&b_del_full.board_id, true).unwrap();
        assert!(!restored.archived);
        assert!(restored.bound_conversation_id.is_none());
        assert!(!reconcile_board_lifecycles(&bm, &nm));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_conversation_projects_to_decoupled_board_archive_restore_and_handoff() {
        let dir = temp_dir("decoupled");
        let conv_id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
        let board_id = "board-decoupled-1";
        let pre1 = json!({
            "hookEventName": "PreToolUse",
            "conversationId": conv_id,
            "cwd": "/repo/paper1",
            "stepIdx": 1,
            "toolCall": {
                "id": "c1",
                "name": "invoke_subagent",
                "args": { "TypeName": "research", "Role": "Verifier Alpha", "Prompt": "x".repeat(6000) }
            }
        })
        .to_string();
        let pre2 = json!({
            "hookEventName": "PreToolUse",
            "conversationId": conv_id,
            "cwd": "/repo/paper1",
            "stepIdx": 2,
            "toolCall": {
                "id": "c2",
                "name": "invoke_subagent",
                "args": { "TypeName": "research", "Role": "Verifier Beta", "Prompt": "Check diff" }
            }
        })
        .to_string();
        process_hook_payload_with_data_dir(&pre1, Some(&dir));
        process_hook_payload_with_data_dir(&pre2, Some(&dir));

        let mgr = NativeManager::open(dir.clone());
        let d = mgr.sync_conversation(conv_id, board_id, Some("/repo/paper1"));
        assert_eq!(d.upserts.len(), 2);
        assert!(d.upserts.iter().all(|(bid, n)| bid == board_id && n.board_id == board_id));

        // Handoff context is bounded cleanly under MAX_HANDOFF_CHARS.
        let payload = mgr.build_handoff_context(conv_id, "agy-native:c1").unwrap();
        assert!(payload.handoff_text.chars().count() <= MAX_HANDOFF_CHARS + 3);
        assert!(payload.handoff_text.contains("Verifier Alpha"));

        // Archive single node -> appears as archived in native history -> single restore brings back only c1.
        assert!(mgr.archive_node(conv_id, "agy-native:c1").unwrap());
        assert!(mgr.archive_node(conv_id, "agy-native:c2").unwrap());
        assert_eq!(mgr.visible_nodes_for_conversation(conv_id, board_id).0.len(), 0);

        let hist = mgr.list_native_history(&[], None);
        assert_eq!(hist.len(), 2);
        assert!(hist.iter().all(|h| h.archived == Some(true) && h.engine == Some(NodeEngine::AgyNative)));

        assert_eq!(mgr.restore_native(conv_id, Some("agy-native:c1")), 1);
        let (vis, hidden) = mgr.visible_nodes_for_conversation(conv_id, board_id);
        assert_eq!(vis.len(), 1);
        assert_eq!(vis[0].node_id, "agy-native:c1");
        assert_eq!(hidden, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_hooks_only_and_stop_hook_auto_settle_native_entries() {
        let dir = temp_dir("auto-settle");
        let conv_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let board_id = "board-settle";
        let now = util::now_ms();
        let events_dir = dir.join("native");
        fs::create_dir_all(&events_dir).unwrap();
        let events_file = events_dir.join(format!("{conv_id}.events.jsonl"));

        // 1) Active hooks_only invoke with placeholder model "inherit" -> empty activity, model None.
        let ev1 = json!({
            "event": "pre_tool_use",
            "ts": now,
            "toolName": "invoke_subagent",
            "toolCallId": "call-live",
            "args": { "TypeName": "image-generator", "Role": "Icon Illustrator", "Model": "inherit", "Prompt": "Draw icons" }
        });
        // 2) Old silent hooks_only invoke (4 min ago) -> auto-settles to Idle on sync.
        let ev2 = json!({
            "event": "pre_tool_use",
            "ts": now - (4 * 60 * 1000),
            "toolName": "invoke_subagent",
            "toolCallId": "call-stale",
            "args": { "TypeName": "research", "Role": "Stale Researcher", "Model": "Gemini Carbon (High)", "Prompt": "Check styles" }
        });
        fs::write(&events_file, format!("{ev1}\n{ev2}\n")).unwrap();

        let mgr = NativeManager::open(dir.clone());
        let _ = mgr.sync_conversation(conv_id, board_id, Some("/repo"));
        let (vis, _) = mgr.visible_nodes_for_conversation(conv_id, board_id);
        assert_eq!(vis.len(), 2);
        let live = vis.iter().find(|n| n.node_id == "agy-native:call-live").unwrap();
        let stale = vis.iter().find(|n| n.node_id == "agy-native:call-stale").unwrap();
        assert_eq!(live.status, NodeStatus::Spawning);
        assert_eq!(live.model, None);
        assert_eq!(live.activity.summary, "");
        assert_eq!(stale.status, NodeStatus::Hibernated);

        // 3) Parent "stop" hook immediately settles the remaining active hooks_only entry to Idle (fresh <60s).
        let stop_ev = json!({ "event": "stop", "ts": now + 1000 });
        fs::write(&events_file, format!("{ev1}\n{ev2}\n{stop_ev}\n")).unwrap();
        let _ = mgr.sync_conversation(conv_id, board_id, Some("/repo"));
        let (vis2, _) = mgr.visible_nodes_for_conversation(conv_id, board_id);
        let live_after = vis2.iter().find(|n| n.node_id == "agy-native:call-live").unwrap();
        assert_eq!(live_after.status, NodeStatus::Idle);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persisted_snapshot_survives_brain_removal_and_wakes_from_hibernated() {
        let dir = temp_dir("snapshot-hibernate");
        let parent_id = "11111111-1111-1111-1111-111111111111";
        let child_id = "22222222-2222-2222-2222-222222222222";
        let board_id = "board-snap";
        let old_ts = "2020-01-01T00:00:00Z";
        let old_ts_ms: i64 = 1_577_836_800_000;

        let brain_dir = dir.join("brain");
        let parent_logs = brain_dir.join(parent_id).join(".system_generated").join("logs");
        let child_logs = brain_dir.join(child_id).join(".system_generated").join("logs");
        fs::create_dir_all(&parent_logs).unwrap();
        fs::create_dir_all(&child_logs).unwrap();
        let parent_tp = parent_logs.join("transcript.jsonl");
        let child_tp = child_logs.join("transcript.jsonl");

        let p_lines = [
            json!({
                "type": "PLANNER_RESPONSE",
                "step_index": 1,
                "status": "DONE",
                "created_at": old_ts,
                "tool_calls": [{
                    "name": "invoke_subagent",
                    "args": { "TypeName": "research", "Role": "Deep Auditor", "Model": "pro", "Prompt": "Audit system" }
                }]
            }),
            json!({
                "type": "GENERIC",
                "step_index": 2,
                "status": "DONE",
                "created_at": old_ts,
                "content": format!("Launched subagent conversationId: {child_id}")
            }),
        ];
        fs::write(&parent_tp, p_lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n").unwrap();

        let c_lines = [
            json!({
                "type": "PLANNER_RESPONSE",
                "step_index": 1,
                "status": "DONE",
                "created_at": old_ts,
                "model": "gemini-helium-tiered-xhigh",
                "content": "Found 3 layout bugs and proposed clean fixes."
            }),
        ];
        fs::write(&child_tp, c_lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n").unwrap();

        let native_dir = dir.join("native");
        fs::create_dir_all(&native_dir).unwrap();
        let ev = json!({
            "event": "pre_tool_use",
            "ts": old_ts_ms - 5_000,
            "toolName": "invoke_subagent",
            "toolCallId": "call-audit",
            "transcriptPath": parent_tp.to_string_lossy(),
            "args": { "TypeName": "research", "Role": "Deep Auditor", "Model": "pro", "Prompt": "Audit system" }
        });
        fs::write(native_dir.join(format!("{parent_id}.events.jsonl")), format!("{ev}\n")).unwrap();

        // First daemon run observes real model + conclusion + settles >60s -> Hibernated + writes snapshot.
        let mgr1 = NativeManager::open(dir.clone());
        let _ = mgr1.sync_conversation(parent_id, board_id, Some("/repo"));
        let (vis1, _) = mgr1.visible_nodes_for_conversation(parent_id, board_id);
        assert_eq!(vis1.len(), 1);
        assert_eq!(vis1[0].model.as_deref(), Some("gemini-helium-tiered-xhigh"));
        assert_eq!(
            vis1[0].conclusion_preview.as_deref(),
            Some("Found 3 layout bugs and proposed clean fixes.")
        );
        assert_eq!(vis1[0].status, NodeStatus::Hibernated);

        // Simulate brain/ cleanup + daemon restart: real model, conclusion & Hibernated status survive!
        let _ = fs::remove_dir_all(&brain_dir);
        let mgr2 = NativeManager::open(dir.clone());
        let _ = mgr2.sync_conversation(parent_id, board_id, Some("/repo"));
        let (vis2, _) = mgr2.visible_nodes_for_conversation(parent_id, board_id);
        assert_eq!(vis2.len(), 1);
        assert_eq!(vis2[0].model.as_deref(), Some("gemini-helium-tiered-xhigh"));
        assert_eq!(
            vis2[0].conclusion_preview.as_deref(),
            Some("Found 3 layout bugs and proposed clean fixes.")
        );
        assert_eq!(vis2[0].status, NodeStatus::Hibernated);

        // Wake check: when a fresh active child transcript event arrives later, Hibernated wakes to Running.
        fs::create_dir_all(&parent_logs).unwrap();
        fs::create_dir_all(&child_logs).unwrap();
        fs::write(&parent_tp, p_lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n").unwrap();
        let fresh_ts = chrono_like_rfc3339_now();
        let c_wake = json!({
            "type": "PLANNER_RESPONSE",
            "step_index": 2,
            "status": "RUNNING",
            "created_at": fresh_ts,
            "model": "gemini-helium-tiered-xhigh",
            "tool_calls": [{ "name": "read_file", "args": { "Path": "/repo/a.rs" } }]
        });
        fs::write(&child_tp, format!("{}\n{}\n", c_lines[0], c_wake)).unwrap();
        let mgr3 = NativeManager::open(dir.clone());
        let _ = mgr3.sync_conversation(parent_id, board_id, Some("/repo"));
        let (vis3, _) = mgr3.visible_nodes_for_conversation(parent_id, board_id);
        assert_eq!(vis3[0].status, NodeStatus::Running);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_history_visibility_titles_and_gc_behave_safely() {
        let dir = std::env::temp_dir().join(format!("pi-slice-hist-vis-{}", util::now_ms()));
        let native_dir = dir.join("native");
        fs::create_dir_all(&native_dir).unwrap();

        // Seed authoritative live_conversations.json (schema v2, live + archived, del-conv absent).
        let cache = json!({
            "schemaVersion": 2,
            "syncedAt": util::now_ms(),
            "conversations": [
                { "id": "live-conv", "title": "paper1 catch up", "pinned": false, "archived": false, "updatedAt": util::now_ms() },
                { "id": "arch-conv", "title": "pi-slice v0.3.0-rc1", "pinned": false, "archived": true, "updatedAt": util::now_ms() - 10_000 }
            ]
        });
        fs::write(native_dir.join("live_conversations.json"), cache.to_string()).unwrap();

        // Write hints with stale fallback titles + minimal state.json files for live/arch/del.
        for (cid, fb) in [
            ("live-conv", "进入 Stage 4b 过期标题"),
            ("arch-conv", ""),
            ("del-conv", "nudge"),
        ] {
            let hint = json!({
                "conversationId": cid,
                "workspaceCwd": "/Users/hfluo/MCP",
                "fallbackTitle": if fb.is_empty() { Value::Null } else { Value::String(fb.to_string()) },
                "updatedAt": util::now_ms()
            });
            fs::write(native_dir.join(format!("{cid}.hint.json")), hint.to_string()).unwrap();
            let ev = json!({
                "ts": util::now_ms() - 10 * 60 * 1000,
                "event": "pre_tool_use",
                "convId": cid,
                "workspace": "/Users/hfluo/MCP",
                "toolCallId": format!("tc-{cid}"),
                "toolName": "invoke_subagent",
                "args": { "TypeName": "research", "Role": "Tester", "Prompt": "check" }
            });
            let ev_stop = json!({
                "ts": util::now_ms() - 9 * 60 * 1000,
                "event": "stop",
                "convId": cid,
                "workspace": "/Users/hfluo/MCP"
            });
            fs::write(
                native_dir.join(format!("{cid}.events.jsonl")),
                format!("{ev}\n{ev_stop}\n"),
            )
            .unwrap();
        }

        let mgr = NativeManager::open(dir.clone());
        let initial = mgr.list_native_history(&[], None);
        assert_eq!(initial.len(), 3);

        // Authoritative titles beat stale fallback_title and workspace basename.
        let live_item = initial.iter().find(|m| m.conversation_id.as_deref() == Some("live-conv")).unwrap();
        assert_eq!(live_item.conversation_title.as_deref(), Some("paper1 catch up"));
        assert_eq!(live_item.conversation_state, None);

        let arch_item = initial.iter().find(|m| m.conversation_id.as_deref() == Some("arch-conv")).unwrap();
        assert_eq!(arch_item.conversation_title.as_deref(), Some("pi-slice v0.3.0-rc1"));
        assert_eq!(arch_item.conversation_state, Some(BoundConversationState::Archived));

        let del_item = initial.iter().find(|m| m.conversation_id.as_deref() == Some("del-conv")).unwrap();
        assert_eq!(del_item.conversation_title.as_deref(), Some("nudge"));
        assert_eq!(del_item.conversation_state, Some(BoundConversationState::Deleted));

        // Single-node clear hides only that subagent without deleting files.
        let live_nid = live_item.node_id.clone().unwrap();
        assert_eq!(mgr.clear_native_history(&[], Some("live-conv"), Some(&live_nid), &[]), 1);
        assert!(native_dir.join("live-conv.events.jsonl").exists());
        let after_single = mgr.list_native_history(&[], None);
        let live_after = after_single.iter().find(|m| m.node_id.as_deref() == Some(&live_nid)).unwrap();
        assert_eq!(live_after.history_hidden, Some(true));
        assert_eq!(mgr.restore_native_history(&[], Some("live-conv"), Some(&live_nid)), 1);

        // Group clear decouples display from storage and emits stub without reading sidecar.
        assert_eq!(
            mgr.clear_native_history(&["arch-conv".into(), "del-conv".into()], None, None, &[]),
            2
        );
        assert!(native_dir.join("arch-conv.events.jsonl").exists());
        assert!(native_dir.join("del-conv.events.jsonl").exists());
        let after_group = mgr.list_native_history(&[], None);
        let stubs: Vec<_> = after_group.iter().filter(|m| m.history_hidden == Some(true)).collect();
        assert_eq!(stubs.len(), 2);
        assert!(stubs.iter().any(|m| m.file_path == "native-group://del-conv" && m.title == "nudge"));

        // GC must NOT remove files before 30 days, and must NOT remove archived conv even after 31 days.
        let now = util::now_ms();
        assert_eq!(mgr.gc_hidden_deleted_sidecars_at(now + 29 * 86_400_000, &[]), 0);
        assert!(native_dir.join("del-conv.events.jsonl").exists());
        assert_eq!(mgr.gc_hidden_deleted_sidecars_at(now + 31 * 86_400_000, &[]), 1);
        assert!(!native_dir.join("del-conv.events.jsonl").exists());
        assert!(!native_dir.join("del-conv.hint.json").exists());
        assert!(native_dir.join("arch-conv.events.jsonl").exists());

        // Restoring archived group returns it cleanly.
        assert_eq!(mgr.restore_native_history(&["arch-conv".into()], None, None), 1);
        let final_list = mgr.list_native_history(&[], None);
        let arch_restored = final_list.iter().find(|m| m.conversation_id.as_deref() == Some("arch-conv")).unwrap();
        assert_eq!(arch_restored.history_hidden, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dual_plane_projection_augments_hints_filters_children_decays_running_and_hides_offline() {
        let dir = temp_dir("dual-plane");
        let native_dir = dir.join("native");
        fs::create_dir_all(&native_dir).unwrap();
        let mgr = NativeManager::open(dir.clone());

        let now = util::now_ms();
        let snap_ts = now - 3 * 60 * 60 * 1000; // 3 hours ago

        // Baseline snapshot: stale running row + archived row.
        let snapshot = vec![
            conversation_service::RemoteConversationMeta {
                id: "stale-live".to_string(),
                title: Some("pi-slice v0.4.0-rc1".to_string()),
                parent_conversation_id: None,
                run_state: Some("RUN_STATE_RUNNING".to_string()),
                updated_at: snap_ts,
                pinned: false,
                archived: false,
            },
            conversation_service::RemoteConversationMeta {
                id: "snap-arch".to_string(),
                title: Some("old archived".to_string()),
                parent_conversation_id: None,
                run_state: Some("RUN_STATE_IDLE".to_string()),
                updated_at: snap_ts - 60_000,
                pinned: false,
                archived: true,
            },
        ];

        // Brand-new top-level conversation after `snap_ts`, with noisy prompt & active hook event.
        let new_hint = json!({
            "conversationId": "new-top",
            "workspaceCwd": "/Users/hfluo/MCP",
            "fallbackTitle": "对于 @[plugin:agent-pulse] 进行深度重构优化，下一版本为 v0.3.0 正式版。",
            "updatedAt": now - 15_000
        });
        fs::write(native_dir.join("new-top.hint.json"), new_hint.to_string()).unwrap();
        let ev_start = json!({
            "ts": now - 10_000,
            "event": "session_start",
            "convId": "new-top"
        });
        fs::write(native_dir.join("new-top.events.jsonl"), format!("{ev_start}\n")).unwrap();

        // Child subagent recorded in `new-top.state.json` AND empty unnamed hook hint.
        let child_state = json!({
            "conversationId": "new-top",
            "snapshots": {
                "agy-native:1": { "childConvId": "child-sub" }
            }
        });
        fs::write(native_dir.join("new-top.state.json"), child_state.to_string()).unwrap();
        fs::write(
            native_dir.join("child-sub.hint.json"),
            json!({ "conversationId": "child-sub", "fallbackTitle": "child task", "updatedAt": now - 5_000 }).to_string(),
        )
        .unwrap();
        fs::write(
            native_dir.join("unnamed-sub.hint.json"),
            json!({ "conversationId": "unnamed-sub", "updatedAt": now - 4_000 }).to_string(),
        )
        .unwrap();

        let list = mgr.merge_discovered_conversations(
            Some(snapshot.clone()),
            "live_cache",
            true,
            Some(snap_ts),
            Some(conversation_service::ConversationFetchError::EnvMissing),
            &[],
        );
        assert_eq!(list.len(), 2, "expected new-top + stale-live, got {list:?}");
        assert_eq!(list[0].conversation_id, "new-top");
        assert!(list[0].augmented);
        assert_eq!(list[0].source, "hint");
        assert_eq!(list[0].run_state.as_deref(), Some("RUN_STATE_RUNNING"));
        assert_eq!(list[0].run_state_source.as_deref(), Some("local"));
        assert!(!list[0].title.contains("@[plugin:"));
        assert!(list[0].title.contains("agent-pulse"));

        let stale = list.iter().find(|c| c.conversation_id == "stale-live").unwrap();
        assert_eq!(stale.run_state, None, "stale snapshot RUNNING must decay");

        let sync = mgr.last_sync_status();
        assert_eq!(sync.mode, "snapshot_augmented");
        assert_eq!(sync.added_from_hints, 1);
        assert_eq!(sync.reason.as_deref(), Some("env_missing"));

        // Manual offline hide removes unbound stale row and updates hidden_count.
        assert!(mgr.hide_bind_conversation("stale-live"));
        let hidden_list = mgr.merge_discovered_conversations(
            Some(snapshot.clone()),
            "live_cache",
            true,
            Some(snap_ts),
            Some(conversation_service::ConversationFetchError::EnvMissing),
            &[],
        );
        assert_eq!(hidden_list.len(), 1);
        assert_eq!(hidden_list[0].conversation_id, "new-top");
        assert_eq!(mgr.last_sync_status().hidden_count, 1);

        // Restoring brings it back.
        assert_eq!(mgr.restore_bind_conversations(None), 1);
        let restored_list = mgr.merge_discovered_conversations(
            Some(snapshot),
            "live_cache",
            true,
            Some(snap_ts),
            Some(conversation_service::ConversationFetchError::EnvMissing),
            &[],
        );
        assert_eq!(restored_list.len(), 2);
        assert_eq!(mgr.last_sync_status().hidden_count, 0);

        // Live snapshot archiving `stale-live` auto-prunes any manual hide entry.
        assert!(mgr.hide_bind_conversation("stale-live"));
        let live_now = vec![conversation_service::RemoteConversationMeta {
            id: "stale-live".to_string(),
            title: Some("pi-slice v0.4.0-rc1".to_string()),
            parent_conversation_id: None,
            run_state: Some("RUN_STATE_IDLE".to_string()),
            updated_at: now,
            pinned: false,
            archived: true,
        }];
        let _ = mgr.merge_discovered_conversations(
            Some(live_now),
            "conversation_service",
            true,
            Some(now),
            None,
            &[],
        );
        assert_eq!(mgr.last_sync_status().mode, "live");
        assert_eq!(mgr.last_sync_status().hidden_count, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    fn chrono_like_rfc3339_now() -> String {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400);
        let h = sod / 3600;
        let m = (sod % 3600) / 60;
        let s = sod % 60;
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let mo = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if mo <= 2 { y + 1 } else { y };
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
    }

    fn remote(id: &str, title: Option<&str>, archived: bool, updated_at: i64) -> conversation_service::RemoteConversationMeta {
        conversation_service::RemoteConversationMeta {
            id: id.to_string(),
            title: title.map(ToString::to_string),
            parent_conversation_id: None,
            run_state: Some("RUN_STATE_IDLE".to_string()),
            updated_at,
            pinned: false,
            archived,
        }
    }

    fn write_hint(native_dir: &Path, id: &str, extra: Value) {
        let mut obj = json!({ "conversationId": id, "workspaceCwd": "/Users/hfluo/MCP" });
        for (k, v) in extra.as_object().unwrap() {
            obj[k] = v.clone();
        }
        fs::write(native_dir.join(format!("{id}.hint.json")), obj.to_string()).unwrap();
    }

    fn write_events(native_dir: &Path, id: &str, events: &[(&str, i64)]) {
        let mut out = String::new();
        for (ev, ts) in events {
            out.push_str(&json!({ "convId": id, "event": ev, "ts": ts }).to_string());
            out.push('\n');
        }
        fs::write(native_dir.join(format!("{id}.events.jsonl")), out).unwrap();
    }

    fn merge_cached(
        mgr: &NativeManager,
        list: Vec<conversation_service::RemoteConversationMeta>,
        synced_at: i64,
    ) -> Vec<AgyConversationSummary> {
        mgr.merge_discovered_conversations(
            Some(list),
            "live_cache",
            true,
            Some(synced_at),
            Some(conversation_service::ConversationFetchError::EnvMissing),
            &[],
        )
    }

    fn merge_local_only(mgr: &NativeManager) -> Vec<AgyConversationSummary> {
        mgr.merge_discovered_conversations(
            None,
            "hint",
            false,
            None,
            Some(conversation_service::ConversationFetchError::EnvMissing),
            &[],
        )
    }

    #[test]
    fn conversation_state_unknown_for_conv_created_after_cached_snapshot() {
        let dir = temp_dir("state-after-snapshot");
        let native_dir = dir.join("native");
        fs::create_dir_all(&native_dir).unwrap();
        let mgr = NativeManager::open(dir.clone());
        let now = util::now_ms();
        let snap_ts = now - 3 * 60 * 60 * 1000;

        write_hint(&native_dir, "newer", json!({ "firstSeenAt": now - 60 * 60 * 1000, "updatedAt": now }));
        write_hint(&native_dir, "older-absent", json!({ "firstSeenAt": snap_ts - 3_600_000, "updatedAt": snap_ts - 1000 }));
        let _ = merge_cached(&mgr, vec![remote("known", Some("Known"), false, snap_ts)], snap_ts);

        assert_eq!(mgr.conversation_state("known"), BoundConversationState::Live);
        assert_eq!(
            mgr.conversation_state("newer"),
            BoundConversationState::Unknown,
            "created after the cached snapshot: absence is not evidence of deletion"
        );
        assert_eq!(mgr.conversation_state("older-absent"), BoundConversationState::Deleted);
        assert_eq!(mgr.conversation_state("ghost-no-hint"), BoundConversationState::Deleted);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleted_since_is_reconciled_for_conversations_that_are_not_deleted() {
        let dir = temp_dir("reconcile-deleted");
        let native_dir = dir.join("native");
        fs::create_dir_all(&native_dir).unwrap();
        let now = util::now_ms();
        let snap_ts = now - 3 * 60 * 60 * 1000;
        write_hint(&native_dir, "newer", json!({ "firstSeenAt": now - 60_000, "updatedAt": now }));
        fs::write(
            native_dir.join("history_visibility.json"),
            json!({
                "hiddenConversations": {
                    "newer": {
                        "hiddenAt": now - 1000, "title": "Agent Pulse", "cwd": "/Users/hfluo/MCP",
                        "itemCount": 2, "latestUpdatedAt": now - 2000, "conversationState": "deleted"
                    }
                },
                "hiddenNodes": {},
                "deletedSince": { "newer": now - 5000 }
            })
            .to_string(),
        )
        .unwrap();
        let mgr = NativeManager::open(dir.clone());
        let _ = merge_cached(&mgr, vec![remote("known", Some("Known"), false, snap_ts)], snap_ts);
        mgr.with_history_visibility(|vis| {
            assert!(vis.deleted_since.is_empty(), "false-positive deletedSince must be dropped");
            assert_eq!(
                vis.hidden_conversations.get("newer").unwrap().conversation_state,
                None
            );
        });
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcript_missing_marks_deleted_and_drops_row() {
        let dir = temp_dir("transcript-missing");
        let native_dir = dir.join("native");
        let brain = dir.join("brain");
        fs::create_dir_all(&native_dir).unwrap();
        fs::create_dir_all(brain.join("other-conv")).unwrap();
        let mgr = NativeManager::open(dir.clone());
        let now = util::now_ms();
        let tp = |id: &str| brain.join(id).join(".system_generated/logs/transcript_full.jsonl");
        write_hint(&native_dir, "gone-conv", json!({ "transcriptPath": tp("gone-conv").to_string_lossy(), "updatedAt": now }));
        write_hint(&native_dir, "other-conv", json!({ "transcriptPath": tp("other-conv").to_string_lossy(), "updatedAt": now }));

        assert_eq!(mgr.conversation_state("gone-conv"), BoundConversationState::Deleted);
        assert_ne!(mgr.conversation_state("other-conv"), BoundConversationState::Deleted);

        let list = merge_cached(
            &mgr,
            vec![
                remote("gone-conv", Some("Gone"), false, now),
                remote("other-conv", Some("Other"), false, now),
            ],
            now - 1000,
        );
        let ids: Vec<&str> = list.iter().map(|c| c.conversation_id.as_str()).collect();
        assert_eq!(ids, vec!["other-conv"], "deleted unbound conversation must be dropped");

        // Unreadable / empty / missing brain roots never imply deletion.
        let empty_brain = dir.join("empty").join("brain");
        fs::create_dir_all(&empty_brain).unwrap();
        write_hint(
            &native_dir,
            "in-empty",
            json!({ "transcriptPath": empty_brain.join("in-empty/x.jsonl").to_string_lossy() }),
        );
        write_hint(
            &native_dir,
            "in-missing",
            json!({ "transcriptPath": dir.join("nowhere").join("brain").join("in-missing/x.jsonl").to_string_lossy() }),
        );
        assert!(!mgr.transcript_missing("in-empty"));
        assert!(!mgr.transcript_missing("in-missing"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_cache_survives_snapshot_without_title() {
        let dir = temp_dir("title-cache");
        fs::create_dir_all(dir.join("native")).unwrap();
        let mgr = NativeManager::open(dir.clone());
        let now = util::now_ms();
        let s1 = now - 3 * 60 * 60 * 1000;
        let s2 = now - 2 * 60 * 60 * 1000;
        let first = merge_cached(&mgr, vec![remote("t1", Some("Real Title"), false, s1)], s1);
        assert_eq!(first[0].title, "Real Title");
        let second = merge_cached(&mgr, vec![remote("t1", None, false, s2)], s2);
        assert_eq!(second[0].title, "Real Title", "title cache must survive a title-less snapshot");
        let (t, q) = mgr.resolve_conversation_title("t1").unwrap();
        assert_eq!(t, "Real Title");
        assert_eq!(q, TitleQuality::Live);
        assert!(mgr.title_cache_len() >= 1);
        // Persisted across managers.
        let mgr2 = NativeManager::open(dir.clone());
        assert_eq!(mgr2.resolve_conversation_title("t1").unwrap().0, "Real Title");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archived_in_cache_stays_hidden_until_newer_local_activity() {
        let dir = temp_dir("cache-archived");
        let native_dir = dir.join("native");
        fs::create_dir_all(&native_dir).unwrap();
        let mgr = NativeManager::open(dir.clone());
        let now = util::now_ms();
        let s1 = now - 2 * 60 * 60 * 1000;
        let transcript = dir.join("arch-transcript.jsonl");
        fs::write(&transcript, "{}\n").unwrap();
        let _ = merge_cached(
            &mgr,
            vec![
                remote("arch", Some("Archived chat"), true, s1 - 1000),
                remote("keep", Some("Keep"), false, s1),
            ],
            s1,
        );
        write_hint(
            &native_dir,
            "arch",
            json!({
                "transcriptPath": transcript.to_string_lossy(),
                "fallbackTitle": "arch task",
                "updatedAt": s1 - 60_000,
                "firstSeenAt": s1 - 3_600_000
            }),
        );
        write_events(&native_dir, "arch", &[("session_start", s1 - 60_000)]);
        let hidden = merge_local_only(&mgr);
        assert!(
            hidden.iter().all(|c| c.conversation_id != "arch"),
            "archived-in-cache row must stay hidden: {hidden:?}"
        );

        write_hint(
            &native_dir,
            "arch",
            json!({
                "transcriptPath": transcript.to_string_lossy(),
                "fallbackTitle": "arch task",
                "updatedAt": now - 1000,
                "firstSeenAt": s1 - 3_600_000
            }),
        );
        write_events(&native_dir, "arch", &[("session_start", s1 - 60_000), ("post_invocation", now - 1000)]);
        let resumed = merge_local_only(&mgr);
        assert!(
            resumed.iter().any(|c| c.conversation_id == "arch"),
            "resumed-after-snapshot row must reappear: {resumed:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn absent_from_snapshot_and_seen_before_synced_at_is_hidden() {
        let dir = temp_dir("absent-before-sync");
        let native_dir = dir.join("native");
        fs::create_dir_all(&native_dir).unwrap();
        let mgr = NativeManager::open(dir.clone());
        let now = util::now_ms();
        let snap_ts = now - 3 * 60 * 60 * 1000;
        let transcript = dir.join("t.jsonl");
        fs::write(&transcript, "{}\n").unwrap();
        let tp = transcript.to_string_lossy().to_string();
        write_hint(&native_dir, "old-absent", json!({
            "transcriptPath": tp, "fallbackTitle": "old absent task",
            "firstSeenAt": snap_ts - 3_600_000, "updatedAt": snap_ts - 1000
        }));
        write_events(&native_dir, "old-absent", &[("post_invocation", snap_ts - 1000)]);
        write_hint(&native_dir, "brand-new", json!({
            "transcriptPath": tp, "fallbackTitle": "brand new task",
            "firstSeenAt": snap_ts + 1000, "updatedAt": now - 5000
        }));
        write_events(&native_dir, "brand-new", &[("session_start", snap_ts + 1000), ("post_invocation", now - 5000)]);
        let list = merge_cached(&mgr, vec![remote("known", Some("Known"), false, snap_ts)], snap_ts);
        let ids: HashSet<&str> = list.iter().map(|c| c.conversation_id.as_str()).collect();
        assert!(ids.contains("known"));
        assert!(ids.contains("brand-new"));
        assert!(!ids.contains("old-absent"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_event_is_idle_immediately() {
        let dir = temp_dir("stop-idle");
        let now = util::now_ms();
        let path = dir.join("c.events.jsonl");
        fs::write(
            &path,
            format!(
                "{}\n{}\n",
                json!({ "event": "session_start", "ts": now - 5000 }),
                json!({ "event": "stop", "ts": now - 1000 })
            ),
        )
        .unwrap();
        let (state, ts) = derive_local_event_liveness(&path, now);
        assert_eq!(state.as_deref(), Some("RUN_STATE_IDLE"));
        assert_eq!(ts, now - 1000);
        fs::write(&path, format!("{}\n", json!({ "event": "post_invocation", "ts": now - 1000 }))).unwrap();
        assert_eq!(derive_local_event_liveness(&path, now).0.as_deref(), Some("RUN_STATE_RUNNING"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_hidden_conversations_excluded_from_bind_list() {
        let dir = temp_dir("history-hidden-union");
        fs::create_dir_all(dir.join("native")).unwrap();
        let mgr = NativeManager::open(dir.clone());
        let now = util::now_ms();
        let snap_ts = now - 1000;
        let snapshot = || {
            vec![
                remote("a", Some("A"), false, now),
                remote("b", Some("B"), false, now - 1),
                remote("c", Some("C"), false, now - 2),
                remote("d", Some("D"), false, now - 3),
            ]
        };
        assert_eq!(mgr.clear_native_history(&["a".to_string()], None, None, &[]), 1);
        assert!(mgr.hide_bind_conversation("b"));
        assert!(mgr.hide_bind_conversation("c"));
        mgr.set_owner_conversation("c");
        let list = merge_cached(&mgr, snapshot(), snap_ts);
        let ids: Vec<&str> = list.iter().map(|c| c.conversation_id.as_str()).collect();
        assert_eq!(ids, vec!["c", "d"], "owner stays visible, hidden union is excluded");
        assert_eq!(mgr.last_sync_status().hidden_count, 2);

        assert_eq!(mgr.restore_bind_conversations(None), 3);
        let all = merge_cached(&mgr, snapshot(), snap_ts);
        assert_eq!(all.len(), 4);
        assert_eq!(mgr.last_sync_status().hidden_count, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
