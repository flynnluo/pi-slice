use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};

use crate::domain::{AgentRole, ExecMode, ThinkingEffort, UiImageAttachment};
use crate::util;

const STDERR_RING_CAPACITY: usize = 32;
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(20);
const BASH_RPC_TIMEOUT: Duration = Duration::from_secs(180);
const COMPACT_RPC_TIMEOUT: Duration = Duration::from_secs(90);

/// Configuration used to spawn a `pi --mode rpc` subprocess.
#[derive(Debug, Clone)]
pub struct SpawnRunnerConfig {
    pub node_id: String,
    pub board_id: String,
    pub cwd: PathBuf,
    pub session_id: String,
    pub session_file: Option<PathBuf>,
    pub model: Option<String>,
    pub thinking: Option<ThinkingEffort>,
    pub mode: ExecMode,
    pub role: Option<AgentRole>,
    pub name: Option<String>,
    pub depth: u8,
    pub peer_socket: Option<PathBuf>,
    pub peer_token: Option<String>,
    pub peer_extension_path: Option<PathBuf>,
    pub extra_system_prompt: Option<String>,
}

/// Output items delivered from a running `PiRunner` to its owning pool task.
#[derive(Debug)]
pub enum RunnerOutput {
    Event(Value),
    Exited {
        code: Option<i32>,
        stderr_tail: String,
    },
}

/// Structured acknowledgement returned by `PiRunner::prompt`.
#[derive(Debug, Clone)]
pub struct PromptAck {
    pub disposition: Option<String>,
    pub handled: bool,
    pub raw: Value,
}

/// Async handle to a live `pi --mode rpc` subprocess with multiplexed RPC requests,
/// automatic `extension_ui_request` cancellation, and bounded stderr capture.
pub struct PiRunner {
    pid: Option<u32>,
    alive: Arc<AtomicBool>,
    req_counter: AtomicU64,
    stdin_tx: StdMutex<Option<mpsc::Sender<String>>>,
    pending: Arc<StdMutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>,
    stderr_ring: Arc<StdMutex<VecDeque<String>>>,
    exit_rx: watch::Receiver<bool>,
}

impl PiRunner {
    /// Spawns `pi --mode rpc` using `util::resolve_pi_bin()`.
    pub fn spawn(
        config: SpawnRunnerConfig,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<RunnerOutput>), String> {
        Self::spawn_with_bin(config, util::resolve_pi_bin())
    }

    /// Spawns `pi --mode rpc` using an explicit binary path (useful for deterministic tests).
    pub fn spawn_with_bin(
        config: SpawnRunnerConfig,
        pi_bin: PathBuf,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<RunnerOutput>), String> {
        let args = build_spawn_args(&config);

        let mut cmd = Command::new(&pi_bin);
        cmd.args(&args)
            .current_dir(&config.cwd)
            .env("PATH", util::enhanced_child_path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if std::env::var("PI_SESSIONS_DIR")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
            || std::env::var("PI_CODING_AGENT_SESSION_DIR")
                .ok()
                .is_some_and(|v| !v.trim().is_empty())
        {
            cmd.env("PI_CODING_AGENT_SESSION_DIR", util::resolve_pi_sessions_dir());
        }

        if let Some(ref sock) = config.peer_socket {
            cmd.env("PI_SLICE_BRIDGE_SOCK", sock);
            cmd.env("PI_SLICE_NODE_ID", &config.node_id);
            cmd.env("PI_SLICE_NODE_DEPTH", config.depth.to_string());
            cmd.env("PI_SLICE_NODE_MODE", config.mode.as_str());
            if let Some(ref token) = config.peer_token {
                cmd.env("PI_SLICE_NODE_TOKEN", token);
            }
        }

        let mut child = cmd.spawn().map_err(|err| {
            format!(
                "Failed to spawn pi binary `{}` in `{}`: {err}",
                pi_bin.display(),
                config.cwd.display()
            )
        })?;

        let pid = child.id();
        let child_stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to attach stdin pipe to pi child".to_string())?;
        let child_stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to attach stdout pipe to pi child".to_string())?;
        let child_stderr = child
            .stderr
            .take()
            .ok_or_else(|| "Failed to attach stderr pipe to pi child".to_string())?;

        let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(256);
        let (event_tx, event_rx) = mpsc::unbounded_channel::<RunnerOutput>();
        let (exit_tx, exit_rx) = watch::channel(false);

        let alive = Arc::new(AtomicBool::new(true));
        let pending: Arc<StdMutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let stderr_ring: Arc<StdMutex<VecDeque<String>>> =
            Arc::new(StdMutex::new(VecDeque::with_capacity(STDERR_RING_CAPACITY)));

        // Dedicated async stdin writer task.
        tokio::spawn(async move {
            let mut stdin = child_stdin;
            while let Some(line) = stdin_rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if !line.ends_with('\n') && stdin.write_all(b"\n").await.is_err() {
                    break;
                }
                if stdin.flush().await.is_err() {
                    break;
                }
            }
            let _ = stdin.shutdown().await;
        });

        // Dedicated async stderr ring buffer reader task.
        let stderr_ring_task = Arc::clone(&stderr_ring);
        let stderr_handle = tokio::spawn(async move {
            let mut lines = BufReader::new(child_stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut ring = stderr_ring_task.lock().unwrap_or_else(|e| e.into_inner());
                if ring.len() >= STDERR_RING_CAPACITY {
                    ring.pop_front();
                }
                ring.push_back(line);
            }
        });

        // Dedicated async stdout reader & child exit monitor task.
        let pending_task = Arc::clone(&pending);
        let alive_task = Arc::clone(&alive);
        let stderr_ring_exit = Arc::clone(&stderr_ring);
        let stdin_reply_tx = stdin_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(child_stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(_) => {
                        let mut ring = stderr_ring_exit.lock().unwrap_or_else(|e| e.into_inner());
                        if ring.len() >= STDERR_RING_CAPACITY {
                            ring.pop_front();
                        }
                        ring.push_back(format!("[stdout-non-json] {trimmed}"));
                        continue;
                    }
                };

                match parsed.get("type").and_then(Value::as_str) {
                    Some("response") => {
                        if let Some(id) = parsed.get("id").and_then(Value::as_str) {
                            let tx = {
                                let mut map =
                                    pending_task.lock().unwrap_or_else(|e| e.into_inner());
                                map.remove(id)
                            };
                            if let Some(tx) = tx {
                                let ok = parsed
                                    .get("success")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                if ok {
                                    let data = parsed
                                        .get("data")
                                        .cloned()
                                        .unwrap_or(Value::Null);
                                    let _ = tx.send(Ok(data));
                                } else {
                                    let err = parsed
                                        .get("error")
                                        .and_then(|e| {
                                            e.as_str()
                                                .map(str::to_string)
                                                .or_else(|| {
                                                    e.get("message")
                                                        .and_then(Value::as_str)
                                                        .map(str::to_string)
                                                })
                                        })
                                        .unwrap_or_else(|| "RPC request failed".to_string());
                                    let _ = tx.send(Err(err));
                                }
                            }
                        }
                    }
                    Some("extension_ui_request") => {
                        if let Some(req_id) = parsed.get("id").and_then(Value::as_str) {
                            let reply = json!({
                                "type": "extension_ui_response",
                                "id": req_id,
                                "cancelled": true,
                            });
                            if let Ok(line) = serde_json::to_string(&reply) {
                                let _ = stdin_reply_tx.send(line).await;
                            }
                        }
                    }
                    _ => {
                        let _ = event_tx.send(RunnerOutput::Event(parsed));
                    }
                }
            }

            // Wait for child process and stderr reader to finish cleanly.
            let status_code = child.wait().await.ok().and_then(|s| s.code());
            let _ = tokio::time::timeout(Duration::from_millis(150), stderr_handle).await;

            alive_task.store(false, Ordering::SeqCst);
            let _ = exit_tx.send(true);

            let stderr_tail = {
                let ring = stderr_ring_exit.lock().unwrap_or_else(|e| e.into_inner());
                ring.iter().cloned().collect::<Vec<_>>().join("\n")
            };

            let exit_err = if stderr_tail.is_empty() {
                format!("pi subprocess exited (code={status_code:?})")
            } else {
                format!("pi subprocess exited (code={status_code:?}): {stderr_tail}")
            };

            let remaining: Vec<_> = {
                let mut map = pending_task.lock().unwrap_or_else(|e| e.into_inner());
                map.drain().collect()
            };
            for (_id, tx) in remaining {
                let _ = tx.send(Err(exit_err.clone()));
            }

            let _ = event_tx.send(RunnerOutput::Exited {
                code: status_code,
                stderr_tail,
            });
        });

        let runner = Arc::new(Self {
            pid,
            alive,
            req_counter: AtomicU64::new(1),
            stdin_tx: StdMutex::new(Some(stdin_tx)),
            pending,
            stderr_ring,
            exit_rx,
        });

        Ok((runner, event_rx))
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn recent_stderr(&self) -> Vec<String> {
        let ring = self.stderr_ring.lock().unwrap_or_else(|e| e.into_inner());
        ring.iter().cloned().collect()
    }

    /// Sends a generic RPC request and awaits its multiplexed response within `timeout`.
    pub async fn send_request(
        &self,
        mut payload: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        if !self.is_alive() {
            return Err("pi subprocess is no longer running".to_string());
        }

        let seq = self.req_counter.fetch_add(1, Ordering::Relaxed);
        let req_id = format!("req-{seq}");
        let req_type = payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();

        if let Some(obj) = payload.as_object_mut() {
            obj.insert("id".to_string(), Value::String(req_id.clone()));
        } else {
            return Err("RPC payload must be a JSON object".to_string());
        }

        let serialized = serde_json::to_string(&payload)
            .map_err(|e| format!("Failed to serialize RPC request `{req_type}`: {e}"))?;

        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(req_id.clone(), resp_tx);
        }

        let sender = {
            let guard = self.stdin_tx.lock().unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };
        let Some(tx) = sender else {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&req_id);
            return Err("pi subprocess stdin is closed".to_string());
        };

        if tx.send(serialized).await.is_err() {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&req_id);
            return Err("Failed to write to pi subprocess stdin".to_string());
        }

        match tokio::time::timeout(timeout, resp_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_closed)) => Err(format!("RPC request `{req_type}` cancelled: subprocess closed")),
            Err(_elapsed) => {
                let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                map.remove(&req_id);
                Err(format!(
                    "RPC request `{req_type}` timed out after {}ms",
                    timeout.as_millis()
                ))
            }
        }
    }

    pub async fn prompt(
        &self,
        message: &str,
        images: &[UiImageAttachment],
    ) -> Result<PromptAck, String> {
        let mut payload = json!({
            "type": "prompt",
            "message": message,
        });
        if !images.is_empty() {
            let img_values: Vec<Value> = images
                .iter()
                .map(|img| {
                    json!({
                        "type": "image",
                        "data": img.data,
                        "mimeType": img.mime_type,
                    })
                })
                .collect();
            payload["images"] = Value::Array(img_values);
        }

        let data = self.send_request(payload, DEFAULT_RPC_TIMEOUT).await?;
        let disposition = data
            .get("disposition")
            .and_then(Value::as_str)
            .map(str::to_string);
        let handled = disposition.as_deref() == Some("handled");
        Ok(PromptAck {
            disposition,
            handled,
            raw: data,
        })
    }

    pub async fn steer(&self, message: &str) -> Result<Value, String> {
        self.send_request(
            json!({ "type": "steer", "message": message }),
            DEFAULT_RPC_TIMEOUT,
        )
        .await
    }

    pub async fn follow_up(&self, message: &str) -> Result<Value, String> {
        self.send_request(
            json!({ "type": "follow_up", "message": message }),
            DEFAULT_RPC_TIMEOUT,
        )
        .await
    }

    pub async fn abort(&self) -> Result<Value, String> {
        self.send_request(json!({ "type": "abort" }), DEFAULT_RPC_TIMEOUT)
            .await
    }

    pub async fn clear_queue(&self) -> Result<Value, String> {
        self.send_request(json!({ "type": "clear_queue" }), DEFAULT_RPC_TIMEOUT)
            .await
    }

    pub async fn bash(
        &self,
        command: &str,
        exclude_from_context: bool,
    ) -> Result<Value, String> {
        self.send_request(
            json!({
                "type": "bash",
                "command": command,
                "excludeFromContext": exclude_from_context,
            }),
            BASH_RPC_TIMEOUT,
        )
        .await
    }

    pub async fn abort_bash(&self) -> Result<Value, String> {
        self.send_request(json!({ "type": "abort_bash" }), DEFAULT_RPC_TIMEOUT)
            .await
    }

    pub async fn set_model(&self, provider: &str, model_id: &str) -> Result<Value, String> {
        self.send_request(
            json!({
                "type": "set_model",
                "provider": provider,
                "modelId": model_id,
            }),
            DEFAULT_RPC_TIMEOUT,
        )
        .await
    }

    pub async fn set_thinking_level(&self, level: ThinkingEffort) -> Result<Value, String> {
        self.send_request(
            json!({
                "type": "set_thinking_level",
                "level": level.as_str(),
            }),
            DEFAULT_RPC_TIMEOUT,
        )
        .await
    }

    pub async fn set_session_name(&self, name: &str) -> Result<Value, String> {
        self.send_request(
            json!({
                "type": "set_session_name",
                "name": name,
            }),
            DEFAULT_RPC_TIMEOUT,
        )
        .await
    }

    pub async fn compact(&self, instructions: Option<&str>) -> Result<Value, String> {
        let payload = match instructions.map(str::trim).filter(|s| !s.is_empty()) {
            Some(inst) => json!({ "type": "compact", "customInstructions": inst }),
            None => json!({ "type": "compact" }),
        };
        self.send_request(payload, COMPACT_RPC_TIMEOUT).await
    }

    pub async fn new_session(&self) -> Result<Value, String> {
        self.send_request(json!({ "type": "new_session" }), DEFAULT_RPC_TIMEOUT)
            .await
    }

    pub async fn get_state(&self) -> Result<Value, String> {
        self.send_request(json!({ "type": "get_state" }), DEFAULT_RPC_TIMEOUT)
            .await
    }

    pub async fn get_session_stats(&self) -> Result<Value, String> {
        self.send_request(json!({ "type": "get_session_stats" }), DEFAULT_RPC_TIMEOUT)
            .await
    }

    /// Gracefully shuts down the subprocess: closes stdin -> waits briefly -> SIGTERM -> SIGKILL.
    /// Total worst-case wall time is bounded by `term_timeout + kill_timeout`.
    pub async fn shutdown(&self, term_timeout: Duration, kill_timeout: Duration) {
        // 1. Close stdin to request graceful EOF shutdown.
        {
            let mut guard = self.stdin_tx.lock().unwrap_or_else(|e| e.into_inner());
            guard.take();
        }

        if !self.is_alive() {
            return;
        }

        let mut exit_rx = self.exit_rx.clone();
        let eof_grace = (term_timeout / 4).min(Duration::from_millis(200));
        if wait_for_exit(&mut exit_rx, eof_grace).await {
            return;
        }

        // 2. Escalate to SIGTERM.
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // SAFETY: Sending SIGTERM to our direct child pid while alive is standard POSIX cleanup.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }

        let remaining_term = term_timeout.saturating_sub(eof_grace);
        if wait_for_exit(&mut exit_rx, remaining_term).await {
            return;
        }

        // 3. Escalate to SIGKILL.
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // SAFETY: Force-killing an unresponsive direct child pid after SIGTERM timeout.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }

        let _ = wait_for_exit(&mut exit_rx, kill_timeout).await;
    }
}

async fn wait_for_exit(exit_rx: &mut watch::Receiver<bool>, timeout: Duration) -> bool {
    if *exit_rx.borrow() {
        return true;
    }
    if timeout.is_zero() {
        return false;
    }
    matches!(
        tokio::time::timeout(timeout, async {
            while !*exit_rx.borrow() {
                if exit_rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await,
        Ok(())
    )
}

/// Builds the exact `pi --mode rpc` CLI argument vector according to Reference Protocol A.
pub fn build_spawn_args(config: &SpawnRunnerConfig) -> Vec<String> {
    let mut args = vec!["--mode".to_string(), "rpc".to_string()];

    if let Some(ref session_file) = config.session_file {
        if session_file.is_file() {
            let abs = std::fs::canonicalize(session_file)
                .unwrap_or_else(|_| session_file.clone());
            args.push("--session".to_string());
            args.push(abs.to_string_lossy().into_owned());
        } else {
            args.push("--session-id".to_string());
            args.push(config.session_id.clone());
        }
    } else {
        args.push("--session-id".to_string());
        args.push(config.session_id.clone());
    }

    if let Some(model) = config.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--model".to_string());
        args.push(model.to_string());
    }

    if let Some(thinking) = config.thinking {
        args.push("--thinking".to_string());
        args.push(thinking.as_str().to_string());
    }

    if let Some(name) = config.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--name".to_string());
        args.push(name.to_string());
    }

    if let Some(ref ext_path) = config.peer_extension_path {
        args.push("-e".to_string());
        args.push(ext_path.to_string_lossy().into_owned());
    }

    let system_prompt = compose_system_prompt(config);
    match config.mode {
        ExecMode::Readonly => {
            args.push("--no-mcp".to_string());
            args.push("--tools".to_string());
            args.push("read,grep,find,ls".to_string());
            args.push("--exclude-tools".to_string());
            args.push("bash,powershell,edit,write".to_string());
            args.push("--append-system-prompt".to_string());
            args.push(system_prompt);
        }
        ExecMode::Write => {
            args.push("--append-system-prompt".to_string());
            args.push(system_prompt);
        }
    }

    args
}

fn compose_system_prompt(config: &SpawnRunnerConfig) -> String {
    let mut parts: Vec<String> = Vec::new();
    match (config.role, config.mode) {
        (Some(role), _) => parts.push(role.spec().system_prompt.to_string()),
        (None, ExecMode::Readonly) => parts.push(
            "You are running in read-only mode via Pi Slice. Inspect files using read-only tools without modifying files or executing mutating commands.".to_string(),
        ),
        (None, ExecMode::Write) => parts.push(
            "You are running in write-enabled mode via Pi Slice within your assigned workspace.".to_string(),
        ),
    }

    if config.peer_socket.is_some() {
        if config.depth == 0 && config.mode == ExecMode::Write {
            parts.push(
                "Peer board tools are available (`peer_list`, `peer_read`, `peer_send`, `subagent_spawn`, `subagent_wait`) to collaborate with sibling nodes or spawn depth-1 subagents.".to_string(),
            );
        } else {
            parts.push(
                "Peer board tools are available (`peer_list`, `peer_read`, `peer_send`) to coordinate with sibling nodes on this board.".to_string(),
            );
        }
    }

    if let Some(extra) = config
        .extra_system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(extra.to_string());
    }

    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn write_mock_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn build_spawn_args_switches_between_session_id_and_existing_session_file() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-runner-args-{}", util::uuid_v7()));
        fs::create_dir_all(&tmp).unwrap();
        let existing_file = tmp.join("existing.jsonl");
        fs::write(&existing_file, "{\"type\":\"session\"}\n").unwrap();

        let ro_cfg = SpawnRunnerConfig {
            node_id: "n1".into(),
            board_id: "b1".into(),
            cwd: tmp.clone(),
            session_id: "sid-1".into(),
            session_file: None,
            model: Some("google/gemini-2.5-pro".into()),
            thinking: Some(ThinkingEffort::High),
            mode: ExecMode::Readonly,
            role: Some(AgentRole::Reviewer),
            name: Some("gemini".into()),
            depth: 0,
            peer_socket: Some(tmp.join("p.sock")),
            peer_token: Some("tok".into()),
            peer_extension_path: Some(tmp.join("peer.mjs")),
            extra_system_prompt: None,
        };
        let args = build_spawn_args(&ro_cfg);
        assert!(args.windows(2).any(|w| w == ["--session-id", "sid-1"]));
        assert!(args.contains(&"--no-mcp".to_string()));
        assert!(args.windows(2).any(|w| w == ["--tools", "read,grep,find,ls"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--exclude-tools", "bash,powershell,edit,write"]));
        assert!(args.windows(2).any(|w| w == ["--model", "google/gemini-2.5-pro"]));
        assert!(args.windows(2).any(|w| w == ["--thinking", "high"]));

        let wake_cfg = SpawnRunnerConfig {
            session_file: Some(existing_file.clone()),
            mode: ExecMode::Write,
            role: Some(AgentRole::Worker),
            ..ro_cfg
        };
        let wake_args = build_spawn_args(&wake_cfg);
        assert!(wake_args.iter().any(|a| a == "--session"));
        assert!(!wake_args.iter().any(|a| a == "--session-id"));
        assert!(!wake_args.contains(&"--no-mcp".to_string()));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn runner_handles_rpc_requests_and_auto_cancels_extension_ui_requests() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-runner-test-{}", util::uuid_v7()));
        fs::create_dir_all(&tmp).unwrap();

        let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"type":"get_state"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
      printf '{"type":"response","id":"%s","success":true,"data":{"sessionId":"sid-mock","sessionFile":"/tmp/mock.jsonl"}}\n' "$id"
      ;;
    *'"type":"prompt"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
      printf '{"type":"response","id":"%s","success":true,"data":{"disposition":"queued"}}\n' "$id"
      printf '{"type":"extension_ui_request","id":"ui-99","kind":"confirm","title":"Proceed?"}\n'
      ;;
    *'"type":"extension_ui_response"'*)
      if printf '%s' "$line" | grep -q '"cancelled":true'; then
        printf '{"type":"agent_start"}\n'
        printf '{"type":"message_start","message":{"role":"assistant"}}\n'
        printf '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"auto-cancelled-ok"}}\n'
        printf '{"type":"message_end","message":{"role":"assistant"}}\n'
        printf '{"type":"agent_settled","aborted":false}\n'
      fi
      ;;
  esac
done
"#;
        let mock_bin = write_mock_script(&tmp, "mock-pi.sh", script);
        let cfg = SpawnRunnerConfig {
            node_id: "n1".into(),
            board_id: "b1".into(),
            cwd: tmp.clone(),
            session_id: "sid-mock".into(),
            session_file: None,
            model: None,
            thinking: None,
            mode: ExecMode::Readonly,
            role: Some(AgentRole::Reviewer),
            name: None,
            depth: 0,
            peer_socket: None,
            peer_token: None,
            peer_extension_path: None,
            extra_system_prompt: None,
        };

        let (runner, mut rx) = PiRunner::spawn_with_bin(cfg, mock_bin).unwrap();
        let state = runner.get_state().await.unwrap();
        assert_eq!(state["sessionId"], "sid-mock");

        let ack = runner.prompt("hello", &[]).await.unwrap();
        assert!(!ack.handled);

        // Expect agent_settled after mock verifies extension_ui_response { cancelled: true }!
        let mut saw_settled = false;
        let mut saw_text = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(RunnerOutput::Event(ev))) =
                tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
            {
                if ev["type"] == "message_update"
                    && ev["assistantMessageEvent"]["delta"] == "auto-cancelled-ok"
                {
                    saw_text = true;
                }
                if ev["type"] == "agent_settled" {
                    saw_settled = true;
                    break;
                }
            }
        }
        assert!(saw_text, "expected auto-cancelled-ok text delta");
        assert!(saw_settled, "expected agent_settled");

        runner
            .shutdown(Duration::from_millis(500), Duration::from_millis(300))
            .await;
        assert!(!runner.is_alive());
        let _ = fs::remove_dir_all(&tmp);
    }
}
