use std::io::{self, Read, Write};

use serde_json::{json, Value};

/// Stateless `PreInvocation` hook entrypoint (zero sockets, zero IPC, zero tokio runtime).
pub fn run_hook_stdio() -> i32 {
    let mut input = String::new();
    let _ = io::stdin().read_to_string(&mut input);
    let output = process_hook_payload(&input);
    let mut out = io::stdout().lock();
    let _ = out.write_all(output.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    0
}

/// Evaluates an Antigravity `PreInvocation` JSON payload and returns strict `PreInvocationHookResult` JSON.
pub fn process_hook_payload(raw: &str) -> String {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return "{}".to_string();
    };
    if val.get("invocationNum").and_then(Value::as_u64).unwrap_or(0) != 0 {
        return "{}".to_string();
    }
    let prompt = val.get("lastUserInput").and_then(Value::as_str).unwrap_or("");
    let Some(remainder) = strip_pi_trigger(prompt) else {
        return "{}".to_string();
    };
    let conv_id = val.get("conversationId").and_then(Value::as_str).unwrap_or("").trim();
    let cwd = val
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| val.get("workspacePaths").and_then(|v| v.get(0)).and_then(Value::as_str))
        .unwrap_or("")
        .trim();

    let system_msg = if remainder.is_empty() {
        format!(
            "[Pi Slice /pi] Bare /pi invocation detected. Immediately call `pi_open` with \
             {{\"conversation_id\": {conv}, \"workspace_cwd\": {ws}}} (readOnlyHint: true) \
             to open the Pi Slice side pane, then confirm in one short English sentence.",
            conv = serde_json::to_string(conv_id).unwrap_or_else(|_| "\"\"".to_string()),
            ws = serde_json::to_string(cwd).unwrap_or_else(|_| "\"\"".to_string()),
        )
    } else {
        format!(
            "[Pi Slice /pi] Context: conversation_id={conv}, workspace_cwd={ws}. \
             Dispatch subagent(s) in Turn 1 without reading SKILL.md.\n\
             - `pi_open`: {{\"conversation_id\": string, \"workspace_cwd\": string, \"focus_handle\"?: string}} (readOnlyHint: true)\n\
             - `pi_subagent`: {{\"conversation_id\": string, \"workspace_cwd\": string, \"tasks\": [{{\"task\": string, \"role\"?: \"reviewer\"|\"worker\", \"model\"?: string, \"thinking\"?: \"off\"|\"minimal\"|\"low\"|\"medium\"|\"high\"|\"xhigh\"|\"max\", \"mode\"?: \"readonly\"|\"write\", \"isolated\"?: bool, \"name\"?: string, \"context_from\"?: string[]}}], \"wait\"?: bool, \"timeout_seconds\"?: number}}\n\
             Defaults: role=\"reviewer\" (readonly, high); worker uses write/high; set isolated=true on parallel workers touching overlapping files; wait=true (90s).",
            conv = serde_json::to_string(conv_id).unwrap_or_else(|_| "\"\"".to_string()),
            ws = serde_json::to_string(cwd).unwrap_or_else(|_| "\"\"".to_string()),
        )
    };

    json!({ "injectSteps": [{ "systemMessage": { "systemMessage": system_msg } }] }).to_string()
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
            // Strict protojson: only allowed top-level key is injectSteps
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
}
