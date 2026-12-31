use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::domain::{
    AgentNodeSummary, BoardEvent, LiveActivity, NodeDetailStream, NodeStatus, ThinkingEffort,
    TimelineBlock, TimelineItem, TimelineRole, TokenUsage, ToolDiff, UiImageAttachment,
};
use crate::util;

const ACTIVITY_THROTTLE: Duration = Duration::from_millis(200);
const TELEMETRY_THROTTLE: Duration = Duration::from_millis(350);
const MAX_PREVIEW_CHARS: usize = 240;

/// Pure per-node state machine translating `pi --mode rpc` stdout JSON events into
/// `NodeDetailStream` mutations, `AgentNodeSummary` updates, and `BoardEvent` emissions.
#[derive(Debug)]
pub struct PiEventReducer {
    board_id: String,
    stream: NodeDetailStream,
    turn_started_at: Option<i64>,
    stream_started_at: Option<Instant>,
    stream_output_chars: usize,
    turn_base_tokens: u64,
    active_assistant_item_id: Option<String>,
    active_text_block_idx: Option<usize>,
    active_thinking_block_idx: Option<usize>,
    active_thinking_started_at: Option<Instant>,
    active_tool_blocks: HashMap<String, (String, usize)>,
    tool_start_times: HashMap<String, Instant>,
    tool_partial_args: HashMap<String, String>,
    active_bash_item_id: Option<String>,
    active_compaction_item_id: Option<String>,
    pre_compaction_status: Option<NodeStatus>,
    has_turn_error: bool,
    latest_assistant_text: String,
    last_activity_emit: Option<(String, Instant)>,
    last_telemetry_emit: Option<Instant>,
}

impl PiEventReducer {
    pub fn new(board_id: impl Into<String>, node_id: impl Into<String>) -> Self {
        Self::from_stream(
            board_id,
            NodeDetailStream {
                node_id: node_id.into(),
                items: Vec::new(),
                queued_steer: Vec::new(),
                queued_follow_up: Vec::new(),
                revision: 0,
            },
        )
    }

    pub fn from_stream(board_id: impl Into<String>, stream: NodeDetailStream) -> Self {
        let latest_assistant_text = extract_latest_assistant_text(&stream.items);
        Self {
            board_id: board_id.into(),
            stream,
            turn_started_at: None,
            stream_started_at: None,
            stream_output_chars: 0,
            turn_base_tokens: 0,
            active_assistant_item_id: None,
            active_text_block_idx: None,
            active_thinking_block_idx: None,
            active_thinking_started_at: None,
            active_tool_blocks: HashMap::new(),
            tool_start_times: HashMap::new(),
            tool_partial_args: HashMap::new(),
            active_bash_item_id: None,
            active_compaction_item_id: None,
            pre_compaction_status: None,
            has_turn_error: false,
            latest_assistant_text,
            last_activity_emit: None,
            last_telemetry_emit: None,
        }
    }

    pub fn set_board_id(&mut self, board_id: impl Into<String>) {
        self.board_id = board_id.into();
    }

    pub fn stream(&self) -> &NodeDetailStream {
        &self.stream
    }

    pub fn latest_assistant_text(&self) -> &str {
        &self.latest_assistant_text
    }

    pub fn has_active_bash(&self) -> bool {
        self.active_bash_item_id.is_some()
    }

    pub fn clear_queues(&mut self) -> BoardEvent {
        self.stream.queued_steer.clear();
        self.stream.queued_follow_up.clear();
        self.stream.revision = self.stream.revision.saturating_add(1);
        BoardEvent::QueueUpdated {
            board_id: self.board_id.clone(),
            node_id: self.stream.node_id.clone(),
            queued_steer: Vec::new(),
            queued_follow_up: Vec::new(),
            revision: self.stream.revision,
        }
    }

    pub fn clear_stream(&mut self) {
        self.stream.items.clear();
        self.stream.queued_steer.clear();
        self.stream.queued_follow_up.clear();
        self.stream.revision = self.stream.revision.saturating_add(1);
        self.turn_started_at = None;
        self.stream_started_at = None;
        self.stream_output_chars = 0;
        self.turn_base_tokens = 0;
        self.active_assistant_item_id = None;
        self.active_text_block_idx = None;
        self.active_thinking_block_idx = None;
        self.active_thinking_started_at = None;
        self.active_tool_blocks.clear();
        self.tool_start_times.clear();
        self.tool_partial_args.clear();
        self.active_bash_item_id = None;
        self.active_compaction_item_id = None;
        self.pre_compaction_status = None;
        self.has_turn_error = false;
        self.latest_assistant_text.clear();
        self.last_activity_emit = None;
        self.last_telemetry_emit = None;
    }

    /// Immediately appends a user prompt item (with optional image attachments) for responsive UI.
    pub fn push_user_item(
        &mut self,
        text: &str,
        images: &[UiImageAttachment],
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let mut blocks = Vec::new();
        if !text.is_empty() {
            blocks.push(TimelineBlock::Text {
                text: text.to_string(),
            });
        }
        for img in images {
            blocks.push(TimelineBlock::Image {
                mime_type: img.mime_type.clone(),
                data: img.data.clone(),
            });
        }
        if blocks.is_empty() {
            blocks.push(TimelineBlock::Text {
                text: String::new(),
            });
        }
        let item = TimelineItem {
            id: util::uuid_v7(),
            role: TimelineRole::User,
            blocks,
            created_at: now,
            updated_at: now,
            streaming: false,
            model: None,
            error_message: None,
            usage: None,
        };
        let rev = self.push_item(item.clone());
        node.updated_at = now;
        vec![BoardEvent::ItemUpsert {
            board_id: self.board_id.clone(),
            node_id: node.node_id.clone(),
            item,
            revision: rev,
        }]
    }

    /// Appends an inbound or outbound peer-to-peer message block to the node timeline.
    pub fn push_peer_item(
        &mut self,
        direction: &str,
        peer_node_id: &str,
        peer_handle: &str,
        text: &str,
        hop_count: u8,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let item = TimelineItem {
            id: util::uuid_v7(),
            role: TimelineRole::Peer,
            blocks: vec![TimelineBlock::PeerMessage {
                direction: direction.to_string(),
                peer_node_id: peer_node_id.to_string(),
                peer_handle: peer_handle.to_string(),
                text: text.to_string(),
                hop_count,
            }],
            created_at: now,
            updated_at: now,
            streaming: false,
            model: None,
            error_message: None,
            usage: None,
        };
        let rev = self.push_item(item.clone());
        let summary = if direction == "out" {
            format!("Sent peer message to @{}", peer_handle.trim_start_matches('@'))
        } else {
            format!("Received peer message from @{}", peer_handle.trim_start_matches('@'))
        };
        node.activity = LiveActivity::new("peer", summary, now);
        node.updated_at = now;
        vec![
            BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: node.node_id.clone(),
                item,
                revision: rev,
            },
            self.make_node_upsert(node),
        ]
    }

    /// Appends a system notice item (`level`: `"info" | "warning" | "error"`).
    pub fn push_system_notice(
        &mut self,
        level: &str,
        text: &str,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let item = TimelineItem {
            id: util::uuid_v7(),
            role: TimelineRole::System,
            blocks: vec![TimelineBlock::SystemNotice {
                level: level.to_string(),
                text: text.to_string(),
            }],
            created_at: now,
            updated_at: now,
            streaming: false,
            model: None,
            error_message: if level == "error" {
                Some(text.to_string())
            } else {
                None
            },
            usage: None,
        };
        let rev = self.push_item(item.clone());
        node.updated_at = now;
        if level == "error" {
            node.last_error = Some(text.to_string());
        }
        vec![
            BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: node.node_id.clone(),
                item,
                revision: rev,
            },
            self.make_node_upsert(node),
        ]
    }

    /// Starts a live bash timeline item and returns `(item_id, events)`.
    pub fn push_bash_start(
        &mut self,
        command: &str,
        exclude_from_context: bool,
        node: &mut AgentNodeSummary,
    ) -> (String, Vec<BoardEvent>) {
        let now = util::now_ms();
        let item_id = util::uuid_v7();
        let item = TimelineItem {
            id: item_id.clone(),
            role: TimelineRole::Bash,
            blocks: vec![TimelineBlock::Bash {
                command: command.to_string(),
                output: String::new(),
                exit_code: None,
                is_error: false,
                running: true,
                exclude_from_context,
            }],
            created_at: now,
            updated_at: now,
            streaming: true,
            model: None,
            error_message: None,
            usage: None,
        };
        let rev = self.push_item(item.clone());
        self.active_bash_item_id = Some(item_id.clone());
        node.activity = LiveActivity::new(
            "bash",
            format!("Running $ {}", util::truncate_chars(command.trim(), 60)),
            now,
        );
        node.updated_at = now;
        self.last_activity_emit = Some(("bash".to_string(), Instant::now()));
        let events = vec![
            BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: node.node_id.clone(),
                item,
                revision: rev,
            },
            self.make_node_upsert(node),
        ];
        (item_id, events)
    }

    /// Finalizes a live bash timeline item with optional final output and exit status.
    pub fn finish_bash(
        &mut self,
        item_id: &str,
        output: Option<&str>,
        exit_code: Option<i32>,
        is_error: bool,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let mut events = Vec::new();
        let mut cmd_label = String::new();

        if let Some(item) = self.stream.items.iter_mut().find(|i| i.id == item_id) {
            if let Some(TimelineBlock::Bash {
                command,
                output: existing_output,
                exit_code: block_exit,
                is_error: block_err,
                running,
                ..
            }) = item.blocks.first_mut()
            {
                cmd_label = command.clone();
                if let Some(final_out) = output {
                    if !final_out.is_empty() && existing_output.is_empty() {
                        *existing_output = final_out.to_string();
                    } else if let Some(suffix) = final_out.strip_prefix(existing_output.as_str()) {
                        if !suffix.is_empty() {
                            existing_output.push_str(suffix);
                        }
                    }
                }
                *block_exit = exit_code;
                *block_err = is_error;
                *running = false;
            }
            item.streaming = false;
            item.updated_at = now;
            let updated_item = item.clone();
            let rev = self.bump_revision();
            events.push(BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: node.node_id.clone(),
                item: updated_item,
                revision: rev,
            });
        }

        if self.active_bash_item_id.as_deref() == Some(item_id) {
            self.active_bash_item_id = None;
        }

        let summary = if is_error {
            match exit_code {
                Some(code) => format!(
                    "Bash failed (exit {code}): {}",
                    util::truncate_chars(cmd_label.trim(), 48)
                ),
                None => format!(
                    "Bash failed: {}",
                    util::truncate_chars(cmd_label.trim(), 52)
                ),
            }
        } else {
            format!(
                "Finished $ {}",
                util::truncate_chars(cmd_label.trim(), 56)
            )
        };
        node.activity = LiveActivity::new(if is_error { "error" } else { "settled" }, summary, now);
        node.updated_at = now;
        events.push(self.make_node_upsert(node));
        events
    }

    /// Marks any streaming items complete when a node is aborted or its subprocess exits unexpectedly.
    pub fn mark_terminated(
        &mut self,
        status: NodeStatus,
        error: Option<String>,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let mut events = Vec::new();
        events.extend(self.finalize_streaming_items(now, error.as_deref()));

        node.status = status;
        node.finished_at = Some(now);
        node.updated_at = now;
        if let Some(err) = error {
            node.last_error = Some(err.clone());
            node.activity = LiveActivity::new("error", util::truncate_chars(&err, 96), now);
        } else if status == NodeStatus::Aborted {
            node.activity = LiveActivity::new("settled", "Aborted", now);
        } else {
            node.activity = LiveActivity::settled("Idle", now);
        }

        self.active_assistant_item_id = None;
        self.active_text_block_idx = None;
        self.active_thinking_block_idx = None;
        self.active_thinking_started_at = None;
        self.active_bash_item_id = None;
        self.active_compaction_item_id = None;
        self.pre_compaction_status = None;
        self.has_turn_error = false;

        events.push(self.make_node_upsert(node));
        events
    }

    /// Syncs token totals and context percentage from `get_session_stats` response data.
    pub fn apply_session_stats(
        &mut self,
        stats: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let mut changed = false;
        if let Some(total) = stats
            .pointer("/tokens/total")
            .and_then(Value::as_u64)
            .or_else(|| stats.get("totalTokens").and_then(Value::as_u64))
        {
            if total > 0 && total != node.token_total {
                node.token_total = total;
                self.turn_base_tokens = total;
                changed = true;
            }
        }
        if let Some(pct) = stats
            .pointer("/contextUsage/percent")
            .and_then(Value::as_f64)
            .or_else(|| stats.get("contextPercent").and_then(Value::as_f64))
        {
            node.context_pct = Some(pct as f32);
            changed = true;
        }
        if changed {
            node.updated_at = util::now_ms();
            vec![self.make_node_upsert(node)]
        } else {
            Vec::new()
        }
    }

    /// Processes a single `pi --mode rpc` stdout event JSON object, mutating `self.stream` and
    /// `node`, and returning all resulting `BoardEvent`s in strict causal order.
    pub fn apply_rpc_event(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let Some(event_type) = event.get("type").and_then(Value::as_str) else {
            return Vec::new();
        };

        match event_type {
            "agent_start" | "turn_start" => self.handle_turn_start(event_type, node),
            "message_start" => self.handle_message_start(event, node),
            "message_update" => self.handle_message_update(event, node),
            "message_end" => self.handle_message_end(event, node),
            "tool_execution_start" => self.handle_tool_start(event, node),
            "tool_execution_update" => self.handle_tool_update(event, node),
            "tool_execution_end" => self.handle_tool_end(event, node),
            "bash_execution_update" => self.handle_bash_update(event, node),
            "compaction_start" | "auto_compaction_start" => {
                self.handle_compaction_start(event, node)
            }
            "compaction_end" | "auto_compaction_end" => self.handle_compaction_end(event, node),
            "queue_update" => self.handle_queue_update(event, node),
            "thinking_level_changed" => self.handle_thinking_level_changed(event, node),
            "session_info_changed" => self.handle_session_info_changed(event, node),
            "agent_end" => self.handle_agent_end(event, node),
            "agent_settled" => self.handle_agent_settled(event, node),
            _ => Vec::new(),
        }
    }

    fn handle_turn_start(
        &mut self,
        event_type: &str,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        node.status = NodeStatus::Running;
        let should_set_start = node.started_at.is_none() || node.finished_at.is_some();
        let is_fresh_agent_start = event_type == "agent_start" || should_set_start;
        if should_set_start {
            node.started_at = Some(now);
        }
        if is_fresh_agent_start {
            node.finished_at = None;
            node.last_error = None;
            self.has_turn_error = false;
            self.latest_assistant_text.clear();
        }
        // Reset per-turn throughput window so stale tok/s from an earlier turn never lingers.
        self.stream_started_at = None;
        self.stream_output_chars = 0;
        self.turn_base_tokens = node.token_total;
        node.decode_tps = None;
        self.turn_started_at = Some(now);

        let label = if is_fresh_agent_start {
            "Thinking…"
        } else {
            "Analyzing next step…"
        };
        node.activity = LiveActivity::new("thinking", label, now);
        node.updated_at = now;
        let now_inst = Instant::now();
        self.last_activity_emit = Some(("thinking".to_string(), now_inst));
        self.last_telemetry_emit = None;
        vec![self.make_node_upsert(node)]
    }

    fn handle_message_start(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let message = event.get("message");
        let role_str = message
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            .unwrap_or("assistant");

        match role_str {
            "user" => {
                let text = message
                    .map(extract_message_text)
                    .unwrap_or_default();
                if text.is_empty() {
                    return Vec::new();
                }
                // Avoid duplicate if `push_user_item` already appended the exact same user message.
                if let Some(last) = self.stream.items.last() {
                    if last.role == TimelineRole::User && extract_item_text(last) == text {
                        return Vec::new();
                    }
                }
                self.push_user_item(&text, &[], node)
            }
            "assistant" => {
                let model = message
                    .and_then(extract_model_string)
                    .or_else(|| node.model.clone());
                let item_id = util::uuid_v7();
                let item = TimelineItem {
                    id: item_id.clone(),
                    role: TimelineRole::Assistant,
                    blocks: Vec::new(),
                    created_at: now,
                    updated_at: now,
                    streaming: true,
                    model,
                    error_message: None,
                    usage: None,
                };
                let rev = self.push_item(item.clone());
                self.active_assistant_item_id = Some(item_id);
                self.active_text_block_idx = None;
                self.active_thinking_block_idx = None;
                self.latest_assistant_text.clear();
                node.updated_at = now;
                vec![BoardEvent::ItemUpsert {
                    board_id: self.board_id.clone(),
                    node_id: node.node_id.clone(),
                    item,
                    revision: rev,
                }]
            }
            _ => Vec::new(),
        }
    }

    fn handle_message_update(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let Some(ame) = event
            .get("assistantMessageEvent")
            .or_else(|| event.get("assistant_message_event"))
        else {
            return Vec::new();
        };
        let Some(sub_type) = ame.get("type").and_then(Value::as_str) else {
            return Vec::new();
        };

        let mut events = Vec::new();
        let (item_id, created_upsert) = self.ensure_active_assistant_item(event, node, now);
        if let Some(ev) = created_upsert {
            events.push(ev);
        }

        match sub_type {
            "text_start" => {
                let block_idx = {
                    let item = self.find_item_mut(&item_id).expect("active assistant item");
                    item.blocks.push(TimelineBlock::Text {
                        text: String::new(),
                    });
                    item.updated_at = now;
                    item.blocks.len() - 1
                };
                self.active_text_block_idx = Some(block_idx);
                let item_clone = self.find_item(&item_id).unwrap().clone();
                let rev = self.bump_revision();
                events.push(BoardEvent::ItemUpsert {
                    board_id: self.board_id.clone(),
                    node_id: node.node_id.clone(),
                    item: item_clone,
                    revision: rev,
                });
                if let Some(ev) = self.update_activity(node, "streaming", "Streaming response…", now, true) {
                    events.push(ev);
                }
            }
            "text_delta" => {
                let delta = ame
                    .get("delta")
                    .or_else(|| ame.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if delta.is_empty() {
                    return events;
                }
                let block_idx = match self.active_text_block_idx {
                    Some(idx) => idx,
                    None => {
                        let idx = {
                            let item = self.find_item_mut(&item_id).expect("active assistant item");
                            item.blocks.push(TimelineBlock::Text {
                                text: String::new(),
                            });
                            item.blocks.len() - 1
                        };
                        self.active_text_block_idx = Some(idx);
                        let item_clone = self.find_item(&item_id).unwrap().clone();
                        let rev = self.bump_revision();
                        events.push(BoardEvent::ItemUpsert {
                            board_id: self.board_id.clone(),
                            node_id: node.node_id.clone(),
                            item: item_clone,
                            revision: rev,
                        });
                        idx
                    }
                };
                if let Some(item) = self.find_item_mut(&item_id) {
                    if let Some(TimelineBlock::Text { text }) = item.blocks.get_mut(block_idx) {
                        text.push_str(delta);
                    }
                    item.updated_at = now;
                }
                self.latest_assistant_text.push_str(delta);
                self.record_stream_chars(delta.chars().count(), node);
                let rev = self.bump_revision();
                events.push(BoardEvent::ItemDelta {
                    board_id: self.board_id.clone(),
                    node_id: node.node_id.clone(),
                    item_id: item_id.clone(),
                    block_index: block_idx,
                    field: "text".to_string(),
                    delta: delta.to_string(),
                    revision: rev,
                });
                let snippet = last_meaningful_snippet(&self.latest_assistant_text, 64);
                let label = if snippet.is_empty() {
                    "Streaming response…".to_string()
                } else {
                    snippet
                };
                if let Some(ev) = self.update_activity(node, "streaming", &label, now, false) {
                    events.push(ev);
                }
            }
            "text_end" => {
                if let Some(content) = ame.get("content").and_then(Value::as_str) {
                    if let Some(idx) = self.active_text_block_idx {
                        if let Some(item) = self.find_item_mut(&item_id) {
                            if let Some(TimelineBlock::Text { text }) = item.blocks.get_mut(idx) {
                                if text.is_empty() && !content.is_empty() {
                                    *text = content.to_string();
                                    self.latest_assistant_text.push_str(content);
                                }
                            }
                        }
                    }
                }
                self.active_text_block_idx = None;
            }
            "thinking_start" => {
                let block_idx = {
                    let item = self.find_item_mut(&item_id).expect("active assistant item");
                    item.blocks.push(TimelineBlock::Thinking {
                        text: String::new(),
                        collapsed: false,
                        duration_ms: None,
                    });
                    item.updated_at = now;
                    item.blocks.len() - 1
                };
                self.active_thinking_block_idx = Some(block_idx);
                self.active_thinking_started_at = Some(Instant::now());
                let item_clone = self.find_item(&item_id).unwrap().clone();
                let rev = self.bump_revision();
                events.push(BoardEvent::ItemUpsert {
                    board_id: self.board_id.clone(),
                    node_id: node.node_id.clone(),
                    item: item_clone,
                    revision: rev,
                });
                if let Some(ev) = self.update_activity(node, "thinking", "Thinking…", now, true) {
                    events.push(ev);
                }
            }
            "thinking_delta" => {
                let delta = ame
                    .get("delta")
                    .or_else(|| ame.get("thinking"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if delta.is_empty() {
                    return events;
                }
                let mut first_delta = false;
                let block_idx = match self.active_thinking_block_idx {
                    Some(idx) => idx,
                    None => {
                        first_delta = true;
                        let idx = {
                            let item = self.find_item_mut(&item_id).expect("active assistant item");
                            item.blocks.push(TimelineBlock::Thinking {
                                text: String::new(),
                                collapsed: false,
                                duration_ms: None,
                            });
                            item.blocks.len() - 1
                        };
                        self.active_thinking_block_idx = Some(idx);
                        self.active_thinking_started_at = Some(Instant::now());
                        let item_clone = self.find_item(&item_id).unwrap().clone();
                        let rev = self.bump_revision();
                        events.push(BoardEvent::ItemUpsert {
                            board_id: self.board_id.clone(),
                            node_id: node.node_id.clone(),
                            item: item_clone,
                            revision: rev,
                        });
                        idx
                    }
                };
                let snippet = {
                    let item = self.find_item_mut(&item_id).expect("active assistant item");
                    let mut current_text = String::new();
                    if let Some(TimelineBlock::Thinking { text, .. }) = item.blocks.get_mut(block_idx)
                    {
                        if text.is_empty() {
                            first_delta = true;
                        }
                        text.push_str(delta);
                        current_text = text.clone();
                    }
                    item.updated_at = now;
                    last_meaningful_snippet(&current_text, 64)
                };
                self.record_stream_chars(delta.chars().count(), node);
                let rev = self.bump_revision();
                events.push(BoardEvent::ItemDelta {
                    board_id: self.board_id.clone(),
                    node_id: node.node_id.clone(),
                    item_id: item_id.clone(),
                    block_index: block_idx,
                    field: "thinking".to_string(),
                    delta: delta.to_string(),
                    revision: rev,
                });
                let summary = if snippet.is_empty() {
                    "Thinking…".to_string()
                } else {
                    format!("Thinking: {snippet}")
                };
                if let Some(ev) = self.update_activity(node, "thinking", &summary, now, first_delta) {
                    events.push(ev);
                }
            }
            "thinking_end" => {
                let elapsed_ms = self
                    .active_thinking_started_at
                    .take()
                    .map(|t| (t.elapsed().as_millis() as u64).max(1));
                if let Some(idx) = self.active_thinking_block_idx.take() {
                    if let Some(item) = self.find_item_mut(&item_id) {
                        if let Some(TimelineBlock::Thinking {
                            collapsed,
                            duration_ms,
                            ..
                        }) = item.blocks.get_mut(idx)
                        {
                            *collapsed = true;
                            if duration_ms.is_none() {
                                *duration_ms = elapsed_ms;
                            }
                        }
                        item.updated_at = now;
                        let item_clone = item.clone();
                        let rev = self.bump_revision();
                        events.push(BoardEvent::ItemUpsert {
                            board_id: self.board_id.clone(),
                            node_id: node.node_id.clone(),
                            item: item_clone,
                            revision: rev,
                        });
                    }
                }
            }
            "toolcall_start" => {
                let (tool_call_id, tool_name, args) = extract_toolcall_info(ame);
                let call_id = tool_call_id.unwrap_or_else(util::uuid_v7);
                let name = tool_name.unwrap_or_else(|| "tool".to_string());
                let file_path = extract_file_path(&args);
                let diff = extract_tool_diff(&name, &args, file_path.as_deref());

                if !self.active_tool_blocks.contains_key(&call_id) {
                    let block_idx = {
                        let item = self.find_item_mut(&item_id).expect("active assistant item");
                        item.blocks.push(TimelineBlock::ToolCall {
                            tool_call_id: call_id.clone(),
                            tool_name: name.clone(),
                            args,
                            result: None,
                            is_error: false,
                            duration_ms: None,
                            diff,
                            file_path,
                            status: "running".to_string(),
                        });
                        item.updated_at = now;
                        item.blocks.len() - 1
                    };
                    self.active_tool_blocks
                        .insert(call_id.clone(), (item_id.clone(), block_idx));
                }
                let item_clone = self.find_item(&item_id).unwrap().clone();
                let rev = self.bump_revision();
                events.push(BoardEvent::ItemUpsert {
                    board_id: self.board_id.clone(),
                    node_id: node.node_id.clone(),
                    item: item_clone,
                    revision: rev,
                });
                let summary = format!("Calling {name}…");
                if let Some(ev) = self.update_activity(node, "tool", &summary, now, true) {
                    events.push(ev);
                }
            }
            "toolcall_delta" => {
                let (tool_call_id, _, _) = extract_toolcall_info(ame);
                let delta = ame.get("delta").and_then(Value::as_str).unwrap_or("");
                if !delta.is_empty() {
                    if let Some(call_id) = tool_call_id {
                        self.tool_partial_args
                            .entry(call_id)
                            .or_default()
                            .push_str(delta);
                    }
                    self.record_stream_chars(delta.chars().count(), node);
                }
            }
            "toolcall_end" => {
                let (tool_call_id, tool_name, mut args) = extract_toolcall_info(ame);
                if let Some(call_id) = tool_call_id {
                    if args.is_null() || args == json!({}) {
                        if let Some(raw_json) = self.tool_partial_args.remove(&call_id) {
                            if let Ok(parsed) = serde_json::from_str::<Value>(&raw_json) {
                                args = parsed;
                            }
                        }
                    } else {
                        self.tool_partial_args.remove(&call_id);
                    }

                    let name = tool_name.unwrap_or_else(|| "tool".to_string());
                    let file_path = extract_file_path(&args);
                    let diff = extract_tool_diff(&name, &args, file_path.as_deref());

                    if let Some((owner_item_id, block_idx)) =
                        self.active_tool_blocks.get(&call_id).cloned()
                    {
                        if let Some(item) = self.find_item_mut(&owner_item_id) {
                            if let Some(TimelineBlock::ToolCall {
                                tool_name: block_name,
                                args: block_args,
                                diff: block_diff,
                                file_path: block_path,
                                ..
                            }) = item.blocks.get_mut(block_idx)
                            {
                                if !name.is_empty() {
                                    *block_name = name.clone();
                                }
                                if !args.is_null() {
                                    *block_args = args.clone();
                                }
                                if file_path.is_some() {
                                    *block_path = file_path.clone();
                                }
                                if diff.is_some() {
                                    *block_diff = diff;
                                }
                            }
                            item.updated_at = now;
                            let item_clone = item.clone();
                            let rev = self.bump_revision();
                            events.push(BoardEvent::ItemUpsert {
                                board_id: self.board_id.clone(),
                                node_id: node.node_id.clone(),
                                item: item_clone,
                                revision: rev,
                            });
                        }
                    }
                    let summary = format_tool_activity(&name, &args, file_path.as_deref());
                    if let Some(ev) = self.update_activity(node, "tool", &summary, now, true) {
                        events.push(ev);
                    }
                }
            }
            _ => {}
        }

        events
    }

    fn handle_message_end(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let message = event.get("message");
        let role_str = message
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            .unwrap_or("assistant");

        if role_str != "assistant" {
            return Vec::new();
        }

        let mut events = Vec::new();
        let (item_id, created_upsert) = self.ensure_active_assistant_item(event, node, now);
        if let Some(ev) = created_upsert {
            events.push(ev);
        }

        let usage = message.and_then(extract_token_usage);
        let error_msg = message
            .and_then(|m| m.get("errorMessage").or_else(|| m.get("error_message")))
            .or_else(|| event.get("errorMessage").or_else(|| event.get("error_message")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if let Some(ref u) = usage {
            node.token_total = self.turn_base_tokens.saturating_add(u.total);
            self.turn_base_tokens = node.token_total;
            if u.output > 0 {
                if let Some(started) = self.stream_started_at {
                    let secs = started.elapsed().as_secs_f32();
                    if secs >= 0.05 {
                        node.decode_tps = Some((u.output as f32 / secs * 10.0).round() / 10.0);
                    }
                }
            }
        }

        if let Some(pct) = message
            .and_then(|m| {
                m.get("contextPercent")
                    .or_else(|| m.get("contextPct"))
                    .or_else(|| m.pointer("/usage/contextPercent"))
                    .or_else(|| m.pointer("/usage/contextPct"))
            })
            .or_else(|| event.get("contextPercent").or_else(|| event.get("contextPct")))
            .and_then(Value::as_f64)
        {
            node.context_pct = Some(pct as f32);
        }

        if let Some(ref err) = error_msg {
            self.has_turn_error = true;
            node.last_error = Some(err.clone());
        }

        let extracted_fallback_text = message.map(extract_message_text).unwrap_or_default();

        let mut updated_final_text: Option<String> = None;
        let mut completed_item: Option<TimelineItem> = None;

        let elapsed_thinking_ms = self
            .active_thinking_started_at
            .take()
            .map(|t| (t.elapsed().as_millis() as u64).max(1));
        if let Some(item) = self.find_item_mut(&item_id) {
            // Hydrate text block if response arrived non-streamed.
            let current_text = extract_item_text(item);
            if current_text.trim().is_empty() && !extracted_fallback_text.trim().is_empty() {
                item.blocks.push(TimelineBlock::Text {
                    text: extracted_fallback_text.clone(),
                });
            }
            for block in &mut item.blocks {
                if let TimelineBlock::Thinking {
                    collapsed,
                    duration_ms,
                    ..
                } = block
                {
                    *collapsed = true;
                    if duration_ms.is_none() && elapsed_thinking_ms.is_some() {
                        *duration_ms = elapsed_thinking_ms;
                    }
                }
            }
            item.streaming = false;
            item.updated_at = now;
            if usage.is_some() {
                item.usage = usage;
            }
            if error_msg.is_some() {
                item.error_message = error_msg.clone();
            }

            let final_text = extract_item_text(item);
            if !final_text.trim().is_empty() {
                node.conclusion_preview =
                    Some(util::clean_markdown_snippet(&final_text, MAX_PREVIEW_CHARS));
                updated_final_text = Some(final_text);
            }

            completed_item = Some(item.clone());
        }

        if let Some(text) = updated_final_text {
            self.latest_assistant_text = text;
        }
        if let Some(item_clone) = completed_item {
            let rev = self.bump_revision();
            events.push(BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: node.node_id.clone(),
                item: item_clone,
                revision: rev,
            });
        }

        self.active_assistant_item_id = None;
        self.active_text_block_idx = None;
        self.active_thinking_block_idx = None;
        self.active_thinking_started_at = None;
        node.updated_at = now;
        events.push(self.make_node_upsert(node));
        events
    }

    fn handle_tool_start(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let tool_call_id = event
            .get("toolCallId")
            .or_else(|| event.get("tool_call_id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(util::uuid_v7);
        let tool_name = event
            .get("toolName")
            .or_else(|| event.get("tool_name"))
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_string();
        let args = event
            .get("args")
            .or_else(|| event.get("arguments"))
            .cloned()
            .unwrap_or_else(|| json!({}));

        let file_path = extract_file_path(&args);
        let diff = extract_tool_diff(&tool_name, &args, file_path.as_deref());
        self.tool_start_times
            .insert(tool_call_id.clone(), Instant::now());

        let mut events = Vec::new();
        let owner_item_id = if let Some((existing_item_id, block_idx)) =
            self.active_tool_blocks.get(&tool_call_id).cloned()
        {
            if let Some(item) = self.find_item_mut(&existing_item_id) {
                if let Some(TimelineBlock::ToolCall {
                    tool_name: bn,
                    args: ba,
                    diff: bd,
                    file_path: bp,
                    status,
                    ..
                }) = item.blocks.get_mut(block_idx)
                {
                    *bn = tool_name.clone();
                    *ba = args.clone();
                    if diff.is_some() {
                        *bd = diff;
                    }
                    if file_path.is_some() {
                        *bp = file_path.clone();
                    }
                    *status = "running".to_string();
                }
                item.updated_at = now;
            }
            existing_item_id
        } else {
            let (item_id, created_upsert) = self.ensure_active_assistant_item(event, node, now);
            if let Some(ev) = created_upsert {
                events.push(ev);
            }
            let block_idx = {
                let item = self.find_item_mut(&item_id).expect("active assistant item");
                item.blocks.push(TimelineBlock::ToolCall {
                    tool_call_id: tool_call_id.clone(),
                    tool_name: tool_name.clone(),
                    args: args.clone(),
                    result: None,
                    is_error: false,
                    duration_ms: None,
                    diff,
                    file_path: file_path.clone(),
                    status: "running".to_string(),
                });
                item.updated_at = now;
                item.blocks.len() - 1
            };
            self.active_tool_blocks
                .insert(tool_call_id.clone(), (item_id.clone(), block_idx));
            item_id
        };

        if let Some(item) = self.find_item(&owner_item_id).cloned() {
            let rev = self.bump_revision();
            events.push(BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: node.node_id.clone(),
                item,
                revision: rev,
            });
        }

        let summary = format_tool_activity(&tool_name, &args, file_path.as_deref());
        let kind = if tool_name.eq_ignore_ascii_case("bash")
            || tool_name.eq_ignore_ascii_case("powershell")
        {
            "bash"
        } else if tool_name.starts_with("peer_") {
            "peer"
        } else {
            "tool"
        };
        if let Some(ev) = self.update_activity(node, kind, &summary, now, true) {
            events.push(ev);
        }
        events
    }

    fn handle_tool_update(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let Some(tool_call_id) = event
            .get("toolCallId")
            .or_else(|| event.get("tool_call_id"))
            .and_then(Value::as_str)
        else {
            return Vec::new();
        };
        let Some((owner_item_id, block_idx)) = self.active_tool_blocks.get(tool_call_id).cloned()
        else {
            return Vec::new();
        };
        let partial_val = event
            .get("partialResult")
            .or_else(|| event.get("partial_result"))
            .unwrap_or(&Value::Null);
        let partial_text = extract_tool_result_text(partial_val);
        if partial_text.is_empty() {
            return Vec::new();
        }

        let delta = if let Some(item) = self.find_item_mut(&owner_item_id) {
            item.updated_at = now;
            if let Some(TimelineBlock::ToolCall { result, .. }) = item.blocks.get_mut(block_idx) {
                let existing = result.get_or_insert_with(String::new);
                if let Some(suffix) = partial_text.strip_prefix(existing.as_str()) {
                    let delta = suffix.to_string();
                    existing.push_str(&delta);
                    delta
                } else {
                    existing.push_str(&partial_text);
                    partial_text
                }
            } else {
                return Vec::new();
            }
        } else {
            return Vec::new();
        };

        if delta.is_empty() {
            return Vec::new();
        }

        let rev = self.bump_revision();
        vec![BoardEvent::ItemDelta {
            board_id: self.board_id.clone(),
            node_id: node.node_id.clone(),
            item_id: owner_item_id,
            block_index: block_idx,
            field: "tool_partial".to_string(),
            delta,
            revision: rev,
        }]
    }

    fn handle_tool_end(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let tool_call_id = event
            .get("toolCallId")
            .or_else(|| event.get("tool_call_id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let tool_name = event
            .get("toolName")
            .or_else(|| event.get("tool_name"))
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let is_error = event
            .get("isError")
            .or_else(|| event.get("is_error"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let duration_ms = event
            .get("durationMs")
            .or_else(|| event.get("duration_ms"))
            .and_then(Value::as_u64)
            .or_else(|| {
                self.tool_start_times
                    .remove(tool_call_id)
                    .map(|t| t.elapsed().as_millis() as u64)
            });
        // Ensure timer entry is always removed even when durationMs was supplied.
        self.tool_start_times.remove(tool_call_id);

        let result_val = event.get("result").unwrap_or(&Value::Null);
        let result_text = extract_tool_result_text(result_val);
        let unified_diff = result_val
            .pointer("/details/diff")
            .or_else(|| result_val.get("diff"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut events = Vec::new();
        let mut recorded_path: Option<String> = None;

        if let Some((owner_item_id, block_idx)) = self.active_tool_blocks.get(tool_call_id).cloned()
        {
            if let Some(item) = self.find_item_mut(&owner_item_id) {
                if let Some(TimelineBlock::ToolCall {
                    result,
                    is_error: block_err,
                    duration_ms: block_dur,
                    diff,
                    file_path,
                    status,
                    ..
                }) = item.blocks.get_mut(block_idx)
                {
                    if !result_text.is_empty() || result.is_none() {
                        *result = Some(result_text);
                    }
                    *block_err = is_error;
                    *block_dur = duration_ms;
                    *status = if is_error {
                        "error".to_string()
                    } else {
                        "done".to_string()
                    };
                    if let Some(unified) = unified_diff {
                        match diff {
                            Some(d) => d.unified = Some(unified),
                            None => {
                                *diff = Some(ToolDiff {
                                    before: None,
                                    after: None,
                                    unified: Some(unified),
                                    file_path: file_path.clone(),
                                });
                            }
                        }
                    }
                    recorded_path = file_path.clone();
                }
                item.updated_at = now;
                let item_clone = item.clone();
                let rev = self.bump_revision();
                events.push(BoardEvent::ItemUpsert {
                    board_id: self.board_id.clone(),
                    node_id: node.node_id.clone(),
                    item: item_clone,
                    revision: rev,
                });
            }
        }

        if !is_error
            && (tool_name.eq_ignore_ascii_case("edit") || tool_name.eq_ignore_ascii_case("write"))
        {
            if let Some(path) = recorded_path {
                if !path.is_empty() && !node.touched_files.iter().any(|p| p == &path) {
                    node.touched_files.push(path);
                }
            }
        }

        let summary = if is_error {
            format!("Tool {tool_name} failed")
        } else {
            format!("Finished {tool_name}")
        };
        if let Some(ev) = self.update_activity(
            node,
            if is_error { "error" } else { "tool" },
            &summary,
            now,
            true,
        ) {
            events.push(ev);
        }
        events
    }

    fn handle_bash_update(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let delta = event
            .get("delta")
            .or_else(|| event.get("output"))
            .or_else(|| event.get("chunk"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if delta.is_empty() {
            return Vec::new();
        }

        let mut events = Vec::new();
        let item_id = match self.active_bash_item_id.clone() {
            Some(id) => id,
            None => {
                let cmd = event
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("bash");
                let (id, start_events) = self.push_bash_start(cmd, false, node);
                events.extend(start_events);
                id
            }
        };

        let mut cmd_text = String::new();
        if let Some(item) = self.find_item_mut(&item_id) {
            if let Some(TimelineBlock::Bash {
                command, output, ..
            }) = item.blocks.first_mut()
            {
                output.push_str(delta);
                cmd_text = command.clone();
            }
            item.updated_at = now;
        }

        let rev = self.bump_revision();
        events.push(BoardEvent::ItemDelta {
            board_id: self.board_id.clone(),
            node_id: node.node_id.clone(),
            item_id,
            block_index: 0,
            field: "output".to_string(),
            delta: delta.to_string(),
            revision: rev,
        });

        let summary = format!("Running $ {}", util::truncate_chars(cmd_text.trim(), 60));
        if let Some(ev) = self.update_activity(node, "bash", &summary, now, false) {
            events.push(ev);
        }
        events
    }

    fn handle_compaction_start(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        if node.status != NodeStatus::Compacting {
            self.pre_compaction_status = Some(node.status);
        }
        node.status = NodeStatus::Compacting;
        let tokens_before = event
            .get("tokensBefore")
            .or_else(|| event.get("tokens_before"))
            .and_then(Value::as_u64);
        let item_id = util::uuid_v7();
        let item = TimelineItem {
            id: item_id.clone(),
            role: TimelineRole::System,
            blocks: vec![TimelineBlock::Compaction {
                summary: "Compacting session context…".to_string(),
                tokens_before,
                tokens_after: None,
                in_progress: true,
            }],
            created_at: now,
            updated_at: now,
            streaming: true,
            model: None,
            error_message: None,
            usage: None,
        };
        let rev = self.push_item(item.clone());
        self.active_compaction_item_id = Some(item_id);
        node.activity = LiveActivity::new("thinking", "Compacting context…", now);
        node.updated_at = now;
        vec![
            BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: node.node_id.clone(),
                item,
                revision: rev,
            },
            self.make_node_upsert(node),
        ]
    }

    fn handle_compaction_end(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        if node.status == NodeStatus::Compacting {
            node.status = self.pre_compaction_status.take().unwrap_or(NodeStatus::Idle);
        }
        let summary_text = event
            .pointer("/result/summary")
            .or_else(|| event.get("summary"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Session context compacted")
            .to_string();
        let tokens_before = event
            .pointer("/result/tokensBefore")
            .or_else(|| event.get("tokensBefore"))
            .or_else(|| event.get("tokens_before"))
            .and_then(Value::as_u64);
        let tokens_after = event
            .pointer("/result/tokensAfter")
            .or_else(|| event.get("tokensAfter"))
            .or_else(|| event.get("tokens_after"))
            .and_then(Value::as_u64);

        let item = if let Some(item_id) = self.active_compaction_item_id.take() {
            if let Some(existing) = self.find_item_mut(&item_id) {
                if let Some(TimelineBlock::Compaction {
                    summary,
                    tokens_before: tb,
                    tokens_after: ta,
                    in_progress,
                }) = existing.blocks.first_mut()
                {
                    *summary = summary_text;
                    if tokens_before.is_some() {
                        *tb = tokens_before;
                    }
                    *ta = tokens_after;
                    *in_progress = false;
                }
                existing.streaming = false;
                existing.updated_at = now;
                existing.clone()
            } else {
                TimelineItem {
                    id: util::uuid_v7(),
                    role: TimelineRole::System,
                    blocks: vec![TimelineBlock::Compaction {
                        summary: summary_text,
                        tokens_before,
                        tokens_after,
                        in_progress: false,
                    }],
                    created_at: now,
                    updated_at: now,
                    streaming: false,
                    model: None,
                    error_message: None,
                    usage: None,
                }
            }
        } else {
            let new_item = TimelineItem {
                id: util::uuid_v7(),
                role: TimelineRole::System,
                blocks: vec![TimelineBlock::Compaction {
                    summary: summary_text,
                    tokens_before,
                    tokens_after,
                    in_progress: false,
                }],
                created_at: now,
                updated_at: now,
                streaming: false,
                model: None,
                error_message: None,
                usage: None,
            };
            self.stream.items.push(new_item.clone());
            new_item
        };

        let rev = self.bump_revision();
        node.activity = LiveActivity::new("settled", "Context compacted", now);
        node.updated_at = now;
        vec![
            BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: node.node_id.clone(),
                item,
                revision: rev,
            },
            self.make_node_upsert(node),
        ]
    }

    fn handle_queue_update(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let steering = extract_string_array(
            event
                .get("steering")
                .or_else(|| event.get("queuedSteer"))
                .or_else(|| event.get("queued_steer")),
        );
        let follow_up = extract_string_array(
            event
                .get("followUp")
                .or_else(|| event.get("follow_up"))
                .or_else(|| event.get("queuedFollowUp"))
                .or_else(|| event.get("queued_follow_up")),
        );
        self.stream.queued_steer = steering.clone();
        self.stream.queued_follow_up = follow_up.clone();
        let rev = self.bump_revision();
        node.updated_at = util::now_ms();
        vec![BoardEvent::QueueUpdated {
            board_id: self.board_id.clone(),
            node_id: node.node_id.clone(),
            queued_steer: steering,
            queued_follow_up: follow_up,
            revision: rev,
        }]
    }

    fn handle_thinking_level_changed(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let raw = event
            .get("level")
            .or_else(|| event.get("thinkingLevel"))
            .or_else(|| event.get("thinking_level"))
            .and_then(Value::as_str);
        if let Some(level) = raw.and_then(ThinkingEffort::parse) {
            node.thinking = Some(level);
            node.updated_at = util::now_ms();
            return vec![self.make_node_upsert(node)];
        }
        Vec::new()
    }

    fn handle_session_info_changed(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let mut changed = false;
        if let Some(title) = event
            .get("name")
            .or_else(|| event.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            node.title = title.to_string();
            changed = true;
        }
        if let Some(session_file) = event
            .get("sessionFile")
            .or_else(|| event.get("session_file"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            node.session_file = Some(session_file.to_string());
            changed = true;
        }
        if let Some(session_id) = event
            .get("sessionId")
            .or_else(|| event.get("session_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            node.session_id = session_id.to_string();
            changed = true;
        }
        if let Some(model) = extract_model_string(event) {
            node.brand = util::classify_brand(&model);
            node.model = Some(model);
            changed = true;
        }
        if changed {
            node.updated_at = util::now_ms();
            vec![self.make_node_upsert(node)]
        } else {
            Vec::new()
        }
    }

    fn handle_agent_end(&mut self, event: &Value, node: &mut AgentNodeSummary) -> Vec<BoardEvent> {
        // Capture any error message or final assistant text from `agent_end`, without
        // prematurely flipping `status` before `agent_settled` arrives.
        if let Some(err) = event
            .get("errorMessage")
            .or_else(|| event.get("error"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.has_turn_error = true;
            node.last_error = Some(err.to_string());
        }
        Vec::new()
    }

    fn handle_agent_settled(
        &mut self,
        event: &Value,
        node: &mut AgentNodeSummary,
    ) -> Vec<BoardEvent> {
        let now = util::now_ms();
        let aborted = event
            .get("aborted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(err) = event
            .get("errorMessage")
            .or_else(|| event.get("error"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.has_turn_error = true;
            node.last_error = Some(err.to_string());
        }

        let mut events = self.finalize_streaming_items(now, None);

        let latest_text = if !self.latest_assistant_text.trim().is_empty() {
            self.latest_assistant_text.clone()
        } else {
            extract_latest_assistant_text(&self.stream.items)
        };
        if !latest_text.trim().is_empty() {
            self.latest_assistant_text = latest_text.clone();
            node.conclusion_preview =
                Some(util::clean_markdown_snippet(&latest_text, MAX_PREVIEW_CHARS));
        }

        if aborted {
            node.status = NodeStatus::Aborted;
            node.activity = LiveActivity::new("settled", "Aborted", now);
        } else if self.has_turn_error {
            node.status = NodeStatus::Error;
            let err_summary = node
                .last_error
                .as_deref()
                .map(|e| util::truncate_chars(e, 96))
                .unwrap_or_else(|| "Turn failed".to_string());
            node.activity = LiveActivity::new("error", err_summary, now);
        } else {
            node.status = NodeStatus::Idle;
            let settled_summary = if !node.touched_files.is_empty() {
                let count = node.touched_files.len();
                format!(
                    "Settled · {count} {} changed",
                    if count == 1 { "file" } else { "files" }
                )
            } else {
                "Settled".to_string()
            };
            node.activity = LiveActivity::settled(settled_summary, now);
        }

        node.finished_at = Some(now);
        node.updated_at = now;
        self.active_assistant_item_id = None;
        self.active_text_block_idx = None;
        self.active_thinking_block_idx = None;
        self.active_thinking_started_at = None;
        self.active_compaction_item_id = None;
        self.pre_compaction_status = None;
        self.has_turn_error = false;
        self.stream_started_at = None;
        self.stream_output_chars = 0;

        events.push(self.make_node_upsert(node));
        events
    }

    fn ensure_active_assistant_item(
        &mut self,
        event: &Value,
        node: &AgentNodeSummary,
        now: i64,
    ) -> (String, Option<BoardEvent>) {
        if let Some(id) = self.active_assistant_item_id.clone() {
            if self.find_item(&id).is_some() {
                return (id, None);
            }
        }
        let model = event
            .get("message")
            .and_then(extract_model_string)
            .or_else(|| node.model.clone());
        let item_id = util::uuid_v7();
        let item = TimelineItem {
            id: item_id.clone(),
            role: TimelineRole::Assistant,
            blocks: Vec::new(),
            created_at: now,
            updated_at: now,
            streaming: true,
            model,
            error_message: None,
            usage: None,
        };
        let rev = self.push_item(item.clone());
        self.active_assistant_item_id = Some(item_id.clone());
        self.active_text_block_idx = None;
        self.active_thinking_block_idx = None;
        self.active_thinking_started_at = None;
        self.latest_assistant_text.clear();
        let ev = BoardEvent::ItemUpsert {
            board_id: self.board_id.clone(),
            node_id: node.node_id.clone(),
            item,
            revision: rev,
        };
        (item_id, Some(ev))
    }

    fn finalize_streaming_items(&mut self, now: i64, error: Option<&str>) -> Vec<BoardEvent> {
        let elapsed_thinking_ms = self
            .active_thinking_started_at
            .take()
            .map(|t| (t.elapsed().as_millis() as u64).max(1));
        let mut events = Vec::new();
        let mut updated_indices = Vec::new();
        for (idx, item) in self.stream.items.iter_mut().enumerate() {
            if item.streaming {
                item.streaming = false;
                item.updated_at = now;
                if let Some(err) = error {
                    if item.error_message.is_none() {
                        item.error_message = Some(err.to_string());
                    }
                }
                for block in &mut item.blocks {
                    match block {
                        TimelineBlock::Thinking {
                            collapsed,
                            duration_ms,
                            ..
                        } => {
                            *collapsed = true;
                            if duration_ms.is_none() && elapsed_thinking_ms.is_some() {
                                *duration_ms = elapsed_thinking_ms;
                            }
                        }
                        TimelineBlock::Bash { running, .. } => *running = false,
                        TimelineBlock::Compaction { in_progress, .. } => *in_progress = false,
                        TimelineBlock::ToolCall { status, .. } if status == "running" => {
                            *status = if error.is_some() {
                                "error".to_string()
                            } else {
                                "done".to_string()
                            };
                        }
                        _ => {}
                    }
                }
                updated_indices.push(idx);
            }
        }
        for idx in updated_indices {
            let rev = self.bump_revision();
            let item = self.stream.items[idx].clone();
            events.push(BoardEvent::ItemUpsert {
                board_id: self.board_id.clone(),
                node_id: self.stream.node_id.clone(),
                item,
                revision: rev,
            });
        }
        events
    }

    fn record_stream_chars(&mut self, chars: usize, node: &mut AgentNodeSummary) {
        if chars == 0 {
            return;
        }
        let now = Instant::now();
        let started = *self.stream_started_at.get_or_insert(now);
        self.stream_output_chars = self.stream_output_chars.saturating_add(chars);
        let est_total = self
            .turn_base_tokens
            .saturating_add((self.stream_output_chars / 4) as u64);
        if est_total > node.token_total {
            node.token_total = est_total;
        }
        let secs = started.elapsed().as_secs_f32();
        if secs >= 0.15 {
            let est_tokens = (self.stream_output_chars as f32) / 4.0;
            node.decode_tps = Some((est_tokens / secs * 10.0).round() / 10.0);
        }
    }

    fn update_activity(
        &mut self,
        node: &mut AgentNodeSummary,
        kind: &str,
        summary: &str,
        now_ms: i64,
        force: bool,
    ) -> Option<BoardEvent> {
        let kind_changed = node.activity.kind != kind;
        let summary_changed = node.activity.summary != summary;
        node.activity = LiveActivity::new(kind, summary, now_ms);
        node.updated_at = now_ms;

        let now_inst = Instant::now();
        let telemetry_due = matches!(kind, "streaming" | "thinking")
            && self
                .last_telemetry_emit
                .map_or(true, |t| now_inst.duration_since(t) >= TELEMETRY_THROTTLE);
        let should_emit = force
            || kind_changed
            || telemetry_due
            || match &self.last_activity_emit {
                None => true,
                Some((prev_kind, prev_inst)) => {
                    prev_kind != kind
                        || (summary_changed && now_inst.duration_since(*prev_inst) >= ACTIVITY_THROTTLE)
                }
            };

        if should_emit {
            self.last_activity_emit = Some((kind.to_string(), now_inst));
            self.last_telemetry_emit = Some(now_inst);
            Some(self.make_node_upsert(node))
        } else {
            None
        }
    }

    fn push_item(&mut self, item: TimelineItem) -> u64 {
        self.stream.items.push(item);
        self.bump_revision()
    }

    fn bump_revision(&mut self) -> u64 {
        self.stream.revision = self.stream.revision.saturating_add(1);
        self.stream.revision
    }

    fn find_item(&self, item_id: &str) -> Option<&TimelineItem> {
        self.stream.items.iter().rev().find(|i| i.id == item_id)
    }

    fn find_item_mut(&mut self, item_id: &str) -> Option<&mut TimelineItem> {
        self.stream.items.iter_mut().rev().find(|i| i.id == item_id)
    }

    fn make_node_upsert(&self, node: &AgentNodeSummary) -> BoardEvent {
        BoardEvent::NodeUpsert {
            board_id: self.board_id.clone(),
            node: node.clone(),
        }
    }
}

fn extract_model_string(val: &Value) -> Option<String> {
    let model_val = val.get("model")?;
    if let Some(s) = model_val.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(obj) = model_val.as_object() {
        let provider = obj
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let id = obj
            .get("id")
            .or_else(|| obj.get("modelId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !provider.is_empty() && !id.is_empty() {
            return Some(format!("{provider}/{id}"));
        }
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    None
}

fn extract_token_usage(message: &Value) -> Option<TokenUsage> {
    let u = message.get("usage")?;
    let input = u
        .get("input")
        .or_else(|| u.get("inputTokens"))
        .or_else(|| u.get("prompt_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = u
        .get("output")
        .or_else(|| u.get("outputTokens"))
        .or_else(|| u.get("completion_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read = u
        .get("cacheRead")
        .or_else(|| u.get("cache_read"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = u
        .get("cacheWrite")
        .or_else(|| u.get("cache_write"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = u
        .get("totalTokens")
        .or_else(|| u.get("total"))
        .or_else(|| u.get("total_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(input + output + cache_read + cache_write);
    if total == 0 && input == 0 && output == 0 {
        return None;
    }
    Some(TokenUsage {
        input,
        output,
        cache_read,
        cache_write,
        total,
    })
}

fn extract_message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => {
            let mut out = String::new();
            for block in arr {
                let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "text" {
                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                        if !out.is_empty() && !t.is_empty() {
                            out.push('\n');
                        }
                        out.push_str(t);
                    }
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn extract_item_text(item: &TimelineItem) -> String {
    let mut out = String::new();
    for block in &item.blocks {
        if let TimelineBlock::Text { text } = block {
            if !text.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
    }
    out
}

fn extract_latest_assistant_text(items: &[TimelineItem]) -> String {
    for item in items.iter().rev() {
        if item.role == TimelineRole::Assistant {
            let text = extract_item_text(item);
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    String::new()
}

fn extract_toolcall_info(ame: &Value) -> (Option<String>, Option<String>, Value) {
    let direct_tc = ame.get("toolCall").or_else(|| ame.get("tool_call"));
    let indexed_tc = ame.get("contentIndex").and_then(Value::as_u64).and_then(|idx| {
        ame.pointer("/partial/content")
            .and_then(Value::as_array)
            .and_then(|arr| arr.get(idx as usize))
    });
    let tc = direct_tc.or(indexed_tc);

    let id = tc
        .and_then(|t| t.get("id"))
        .or_else(|| ame.get("toolCallId"))
        .or_else(|| ame.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let name = tc
        .and_then(|t| t.get("name"))
        .or_else(|| ame.get("toolName"))
        .or_else(|| ame.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let args = tc
        .and_then(|t| t.get("arguments").or_else(|| t.get("args")))
        .or_else(|| ame.get("arguments").or_else(|| ame.get("args")))
        .cloned()
        .unwrap_or_else(|| json!({}));

    (id, name, args)
}

fn extract_file_path(args: &Value) -> Option<String> {
    for key in ["path", "file_path", "filePath", "file", "target_file"] {
        if let Some(s) = args.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_tool_diff(tool_name: &str, args: &Value, file_path: Option<&str>) -> Option<ToolDiff> {
    let lower = tool_name.to_ascii_lowercase();
    if lower == "edit" {
        let before = args
            .get("oldText")
            .or_else(|| args.get("old_text"))
            .or_else(|| args.get("old_string"))
            .or_else(|| args.get("before"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let after = args
            .get("newText")
            .or_else(|| args.get("new_text"))
            .or_else(|| args.get("new_string"))
            .or_else(|| args.get("after"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if before.is_some() || after.is_some() {
            return Some(ToolDiff {
                before,
                after,
                unified: None,
                file_path: file_path.map(str::to_string),
            });
        }
    } else if lower == "write" {
        let after = args
            .get("content")
            .or_else(|| args.get("text"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if after.is_some() {
            return Some(ToolDiff {
                before: None,
                after,
                unified: None,
                file_path: file_path.map(str::to_string),
            });
        }
    }
    None
}

fn extract_tool_result_text(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let mut out = String::new();
            for item in items {
                let chunk = extract_tool_result_text(item);
                if !chunk.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&chunk);
                }
            }
            out
        }
        Value::Object(map) => {
            if let Some(content) = map.get("content") {
                return extract_tool_result_text(content);
            }
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                return text.to_string();
            }
            if let Some(out) = map.get("output").and_then(Value::as_str) {
                return out.to_string();
            }
            serde_json::to_string_pretty(val).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

fn format_tool_activity(tool_name: &str, args: &Value, file_path: Option<&str>) -> String {
    let lower = tool_name.to_ascii_lowercase();
    let short_path = file_path.map(|p| util::truncate_chars(p, 56));
    match lower.as_str() {
        "read" => match short_path {
            Some(p) => format!("Reading {p}"),
            None => "Reading file".to_string(),
        },
        "edit" => match short_path {
            Some(p) => format!("Editing {p}"),
            None => "Editing file".to_string(),
        },
        "write" => match short_path {
            Some(p) => format!("Writing {p}"),
            None => "Writing file".to_string(),
        },
        "grep" => {
            if let Some(pat) = args.get("pattern").and_then(Value::as_str) {
                format!("Searching {}", util::truncate_chars(pat, 48))
            } else {
                "Searching codebase".to_string()
            }
        }
        "find" | "ls" => match short_path {
            Some(p) => format!("Scanning {p}"),
            None => format!("Running {tool_name}"),
        },
        "bash" | "powershell" => {
            if let Some(cmd) = args.get("command").and_then(Value::as_str) {
                format!("Running $ {}", util::truncate_chars(cmd.trim(), 56))
            } else {
                format!("Running {tool_name}")
            }
        }
        "peer_send" => {
            if let Some(target) = args.get("target").and_then(Value::as_str) {
                format!("Messaging @{}", target.trim_start_matches('@'))
            } else {
                "Messaging peer".to_string()
            }
        }
        "peer_read" => {
            if let Some(target) = args.get("target").and_then(Value::as_str) {
                format!("Reading @{}", target.trim_start_matches('@'))
            } else {
                "Reading peer".to_string()
            }
        }
        "peer_list" => "Listing board peers".to_string(),
        "subagent_spawn" => "Spawning subagent".to_string(),
        "subagent_wait" => "Waiting for subagent".to_string(),
        _ => format!("Running {tool_name}"),
    }
}

fn last_meaningful_snippet(text: &str, max_chars: usize) -> String {
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    util::truncate_chars(line, max_chars)
}

fn extract_string_array(val: Option<&Value>) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.get("message").and_then(Value::as_str).map(str::to_string))
                .or_else(|| v.get("text").and_then(Value::as_str).map(str::to_string))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AgentRole, ExecMode, ParentKind, ProviderBrand};

    fn sample_node() -> AgentNodeSummary {
        AgentNodeSummary {
            node_id: "node-1".to_string(),
            board_id: "board-1".to_string(),
            handle: "gpt".to_string(),
            handle_locked: false,
            title: "gpt".to_string(),
            task_brief: "Audit parser".to_string(),
            parent: ParentKind::Agy,
            depth: 0,
            role: Some(AgentRole::Worker),
            mode: ExecMode::Write,
            brand: ProviderBrand::Openai,
            model: Some("openai/gpt-5".to_string()),
            thinking: Some(ThinkingEffort::High),
            cwd: "/tmp".to_string(),
            worktree: None,
            session_id: "sid-1".to_string(),
            session_file: None,
            status: NodeStatus::Idle,
            docked_to_agy: false,
            activity: LiveActivity::settled("Ready", 1),
            conclusion_preview: None,
            touched_files: vec![],
            diff_stat: None,
            interventions: vec![],
            context_from: vec![],
            started_at: None,
            finished_at: None,
            created_at: 1,
            updated_at: 1,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine: crate::domain::NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        }
    }

    #[test]
    fn reducer_handles_full_streaming_turn_with_tool_diff_and_settlement() {
        let mut node = sample_node();
        let mut reducer = PiEventReducer::new("board-1", "node-1");

        let evs = reducer.apply_rpc_event(&json!({"type": "agent_start"}), &mut node);
        assert_eq!(node.status, NodeStatus::Running);
        assert!(node.started_at.is_some());
        assert_eq!(evs.len(), 1);

        let evs = reducer.apply_rpc_event(
            &json!({"type": "message_start", "message": {"role": "assistant"}}),
            &mut node,
        );
        assert!(matches!(evs[0], BoardEvent::ItemUpsert { .. }));

        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_start"}}),
            &mut node,
        );
        let evs = reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_delta", "delta": "Checking lock order"}}),
            &mut node,
        );
        assert!(evs
            .iter()
            .any(|e| matches!(e, BoardEvent::ItemDelta { field, delta, .. } if field == "thinking" && delta == "Checking lock order")));
        assert!(node.activity.summary.contains("Checking lock order"));

        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_end"}}),
            &mut node,
        );

        reducer.apply_rpc_event(
            &json!({
                "type": "tool_execution_start",
                "toolCallId": "tc-1",
                "toolName": "edit",
                "args": {
                    "path": "src/lib.rs",
                    "oldText": "let x = 1;",
                    "newText": "let x = 2;"
                }
            }),
            &mut node,
        );
        assert_eq!(node.activity.kind, "tool");
        assert_eq!(node.activity.summary, "Editing src/lib.rs");

        let partial_evs = reducer.apply_rpc_event(
            &json!({
                "type": "tool_execution_update",
                "toolCallId": "tc-1",
                "toolName": "edit",
                "partialResult": "Applying patch..."
            }),
            &mut node,
        );
        assert!(partial_evs
            .iter()
            .any(|e| matches!(e, BoardEvent::ItemDelta { field, .. } if field == "tool_partial")));

        reducer.apply_rpc_event(
            &json!({
                "type": "tool_execution_end",
                "toolCallId": "tc-1",
                "toolName": "edit",
                "result": {
                    "content": [{"type": "text", "text": "Edited src/lib.rs"}],
                    "details": {"diff": "-let x = 1;\n+let x = 2;"}
                },
                "isError": false,
                "durationMs": 37
            }),
            &mut node,
        );
        assert_eq!(node.touched_files, vec!["src/lib.rs".to_string()]);

        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "text_start"}}),
            &mut node,
        );
        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Updated x to 2."}}),
            &mut node,
        );
        reducer.apply_rpc_event(
            &json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "usage": {"input": 100, "output": 42, "totalTokens": 142},
                    "contextPercent": 12.5
                }
            }),
            &mut node,
        );
        assert_eq!(node.token_total, 142);
        assert_eq!(node.context_pct, Some(12.5));

        reducer.apply_rpc_event(&json!({"type": "agent_settled", "aborted": false}), &mut node);
        assert_eq!(node.status, NodeStatus::Idle);
        assert_eq!(node.conclusion_preview.as_deref(), Some("Updated x to 2."));
        assert_eq!(node.activity.summary, "Settled · 1 file changed");

        // Verify ToolCall block preserved before/after/unified diff and duration.
        let item = &reducer.stream().items[0];
        assert!(!item.streaming);
        let tc = item
            .blocks
            .iter()
            .find_map(|b| match b {
                TimelineBlock::ToolCall {
                    diff,
                    duration_ms,
                    status,
                    file_path,
                    ..
                } => Some((diff, duration_ms, status, file_path)),
                _ => None,
            })
            .expect("tool call block");
        assert_eq!(*tc.1, Some(37));
        assert_eq!(tc.2, "done");
        assert_eq!(tc.3.as_deref(), Some("src/lib.rs"));
        let diff = tc.0.as_ref().expect("tool diff");
        assert_eq!(diff.before.as_deref(), Some("let x = 1;"));
        assert_eq!(diff.after.as_deref(), Some("let x = 2;"));
        assert_eq!(diff.unified.as_deref(), Some("-let x = 1;\n+let x = 2;"));
    }

    #[test]
    fn reducer_handles_bash_compaction_queue_and_session_metadata_events() {
        let mut node = sample_node();
        let mut reducer = PiEventReducer::new("board-1", "node-1");

        let (bash_id, start_evs) = reducer.push_bash_start("cargo test", false, &mut node);
        assert_eq!(start_evs.len(), 2);
        assert_eq!(node.activity.kind, "bash");

        let delta_evs = reducer.apply_rpc_event(
            &json!({"type": "bash_execution_update", "delta": "running 3 tests\n"}),
            &mut node,
        );
        assert!(delta_evs
            .iter()
            .any(|e| matches!(e, BoardEvent::ItemDelta { field, delta, .. } if field == "output" && delta == "running 3 tests\n")));

        reducer.finish_bash(&bash_id, Some("running 3 tests\nok\n"), Some(0), false, &mut node);
        match &reducer.stream().items[0].blocks[0] {
            TimelineBlock::Bash {
                output,
                exit_code,
                running,
                ..
            } => {
                assert_eq!(output, "running 3 tests\nok\n");
                assert_eq!(*exit_code, Some(0));
                assert!(!running);
            }
            other => panic!("expected bash block, got {other:?}"),
        }

        // Compaction lifecycle
        node.status = NodeStatus::Running;
        reducer.apply_rpc_event(
            &json!({"type": "compaction_start", "tokensBefore": 80000}),
            &mut node,
        );
        assert_eq!(node.status, NodeStatus::Compacting);
        reducer.apply_rpc_event(
            &json!({"type": "compaction_end", "result": {"summary": "Kept key context", "tokensAfter": 12000}}),
            &mut node,
        );
        assert_eq!(node.status, NodeStatus::Running);

        // Queue update
        let q_evs = reducer.apply_rpc_event(
            &json!({"type": "queue_update", "steering": ["focus on bus.rs"], "followUp": ["run tests"]}),
            &mut node,
        );
        assert!(matches!(q_evs[0], BoardEvent::QueueUpdated { .. }));
        assert_eq!(reducer.stream().queued_steer, vec!["focus on bus.rs"]);
        assert_eq!(reducer.stream().queued_follow_up, vec!["run tests"]);

        // Thinking + session info
        reducer.apply_rpc_event(
            &json!({"type": "thinking_level_changed", "level": "xhigh"}),
            &mut node,
        );
        assert_eq!(node.thinking, Some(ThinkingEffort::Xhigh));

        reducer.apply_rpc_event(
            &json!({"type": "session_info_changed", "name": "Parser Audit", "sessionFile": "/tmp/s.jsonl"}),
            &mut node,
        );
        assert_eq!(node.title, "Parser Audit");
        assert_eq!(node.session_file.as_deref(), Some("/tmp/s.jsonl"));

        // Aborted settlement
        reducer.apply_rpc_event(&json!({"type": "agent_settled", "aborted": true}), &mut node);
        assert_eq!(node.status, NodeStatus::Aborted);
    }

    #[test]
    fn reducer_resets_latest_assistant_text_between_turns() {
        let mut node = sample_node();
        let mut reducer = PiEventReducer::new("board-1", "node-1");

        // Turn 1
        reducer.apply_rpc_event(&json!({"type": "agent_start"}), &mut node);
        reducer.apply_rpc_event(
            &json!({"type": "message_start", "message": {"role": "assistant"}}),
            &mut node,
        );
        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Turn 1 answer"}}),
            &mut node,
        );
        reducer.apply_rpc_event(
            &json!({"type": "message_end", "message": {"role": "assistant"}}),
            &mut node,
        );
        reducer.apply_rpc_event(&json!({"type": "agent_settled", "aborted": false}), &mut node);
        assert_eq!(reducer.latest_assistant_text(), "Turn 1 answer");

        // Turn 2 must not concatenate Turn 1 answer!
        reducer.apply_rpc_event(&json!({"type": "agent_start"}), &mut node);
        reducer.apply_rpc_event(
            &json!({"type": "message_start", "message": {"role": "assistant"}}),
            &mut node,
        );
        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Turn 2 answer"}}),
            &mut node,
        );
        assert_eq!(node.activity.kind, "streaming");
        assert_eq!(reducer.latest_assistant_text(), "Turn 2 answer");
        // Subsequent turn_start inside a multi-turn tool loop resets decode_tps & activity
        node.decode_tps = Some(12.5);
        reducer.apply_rpc_event(&json!({"type": "turn_start"}), &mut node);
        assert_eq!(node.decode_tps, None);
        assert_eq!(node.activity.kind, "thinking");
        assert_ne!(node.activity.summary, "Starting turn…");
        reducer.apply_rpc_event(
            &json!({"type": "message_end", "message": {"role": "assistant"}}),
            &mut node,
        );
        reducer.apply_rpc_event(&json!({"type": "agent_settled", "aborted": false}), &mut node);
        assert_eq!(reducer.latest_assistant_text(), "Turn 2 answer");
        assert_eq!(node.conclusion_preview.as_deref(), Some("Turn 2 answer"));
    }

    #[test]
    fn reducer_emits_telemetry_on_unchanged_summary_after_throttle() {
        let mut node = sample_node();
        let mut reducer = PiEventReducer::new("board-1", "node-1");

        reducer.apply_rpc_event(&json!({"type": "agent_start"}), &mut node);
        let first = reducer.update_activity(&mut node, "streaming", "Responding…", util::now_ms(), true);
        assert!(first.is_some());

        // Immediately after, unchanged summary must be throttled.
        let immediate = reducer.update_activity(&mut node, "streaming", "Responding…", util::now_ms(), false);
        assert!(immediate.is_none());

        // Simulate elapsed time >= TELEMETRY_THROTTLE.
        reducer.last_telemetry_emit = Some(Instant::now() - Duration::from_millis(400));
        let due = reducer.update_activity(&mut node, "streaming", "Responding…", util::now_ms(), false);
        assert!(matches!(due, Some(BoardEvent::NodeUpsert { .. })));
    }

    #[test]
    fn reducer_reconciles_live_estimated_tokens_without_double_counting() {
        let mut node = sample_node();
        node.token_total = 100;
        let mut reducer = PiEventReducer::new("board-1", "node-1");

        reducer.apply_rpc_event(&json!({"type": "agent_start"}), &mut node);
        reducer.apply_rpc_event(
            &json!({"type": "message_start", "message": {"role": "assistant"}}),
            &mut node,
        );
        // 40 chars -> +10 estimated tokens -> 110 live
        reducer.apply_rpc_event(
            &json!({
                "type": "message_update",
                "assistantMessageEvent": {"type": "text_delta", "delta": "1234567890123456789012345678901234567890"}
            }),
            &mut node,
        );
        assert_eq!(node.token_total, 110);

        // message_end reports exact total usage=50 for this turn -> base(100) + 50 = 150 (NOT 110 + 50).
        reducer.apply_rpc_event(
            &json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "usage": {"input": 30, "output": 20, "totalTokens": 50}
                }
            }),
            &mut node,
        );
        assert_eq!(node.token_total, 150);

        // Authoritative session stats can also reconcile downward if heuristic overestimated.
        let evs = reducer.apply_session_stats(&json!({"tokens": {"total": 142}, "contextUsage": {"percent": 14.5}}), &mut node);
        assert_eq!(node.token_total, 142);
        assert_eq!(node.context_pct, Some(14.5));
        assert_eq!(evs.len(), 1);
    }

    #[test]
    fn timer_preserves_spawn_start_freezes_finished_at_and_resets_next_turn() {
        let mut node = sample_node();
        node.status = NodeStatus::Spawning;
        node.started_at = Some(12_345);
        node.finished_at = None;
        let mut reducer = PiEventReducer::new("board-1", "node-1");

        // agent_start must NOT overwrite an already-set dispatch started_at
        reducer.apply_rpc_event(&json!({"type": "agent_start"}), &mut node);
        assert_eq!(node.started_at, Some(12_345));
        assert_eq!(node.finished_at, None);

        // agent_settled freezes finished_at
        reducer.apply_rpc_event(&json!({"type": "agent_settled", "aborted": false}), &mut node);
        assert_eq!(node.status, NodeStatus::Idle);
        let frozen = node.finished_at.expect("finished_at must be set on agent_settled");
        assert!(frozen >= 12_345);

        // Starting a subsequent turn after settlement resets started_at and clears finished_at
        reducer.apply_rpc_event(&json!({"type": "agent_start"}), &mut node);
        assert_eq!(node.finished_at, None);
        assert!(node.started_at.unwrap_or(0) >= frozen);
    }

    #[test]
    fn thinking_block_captures_duration_ms_on_end() {
        let mut node = sample_node();
        let mut reducer = PiEventReducer::new("board-1", "node-1");

        reducer.apply_rpc_event(&json!({"type": "agent_start"}), &mut node);
        reducer.apply_rpc_event(
            &json!({"type": "message_start", "message": {"role": "assistant"}}),
            &mut node,
        );
        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_start"}}),
            &mut node,
        );
        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_delta", "delta": "Analyzing diff"}}),
            &mut node,
        );
        reducer.apply_rpc_event(
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_end"}}),
            &mut node,
        );

        let block = reducer.stream().items[0]
            .blocks
            .iter()
            .find_map(|b| match b {
                TimelineBlock::Thinking {
                    collapsed,
                    duration_ms,
                    text,
                } => Some((*collapsed, *duration_ms, text.as_str())),
                _ => None,
            })
            .expect("thinking block");
        assert!(block.0);
        assert!(block.1.unwrap_or(0) >= 1);
        assert_eq!(block.2, "Analyzing diff");
    }
}
