use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::util;

const MAX_TEXT_FIELD_CHARS: usize = 4000;
const OBSERVED_TOOLS: &[&str] = &["invoke_subagent", "send_message", "manage_subagents"];

/// Stateless lifecycle hook entrypoint (zero sockets, zero IPC, zero tokio runtime).
pub fn run_hook_stdio() -> i32 {
    let mut input = String::new();
    let _ = io::stdin().read_to_string(&mut input);
    let data_dir = util::resolve_plugin_data_dir();
    let output = process_hook_payload_with_data_dir(&input, Some(&data_dir));
    let mut out = io::stdout().lock();
    let _ = out.write_all(output.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    0
}

/// Evaluates an Antigravity lifecycle hook payload without side-effecting plugin data on disk.
pub fn process_hook_payload(raw: &str) -> String {
    process_hook_payload_with_data_dir(raw, None)
}

/// Evaluates an Antigravity lifecycle hook JSON payload (`PreInvocation`, `SessionStart`,
/// `PreToolUse`, `PostToolUse`) and returns strict protojson result JSON.
pub fn process_hook_payload_with_data_dir(raw: &str, data_dir: Option<&Path>) -> String {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return "{}".to_string();
    };

    let hook_event = val
        .get("hookEventName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    match hook_event {
        "SessionStart" => {
            if let Some(dir) = data_dir {
                record_session_hint_event(&val, dir);
            }
            "{}".to_string()
        }
        "PreToolUse" | "PostToolUse" => {
            if let Some(dir) = data_dir {
                record_tool_hook_event(&val, hook_event, dir);
            }
            "{}".to_string()
        }
        "" | "PreInvocation" => {
            let invocation_num = val.get("invocationNum").and_then(Value::as_u64).unwrap_or(0);
            if invocation_num != 0 {
                return "{}".to_string();
            }
            if let Some(dir) = data_dir {
                write_hint_if_absent(&val, dir);
            }
            handle_pre_invocation_fastpath(&val)
        }
        _ => "{}".to_string(),
    }
}

fn handle_pre_invocation_fastpath(val: &Value) -> String {
    let prompt = val
        .get("lastUserInput")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(remainder) = strip_pi_trigger(prompt) else {
        return "{}".to_string();
    };
    let conv_id = val
        .get("conversationId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let cwd = extract_workspace_cwd(val);

    let system_msg = if remainder.is_empty() {
        format!(
            "[Pi Slice /pi] Bare /pi invocation detected. Immediately call `pi_open` with \
             {{\"conversation_id\": {conv}, \"workspace_cwd\": {ws}}} (readOnlyHint: true) \
             to open the Pi Slice side pane, then confirm in one short English sentence.",
            conv = serde_json::to_string(conv_id).unwrap_or_else(|_| "\"\"".to_string()),
            ws = serde_json::to_string(&cwd).unwrap_or_else(|_| "\"\"".to_string()),
        )
    } else {
        format!(
            "[Pi Slice /pi] Context: conversation_id={conv}, workspace_cwd={ws}. \
             Dispatch subagent(s) in Turn 1 without reading SKILL.md.\n\
             - `pi_open`: {{\"conversation_id\": string, \"workspace_cwd\": string, \"focus_handle\"?: string}} (readOnlyHint: true)\n\
             - `pi_subagent`: {{\"conversation_id\": string, \"workspace_cwd\": string, \"tasks\": [{{\"task\": string, \"role\"?: \"reviewer\"|\"worker\", \"model\"?: string, \"thinking\"?: \"off\"|\"minimal\"|\"low\"|\"medium\"|\"high\"|\"xhigh\"|\"max\", \"mode\"?: \"readonly\"|\"write\", \"isolated\"?: bool, \"name\"?: string, \"context_from\"?: string[]}}], \"wait\"?: bool, \"timeout_seconds\"?: number}}\n\
             Defaults: role=\"reviewer\" (readonly, high); worker uses write/high; set isolated=true on parallel workers touching overlapping files; wait=true (90s).",
            conv = serde_json::to_string(conv_id).unwrap_or_else(|_| "\"\"".to_string()),
            ws = serde_json::to_string(&cwd).unwrap_or_else(|_| "\"\"".to_string()),
        )
    };

    json!({ "injectSteps": [{ "systemMessage": { "systemMessage": system_msg } }] }).to_string()
}

fn native_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("native")
}

fn extract_workspace_cwd(val: &Value) -> String {
    val.get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            val.get("workspacePaths")
                .and_then(|v| v.get(0))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .trim()
        .to_string()
}

fn write_hint_if_absent(val: &Value, data_dir: &Path) {
    let conv_id = val
        .get("conversationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let transcript_path = val
        .get("transcriptPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if conv_id.is_empty() || transcript_path.is_empty() {
        return;
    }
    let hint_path = native_dir(data_dir).join(format!("{}.hint.json", util::sanitize_id(conv_id)));
    if hint_path.exists() {
        return;
    }
    let payload = json!({
        "conversationId": conv_id,
        "transcriptPath": transcript_path,
        "workspaceCwd": extract_workspace_cwd(val),
        "updatedAt": util::now_ms(),
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = util::atomic_write_file(&hint_path, &bytes);
    }
}

fn record_session_hint_event(val: &Value, data_dir: &Path) {
    let conv_id = val
        .get("conversationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if conv_id.is_empty() {
        return;
    }
    let transcript_path = val
        .get("transcriptPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let workspace = extract_workspace_cwd(val);
    if !transcript_path.is_empty() {
        let hint_path =
            native_dir(data_dir).join(format!("{}.hint.json", util::sanitize_id(conv_id)));
        let payload = json!({
            "conversationId": conv_id,
            "transcriptPath": transcript_path,
            "workspaceCwd": workspace,
            "updatedAt": util::now_ms(),
        });
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            let _ = util::atomic_write_file(&hint_path, &bytes);
        }
    }
    let record = json!({
        "ts": util::now_ms(),
        "event": "session_start",
        "convId": conv_id,
        "transcriptPath": transcript_path,
        "workspace": workspace,
    });
    append_native_event(data_dir, conv_id, &record);
}

fn record_tool_hook_event(val: &Value, hook_event: &str, data_dir: &Path) {
    let conv_id = val
        .get("conversationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let Some(tool_call) = val.get("toolCall").and_then(Value::as_object) else {
        return;
    };
    let tool_name = tool_call
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if conv_id.is_empty() || !OBSERVED_TOOLS.contains(&tool_name) {
        return;
    }

    write_hint_if_absent(val, data_dir);

    let event_slug = if hook_event == "PreToolUse" {
        "pre_tool_use"
    } else {
        "post_tool_use"
    };
    let tool_call_id = tool_call
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let step_idx = val.get("stepIdx").and_then(Value::as_u64);
    let error = val
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| util::truncate_chars(s, 1000));
    let transcript_path = val
        .get("transcriptPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let sanitized_args = sanitize_tool_args(tool_name, tool_call.get("args"));

    let mut obj = Map::new();
    obj.insert("ts".to_string(), json!(util::now_ms()));
    obj.insert("event".to_string(), json!(event_slug));
    obj.insert("convId".to_string(), json!(conv_id));
    if !transcript_path.is_empty() {
        obj.insert("transcriptPath".to_string(), json!(transcript_path));
    }
    let workspace = extract_workspace_cwd(val);
    if !workspace.is_empty() {
        obj.insert("workspace".to_string(), json!(workspace));
    }
    if let Some(idx) = step_idx {
        obj.insert("stepIdx".to_string(), json!(idx));
    }
    if !tool_call_id.is_empty() {
        obj.insert("toolCallId".to_string(), json!(tool_call_id));
    }
    obj.insert("toolName".to_string(), json!(tool_name));
    obj.insert("args".to_string(), sanitized_args);
    if let Some(err) = error {
        obj.insert("error".to_string(), json!(err));
    }
    append_native_event(data_dir, conv_id, &Value::Object(obj));
}

fn sanitize_tool_args(tool_name: &str, args: Option<&Value>) -> Value {
    let Some(obj) = args.and_then(Value::as_object) else {
        return Value::Object(Map::new());
    };
    let mut out = Map::new();
    match tool_name {
        "invoke_subagent" => {
            copy_string_field(obj, &mut out, "TypeName", 120);
            copy_string_field(obj, &mut out, "Role", 120);
            copy_string_field(obj, &mut out, "Model", 120);
            copy_string_field(obj, &mut out, "Workspace", 40);
            copy_string_field(obj, &mut out, "Prompt", MAX_TEXT_FIELD_CHARS);
        }
        "send_message" => {
            copy_string_field(obj, &mut out, "Recipient", 120);
            copy_string_field(obj, &mut out, "Message", MAX_TEXT_FIELD_CHARS);
        }
        "manage_subagents" => {
            copy_string_field(obj, &mut out, "Action", 40);
            if let Some(arr) = obj.get("ConversationIds").and_then(Value::as_array) {
                let ids: Vec<Value> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .take(64)
                    .map(|s| json!(util::truncate_chars(s, 120)))
                    .collect();
                if !ids.is_empty() {
                    out.insert("ConversationIds".to_string(), Value::Array(ids));
                }
            }
        }
        _ => {}
    }
    Value::Object(out)
}

fn copy_string_field(src: &Map<String, Value>, dst: &mut Map<String, Value>, key: &str, max_chars: usize) {
    if let Some(s) = src.get(key).and_then(Value::as_str) {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            dst.insert(key.to_string(), json!(util::truncate_chars(trimmed, max_chars)));
        }
    }
}

fn append_native_event(data_dir: &Path, conv_id: &str, record: &Value) {
    let dir = native_dir(data_dir);
    if util::ensure_private_dir(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("{}.events.jsonl", util::sanitize_id(conv_id)));
    let Ok(mut line) = serde_json::to_vec(record) else {
        return;
    };
    line.push(b'\n');

    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let Ok(mut file) = opts.open(&path) else {
        return;
    };
    let _ = file.write_all(&line);
    let _ = file.flush();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
}

fn strip_pi_trigger(input: &str) -> Option<&str> {
    let trimmed = input.trim_start();
    if trimmed.starts_with(r"\/pi") {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["@pi", "/pi", "@[pi-slice]"] {
        if lower.starts_with(prefix) {
            let rest = &trimmed[prefix.len()..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return Some(rest.trim());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pi-slice-hook-{tag}-{}", util::uuid_v7()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn non_zero_invocation_returns_empty_json() {
        let payload = json!({
            "invocationNum": 1,
            "conversationId": "conv-1",
            "cwd": "/repo",
            "lastUserInput": "/pi review main.rs"
        })
        .to_string();
        assert_eq!(process_hook_payload(&payload), "{}");
    }

    #[test]
    fn non_pi_and_escaped_prompts_return_empty_json() {
        for text in [
            "Fix the unit tests",
            r"\/pi do not trigger",
            "/ping check",
            "@pin this",
            "hello /pi in the middle",
        ] {
            let payload = json!({
                "conversationId": "conv-1",
                "cwd": "/repo",
                "lastUserInput": text
            })
            .to_string();
            assert_eq!(process_hook_payload(&payload), "{}", "unexpected match for {text}");
        }
    }

    #[test]
    fn bare_pi_defaults_missing_invocation_num_to_zero_and_instructs_pi_open() {
        for trigger in ["/pi", "  /PI  ", "@pi", "@[pi-slice]"] {
            let payload = json!({
                "conversationId": "conv-abc",
                "workspacePaths": ["/ws/proj"],
                "lastUserInput": trigger
            })
            .to_string();
            let out: Value = serde_json::from_str(&process_hook_payload(&payload)).unwrap();
            let msg = out["injectSteps"][0]["systemMessage"]["systemMessage"]
                .as_str()
                .unwrap();
            assert!(msg.contains("pi_open"));
            assert!(msg.contains("conv-abc"));
            assert!(msg.contains("/ws/proj"));
            assert!(!msg.contains("pi_subagent"));
            assert_eq!(out.as_object().unwrap().len(), 1);
        }
    }

    #[test]
    fn pi_with_instruction_injects_context_and_inlined_schemas() {
        let payload = json!({
            "invocationNum": 0,
            "conversationId": "conv-xyz",
            "cwd": "/Users/dev/app",
            "lastUserInput": "/pi Have gemini review auth.rs and gpt fix tests"
        })
        .to_string();
        let out: Value = serde_json::from_str(&process_hook_payload(&payload)).unwrap();
        let msg = out["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap();
        assert!(msg.contains("conv-xyz"));
        assert!(msg.contains("/Users/dev/app"));
        assert!(msg.contains("pi_open"));
        assert!(msg.contains("pi_subagent"));
        assert!(msg.contains("isolated"));
        assert_eq!(out.as_object().unwrap().len(), 1);
    }

    #[test]
    fn malformed_stdin_fails_open_with_empty_json() {
        assert_eq!(process_hook_payload(""), "{}");
        assert_eq!(process_hook_payload("{not-json"), "{}");
    }

    #[test]
    fn pre_and_post_tool_use_append_observed_subagent_events_and_truncate_prompt() {
        let dir = temp_dir("tool-events");
        let long_prompt = "a".repeat(5200);
        let pre = json!({
            "hookEventName": "PreToolUse",
            "conversationId": "conv-native-1",
            "cwd": "/repo/app",
            "transcriptPath": "/home/u/.gemini/antigravity/brain/conv-native-1/.system_generated/logs/transcript.jsonl",
            "stepIdx": 7,
            "toolCall": {
                "id": "call-1",
                "name": "invoke_subagent",
                "args": {
                    "TypeName": "research",
                    "Role": "Codebase Researcher",
                    "Model": "flash",
                    "Workspace": "inherit",
                    "Prompt": long_prompt
                }
            }
        })
        .to_string();
        let post = json!({
            "hookEventName": "PostToolUse",
            "conversationId": "conv-native-1",
            "stepIdx": 7,
            "error": "quota exceeded",
            "toolCall": {
                "id": "call-1",
                "name": "invoke_subagent",
                "args": { "TypeName": "research" }
            }
        })
        .to_string();
        let ignored = json!({
            "hookEventName": "PreToolUse",
            "conversationId": "conv-native-1",
            "toolCall": {
                "id": "call-2",
                "name": "run_command",
                "args": { "CommandLine": "ls" }
            }
        })
        .to_string();
        let session = json!({
            "hookEventName": "SessionStart",
            "conversationId": "conv-native-1",
            "cwd": "/repo/app",
            "transcriptPath": "/home/u/.gemini/antigravity/brain/conv-native-1/.system_generated/logs/transcript.jsonl"
        })
        .to_string();

        assert_eq!(process_hook_payload_with_data_dir(&session, Some(&dir)), "{}");
        assert_eq!(process_hook_payload_with_data_dir(&pre, Some(&dir)), "{}");
        assert_eq!(process_hook_payload_with_data_dir(&post, Some(&dir)), "{}");
        assert_eq!(process_hook_payload_with_data_dir(&ignored, Some(&dir)), "{}");

        let events_path = dir.join("native").join("conv-native-1.events.jsonl");
        let lines: Vec<String> = fs::read_to_string(&events_path)
            .unwrap()
            .lines()
            .map(ToString::to_string)
            .collect();
        assert_eq!(lines.len(), 3);

        let ev0: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(ev0["event"], "session_start");
        let ev1: Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(ev1["event"], "pre_tool_use");
        assert_eq!(ev1["toolName"], "invoke_subagent");
        assert_eq!(ev1["args"]["Role"], "Codebase Researcher");
        assert!(ev1["args"]["Prompt"].as_str().unwrap().chars().count() <= MAX_TEXT_FIELD_CHARS + 3);
        let ev2: Value = serde_json::from_str(&lines[2]).unwrap();
        assert_eq!(ev2["event"], "post_tool_use");
        assert_eq!(ev2["error"], "quota exceeded");

        assert!(dir.join("native").join("conv-native-1.hint.json").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
