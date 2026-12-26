use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex as TokioMutex};
use tokio::time::timeout;

use crate::catalog::ModelCatalog;
use crate::domain::{
    AuthDeviceCodeInfo, AuthLoginState, AuthPromptInfo, AuthProviderInfo, AuthSelectOption,
    BoardEvent,
};
use crate::engine::EventHub;
use crate::util;

pub const AUTH_BRIDGE_SOURCE: &str = include_str!("auth_bridge.mjs");
const AUTH_BRIDGE_FILENAME: &str = "auth_bridge.mjs";
const BRIDGE_CMD_TIMEOUT: Duration = Duration::from_secs(20);

struct ActiveOAuthSession {
    session_id: String,
    stdin_tx: mpsc::UnboundedSender<String>,
    state: AuthLoginState,
}

/// Manages local `pi` provider authentication without ever logging, persisting,
/// or exposing raw API keys or OAuth tokens to the frontend.
pub struct AuthManager {
    data_dir: PathBuf,
    active_login: Arc<TokioMutex<Option<ActiveOAuthSession>>>,
}

impl AuthManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            active_login: Arc::new(TokioMutex::new(None)),
        }
    }

    fn materialize_bridge(&self) -> Result<PathBuf, String> {
        let path = self.data_dir.join(AUTH_BRIDGE_FILENAME);
        let needs_write = match fs::read_to_string(&path) {
            Ok(existing) => existing != AUTH_BRIDGE_SOURCE,
            Err(_) => true,
        };
        if needs_write {
            util::atomic_write_file(&path, AUTH_BRIDGE_SOURCE.as_bytes()).map_err(|e| {
                format!("Failed to write auth bridge helper '{}': {e}", path.display())
            })?;
        }
        Ok(path)
    }

    fn resolve_node_and_pi_entry() -> Result<(PathBuf, PathBuf), String> {
        let pi_bin = util::resolve_pi_bin();
        let node_bin = resolve_node_binary(&pi_bin);
        let pi_entry = resolve_pi_package_entry(&pi_bin).ok_or_else(|| {
            format!(
                "Could not locate @earendil-works/pi-coding-agent dist/index.js from '{}'",
                pi_bin.display()
            )
        })?;
        Ok((node_bin, pi_entry))
    }

    fn base_command(&self) -> Result<(Command, PathBuf), String> {
        let bridge_path = self.materialize_bridge()?;
        let (node_bin, pi_entry) = Self::resolve_node_and_pi_entry()?;
        let mut cmd = Command::new(&node_bin);
        cmd.arg(&bridge_path)
            .env("PI_PACKAGE_ENTRY", &pi_entry)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok((cmd, bridge_path))
    }

    /// Lists providers supported by the locally installed `pi` runtime with sanitized auth metadata.
    pub async fn list_providers(&self) -> Result<Vec<AuthProviderInfo>, String> {
        let (mut cmd, _) = self.base_command()?;
        cmd.arg("list");

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn pi auth bridge: {e}"))?;
        drop(child.stdin.take());

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Auth bridge stdout unavailable".to_string())?;
        let mut reader = BufReader::new(stdout).lines();

        let line = timeout(BRIDGE_CMD_TIMEOUT, reader.next_line())
            .await
            .map_err(|_| "Timed out reading pi provider auth status.".to_string())?
            .map_err(|e| format!("Failed to read auth bridge output: {e}"))?
            .ok_or_else(|| "Auth bridge exited without output.".to_string())?;

        let _ = child.wait().await;

        let parsed: Value = serde_json::from_str(line.trim())
            .map_err(|e| format!("Invalid auth bridge response: {e}"))?;
        if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
            let err = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Failed to list auth providers.");
            return Err(err.to_string());
        }

        let arr = parsed
            .get("providers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut providers = Vec::with_capacity(arr.len());
        for item in arr {
            let id = match item.get("id").and_then(Value::as_str) {
                Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                _ => continue,
            };
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let brand = util::classify_brand(&id);
            providers.push(AuthProviderInfo {
                id,
                name,
                brand,
                has_oauth: item.get("hasOauth").and_then(Value::as_bool).unwrap_or(false),
                has_api_key: item
                    .get("hasApiKey")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                oauth_label: item
                    .get("oauthLabel")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                configured: item
                    .get("configured")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                configured_type: item
                    .get("configuredType")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                configured_source: item
                    .get("configuredSource")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                stored: item.get("stored").and_then(Value::as_bool).unwrap_or(false),
                stored_type: item
                    .get("storedType")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
            });
        }

        Ok(providers)
    }

    /// Saves an API key via `stdin` to `pi`'s `ModelRuntime.login()` without logging the secret.
    pub async fn save_api_key(&self, provider_id: &str, api_key: &str) -> Result<String, String> {
        let provider = provider_id.trim();
        let trimmed_key = api_key.trim();
        if provider.is_empty() {
            return Err("Provider ID is required.".to_string());
        }
        if trimmed_key.is_empty() {
            return Err("API key cannot be empty.".to_string());
        }

        let (mut cmd, _) = self.base_command()?;
        cmd.arg("login-apikey").arg(provider);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn pi auth bridge: {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            let line = format!("{}\n", json!({ "apiKey": trimmed_key }));
            stdin
                .write_all(line.as_bytes())
                .await
                .map_err(|e| format!("Failed to transmit API key to pi auth bridge: {e}"))?;
            let _ = stdin.flush().await;
            drop(stdin);
        }

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Auth bridge stdout unavailable".to_string())?;
        let mut reader = BufReader::new(stdout).lines();

        let line = timeout(BRIDGE_CMD_TIMEOUT, reader.next_line())
            .await
            .map_err(|_| "Timed out saving API key.".to_string())?
            .map_err(|e| format!("Failed to read auth bridge response: {e}"))?
            .ok_or_else(|| "Auth bridge exited without output.".to_string())?;

        let _ = child.wait().await;

        let parsed: Value = serde_json::from_str(line.trim())
            .map_err(|e| format!("Invalid auth bridge response: {e}"))?;
        if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
            let err = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Failed to save API key.");
            return Err(err.to_string());
        }
        Ok(parsed
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("API key saved.")
            .to_string())
    }

    /// Removes stored credentials for `provider_id` using `pi`'s `ModelRuntime.logout()`.
    pub async fn logout(&self, provider_id: &str) -> Result<String, String> {
        let provider = provider_id.trim();
        if provider.is_empty() {
            return Err("Provider ID is required.".to_string());
        }

        let (mut cmd, _) = self.base_command()?;
        cmd.arg("logout").arg(provider);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn pi auth bridge: {e}"))?;
        drop(child.stdin.take());

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Auth bridge stdout unavailable".to_string())?;
        let mut reader = BufReader::new(stdout).lines();

        let line = timeout(BRIDGE_CMD_TIMEOUT, reader.next_line())
            .await
            .map_err(|_| "Timed out logging out.".to_string())?
            .map_err(|e| format!("Failed to read auth bridge response: {e}"))?
            .ok_or_else(|| "Auth bridge exited without output.".to_string())?;

        let _ = child.wait().await;

        let parsed: Value = serde_json::from_str(line.trim())
            .map_err(|e| format!("Invalid auth bridge response: {e}"))?;
        if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
            let err = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Logout failed.");
            return Err(err.to_string());
        }
        Ok(parsed
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Logged out.")
            .to_string())
    }

    /// Starts an interactive OAuth sign-in flow and streams `BoardEvent::AuthState` updates.
    pub async fn start_oauth(
        &self,
        provider_id: &str,
        event_hub: Arc<EventHub>,
        catalog: ModelCatalog,
    ) -> Result<AuthLoginState, String> {
        let provider = provider_id.trim().to_string();
        if provider.is_empty() {
            return Err("Provider ID is required.".to_string());
        }

        // Cancel any previously active OAuth flow cleanly.
        if let Some(prev) = self.active_login.lock().await.take() {
            let _ = prev.stdin_tx.send(json!({ "type": "cancel" }).to_string());
        }

        let (mut cmd, _) = self.base_command()?;
        cmd.arg("login-oauth").arg(&provider);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn pi OAuth bridge: {e}"))?;
        let mut child_stdin = child
            .stdin
            .take()
            .ok_or_else(|| "OAuth bridge stdin unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "OAuth bridge stdout unavailable".to_string())?;

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let session_id = util::uuid_v7();
        let initial_state = AuthLoginState {
            session_id: session_id.clone(),
            provider_id: provider.clone(),
            provider_name: provider.clone(),
            phase: "starting".to_string(),
            message: Some("Starting sign-in…".to_string()),
            auth_url: None,
            instructions: None,
            device_code: None,
            prompt: None,
        };

        {
            let mut guard = self.active_login.lock().await;
            *guard = Some(ActiveOAuthSession {
                session_id: session_id.clone(),
                stdin_tx,
                state: initial_state.clone(),
            });
        }

        event_hub.publish(BoardEvent::AuthState {
            state: initial_state.clone(),
        });

        // Writer task forwarding responses & cancel signals to bridge stdin.
        tokio::spawn(async move {
            while let Some(msg) = stdin_rx.recv().await {
                let is_cancel = msg.contains("\"cancel\"");
                if child_stdin
                    .write_all(format!("{msg}\n").as_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
                let _ = child_stdin.flush().await;
                if is_cancel {
                    break;
                }
            }
        });

        // Reader task translating bridge JSON events into `BoardEvent::AuthState`.
        let active_slot = Arc::clone(&self.active_login);
        let sid = session_id.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut finished = false;

            while let Ok(Some(raw)) = lines.next_line().await {
                let Ok(ev) = serde_json::from_str::<Value>(raw.trim()) else {
                    continue;
                };
                let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
                let updated_state = {
                    let mut guard = active_slot.lock().await;
                    let Some(sess) = guard.as_mut().filter(|s| s.session_id == sid) else {
                        break;
                    };

                    match ev_type {
                        "progress" => {
                            sess.state.message = ev
                                .get("message")
                                .and_then(Value::as_str)
                                .map(ToString::to_string);
                            if sess.state.phase == "starting" {
                                sess.state.phase = "waiting".to_string();
                            }
                        }
                        "info" => {
                            sess.state.message = ev
                                .get("message")
                                .and_then(Value::as_str)
                                .map(ToString::to_string);
                        }
                        "auth_url" => {
                            sess.state.phase = "waiting".to_string();
                            sess.state.auth_url = ev
                                .get("url")
                                .and_then(Value::as_str)
                                .map(ToString::to_string);
                            sess.state.instructions = ev
                                .get("instructions")
                                .and_then(Value::as_str)
                                .map(ToString::to_string);
                            sess.state.message = Some("Complete sign-in in your browser.".to_string());
                        }
                        "device_code" => {
                            sess.state.phase = "waiting".to_string();
                            let code = ev
                                .get("userCode")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let uri = ev
                                .get("verificationUri")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let instructions = ev
                                .get("instructions")
                                .and_then(Value::as_str)
                                .map(ToString::to_string);
                            if !uri.is_empty() && sess.state.auth_url.is_none() {
                                sess.state.auth_url = Some(uri.clone());
                            }
                            sess.state.device_code = Some(AuthDeviceCodeInfo {
                                user_code: code,
                                verification_uri: uri,
                                instructions,
                            });
                            sess.state.message =
                                Some("Enter the device code in your browser.".to_string());
                        }
                        "prompt" => {
                            sess.state.phase = "awaiting_input".to_string();
                            let options = ev
                                .get("options")
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|o| {
                                            let id = o.get("id")?.as_str()?.to_string();
                                            let label = o
                                                .get("label")
                                                .and_then(Value::as_str)
                                                .unwrap_or(&id)
                                                .to_string();
                                            Some(AuthSelectOption { id, label })
                                        })
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default();
                            sess.state.prompt = Some(AuthPromptInfo {
                                kind: ev
                                    .get("kind")
                                    .and_then(Value::as_str)
                                    .unwrap_or("text")
                                    .to_string(),
                                message: ev
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Enter response")
                                    .to_string(),
                                placeholder: ev
                                    .get("placeholder")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string),
                                options,
                            });
                        }
                        "completed" => {
                            sess.state.phase = "completed".to_string();
                            sess.state.prompt = None;
                            sess.state.message = ev
                                .get("message")
                                .and_then(Value::as_str)
                                .map(ToString::to_string)
                                .or_else(|| Some("Signed in successfully.".to_string()));
                            finished = true;
                        }
                        "cancelled" => {
                            sess.state.phase = "cancelled".to_string();
                            sess.state.prompt = None;
                            sess.state.message = Some("Sign-in cancelled.".to_string());
                            finished = true;
                        }
                        "error" => {
                            sess.state.phase = "error".to_string();
                            sess.state.prompt = None;
                            sess.state.message = ev
                                .get("message")
                                .and_then(Value::as_str)
                                .map(ToString::to_string)
                                .or_else(|| Some("Sign-in failed.".to_string()));
                            finished = true;
                        }
                        _ => continue,
                    }

                    sess.state.clone()
                };

                event_hub.publish(BoardEvent::AuthState {
                    state: updated_state.clone(),
                });

                if finished {
                    if ev_type == "completed" {
                        if let Ok(models) = catalog.refresh().await {
                            if !models.is_empty() {
                                event_hub.publish(BoardEvent::CatalogUpdated { models });
                            }
                        }
                    }
                    break;
                }
            }

            let _ = child.wait().await;

            let maybe_fallback = {
                let mut guard = active_slot.lock().await;
                if let Some(sess) = guard.as_mut().filter(|s| s.session_id == sid) {
                    if !matches!(
                        sess.state.phase.as_str(),
                        "completed" | "cancelled" | "error"
                    ) {
                        sess.state.phase = "error".to_string();
                        sess.state.prompt = None;
                        sess.state.message =
                            Some("Sign-in bridge exited unexpectedly.".to_string());
                        let out = sess.state.clone();
                        *guard = None;
                        Some(out)
                    } else {
                        *guard = None;
                        None
                    }
                } else {
                    None
                }
            };

            if let Some(state) = maybe_fallback {
                event_hub.publish(BoardEvent::AuthState { state });
            }
        });

        Ok(initial_state)
    }

    /// Forwards an interactive prompt response (e.g. manual OAuth code or selection ID).
    pub async fn submit_input(&self, session_id: &str, value: &str) -> Result<(), String> {
        let mut guard = self.active_login.lock().await;
        let Some(sess) = guard.as_mut().filter(|s| s.session_id == session_id) else {
            return Err("No matching active sign-in session.".to_string());
        };
        let payload = json!({ "type": "prompt_response", "value": value }).to_string();
        sess.stdin_tx
            .send(payload)
            .map_err(|_| "Sign-in bridge is no longer accepting input.".to_string())?;
        sess.state.prompt = None;
        sess.state.phase = "waiting".to_string();
        sess.state.message = Some("Verifying sign-in…".to_string());
        Ok(())
    }

    /// Cancels an active OAuth sign-in session.
    pub async fn cancel_oauth(&self, session_id: &str) -> Result<AuthLoginState, String> {
        let mut guard = self.active_login.lock().await;
        let Some(sess) = guard.take() else {
            return Err("No active sign-in session.".to_string());
        };
        if !session_id.trim().is_empty() && sess.session_id != session_id.trim() {
            let sid = sess.session_id.clone();
            *guard = Some(sess);
            return Err(format!("Active sign-in session mismatch ({sid})."));
        }
        let _ = sess.stdin_tx.send(json!({ "type": "cancel" }).to_string());
        let mut cancelled = sess.state;
        cancelled.phase = "cancelled".to_string();
        cancelled.prompt = None;
        cancelled.message = Some("Sign-in cancelled.".to_string());
        Ok(cancelled)
    }
}

fn resolve_node_binary(pi_bin: &Path) -> PathBuf {
    if let Some(parent) = pi_bin.parent() {
        let sibling = parent.join("node");
        if sibling.is_file() {
            return sibling;
        }
    }
    if let Ok(canon) = fs::canonicalize(pi_bin) {
        for anc in canon.ancestors() {
            let candidate = anc.join("bin").join("node");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Some(home) = util::home_dir() {
        let local_node = home.join(".local").join("node").join("bin").join("node");
        if local_node.is_file() {
            return local_node;
        }
    }
    PathBuf::from("node")
}

fn resolve_pi_package_entry(pi_bin: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(canon) = fs::canonicalize(pi_bin) {
        if let Some(dir) = canon.parent() {
            candidates.push(dir.join("index.js"));
            candidates.push(dir.join("dist").join("index.js"));
        }
        for anc in canon.ancestors().take(6) {
            candidates.push(anc.join("dist").join("index.js"));
            candidates.push(
                anc.join("lib")
                    .join("node_modules")
                    .join("@earendil-works")
                    .join("pi-coding-agent")
                    .join("dist")
                    .join("index.js"),
            );
        }
    }
    if let Some(parent) = pi_bin.parent() {
        if let Some(prefix) = parent.parent() {
            candidates.push(
                prefix
                    .join("lib")
                    .join("node_modules")
                    .join("@earendil-works")
                    .join("pi-coding-agent")
                    .join("dist")
                    .join("index.js"),
            );
        }
    }
    if let Some(home) = util::home_dir() {
        candidates.push(
            home.join(".local")
                .join("node")
                .join("lib")
                .join("node_modules")
                .join("@earendil-works")
                .join("pi-coding-agent")
                .join("dist")
                .join("index.js"),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}
