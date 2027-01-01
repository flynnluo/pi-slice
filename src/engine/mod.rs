pub mod bus;
pub mod events;
pub mod runner;

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch, Mutex as TokioMutex};
use tokio::task::{JoinHandle, JoinSet};

use crate::domain::{
    AgentNodeSummary, BoardEvent, ExecMode, LiveActivity, NodeDetailStream, NodeStatus,
    ThinkingEffort, UiImageAttachment,
};
use crate::peer::PeerBridgeServer;
use crate::util;

pub use bus::EventHub;
pub use events::PiEventReducer;
pub use runner::{PiRunner, PromptAck, RunnerOutput, SpawnRunnerConfig};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const DEFAULT_MAX_WARM: usize = 6;
const DEFAULT_IDLE_TTL_SECS: u64 = 1200;
const DEFAULT_REAPER_INTERVAL_SECS: u64 = 30;
const SHUTDOWN_CEILING: Duration = Duration::from_millis(2400);

/// Async integration hooks decoupling `PiProcessPool` from board persistence, git worktree
/// diff capture, and JSONL archive loading.
pub trait PoolHooks: Send + Sync + 'static {
    /// Persists an updated `AgentNodeSummary` whenever status, metadata, or metrics change.
    fn on_node_changed(&self, node: AgentNodeSummary) -> BoxFuture<'_, ()>;

    /// Invoked when a turn settles (`agent_settled` or handled prompt).
    /// Implementations may capture git `touched_files` / `diff_stat`, persist them, and return
    /// `Some(updated_node)` so the pool updates its cache and broadcasts the final `NodeUpsert`.
    fn on_turn_settled(
        &self,
        node: AgentNodeSummary,
        final_text: String,
    ) -> BoxFuture<'_, Option<AgentNodeSummary>>;

    /// Loads a node summary by `node_id` from persistent board storage.
    fn load_node(&self, node_id: &str) -> BoxFuture<'_, Option<AgentNodeSummary>>;

    /// Loads a cold `NodeDetailStream` from archived `.jsonl` when not yet cached in memory.
    fn load_cold_stream(&self, node: &AgentNodeSummary) -> BoxFuture<'_, Option<NodeDetailStream>>;
}

/// Configuration for `PiProcessPool`.
#[derive(Clone)]
pub struct PoolConfig {
    pub max_warm: usize,
    pub idle_ttl: Duration,
    pub reaper_interval: Duration,
    pub shutdown_term_timeout: Duration,
    pub shutdown_kill_timeout: Duration,
    pub pi_bin: Option<PathBuf>,
    pub peer_bridge: Option<Arc<PeerBridgeServer>>,
}

impl Default for PoolConfig {
    fn default() -> Self {
        let max_warm = std::env::var("PI_SLICE_MAX_WARM")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n >= 1)
            .unwrap_or(DEFAULT_MAX_WARM);
        let idle_ttl_secs = std::env::var("PI_SLICE_IDLE_TTL_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&s| s >= 1)
            .unwrap_or(DEFAULT_IDLE_TTL_SECS);
        Self {
            max_warm,
            idle_ttl: Duration::from_secs(idle_ttl_secs),
            reaper_interval: Duration::from_secs(DEFAULT_REAPER_INTERVAL_SECS),
            shutdown_term_timeout: Duration::from_millis(1400),
            shutdown_kill_timeout: Duration::from_millis(450),
            pi_bin: None,
            peer_bridge: None,
        }
    }
}

/// Result returned by `PiProcessPool::wait_settled`.
#[derive(Debug, Clone)]
pub struct SettleOutcome {
    pub node: AgentNodeSummary,
    pub final_text: String,
    pub timed_out: bool,
    pub cancelled: bool,
}

struct NodeSlot {
    summary: AgentNodeSummary,
    reducer: PiEventReducer,
    runner: Option<Arc<PiRunner>>,
    runner_gen: u64,
    event_task: Option<JoinHandle<()>>,
    last_used_at: Instant,
    extra_system_prompt: Option<String>,
    settle_tx: watch::Sender<u64>,
    settle_seq: u64,
}

impl NodeSlot {
    fn new(
        summary: AgentNodeSummary,
        stream: Option<NodeDetailStream>,
        extra_system_prompt: Option<String>,
    ) -> Self {
        let reducer = match stream {
            Some(s) => PiEventReducer::from_stream(summary.board_id.clone(), s),
            None => PiEventReducer::new(summary.board_id.clone(), summary.node_id.clone()),
        };
        let (settle_tx, _rx) = watch::channel(0u64);
        Self {
            summary,
            reducer,
            runner: None,
            runner_gen: 0,
            event_task: None,
            last_used_at: Instant::now(),
            extra_system_prompt,
            settle_tx,
            settle_seq: 0,
        }
    }

    fn notify_settled(&mut self) {
        self.settle_seq = self.settle_seq.saturating_add(1);
        let _ = self.settle_tx.send(self.settle_seq);
    }
}

/// Async LRU warm process pool managing live `pi --mode rpc` runners, transparent
/// hibernation & `--session` wake-up, stream caching, and `<2.5s` parallel shutdown.
pub struct PiProcessPool {
    event_hub: Arc<EventHub>,
    hooks: Arc<dyn PoolHooks>,
    config: PoolConfig,
    runner_gen_counter: AtomicU64,
    singleflight: StdMutex<HashMap<String, Arc<TokioMutex<()>>>>,
    slots: StdMutex<HashMap<String, Arc<TokioMutex<NodeSlot>>>>,
    reaper_stop_tx: watch::Sender<bool>,
    reaper_task: TokioMutex<Option<JoinHandle<()>>>,
}

impl PiProcessPool {
    /// Creates a new `PiProcessPool` and launches its background idle-TTL reaper task.
    pub fn new(
        event_hub: Arc<EventHub>,
        hooks: Arc<dyn PoolHooks>,
        config: PoolConfig,
    ) -> Arc<Self> {
        let (reaper_stop_tx, mut reaper_stop_rx) = watch::channel(false);
        let pool = Arc::new(Self {
            event_hub,
            hooks,
            config: config.clone(),
            runner_gen_counter: AtomicU64::new(1),
            singleflight: StdMutex::new(HashMap::new()),
            slots: StdMutex::new(HashMap::new()),
            reaper_stop_tx,
            reaper_task: TokioMutex::new(None),
        });

        let weak_pool = Arc::downgrade(&pool);
        let interval_dur = config.reaper_interval.max(Duration::from_millis(10));
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval_dur);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate first tick at t=0.
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    changed = reaper_stop_rx.changed() => {
                        if changed.is_err() || *reaper_stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        let Some(pool) = weak_pool.upgrade() else {
                            break;
                        };
                        pool.reap_idle_nodes().await;
                    }
                }
            }
        });

        // Store handle asynchronously without blocking constructor.
        if let Ok(mut guard) = pool.reaper_task.try_lock() {
            *guard = Some(handle);
        }

        pool
    }

    pub fn event_hub(&self) -> &Arc<EventHub> {
        &self.event_hub
    }

    pub fn peer_bridge(&self) -> Option<&Arc<PeerBridgeServer>> {
        self.config.peer_bridge.as_ref()
    }

    /// Returns the number of currently warm (`PiRunner` alive) processes in the pool.
    pub async fn warm_count(&self) -> usize {
        let slot_arcs = self.all_slots();
        let mut count = 0usize;
        for arc in slot_arcs {
            let slot = arc.lock().await;
            if slot.runner.as_ref().is_some_and(|r| r.is_alive()) {
                count += 1;
            }
        }
        count
    }

    /// Returns whether `node_id` currently has a live warm `PiRunner`.
    pub async fn is_warm(&self, node_id: &str) -> bool {
        let Some(slot_arc) = self.get_slot(node_id) else {
            return false;
        };
        let slot = slot_arc.lock().await;
        slot.runner.as_ref().is_some_and(|r| r.is_alive())
    }

    /// Returns the cached `AgentNodeSummary` if present in memory.
    pub async fn node_summary(&self, node_id: &str) -> Option<AgentNodeSummary> {
        let slot_arc = self.get_slot(node_id)?;
        let slot = slot_arc.lock().await;
        Some(slot.summary.clone())
    }

    /// Registers or refreshes a node's summary & optional extra system prompt in the pool cache.
    pub async fn register_node(
        &self,
        node: AgentNodeSummary,
        extra_system_prompt: Option<String>,
    ) {
        let node_id = node.node_id.clone();
        if let Some(existing) = self.get_slot(&node_id) {
            let mut slot = existing.lock().await;
            slot.reducer.set_board_id(node.board_id.clone());
            slot.summary = node;
            if extra_system_prompt.is_some() {
                slot.extra_system_prompt = extra_system_prompt;
            }
        } else {
            let slot = NodeSlot::new(node, None, extra_system_prompt);
            let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(node_id)
                .or_insert_with(|| Arc::new(TokioMutex::new(slot)));
        }
    }

    /// Re-keys all in-memory slots from `old_board_id` to `new_board_id` (used when a pending
    /// board is claimed by a concrete `conversation_id`).
    pub async fn rebind_board(&self, old_board_id: &str, new_board_id: &str) {
        if let Some(ref bridge) = self.config.peer_bridge {
            bridge.rebind_board(old_board_id, new_board_id);
        }
        for arc in self.all_slots() {
            let mut slot = arc.lock().await;
            if slot.summary.board_id == old_board_id {
                slot.summary.board_id = new_board_id.to_string();
                slot.reducer.set_board_id(new_board_id);
            }
        }
    }

    /// Re-keys a single in-memory node slot (and its event reducer) to `new_board_id`.
    pub async fn rebind_node_board(&self, node_id: &str, new_board_id: &str) {
        if let Some(slot_arc) = self.get_slot(node_id) {
            let mut slot = slot_arc.lock().await;
            slot.summary.board_id = new_board_id.to_string();
            slot.reducer.set_board_id(new_board_id);
        }
    }

    /// Ensures `node_id` has a live warm `PiRunner`, transparently waking `Hibernated` or cold
    /// nodes via `--session <session_file>` under a per-node singleflight lock.
    pub async fn ensure_warm(self: &Arc<Self>, node_id: &str) -> Result<AgentNodeSummary, String> {
        let sf = self.singleflight_lock(node_id);
        let _sf_guard = sf.lock().await;
        self.ensure_warm_locked(node_id, None, None).await
    }

    /// Ensures the provided node is warm with an optional extra system prompt (used when spawning
    /// brand-new nodes with `context_from` or workspace scope instructions).
    pub async fn ensure_warm_node(
        self: &Arc<Self>,
        node: AgentNodeSummary,
        extra_system_prompt: Option<String>,
    ) -> Result<AgentNodeSummary, String> {
        let node_id = node.node_id.clone();
        let sf = self.singleflight_lock(&node_id);
        let _sf_guard = sf.lock().await;
        self.ensure_warm_locked(&node_id, Some(node), extra_system_prompt)
            .await
    }

    /// Explicitly hibernates an idle warm process (`NodeStatus::Idle` -> `NodeStatus::Hibernated`),
    /// preserving the card and `.jsonl` session file for transparent wake-up.
    /// Returns `Ok(true)` if a warm process was hibernated, `Ok(false)` if already cold or active.
    pub async fn hibernate_node(&self, node_id: &str) -> Result<bool, String> {
        let sf = self.singleflight_lock(node_id);
        let _sf_guard = sf.lock().await;
        self.hibernate_node_locked(node_id).await
    }

    /// Sends a user prompt (and optional images) to `node_id`, waking it transparently if cold or
    /// hibernated.
    pub async fn send_prompt(
        self: &Arc<Self>,
        node_id: &str,
        message: &str,
        images: Vec<UiImageAttachment>,
    ) -> Result<PromptAck, String> {
        self.ensure_warm(node_id).await?;
        let slot_arc = self
            .get_slot(node_id)
            .ok_or_else(|| format!("Node slot vanished: {node_id}"))?;

        let (runner, pre_events, summary_for_hook) = {
            let mut slot_guard = slot_arc.lock().await;
            let slot = &mut *slot_guard;
            let runner = slot
                .runner
                .clone()
                .ok_or_else(|| format!("Node `{node_id}` runner is not warm"))?;
            let now = util::now_ms();
            let mut evs = slot
                .reducer
                .push_user_item(message, &images, &mut slot.summary);
            slot.summary.status = NodeStatus::Running;
            slot.summary.started_at = Some(now);
            slot.summary.finished_at = None;
            slot.summary.last_error = None;
            slot.summary.activity = LiveActivity::new("thinking", "Sending prompt…", now);
            slot.summary.updated_at = now;
            slot.last_used_at = Instant::now();
            evs.push(BoardEvent::NodeUpsert {
                board_id: slot.summary.board_id.clone(),
                node: slot.summary.clone(),
            });
            (runner, evs, slot.summary.clone())
        };

        self.event_hub.publish_all(pre_events);
        self.hooks.on_node_changed(summary_for_hook).await;

        match runner.prompt(message, &images).await {
            Ok(ack) => {
                if ack.handled {
                    // Internal slash command settled immediately without an LLM turn.
                    let (settled_node, final_text, ev) = {
                        let mut slot = slot_arc.lock().await;
                        let now = util::now_ms();
                        slot.summary.status = NodeStatus::Idle;
                        slot.summary.finished_at = Some(now);
                        slot.summary.activity = LiveActivity::settled("Command handled", now);
                        slot.summary.updated_at = now;
                        slot.last_used_at = Instant::now();
                        let text = slot.reducer.latest_assistant_text().to_string();
                        let node = slot.summary.clone();
                        let ev = BoardEvent::NodeUpsert {
                            board_id: node.board_id.clone(),
                            node: node.clone(),
                        };
                        slot.notify_settled();
                        (node, text, ev)
                    };
                    self.event_hub.publish(ev);
                    self.hooks.on_node_changed(settled_node.clone()).await;
                    let _ = self.hooks.on_turn_settled(settled_node, final_text).await;
                }
                Ok(ack)
            }
            Err(err) => {
                let (err_node, evs) = {
                    let mut slot_guard = slot_arc.lock().await;
                    let slot = &mut *slot_guard;
                    let evs = slot.reducer.mark_terminated(
                        NodeStatus::Error,
                        Some(err.clone()),
                        &mut slot.summary,
                    );
                    slot.notify_settled();
                    (slot.summary.clone(), evs)
                };
                self.event_hub.publish_all(evs);
                self.hooks.on_node_changed(err_node).await;
                Err(err)
            }
        }
    }

    /// Steers a running node immediately, or falls back to `send_prompt` if currently idle/cold.
    pub async fn steer(self: &Arc<Self>, node_id: &str, message: &str) -> Result<(), String> {
        let is_active = if let Some(slot_arc) = self.get_slot(node_id) {
            let slot = slot_arc.lock().await;
            slot.runner.as_ref().is_some_and(|r| r.is_alive()) && slot.summary.status.is_active()
        } else {
            false
        };

        if !is_active {
            let _ = self.send_prompt(node_id, message, Vec::new()).await?;
            return Ok(());
        }

        let slot_arc = self
            .get_slot(node_id)
            .ok_or_else(|| format!("Node not found: {node_id}"))?;
        let (runner, pre_events, summary) = {
            let mut slot_guard = slot_arc.lock().await;
            let slot = &mut *slot_guard;
            let runner = slot
                .runner
                .clone()
                .ok_or_else(|| format!("Node `{node_id}` is not warm"))?;
            slot.last_used_at = Instant::now();
            let note = format!("steered: {}", util::truncate_chars(message.trim(), 60));
            if !slot.summary.interventions.iter().any(|i| i == &note) {
                slot.summary.interventions.push(note);
            }
            let mut evs = slot.reducer.push_user_item(message, &[], &mut slot.summary);
            evs.push(BoardEvent::NodeUpsert {
                board_id: slot.summary.board_id.clone(),
                node: slot.summary.clone(),
            });
            (runner, evs, slot.summary.clone())
        };

        self.event_hub.publish_all(pre_events);
        self.hooks.on_node_changed(summary).await;
        runner.steer(message).await.map(|_| ())
    }

    /// Queues a follow-up message on a running node, or sends a prompt if currently idle/cold.
    pub async fn follow_up(self: &Arc<Self>, node_id: &str, message: &str) -> Result<(), String> {
        let is_active = if let Some(slot_arc) = self.get_slot(node_id) {
            let slot = slot_arc.lock().await;
            slot.runner.as_ref().is_some_and(|r| r.is_alive()) && slot.summary.status.is_active()
        } else {
            false
        };

        if !is_active {
            let _ = self.send_prompt(node_id, message, Vec::new()).await?;
            return Ok(());
        }

        let slot_arc = self
            .get_slot(node_id)
            .ok_or_else(|| format!("Node not found: {node_id}"))?;
        let runner = {
            let mut slot = slot_arc.lock().await;
            slot.last_used_at = Instant::now();
            slot.runner
                .clone()
                .ok_or_else(|| format!("Node `{node_id}` is not warm"))?
        };
        runner.follow_up(message).await.map(|_| ())
    }

    /// Aborts an active turn (and active bash command if any) on `node_id`.
    pub async fn abort(&self, node_id: &str) -> Result<AgentNodeSummary, String> {
        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let (runner, has_bash) = {
            let slot = slot_arc.lock().await;
            (slot.runner.clone(), slot.reducer.has_active_bash())
        };

        if let Some(runner) = runner {
            if runner.is_alive() {
                let _ = tokio::time::timeout(Duration::from_secs(3), runner.abort()).await;
                if has_bash {
                    let _ = tokio::time::timeout(Duration::from_secs(3), runner.abort_bash()).await;
                }
            }
        }

        let (summary, evs) = {
            let mut slot_guard = slot_arc.lock().await;
            let slot = &mut *slot_guard;
            if !slot
                .summary
                .interventions
                .iter()
                .any(|i| i == "aborted by user")
            {
                slot.summary
                    .interventions
                    .push("aborted by user".to_string());
            }
            let evs = slot
                .reducer
                .mark_terminated(NodeStatus::Aborted, None, &mut slot.summary);
            slot.notify_settled();
            (slot.summary.clone(), evs)
        };
        self.event_hub.publish_all(evs);
        self.hooks.on_node_changed(summary.clone()).await;
        Ok(summary)
    }

    /// Runs a shell command inside `node_id`'s `pi` session via RPC `bash`.
    pub async fn run_bash(
        self: &Arc<Self>,
        node_id: &str,
        command: &str,
        exclude_from_context: bool,
    ) -> Result<Value, String> {
        self.ensure_warm(node_id).await?;
        let slot_arc = self
            .get_slot(node_id)
            .ok_or_else(|| format!("Node not found: {node_id}"))?;

        let (runner, item_id, start_evs) = {
            let mut slot_guard = slot_arc.lock().await;
            let slot = &mut *slot_guard;
            let runner = slot
                .runner
                .clone()
                .ok_or_else(|| format!("Node `{node_id}` is not warm"))?;
            slot.last_used_at = Instant::now();
            let (item_id, evs) =
                slot.reducer
                    .push_bash_start(command, exclude_from_context, &mut slot.summary);
            (runner, item_id, evs)
        };
        self.event_hub.publish_all(start_evs);

        let res = runner.bash(command, exclude_from_context).await;
        match res {
            Ok(data) => {
                let output = data
                    .get("output")
                    .or_else(|| data.get("stdout"))
                    .and_then(Value::as_str);
                let exit_code = data
                    .get("exitCode")
                    .or_else(|| data.get("exit_code"))
                    .and_then(Value::as_i64)
                    .map(|c| c as i32);
                let is_err = data
                    .get("cancelled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || exit_code.is_some_and(|c| c != 0);

                let (finish_evs, summary) = {
                    let mut slot_guard = slot_arc.lock().await;
                    let slot = &mut *slot_guard;
                    slot.last_used_at = Instant::now();
                    let evs = slot.reducer.finish_bash(
                        &item_id,
                        output,
                        exit_code,
                        is_err,
                        &mut slot.summary,
                    );
                    (evs, slot.summary.clone())
                };
                self.event_hub.publish_all(finish_evs);
                self.hooks.on_node_changed(summary).await;
                Ok(data)
            }
            Err(err) => {
                let (finish_evs, summary) = {
                    let mut slot_guard = slot_arc.lock().await;
                    let slot = &mut *slot_guard;
                    let evs = slot.reducer.finish_bash(
                        &item_id,
                        Some(&err),
                        None,
                        true,
                        &mut slot.summary,
                    );
                    (evs, slot.summary.clone())
                };
                self.event_hub.publish_all(finish_evs);
                self.hooks.on_node_changed(summary).await;
                Err(err)
            }
        }
    }

    /// Switches model (and optionally thinking effort) on `node_id`.
    pub async fn set_model(
        &self,
        node_id: &str,
        model_spec: &str,
        thinking: Option<ThinkingEffort>,
    ) -> Result<AgentNodeSummary, String> {
        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let trimmed = model_spec.trim();
        if trimmed.is_empty() {
            return Err("Model specification must not be empty".to_string());
        }
        let (provider, model_id) = match trimmed.split_once('/') {
            Some((p, m)) => (p.trim(), m.trim()),
            None => ("", trimmed),
        };

        let runner = {
            let slot = slot_arc.lock().await;
            slot.runner.clone().filter(|r| r.is_alive())
        };
        if let Some(runner) = runner {
            runner.set_model(provider, model_id).await?;
            if let Some(level) = thinking {
                runner.set_thinking_level(level).await?;
            }
        }

        let (summary, ev) = {
            let mut slot = slot_arc.lock().await;
            let now = util::now_ms();
            slot.summary.model = Some(trimmed.to_string());
            slot.summary.brand = util::classify_brand(trimmed);
            if let Some(level) = thinking {
                slot.summary.thinking = Some(level);
            }
            slot.summary.updated_at = now;
            slot.last_used_at = Instant::now();
            let note = format!("model switched to {}", util::short_model_label(trimmed));
            if !slot.summary.interventions.iter().any(|i| i == &note) {
                slot.summary.interventions.push(note);
            }
            let ev = BoardEvent::NodeUpsert {
                board_id: slot.summary.board_id.clone(),
                node: slot.summary.clone(),
            };
            (slot.summary.clone(), ev)
        };
        self.event_hub.publish(ev);
        self.hooks.on_node_changed(summary.clone()).await;
        Ok(summary)
    }

    /// Updates thinking effort on `node_id`.
    pub async fn set_thinking(
        &self,
        node_id: &str,
        thinking: ThinkingEffort,
    ) -> Result<AgentNodeSummary, String> {
        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let runner = {
            let slot = slot_arc.lock().await;
            slot.runner.clone().filter(|r| r.is_alive())
        };
        if let Some(runner) = runner {
            runner.set_thinking_level(thinking).await?;
        }

        let (summary, ev) = {
            let mut slot = slot_arc.lock().await;
            slot.summary.thinking = Some(thinking);
            slot.summary.updated_at = util::now_ms();
            slot.last_used_at = Instant::now();
            let ev = BoardEvent::NodeUpsert {
                board_id: slot.summary.board_id.clone(),
                node: slot.summary.clone(),
            };
            (slot.summary.clone(), ev)
        };
        self.event_hub.publish(ev);
        self.hooks.on_node_changed(summary.clone()).await;
        Ok(summary)
    }

    /// Changes execution mode (`Readonly` <-> `Write`), cleanly restarting any warm runner so
    /// CLI sandbox flags (`--no-mcp`, `--tools`, `--exclude-tools`) and peer env vars take effect.
    pub async fn set_mode(
        self: &Arc<Self>,
        node_id: &str,
        mode: ExecMode,
    ) -> Result<AgentNodeSummary, String> {
        let sf = self.singleflight_lock(node_id);
        let _sf_guard = sf.lock().await;

        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let (was_warm, prev_mode, old_runner, old_task, updated_summary) = {
            let mut slot = slot_arc.lock().await;
            let prev_mode = slot.summary.mode;
            let was_warm = slot.runner.as_ref().is_some_and(|r| r.is_alive());
            slot.summary.mode = mode;
            slot.summary.updated_at = util::now_ms();
            if prev_mode != mode {
                let note = format!("mode changed to {}", mode.as_str());
                if !slot.summary.interventions.iter().any(|i| i == &note) {
                    slot.summary.interventions.push(note);
                }
            }
            if was_warm && prev_mode != mode {
                slot.runner_gen = self.runner_gen_counter.fetch_add(1, Ordering::Relaxed);
                let r = slot.runner.take();
                let t = slot.event_task.take();
                (true, prev_mode, r, t, slot.summary.clone())
            } else {
                (was_warm, prev_mode, None, None, slot.summary.clone())
            }
        };

        self.hooks.on_node_changed(updated_summary.clone()).await;

        if was_warm && prev_mode != mode {
            if let Some(ref bridge) = self.config.peer_bridge {
                bridge.unregister_node(node_id);
            }
            if let Some(runner) = old_runner {
                let _ = runner.abort().await;
                runner
                    .shutdown(
                        self.config.shutdown_term_timeout,
                        self.config.shutdown_kill_timeout,
                    )
                    .await;
            }
            if let Some(task) = old_task {
                task.abort();
            }
            return self
                .ensure_warm_locked(node_id, Some(updated_summary), None)
                .await;
        }

        self.event_hub.publish(BoardEvent::NodeUpsert {
            board_id: updated_summary.board_id.clone(),
            node: updated_summary.clone(),
        });
        Ok(updated_summary)
    }

    /// Renames a node's session title/handle label and notifies any warm `pi` subprocess.
    pub async fn rename(
        &self,
        node_id: &str,
        new_name: &str,
    ) -> Result<AgentNodeSummary, String> {
        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let clean = new_name.trim().trim_start_matches('@');
        if clean.is_empty() {
            return Err("Name must not be empty".to_string());
        }

        let runner = {
            let slot = slot_arc.lock().await;
            slot.runner.clone().filter(|r| r.is_alive())
        };
        if let Some(runner) = runner {
            let _ = runner.set_session_name(clean).await;
        }

        if let Some(ref bridge) = self.config.peer_bridge {
            bridge.update_node_handle(node_id, clean);
        }

        let (summary, ev) = {
            let mut slot = slot_arc.lock().await;
            slot.summary.title = clean.to_string();
            slot.summary.handle = clean.to_string();
            slot.summary.handle_locked = true;
            slot.summary.updated_at = util::now_ms();
            let ev = BoardEvent::NodeUpsert {
                board_id: slot.summary.board_id.clone(),
                node: slot.summary.clone(),
            };
            (slot.summary.clone(), ev)
        };
        self.event_hub.publish(ev);
        self.hooks.on_node_changed(summary.clone()).await;
        Ok(summary)
    }

    /// Clears any queued steering / follow-up messages on `node_id`.
    pub async fn clear_queue(&self, node_id: &str) -> Result<AgentNodeSummary, String> {
        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let runner = {
            let slot = slot_arc.lock().await;
            slot.runner.clone().filter(|r| r.is_alive())
        };
        if let Some(runner) = runner {
            let _ = runner.clear_queue().await;
        }
        let (summary, ev) = {
            let mut slot = slot_arc.lock().await;
            let q_ev = slot.reducer.clear_queues();
            (slot.summary.clone(), q_ev)
        };
        self.event_hub.publish(ev);
        Ok(summary)
    }

    /// Queries live RPC `get_session_stats` if `node_id` is warm, returning raw JSON stats.
    pub async fn query_live_stats(&self, node_id: &str) -> Option<Value> {
        let slot_arc = self.get_slot(node_id)?;
        let runner = {
            let slot = slot_arc.lock().await;
            slot.runner.clone().filter(|r| r.is_alive())
        }?;
        runner.get_session_stats().await.ok()
    }

    /// Triggers RPC context compaction on `node_id` (waking it first if hibernated).
    pub async fn compact(
        self: &Arc<Self>,
        node_id: &str,
        instructions: Option<&str>,
    ) -> Result<Value, String> {
        self.ensure_warm(node_id).await?;
        let slot_arc = self
            .get_slot(node_id)
            .ok_or_else(|| format!("Node not found: {node_id}"))?;
        let runner = {
            let mut slot = slot_arc.lock().await;
            slot.last_used_at = Instant::now();
            slot.runner
                .clone()
                .ok_or_else(|| format!("Node `{node_id}` is not warm"))?
        };
        runner.compact(instructions).await
    }

    /// Starts a fresh session inside `node_id`, clearing timeline items and resetting metrics.
    pub async fn new_session(&self, node_id: &str) -> Result<AgentNodeSummary, String> {
        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let runner = {
            let slot = slot_arc.lock().await;
            slot.runner.clone().filter(|r| r.is_alive())
        };

        let mut new_sid = util::uuid_v7();
        let mut new_file: Option<String> = None;

        if let Some(runner) = runner {
            runner.new_session().await?;
            if let Ok(state) = runner.get_state().await {
                if let Some(sid) = state
                    .get("sessionId")
                    .or_else(|| state.get("session_id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    new_sid = sid.to_string();
                }
                if let Some(sf) = state
                    .get("sessionFile")
                    .or_else(|| state.get("session_file"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    new_file = Some(sf.to_string());
                }
            }
        }

        let (summary, ev) = {
            let mut slot = slot_arc.lock().await;
            let now = util::now_ms();
            slot.reducer.clear_stream();
            slot.summary.session_id = new_sid;
            slot.summary.session_file = new_file;
            slot.summary.status = if slot.runner.as_ref().is_some_and(|r| r.is_alive()) {
                NodeStatus::Idle
            } else {
                NodeStatus::Hibernated
            };
            slot.summary.conclusion_preview = None;
            slot.summary.last_error = None;
            slot.summary.task_brief.clear();
            slot.summary.title = format!("@{}", slot.summary.handle);
            slot.summary.started_at = None;
            slot.summary.finished_at = None;
            slot.summary.token_total = 0;
            slot.summary.context_pct = None;
            slot.summary.decode_tps = None;
            slot.summary.touched_files.clear();
            slot.summary.diff_stat = None;
            slot.summary.interventions.clear();
            slot.summary.activity = LiveActivity::settled("New session started", now);
            slot.summary.updated_at = now;
            slot.last_used_at = Instant::now();
            let ev = BoardEvent::NodeUpsert {
                board_id: slot.summary.board_id.clone(),
                node: slot.summary.clone(),
            };
            (slot.summary.clone(), ev)
        };
        self.event_hub.publish(ev);
        self.hooks.on_node_changed(summary.clone()).await;
        Ok(summary)
    }

    /// Returns the live or cold-hydrated `NodeDetailStream` for `node_id`.
    pub async fn get_detail_stream(&self, node_id: &str) -> Result<NodeDetailStream, String> {
        if let Some(slot_arc) = self.get_slot(node_id) {
            let needs_hydrate = {
                let slot = slot_arc.lock().await;
                slot.reducer.stream().items.is_empty()
                    && slot.runner.is_none()
                    && slot.summary.session_file.is_some()
            };
            if needs_hydrate {
                let summary = {
                    let slot = slot_arc.lock().await;
                    slot.summary.clone()
                };
                if let Some(cold) = self.hooks.load_cold_stream(&summary).await {
                    let mut slot = slot_arc.lock().await;
                    if slot.reducer.stream().items.is_empty() {
                        slot.reducer =
                            PiEventReducer::from_stream(summary.board_id.clone(), cold);
                    }
                }
            }
            let slot = slot_arc.lock().await;
            return Ok(slot.reducer.stream().clone());
        }

        let summary = self
            .hooks
            .load_node(node_id)
            .await
            .ok_or_else(|| format!("Node not found: {node_id}"))?;
        let cold = self.hooks.load_cold_stream(&summary).await;
        let slot = NodeSlot::new(summary, cold, None);
        let stream = slot.reducer.stream().clone();
        let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(node_id.to_string())
            .or_insert_with(|| Arc::new(TokioMutex::new(slot)));
        Ok(stream)
    }

    /// Appends a peer message block to `node_id`'s detail stream and publishes UI events.
    pub async fn record_peer_message(
        &self,
        node_id: &str,
        direction: &str,
        peer_node_id: &str,
        peer_handle: &str,
        text: &str,
        hop_count: u8,
    ) -> Result<(), String> {
        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let (evs, summary) = {
            let mut slot_guard = slot_arc.lock().await;
            let slot = &mut *slot_guard;
            let evs = slot.reducer.push_peer_item(
                direction,
                peer_node_id,
                peer_handle,
                text,
                hop_count,
                &mut slot.summary,
            );
            (evs, slot.summary.clone())
        };
        self.event_hub.publish_all(evs);
        self.hooks.on_node_changed(summary).await;
        Ok(())
    }

    /// Waits until `node_id` reaches a settled status (`Idle`, `Hibernated`, `Aborted`, `Error`),
    /// `timeout` elapses, or `cancel_rx` fires.
    pub async fn wait_settled(
        &self,
        node_id: &str,
        timeout: Duration,
        mut cancel_rx: Option<oneshot::Receiver<()>>,
    ) -> Result<SettleOutcome, String> {
        let slot_arc = self.ensure_slot_loaded(node_id).await?;
        let deadline = tokio::time::Instant::now() + timeout;

        let mut settle_rx = {
            let slot = slot_arc.lock().await;
            if slot.summary.status.is_settled() {
                return Ok(SettleOutcome {
                    node: slot.summary.clone(),
                    final_text: slot.reducer.latest_assistant_text().to_string(),
                    timed_out: false,
                    cancelled: false,
                });
            }
            slot.settle_tx.subscribe()
        };

        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                let slot = slot_arc.lock().await;
                return Ok(SettleOutcome {
                    node: slot.summary.clone(),
                    final_text: slot.reducer.latest_assistant_text().to_string(),
                    timed_out: true,
                    cancelled: false,
                });
            }

            let wait_result = if let Some(ref mut rx) = cancel_rx {
                tokio::select! {
                    biased;
                    _ = rx => WaitStep::Cancelled,
                    res = tokio::time::timeout(remaining, settle_rx.changed()) => match res {
                        Ok(Ok(())) => WaitStep::Changed,
                        Ok(Err(_)) => WaitStep::Closed,
                        Err(_) => WaitStep::TimedOut,
                    }
                }
            } else {
                match tokio::time::timeout(remaining, settle_rx.changed()).await {
                    Ok(Ok(())) => WaitStep::Changed,
                    Ok(Err(_)) => WaitStep::Closed,
                    Err(_) => WaitStep::TimedOut,
                }
            };

            let slot = slot_arc.lock().await;
            if slot.summary.status.is_settled() {
                return Ok(SettleOutcome {
                    node: slot.summary.clone(),
                    final_text: slot.reducer.latest_assistant_text().to_string(),
                    timed_out: false,
                    cancelled: false,
                });
            }

            match wait_result {
                WaitStep::Cancelled => {
                    return Ok(SettleOutcome {
                        node: slot.summary.clone(),
                        final_text: slot.reducer.latest_assistant_text().to_string(),
                        timed_out: false,
                        cancelled: true,
                    });
                }
                WaitStep::TimedOut | WaitStep::Closed => {
                    return Ok(SettleOutcome {
                        node: slot.summary.clone(),
                        final_text: slot.reducer.latest_assistant_text().to_string(),
                        timed_out: matches!(wait_result, WaitStep::TimedOut),
                        cancelled: false,
                    });
                }
                WaitStep::Changed => {}
            }
        }
    }

    /// Terminates and removes a node's warm runner and in-memory slot cleanly.
    pub async fn kill_node(&self, node_id: &str) -> Result<(), String> {
        let sf = self.singleflight_lock(node_id);
        let _sf_guard = sf.lock().await;

        let slot_arc = {
            let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(node_id)
        };
        if let Some(ref bridge) = self.config.peer_bridge {
            bridge.unregister_node(node_id);
        }

        if let Some(slot_arc) = slot_arc {
            let (runner, event_task) = {
                let mut slot = slot_arc.lock().await;
                slot.runner_gen = self.runner_gen_counter.fetch_add(1, Ordering::Relaxed);
                slot.summary.status = NodeStatus::Aborted;
                slot.summary.finished_at = Some(util::now_ms());
                slot.notify_settled();
                (slot.runner.take(), slot.event_task.take())
            };
            if let Some(runner) = runner {
                runner
                    .shutdown(
                        self.config.shutdown_term_timeout,
                        self.config.shutdown_kill_timeout,
                    )
                    .await;
            }
            if let Some(task) = event_task {
                task.abort();
            }
        }

        let mut sf_map = self.singleflight.lock().unwrap_or_else(|e| e.into_inner());
        sf_map.remove(node_id);
        Ok(())
    }

    /// Shuts down all warm runners concurrently in a `JoinSet` within a `<2.5s` ceiling.
    pub async fn shutdown_all(&self) {
        let _ = self.reaper_stop_tx.send(true);
        if let Some(reaper) = self.reaper_task.lock().await.take() {
            reaper.abort();
        }

        let drained: Vec<(String, Arc<TokioMutex<NodeSlot>>)> = {
            let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().collect()
        };

        let mut join_set: JoinSet<()> = JoinSet::new();
        let term_timeout = self.config.shutdown_term_timeout;
        let kill_timeout = self.config.shutdown_kill_timeout;

        for (node_id, slot_arc) in drained {
            if let Some(ref bridge) = self.config.peer_bridge {
                bridge.unregister_node(&node_id);
            }
            let (runner, event_task) = {
                let mut slot = slot_arc.lock().await;
                slot.runner_gen = self.runner_gen_counter.fetch_add(1, Ordering::Relaxed);
                slot.notify_settled();
                (slot.runner.take(), slot.event_task.take())
            };
            if let Some(task) = event_task {
                task.abort();
            }
            if let Some(runner) = runner {
                join_set.spawn(async move {
                    runner.shutdown(term_timeout, kill_timeout).await;
                });
            }
        }

        let _ = tokio::time::timeout(SHUTDOWN_CEILING, async {
            while join_set.join_next().await.is_some() {}
        })
        .await;
    }

    // ------------------------------------------------------------------------
    // Internal Helpers
    // ------------------------------------------------------------------------

    async fn ensure_warm_locked(
        self: &Arc<Self>,
        node_id: &str,
        provided_node: Option<AgentNodeSummary>,
        extra_system_prompt: Option<String>,
    ) -> Result<AgentNodeSummary, String> {
        // Fast path: already warm and alive.
        if let Some(slot_arc) = self.get_slot(node_id) {
            let mut slot = slot_arc.lock().await;
            if let Some(ref extra) = extra_system_prompt {
                slot.extra_system_prompt = Some(extra.clone());
            }
            if slot.runner.as_ref().is_some_and(|r| r.is_alive()) {
                slot.last_used_at = Instant::now();
                return Ok(slot.summary.clone());
            }
        }

        // Resolve latest node summary from provided argument, persistent store, or cache.
        let mut summary = if let Some(n) = provided_node {
            n
        } else if let Some(loaded) = self.hooks.load_node(node_id).await {
            loaded
        } else if let Some(slot_arc) = self.get_slot(node_id) {
            slot_arc.lock().await.summary.clone()
        } else {
            return Err(format!("Node not found: {node_id}"));
        };

        let was_hibernated = summary.status == NodeStatus::Hibernated;

        // Ensure slot exists and hydrate cold stream if empty.
        let slot_arc = if let Some(existing) = self.get_slot(node_id) {
            let should_load_cold = {
                let mut slot = existing.lock().await;
                slot.summary = summary.clone();
                slot.reducer.set_board_id(summary.board_id.clone());
                if extra_system_prompt.is_some() {
                    slot.extra_system_prompt = extra_system_prompt.clone();
                }
                slot.reducer.stream().items.is_empty() && summary.session_file.is_some()
            };
            if should_load_cold {
                if let Some(cold) = self.hooks.load_cold_stream(&summary).await {
                    let mut slot = existing.lock().await;
                    if slot.reducer.stream().items.is_empty() {
                        slot.reducer =
                            PiEventReducer::from_stream(summary.board_id.clone(), cold);
                    }
                }
            }
            existing
        } else {
            let cold = if summary.session_file.is_some() {
                self.hooks.load_cold_stream(&summary).await
            } else {
                None
            };
            let arc = Arc::new(TokioMutex::new(NodeSlot::new(
                summary.clone(),
                cold,
                extra_system_prompt.clone(),
            )));
            let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(node_id.to_string(), Arc::clone(&arc));
            arc
        };

        // Enforce LRU warm capacity before spawning a new child process.
        self.evict_lru_idle_if_needed(node_id).await;

        let effective_extra_prompt = {
            let mut slot = slot_arc.lock().await;
            let now = util::now_ms();
            slot.summary.status = NodeStatus::Spawning;
            if slot.summary.started_at.is_none() || slot.summary.finished_at.is_some() {
                slot.summary.started_at = Some(now);
                slot.summary.finished_at = None;
            }
            slot.summary.activity = LiveActivity::new(
                "thinking",
                if was_hibernated {
                    "Waking session…"
                } else {
                    "Starting pi…"
                },
                now,
            );
            slot.summary.updated_at = now;
            summary = slot.summary.clone();
            slot.extra_system_prompt.clone()
        };
        self.event_hub.publish(BoardEvent::NodeUpsert {
            board_id: summary.board_id.clone(),
            node: summary.clone(),
        });

        // Register with PeerBridgeServer if enabled.
        let (peer_socket, peer_token, peer_extension_path) = match self.config.peer_bridge {
            Some(ref bridge) => {
                let token = bridge.register_node_with_handle(
                    &summary.node_id,
                    &summary.board_id,
                    Some(&summary.handle),
                    summary.depth,
                    summary.mode,
                );
                (
                    Some(bridge.socket_path().to_path_buf()),
                    Some(token),
                    Some(bridge.extension_path().to_path_buf()),
                )
            }
            None => (None, None, None),
        };

        let spawn_cfg = SpawnRunnerConfig {
            node_id: summary.node_id.clone(),
            board_id: summary.board_id.clone(),
            cwd: PathBuf::from(&summary.cwd),
            session_id: summary.session_id.clone(),
            session_file: summary.session_file.as_ref().map(PathBuf::from),
            model: summary.model.clone(),
            thinking: summary.thinking,
            mode: summary.mode,
            role: summary.role,
            name: Some(summary.handle.clone()),
            depth: summary.depth,
            peer_socket,
            peer_token,
            peer_extension_path,
            extra_system_prompt: effective_extra_prompt,
        };

        let spawn_result = match self.config.pi_bin {
            Some(ref bin) => PiRunner::spawn_with_bin(spawn_cfg, bin.clone()),
            None => PiRunner::spawn(spawn_cfg),
        };

        let (runner, event_rx) = match spawn_result {
            Ok(pair) => pair,
            Err(err) => {
                if let Some(ref bridge) = self.config.peer_bridge {
                    bridge.unregister_node(node_id);
                }
                let (err_node, evs) = {
                    let mut slot_guard = slot_arc.lock().await;
                    let slot = &mut *slot_guard;
                    let evs = slot.reducer.mark_terminated(
                        NodeStatus::Error,
                        Some(err.clone()),
                        &mut slot.summary,
                    );
                    slot.notify_settled();
                    (slot.summary.clone(), evs)
                };
                self.event_hub.publish_all(evs);
                self.hooks.on_node_changed(err_node).await;
                return Err(err);
            }
        };

        // Best-effort initial state hydration (discovers `session_file`, `model`, `thinking`).
        if let Ok(Ok(state)) =
            tokio::time::timeout(Duration::from_secs(5), runner.get_state()).await
        {
            hydrate_summary_from_state(&mut summary, &state);
        }

        let runner_gen = self.runner_gen_counter.fetch_add(1, Ordering::Relaxed);
        let event_task = self.spawn_event_consumer(
            node_id.to_string(),
            Arc::clone(&slot_arc),
            runner_gen,
            event_rx,
        );

        let ready_summary = {
            let mut slot = slot_arc.lock().await;
            let now = util::now_ms();
            slot.summary.session_id = summary.session_id;
            if summary.session_file.is_some() {
                slot.summary.session_file = summary.session_file;
            }
            if slot.summary.model.is_none() && summary.model.is_some() {
                slot.summary.model = summary.model;
                slot.summary.brand = summary.brand;
            }
            if slot.summary.thinking.is_none() && summary.thinking.is_some() {
                slot.summary.thinking = summary.thinking;
            }
            slot.summary.status = NodeStatus::Idle;
            slot.summary.activity = LiveActivity::settled(
                if was_hibernated { "Woken · ready" } else { "Ready" },
                now,
            );
            slot.summary.updated_at = now;
            slot.runner = Some(runner);
            slot.runner_gen = runner_gen;
            slot.event_task = Some(event_task);
            slot.last_used_at = Instant::now();
            slot.summary.clone()
        };

        self.hooks.on_node_changed(ready_summary.clone()).await;
        self.event_hub.publish(BoardEvent::NodeUpsert {
            board_id: ready_summary.board_id.clone(),
            node: ready_summary.clone(),
        });

        Ok(ready_summary)
    }

    fn spawn_event_consumer(
        self: &Arc<Self>,
        node_id: String,
        slot_arc: Arc<TokioMutex<NodeSlot>>,
        runner_gen: u64,
        mut event_rx: mpsc::UnboundedReceiver<RunnerOutput>,
    ) -> JoinHandle<()> {
        let pool = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(output) = event_rx.recv().await {
                match output {
                    RunnerOutput::Event(val) => {
                        let event_type = val
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let is_settled_event = event_type == "agent_settled";
                        let is_turn_end_event = event_type == "turn_end";

                        let (events, settled_info, turn_end_runner, changed_node) = {
                            let mut slot_guard = slot_arc.lock().await;
                            let slot = &mut *slot_guard;
                            if slot.runner_gen != runner_gen {
                                return;
                            }
                            slot.last_used_at = Instant::now();
                            let evs = slot.reducer.apply_rpc_event(&val, &mut slot.summary);
                            let has_node_upsert = evs
                                .iter()
                                .any(|e| matches!(e, BoardEvent::NodeUpsert { .. }));
                            let changed = if has_node_upsert {
                                Some(slot.summary.clone())
                            } else {
                                None
                            };
                            let settled = if is_settled_event {
                                Some((
                                    slot.summary.clone(),
                                    slot.reducer.latest_assistant_text().to_string(),
                                    slot.runner.clone(),
                                ))
                            } else {
                                None
                            };
                            let turn_end = if is_turn_end_event && !is_settled_event {
                                slot.runner.clone().filter(|r| r.is_alive())
                            } else {
                                None
                            };
                            (evs, settled, turn_end, changed)
                        };

                        if !events.is_empty() {
                            pool.event_hub.publish_all(events);
                        }

                        if let Some(runner) = turn_end_runner {
                            let pool_bg = Arc::clone(&pool);
                            let slot_bg = Arc::clone(&slot_arc);
                            tokio::spawn(async move {
                                if let Ok(Ok(stats)) = tokio::time::timeout(
                                    Duration::from_millis(800),
                                    runner.get_session_stats(),
                                )
                                .await
                                {
                                    let (stat_evs, updated_node) = {
                                        let mut slot_guard = slot_bg.lock().await;
                                        let slot = &mut *slot_guard;
                                        if slot.runner_gen == runner_gen {
                                            let evs = slot
                                                .reducer
                                                .apply_session_stats(&stats, &mut slot.summary);
                                            let node_opt = if evs.is_empty() {
                                                None
                                            } else {
                                                Some(slot.summary.clone())
                                            };
                                            (evs, node_opt)
                                        } else {
                                            (Vec::new(), None)
                                        }
                                    };
                                    if !stat_evs.is_empty() {
                                        pool_bg.event_hub.publish_all(stat_evs);
                                    }
                                    if let Some(node) = updated_node {
                                        pool_bg.hooks.on_node_changed(node).await;
                                    }
                                }
                            });
                        }

                        if let Some((mut settled_node, final_text, maybe_runner)) = settled_info {
                            // Clear any lingering non-blocking peer hop depth on turn settlement.
                            if let Some(ref bridge) = pool.config.peer_bridge {
                                bridge.clear_node_hop(&node_id);
                            }

                            // Best-effort refresh of session stats (context % and total tokens).
                            if let Some(runner) = maybe_runner.filter(|r| r.is_alive()) {
                                if let Ok(Ok(stats)) = tokio::time::timeout(
                                    Duration::from_millis(800),
                                    runner.get_session_stats(),
                                )
                                .await
                                {
                                    let stat_evs = {
                                        let mut slot_guard = slot_arc.lock().await;
                                        let slot = &mut *slot_guard;
                                        if slot.runner_gen == runner_gen {
                                            let evs = slot
                                                .reducer
                                                .apply_session_stats(&stats, &mut slot.summary);
                                            settled_node = slot.summary.clone();
                                            evs
                                        } else {
                                            Vec::new()
                                        }
                                    };
                                    if !stat_evs.is_empty() {
                                        pool.event_hub.publish_all(stat_evs);
                                    }
                                }
                            }

                            // Invoke turn-settled hook (e.g., git worktree diff_stat capture).
                            if let Some(updated_by_hook) =
                                pool.hooks.on_turn_settled(settled_node.clone(), final_text).await
                            {
                                let ev = {
                                    let mut slot = slot_arc.lock().await;
                                    if slot.runner_gen == runner_gen {
                                        slot.summary = updated_by_hook.clone();
                                        Some(BoardEvent::NodeUpsert {
                                            board_id: updated_by_hook.board_id.clone(),
                                            node: updated_by_hook.clone(),
                                        })
                                    } else {
                                        None
                                    }
                                };
                                if let Some(ev) = ev {
                                    pool.event_hub.publish(ev);
                                }
                                pool.hooks.on_node_changed(updated_by_hook).await;
                            } else {
                                pool.hooks.on_node_changed(settled_node).await;
                            }

                            // Wake `wait_settled` callers AFTER hooks & final NodeUpsert complete.
                            let mut slot = slot_arc.lock().await;
                            if slot.runner_gen == runner_gen {
                                slot.notify_settled();
                            }
                        } else if let Some(node) = changed_node {
                            pool.hooks.on_node_changed(node).await;
                        }
                    }
                    RunnerOutput::Exited { code, stderr_tail } => {
                        let maybe_crash = {
                            let mut slot_guard = slot_arc.lock().await;
                            let slot = &mut *slot_guard;
                            if slot.runner_gen != runner_gen {
                                // Intentional hibernation, mode restart, or kill.
                                return;
                            }
                            slot.runner = None;
                            let was_active = slot.summary.status.is_active();
                            let evs = if was_active {
                                let err_msg = if stderr_tail.trim().is_empty() {
                                    format!("pi process exited unexpectedly (code={code:?})")
                                } else {
                                    format!(
                                        "pi process exited (code={code:?}): {}",
                                        util::truncate_chars(stderr_tail.trim(), 200)
                                    )
                                };
                                slot.reducer.mark_terminated(
                                    NodeStatus::Error,
                                    Some(err_msg),
                                    &mut slot.summary,
                                )
                            } else if slot.summary.status == NodeStatus::Idle {
                                let now = util::now_ms();
                                slot.summary.status = NodeStatus::Hibernated;
                                slot.summary.activity =
                                    LiveActivity::settled("Hibernated · wakes on message", now);
                                slot.summary.updated_at = now;
                                vec![BoardEvent::NodeUpsert {
                                    board_id: slot.summary.board_id.clone(),
                                    node: slot.summary.clone(),
                                }]
                            } else {
                                Vec::new()
                            };
                            slot.notify_settled();
                            Some((slot.summary.clone(), evs))
                        };

                        if let Some(ref bridge) = pool.config.peer_bridge {
                            bridge.unregister_node(&node_id);
                        }
                        if let Some((node, evs)) = maybe_crash {
                            if !evs.is_empty() {
                                pool.event_hub.publish_all(evs);
                            }
                            pool.hooks.on_node_changed(node).await;
                        }
                        return;
                    }
                }
            }
        })
    }

    async fn hibernate_node_locked(&self, node_id: &str) -> Result<bool, String> {
        let Some(slot_arc) = self.get_slot(node_id) else {
            return Ok(false);
        };

        let (runner, event_task, hibernated_summary) = {
            let mut slot = slot_arc.lock().await;
            let has_runner = slot.runner.is_some();
            if !has_runner || slot.summary.status.is_active() {
                return Ok(false);
            }
            slot.runner_gen = self.runner_gen_counter.fetch_add(1, Ordering::Relaxed);
            let runner = slot.runner.take();
            let event_task = slot.event_task.take();
            let now = util::now_ms();
            slot.summary.status = NodeStatus::Hibernated;
            slot.summary.activity = LiveActivity::settled("Hibernated · wakes on message", now);
            slot.summary.updated_at = now;
            slot.notify_settled();
            (runner, event_task, slot.summary.clone())
        };

        if let Some(ref bridge) = self.config.peer_bridge {
            bridge.unregister_node(node_id);
        }
        if let Some(runner) = runner {
            runner
                .shutdown(
                    self.config.shutdown_term_timeout,
                    self.config.shutdown_kill_timeout,
                )
                .await;
        }
        if let Some(task) = event_task {
            task.abort();
        }

        self.hooks.on_node_changed(hibernated_summary.clone()).await;
        self.event_hub.publish(BoardEvent::NodeUpsert {
            board_id: hibernated_summary.board_id.clone(),
            node: hibernated_summary,
        });
        Ok(true)
    }

    async fn evict_lru_idle_if_needed(&self, exclude_node_id: &str) {
        let mut candidates: Vec<(String, Instant)> = Vec::new();
        let mut warm_total = 0usize;

        for arc in self.all_slots() {
            let slot = arc.lock().await;
            if slot.runner.as_ref().is_some_and(|r| r.is_alive()) {
                warm_total += 1;
                if slot.summary.node_id != exclude_node_id && slot.summary.status.is_settled() {
                    candidates.push((slot.summary.node_id.clone(), slot.last_used_at));
                }
            }
        }

        if warm_total < self.config.max_warm {
            return;
        }

        candidates.sort_by_key(|(_, ts)| *ts);
        let to_evict = warm_total.saturating_sub(self.config.max_warm) + 1;
        let mut evicted = 0usize;

        for (cand_id, _) in candidates {
            if evicted >= to_evict {
                break;
            }
            let sf = self.singleflight_lock(&cand_id);
            // Non-blocking try_lock guarantees zero cyclic deadlock with concurrent spawns.
            let Ok(_guard) = sf.try_lock() else {
                continue;
            };
            if let Ok(true) = self.hibernate_node_locked(&cand_id).await {
                evicted += 1;
            }
        }
    }

    async fn reap_idle_nodes(&self) {
        let mut expired: Vec<String> = Vec::new();
        let mut settled_warm: Vec<(String, Instant)> = Vec::new();
        let mut warm_total = 0usize;

        for arc in self.all_slots() {
            let slot = arc.lock().await;
            if slot.runner.as_ref().is_some_and(|r| r.is_alive()) {
                warm_total += 1;
                if slot.summary.status == NodeStatus::Idle
                    && slot.last_used_at.elapsed() >= self.config.idle_ttl
                {
                    expired.push(slot.summary.node_id.clone());
                } else if slot.summary.status.is_settled() {
                    settled_warm.push((slot.summary.node_id.clone(), slot.last_used_at));
                }
            }
        }

        for id in &expired {
            let sf = self.singleflight_lock(id);
            if let Ok(_guard) = sf.try_lock() {
                if let Ok(true) = self.hibernate_node_locked(id).await {
                    warm_total = warm_total.saturating_sub(1);
                }
            };
        }

        if warm_total > self.config.max_warm {
            settled_warm.sort_by_key(|(_, ts)| *ts);
            let excess = warm_total - self.config.max_warm;
            let mut trimmed = 0usize;
            for (id, _) in settled_warm {
                if trimmed >= excess {
                    break;
                }
                let sf = self.singleflight_lock(&id);
                if let Ok(_guard) = sf.try_lock() {
                    if let Ok(true) = self.hibernate_node_locked(&id).await {
                        trimmed += 1;
                    }
                };
            }
        }
    }

    async fn ensure_slot_loaded(&self, node_id: &str) -> Result<Arc<TokioMutex<NodeSlot>>, String> {
        if let Some(existing) = self.get_slot(node_id) {
            return Ok(existing);
        }
        let summary = self
            .hooks
            .load_node(node_id)
            .await
            .ok_or_else(|| format!("Node not found: {node_id}"))?;
        let cold = if summary.session_file.is_some() {
            self.hooks.load_cold_stream(&summary).await
        } else {
            None
        };
        let slot = Arc::new(TokioMutex::new(NodeSlot::new(summary, cold, None)));
        let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Arc::clone(
            map.entry(node_id.to_string()).or_insert(slot),
        ))
    }

    fn singleflight_lock(&self, node_id: &str) -> Arc<TokioMutex<()>> {
        let mut map = self.singleflight.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            map.entry(node_id.to_string())
                .or_insert_with(|| Arc::new(TokioMutex::new(()))),
        )
    }

    fn get_slot(&self, node_id: &str) -> Option<Arc<TokioMutex<NodeSlot>>> {
        let map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        map.get(node_id).cloned()
    }

    fn all_slots(&self) -> Vec<Arc<TokioMutex<NodeSlot>>> {
        let map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        map.values().cloned().collect()
    }
}

enum WaitStep {
    Changed,
    TimedOut,
    Cancelled,
    Closed,
}

fn hydrate_summary_from_state(summary: &mut AgentNodeSummary, state: &Value) {
    if let Some(sf) = state
        .get("sessionFile")
        .or_else(|| state.get("session_file"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        summary.session_file = Some(sf.to_string());
    }
    if let Some(sid) = state
        .get("sessionId")
        .or_else(|| state.get("session_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        summary.session_id = sid.to_string();
    }
    if summary.model.is_none() {
        let model_str = state.get("model").and_then(|m| {
            if let Some(s) = m.as_str() {
                Some(s.to_string())
            } else {
                let provider = m.get("provider").and_then(Value::as_str).unwrap_or("");
                let id = m
                    .get("id")
                    .or_else(|| m.get("modelId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !provider.is_empty() && !id.is_empty() {
                    Some(format!("{provider}/{id}"))
                } else if !id.is_empty() {
                    Some(id.to_string())
                } else {
                    None
                }
            }
        });
        if let Some(model) = model_str {
            summary.brand = util::classify_brand(&model);
            summary.model = Some(model);
        }
    }
    if summary.thinking.is_none() {
        if let Some(level) = state
            .get("thinkingLevel")
            .or_else(|| state.get("thinking_level"))
            .and_then(Value::as_str)
            .and_then(ThinkingEffort::parse)
        {
            summary.thinking = Some(level);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use crate::domain::{AgentRole, ParentKind, ProviderBrand};

    struct MemoryHooks {
        nodes: Arc<StdMutex<HashMap<String, AgentNodeSummary>>>,
        settled_texts: Arc<StdMutex<Vec<(String, String)>>>,
    }

    impl MemoryHooks {
        fn new() -> Self {
            Self {
                nodes: Arc::new(StdMutex::new(HashMap::new())),
                settled_texts: Arc::new(StdMutex::new(Vec::new())),
            }
        }

        fn insert(&self, node: AgentNodeSummary) {
            self.nodes
                .lock()
                .unwrap()
                .insert(node.node_id.clone(), node);
        }
    }

    impl PoolHooks for MemoryHooks {
        fn on_node_changed(&self, node: AgentNodeSummary) -> BoxFuture<'_, ()> {
            let nodes = Arc::clone(&self.nodes);
            Box::pin(async move {
                nodes.lock().unwrap().insert(node.node_id.clone(), node);
            })
        }

        fn on_turn_settled(
            &self,
            node: AgentNodeSummary,
            final_text: String,
        ) -> BoxFuture<'_, Option<AgentNodeSummary>> {
            let settled = Arc::clone(&self.settled_texts);
            Box::pin(async move {
                settled.lock().unwrap().push((node.node_id.clone(), final_text));
                None
            })
        }

        fn load_node(&self, node_id: &str) -> BoxFuture<'_, Option<AgentNodeSummary>> {
            let nodes = Arc::clone(&self.nodes);
            let id = node_id.to_string();
            Box::pin(async move { nodes.lock().unwrap().get(&id).cloned() })
        }

        fn load_cold_stream(
            &self,
            _node: &AgentNodeSummary,
        ) -> BoxFuture<'_, Option<NodeDetailStream>> {
            Box::pin(async move { None })
        }
    }

    fn make_node(id: &str, handle: &str, cwd: &std::path::Path, session_file: Option<PathBuf>) -> AgentNodeSummary {
        AgentNodeSummary {
            node_id: id.to_string(),
            board_id: "board-1".to_string(),
            handle: handle.to_string(),
            handle_locked: false,
            title: handle.to_string(),
            task_brief: "test".to_string(),
            parent: ParentKind::Agy,
            depth: 0,
            role: Some(AgentRole::Reviewer),
            mode: ExecMode::Readonly,
            brand: ProviderBrand::Gemini,
            model: Some("google/gemini-2.5-pro".to_string()),
            thinking: Some(ThinkingEffort::High),
            cwd: cwd.to_string_lossy().into_owned(),
            worktree: None,
            session_id: format!("sid-{id}"),
            session_file: session_file.map(|p| p.to_string_lossy().into_owned()),
            status: NodeStatus::Hibernated,
            docked_to_agy: false,
            activity: LiveActivity::settled("Cold", 1),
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

    fn write_mock_pi(dir: &std::path::Path, log_file: &std::path::Path) -> PathBuf {
        let script = format!(
            r#"#!/bin/sh
printf 'SPAWN:%s\n' "$*" >> "{log}"
SFILE=""
PREV=""
for arg in "$@"; do
  if [ "$PREV" = "--session" ]; then
    SFILE="$arg"
  fi
  PREV="$arg"
done
if [ -z "$SFILE" ]; then
  SFILE="{dir}/mock-$$.jsonl"
  printf '{{"type":"session","id":"sid-$$"}}\n' > "$SFILE"
fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"sessionId":"sid-live","sessionFile":"%s"}}}}\n' "$id" "$SFILE"
      ;;
    *'"type":"get_session_stats"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"tokens":{{"total":200}},"contextUsage":{{"percent":5.0}}}}}}\n' "$id"
      ;;
    *'"type":"prompt"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"disposition":"queued"}}}}\n' "$id"
      printf '{{"type":"agent_start"}}\n'
      printf '{{"type":"message_start","message":{{"role":"assistant"}}}}\n'
      printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_start"}}}}\n'
      printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"reply-from-%s"}}}}\n' "$SFILE"
      printf '{{"type":"message_end","message":{{"role":"assistant","usage":{{"input":10,"output":5,"totalTokens":15}}}}}}\n'
      printf '{{"type":"agent_settled","aborted":false}}\n'
      ;;
    *'"type":"abort"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
  esac
done
"#,
            log = log_file.display(),
            dir = dir.display()
        );
        let path = dir.join("mock-pi-pool.sh");
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn pool_enforces_lru_hibernation_and_transparent_session_wakeup() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-pool-lru-{}", util::uuid_v7()));
        fs::create_dir_all(&tmp).unwrap();
        let spawn_log = tmp.join("spawns.log");
        let mock_bin = write_mock_pi(&tmp, &spawn_log);

        let hub = Arc::new(EventHub::with_config(256, Duration::ZERO));
        let hooks = Arc::new(MemoryHooks::new());

        let n1 = make_node("n1", "gemini", &tmp, None);
        let n2 = make_node("n2", "gpt", &tmp, None);
        hooks.insert(n1);
        hooks.insert(n2);

        let pool = PiProcessPool::new(
            Arc::clone(&hub),
            hooks.clone(),
            PoolConfig {
                max_warm: 1,
                idle_ttl: Duration::from_secs(60),
                reaper_interval: Duration::from_secs(60),
                shutdown_term_timeout: Duration::from_millis(400),
                shutdown_kill_timeout: Duration::from_millis(200),
                pi_bin: Some(mock_bin),
                peer_bridge: None,
            },
        );

        // Warm n1 and run a turn; hydrates n1's `session_file`.
        pool.send_prompt("n1", "first question", vec![]).await.unwrap();
        let outcome1 = pool
            .wait_settled("n1", Duration::from_secs(3), None)
            .await
            .unwrap();
        assert!(!outcome1.timed_out);
        assert_eq!(outcome1.node.status, NodeStatus::Idle);
        let n1_session_file = outcome1
            .node
            .session_file
            .clone()
            .expect("session_file hydrated from get_state");
        assert!(std::path::Path::new(&n1_session_file).is_file());
        assert_eq!(pool.warm_count().await, 1);

        // Warming n2 exceeds max_warm=1 -> LRU evicts & hibernates n1!
        pool.send_prompt("n2", "second node", vec![]).await.unwrap();
        let outcome2 = pool
            .wait_settled("n2", Duration::from_secs(3), None)
            .await
            .unwrap();
        assert_eq!(outcome2.node.status, NodeStatus::Idle);
        assert!(!pool.is_warm("n1").await, "n1 should have been LRU hibernated");
        assert_eq!(
            pool.node_summary("n1").await.unwrap().status,
            NodeStatus::Hibernated
        );

        // Sending another prompt to hibernated n1 transparently wakes it with `--session <file>`!
        pool.send_prompt("n1", "wake up", vec![]).await.unwrap();
        let woke = pool
            .wait_settled("n1", Duration::from_secs(3), None)
            .await
            .unwrap();
        assert_eq!(woke.node.status, NodeStatus::Idle);
        assert!(woke.final_text.contains(&n1_session_file));

        let log_contents = fs::read_to_string(&spawn_log).unwrap();
        let canonical_session = fs::canonicalize(&n1_session_file)
            .unwrap_or_else(|_| PathBuf::from(&n1_session_file));
        assert!(
            log_contents.contains(&format!("--session {}", canonical_session.display())),
            "expected transparent wake-up with --session, got:\n{log_contents}"
        );

        pool.shutdown_all().await;
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn pool_set_mode_restarts_warm_runner_and_supports_bash_and_cold_stream() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-pool-mode-{}", util::uuid_v7()));
        fs::create_dir_all(&tmp).unwrap();
        let spawn_log = tmp.join("spawns.log");
        let script = format!(
            r#"#!/bin/sh
printf 'SPAWN:%s\n' "$*" >> "{log}"
SFILE="{dir}/mode-session.jsonl"
if [ ! -f "$SFILE" ]; then
  printf '{{"type":"session","id":"sid-mode"}}\n' > "$SFILE"
fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"sessionId":"sid-mode","sessionFile":"%s"}}}}\n' "$id" "$SFILE"
      ;;
    *'"type":"bash"'*)
      printf '{{"type":"bash_execution_update","delta":"hello-bash\\n"}}\n'
      printf '{{"type":"response","id":"%s","success":true,"data":{{"output":"hello-bash\\n","exitCode":0}}}}\n' "$id"
      ;;
    *'"type":"set_model"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"set_thinking_level"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"set_session_name"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"prompt"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"disposition":"handled"}}}}\n' "$id"
      ;;
    *'"type":"abort"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"new_session"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
  esac
done
"#,
            log = spawn_log.display(),
            dir = tmp.display()
        );
        let mock_bin = tmp.join("mock-mode.sh");
        fs::write(&mock_bin, script).unwrap();
        fs::set_permissions(&mock_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let hub = Arc::new(EventHub::with_config(256, Duration::ZERO));
        let hooks = Arc::new(MemoryHooks::new());
        hooks.insert(make_node("m1", "gemini", &tmp, None));

        let pool = PiProcessPool::new(
            Arc::clone(&hub),
            hooks,
            PoolConfig {
                max_warm: 4,
                idle_ttl: Duration::from_secs(60),
                reaper_interval: Duration::from_secs(60),
                shutdown_term_timeout: Duration::from_millis(400),
                shutdown_kill_timeout: Duration::from_millis(200),
                pi_bin: Some(mock_bin),
                peer_bridge: None,
            },
        );

        // Warm in Readonly mode first.
        let s0 = pool.ensure_warm("m1").await.unwrap();
        assert_eq!(s0.mode, ExecMode::Readonly);
        assert!(s0.session_file.is_some());

        // Handled slash command prompt settles immediately without waiting for agent_settled.
        let ack = pool.send_prompt("m1", "/help", vec![]).await.unwrap();
        assert!(ack.handled);
        assert_eq!(pool.node_summary("m1").await.unwrap().status, NodeStatus::Idle);

        // Switch mode to Write -> restarts runner without `--no-mcp` and with `--session`.
        let s1 = pool.set_mode("m1", ExecMode::Write).await.unwrap();
        assert_eq!(s1.mode, ExecMode::Write);
        assert!(pool.is_warm("m1").await);

        let log_lines: Vec<String> = fs::read_to_string(&spawn_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(log_lines.len(), 2, "expected 2 spawns, got: {log_lines:?}");
        assert!(log_lines[0].contains("--no-mcp"));
        assert!(!log_lines[1].contains("--no-mcp"));
        assert!(log_lines[1].contains("--session "));

        // Run bash & verify detail stream captured bash output.
        let bash_res = pool.run_bash("m1", "echo hello-bash", false).await.unwrap();
        assert_eq!(bash_res["exitCode"], 0);
        let stream = pool.get_detail_stream("m1").await.unwrap();
        assert!(stream.items.iter().any(|it| {
            it.blocks.iter().any(|b| {
                matches!(b, crate::domain::TimelineBlock::Bash { output, exit_code: Some(0), running: false, .. } if output.contains("hello-bash"))
            })
        }));

        // Update model, thinking, rename, peer message, and reset via new_session.
        let m_upd = pool
            .set_model("m1", "openai/gpt-5", Some(ThinkingEffort::Xhigh))
            .await
            .unwrap();
        assert_eq!(m_upd.brand, ProviderBrand::Openai);
        assert_eq!(m_upd.thinking, Some(ThinkingEffort::Xhigh));

        let r_upd = pool.rename("m1", "@architect").await.unwrap();
        assert_eq!(r_upd.handle, "architect");
        assert!(r_upd.handle_locked);

        pool.record_peer_message("m1", "in", "p2", "gemini", "hello peer", 1)
            .await
            .unwrap();
        let stream_after_peer = pool.get_detail_stream("m1").await.unwrap();
        assert!(stream_after_peer.items.iter().any(|it| {
            it.blocks
                .iter()
                .any(|b| matches!(b, crate::domain::TimelineBlock::PeerMessage { hop_count: 1, .. }))
        }));

        let reset = pool.new_session("m1").await.unwrap();
        assert_eq!(reset.token_total, 0);
        assert_eq!(reset.title, format!("@{}", reset.handle));
        assert!(reset.task_brief.is_empty());
        assert!(reset.started_at.is_none());
        assert!(reset.finished_at.is_none());
        assert!(reset.conclusion_preview.is_none());
        assert!(reset.last_error.is_none());
        assert!(pool.get_detail_stream("m1").await.unwrap().items.is_empty());

        pool.shutdown_all().await;
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn pool_reaper_hibernates_idle_processes_and_parallel_shutdown_stays_under_budget() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-pool-shut-{}", util::uuid_v7()));
        fs::create_dir_all(&tmp).unwrap();

        // Stubborn mock that ignores stdin EOF and SIGTERM so parallel SIGKILL path is verified!
        let stubborn_script = r#"#!/bin/sh
trap '' TERM
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"sessionId":"sid-stubborn"}}\n' "$id"
      ;;
  esac
done
sleep 30
"#;
        let mock_bin = tmp.join("stubborn-pi.sh");
        fs::write(&mock_bin, stubborn_script).unwrap();
        fs::set_permissions(&mock_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let hub = Arc::new(EventHub::with_config(64, Duration::ZERO));
        let hooks = Arc::new(MemoryHooks::new());
        for i in 1..=4 {
            hooks.insert(make_node(&format!("s{i}"), &format!("h{i}"), &tmp, None));
        }

        let pool = PiProcessPool::new(
            hub,
            hooks,
            PoolConfig {
                max_warm: 6,
                idle_ttl: Duration::from_secs(60),
                reaper_interval: Duration::from_secs(60),
                shutdown_term_timeout: Duration::from_millis(350),
                shutdown_kill_timeout: Duration::from_millis(250),
                pi_bin: Some(mock_bin),
                peer_bridge: None,
            },
        );

        for i in 1..=4 {
            pool.ensure_warm(&format!("s{i}")).await.unwrap();
        }
        assert_eq!(pool.warm_count().await, 4);

        let started = Instant::now();
        pool.shutdown_all().await;
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(2500),
            "parallel shutdown took {elapsed:?}, exceeding 2.5s budget"
        );
        assert_eq!(pool.warm_count().await, 0);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn pool_background_reaper_hibernates_after_idle_ttl() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-pool-reap-{}", util::uuid_v7()));
        fs::create_dir_all(&tmp).unwrap();
        let spawn_log = tmp.join("spawns.log");
        let mock_bin = write_mock_pi(&tmp, &spawn_log);

        let hub = Arc::new(EventHub::with_config(64, Duration::ZERO));
        let hooks = Arc::new(MemoryHooks::new());
        hooks.insert(make_node("r1", "gemini", &tmp, None));

        let pool = PiProcessPool::new(
            hub,
            hooks,
            PoolConfig {
                max_warm: 4,
                idle_ttl: Duration::from_millis(60),
                reaper_interval: Duration::from_millis(25),
                shutdown_term_timeout: Duration::from_millis(300),
                shutdown_kill_timeout: Duration::from_millis(150),
                pi_bin: Some(mock_bin),
                peer_bridge: None,
            },
        );

        pool.ensure_warm("r1").await.unwrap();
        assert!(pool.is_warm("r1").await);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if !pool.is_warm("r1").await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        assert!(!pool.is_warm("r1").await, "reaper should hibernate idle node");
        assert_eq!(
            pool.node_summary("r1").await.unwrap().status,
            NodeStatus::Hibernated
        );

        pool.shutdown_all().await;
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn pool_wait_settled_honors_cancel_channel() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-pool-cancel-{}", util::uuid_v7()));
        fs::create_dir_all(&tmp).unwrap();

        let slow_script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"sessionId":"sid-slow"}}\n' "$id"
      ;;
    *'"type":"prompt"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"disposition":"queued"}}\n' "$id"
      printf '{"type":"agent_start"}\n'
      ;;
    *'"type":"abort"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{}}\n' "$id"
      ;;
  esac
done
"#;
        let mock_bin = tmp.join("slow-pi.sh");
        fs::write(&mock_bin, slow_script).unwrap();
        fs::set_permissions(&mock_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let hub = Arc::new(EventHub::with_config(64, Duration::ZERO));
        let hooks = Arc::new(MemoryHooks::new());
        hooks.insert(make_node("c1", "gemini", &tmp, None));

        let pool = PiProcessPool::new(
            hub,
            hooks,
            PoolConfig {
                max_warm: 2,
                idle_ttl: Duration::from_secs(60),
                reaper_interval: Duration::from_secs(60),
                shutdown_term_timeout: Duration::from_millis(300),
                shutdown_kill_timeout: Duration::from_millis(150),
                pi_bin: Some(mock_bin),
                peer_bridge: None,
            },
        );

        pool.send_prompt("c1", "slow task", vec![]).await.unwrap();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = cancel_tx.send(());
        });

        let started = Instant::now();
        let outcome = pool
            .wait_settled("c1", Duration::from_secs(5), Some(cancel_rx))
            .await
            .unwrap();
        assert!(outcome.cancelled);
        assert!(!outcome.timed_out);
        assert!(started.elapsed() < Duration::from_millis(500));

        let aborted = pool.abort("c1").await.unwrap();
        assert_eq!(aborted.status, NodeStatus::Aborted);

        pool.shutdown_all().await;
        let _ = fs::remove_dir_all(&tmp);
    }
}
