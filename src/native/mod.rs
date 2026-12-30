pub mod transcript;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::board::BoardManager;
use crate::domain::{
    AgentNodeSummary, BoardEvent, ExecMode, LiveActivity, NativeNodeMeta, NodeDetailStream,
    NodeEngine, NodeStatus, ParentKind, ProviderBrand, TimelineBlock, TimelineItem, TimelineRole,
};
use crate::engine::EventHub;
use crate::native::transcript::{
    derive_child_transcript_path, file_fingerprint, read_new_complete_lines, ChildTranscriptState,
    ParentTranscriptState,
};
use crate::util;

pub const NATIVE_NODE_PREFIX: &str = "agy-native:";
const WATCHER_INTERVAL: Duration = Duration::from_millis(1500);

pub fn is_native_node_id(node_id: &str) -> bool {
    node_id.trim().starts_with(NATIVE_NODE_PREFIX)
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
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookHintFile {
    #[serde(default)]
    transcript_path: Option<String>,
    #[serde(default)]
    workspace_cwd: Option<String>,
}

#[derive(Debug, Clone)]
struct NativeEntry {
    node_id: String,
    hook_tool_call_id: Option<String>,
    step_idx: Option<u64>,
    subagent_type: String,
    role_label: Option<String>,
    model: Option<String>,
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
    events_offset: u64,
    events_inode: u64,
    events_mtime_ns: u128,
    events_len: u64,
    parent_transcript: ParentTranscriptState,
    parent_available: bool,
    parent_degraded_reason: Option<String>,
    consumed_invokes: HashSet<usize>,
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

    fn build_summary(&self, entry: &NativeEntry, handle: String) -> AgentNodeSummary {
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

        let model = entry
            .child_state
            .model
            .clone()
            .or_else(|| entry.model.clone());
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
            NodeStatus::Spawning => LiveActivity::new("thinking", "Launching native subagent…", entry.updated_at),
            NodeStatus::Running => LiveActivity::new("thinking", "Running natively…", entry.updated_at),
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
            board_id: self.conv_id.clone(),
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
}

impl NativeManager {
    pub fn open(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            convs: RwLock::new(HashMap::new()),
        }
    }

    fn native_dir(&self) -> PathBuf {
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

    fn load_persisted_state(&self, conv_id: &str, state: &mut ConversationNativeState) {
        if let Ok(raw) = fs::read_to_string(self.state_path(conv_id)) {
            if let Ok(saved) = serde_json::from_str::<PersistedNativeState>(&raw) {
                state.dismissed_keys = saved.dismissed_keys;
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
        if state.transcript_path.is_none() {
            if let Ok(raw) = fs::read_to_string(self.hint_path(conv_id)) {
                if let Ok(hint) = serde_json::from_str::<HookHintFile>(&raw) {
                    state.transcript_path = hint.transcript_path.filter(|s| !s.trim().is_empty());
                    if state.workspace_cwd.is_empty() {
                        if let Some(ws) = hint.workspace_cwd.filter(|s| !s.trim().is_empty()) {
                            state.workspace_cwd = ws;
                        }
                    }
                    state.state_dirty = true;
                }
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
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&persisted) {
            let _ = util::atomic_write_file(&self.state_path(&state.conv_id), &bytes);
        }
    }

    /// Synchronizes one conversation's hook event log, parent transcript, and optional child transcripts.
    pub fn sync_board(&self, board_id: &str, workspace_cwd: Option<&str>) -> NativeSyncDelta {
        let conv_id = board_id.trim();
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

        // Refresh transcript hint if still missing.
        if state.transcript_path.is_none() {
            if let Ok(raw) = fs::read_to_string(self.hint_path(conv_id)) {
                if let Ok(hint) = serde_json::from_str::<HookHintFile>(&raw) {
                    if let Some(tp) = hint.transcript_path.filter(|s| !s.trim().is_empty()) {
                        state.transcript_path = Some(tp);
                        state.state_dirty = true;
                    }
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

        // 2. Read official parent transcript incrementally (links child UUIDs, replies, and backfills).
        if let Some(ref tp) = state.transcript_path.clone() {
            let parent_path = Path::new(tp);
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

        // 3. Optional read-only child transcript enhancement (skipped when parent is unavailable to avoid split-brain).
        let parent_tp_opt = state.transcript_path.clone();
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
            let Some(ref parent_tp) = parent_tp_opt else {
                entry.child_data_source = "hooks_only".to_string();
                entry.child_degraded_reason = Some("Parent transcript unavailable".to_string());
                continue;
            };
            let Some(child_path) = derive_child_transcript_path(Path::new(parent_tp), child_id) else {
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
                    // Conservative completion check: only settle from child transcript when no newer send_message arrived.
                    if !entry.killed
                        && entry.status.is_active()
                        && entry.child_state.last_planner_done_no_tools
                        && entry.child_state.last_event_ts >= entry.last_sent_ts
                    {
                        entry.status = NodeStatus::Idle;
                        entry.finished_at = Some(entry.child_state.last_event_ts);
                    }
                }
                Err(reason) => {
                    entry.child_data_source = "parent_only".to_string();
                    entry.child_degraded_reason = Some(reason);
                }
            }
        }

        if state.state_dirty {
            self.save_persisted_state(state);
            state.state_dirty = false;
        }

        // 4. Diff summaries & detail revisions to emit minimal UI updates.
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
            let summary = state.build_summary(entry, handle);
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
                delta.upserts.push((conv_id.to_string(), summary.clone()));
                entry.last_summary = Some(summary);
                delta.board_changed = true;
            }
            if let Some(item) = last_item {
                delta
                    .detail_changed
                    .push((conv_id.to_string(), entry.node_id.clone(), item, detail_rev));
            }
            entry.last_detail_rev = detail_rev;
        }

        delta
    }

    /// Returns visible projected native nodes and hidden native node count for `board_id`.
    pub fn visible_nodes_for_board(&self, board_id: &str) -> (Vec<AgentNodeSummary>, usize) {
        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get(board_id.trim()) else {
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
            visible.push(state.build_summary(entry, handle));
        }
        (visible, hidden)
    }

    /// Returns whether `board_id` has any non-hidden native subagents (or hook events waiting).
    pub fn has_visible_nodes(&self, board_id: &str) -> bool {
        let (visible, _) = self.visible_nodes_for_board(board_id);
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

    /// Finds a native node summary and its detail stream by `(board_id, node_id)`.
    pub fn load_detail(
        &self,
        board_id: Option<&str>,
        node_id: &str,
    ) -> Result<(AgentNodeSummary, NodeDetailStream), String> {
        let guard = self.convs.read().unwrap_or_else(|e| e.into_inner());
        let candidates: Vec<&ConversationNativeState> = match board_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(bid) => guard.get(bid).into_iter().collect(),
            None => guard.values().collect(),
        };
        for state in candidates {
            if let Some(entry) = state.entries.iter().find(|e| e.node_id == node_id) {
                let handles = state.ensure_unique_handles();
                let handle = handles
                    .get(&entry.node_id)
                    .cloned()
                    .unwrap_or_else(|| "subagent".to_string());
                return Ok((state.build_summary(entry, handle), state.build_detail(entry)));
            }
        }
        Err(format!("Native subagent `{node_id}` not found"))
    }

    /// Locally hides one native subagent node without touching AGY data.
    pub fn hide_node(&self, board_id: &str, node_id: &str) -> Result<bool, String> {
        let conv_id = board_id.trim();
        let mut guard = self.convs.write().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get_mut(conv_id) else {
            return Err(format!("Native state for board `{conv_id}` not found"));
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

    /// Locally hides all settled visible native nodes on `board_id`, returning the hidden count.
    pub fn hide_settled(&self, board_id: &str) -> usize {
        let conv_id = board_id.trim();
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

    /// Restores all locally hidden native nodes on `board_id`, returning the restored count.
    pub fn restore_hidden(&self, board_id: &str) -> usize {
        let conv_id = board_id.trim();
        let mut guard = self.convs.write().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get_mut(conv_id) else {
            return 0;
        };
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

    /// Spawns a zero-idle-overhead watcher that syncs existing Pi boards only when a UI panel is open.
    pub fn spawn_watcher(
        self: &Arc<Self>,
        board: Arc<BoardManager>,
        event_hub: Arc<EventHub>,
        active_hint: Arc<RwLock<Option<String>>>,
        mut stop_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(WATCHER_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if !event_hub.has_live_panel_poller() {
                            continue;
                        }
                        let mut targets: Vec<(String, String)> = board
                            .list_boards()
                            .into_iter()
                            .filter(|b| !b.pending)
                            .map(|b| (b.board_id, b.workspace_cwd))
                            .collect();
                        if let Some(hint) = active_hint.read().unwrap_or_else(|e| e.into_inner()).clone() {
                            if !hint.starts_with("pending-") && targets.iter().all(|(id, _)| id != &hint) {
                                if let Some(snap) = board.get_snapshot(&hint) {
                                    targets.push((snap.board_id, snap.workspace_cwd));
                                }
                            }
                        }
                        if targets.is_empty() {
                            continue;
                        }
                        let mgr = Arc::clone(&this);
                        let deltas = tokio::task::spawn_blocking(move || {
                            let mut out = Vec::new();
                            for (bid, cwd) in targets {
                                let d = mgr.sync_board(&bid, Some(&cwd));
                                if !d.upserts.is_empty() || !d.detail_changed.is_empty() || d.board_changed {
                                    out.push(d);
                                }
                            }
                            out
                        })
                        .await
                        .unwrap_or_default();

                        let mut any_board_changed = false;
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
                        if any_board_changed {
                            let mut boards = board.list_boards();
                            for entry in &mut boards {
                                let (native_nodes, _) = this.visible_nodes_for_board(&entry.board_id);
                                merge_native_into_board_entry(entry, &native_nodes);
                            }
                            event_hub.publish(BoardEvent::BoardsUpdated {
                                boards,
                                active_board_id: None,
                                active_board_title: None,
                            });
                        }
                    }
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
            let model = args
                .and_then(|a| a.get("Model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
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
                last_activity: Some(LiveActivity::new("thinking", "Launching native subagent…", ts)),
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
                    entry.last_activity = Some(LiveActivity::new("thinking", "Running natively…", ts));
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
                if !entry.killed && reply.ts >= entry.last_sent_ts && entry.status != NodeStatus::Error {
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
        assert_eq!(vis[0].status, NodeStatus::Idle);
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
        };
        let native_only = vec![make_node("agy-native:1", "cold-joke-teller", NodeEngine::AgyNative, NodeStatus::Running, 900)];
        merge_native_into_board_entry(&mut entry, &native_only);
        assert_eq!(entry.nodes[0].node_id, "pi-1");
        assert_eq!(entry.nodes[1].node_id, "agy-native:1");
    }
}
