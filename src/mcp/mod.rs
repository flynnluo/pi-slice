pub mod format;
pub mod server;
pub mod tools_model;
pub mod tools_ui;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use crate::auth::AuthManager;
use crate::board::{archive, worktree, BoardManager};
use crate::catalog::ModelCatalog;
use crate::domain::{
    AgentNodeSummary, AgentRole, BeamPulse, BoardEvent, BoardListEntry, BoardSnapshot, ExecMode,
    LiveActivity, NodeDetailStream, NodeEngine, NodeStatus, ParentKind, PeerEdge, PullMode,
    ThinkingEffort, TimelineBlock, TimelineRole, UiImageAttachment,
};
use crate::engine::{
    BoxFuture as EngineBoxFuture, EventHub, PiProcessPool, PoolConfig, PoolHooks, SettleOutcome,
};
use crate::native::{self, NativeManager};
use crate::peer::{
    BoxFuture as PeerBoxFuture, PeerBridgeHandler, PeerBridgeServer, PeerCallerContext,
    PeerReadParams, PeerSendParams, SubagentSpawnParams, SubagentWaitParams, MAX_DEPTH,
};
use crate::util;

/// Normalized tool execution result returned by model and UI tool handlers.
#[derive(Debug, Clone)]
pub struct ToolResult {
    pub text: String,
    pub structured_content: Option<Value>,
    pub is_error: bool,
}

impl ToolResult {
    pub fn ok_text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            structured_content: None,
            is_error: false,
        }
    }

    pub fn ok_structured(text: impl Into<String>, structured: Value) -> Self {
        Self {
            text: text.into(),
            structured_content: Some(structured),
            is_error: false,
        }
    }

    pub fn ok_json<T: serde::Serialize>(payload: &T) -> Result<Self, String> {
        let structured =
            serde_json::to_value(payload).map_err(|e| format!("Failed to serialize payload: {e}"))?;
        let text = serde_json::to_string(&structured)
            .map_err(|e| format!("Failed to encode JSON text: {e}"))?;
        Ok(Self {
            text,
            structured_content: Some(structured),
            is_error: false,
        })
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            text: message.into(),
            structured_content: None,
            is_error: true,
        }
    }

    pub fn to_mcp_value(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "content".to_string(),
            json!([{ "type": "text", "text": self.text }]),
        );
        if let Some(ref sc) = self.structured_content {
            obj.insert("structuredContent".to_string(), sc.clone());
        }
        if self.is_error {
            obj.insert("isError".to_string(), Value::Bool(true));
        }
        Value::Object(obj)
    }
}

/// Per-request cancellation and progress context passed into MCP tool handlers.
#[derive(Clone)]
pub struct ToolCallContext {
    cancel_rx: watch::Receiver<bool>,
    progress_token: Option<Value>,
    stdout_tx: mpsc::UnboundedSender<Value>,
}

impl ToolCallContext {
    pub fn new(
        cancel_rx: watch::Receiver<bool>,
        progress_token: Option<Value>,
        stdout_tx: mpsc::UnboundedSender<Value>,
    ) -> Self {
        Self {
            cancel_rx,
            progress_token,
            stdout_tx,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_rx.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.cancel_rx.clone();
        if *rx.borrow() {
            return;
        }
        loop {
            if rx.changed().await.is_err() || *rx.borrow() {
                return;
            }
        }
    }

    pub fn spawn_cancel_oneshot(&self) -> (oneshot::Receiver<()>, tokio::task::JoinHandle<()>) {
        let (tx, rx) = oneshot::channel();
        let mut watch_rx = self.cancel_rx.clone();
        let handle = tokio::spawn(async move {
            if *watch_rx.borrow() {
                let _ = tx.send(());
                return;
            }
            loop {
                if watch_rx.changed().await.is_err() || *watch_rx.borrow() {
                    let _ = tx.send(());
                    return;
                }
            }
        });
        (rx, handle)
    }

    #[allow(dead_code)]
    pub fn send_progress(&self, progress: f64, total: Option<f64>, message: &str) {
        let Some(ref token) = self.progress_token else {
            return;
        };
        let mut params = serde_json::Map::new();
        params.insert("progressToken".to_string(), token.clone());
        params.insert("progress".to_string(), json!(progress));
        if let Some(t) = total {
            params.insert("total".to_string(), json!(t));
        }
        params.insert("message".to_string(), Value::String(message.to_string()));
        let notification = json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": Value::Object(params),
        });
        let _ = self.stdout_tx.send(notification);
    }
}

/// Parameters for spawning a new node on a board.
#[derive(Debug, Clone)]
pub struct SpawnNodeSpec {
    pub board_id: String,
    pub workspace_cwd: String,
    pub parent: ParentKind,
    pub depth: u8,
    pub role: Option<AgentRole>,
    pub mode: Option<ExecMode>,
    pub model: Option<String>,
    pub thinking: Option<ThinkingEffort>,
    pub isolated: bool,
    pub name: Option<String>,
    pub task_brief: String,
    pub initial_prompt: Option<String>,
    pub images: Vec<UiImageAttachment>,
    pub context_from: Vec<String>,
}

/// Prepared node ready to be warmed and prompted concurrently.
pub struct PreparedNode {
    pub node: AgentNodeSummary,
    pub extra_system_prompt: Option<String>,
    pub effective_prompt: Option<String>,
    pub images: Vec<UiImageAttachment>,
}

/// Top-level daemon runtime owning board storage, model catalog, event hub, process pool,
/// and peer bridge server.
pub struct AppRuntime {
    pub board: Arc<BoardManager>,
    pub native: Arc<NativeManager>,
    pub catalog: ModelCatalog,
    pub auth: Arc<AuthManager>,
    pub event_hub: Arc<EventHub>,
    pub pool: Arc<PiProcessPool>,
    pub peer_bridge: Option<Arc<PeerBridgeServer>>,
    pub sessions_dir: PathBuf,
    active_board_hint: Arc<RwLock<Option<String>>>,
    native_watcher_stop: watch::Sender<bool>,
    native_watcher_handle: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    git_snapshots: Arc<StdMutex<HashMap<String, BTreeMap<String, String>>>>,
}

fn is_plugin_install_dir(path: &str) -> bool {
    let norm = path.replace('\\', "/");
    if norm.contains("/.gemini/config/plugins/") {
        return true;
    }
    if let Ok(root) = std::env::var("PLUGIN_ROOT") {
        let r = root.replace('\\', "/");
        let r = r.trim_end_matches('/');
        if !r.is_empty() && (norm == r || norm.starts_with(&format!("{r}/"))) {
            return true;
        }
    }
    false
}

impl AppRuntime {
    /// Initializes all daemon subsystems using standard environment & plugin paths.
    pub async fn start() -> Result<Arc<Self>, String> {
        let data_dir = util::resolve_plugin_data_dir();
        let sessions_dir = util::resolve_pi_sessions_dir();
        Self::start_with_dirs(data_dir, sessions_dir).await
    }

    /// Initializes all daemon subsystems with explicit data & session directories.
    pub async fn start_with_dirs(
        data_dir: PathBuf,
        sessions_dir: PathBuf,
    ) -> Result<Arc<Self>, String> {
        let board = Arc::new(BoardManager::open(data_dir.clone())?);
        let native = Arc::new(NativeManager::open(data_dir.clone()));
        let catalog = ModelCatalog::open(data_dir.clone());
        let auth = Arc::new(AuthManager::new(data_dir));
        let event_hub = Arc::new(EventHub::new());
        let active_board_hint = Arc::new(RwLock::new(None));
        let (native_watcher_stop, native_watcher_rx) = watch::channel(false);
        let git_snapshots: Arc<StdMutex<HashMap<String, BTreeMap<String, String>>>> =
            Arc::new(StdMutex::new(HashMap::new()));

        let hooks = Arc::new(RuntimePoolHooks {
            board: Arc::clone(&board),
            native: Arc::clone(&native),
            event_hub: Arc::clone(&event_hub),
            git_snapshots: Arc::clone(&git_snapshots),
            sessions_dir: sessions_dir.clone(),
        });

        let runtime_cell: Arc<OnceLock<Weak<AppRuntime>>> = Arc::new(OnceLock::new());
        let peer_handler = Arc::new(RuntimePeerHandler {
            runtime: Arc::clone(&runtime_cell),
        });

        let peer_bridge = match PeerBridgeServer::start(peer_handler).await {
            Ok(srv) => Some(srv),
            Err(err) => {
                eprintln!("pi-slice: peer bridge unavailable (continuing without peer IPC): {err}");
                None
            }
        };

        let mut pool_cfg = PoolConfig::default();
        pool_cfg.peer_bridge = peer_bridge.clone();
        let pool = PiProcessPool::new(Arc::clone(&event_hub), hooks, pool_cfg);

        let watcher_handle = native.spawn_watcher(
            Arc::clone(&board),
            Arc::clone(&event_hub),
            Arc::clone(&active_board_hint),
            native_watcher_rx,
        );

        let runtime = Arc::new(Self {
            board,
            native,
            catalog,
            auth,
            event_hub,
            pool,
            peer_bridge,
            sessions_dir,
            active_board_hint,
            native_watcher_stop,
            native_watcher_handle: StdMutex::new(Some(watcher_handle)),
            git_snapshots,
        });

        let _ = runtime_cell.set(Arc::downgrade(&runtime));

        // Kick off non-blocking SWR catalog probe if cache is empty or schema-stale.
        let snap = runtime.catalog.snapshot().await;
        if snap.models.is_empty() || runtime.catalog.needs_refresh().await {
            runtime.spawn_catalog_refresh();
        }

        Ok(runtime)
    }

    /// Spawns a background SWR model catalog refresh that publishes `CatalogUpdated` on success.
    pub fn spawn_catalog_refresh(&self) {
        let catalog = self.catalog.clone();
        let hub = Arc::clone(&self.event_hub);
        tokio::spawn(async move {
            if let Ok(models) = catalog.refresh().await {
                if !models.is_empty() {
                    hub.publish(BoardEvent::CatalogUpdated { models });
                }
            }
        });
    }

    /// Returns a UI-merged board snapshot combining persisted Pi nodes with visible
    /// virtual AGY native subagents (projected via `bound_conversation_id`).
    pub fn get_ui_board_snapshot(&self, board_id: &str) -> Option<BoardSnapshot> {
        let mut snap = self.board.get_snapshot(board_id)?;
        if let Some(ref conv_id) = snap.bound_conversation_id {
            let (native_nodes, hidden_count) =
                self.native.visible_nodes_for_conversation(conv_id, &snap.board_id);
            snap.hidden_native_count = hidden_count;
            let state = self.native.conversation_state(conv_id);
            snap.bound_conversation_state = state;
            snap.bound_conversation_stale = matches!(
                state,
                crate::domain::BoundConversationState::Archived
                    | crate::domain::BoundConversationState::Deleted
            ) || self.native.is_conversation_stale(conv_id);
            if !native_nodes.is_empty() {
                snap.nodes.extend(native_nodes);
            }
        } else {
            snap.hidden_native_count = 0;
            snap.bound_conversation_state = crate::domain::BoundConversationState::Unknown;
            snap.bound_conversation_stale = false;
        }
        native::sort_summaries_pi_first(&mut snap.nodes);
        Some(snap)
    }

    /// Lists existing Pi boards enriched with visible virtual AGY native node previews
    /// mapped via `bound_conversation_id`.
    pub fn list_ui_boards(&self) -> Vec<BoardListEntry> {
        let mut list = self.board.list_boards();
        for entry in &mut list {
            if let Some(ref conv_id) = entry.bound_conversation_id {
                let (native_nodes, _) =
                    self.native.visible_nodes_for_conversation(conv_id, &entry.board_id);
                let state = self.native.conversation_state(conv_id);
                entry.bound_conversation_state = state;
                entry.bound_conversation_stale = matches!(
                    state,
                    crate::domain::BoundConversationState::Archived
                        | crate::domain::BoundConversationState::Deleted
                ) || self.native.is_conversation_stale(conv_id);
                native::merge_native_into_board_entry(entry, &native_nodes);
            } else {
                entry.bound_conversation_state = crate::domain::BoundConversationState::Unknown;
                entry.bound_conversation_stale = false;
            }
        }
        list.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.board_id.cmp(&b.board_id))
        });
        list
    }

    /// Synchronizes all bound boards' native projections on demand (blocking I/O offloaded).
    pub async fn sync_all_bound_boards(&self) -> Vec<native::NativeSyncDelta> {
        let targets: Vec<(String, String, String)> = self
            .board
            .list_boards()
            .into_iter()
            .filter(|b| !b.pending && b.bound_conversation_id.is_some())
            .filter_map(|b| {
                b.bound_conversation_id
                    .map(|cid| (cid, b.board_id, b.workspace_cwd))
            })
            .collect();
        if targets.is_empty() {
            return Vec::new();
        }
        let mgr = Arc::clone(&self.native);
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            for (cid, bid, cwd) in targets {
                let d = mgr.sync_conversation(&cid, &bid, Some(&cwd));
                if !d.upserts.is_empty() || !d.detail_changed.is_empty() || d.board_changed {
                    out.push(d);
                }
            }
            out
        })
        .await
        .unwrap_or_default()
    }

    /// Prunes empty Pi boards while protecting `keep_board_id` and any board bound to a
    /// conversation carrying visible native nodes.
    pub fn prune_empty_boards_preserving_native(
        &self,
        keep_board_id: Option<&str>,
    ) -> Result<usize, String> {
        let empty_candidates: Vec<(String, String, String)> = self
            .board
            .list_boards()
            .into_iter()
            .filter(|b| b.node_count == 0 && !b.pending && keep_board_id != Some(b.board_id.as_str()))
            .filter_map(|b| {
                b.bound_conversation_id
                    .map(|cid| (cid, b.board_id, b.workspace_cwd))
            })
            .collect();
        let mut protected = self.native.protected_board_ids();
        for (cid, bid, cwd) in empty_candidates {
            let _ = self.native.sync_conversation(&cid, &bid, Some(&cwd));
            if self.native.has_visible_nodes(&cid) {
                protected.insert(bid);
            }
        }
        self.board
            .prune_empty_boards_except(keep_board_id, &protected)
    }

    /// Backfills `bound_conversation_title` on any bound board from authoritative conversation
    /// sources only (`conversation_service` / `live_cache`), avoiding workspace-basename pollution.
    pub fn backfill_bound_conversation_titles(
        &self,
        convs: &[crate::domain::AgyConversationSummary],
    ) -> bool {
        let mut changed = false;
        for conv in convs {
            if conv.source == "hint" {
                continue;
            }
            if let Some(ref bid) = conv.bound_board_id {
                if self.board.update_bound_conversation_title(bid, &conv.title) {
                    changed = true;
                }
            }
        }
        changed
    }

    /// Reconciles persisted board archive/delete lifecycle states against the latest AGY snapshot.
    pub fn reconcile_board_lifecycles(&self) -> bool {
        native::reconcile_board_lifecycles(&self.board, &self.native)
    }

    /// Broadcasts the latest AGY conversation discovery list to connected panel pollers.
    pub async fn publish_agy_conversations_updated(&self) -> Vec<crate::domain::AgyConversationSummary> {
        let boards = self.list_ui_boards();
        let conversations = self.native.discover_agy_conversations(&boards).await;
        let titles_changed = self.backfill_bound_conversation_titles(&conversations);
        let lifecycle_changed = self.reconcile_board_lifecycles();
        if titles_changed || lifecycle_changed {
            self.publish_boards_updated(None, None);
        }
        self.event_hub.publish(BoardEvent::AgyConversationsUpdated {
            conversations: conversations.clone(),
        });
        conversations
    }

    /// Returns active worktree paths across all persisted boards (for orphan scanning).
    pub fn active_worktree_paths(&self) -> HashSet<String> {
        let mut paths = HashSet::new();
        for (bid, _, node) in self.board.list_all_board_nodes_for_history() {
            let _ = bid;
            if let Some(ref wt) = node.worktree {
                if !wt.merged_or_cleaned {
                    paths.insert(wt.path.clone());
                }
            }
        }
        paths
    }

    /// Broadcasts the latest global board list to every connected side-pane poller.
    pub fn publish_boards_updated(
        &self,
        active_board_id: Option<&str>,
        active_board_title: Option<&str>,
    ) {
        self.event_hub.publish(BoardEvent::BoardsUpdated {
            boards: self.list_ui_boards(),
            active_board_id: active_board_id.map(ToString::to_string),
            active_board_title: active_board_title.map(ToString::to_string),
        });
    }

    pub fn set_active_board_hint(&self, board_id: &str) {
        let trimmed = board_id.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut guard = self
            .active_board_hint
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(trimmed.to_string());
    }

    pub fn get_active_board_hint(&self) -> Option<String> {
        let guard = self
            .active_board_hint
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard.clone()
    }

    pub fn clear_active_board_hint(&self) {
        let mut guard = self
            .active_board_hint
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    /// Returns a sensible fallback workspace directory when callers omit `workspace_cwd`.
    /// Never falls back to the plugin installation directory (`~/.gemini/config/plugins/...`).
    pub fn fallback_workspace_cwd(&self) -> String {
        if let Ok(cwd) = std::env::current_dir() {
            let s = cwd.to_string_lossy().into_owned();
            if !s.trim().is_empty() && !is_plugin_install_dir(&s) {
                return s;
            }
        }
        for b in self.board.list_boards() {
            let ws = b.workspace_cwd.trim();
            if !ws.is_empty() && ws != "." && !is_plugin_install_dir(ws) {
                return ws.to_string();
            }
        }
        if let Some(ws) = self.native.latest_hint_workspace_cwd() {
            if !is_plugin_install_dir(&ws) {
                return ws;
            }
        }
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(|| ".".to_string())
    }

    /// Opens or claims a conversation board, rebinding active pool slots & peer bridge tokens
    /// and broadcasting `BoardRebound` whenever a matching pending board is claimed.
    pub async fn open_or_claim_board(
        &self,
        conversation_id: &str,
        workspace_cwd: &str,
    ) -> Result<BoardSnapshot, String> {
        let (snapshot, maybe_rebound) =
            self.board.open_or_claim_board(conversation_id, workspace_cwd)?;

        if let Some(rebound) = maybe_rebound {
            if let BoardEvent::BoardRebound {
                ref old_board_id,
                ref new_board_id,
                ..
            } = rebound
            {
                self.pool.rebind_board(old_board_id, new_board_id).await;
            }
            self.event_hub.publish(rebound);
        }

        self.set_active_board_hint(&snapshot.board_id);
        self.publish_boards_updated(None, None);
        Ok(snapshot)
    }

    /// Resolves a board for read/interact tools from explicit `conversation_id`,
    /// `active_board_hint`, or the most recently updated persisted board.
    pub fn resolve_existing_board(&self, conversation_id: Option<&str>) -> Result<BoardSnapshot, String> {
        if let Some(cid) = conversation_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(snap) = self.board.find_board_by_conversation(cid) {
                return Ok(snap);
            }
            if let Some(snap) = self.board.get_snapshot(cid) {
                return Ok(snap);
            }
            return Err(format!("No board found for conversation `{cid}`"));
        }

        if let Some(hint) = self.get_active_board_hint() {
            if let Some(snap) = self.board.get_snapshot(&hint) {
                return Ok(snap);
            }
        }

        if let Some(first) = self.board.list_boards().first() {
            if let Some(snap) = self.board.get_snapshot(&first.board_id) {
                return Ok(snap);
            }
        }

        Err("No active Pi Slice board found. Call `pi_open` or `pi_subagent` first.".to_string())
    }

    /// Resolves (or creates) a board for UI actions when `board_id` may be omitted.
    pub fn resolve_or_create_ui_board(
        &self,
        board_id: Option<&str>,
        workspace_cwd: Option<&str>,
    ) -> Result<BoardSnapshot, String> {
        let cwd_opt = workspace_cwd.map(str::trim).filter(|s| !s.is_empty());

        if let Some(id) = board_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(snap) = self.board.get_snapshot(id) {
                return Ok(snap);
            }
            let cwd = cwd_opt
                .map(ToString::to_string)
                .unwrap_or_else(|| self.fallback_workspace_cwd());
            return self.board.ensure_board(id, &cwd);
        }

        if let Some(cwd) = cwd_opt {
            return self.board.open_or_create_pending(cwd);
        }

        if let Some(hint) = self.get_active_board_hint() {
            if let Some(snap) = self.board.get_snapshot(&hint) {
                return Ok(snap);
            }
        }

        let cwd = self.fallback_workspace_cwd();
        self.board.open_or_create_pending(&cwd)
    }

    /// Captures a pre-turn git snapshot for `Write` nodes so `on_turn_settled` can compute
    /// exact per-turn `touched_files` and `diff_stat`.
    pub async fn snapshot_git_before_turn(&self, node: &AgentNodeSummary) {
        if node.mode != ExecMode::Write {
            return;
        }
        let cwd = PathBuf::from(&node.cwd);
        let snap = tokio::task::spawn_blocking(move || worktree::capture_git_snapshot(&cwd))
            .await
            .unwrap_or_default();
        let mut guard = self
            .git_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(node.node_id.clone(), snap);
    }

    /// Allocates handle, optional git worktree, Route A `context_from` edges, and inserts the
    /// node into `BoardManager` before launching its `pi` process.
    pub async fn prepare_node(&self, spec: SpawnNodeSpec) -> Result<PreparedNode, String> {
        let role_spec = spec.role.map(AgentRole::spec);
        let mode = spec
            .mode
            .or_else(|| role_spec.map(|r| r.default_mode))
            .unwrap_or(ExecMode::Write);
        let resolved_model = self.catalog.resolve_model(spec.model.as_deref()).await;
        let thinking = spec
            .thinking
            .or_else(|| role_spec.map(|r| r.default_thinking))
            .or(resolved_model.default_thinking);

        let (handle, handle_locked) = self.board.allocate_handle(
            &spec.board_id,
            spec.name.as_deref(),
            resolved_model.model.as_deref(),
        );
        let node_id = util::uuid_v7();
        let session_id = util::uuid_v7();
        let now = util::now_ms();

        let (cwd, wt_info) = if spec.isolated && mode == ExecMode::Write {
            let repo_cwd = PathBuf::from(&spec.workspace_cwd);
            let data_dir = self.board.data_dir().to_path_buf();
            let b_id = spec.board_id.clone();
            let h = handle.clone();
            let n_id = node_id.clone();
            let wt = tokio::task::spawn_blocking(move || {
                worktree::create_worktree(&repo_cwd, &data_dir, &b_id, &h, &n_id)
            })
            .await
            .map_err(|e| format!("Worktree task failed: {e}"))??;
            let wt_cwd = wt.path.clone();
            (wt_cwd, Some(wt))
        } else {
            (spec.workspace_cwd.clone(), None)
        };

        // Resolve Route A `context_from` upstream nodes (Pi nodes first, then bound AGY native nodes).
        let mut upstream_blocks: Vec<String> = Vec::new();
        let mut resolved_from_handles: Vec<String> = Vec::new();
        let mut relay_edges: Vec<(PeerEdge, BeamPulse)> = Vec::new();
        let mut seen_upstream = HashSet::new();
        let bound_conv_id = self
            .board
            .get_snapshot(&spec.board_id)
            .and_then(|b| b.bound_conversation_id);

        for raw_ref in &spec.context_from {
            let trimmed = raw_ref.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(upstream) = self.board.resolve_node(&spec.board_id, trimmed) else {
                // Fallback: allow referencing visible AGY native subagents by node_id, handle, or role_label.
                if let Some(ref cid) = bound_conv_id {
                    if let Ok(payload) = self.native.build_handoff_context(cid, trimmed) {
                        if seen_upstream.insert(payload.node_id.clone()) {
                            resolved_from_handles.push(payload.title.clone());
                            upstream_blocks.push(payload.handoff_text);
                            relay_edges.push((
                                PeerEdge {
                                    id: util::uuid_v7(),
                                    from_node_id: payload.node_id.clone(),
                                    from_handle: payload.title.clone(),
                                    to_node_id: node_id.clone(),
                                    to_handle: handle.clone(),
                                    kind: "context_relay".to_string(),
                                    active: false,
                                    label: Some("context_from".to_string()),
                                    timestamp: now,
                                },
                                BeamPulse {
                                    id: util::uuid_v7(),
                                    board_id: spec.board_id.clone(),
                                    from_node_id: payload.node_id,
                                    to_target: node_id.clone(),
                                    kind: "context_relay".to_string(),
                                    timestamp: now,
                                },
                            ));
                        }
                    }
                }
                continue;
            };
            if !seen_upstream.insert(upstream.node_id.clone()) {
                continue;
            }
            resolved_from_handles.push(upstream.handle.clone());

            let stream_text = self
                .pool
                .get_detail_stream(&upstream.node_id)
                .await
                .ok()
                .and_then(|s| latest_assistant_text_from_stream(&s));

            let body = stream_text
                .or_else(|| upstream.conclusion_preview.clone())
                .or_else(|| upstream.last_error.clone())
                .unwrap_or_else(|| upstream.activity.summary.clone());

            let mut block = format!("[Upstream context from @{}]\n", upstream.handle);
            if !body.trim().is_empty() {
                block.push_str(&util::truncate_chars(body.trim(), 3000));
                block.push('\n');
            }
            if !upstream.touched_files.is_empty() {
                block.push_str(&format!(
                    "Changed files: {}\n",
                    upstream.touched_files.join(", ")
                ));
            }
            if let Some(ref stat) = upstream.diff_stat {
                if !stat.trim().is_empty() {
                    block.push_str(&format!("Diff stat:\n{}\n", stat.trim()));
                }
            }
            upstream_blocks.push(block);

            let edge = PeerEdge {
                id: util::uuid_v7(),
                from_node_id: upstream.node_id.clone(),
                from_handle: upstream.handle.clone(),
                to_node_id: node_id.clone(),
                to_handle: handle.clone(),
                kind: "context_relay".to_string(),
                active: false,
                label: Some("context_from".to_string()),
                timestamp: now,
            };
            let pulse = BeamPulse {
                id: util::uuid_v7(),
                board_id: spec.board_id.clone(),
                from_node_id: upstream.node_id.clone(),
                to_target: node_id.clone(),
                kind: "context_relay".to_string(),
                timestamp: now,
            };
            relay_edges.push((edge, pulse));
        }

        let brief = spec.task_brief.trim().to_string();
        let title = if !brief.is_empty() {
            util::truncate_chars(&brief, 72)
        } else {
            format!("@{handle}")
        };
        let has_prompt = spec
            .initial_prompt
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || !spec.images.is_empty();

        let node = AgentNodeSummary {
            node_id: node_id.clone(),
            board_id: spec.board_id.clone(),
            handle: handle.clone(),
            handle_locked,
            title,
            task_brief: brief,
            parent: spec.parent,
            depth: spec.depth,
            role: spec.role,
            mode,
            brand: resolved_model.brand,
            model: resolved_model.model,
            thinking,
            cwd,
            worktree: wt_info.clone(),
            session_id,
            session_file: None,
            status: if has_prompt {
                NodeStatus::Spawning
            } else {
                NodeStatus::Idle
            },
            docked_to_agy: false,
            activity: if has_prompt {
                LiveActivity::new("thinking", "Starting pi…", now)
            } else {
                LiveActivity::settled("Ready", now)
            },
            conclusion_preview: None,
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: resolved_from_handles,
            started_at: if has_prompt { Some(now) } else { None },
            finished_at: None,
            created_at: now,
            updated_at: now,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine: NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        };

        let saved = self.board.add_node(&spec.board_id, node)?;
        self.event_hub.publish(BoardEvent::NodeUpsert {
            board_id: saved.board_id.clone(),
            node: saved.clone(),
        });
        self.publish_boards_updated(None, None);

        for (edge, pulse) in relay_edges {
            if let Ok(saved_edge) = self.board.record_edge(&spec.board_id, edge) {
                self.event_hub.publish(BoardEvent::PeerEdgeUpsert {
                    board_id: spec.board_id.clone(),
                    edge: saved_edge,
                });
            }
            self.event_hub.publish(BoardEvent::BeamPulse { pulse });
        }

        let extra_system_prompt = wt_info.as_ref().map(|wt| {
            format!(
                "You are running inside an isolated git worktree on branch `{}` at `{}` (base commit `{}`). \
                 Make all edits inside this worktree directory.",
                wt.branch, wt.path, wt.base_commit
            )
        });

        let effective_prompt = match spec.initial_prompt {
            Some(prompt) if !prompt.trim().is_empty() || !spec.images.is_empty() => {
                if upstream_blocks.is_empty() {
                    Some(prompt)
                } else {
                    Some(format!(
                        "{}\n---\n\n{}",
                        upstream_blocks.join("\n"),
                        prompt
                    ))
                }
            }
            _ => None,
        };

        Ok(PreparedNode {
            node: saved,
            extra_system_prompt,
            effective_prompt,
            images: spec.images,
        })
    }

    /// Warms a prepared node and sends its initial prompt (if present).
    pub async fn launch_prepared_node(&self, prepared: PreparedNode) -> Result<AgentNodeSummary, String> {
        let node_id = prepared.node.node_id.clone();
        let board_id = prepared.node.board_id.clone();

        let warmed = self
            .pool
            .ensure_warm_node(prepared.node, prepared.extra_system_prompt)
            .await?;

        if let Some(prompt) = prepared.effective_prompt {
            self.snapshot_git_before_turn(&warmed).await;
            self.pool
                .send_prompt(&node_id, &prompt, prepared.images)
                .await?;
        }

        Ok(self
            .pool
            .node_summary(&node_id)
            .await
            .or_else(|| self.board.resolve_node(&board_id, &node_id))
            .unwrap_or(warmed))
    }

    /// Convenience helper preparing and launching a single node in one call.
    pub async fn spawn_node(&self, spec: SpawnNodeSpec) -> Result<AgentNodeSummary, String> {
        let prepared = self.prepare_node(spec).await?;
        self.launch_prepared_node(prepared).await
    }

    /// Waits concurrently for `node_ids` to settle, honoring MCP `notifications/cancelled`.
    /// Omits `notifications/progress` so Antigravity does not draw a full-width blue bar;
    /// the inline MCP App card shows compact live phase updates instead.
    pub async fn wait_nodes_with_progress(
        &self,
        node_ids: &[String],
        timeout_secs: u64,
        ctx: &ToolCallContext,
    ) -> Vec<SettleOutcome> {
        if node_ids.is_empty() {
            return Vec::new();
        }

        let clamped_secs = timeout_secs.clamp(1, 600);
        let timeout_dur = Duration::from_secs(clamped_secs);

        let mut join_set: JoinSet<(usize, Result<SettleOutcome, String>)> = JoinSet::new();
        let mut cancel_handles = Vec::with_capacity(node_ids.len());

        for (idx, node_id) in node_ids.iter().enumerate() {
            let pool = Arc::clone(&self.pool);
            let nid = node_id.clone();
            let (cancel_rx, cancel_handle) = ctx.spawn_cancel_oneshot();
            cancel_handles.push(cancel_handle);
            join_set.spawn(async move {
                let res = pool.wait_settled(&nid, timeout_dur, Some(cancel_rx)).await;
                (idx, res)
            });
        }

        let mut results: Vec<Option<SettleOutcome>> = vec![None; node_ids.len()];
        let total = node_ids.len();

        while let Some(join_res) = join_set.join_next().await {
            if let Ok((idx, Ok(outcome))) = join_res {
                results[idx] = Some(outcome);
            }
        }

        for h in cancel_handles {
            h.abort();
        }

        let mut ordered = Vec::with_capacity(total);
        for (idx, item) in results.into_iter().enumerate() {
            if let Some(outcome) = item {
                ordered.push(outcome);
            } else if let Some((_, node)) = self.board.find_node_board(&node_ids[idx]) {
                ordered.push(SettleOutcome {
                    node,
                    final_text: String::new(),
                    timed_out: false,
                    cancelled: ctx.is_cancelled(),
                });
            }
        }
        ordered
    }

    /// Forks an existing board node (optionally at a specific `.jsonl` v2 `entry_id`) into a
    /// Forks an existing node (at an optional JSONL tree entry) into a fresh node on the same or target board.
    pub async fn fork_existing_node(
        &self,
        board_id: &str,
        node_id: &str,
        target_board_id: Option<&str>,
        target_parent: Option<ParentKind>,
        entry_id: Option<&str>,
        explicit_name: Option<&str>,
    ) -> Result<(AgentNodeSummary, NodeDetailStream, String, String), String> {
        let src = self
            .board
            .resolve_node(board_id, node_id)
            .ok_or_else(|| format!("Node `{node_id}` not found on board `{board_id}`"))?;

        let (dest_board_id, dest_title) = match target_board_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some("__new__") => {
                let nb = self.board.create_board(&src.cwd, None)?;
                (nb.board_id, nb.title)
            }
            Some(tid) if tid != board_id => {
                let snap = self
                    .board
                    .get_snapshot(tid)
                    .ok_or_else(|| format!("Board `{tid}` not found"))?;
                (snap.board_id, snap.title)
            }
            _ => {
                let title = self
                    .board
                    .get_snapshot(board_id)
                    .map(|s| s.title)
                    .unwrap_or_else(|| board_id.to_string());
                (board_id.to_string(), title)
            }
        };
        let is_cross_board = dest_board_id != board_id;

        let existing_src_file = src
            .session_file
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_file());

        let (new_sid, forked_session_file, items, preview_model, preview_text) =
            if let Some(src_file) = existing_src_file {
                let s_dir = self.sessions_dir.clone();
                let target_cwd = src.cwd.clone();
                let entry_owned = entry_id.map(ToString::to_string);
                let (sid, forked_path) = tokio::task::spawn_blocking(move || {
                    archive::fork_session_at_entry(
                        &src_file,
                        &s_dir,
                        entry_owned.as_deref(),
                        Some(&target_cwd),
                    )
                })
                .await
                .map_err(|e| format!("Fork task failed: {e}"))??;

                let preview_path = forked_path.clone();
                let preview = tokio::task::spawn_blocking(move || {
                    archive::load_session_timeline(&preview_path, 400)
                })
                .await
                .map_err(|e| format!("Failed to load forked session: {e}"))??;
                (
                    sid,
                    Some(forked_path.to_string_lossy().into_owned()),
                    preview.items,
                    preview.meta.model,
                    preview.meta.preview,
                )
            } else {
                (
                    util::uuid_v7(),
                    None,
                    Vec::new(),
                    None,
                    src.task_brief.clone(),
                )
            };

        let model = src.model.clone().or(preview_model);
        let brand = model
            .as_deref()
            .map(util::classify_brand)
            .unwrap_or(src.brand);
        let desired_name = explicit_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                if is_cross_board {
                    Some(src.handle.clone())
                } else {
                    Some(format!("{}-fork", src.handle))
                }
            });
        let (handle, handle_locked) =
            self.board
                .allocate_handle(&dest_board_id, desired_name.as_deref(), model.as_deref());

        let parent = if let Some(tp) = target_parent {
            tp
        } else if is_cross_board {
            match &src.parent {
                ParentKind::Agy => ParentKind::Agy,
                _ => ParentKind::Direct,
            }
        } else {
            ParentKind::Direct
        };

        let now = util::now_ms();
        let new_node_id = util::uuid_v7();
        let summary = AgentNodeSummary {
            node_id: new_node_id.clone(),
            board_id: dest_board_id.clone(),
            handle: handle.clone(),
            handle_locked,
            title: if is_cross_board {
                src.title.clone()
            } else {
                format!("{} (fork)", src.title)
            },
            task_brief: preview_text.clone(),
            parent,
            depth: 0,
            role: src.role,
            mode: src.mode,
            brand,
            model,
            thinking: src.thinking,
            cwd: src.cwd.clone(),
            worktree: None,
            session_id: new_sid,
            session_file: forked_session_file,
            status: NodeStatus::Hibernated,
            docked_to_agy: false,
            activity: LiveActivity::settled(
                format!("Forked from @{}", src.handle),
                now,
            ),
            conclusion_preview: if preview_text.is_empty() {
                None
            } else {
                Some(preview_text)
            },
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: vec![src.handle.clone()],
            started_at: None,
            finished_at: None,
            created_at: now,
            updated_at: now,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine: NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        };

        let saved = self.board.add_node(&dest_board_id, summary)?;
        let detail = NodeDetailStream {
            node_id: new_node_id.clone(),
            items,
            queued_steer: Vec::new(),
            queued_follow_up: Vec::new(),
            revision: 1,
        };
        self.pool.register_node(saved.clone(), None).await;
        self.event_hub.publish(BoardEvent::NodeUpsert {
            board_id: dest_board_id.clone(),
            node: saved.clone(),
        });
        self.publish_boards_updated(None, None);

        Ok((saved, detail, dest_board_id, dest_title))
    }

    /// Creates an idle, ready-to-chat Pi node seeded with structured handoff context (~8k chars)
    /// extracted from a read-only AGY native subagent (spends zero tokens until first prompt).
    pub async fn fork_native_to_pi(
        &self,
        conv_id: &str,
        node_id: &str,
        target_board_id: Option<&str>,
        model: Option<&str>,
        explicit_name: Option<&str>,
    ) -> Result<(AgentNodeSummary, NodeDetailStream, String), String> {
        let conv_owned = conv_id.to_string();
        let nid_owned = node_id.to_string();
        let native_mgr = Arc::clone(&self.native);
        let payload = tokio::task::spawn_blocking(move || {
            let _ = native_mgr.sync_conversation(&conv_owned, &conv_owned, None);
            native_mgr.build_handoff_context(&conv_owned, &nid_owned)
        })
        .await
        .map_err(|e| format!("Native handoff failed: {e}"))??;

        let dest_board_id = target_board_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| self.board.find_board_by_conversation(conv_id).map(|b| b.board_id))
            .or_else(|| self.get_active_board_hint())
            .ok_or_else(|| "No target board found for native fork".to_string())?;
        let dest_board = self
            .board
            .get_snapshot(&dest_board_id)
            .ok_or_else(|| format!("Target board `{dest_board_id}` not found"))?;
        let same_board = dest_board.bound_conversation_id.as_deref() == Some(conv_id.trim());

        let resolved_model = self.catalog.resolve_model(model).await;
        let desired_name = explicit_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&payload.handle_base);
        let (handle, handle_locked) = self.board.allocate_handle(
            &dest_board.board_id,
            Some(desired_name),
            resolved_model.model.as_deref(),
        );
        let cwd = if !payload.workspace_cwd.trim().is_empty() {
            payload.workspace_cwd.clone()
        } else {
            dest_board.workspace_cwd.clone()
        };
        let now = util::now_ms();
        let new_node_id = util::uuid_v7();
        let summary = AgentNodeSummary {
            node_id: new_node_id.clone(),
            board_id: dest_board.board_id.clone(),
            handle: handle.clone(),
            handle_locked,
            title: format!("{} (Pi)", payload.title),
            task_brief: format!("Follow-up on native subagent: {}", payload.title),
            parent: ParentKind::Direct,
            depth: 0,
            role: Some(AgentRole::Reviewer),
            mode: ExecMode::Readonly,
            brand: resolved_model.brand,
            model: resolved_model.model,
            thinking: resolved_model.default_thinking.or(Some(ThinkingEffort::High)),
            cwd,
            worktree: None,
            session_id: util::uuid_v7(),
            session_file: None,
            status: NodeStatus::Idle,
            docked_to_agy: false,
            activity: LiveActivity::settled(
                format!("Forked from {} · send a prompt to continue", payload.title),
                now,
            ),
            conclusion_preview: Some(util::clean_markdown_snippet(&payload.handoff_text, 240)),
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: vec![payload.title.clone()],
            started_at: None,
            finished_at: None,
            created_at: now,
            updated_at: now,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine: NodeEngine::Pi,
            native_meta: None,
            handoff_context: Some(payload.handoff_text.clone()),
        };

        let saved = self.board.add_node(&dest_board.board_id, summary)?;
        let detail = NodeDetailStream {
            node_id: new_node_id.clone(),
            items: vec![crate::domain::TimelineItem {
                id: format!("handoff-{new_node_id}"),
                role: TimelineRole::System,
                blocks: vec![TimelineBlock::SystemNotice {
                    level: "info".to_string(),
                    text: format!(
                        "Handoff context staged from AGY native subagent `{}` (0 tokens spent). Choose a model and send your follow-up prompt below.\n\n{}",
                        payload.title,
                        util::truncate_chars(&payload.handoff_text, 1200)
                    ),
                }],
                created_at: now,
                updated_at: now,
                streaming: false,
                model: None,
                error_message: None,
                usage: None,
            }],
            queued_steer: Vec::new(),
            queued_follow_up: Vec::new(),
            revision: 1,
        };
        self.pool.register_node(saved.clone(), None).await;
        self.event_hub.publish(BoardEvent::NodeUpsert {
            board_id: dest_board.board_id.clone(),
            node: saved.clone(),
        });
        if same_board {
            let edge = PeerEdge {
                id: util::uuid_v7(),
                from_node_id: payload.node_id.clone(),
                from_handle: payload.title.clone(),
                to_node_id: new_node_id.clone(),
                to_handle: handle,
                kind: "context_relay".to_string(),
                active: false,
                label: Some("fork_native".to_string()),
                timestamp: now,
            };
            if let Ok(saved_edge) = self.board.record_edge(&dest_board.board_id, edge) {
                self.event_hub.publish(BoardEvent::PeerEdgeUpsert {
                    board_id: dest_board.board_id.clone(),
                    edge: saved_edge,
                });
            }
        }
        self.publish_boards_updated(None, None);
        Ok((saved, detail, dest_board.board_id))
    }

    /// Consumes and clears a staged `handoff_context` from `node` before sending the first prompt.
    pub async fn consume_handoff_context(&self, board_id: &str, node: &AgentNodeSummary, user_message: &str) -> String {
        let Some(ref ctx) = node.handoff_context else {
            return user_message.to_string();
        };
        if ctx.trim().is_empty() {
            return user_message.to_string();
        }
        if let Ok(updated) = self.board.update_node(board_id, &node.node_id, |slot| {
            slot.handoff_context = None;
        }) {
            self.pool.register_node(updated, None).await;
        }
        format!("{ctx}\n---\n\n{user_message}")
    }

    /// Pulls an external `.jsonl` session into `board_id` via `Fork` (default) or `Adopt`.
    pub async fn pull_history_session(
        &self,
        board_id: &str,
        workspace_cwd: &str,
        file_path: &str,
        mode: PullMode,
        explicit_name: Option<&str>,
    ) -> Result<(AgentNodeSummary, NodeDetailStream), String> {
        let src_path = PathBuf::from(file_path.trim());
        if !src_path.is_file() {
            return Err(format!("Session file not found: `{}`", src_path.display()));
        }

        let preview_path = src_path.clone();
        let preview =
            tokio::task::spawn_blocking(move || archive::load_session_timeline(&preview_path, 400))
                .await
                .map_err(|e| format!("Failed to read session archive: {e}"))??;

        let (session_id, bound_file, node_cwd) = match mode {
            PullMode::Fork => {
                let s_dir = self.sessions_dir.clone();
                let target_cwd = workspace_cwd.to_string();
                let fork_src = src_path.clone();
                let (new_sid, forked_path) = tokio::task::spawn_blocking(move || {
                    archive::fork_session_file(&fork_src, &s_dir, Some(&target_cwd))
                })
                .await
                .map_err(|e| format!("Fork task failed: {e}"))??;
                (
                    new_sid,
                    forked_path.to_string_lossy().into_owned(),
                    workspace_cwd.to_string(),
                )
            }
            PullMode::Adopt => {
                let cwd = if !preview.meta.cwd.trim().is_empty() {
                    preview.meta.cwd.clone()
                } else {
                    workspace_cwd.to_string()
                };
                (
                    preview.meta.session_id.clone(),
                    src_path.to_string_lossy().into_owned(),
                    cwd,
                )
            }
        };

        let (handle, handle_locked) = self.board.allocate_handle(
            board_id,
            explicit_name,
            preview.meta.model.as_deref(),
        );
        let node_id = util::uuid_v7();
        let now = util::now_ms();
        let activity_msg = match mode {
            PullMode::Fork => "Forked from history · wakes on message",
            PullMode::Adopt => "Adopted from history · wakes on message",
        };
        let conclusion = if preview.meta.preview.trim().is_empty() {
            None
        } else {
            Some(preview.meta.preview.clone())
        };

        let node = AgentNodeSummary {
            node_id: node_id.clone(),
            board_id: board_id.to_string(),
            handle,
            handle_locked,
            title: preview.meta.title.clone(),
            task_brief: preview.meta.title.clone(),
            parent: ParentKind::Direct,
            depth: 0,
            role: None,
            mode: ExecMode::Write,
            brand: preview.meta.brand,
            model: preview.meta.model.clone(),
            thinking: None,
            cwd: node_cwd,
            worktree: None,
            session_id,
            session_file: Some(bound_file),
            status: NodeStatus::Hibernated,
            docked_to_agy: false,
            activity: LiveActivity::settled(activity_msg, now),
            conclusion_preview: conclusion,
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: Vec::new(),
            started_at: None,
            finished_at: None,
            created_at: now,
            updated_at: now,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine: NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        };

        let saved = self.board.add_node(board_id, node)?;
        self.pool.register_node(saved.clone(), None).await;
        self.event_hub.publish(BoardEvent::NodeUpsert {
            board_id: board_id.to_string(),
            node: saved.clone(),
        });
        self.publish_boards_updated(None, None);

        let detail = NodeDetailStream {
            node_id,
            items: preview.items,
            queued_steer: Vec::new(),
            queued_follow_up: Vec::new(),
            revision: 1,
        };

        Ok((saved, detail))
    }

    /// Cleanly terminates all warm `pi` subprocesses (`<2.5s`) and shuts down the peer bridge socket.
    pub async fn shutdown(&self) {
        let _ = self.native_watcher_stop.send(true);
        let handle = self
            .native_watcher_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = handle {
            let _ = tokio::time::timeout(Duration::from_millis(500), h).await;
        }
        self.pool.shutdown_all().await;
        if let Some(ref bridge) = self.peer_bridge {
            bridge.shutdown().await;
        }
    }
}

// ============================================================================
// PoolHooks Implementation
// ============================================================================

struct RuntimePoolHooks {
    board: Arc<BoardManager>,
    native: Arc<NativeManager>,
    event_hub: Arc<EventHub>,
    git_snapshots: Arc<StdMutex<HashMap<String, BTreeMap<String, String>>>>,
    sessions_dir: PathBuf,
}

impl PoolHooks for RuntimePoolHooks {
    fn on_node_changed(&self, node: AgentNodeSummary) -> EngineBoxFuture<'_, ()> {
        let board = Arc::clone(&self.board);
        Box::pin(async move {
            let _ = board.update_node(&node.board_id, &node.node_id, |slot| {
                *slot = node.clone();
            });
        })
    }

    fn on_turn_settled(
        &self,
        mut node: AgentNodeSummary,
        final_text: String,
    ) -> EngineBoxFuture<'_, Option<AgentNodeSummary>> {
        let board = Arc::clone(&self.board);
        let event_hub = Arc::clone(&self.event_hub);
        let git_snapshots = Arc::clone(&self.git_snapshots);
        Box::pin(async move {
            let mut changed = false;

            let trimmed_text = final_text.trim();
            if !trimmed_text.is_empty() && node.conclusion_preview.is_none() {
                node.conclusion_preview = Some(util::clean_markdown_snippet(trimmed_text, 320));
                changed = true;
            }

            if node.mode == ExecMode::Write {
                let before = {
                    let mut guard = git_snapshots.lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&node.node_id)
                };
                let dir = PathBuf::from(&node.cwd);
                let base_commit = node.worktree.as_ref().map(|w| w.base_commit.clone());

                if let Ok((git_files, git_stat)) = tokio::task::spawn_blocking(move || {
                    worktree::capture_git_changes(&dir, base_commit.as_deref(), before.as_ref())
                })
                .await
                {
                    for f in git_files {
                        if !node.touched_files.iter().any(|existing| existing == &f) {
                            node.touched_files.push(f);
                            changed = true;
                        }
                    }
                    if git_stat.is_some() && node.diff_stat != git_stat {
                        node.diff_stat = git_stat;
                        changed = true;
                    }
                }
            }

            let result = if !changed {
                None
            } else {
                match board.update_node(&node.board_id, &node.node_id, |slot| {
                    *slot = node.clone();
                }) {
                    Ok(updated) => Some(updated),
                    Err(_) => Some(node),
                }
            };
            event_hub.publish(BoardEvent::BoardsUpdated {
                boards: {
                    let mut list = board.list_boards();
                    for entry in &mut list {
                        if let Some(ref cid) = entry.bound_conversation_id {
                            let (native_nodes, _) =
                                self.native.visible_nodes_for_conversation(cid, &entry.board_id);
                            native::merge_native_into_board_entry(entry, &native_nodes);
                        }
                    }
                    list.sort_by(|a, b| {
                        b.updated_at
                            .cmp(&a.updated_at)
                            .then_with(|| a.board_id.cmp(&b.board_id))
                    });
                    list
                },
                active_board_id: None,
                active_board_title: None,
            });
            result
        })
    }

    fn load_node(&self, node_id: &str) -> EngineBoxFuture<'_, Option<AgentNodeSummary>> {
        let found = self.board.find_node_board(node_id).map(|(_, n)| n);
        Box::pin(async move { found })
    }

    fn load_cold_stream(&self, node: &AgentNodeSummary) -> EngineBoxFuture<'_, Option<NodeDetailStream>> {
        let _ = &self.sessions_dir;
        let node_id = node.node_id.clone();
        let session_file = node.session_file.clone();
        Box::pin(async move {
            let path_str = session_file?;
            let path = PathBuf::from(path_str);
            if !path.is_file() {
                return None;
            }
            let preview =
                tokio::task::spawn_blocking(move || archive::load_session_timeline(&path, 400))
                    .await
                    .ok()?
                    .ok()?;
            Some(NodeDetailStream {
                node_id,
                items: preview.items,
                queued_steer: Vec::new(),
                queued_follow_up: Vec::new(),
                revision: 1,
            })
        })
    }
}

// ============================================================================
// PeerBridgeHandler Implementation
// ============================================================================

struct RuntimePeerHandler {
    runtime: Arc<OnceLock<Weak<AppRuntime>>>,
}

impl RuntimePeerHandler {
    fn upgrade(&self) -> Result<Arc<AppRuntime>, String> {
        self.runtime
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "Pi Slice runtime is shutting down".to_string())
    }
}

impl PeerBridgeHandler for RuntimePeerHandler {
    fn peer_list(&self, caller: PeerCallerContext) -> PeerBoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            let rt = self.upgrade()?;
            let snapshot = rt
                .board
                .get_snapshot(&caller.board_id)
                .ok_or_else(|| format!("Board not found: {}", caller.board_id))?;

            let self_handle = snapshot
                .nodes
                .iter()
                .find(|n| n.node_id == caller.node_id)
                .map(|n| n.handle.clone());

            let peers: Vec<Value> = snapshot
                .nodes
                .iter()
                .filter(|n| n.node_id != caller.node_id)
                .map(|n| {
                    json!({
                        "nodeId": n.node_id,
                        "handle": format!("@{}", n.handle),
                        "role": n.role.map(|r| r.as_str()),
                        "mode": n.mode.as_str(),
                        "model": n.model,
                        "status": n.status,
                        "taskBrief": n.task_brief,
                        "conclusionPreview": n.conclusion_preview,
                    })
                })
                .collect();

            Ok(json!({
                "boardId": caller.board_id,
                "selfHandle": self_handle.map(|h| format!("@{h}")),
                "peers": peers,
            }))
        })
    }

    fn peer_read(
        &self,
        caller: PeerCallerContext,
        params: PeerReadParams,
    ) -> PeerBoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            let rt = self.upgrade()?;
            let target = rt
                .board
                .resolve_node(&caller.board_id, &params.target)
                .ok_or_else(|| {
                    format!(
                        "Peer `{}` not found on board `{}`",
                        params.target, caller.board_id
                    )
                })?;

            let stream = rt
                .pool
                .get_detail_stream(&target.node_id)
                .await
                .unwrap_or_else(|_| NodeDetailStream {
                    node_id: target.node_id.clone(),
                    ..Default::default()
                });

            let max_items = params.max_items.unwrap_or(10).clamp(1, 50);
            let start = stream.items.len().saturating_sub(max_items);
            let recent_messages: Vec<Value> = stream.items[start..]
                .iter()
                .filter_map(|item| {
                    let mut texts = Vec::new();
                    for block in &item.blocks {
                        match block {
                            TimelineBlock::Text { text } if !text.trim().is_empty() => {
                                texts.push(util::truncate_chars(text.trim(), 1600));
                            }
                            TimelineBlock::PeerMessage {
                                direction,
                                peer_handle,
                                text,
                                ..
                            } => {
                                texts.push(format!(
                                    "[peer {direction} @{peer_handle}] {}",
                                    util::truncate_chars(text.trim(), 600)
                                ));
                            }
                            _ => {}
                        }
                    }
                    if texts.is_empty() {
                        return None;
                    }
                    Some(json!({
                        "role": item.role,
                        "text": texts.join("\n"),
                        "createdAt": item.created_at,
                    }))
                })
                .collect();

            Ok(json!({
                "nodeId": target.node_id,
                "handle": format!("@{}", target.handle),
                "role": target.role.map(|r| r.as_str()),
                "mode": target.mode.as_str(),
                "model": target.model,
                "status": target.status,
                "taskBrief": target.task_brief,
                "conclusionPreview": target.conclusion_preview,
                "touchedFiles": target.touched_files,
                "diffStat": target.diff_stat,
                "recentMessages": recent_messages,
            }))
        })
    }

    fn peer_send(
        &self,
        caller: PeerCallerContext,
        params: PeerSendParams,
    ) -> PeerBoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            let rt = self.upgrade()?;
            let msg = params.message.trim();
            if msg.is_empty() {
                return Err("peer_send requires a non-empty message".to_string());
            }

            let caller_node = rt
                .board
                .resolve_node(&caller.board_id, &caller.node_id)
                .ok_or_else(|| format!("Caller node `{}` not found on board", caller.node_id))?;

            let target = rt
                .board
                .resolve_node(&caller.board_id, &params.target)
                .ok_or_else(|| {
                    format!(
                        "Target peer `{}` not found on board `{}`",
                        params.target, caller.board_id
                    )
                })?;

            if target.node_id == caller_node.node_id {
                return Err("Cannot peer_send a message to yourself".to_string());
            }

            let now = util::now_ms();
            let mut edge = PeerEdge {
                id: util::uuid_v7(),
                from_node_id: caller_node.node_id.clone(),
                from_handle: caller_node.handle.clone(),
                to_node_id: target.node_id.clone(),
                to_handle: target.handle.clone(),
                kind: "peer_send".to_string(),
                active: true,
                label: Some(util::truncate_chars(msg, 60)),
                timestamp: now,
            };

            if let Ok(saved) = rt.board.record_edge(&caller.board_id, edge.clone()) {
                edge = saved;
            }
            rt.event_hub.publish(BoardEvent::PeerEdgeUpsert {
                board_id: caller.board_id.clone(),
                edge: edge.clone(),
            });
            rt.event_hub.publish(BoardEvent::BeamPulse {
                pulse: BeamPulse {
                    id: util::uuid_v7(),
                    board_id: caller.board_id.clone(),
                    from_node_id: caller_node.node_id.clone(),
                    to_target: target.node_id.clone(),
                    kind: "peer_send".to_string(),
                    timestamp: now,
                },
            });

            let _ = rt
                .pool
                .record_peer_message(
                    &caller_node.node_id,
                    "out",
                    &target.node_id,
                    &target.handle,
                    msg,
                    caller.hop_count,
                )
                .await;
            let _ = rt
                .pool
                .record_peer_message(
                    &target.node_id,
                    "in",
                    &caller_node.node_id,
                    &caller_node.handle,
                    msg,
                    caller.hop_count,
                )
                .await;

            let should_wait = params.wait.unwrap_or(true);
            let timeout_secs = params.timeout_seconds.unwrap_or(90).clamp(5, 300);

            // Guard causal hop depth explicitly (essential even when target wakes from Hibernated).
            let _hop_guard = if should_wait {
                rt.peer_bridge
                    .as_ref()
                    .map(|b| b.enter_peer_hop(&target.node_id, caller.hop_count))
            } else {
                if let Some(ref b) = rt.peer_bridge {
                    b.set_node_hop(&target.node_id, caller.hop_count);
                }
                None
            };

            let peer_prompt = format!(
                "[Peer message from @{} (hop {}/4)]\n{}",
                caller_node.handle, caller.hop_count, msg
            );

            rt.snapshot_git_before_turn(&target).await;

            let target_is_active = rt
                .pool
                .node_summary(&target.node_id)
                .await
                .map(|n| n.status.is_active())
                .unwrap_or(false)
                && rt.pool.is_warm(&target.node_id).await;

            let send_res = if target_is_active {
                rt.pool.steer(&target.node_id, &peer_prompt).await
            } else {
                rt.pool
                    .send_prompt(&target.node_id, &peer_prompt, Vec::new())
                    .await
                    .map(|_| ())
            };

            if let Err(err) = send_res {
                edge.active = false;
                let _ = rt.board.record_edge(&caller.board_id, edge.clone());
                rt.event_hub.publish(BoardEvent::PeerEdgeUpsert {
                    board_id: caller.board_id.clone(),
                    edge,
                });
                return Err(err);
            }

            if !should_wait {
                let rt_bg = Arc::clone(&rt);
                let target_id = target.node_id.clone();
                let board_id = caller.board_id.clone();
                let mut bg_edge = edge;
                tokio::spawn(async move {
                    let _ = rt_bg
                        .pool
                        .wait_settled(&target_id, Duration::from_secs(timeout_secs), None)
                        .await;
                    bg_edge.active = false;
                    let _ = rt_bg.board.record_edge(&board_id, bg_edge.clone());
                    rt_bg.event_hub.publish(BoardEvent::PeerEdgeUpsert {
                        board_id,
                        edge: bg_edge,
                    });
                });

                return Ok(json!({
                    "targetNodeId": target.node_id,
                    "targetHandle": format!("@{}", target.handle),
                    "hopCount": caller.hop_count,
                    "queued": true,
                }));
            }

            let outcome = rt
                .pool
                .wait_settled(&target.node_id, Duration::from_secs(timeout_secs), None)
                .await?;

            edge.active = false;
            edge.timestamp = util::now_ms();
            let _ = rt.board.record_edge(&caller.board_id, edge.clone());
            rt.event_hub.publish(BoardEvent::PeerEdgeUpsert {
                board_id: caller.board_id.clone(),
                edge,
            });

            let reply = if !outcome.final_text.trim().is_empty() {
                outcome.final_text
            } else {
                outcome
                    .node
                    .conclusion_preview
                    .clone()
                    .unwrap_or_else(|| outcome.node.activity.summary.clone())
            };

            Ok(json!({
                "targetNodeId": outcome.node.node_id,
                "targetHandle": format!("@{}", outcome.node.handle),
                "status": outcome.node.status,
                "hopCount": caller.hop_count,
                "timedOut": outcome.timed_out,
                "reply": reply,
            }))
        })
    }

    fn subagent_spawn(
        &self,
        caller: PeerCallerContext,
        params: SubagentSpawnParams,
    ) -> PeerBoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            if caller.depth >= MAX_DEPTH || caller.mode != ExecMode::Write {
                return Err(
                    "subagent_spawn requires depth == 0 and write mode".to_string(),
                );
            }
            let rt = self.upgrade()?;
            let task = params.task.trim();
            if task.is_empty() {
                return Err("subagent_spawn requires a non-empty task".to_string());
            }

            let board = rt
                .board
                .get_snapshot(&caller.board_id)
                .ok_or_else(|| format!("Board not found: {}", caller.board_id))?;
            let caller_cwd = rt
                .board
                .resolve_node(&caller.board_id, &caller.node_id)
                .map(|n| n.cwd)
                .unwrap_or_else(|| board.workspace_cwd.clone());

            let role = params.role.unwrap_or(AgentRole::Reviewer);
            let node = rt
                .spawn_node(SpawnNodeSpec {
                    board_id: caller.board_id.clone(),
                    workspace_cwd: caller_cwd,
                    parent: ParentKind::Node(caller.node_id.clone()),
                    depth: 1,
                    role: Some(role),
                    mode: params.mode,
                    model: params.model,
                    thinking: params.thinking,
                    isolated: params.isolated.unwrap_or(false),
                    name: params.name,
                    task_brief: task.to_string(),
                    initial_prompt: Some(task.to_string()),
                    images: Vec::new(),
                    context_from: Vec::new(),
                })
                .await?;

            if params.wait.unwrap_or(true) {
                let timeout = Duration::from_secs(params.timeout_seconds.unwrap_or(90).clamp(5, 300));
                let outcome = rt.pool.wait_settled(&node.node_id, timeout, None).await?;
                let summary = format::format_settled_node(
                    &outcome.node,
                    Some(&outcome.final_text),
                    outcome.timed_out,
                    outcome.cancelled,
                );
                return Ok(json!({
                    "nodeId": outcome.node.node_id,
                    "handle": format!("@{}", outcome.node.handle),
                    "status": outcome.node.status,
                    "timedOut": outcome.timed_out,
                    "summary": summary,
                }));
            }

            Ok(json!({
                "nodeId": node.node_id,
                "handle": format!("@{}", node.handle),
                "status": node.status,
            }))
        })
    }

    fn subagent_wait(
        &self,
        caller: PeerCallerContext,
        params: SubagentWaitParams,
    ) -> PeerBoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            if caller.depth >= MAX_DEPTH || caller.mode != ExecMode::Write {
                return Err(
                    "subagent_wait requires depth == 0 and write mode".to_string(),
                );
            }
            let rt = self.upgrade()?;
            let board = rt
                .board
                .get_snapshot(&caller.board_id)
                .ok_or_else(|| format!("Board not found: {}", caller.board_id))?;

            let target_ids: Vec<String> = if !params.targets.is_empty() {
                let mut ids = Vec::new();
                for t in &params.targets {
                    if let Some(n) = rt.board.resolve_node(&caller.board_id, t) {
                        ids.push(n.node_id);
                    }
                }
                ids
            } else {
                let children: Vec<&AgentNodeSummary> = board
                    .nodes
                    .iter()
                    .filter(|n| matches!(&n.parent, ParentKind::Node(pid) if pid == &caller.node_id))
                    .collect();
                let active: Vec<String> = children
                    .iter()
                    .filter(|n| n.status.is_active())
                    .map(|n| n.node_id.clone())
                    .collect();
                if active.is_empty() {
                    children.into_iter().map(|n| n.node_id.clone()).collect()
                } else {
                    active
                }
            };

            let timeout = Duration::from_secs(params.timeout_seconds.unwrap_or(90).clamp(5, 300));
            let mut join_set = JoinSet::new();
            for (idx, nid) in target_ids.iter().enumerate() {
                let pool = Arc::clone(&rt.pool);
                let id = nid.clone();
                join_set.spawn(async move { (idx, pool.wait_settled(&id, timeout, None).await) });
            }

            let mut ordered: Vec<Option<SettleOutcome>> = vec![None; target_ids.len()];
            while let Some(res) = join_set.join_next().await {
                if let Ok((idx, Ok(outcome))) = res {
                    ordered[idx] = Some(outcome);
                }
            }

            let results: Vec<Value> = ordered
                .into_iter()
                .flatten()
                .map(|o| {
                    let summary = format::format_settled_node(
                        &o.node,
                        Some(&o.final_text),
                        o.timed_out,
                        o.cancelled,
                    );
                    json!({
                        "nodeId": o.node.node_id,
                        "handle": format!("@{}", o.node.handle),
                        "status": o.node.status,
                        "timedOut": o.timed_out,
                        "summary": summary,
                    })
                })
                .collect();

            Ok(json!({ "results": results }))
        })
    }
}

fn latest_assistant_text_from_stream(stream: &NodeDetailStream) -> Option<String> {
    for item in stream.items.iter().rev() {
        if item.role != TimelineRole::Assistant {
            continue;
        }
        let parts: Vec<&str> = item
            .blocks
            .iter()
            .filter_map(|b| match b {
                TimelineBlock::Text { text } if !text.trim().is_empty() => Some(text.trim()),
                _ => None,
            })
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n\n"));
        }
    }
    None
}
