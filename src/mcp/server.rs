use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

use crate::mcp::tools_model::{INLINE_RESOURCE_URI, UI_RESOURCE_URI};
use crate::mcp::{tools_model, tools_ui, AppRuntime, ToolCallContext};

const APP_HTML_EMBEDDED: &str = include_str!("../../dist/app.html");
const INLINE_HTML_EMBEDDED: &str = include_str!("../../dist/inline.html");
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

const FRAMING_NEWLINE: u8 = 0;
const FRAMING_CONTENT_LENGTH: u8 = 1;

struct ActiveRequests {
    map: StdMutex<HashMap<String, watch::Sender<bool>>>,
}

impl ActiveRequests {
    fn new() -> Self {
        Self {
            map: StdMutex::new(HashMap::new()),
        }
    }

    fn insert(&self, key: String) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key, tx);
        rx
    }

    fn cancel(&self, key: &str) {
        let guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.get(key) {
            let _ = tx.send(true);
        }
    }

    fn remove(&self, key: &str) {
        let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(key);
    }

    fn cancel_all(&self) {
        let guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
        for tx in guard.values() {
            let _ = tx.send(true);
        }
    }
}

/// Runs the async stdio JSON-RPC 2.0 MCP server until stdin EOF or `SIGTERM`/`SIGINT`.
pub async fn run_mcp_server() -> Result<(), String> {
    let runtime = AppRuntime::start().await?;
    let active = Arc::new(ActiveRequests::new());
    let framing_mode = Arc::new(AtomicU8::new(FRAMING_NEWLINE));

    let (stdout_tx, mut stdout_rx) = mpsc::unbounded_channel::<Value>();
    let writer_framing = Arc::clone(&framing_mode);
    let writer_task = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(msg) = stdout_rx.recv().await {
            let Ok(encoded) = serde_json::to_string(&msg) else {
                continue;
            };
            let mode = writer_framing.load(Ordering::Relaxed);
            let write_res = if mode == FRAMING_CONTENT_LENGTH {
                let header = format!("Content-Length: {}\r\n\r\n", encoded.len());
                if stdout.write_all(header.as_bytes()).await.is_err() {
                    break;
                }
                stdout.write_all(encoded.as_bytes()).await
            } else {
                let mut line = encoded;
                line.push('\n');
                stdout.write_all(line.as_bytes()).await
            };
            if write_res.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });

    let mut stdin_reader = BufReader::new(tokio::io::stdin());

    #[cfg(unix)]
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();

    loop {
        let frame_res = {
            #[cfg(unix)]
            {
                tokio::select! {
                    biased;
                    _ = tokio::signal::ctrl_c() => None,
                    _ = async {
                        if let Some(ref mut s) = sigterm {
                            let _ = s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => None,
                    res = read_next_frame(&mut stdin_reader, &framing_mode) => Some(res),
                }
            }
            #[cfg(not(unix))]
            {
                tokio::select! {
                    biased;
                    _ = tokio::signal::ctrl_c() => None,
                    res = read_next_frame(&mut stdin_reader, &framing_mode) => Some(res),
                }
            }
        };

        let Some(read_outcome) = frame_res else {
            break;
        };

        let payload = match read_outcome {
            Ok(Some(raw)) => raw,
            Ok(None) => break, // stdin EOF
            Err(err) => {
                let _ = stdout_tx.send(json_rpc_error(Value::Null, -32700, err));
                continue;
            }
        };

        let msg: Value = match serde_json::from_str(&payload) {
            Ok(v) => v,
            Err(e) => {
                let _ = stdout_tx.send(json_rpc_error(
                    Value::Null,
                    -32700,
                    format!("Invalid JSON-RPC message: {e}"),
                ));
                continue;
            }
        };

        handle_incoming_message(msg, &runtime, &active, &stdout_tx);
    }

    active.cancel_all();
    drop(stdout_tx);
    let _ = tokio::time::timeout(std::time::Duration::from_millis(250), writer_task).await;
    runtime.shutdown().await;
    Ok(())
}

fn handle_incoming_message(
    msg: Value,
    runtime: &Arc<AppRuntime>,
    active: &Arc<ActiveRequests>,
    stdout_tx: &mpsc::UnboundedSender<Value>,
) {
    let method = msg
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let id = msg.get("id").cloned();
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    // Handle notifications (no `id`) directly without emitting a response.
    if id.is_none() || id.as_ref().is_some_and(Value::is_null) {
        if method == "notifications/cancelled" {
            if let Some(req_id) = params.get("requestId") {
                active.cancel(&canonical_id_key(req_id));
            }
        }
        return;
    }

    let req_id = id.expect("verified Some");
    if method.is_empty() {
        let _ = stdout_tx.send(json_rpc_error(
            req_id,
            -32600,
            "Invalid Request: missing method".to_string(),
        ));
        return;
    }

    // Fast synchronous protocol methods.
    match method.as_str() {
        "initialize" => {
            let proto = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let result = json!({
                "protocolVersion": proto,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": "pi-slice",
                    "version": env!("CARGO_PKG_VERSION")
                }
            });
            let _ = stdout_tx.send(json_rpc_result(req_id, result));
            return;
        }
        "ping" => {
            let _ = stdout_tx.send(json_rpc_result(req_id, json!({})));
            return;
        }
        "tools/list" => {
            let mut tools = tools_model::tool_definitions();
            tools.extend(tools_ui::tool_definitions());
            let _ = stdout_tx.send(json_rpc_result(req_id, json!({ "tools": tools })));
            return;
        }
        "resources/list" => {
            let _ = stdout_tx.send(json_rpc_result(
                req_id,
                json!({
                    "resources": [
                        {
                            "uri": UI_RESOURCE_URI,
                            "name": "Pi Slice Workbench",
                            "description": "Multi-provider pi subagent orchestrator and side-pane workbench UI",
                            "mimeType": "text/html;profile=mcp-app",
                            "_meta": {
                                "ui": { "prefersBorder": false }
                            }
                        },
                        {
                            "uri": INLINE_RESOURCE_URI,
                            "name": "Pi Slice Inline Subagent Steps",
                            "description": "Compact inline checklist showing live status of dispatched pi subagents",
                            "mimeType": "text/html;profile=mcp-app",
                            "_meta": {
                                "ui": { "prefersBorder": false },
                                "com.google.antigravity/ui": { "scrollable": false }
                            }
                        }
                    ]
                }),
            ));
            return;
        }
        "resources/templates/list" => {
            let _ = stdout_tx.send(json_rpc_result(req_id, json!({ "resourceTemplates": [] })));
            return;
        }
        "prompts/list" => {
            let _ = stdout_tx.send(json_rpc_result(req_id, json!({ "prompts": [] })));
            return;
        }
        "resources/read" => {
            let uri = params
                .get("uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            if uri == UI_RESOURCE_URI {
                let html = load_app_html();
                let _ = stdout_tx.send(json_rpc_result(
                    req_id,
                    json!({
                        "contents": [{
                            "uri": UI_RESOURCE_URI,
                            "mimeType": "text/html;profile=mcp-app",
                            "text": html,
                            "_meta": {
                                "ui": { "prefersBorder": false }
                            }
                        }]
                    }),
                ));
            } else if uri == INLINE_RESOURCE_URI {
                let html = load_inline_html();
                let _ = stdout_tx.send(json_rpc_result(
                    req_id,
                    json!({
                        "contents": [{
                            "uri": INLINE_RESOURCE_URI,
                            "mimeType": "text/html;profile=mcp-app",
                            "text": html,
                            "_meta": {
                                "ui": { "prefersBorder": false },
                                "com.google.antigravity/ui": { "scrollable": false }
                            }
                        }]
                    }),
                ));
            } else {
                let _ = stdout_tx.send(json_rpc_error(
                    req_id,
                    -32602,
                    format!("Unknown resource URI: `{uri}`"),
                ));
            }
            return;
        }
        "tools/call" => {}
        other => {
            let _ = stdout_tx.send(json_rpc_error(
                req_id,
                -32601,
                format!("Method not found: `{other}`"),
            ));
            return;
        }
    }

    // Dispatch `tools/call` concurrently so long-polling `ui_events` and waiting `pi_subagent`
    // calls never block each other or other tools.
    let tool_name = match params.get("name").and_then(Value::as_str) {
        Some(n) if !n.trim().is_empty() => n.to_string(),
        _ => {
            let _ = stdout_tx.send(json_rpc_error(
                req_id,
                -32602,
                "Invalid params: tools/call requires `name`".to_string(),
            ));
            return;
        }
    };
    let tool_args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let progress_token = params
        .get("_meta")
        .and_then(|m| m.get("progressToken"))
        .cloned();

    let id_key = canonical_id_key(&req_id);
    let cancel_rx = active.insert(id_key.clone());
    let ctx = ToolCallContext::new(cancel_rx, progress_token, stdout_tx.clone());

    let rt = Arc::clone(runtime);
    let active_clone = Arc::clone(active);
    let tx = stdout_tx.clone();

    tokio::spawn(async move {
        let result = if let Some(res) = tools_model::dispatch(&rt, &tool_name, tool_args.clone(), &ctx).await {
            Ok(res.to_mcp_value())
        } else if let Some(res) = tools_ui::dispatch(&rt, &tool_name, tool_args, &ctx).await {
            Ok(res.to_mcp_value())
        } else {
            Err(format!("Unknown tool: `{tool_name}`"))
        };

        active_clone.remove(&id_key);

        let reply = match result {
            Ok(val) => json_rpc_result(req_id, val),
            Err(err) => json_rpc_error(req_id, -32602, err),
        };
        let _ = tx.send(reply);
    });
}

fn load_app_html() -> String {
    if let Ok(override_path) = std::env::var("PI_SLICE_APP_HTML") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            if let Ok(content) = std::fs::read_to_string(trimmed) {
                if !content.trim().is_empty() {
                    return content;
                }
            }
        }
    }
    APP_HTML_EMBEDDED.to_string()
}

fn load_inline_html() -> String {
    if let Ok(override_path) = std::env::var("PI_SLICE_INLINE_HTML") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            if let Ok(content) = std::fs::read_to_string(trimmed) {
                if !content.trim().is_empty() {
                    return content;
                }
            }
        }
    }
    INLINE_HTML_EMBEDDED.to_string()
}

/// Reads the next JSON-RPC payload supporting both `Content-Length` framing and LF-delimited JSON.
async fn read_next_frame<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    framing_mode: &AtomicU8,
) -> Result<Option<String>, String> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("stdin read error: {e}"))?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Check for LSP/MCP Content-Length header framing.
        if let Some((header_name, header_val)) = trimmed.split_once(':') {
            if header_name.trim().eq_ignore_ascii_case("content-length")
                || header_name.trim().eq_ignore_ascii_case("content-type")
            {
                let mut content_length: Option<usize> = None;
                if header_name.trim().eq_ignore_ascii_case("content-length") {
                    content_length = header_val.trim().parse::<usize>().ok();
                }

                // Read remaining headers until blank line.
                loop {
                    let mut hdr = String::new();
                    let hn = reader
                        .read_line(&mut hdr)
                        .await
                        .map_err(|e| format!("stdin header read error: {e}"))?;
                    if hn == 0 {
                        return Ok(None);
                    }
                    let htrim = hdr.trim();
                    if htrim.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = htrim.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_length = v.trim().parse::<usize>().ok();
                        }
                    }
                }

                let len = content_length
                    .ok_or_else(|| "Missing or invalid Content-Length header".to_string())?;
                if len > MAX_FRAME_BYTES {
                    return Err(format!("Frame exceeds maximum size ({len} bytes)"));
                }

                framing_mode.store(FRAMING_CONTENT_LENGTH, Ordering::Relaxed);
                let mut body = vec![0u8; len];
                reader
                    .read_exact(&mut body)
                    .await
                    .map_err(|e| format!("stdin body read error: {e}"))?;
                let text = String::from_utf8(body)
                    .map_err(|_| "Frame body is not valid UTF-8".to_string())?;
                return Ok(Some(text));
            }
        }

        framing_mode.store(FRAMING_NEWLINE, Ordering::Relaxed);
        return Ok(Some(trimmed.to_string()));
    }
}

fn canonical_id_key(id: &Value) -> String {
    match id {
        Value::String(s) => format!("s:{s}"),
        Value::Number(n) => format!("n:{n}"),
        other => format!("v:{other}"),
    }
}

fn json_rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn json_rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn read_next_frame_supports_both_newline_and_content_length() {
        let mode = AtomicU8::new(FRAMING_NEWLINE);

        let lf_data = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        let mut lf_reader = BufReader::new(Cursor::new(lf_data.as_slice()));
        let first = read_next_frame(&mut lf_reader, &mode)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mode.load(Ordering::Relaxed), FRAMING_NEWLINE);
        assert!(first.contains("\"ping\""));
        assert!(read_next_frame(&mut lf_reader, &mode).await.unwrap().is_none());

        let body = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
        let framed = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        let mut cl_reader = BufReader::new(Cursor::new(framed.into_bytes()));
        let second = read_next_frame(&mut cl_reader, &mode)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mode.load(Ordering::Relaxed), FRAMING_CONTENT_LENGTH);
        assert_eq!(second, body);
        assert!(read_next_frame(&mut cl_reader, &mode).await.unwrap().is_none());
    }

    #[test]
    fn tool_list_exposes_five_model_and_three_app_only_tools_with_valid_meta() {
        let model_tools = tools_model::tool_definitions();
        let ui_tools = tools_ui::tool_definitions();
        assert_eq!(model_tools.len(), 5);
        assert_eq!(ui_tools.len(), 3);

        let pi_open = model_tools.iter().find(|t| t["name"] == "pi_open").unwrap();
        assert_eq!(pi_open["annotations"]["readOnlyHint"], true);
        assert_eq!(pi_open["_meta"]["ui"]["resourceUri"], UI_RESOURCE_URI);
        let entrypoints = pi_open["_meta"]["com.google.antigravity/ui"]["entrypoints"]
            .as_array()
            .unwrap();
        assert_eq!(entrypoints.len(), 2);
        assert_eq!(entrypoints[0]["type"], "aux_pane");
        assert_eq!(entrypoints[0]["hideFloatingComposer"], true);
        assert_eq!(entrypoints[1]["type"], "global");

        for inline_tool_name in ["pi_subagent", "pi_wait"] {
            let t = model_tools
                .iter()
                .find(|t| t["name"] == inline_tool_name)
                .unwrap();
            assert_eq!(t["_meta"]["ui"]["resourceUri"], INLINE_RESOURCE_URI);
            assert!(t["_meta"].get("com.google.antigravity/ui").is_none());
        }

        for tool in &ui_tools {
            assert_eq!(tool["_meta"]["ui"]["visibility"], json!(["app"]));
        }
    }
}
