use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{watch, Mutex as TokioMutex};
use tokio::task::JoinHandle;

use crate::domain::{AgentRole, ExecMode, ThinkingEffort};
use crate::util;

/// Maximum nesting depth allowed for subagent spawning (`0` = Direct/AGY, `1` = child subagent).
pub const MAX_DEPTH: u8 = 1;

/// Maximum peer-to-peer hops permitted in a single causal chain before returning a clean stop notice.
pub const MAX_PEER_HOPS: u8 = 4;

/// Non-error message returned when `peer_send` reaches `MAX_PEER_HOPS`.
pub const MAX_PEER_HOPS_MESSAGE: &str =
    "Reached max_peer_hops (4); summarize findings back to parent/orchestrator";

/// Embedded zero-dependency Node ESM extension loaded via `pi -e <path>`.
pub const PEER_BRIDGE_SOURCE: &str = include_str!("peer_bridge.mjs");

const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Verified caller identity & causal hop context passed to `PeerBridgeHandler`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerCallerContext {
    pub node_id: String,
    pub board_id: String,
    pub depth: u8,
    pub mode: ExecMode,
    /// For `peer_send`, this is the incremented hop count (`1..=MAX_PEER_HOPS`) for this call.
    pub hop_count: u8,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerReadParams {
    pub target: String,
    #[serde(default, alias = "max_items")]
    pub max_items: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSendParams {
    pub target: String,
    pub message: String,
    #[serde(default)]
    pub wait: Option<bool>,
    #[serde(default, alias = "timeout_seconds")]
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentSpawnParams {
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
    #[serde(default)]
    pub wait: Option<bool>,
    #[serde(default, alias = "timeout_seconds")]
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentWaitParams {
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default, alias = "timeout_seconds")]
    pub timeout_seconds: Option<u64>,
}

/// Async delegation trait implemented by the host coordinator (`BoardManager` + `PiProcessPool`).
pub trait PeerBridgeHandler: Send + Sync + 'static {
    fn peer_list(&self, caller: PeerCallerContext) -> BoxFuture<'_, Result<Value, String>>;

    fn peer_read(
        &self,
        caller: PeerCallerContext,
        params: PeerReadParams,
    ) -> BoxFuture<'_, Result<Value, String>>;

    fn peer_send(
        &self,
        caller: PeerCallerContext,
        params: PeerSendParams,
    ) -> BoxFuture<'_, Result<Value, String>>;

    fn subagent_spawn(
        &self,
        caller: PeerCallerContext,
        params: SubagentSpawnParams,
    ) -> BoxFuture<'_, Result<Value, String>>;

    fn subagent_wait(
        &self,
        caller: PeerCallerContext,
        params: SubagentWaitParams,
    ) -> BoxFuture<'_, Result<Value, String>>;
}

#[derive(Debug, Clone)]
struct RegisteredNode {
    node_id: String,
    board_id: String,
    handle: Option<String>,
    depth: u8,
    mode: ExecMode,
    token: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeRequest {
    token: String,
    node_id: String,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl BridgeResponse {
    fn ok(result: Value) -> Self {
        Self {
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    fn err(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            result: None,
            error: Some(error.into()),
        }
    }
}

struct PeerBridgeState {
    nodes: StdMutex<HashMap<String, RegisteredNode>>,
    /// Active causal peer-hop stack per `node_id` (top of stack is current hop depth).
    active_hops: StdMutex<HashMap<String, Vec<u8>>>,
    handler: Arc<dyn PeerBridgeHandler>,
}

impl PeerBridgeState {
    fn current_hop(&self, node_id: &str) -> u8 {
        let hops = self.active_hops.lock().unwrap_or_else(|e| e.into_inner());
        hops.get(node_id)
            .and_then(|stack| stack.last().copied())
            .unwrap_or(0)
    }

    fn push_hop(&self, node_id: &str, hop: u8) {
        let mut hops = self.active_hops.lock().unwrap_or_else(|e| e.into_inner());
        hops.entry(node_id.to_string()).or_default().push(hop);
    }

    fn pop_hop(&self, node_id: &str) {
        let mut hops = self.active_hops.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stack) = hops.get_mut(node_id) {
            stack.pop();
            if stack.is_empty() {
                hops.remove(node_id);
            }
        }
    }

    fn resolve_registered_target(&self, board_id: &str, target: &str) -> Option<String> {
        let trimmed = target.trim();
        let clean_handle = trimmed.trim_start_matches('@');
        let nodes = self.nodes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(exact) = nodes.get(trimmed) {
            if exact.board_id == board_id {
                return Some(exact.node_id.clone());
            }
        }
        for reg in nodes.values() {
            if reg.board_id == board_id
                && reg
                    .handle
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(clean_handle))
            {
                return Some(reg.node_id.clone());
            }
        }
        None
    }
}

/// RAII guard restoring a node's active causal hop depth when a peer turn completes.
pub struct HopGuard {
    state: Arc<PeerBridgeState>,
    node_id: String,
}

impl Drop for HopGuard {
    fn drop(&mut self) {
        self.state.pop_hop(&self.node_id);
    }
}

/// Parent-to-child Unix domain socket server backing `peer_bridge.mjs` with OS peer-UID
/// verification, per-node secret tokens, `MAX_DEPTH = 1`, and `MAX_PEER_HOPS = 4`.
pub struct PeerBridgeServer {
    socket_path: PathBuf,
    extension_path: PathBuf,
    state: Arc<PeerBridgeState>,
    shutdown_tx: watch::Sender<bool>,
    accept_task: TokioMutex<Option<JoinHandle<()>>>,
}

impl PeerBridgeServer {
    /// Starts the peer bridge server at `/tmp/ps-<uid>/p-<pid>.sock` (falling back to
    /// `<data_dir>/run/p-<pid>.sock` if `/tmp` socket bind is restricted).
    pub async fn start(handler: Arc<dyn PeerBridgeHandler>) -> Result<Arc<Self>, String> {
        let uid = util::current_uid();
        let pid = std::process::id();

        let primary_dir = PathBuf::from(format!("/tmp/ps-{uid}"));
        let primary_sock = primary_dir.join(format!("p-{pid}.sock"));
        match Self::start_at(primary_sock.clone(), primary_dir.clone(), Arc::clone(&handler)).await {
            Ok(server) => Ok(server),
            Err(primary_err) => {
                let fallback_dir = util::resolve_plugin_data_dir().join("run");
                let fallback_sock = fallback_dir.join(format!("p-{pid}.sock"));
                Self::start_at(fallback_sock, fallback_dir, handler).await.map_err(|fb_err| {
                    format!(
                        "Failed to start peer bridge socket (primary `{}`: {primary_err}; fallback: {fb_err})",
                        primary_sock.display()
                    )
                })
            }
        }
    }

    /// Starts the peer bridge server at an explicit Unix socket path and extension runtime directory.
    pub async fn start_at(
        socket_path: PathBuf,
        runtime_dir: PathBuf,
        handler: Arc<dyn PeerBridgeHandler>,
    ) -> Result<Arc<Self>, String> {
        let extension_path = materialize_peer_extension(&runtime_dir)?;

        if let Some(parent) = socket_path.parent() {
            util::ensure_private_dir(parent)
                .map_err(|e| format!("Failed to prepare socket dir `{}`: {e}", parent.display()))?;
        }
        if socket_path.exists() {
            let _ = std::fs::remove_file(&socket_path);
        }

        let listener = UnixListener::bind(&socket_path).map_err(|e| {
            format!(
                "Failed to bind peer bridge socket `{}`: {e}",
                socket_path.display()
            )
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600));
        }

        let state = Arc::new(PeerBridgeState {
            nodes: StdMutex::new(HashMap::new()),
            active_hops: StdMutex::new(HashMap::new()),
            handler,
        });

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let state_loop = Arc::clone(&state);

        let accept_handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _addr)) => {
                                let st = Arc::clone(&state_loop);
                                tokio::spawn(async move {
                                    handle_connection(stream, st).await;
                                });
                            }
                            Err(_) => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            }
                        }
                    }
                }
            }
        });

        Ok(Arc::new(Self {
            socket_path,
            extension_path,
            state,
            shutdown_tx,
            accept_task: TokioMutex::new(Some(accept_handle)),
        }))
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn extension_path(&self) -> &Path {
        &self.extension_path
    }

    /// Registers a node and returns its freshly generated 32-hex-char per-node capability token.
    pub fn register_node(
        &self,
        node_id: &str,
        board_id: &str,
        depth: u8,
        mode: ExecMode,
    ) -> String {
        self.register_node_with_handle(node_id, board_id, None, depth, mode)
    }

    /// Registers a node (optionally with its `@handle` for automatic causal hop resolution).
    pub fn register_node_with_handle(
        &self,
        node_id: &str,
        board_id: &str,
        handle: Option<&str>,
        depth: u8,
        mode: ExecMode,
    ) -> String {
        let token = util::random_hex_token(16);
        let mut nodes = self.state.nodes.lock().unwrap_or_else(|e| e.into_inner());
        nodes.insert(
            node_id.to_string(),
            RegisteredNode {
                node_id: node_id.to_string(),
                board_id: board_id.to_string(),
                handle: handle.map(|h| h.trim_start_matches('@').to_string()),
                depth,
                mode,
                token: token.clone(),
            },
        );
        token
    }

    /// Updates a registered node's handle after a rename.
    pub fn update_node_handle(&self, node_id: &str, handle: &str) {
        let mut nodes = self.state.nodes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(reg) = nodes.get_mut(node_id) {
            reg.handle = Some(handle.trim_start_matches('@').to_string());
        }
    }

    /// Updates a registered node's board_id when a pending board is claimed/rebound.
    pub fn rebind_board(&self, old_board_id: &str, new_board_id: &str) {
        let mut nodes = self.state.nodes.lock().unwrap_or_else(|e| e.into_inner());
        for reg in nodes.values_mut() {
            if reg.board_id == old_board_id {
                reg.board_id = new_board_id.to_string();
            }
        }
    }

    /// Revokes a node's peer bridge token and clears any active hop state.
    pub fn unregister_node(&self, node_id: &str) {
        {
            let mut nodes = self.state.nodes.lock().unwrap_or_else(|e| e.into_inner());
            nodes.remove(node_id);
        }
        {
            let mut hops = self
                .state
                .active_hops
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            hops.remove(node_id);
        }
    }

    /// Returns the node's current active causal hop count (`0` for non-peer-triggered turns).
    pub fn current_hop_count(&self, node_id: &str) -> u8 {
        self.state.current_hop(node_id)
    }

    /// Enters a causal peer-hop scope for `target_node_id`, automatically restoring the previous
    /// hop depth when the returned `HopGuard` drops.
    pub fn enter_peer_hop(&self, target_node_id: &str, hop_count: u8) -> HopGuard {
        self.state.push_hop(target_node_id, hop_count);
        HopGuard {
            state: Arc::clone(&self.state),
            node_id: target_node_id.to_string(),
        }
    }

    /// Sets a node's active hop count directly (for non-blocking `peer_send(wait=false)` flows).
    pub fn set_node_hop(&self, target_node_id: &str, hop_count: u8) {
        self.state.push_hop(target_node_id, hop_count);
    }

    /// Clears a node's active hop stack when its turn settles.
    pub fn clear_node_hop(&self, target_node_id: &str) {
        let mut hops = self
            .state
            .active_hops
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        hops.remove(target_node_id);
    }

    /// Stops the listener task and removes the Unix socket file from disk.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let handle = {
            let mut guard = self.accept_task.lock().await;
            guard.take()
        };
        if let Some(h) = handle {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(500), h).await;
        }
        if self.socket_path.exists() {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}

impl Drop for PeerBridgeServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if self.socket_path.exists() {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}

/// Materializes embedded `peer_bridge.mjs` to `<runtime_dir>/pi-slice-peer-bridge-<hash8>.mjs`
/// with `0o600` permissions.
pub fn materialize_peer_extension(runtime_dir: &Path) -> Result<PathBuf, String> {
    let hash8 = &util::fnv1a_hex(PEER_BRIDGE_SOURCE)[..8];
    let ext_path = runtime_dir.join(format!("pi-slice-peer-bridge-{hash8}.mjs"));
    util::atomic_write_file(&ext_path, PEER_BRIDGE_SOURCE.as_bytes()).map_err(|e| {
        format!(
            "Failed to materialize peer extension `{}`: {e}",
            ext_path.display()
        )
    })?;
    Ok(ext_path)
}

async fn handle_connection(stream: UnixStream, state: Arc<PeerBridgeState>) {
    // 1. Verify Unix peer UID matches current effective UID.
    let expected_uid = util::current_uid();
    match verify_peer_uid(&stream) {
        Ok(uid) if uid == expected_uid => {}
        Ok(uid) => {
            let _ = write_response(
                stream,
                &BridgeResponse::err(format!("Unauthorized peer UID {uid}")),
            )
            .await;
            return;
        }
        Err(err) => {
            let _ = write_response(stream, &BridgeResponse::err(err)).await;
            return;
        }
    }

    let (reader, mut writer) = stream.into_split();
    let mut buf_reader = BufReader::new(reader);
    let mut line_bytes = Vec::new();
    match read_bounded_line(&mut buf_reader, &mut line_bytes, MAX_LINE_BYTES).await {
        Ok(0) => return,
        Ok(_) => {}
        Err(err) => {
            let _ = write_response_half(&mut writer, &BridgeResponse::err(err)).await;
            return;
        }
    }

    let line = match std::str::from_utf8(&line_bytes) {
        Ok(s) => s.trim(),
        Err(_) => {
            let _ = write_response_half(
                &mut writer,
                &BridgeResponse::err("Request is not valid UTF-8"),
            )
            .await;
            return;
        }
    };

    let req: BridgeRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            let _ = write_response_half(
                &mut writer,
                &BridgeResponse::err(format!("Malformed bridge JSON request: {e}")),
            )
            .await;
            return;
        }
    };

    // 2. Authenticate node_id + secret per-node token (constant-time).
    let reg = {
        let nodes = state.nodes.lock().unwrap_or_else(|e| e.into_inner());
        nodes.get(&req.node_id).cloned()
    };
    let Some(reg) = reg else {
        let _ = write_response_half(
            &mut writer,
            &BridgeResponse::err(format!("Unknown or unregistered nodeId `{}`", req.node_id)),
        )
        .await;
        return;
    };

    if !constant_time_eq(&reg.token, &req.token) {
        let _ = write_response_half(
            &mut writer,
            &BridgeResponse::err("Invalid peer bridge token"),
        )
        .await;
        return;
    }

    // 3. Dispatch method enforcing MAX_DEPTH = 1 and MAX_PEER_HOPS = 4.
    let response = dispatch_request(&state, &reg, &req.method, req.params).await;
    let _ = write_response_half(&mut writer, &response).await;
}

async fn dispatch_request(
    state: &Arc<PeerBridgeState>,
    reg: &RegisteredNode,
    method: &str,
    params: Value,
) -> BridgeResponse {
    let current_hop = state.current_hop(&reg.node_id);
    let base_caller = PeerCallerContext {
        node_id: reg.node_id.clone(),
        board_id: reg.board_id.clone(),
        depth: reg.depth,
        mode: reg.mode,
        hop_count: current_hop,
    };

    match method {
        "peer_list" => match state.handler.peer_list(base_caller).await {
            Ok(v) => BridgeResponse::ok(v),
            Err(e) => BridgeResponse::err(e),
        },
        "peer_read" => {
            let parsed: PeerReadParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => return BridgeResponse::err(format!("Invalid peer_read params: {e}")),
            };
            match state.handler.peer_read(base_caller, parsed).await {
                Ok(v) => BridgeResponse::ok(v),
                Err(e) => BridgeResponse::err(e),
            }
        }
        "peer_send" => {
            let parsed: PeerSendParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => return BridgeResponse::err(format!("Invalid peer_send params: {e}")),
            };
            if current_hop >= MAX_PEER_HOPS {
                return BridgeResponse::ok(json!({
                    "stopped": true,
                    "hopCount": current_hop,
                    "maxPeerHops": MAX_PEER_HOPS,
                    "message": MAX_PEER_HOPS_MESSAGE,
                }));
            }

            let next_hop = current_hop.saturating_add(1);
            let caller = PeerCallerContext {
                hop_count: next_hop,
                ..base_caller
            };

            // Automatically guard causal hop count when target matches a registered node/handle.
            let _hop_guard = state
                .resolve_registered_target(&reg.board_id, &parsed.target)
                .map(|target_node_id| {
                    state.push_hop(&target_node_id, next_hop);
                    HopGuard {
                        state: Arc::clone(state),
                        node_id: target_node_id,
                    }
                });

            match state.handler.peer_send(caller, parsed).await {
                Ok(v) => BridgeResponse::ok(v),
                Err(e) => BridgeResponse::err(e),
            }
        }
        "subagent_spawn" => {
            if reg.depth >= MAX_DEPTH {
                return BridgeResponse::err(format!(
                    "subagent_spawn rejected: caller depth {} exceeds max_depth ({MAX_DEPTH})",
                    reg.depth
                ));
            }
            if reg.mode == ExecMode::Readonly {
                return BridgeResponse::err(
                    "subagent_spawn rejected: readonly nodes cannot spawn child subagents",
                );
            }
            let parsed: SubagentSpawnParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => {
                    return BridgeResponse::err(format!("Invalid subagent_spawn params: {e}"))
                }
            };
            match state.handler.subagent_spawn(base_caller, parsed).await {
                Ok(v) => BridgeResponse::ok(v),
                Err(e) => BridgeResponse::err(e),
            }
        }
        "subagent_wait" => {
            if reg.depth >= MAX_DEPTH {
                return BridgeResponse::err(format!(
                    "subagent_wait rejected: caller depth {} exceeds max_depth ({MAX_DEPTH})",
                    reg.depth
                ));
            }
            if reg.mode == ExecMode::Readonly {
                return BridgeResponse::err(
                    "subagent_wait rejected: readonly nodes cannot manage child subagents",
                );
            }
            let parsed: SubagentWaitParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => return BridgeResponse::err(format!("Invalid subagent_wait params: {e}")),
            };
            match state.handler.subagent_wait(base_caller, parsed).await {
                Ok(v) => BridgeResponse::ok(v),
                Err(e) => BridgeResponse::err(e),
            }
        }
        other => BridgeResponse::err(format!("Unsupported peer bridge method `{other}`")),
    }
}

fn verify_peer_uid(stream: &UnixStream) -> Result<u32, String> {
    stream
        .peer_cred()
        .map(|cred| cred.uid())
        .map_err(|e| format!("Failed to read Unix peer credentials: {e}"))
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let len_diff = ab.len() ^ bb.len();
    let max_len = ab.len().max(bb.len());
    let mut diff = len_diff;
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<usize, String> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|e| format!("Socket read error: {e}"))?;
        if available.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let to_take = pos + 1;
            if total + to_take > max_bytes {
                return Err("Peer bridge request exceeds maximum line size".to_string());
            }
            buf.extend_from_slice(&available[..to_take]);
            reader.consume(to_take);
            return Ok(total + to_take);
        }
        let len = available.len();
        if total + len > max_bytes {
            return Err("Peer bridge request exceeds maximum line size".to_string());
        }
        buf.extend_from_slice(available);
        reader.consume(len);
        total += len;
    }
}

async fn write_response(mut stream: UnixStream, resp: &BridgeResponse) -> Result<(), String> {
    let mut line =
        serde_json::to_string(resp).map_err(|e| format!("Serialize error: {e}"))?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("Write error: {e}"))?;
    let _ = stream.flush().await;
    Ok(())
}

async fn write_response_half(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    resp: &BridgeResponse,
) -> Result<(), String> {
    let mut line =
        serde_json::to_string(resp).map_err(|e| format!("Serialize error: {e}"))?;
    line.push('\n');
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("Write error: {e}"))?;
    let _ = writer.flush().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PingPongHandler {
        socket_path: PathBuf,
        tokens: Arc<StdMutex<HashMap<String, String>>>,
        peer_send_calls: Arc<AtomicUsize>,
    }

    async fn rpc_call(sock: &Path, req: Value) -> Value {
        let mut stream = UnixStream::connect(sock).await.expect("connect peer socket");
        let line = format!("{}\n", serde_json::to_string(&req).unwrap());
        stream.write_all(line.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line).await.unwrap();
        serde_json::from_str(resp_line.trim()).unwrap()
    }

    impl PeerBridgeHandler for PingPongHandler {
        fn peer_list(&self, caller: PeerCallerContext) -> BoxFuture<'_, Result<Value, String>> {
            Box::pin(async move {
                Ok(json!({ "boardId": caller.board_id, "peers": ["@a", "@b"] }))
            })
        }

        fn peer_read(
            &self,
            _caller: PeerCallerContext,
            params: PeerReadParams,
        ) -> BoxFuture<'_, Result<Value, String>> {
            Box::pin(async move { Ok(json!({ "target": params.target, "summary": "ok" })) })
        }

        fn peer_send(
            &self,
            caller: PeerCallerContext,
            params: PeerSendParams,
        ) -> BoxFuture<'_, Result<Value, String>> {
            let sock = self.socket_path.clone();
            let tokens = Arc::clone(&self.tokens);
            let calls = Arc::clone(&self.peer_send_calls);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                if params.message.starts_with("pingpong:") {
                    // Bounce back from target -> caller over the real Unix socket!
                    let target_id = if params.target == "@b" || params.target == "node-b" {
                        "node-b"
                    } else {
                        "node-a"
                    };
                    let reply_target = if target_id == "node-b" { "@a" } else { "@b" };
                    let target_token = {
                        let map = tokens.lock().unwrap();
                        map.get(target_id).cloned().unwrap()
                    };
                    let nested = rpc_call(
                        &sock,
                        json!({
                            "token": target_token,
                            "nodeId": target_id,
                            "method": "peer_send",
                            "params": {
                                "target": reply_target,
                                "message": format!("pingpong:hop-{}", caller.hop_count),
                            }
                        }),
                    )
                    .await;
                    return Ok(json!({
                        "hop": caller.hop_count,
                        "nested": nested,
                    }));
                }
                Ok(json!({
                    "from": caller.node_id,
                    "to": params.target,
                    "hop": caller.hop_count,
                    "reply": format!("echo: {}", params.message),
                }))
            })
        }

        fn subagent_spawn(
            &self,
            caller: PeerCallerContext,
            params: SubagentSpawnParams,
        ) -> BoxFuture<'_, Result<Value, String>> {
            Box::pin(async move {
                Ok(json!({
                    "spawnedBy": caller.node_id,
                    "task": params.task,
                }))
            })
        }

        fn subagent_wait(
            &self,
            _caller: PeerCallerContext,
            params: SubagentWaitParams,
        ) -> BoxFuture<'_, Result<Value, String>> {
            Box::pin(async move { Ok(json!({ "waited": params.targets })) })
        }
    }

    #[tokio::test]
    async fn peer_bridge_enforces_token_auth_depth_limit_and_max_peer_hops() {
        let short_id = &util::fnv1a_hex(&util::uuid_v7())[..8];
        let tmp = PathBuf::from(format!("/tmp/ps-ut-{short_id}"));
        let sock = tmp.join("p.sock");
        let tokens = Arc::new(StdMutex::new(HashMap::new()));
        let peer_send_calls = Arc::new(AtomicUsize::new(0));

        let handler = Arc::new(PingPongHandler {
            socket_path: sock.clone(),
            tokens: Arc::clone(&tokens),
            peer_send_calls: Arc::clone(&peer_send_calls),
        });

        let server = PeerBridgeServer::start_at(sock.clone(), tmp.clone(), handler)
            .await
            .expect("bind peer bridge socket");

        assert!(server.extension_path().is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ext_mode = std::fs::metadata(server.extension_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(ext_mode, 0o600);
        }

        let tok_a = server.register_node_with_handle(
            "node-a",
            "board-1",
            Some("a"),
            0,
            ExecMode::Write,
        );
        let tok_b = server.register_node_with_handle(
            "node-b",
            "board-1",
            Some("b"),
            1,
            ExecMode::Write,
        );
        let tok_ro = server.register_node_with_handle(
            "node-ro",
            "board-1",
            Some("ro"),
            0,
            ExecMode::Readonly,
        );
        {
            let mut map = tokens.lock().unwrap();
            map.insert("node-a".into(), tok_a.clone());
            map.insert("node-b".into(), tok_b.clone());
        }

        // 1. Wrong token is rejected.
        let bad_tok = rpc_call(
            &sock,
            json!({
                "token": "deadbeef",
                "nodeId": "node-a",
                "method": "peer_list",
                "params": {}
            }),
        )
        .await;
        assert_eq!(bad_tok["ok"], false);

        // 2. Depth=0 Write node can call subagent_spawn.
        let spawn_ok = rpc_call(
            &sock,
            json!({
                "token": tok_a,
                "nodeId": "node-a",
                "method": "subagent_spawn",
                "params": { "task": "Inspect bus.rs" }
            }),
        )
        .await;
        assert_eq!(spawn_ok["ok"], true);
        assert_eq!(spawn_ok["result"]["spawnedBy"], "node-a");

        // 3. Depth=1 node is rejected from calling subagent_spawn.
        let spawn_depth_err = rpc_call(
            &sock,
            json!({
                "token": tok_b,
                "nodeId": "node-b",
                "method": "subagent_spawn",
                "params": { "task": "Nested spawn" }
            }),
        )
        .await;
        assert_eq!(spawn_depth_err["ok"], false);
        assert!(spawn_depth_err["error"]
            .as_str()
            .unwrap()
            .contains("max_depth"));

        // 4. Depth=0 Readonly node is rejected from calling subagent_spawn.
        let spawn_ro_err = rpc_call(
            &sock,
            json!({
                "token": tok_ro,
                "nodeId": "node-ro",
                "method": "subagent_spawn",
                "params": { "task": "Readonly spawn" }
            }),
        )
        .await;
        assert_eq!(spawn_ro_err["ok"], false);
        assert!(spawn_ro_err["error"]
            .as_str()
            .unwrap()
            .contains("readonly"));

        // 5. Simple peer_send works.
        let send_ok = rpc_call(
            &sock,
            json!({
                "token": tok_a,
                "nodeId": "node-a",
                "method": "peer_send",
                "params": { "target": "@b", "message": "hello b" }
            }),
        )
        .await;
        assert_eq!(send_ok["ok"], true);
        assert_eq!(send_ok["result"]["reply"], "echo: hello b");
        assert_eq!(send_ok["result"]["hop"], 1);

        // 6. Recursive ping-pong loop terminates cleanly at hop 4 with non-error message!
        peer_send_calls.store(0, Ordering::SeqCst);
        let ping_pong = rpc_call(
            &sock,
            json!({
                "token": tok_a,
                "nodeId": "node-a",
                "method": "peer_send",
                "params": { "target": "@b", "message": "pingpong:start" }
            }),
        )
        .await;
        assert_eq!(ping_pong["ok"], true);
        // Exactly 4 hops invoked the handler; the 5th attempt (when hop == 4) short-circuited!
        assert_eq!(peer_send_calls.load(Ordering::SeqCst), 4);
        let deepest = &ping_pong["result"]["nested"]["result"]["nested"]["result"]["nested"]
            ["result"]["nested"];
        assert_eq!(deepest["ok"], true);
        assert_eq!(deepest["result"]["stopped"], true);
        assert_eq!(deepest["result"]["hopCount"], 4);
        assert_eq!(deepest["result"]["message"], MAX_PEER_HOPS_MESSAGE);

        // After unwinding, hop stacks are empty again.
        assert_eq!(server.current_hop_count("node-a"), 0);
        assert_eq!(server.current_hop_count("node-b"), 0);

        server.shutdown().await;
        assert!(!sock.exists(), "socket file should be removed on shutdown");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
