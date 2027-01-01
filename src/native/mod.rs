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
    AgentNodeSummary, AgyConversationSummary, BoardEvent, BoardListEntry, ExecMode,
    HistorySessionMeta, LiveActivity, NativeNodeMeta, NodeDetailStream, NodeEngine, NodeStatus,
    ParentKind, ProviderBrand, TimelineBlock, TimelineItem, TimelineRole,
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

/// Manages read-only projections of AGY native `invoke_subagent` calls backed by
/// `${PLUGIN_DATA}/native/` sidecar files without polluting `boards/*.json`.
pub struct NativeManager {
    data_dir: PathBuf,
    convs: RwLock<HashMap<String, ConversationNativeState>>,
    /// Authoritative set of live non-archived top-level AGY conversation IDs (`None` when
    /// neither direct `ConversationService` nor `live_conversations.json` is available).
    live_authoritative_ids: RwLock<Option<HashSet<String>>>,
    live_run_states: RwLock<HashMap<String, String>>,
    last_hint_prune_ms: AtomicI64,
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
            live_run_states: RwLock::new(HashMap::new()),
            last_hint_prune_ms: AtomicI64::new(0),
        }
    }

    /// Returns `true` when an authoritative live AGY conversation list is loaded AND
    /// `conv_id` is absent from it (archived or deleted in AGY).
    pub fn is_conversation_stale(&self, conv_id: &str) -> bool {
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
                    "runState": c.run_state,
                    "updatedAt": c.updated_at,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "syncedAt": util::now_ms(),
            "conversations": items,
        });
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            let _ = util::atomic_write_file(&self.live_cache_path(), &bytes);
        }
    }

    fn read_live_conversations_cache(
        &self,
    ) -> Option<(i64, Vec<conversation_service::RemoteConversationMeta>)> {
        let raw = fs::read_to_string(self.live_cache_path()).ok()?;
        let val = serde_json::from_str::<Value>(&raw).ok()?;
        let synced_at = val.get("syncedAt").and_then(Value::as_i64).unwrap_or(0);
        if synced_at <= 0 {
            return None;
        }
        let now = util::now_ms();
        // Treat cache as authoritative for up to 24h (so offline restarts don't immediately revert
        // to dumping decades-old hint/brain files).
        if now.saturating_sub(synced_at) > 24 * 60 * 60 * 1000 {
            return None;
        }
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
                Some(conversation_service::RemoteConversationMeta {
                    id,
                    title,
                    parent_conversation_id: None,
                    run_state,
                    updated_at,
                    pinned,
                })
            })
            .collect();
        Some((synced_at, list))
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

    /// Dual-source discovery of top-level non-archived AGY conversations:
    /// 1. Direct `ConversationService/ListConversations` (authoritative real-time allow-list,
    ///    true titles, pinned state, run state) — also refreshes `live_conversations.json`.
    /// 2. Cached `${PLUGIN_DATA}/native/live_conversations.json` written by lifecycle hooks.
    /// 3. Strictly offline fallback (only recent `hint.json` whose transcript still exists,
    ///    never blindly dumping archived `brain/*` directories).
    pub async fn discover_agy_conversations(
        self: &Arc<Self>,
        boards: &[BoardListEntry],
    ) -> Vec<AgyConversationSummary> {
        let direct_remote = conversation_service::list_top_level_conversations_async(100).await;
        let boards_owned = boards.to_vec();
        let this = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let (source_tag, authoritative) = match direct_remote {
                Some(list) => {
                    this.write_live_conversations_cache(&list);
                    ("conversation_service", Some(list))
                }
                None => match this.read_live_conversations_cache() {
                    Some((_synced_at, list)) => ("live_cache", Some(list)),
                    None => ("hint", None),
                },
            };
            this.merge_discovered_conversations(authoritative, source_tag, &boards_owned)
        })
        .await
        .unwrap_or_default()
    }

    fn merge_discovered_conversations(
        &self,
        authoritative_list: Option<Vec<conversation_service::RemoteConversationMeta>>,
        source_tag: &str,
        boards: &[BoardListEntry],
    ) -> Vec<AgyConversationSummary> {
        let mut by_id: HashMap<String, AgyConversationSummary> = HashMap::new();
        let mut child_ids: HashSet<String> = HashSet::new();
        let is_authoritative = authoritative_list.is_some();

        // Collect known child subagent conversation IDs from loaded states.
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

        // Populate authoritative allow-list when available (direct API or fresh live cache).
        if let Some(remote_list) = authoritative_list {
            let mut live_ids = HashSet::with_capacity(remote_list.len());
            let mut next_run_states = HashMap::with_capacity(remote_list.len());
            for rem in remote_list {
                if rem.parent_conversation_id.is_some() {
                    child_ids.insert(rem.id.to_ascii_lowercase());
                    continue;
                }
                live_ids.insert(rem.id.clone());
                if let Some(ref rs) = rem.run_state {
                    if !rs.trim().is_empty() {
                        next_run_states.insert(rem.id.clone(), rs.trim().to_string());
                    }
                }
                let title = rem
                    .title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| rem.id.chars().take(8).collect());
                by_id.insert(
                    rem.id.clone(),
                    AgyConversationSummary {
                        conversation_id: rem.id,
                        title,
                        workspace_cwd: String::new(),
                        run_state: rem.run_state,
                        updated_at: rem.updated_at,
                        pinned: rem.pinned,
                        native_subagent_count: 0,
                        active_native_count: 0,
                        bound_board_id: None,
                        bound_board_title: None,
                        source: source_tag.to_string(),
                    },
                );
            }
            if let Ok(mut guard) = self.live_authoritative_ids.write() {
                *guard = Some(live_ids.clone());
            }
            if let Ok(mut guard) = self.live_run_states.write() {
                *guard = next_run_states;
            }
            if source_tag == "conversation_service" {
                self.maybe_prune_stale_hints(&live_ids, boards);
            }
        } else {
            if let Ok(mut guard) = self.live_authoritative_ids.write() {
                *guard = None;
            }
            if let Ok(mut guard) = self.live_run_states.write() {
                guard.clear();
            }
        }

        // Read native/*.hint.json:
        // - In authoritative mode: ONLY enrich `workspace_cwd` for IDs already in `by_id`
        //   (and collect child subagent IDs). Never resurrect archived/deleted conversations!
        // - In offline fallback mode: only include hints updated in the last 24h whose brain
        //   transcript still exists (or that are currently bound to a board).
        let bound_ids: HashSet<&str> = boards
            .iter()
            .filter_map(|b| b.bound_conversation_id.as_deref())
            .collect();
        let board_by_conv: HashMap<&str, &BoardListEntry> = boards
            .iter()
            .filter_map(|b| b.bound_conversation_id.as_deref().map(|cid| (cid, b)))
            .collect();
        const FALLBACK_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;
        let now = util::now_ms();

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

                if is_authoritative {
                    if let Some(existing) = by_id.get_mut(&cid) {
                        if existing.workspace_cwd.is_empty() && !hint_ws.is_empty() {
                            existing.workspace_cwd = hint_ws;
                        }
                    }
                    continue;
                }

                // Offline fallback mode.
                let is_bound = bound_ids.contains(cid.as_str());
                let transcript_fallback = hint
                    .transcript_path
                    .as_deref()
                    .map(|tp| prefer_compact_transcript_path(Path::new(tp)))
                    .filter(|p| p.is_file())
                    .or_else(|| find_brain_transcript(&cid));
                if transcript_fallback.is_none() && !is_bound {
                    continue;
                }
                if !is_bound && hint_ts > 0 && now.saturating_sub(hint_ts) > FALLBACK_MAX_AGE_MS {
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
                let hint_title = hint
                    .title
                    .filter(|s| !s.trim().is_empty() && !transcript::is_low_signal_title(s))
                    .or_else(|| {
                        hint.fallback_title
                            .filter(|s| !s.trim().is_empty() && !transcript::is_low_signal_title(s))
                    });
                let bound_board_title_override = board_by_conv
                    .get(cid.as_str())
                    .map(|b| b.title.trim())
                    .filter(|t| !t.is_empty() && !transcript::is_low_signal_title(t))
                    .map(ToString::to_string);

                let resolved_title = if is_bound {
                    bound_board_title_override
                        .or(hint_title)
                        .or(prefix_title)
                } else {
                    hint_title.or(prefix_title)
                }
                .or_else(|| {
                    Path::new(&hint_ws)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| cid.chars().take(8).collect());

                by_id.entry(cid.clone()).or_insert_with(|| AgyConversationSummary {
                    conversation_id: cid.clone(),
                    title: resolved_title,
                    workspace_cwd: hint_ws,
                    run_state: hint.run_state,
                    updated_at: hint_ts,
                    pinned: false,
                    native_subagent_count: 0,
                    active_native_count: 0,
                    bound_board_id: None,
                    bound_board_title: None,
                    source: "hint".to_string(),
                });
            }
        }

        // Remove any conversation identified as a child subagent.
        by_id.retain(|cid, _| !child_ids.contains(&cid.to_ascii_lowercase()));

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

        // Annotate bound board metadata (1:1 unique binding).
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

    /// Lists all observed native subagents (live + archived) for `HistorySheet` Native tab.
    pub fn list_native_history(
        &self,
        boards: &[BoardListEntry],
        query: Option<&str>,
    ) -> Vec<HistorySessionMeta> {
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

        // Ensure any conversation present in native/*.state.json or *.events.jsonl is loaded.
        let mut candidate_cids: HashSet<String> = HashSet::new();
        if let Ok(read) = fs::read_dir(self.native_dir()) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(cid) = name.strip_suffix(".state.json") {
                    candidate_cids.insert(cid.to_string());
                } else if let Some(cid) = name.strip_suffix(".events.jsonl") {
                    candidate_cids.insert(cid.to_string());
                }
            }
        }
        for cid in board_by_conv.keys() {
            candidate_cids.insert(cid.clone());
        }
        for cid in candidate_cids {
            let target_bid = board_by_conv
                .get(&cid)
                .map(|(bid, _, _)| bid.as_str())
                .unwrap_or(cid.as_str());
            let _ = self.sync_conversation(&cid, target_bid, None);
        }

        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (cid, state) in guard.iter() {
            let (bid, btitle, bound_title) = match board_by_conv.get(cid) {
                Some((id, t, bt)) => (Some(id.clone()), Some(t.clone()), bt.clone()),
                None => (None, None, None),
            };
            let hint_title = btitle
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    bound_title
                        .filter(|t| !t.trim().is_empty() && !transcript::is_low_signal_title(t))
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
                    (!state.workspace_cwd.is_empty()).then(|| {
                        Path::new(&state.workspace_cwd)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(ToString::to_string)
                    }).flatten()
                })
                .map(|t| util::truncate_chars(t.trim(), 48));
            let handles = state.ensure_unique_handles();
            for entry in &state.entries {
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
            let mut last_native_mtime: u128 = 0;
            let mut last_live_cache_mtime: u128 = 0;
            let mut last_conv_refresh: Option<Instant> = None;
            let mut last_emitted_convs: Vec<AgyConversationSummary> = Vec::new();
            let mut last_emitted_stale: Vec<(String, bool)> = Vec::new();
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

                let cur_mtime = dir_mtime_ns(&this.native_dir());
                let cur_live_mtime = dir_mtime_ns(&this.live_cache_path());
                let dir_changed = cur_mtime != last_native_mtime || cur_live_mtime != last_live_cache_mtime;
                if dir_changed {
                    last_native_mtime = cur_mtime;
                    last_live_cache_mtime = cur_live_mtime;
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
                                entry.bound_conversation_stale = n_mgr.is_conversation_stale(cid);
                                merge_native_into_board_entry(entry, &native_nodes);
                            } else {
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
                    let mut titles_updated = false;
                    for conv in &conversations {
                        if let Some(ref bid) = conv.bound_board_id {
                            if board.update_bound_conversation_title(bid, &conv.title) {
                                titles_updated = true;
                            }
                        }
                    }

                    let refreshed = build_boards(&board, &this);
                    let cur_stale: Vec<(String, bool)> = refreshed
                        .iter()
                        .filter(|b| b.bound_conversation_id.is_some())
                        .map(|b| (b.board_id.clone(), b.bound_conversation_stale))
                        .collect();
                    let stale_changed = cur_stale != last_emitted_stale;

                    if any_board_changed || titles_updated || stale_changed {
                        last_emitted_stale = cur_stale;
                        event_hub.publish(BoardEvent::BoardsUpdated {
                            boards: refreshed,
                            active_board_id: None,
                            active_board_title: None,
                        });
                    }
                    if conversations != last_emitted_convs {
                        last_emitted_convs = conversations.clone();
                        event_hub.publish(BoardEvent::AgyConversationsUpdated { conversations });
                    }
                    last_live_cache_mtime = dir_mtime_ns(&this.live_cache_path());
                }
            }
        })
    }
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
            bound_conversation_stale: false,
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
        let remote = vec![conversation_service::RemoteConversationMeta {
            id: "live-conv".to_string(),
            title: Some("Authoritative Title".to_string()),
            parent_conversation_id: None,
            run_state: Some("RUN_STATE_RUNNING".to_string()),
            updated_at: util::now_ms(),
            pinned: true,
        }];
        let list = mgr.merge_discovered_conversations(Some(remote), "conversation_service", &[]);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].conversation_id, "live-conv");
        assert_eq!(list[0].title, "Authoritative Title");
        assert_eq!(list[0].workspace_cwd, "/repo/live");
        assert!(list[0].pinned);
        assert!(!mgr.is_conversation_stale("live-conv"));
        assert!(mgr.is_conversation_stale("archived-conv"));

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
}
