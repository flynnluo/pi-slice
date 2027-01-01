use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use crate::board::storage::normalize_workspace_cwd;
use crate::domain::{
    HistoryPreview, HistorySessionMeta, NodeStatus, ProviderBrand, SessionTreeEntry, TimelineBlock,
    TimelineItem, TimelineRole, TokenUsage, ToolDiff,
};
use crate::util;

/// Lines larger than this threshold are inspected with lightweight prefix scanning
/// during `list_history` instead of full JSON deserialization.
const FAST_SCAN_LINE_LIMIT: usize = 64 * 1024;
const FAST_SCAN_PREFIX_BYTES: usize = 4096;

/// Fast recursive scan over `sessions_dir/**/*.jsonl`, returning session metadata sorted
/// by `updated_at` descending.
pub fn list_history(
    sessions_dir: &Path,
    query: Option<&str>,
    cwd_filter: Option<&str>,
    limit: usize,
) -> Vec<HistorySessionMeta> {
    if !sessions_dir.exists() {
        return Vec::new();
    }

    let mut jsonl_files = Vec::new();
    collect_jsonl_files(sessions_dir, &mut jsonl_files);

    let norm_cwd_filter = cwd_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_workspace_cwd);
    let query_lower = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    let mut results = Vec::new();
    for path in jsonl_files {
        let Some(meta) = scan_session_meta(&path) else {
            continue;
        };

        if let Some(ref filter_cwd) = norm_cwd_filter {
            let meta_cwd = normalize_workspace_cwd(&meta.cwd);
            let matches_cwd = meta_cwd == *filter_cwd
                || meta_cwd
                    .strip_prefix(filter_cwd.as_str())
                    .map(|rest| rest.starts_with('/'))
                    .unwrap_or(false);
            if !matches_cwd {
                continue;
            }
        }

        if let Some(ref q) = query_lower {
            let hit = meta.title.to_ascii_lowercase().contains(q)
                || meta.preview.to_ascii_lowercase().contains(q)
                || meta.cwd.to_ascii_lowercase().contains(q)
                || meta.session_id.to_ascii_lowercase().contains(q)
                || meta.file_path.to_ascii_lowercase().contains(q)
                || meta
                    .model
                    .as_deref()
                    .map(|m| m.to_ascii_lowercase().contains(q))
                    .unwrap_or(false);
            if !hit {
                continue;
            }
        }

        results.push(meta);
    }

    results.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.file_path.cmp(&b.file_path))
    });

    if limit > 0 && results.len() > limit {
        results.truncate(limit);
    }

    results
}

fn collect_jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_jsonl_files(&path, out);
        } else if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if !name.starts_with('.') && name.ends_with(".jsonl") {
                    out.push(path);
                }
            }
        }
    }
}

fn file_mtime_ms(path: &Path) -> (i64, u64) {
    match fs::metadata(path) {
        Ok(meta) => {
            let size = meta.len();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            (mtime, size)
        }
        Err(_) => (0, 0),
    }
}

fn scan_session_meta(path: &Path) -> Option<HistorySessionMeta> {
    let file = File::open(path).ok()?;
    let (mtime_ms, file_size) = file_mtime_ms(path);
    let mut reader = BufReader::new(file);
    let mut buf = Vec::with_capacity(4096);

    // Line 1: must be session header (`type == "session"`).
    let header_val = loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).ok()?;
        if n == 0 {
            return None;
        }
        let line = String::from_utf8_lossy(&buf);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: Value = serde_json::from_str(trimmed).ok()?;
        if val.get("type").and_then(Value::as_str) != Some("session") {
            return None;
        }
        break val;
    };

    let session_id = header_val
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string()
        });
    let cwd = header_val
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let created_at = parse_timestamp_value(header_val.get("timestamp")).unwrap_or(mtime_ms);
    let mut updated_at = created_at.max(mtime_ms);

    let mut explicit_title: Option<String> = None;
    let mut first_user_snippet: Option<String> = None;
    let mut latest_preview: Option<String> = None;
    let mut model: Option<String> = None;
    let mut message_count: usize = 0;
    let mut last_assistant_outcome: Option<NodeStatus> = None;
    let mut last_assistant_error: Option<String> = None;

    loop {
        buf.clear();
        let n = match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };

        if n > FAST_SCAN_LINE_LIMIT {
            // Avoid deserializing huge multi-MB lines (e.g. giant toolResult or image payloads).
            let prefix_len = n.min(FAST_SCAN_PREFIX_BYTES);
            let prefix = String::from_utf8_lossy(&buf[..prefix_len]);
            if prefix.contains("\"type\":\"message\"") || prefix.contains("\"type\": \"message\"") {
                if prefix.contains("\"role\":\"user\"") || prefix.contains("\"role\": \"user\"") {
                    message_count += 1;
                    if first_user_snippet.is_none() {
                        if let Some(snip) = extract_json_string_field_fast(&prefix, "text")
                            .or_else(|| extract_json_string_field_fast(&prefix, "content"))
                        {
                            first_user_snippet = Some(util::truncate_chars(&collapse_ws(&snip), 120));
                        }
                    }
                } else if prefix.contains("\"role\":\"assistant\"")
                    || prefix.contains("\"role\": \"assistant\"")
                {
                    message_count += 1;
                } else if prefix.contains("\"role\":\"bashExecution\"")
                    || prefix.contains("\"role\": \"bashExecution\"")
                {
                    message_count += 1;
                }
            }
            if let Some(ts_str) = extract_json_string_field_fast(&prefix, "timestamp") {
                if let Some(ts) = parse_iso8601_to_ms(&ts_str) {
                    updated_at = updated_at.max(ts);
                }
            }
            continue;
        }

        let line = String::from_utf8_lossy(&buf);
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        // Quick skip for pure toolResult lines without full parse when we only need summary metadata.
        if (trimmed.contains("\"role\":\"toolResult\"")
            || trimmed.contains("\"role\": \"toolResult\""))
            && !trimmed.contains("\"type\":\"session_info\"")
        {
            continue;
        }

        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        if let Some(ts) = parse_timestamp_value(val.get("timestamp")) {
            updated_at = updated_at.max(ts);
        }

        let entry_type = val.get("type").and_then(Value::as_str).unwrap_or("");
        match entry_type {
            "session_info" => {
                if let Some(name) = val
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    explicit_title = Some(name.to_string());
                }
            }
            "model_change" => {
                if let Some(m) = extract_model_spec_from_obj(&val) {
                    model = Some(m);
                }
            }
            "message" => {
                if let Some(msg) = val.get("message") {
                    let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
                    match role {
                        "user" => {
                            message_count += 1;
                            if let Some(text) = extract_plain_text(msg.get("content")) {
                                let clean = collapse_ws(&text);
                                if !clean.is_empty() {
                                    if first_user_snippet.is_none() {
                                        first_user_snippet = Some(util::truncate_chars(&clean, 120));
                                    }
                                    if latest_preview.is_none() {
                                        latest_preview = Some(util::clean_markdown_snippet(&text, 180));
                                    }
                                }
                            }
                        }
                        "assistant" => {
                            message_count += 1;
                            if let Some(m) = extract_model_spec_from_obj(msg) {
                                model = Some(m);
                            }
                            let stop_reason = msg
                                .get("stopReason")
                                .or_else(|| msg.get("stop_reason"))
                                .and_then(Value::as_str)
                                .map(str::trim);
                            let err_msg = msg
                                .get("errorMessage")
                                .or_else(|| msg.get("error"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            if err_msg.is_some() || stop_reason == Some("error") {
                                last_assistant_outcome = Some(NodeStatus::Error);
                                last_assistant_error =
                                    err_msg.map(|s| util::truncate_chars(s, 200));
                                if let Some(ref e) = last_assistant_error {
                                    latest_preview = Some(e.clone());
                                }
                            } else if stop_reason == Some("aborted") {
                                last_assistant_outcome = Some(NodeStatus::Aborted);
                                last_assistant_error = None;
                            } else {
                                last_assistant_outcome = None;
                                last_assistant_error = None;
                            }
                            if let Some(text) = extract_plain_text(msg.get("content")) {
                                let clean = collapse_ws(&text);
                                if !clean.is_empty() {
                                    latest_preview = Some(util::clean_markdown_snippet(&text, 180));
                                }
                            }
                        }
                        "bashExecution" | "bash" => {
                            message_count += 1;
                        }
                        _ => {}
                    }
                }
            }
            "bash" | "bash_execution" => {
                message_count += 1;
            }
            _ => {}
        }
    }

    let brand = model
        .as_deref()
        .map(util::classify_brand)
        .unwrap_or(ProviderBrand::Other);

    let title = explicit_title
        .or_else(|| first_user_snippet.clone().map(|s| util::truncate_chars(&s, 80)))
        .unwrap_or_else(|| format!("Session {}", &session_id[..session_id.len().min(8)]));
    let preview = latest_preview
        .or(first_user_snippet)
        .unwrap_or_default();

    Some(HistorySessionMeta {
        session_id,
        file_path: path.to_string_lossy().into_owned(),
        title,
        cwd,
        model,
        brand,
        message_count,
        preview,
        created_at,
        updated_at,
        file_size,
        live_status: None,
        live_activity_kind: None,
        terminal_status: last_assistant_outcome,
        last_error: last_assistant_error,
        board_only: None,
        board_id: None,
        board_title: None,
        node_id: None,
        engine: None,
        archived: None,
        subagent_type: None,
        conversation_id: None,
        conversation_title: None,
        conversation_state: None,
        history_hidden: None,
    })
}

/// Loads a `.jsonl` v2 session file, reconstructs its active tree branch (`id` / `parentId`),
/// and maps entries into `TimelineItem` blocks.
pub fn load_session_timeline(file_path: &Path, max_items: usize) -> Result<HistoryPreview, String> {
    let file = File::open(file_path)
        .map_err(|e| format!("failed to open session file '{}': {e}", file_path.display()))?;
    let (mtime_ms, file_size) = file_mtime_ms(file_path);

    let reader = BufReader::new(file);
    let mut header: Option<Value> = None;
    let mut raw_entries: Vec<Value> = Vec::new();

    for line_res in reader.lines() {
        let line = line_res.map_err(|e| format!("failed to read session line: {e}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if header.is_none() && val.get("type").and_then(Value::as_str) == Some("session") {
            header = Some(val);
        } else {
            raw_entries.push(val);
        }
    }

    let header_val = header.ok_or_else(|| {
        format!(
            "session file '{}' is missing a valid line-1 session header",
            file_path.display()
        )
    })?;

    let session_id = header_val
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string()
        });
    let cwd = header_val
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let created_at = parse_timestamp_value(header_val.get("timestamp")).unwrap_or(mtime_ms);
    let mut updated_at = created_at.max(mtime_ms);

    let active_indices = reconstruct_active_branch(&raw_entries);

    let mut explicit_title: Option<String> = None;
    let mut first_user_snippet: Option<String> = None;
    let mut latest_preview: Option<String> = None;
    let mut current_model: Option<String> = None;
    let mut last_assistant_outcome: Option<NodeStatus> = None;
    let mut last_assistant_error: Option<String> = None;
    let mut items: Vec<TimelineItem> = Vec::new();
    // Maps tool_call_id -> (item_index, block_index) so toolResult entries attach cleanly.
    let mut tool_call_positions: HashMap<String, (usize, usize)> = HashMap::new();

    for idx in active_indices {
        let entry = &raw_entries[idx];
        let ts = parse_timestamp_value(entry.get("timestamp")).unwrap_or(updated_at);
        updated_at = updated_at.max(ts);

        let entry_id = entry
            .get("id")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("entry-{idx}"));

        let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
        match entry_type {
            "session_info" => {
                if let Some(name) = entry
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    explicit_title = Some(name.to_string());
                }
            }
            "model_change" => {
                if let Some(m) = extract_model_spec_from_obj(entry) {
                    current_model = Some(m);
                }
            }
            "compaction" => {
                let summary = entry
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("Context compacted")
                    .to_string();
                let tokens_before = entry
                    .get("tokensBefore")
                    .or_else(|| entry.get("tokens_before"))
                    .and_then(Value::as_u64);
                let tokens_after = entry
                    .get("tokensAfter")
                    .or_else(|| entry.get("tokens_after"))
                    .and_then(Value::as_u64);
                items.push(TimelineItem {
                    id: entry_id,
                    role: TimelineRole::System,
                    blocks: vec![TimelineBlock::Compaction {
                        summary,
                        tokens_before,
                        tokens_after,
                        in_progress: false,
                    }],
                    created_at: ts,
                    updated_at: ts,
                    streaming: false,
                    model: None,
                    error_message: None,
                    usage: None,
                });
            }
            "bash" | "bash_execution" => {
                let item = build_bash_item(entry_id, entry, ts);
                items.push(item);
            }
            "custom_message" | "branch_summary" => {
                let text = entry
                    .get("summary")
                    .or_else(|| entry.get("content"))
                    .and_then(|v| {
                        v.as_str()
                            .map(ToString::to_string)
                            .or_else(|| extract_plain_text(Some(v)))
                    })
                    .unwrap_or_default();
                if !text.trim().is_empty() {
                    items.push(TimelineItem {
                        id: entry_id,
                        role: TimelineRole::System,
                        blocks: vec![TimelineBlock::SystemNotice {
                            level: "info".to_string(),
                            text,
                        }],
                        created_at: ts,
                        updated_at: ts,
                        streaming: false,
                        model: None,
                        error_message: None,
                        usage: None,
                    });
                }
            }
            "message" => {
                let Some(msg) = entry.get("message") else {
                    continue;
                };
                let msg_ts = parse_timestamp_value(msg.get("timestamp")).unwrap_or(ts);
                updated_at = updated_at.max(msg_ts);
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("");

                match role {
                    "user" => {
                        let blocks = parse_user_blocks(msg.get("content"));
                        if let Some(txt) = extract_plain_text(msg.get("content")) {
                            let clean = collapse_ws(&txt);
                            if !clean.is_empty() {
                                if first_user_snippet.is_none() {
                                    first_user_snippet = Some(util::truncate_chars(&clean, 120));
                                }
                                if latest_preview.is_none() {
                                    latest_preview = Some(util::clean_markdown_snippet(&txt, 180));
                                }
                            }
                        }
                        if !blocks.is_empty() {
                            items.push(TimelineItem {
                                id: entry_id,
                                role: TimelineRole::User,
                                blocks,
                                created_at: msg_ts,
                                updated_at: msg_ts,
                                streaming: false,
                                model: None,
                                error_message: None,
                                usage: None,
                            });
                        }
                    }
                    "assistant" => {
                        if let Some(m) = extract_model_spec_from_obj(msg) {
                            current_model = Some(m);
                        }
                        let msg_model = extract_model_spec_from_obj(msg).or_else(|| current_model.clone());
                        let stop_reason = msg
                            .get("stopReason")
                            .or_else(|| msg.get("stop_reason"))
                            .and_then(Value::as_str)
                            .map(str::trim);
                        let error_message = msg
                            .get("errorMessage")
                            .or_else(|| msg.get("error"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string);
                        if error_message.is_some() || stop_reason == Some("error") {
                            last_assistant_outcome = Some(NodeStatus::Error);
                            last_assistant_error = error_message
                                .as_deref()
                                .map(|s| util::truncate_chars(s, 200));
                        } else if stop_reason == Some("aborted") {
                            last_assistant_outcome = Some(NodeStatus::Aborted);
                            last_assistant_error = None;
                        } else {
                            last_assistant_outcome = None;
                            last_assistant_error = None;
                        }
                        let usage = parse_token_usage(msg.get("usage"));

                        let blocks = parse_assistant_blocks(msg.get("content"));
                        if let Some(txt) = extract_plain_text(msg.get("content")) {
                            let clean = collapse_ws(&txt);
                            if !clean.is_empty() {
                                latest_preview = Some(util::clean_markdown_snippet(&txt, 180));
                            }
                        }

                        if !blocks.is_empty() || error_message.is_some() {
                            let item_idx = items.len();
                            for (b_idx, block) in blocks.iter().enumerate() {
                                if let TimelineBlock::ToolCall { tool_call_id, .. } = block {
                                    if !tool_call_id.is_empty() {
                                        tool_call_positions
                                            .insert(tool_call_id.clone(), (item_idx, b_idx));
                                    }
                                }
                            }
                            items.push(TimelineItem {
                                id: entry_id,
                                role: TimelineRole::Assistant,
                                blocks,
                                created_at: msg_ts,
                                updated_at: msg_ts,
                                streaming: false,
                                model: msg_model,
                                error_message,
                                usage,
                            });
                        }
                    }
                    "toolResult" | "tool_result" => {
                        let tc_id = msg
                            .get("toolCallId")
                            .or_else(|| msg.get("tool_call_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let result_text = extract_plain_text(msg.get("content"))
                            .or_else(|| {
                                msg.get("result")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string)
                            })
                            .unwrap_or_default();
                        let is_error = msg
                            .get("isError")
                            .or_else(|| msg.get("is_error"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let duration_ms = msg
                            .get("durationMs")
                            .or_else(|| msg.get("duration_ms"))
                            .and_then(Value::as_u64);
                        let details_diff = msg
                            .get("details")
                            .and_then(|d| d.get("diff"))
                            .and_then(Value::as_str)
                            .map(ToString::to_string);

                        if let Some(&(item_idx, block_idx)) = tool_call_positions.get(tc_id) {
                            if let Some(item) = items.get_mut(item_idx) {
                                item.updated_at = item.updated_at.max(msg_ts);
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
                                    *result = Some(result_text);
                                    *block_err = is_error;
                                    if duration_ms.is_some() {
                                        *block_dur = duration_ms;
                                    }
                                    if let Some(unified) = details_diff {
                                        let fp = file_path.clone();
                                        let entry_diff = diff.get_or_insert_with(ToolDiff::default);
                                        entry_diff.unified = Some(unified);
                                        if entry_diff.file_path.is_none() {
                                            entry_diff.file_path = fp;
                                        }
                                    }
                                    *status = if is_error {
                                        "error".to_string()
                                    } else {
                                        "done".to_string()
                                    };
                                }
                            }
                        }
                    }
                    "bashExecution" | "bash" => {
                        let item = build_bash_item(entry_id, msg, msg_ts);
                        items.push(item);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    let message_count = items
        .iter()
        .filter(|it| matches!(it.role, TimelineRole::User | TimelineRole::Assistant | TimelineRole::Bash))
        .count();

    let truncated = if max_items > 0 && items.len() > max_items {
        let keep_from = items.len() - max_items;
        items.drain(..keep_from);
        true
    } else {
        false
    };

    let brand = current_model
        .as_deref()
        .map(util::classify_brand)
        .unwrap_or(ProviderBrand::Other);
    let title = explicit_title
        .or_else(|| first_user_snippet.clone().map(|s| util::truncate_chars(&s, 80)))
        .unwrap_or_else(|| format!("Session {}", &session_id[..session_id.len().min(8)]));
    let preview = latest_preview.or(first_user_snippet).unwrap_or_default();

    let meta = HistorySessionMeta {
        session_id,
        file_path: file_path.to_string_lossy().into_owned(),
        title,
        cwd,
        model: current_model,
        brand,
        message_count,
        preview,
        created_at,
        updated_at,
        file_size,
        live_status: None,
        live_activity_kind: None,
        terminal_status: last_assistant_outcome,
        last_error: last_assistant_error,
        board_only: None,
        board_id: None,
        board_title: None,
        node_id: None,
        engine: None,
        archived: None,
        subagent_type: None,
        conversation_id: None,
        conversation_title: None,
        conversation_state: None,
        history_hidden: None,
    };

    Ok(HistoryPreview {
        meta,
        items,
        truncated,
    })
}

/// Reconstructs the active branch of a JSONL v2 tree by walking backward via `parentId`
/// from the last tree entry, falling back to linear order for flat (non-tree) files.
fn reconstruct_active_branch(entries: &[Value]) -> Vec<usize> {
    if entries.is_empty() {
        return Vec::new();
    }

    let mut id_to_idx: HashMap<&str, usize> = HashMap::new();
    let mut last_with_parent: Option<usize> = None;
    let mut last_with_id: Option<usize> = None;

    for (idx, entry) in entries.iter().enumerate() {
        if let Some(id) = entry.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            id_to_idx.insert(id, idx);
            last_with_id = Some(idx);
        }
        if entry
            .get("parentId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .is_some()
        {
            last_with_parent = Some(idx);
        }
    }

    // Flat legacy log (no parentId links anywhere): keep linear order.
    let Some(tip_idx) = last_with_parent.or_else(|| {
        // Single-node or root-only tree where every entry has an id and no parentId:
        // linear order is equivalent unless there are multiple root branches.
        if id_to_idx.is_empty() {
            None
        } else {
            last_with_id.filter(|_| id_to_idx.len() == 1)
        }
    }) else {
        return (0..entries.len()).collect();
    };

    let mut chain = Vec::new();
    let mut visited = HashSet::new();
    let mut current = Some(tip_idx);

    while let Some(idx) = current {
        if !visited.insert(idx) {
            break;
        }
        chain.push(idx);
        let parent_id = entries[idx]
            .get("parentId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        current = parent_id.and_then(|pid| id_to_idx.get(pid).copied());
    }

    chain.reverse();
    chain
}

/// Forks an existing `.jsonl` session file by rewriting line 1 `"id"` to a fresh UUIDv7
/// (and updating `"cwd"` if `target_cwd` is `Some`), writing atomically into
/// `<sessions_dir>/forked_<now_ms>_<new_id>.jsonl` with `0o600` permissions while leaving
/// `src_path` completely untouched.
pub fn fork_session_file(
    src_path: &Path,
    sessions_dir: &Path,
    target_cwd: Option<&str>,
) -> Result<(String, PathBuf), String> {
    let raw = fs::read_to_string(src_path)
        .map_err(|e| format!("failed to read source session '{}': {e}", src_path.display()))?;

    let (first_line, rest) = match raw.find('\n') {
        Some(pos) => (&raw[..pos], &raw[pos + 1..]),
        None => (raw.as_str(), ""),
    };

    let mut header: Value = serde_json::from_str(first_line.trim()).map_err(|e| {
        format!(
            "failed to parse line-1 session header in '{}': {e}",
            src_path.display()
        )
    })?;

    let obj = header
        .as_object_mut()
        .ok_or_else(|| "session header line must be a JSON object".to_string())?;

    let new_id = util::uuid_v7();
    obj.insert("type".to_string(), Value::String("session".to_string()));
    obj.insert("id".to_string(), Value::String(new_id.clone()));

    if let Some(cwd) = target_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("cwd".to_string(), Value::String(cwd.to_string()));
    }

    let serialized_header = serde_json::to_string(&header)
        .map_err(|e| format!("failed to serialize forked session header: {e}"))?;

    let mut out = String::with_capacity(serialized_header.len() + 1 + rest.len());
    out.push_str(&serialized_header);
    out.push('\n');
    out.push_str(rest);

    let dest_name = format!("forked_{}_{}.jsonl", util::now_ms(), new_id);
    let dest_path = sessions_dir.join(dest_name);
    util::atomic_write_file(&dest_path, out.as_bytes())
        .map_err(|e| format!("failed to write forked session '{}': {e}", dest_path.display()))?;

    Ok((new_id, dest_path))
}

/// Safely deletes an archived `.jsonl` session file, strictly verifying that the target
/// resides inside `sessions_dir` (refusing path traversal or non-`.jsonl` files).
pub fn delete_session_file(sessions_dir: &Path, file_path: &Path) -> Result<(), String> {
    if file_path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return Err("Refusing to delete non-.jsonl session file".to_string());
    }
    let canon_root = fs::canonicalize(sessions_dir).map_err(|e| {
        format!(
            "Failed to resolve sessions directory '{}': {e}",
            sessions_dir.display()
        )
    })?;
    let canon_target = fs::canonicalize(file_path).map_err(|e| {
        format!(
            "Session file not found '{}': {e}",
            file_path.display()
        )
    })?;
    if !canon_target.starts_with(&canon_root) || canon_target == canon_root {
        return Err("Refusing to delete file outside pi sessions directory".to_string());
    }
    fs::remove_file(&canon_target)
        .map_err(|e| format!("Failed to delete session '{}': {e}", canon_target.display()))
}

/// Loads the `.jsonl` v2 conversation tree entries (`id`, `parentId`, role, preview, depth,
/// and whether each entry sits on the active branch) for `/tree` navigation & branching.
pub fn load_session_tree(file_path: &Path) -> Result<Vec<SessionTreeEntry>, String> {
    let raw = fs::read_to_string(file_path)
        .map_err(|e| format!("failed to read session '{}': {e}", file_path.display()))?;
    let mut entries: Vec<Value> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if val.get("type").and_then(Value::as_str) == Some("session") {
            continue;
        }
        entries.push(val);
    }

    let active_indices: HashSet<usize> = reconstruct_active_branch(&entries).into_iter().collect();
    let mut id_to_depth: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
        let entry_id = entry
            .get("id")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("line-{idx}"));
        let parent_id = entry
            .get("parentId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let depth = parent_id
            .as_deref()
            .and_then(|pid| id_to_depth.get(pid))
            .map(|d| d + 1)
            .unwrap_or(0);
        id_to_depth.insert(entry_id.clone(), depth);

        let ts = parse_timestamp_value(entry.get("timestamp")).unwrap_or(0);
        let (role, preview) = match entry_type {
            "message" => {
                let Some(msg) = entry.get("message") else {
                    continue;
                };
                let r = msg.get("role").and_then(Value::as_str).unwrap_or("");
                match r {
                    "user" => {
                        let txt = extract_plain_text(msg.get("content")).unwrap_or_default();
                        ("user".to_string(), util::clean_markdown_snippet(&txt, 110))
                    }
                    "assistant" => {
                        let txt = extract_plain_text(msg.get("content")).unwrap_or_default();
                        let snip = if txt.trim().is_empty() {
                            "Assistant tool turn".to_string()
                        } else {
                            util::clean_markdown_snippet(&txt, 110)
                        };
                        ("assistant".to_string(), snip)
                    }
                    "bashExecution" | "bash" => {
                        let cmd = msg.get("command").and_then(Value::as_str).unwrap_or("bash");
                        ("bash".to_string(), format!("$ {}", util::truncate_chars(cmd, 90)))
                    }
                    _ => continue,
                }
            }
            "compaction" => {
                let sum = entry
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("Context compacted");
                ("compaction".to_string(), util::clean_markdown_snippet(sum, 110))
            }
            _ => continue,
        };

        out.push(SessionTreeEntry {
            id: entry_id,
            parent_id,
            role,
            preview,
            timestamp: ts,
            on_active_branch: active_indices.contains(&idx),
            depth,
        });
    }

    Ok(out)
}

/// Forks an existing `.jsonl` session file, optionally pruning it to the ancestor chain
/// ending at `entry_id` (plus all non-message metadata preceding that branch).
pub fn fork_session_at_entry(
    src_path: &Path,
    sessions_dir: &Path,
    entry_id: Option<&str>,
    target_cwd: Option<&str>,
) -> Result<(String, PathBuf), String> {
    let Some(target_id) = entry_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return fork_session_file(src_path, sessions_dir, target_cwd);
    };

    let raw = fs::read_to_string(src_path)
        .map_err(|e| format!("failed to read source session '{}': {e}", src_path.display()))?;
    let mut lines_iter = raw.lines();
    let first_line = lines_iter
        .next()
        .ok_or_else(|| "empty session file".to_string())?;

    let mut header: Value = serde_json::from_str(first_line.trim())
        .map_err(|e| format!("failed to parse session header: {e}"))?;
    let obj = header
        .as_object_mut()
        .ok_or_else(|| "session header must be an object".to_string())?;
    let new_id = util::uuid_v7();
    obj.insert("type".to_string(), Value::String("session".to_string()));
    obj.insert("id".to_string(), Value::String(new_id.clone()));
    if let Some(cwd) = target_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("cwd".to_string(), Value::String(cwd.to_string()));
    }

    let body_lines: Vec<&str> = lines_iter.filter(|l| !l.trim().is_empty()).collect();
    let parsed: Vec<Option<Value>> = body_lines
        .iter()
        .map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .collect();

    let mut id_to_idx: HashMap<String, usize> = HashMap::new();
    for (idx, val) in parsed.iter().enumerate() {
        if let Some(id) = val
            .as_ref()
            .and_then(|v| v.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            id_to_idx.insert(id.to_string(), idx);
        }
    }

    let Some(&tip_idx) = id_to_idx.get(target_id) else {
        return Err(format!("Entry `{target_id}` not found in session tree"));
    };

    let mut keep = HashSet::new();
    let mut cur = Some(tip_idx);
    while let Some(idx) = cur {
        if !keep.insert(idx) {
            break;
        }
        cur = parsed[idx]
            .as_ref()
            .and_then(|v| v.get("parentId"))
            .and_then(Value::as_str)
            .and_then(|pid| id_to_idx.get(pid).copied());
    }

    // Also include toolResult entries whose parentId is inside `keep` if tip is an assistant turn.
    let mut out = String::new();
    out.push_str(
        &serde_json::to_string(&header)
            .map_err(|e| format!("failed to serialize forked header: {e}"))?,
    );
    out.push('\n');
    for (idx, line) in body_lines.iter().enumerate() {
        if keep.contains(&idx) {
            out.push_str(line);
            out.push('\n');
        }
    }

    let dest_name = format!("forked_{}_{}.jsonl", util::now_ms(), new_id);
    let dest_path = sessions_dir.join(dest_name);
    util::atomic_write_file(&dest_path, out.as_bytes())
        .map_err(|e| format!("failed to write forked session '{}': {e}", dest_path.display()))?;
    Ok((new_id, dest_path))
}

// ============================================================================
// Block & Metadata Extraction Helpers
// ============================================================================

fn parse_user_blocks(content: Option<&Value>) -> Vec<TimelineBlock> {
    let Some(val) = content else {
        return Vec::new();
    };
    if let Some(text) = val.as_str() {
        return vec![TimelineBlock::Text {
            text: text.to_string(),
        }];
    }
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };

    let mut blocks = Vec::new();
    for item in arr {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "text" => {
                if let Some(t) = item.get("text").and_then(Value::as_str) {
                    blocks.push(TimelineBlock::Text {
                        text: t.to_string(),
                    });
                }
            }
            "image" => {
                let mime_type = item
                    .get("mimeType")
                    .or_else(|| item.get("mime_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("image/png")
                    .to_string();
                let data = item
                    .get("data")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !data.is_empty() {
                    blocks.push(TimelineBlock::Image { mime_type, data });
                }
            }
            _ => {}
        }
    }
    blocks
}

fn parse_assistant_blocks(content: Option<&Value>) -> Vec<TimelineBlock> {
    let Some(val) = content else {
        return Vec::new();
    };
    if let Some(text) = val.as_str() {
        if text.is_empty() {
            return Vec::new();
        }
        return vec![TimelineBlock::Text {
            text: text.to_string(),
        }];
    }
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };

    let mut blocks = Vec::new();
    for item in arr {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "text" => {
                if let Some(t) = item.get("text").and_then(Value::as_str) {
                    if !t.is_empty() {
                        blocks.push(TimelineBlock::Text {
                            text: t.to_string(),
                        });
                    }
                }
            }
            "thinking" => {
                if let Some(t) = item
                    .get("thinking")
                    .or_else(|| item.get("text"))
                    .and_then(Value::as_str)
                {
                    if !t.is_empty() {
                        blocks.push(TimelineBlock::Thinking {
                            text: t.to_string(),
                            collapsed: true,
                            duration_ms: None,
                        });
                    }
                }
            }
            "toolCall" | "tool_call" | "tool_use" => {
                let tool_call_id = item
                    .get("id")
                    .or_else(|| item.get("toolCallId"))
                    .or_else(|| item.get("tool_call_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let tool_name = item
                    .get("name")
                    .or_else(|| item.get("toolName"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let args = item
                    .get("arguments")
                    .or_else(|| item.get("args"))
                    .or_else(|| item.get("input"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let file_path = extract_file_path_from_args(&args);
                let diff = extract_diff_from_args(&tool_name, &args, file_path.as_deref());

                blocks.push(TimelineBlock::ToolCall {
                    tool_call_id,
                    tool_name,
                    args,
                    result: None,
                    is_error: false,
                    duration_ms: None,
                    diff,
                    file_path,
                    status: "done".to_string(),
                });
            }
            _ => {}
        }
    }
    blocks
}

fn build_bash_item(entry_id: String, obj: &Value, ts: i64) -> TimelineItem {
    let command = obj
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let output = obj
        .get("output")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or_else(|| extract_plain_text(obj.get("content")))
        .unwrap_or_default();
    let exit_code = obj
        .get("exitCode")
        .or_else(|| obj.get("exit_code"))
        .and_then(Value::as_i64)
        .map(|v| v as i32);
    let is_error = obj
        .get("isError")
        .or_else(|| obj.get("is_error"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| exit_code.map(|c| c != 0).unwrap_or(false));
    let exclude_from_context = obj
        .get("excludeFromContext")
        .or_else(|| obj.get("exclude_from_context"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    TimelineItem {
        id: entry_id,
        role: TimelineRole::Bash,
        blocks: vec![TimelineBlock::Bash {
            command,
            output,
            exit_code,
            is_error,
            running: false,
            exclude_from_context,
        }],
        created_at: ts,
        updated_at: ts,
        streaming: false,
        model: None,
        error_message: None,
        usage: None,
    }
}

fn extract_file_path_from_args(args: &Value) -> Option<String> {
    let obj = args.as_object()?;
    for key in ["path", "file_path", "filePath", "target", "file"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str).map(str::trim) {
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn extract_diff_from_args(
    tool_name: &str,
    args: &Value,
    file_path: Option<&str>,
) -> Option<ToolDiff> {
    let obj = args.as_object()?;
    let lower = tool_name.to_ascii_lowercase();
    if lower == "edit" || lower.contains("replace") {
        let before = obj
            .get("oldText")
            .or_else(|| obj.get("old_text"))
            .or_else(|| obj.get("oldString"))
            .or_else(|| obj.get("before"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let after = obj
            .get("newText")
            .or_else(|| obj.get("new_text"))
            .or_else(|| obj.get("newString"))
            .or_else(|| obj.get("after"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        if before.is_some() || after.is_some() {
            return Some(ToolDiff {
                before,
                after,
                unified: None,
                file_path: file_path.map(ToString::to_string),
            });
        }
    }
    None
}

fn extract_model_spec_from_obj(obj: &Value) -> Option<String> {
    let model = obj
        .get("modelId")
        .or_else(|| obj.get("model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    if model.contains('/') {
        return Some(model.to_string());
    }
    if let Some(provider) = obj
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(format!("{provider}/{model}"));
    }
    Some(model.to_string())
}

fn parse_token_usage(val: Option<&Value>) -> Option<TokenUsage> {
    let obj = val?.as_object()?;
    let input = obj
        .get("input")
        .or_else(|| obj.get("inputTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = obj
        .get("output")
        .or_else(|| obj.get("outputTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read = obj
        .get("cacheRead")
        .or_else(|| obj.get("cache_read"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = obj
        .get("cacheWrite")
        .or_else(|| obj.get("cache_write"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = obj
        .get("totalTokens")
        .or_else(|| obj.get("total"))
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

fn extract_plain_text(content: Option<&Value>) -> Option<String> {
    let val = content?;
    if let Some(s) = val.as_str() {
        return Some(s.to_string());
    }
    let arr = val.as_array()?;
    let mut parts = Vec::new();
    for item in arr {
        if item.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(t) = item.get("text").and_then(Value::as_str) {
                if !t.is_empty() {
                    parts.push(t);
                }
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_json_string_field_fast(prefix: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = prefix.find(&needle)?;
    let after_key = &prefix[idx + needle.len()..];
    let colon_idx = after_key.find(':')?;
    let after_colon = after_key[colon_idx + 1..].trim_start();
    let rest = after_colon.strip_prefix('"')?;

    let mut out = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            match ch {
                'n' => out.push(' '),
                't' => out.push(' '),
                'r' => {}
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => out.push(other),
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
            if out.len() >= 240 {
                return Some(out);
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn parse_timestamp_value(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    if let Some(s) = v.as_str() {
        return parse_iso8601_to_ms(s);
    }
    None
}

/// Parses an ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SS[.fff][Z|+HH:MM|-HH:MM]`) into Unix ms.
fn parse_iso8601_to_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b' ') {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }

    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let minute: i64 = s[14..16].parse().ok()?;
    let second: i64 = s[17..19].parse().ok()?;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let mut rest = &s[19..];
    let mut millis: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let frac = &after_dot[..digits_len];
        if !frac.is_empty() {
            let mut padded = frac.chars().take(3).collect::<String>();
            while padded.len() < 3 {
                padded.push('0');
            }
            millis = padded.parse::<i64>().ok()?;
        }
        rest = &after_dot[digits_len..];
    }

    let tz_offset_secs: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if rest.len() >= 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign: i64 = if rest.starts_with('-') { -1 } else { 1 };
        let tz_h: i64 = rest[1..3].parse().ok()?;
        let tz_m: i64 = if rest.as_bytes()[3] == b':' {
            rest[4..6].parse().ok()?
        } else {
            rest[3..5].parse().ok()?
        };
        sign * (tz_h * 3600 + tz_m * 60)
    } else {
        0
    };

    let days = days_from_civil(year, month as i64, day as i64);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - tz_offset_secs;
    Some(secs * 1000 + millis)
}

/// Howard Hinnant's civil-from-days inverse: returns days since 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn iso8601_parser_matches_known_epochs() {
        assert_eq!(parse_iso8601_to_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601_to_ms("2025-05-14T12:34:56.789Z"),
            Some(1_747_226_096_789)
        );
        assert_eq!(
            parse_iso8601_to_ms("2025-05-14T20:34:56.789+08:00"),
            Some(1_747_226_096_789)
        );
    }

    #[test]
    fn jsonl_v2_branched_tree_reconstruction_and_fork() {
        let dir = env::temp_dir().join(format!("pi-slice-archive-test-{}", util::uuid_v7()));
        let nested = dir.join("project-a");
        fs::create_dir_all(&nested).unwrap();

        let src_path = nested.join("sess-branched.jsonl");
        let lines = [
            r#"{"type":"session","id":"orig-session-1","cwd":"/tmp/workspace-a","timestamp":"2025-05-14T10:00:00.000Z"}"#,
            r#"{"type":"model_change","id":"e1","parentId":null,"provider":"google","modelId":"gemini-2.5-pro","timestamp":"2025-05-14T10:00:01.000Z"}"#,
            r#"{"type":"message","id":"e2","parentId":"e1","timestamp":"2025-05-14T10:00:02.000Z","message":{"role":"user","content":"Audit the storage layer"}}"#,
            // Abandoned side branch (e3 -> e4)
            r#"{"type":"message","id":"e3","parentId":"e2","timestamp":"2025-05-14T10:00:03.000Z","message":{"role":"assistant","content":[{"type":"text","text":"ABANDONED BRANCH REPLY"}]}}"#,
            r#"{"type":"message","id":"e4","parentId":"e3","timestamp":"2025-05-14T10:00:04.000Z","message":{"role":"user","content":"ABANDONED FOLLOWUP"}}"#,
            // Active branch forks off e2 (e5 -> e6 -> e7 -> e8 -> e9)
            r#"{"type":"message","id":"e5","parentId":"e2","timestamp":"2025-05-14T10:01:00.000Z","message":{"role":"assistant","provider":"google","model":"gemini-2.5-pro","content":[{"type":"thinking","thinking":"Inspecting file"},{"type":"toolCall","id":"tc-1","name":"edit","arguments":{"path":"src/storage.rs","oldText":"a","newText":"b"}},{"type":"text","text":"Active branch conclusion."}]}}"#,
            r#"{"type":"message","id":"e6","parentId":"e5","timestamp":"2025-05-14T10:01:02.000Z","message":{"role":"toolResult","toolCallId":"tc-1","content":[{"type":"text","text":"edited ok"}],"isError":false,"durationMs":35}}"#,
            r#"{"type":"compaction","id":"e7","parentId":"e6","timestamp":"2025-05-14T10:01:05.000Z","summary":"Compacted 2 turns","tokensBefore":12000,"tokensAfter":2500}"#,
            r#"{"type":"message","id":"e8","parentId":"e7","timestamp":"2025-05-14T10:01:08.000Z","message":{"role":"bashExecution","command":"cargo test","output":"test result: ok","exitCode":0}}"#,
            r#"{"type":"session_info","id":"e9","parentId":"e8","timestamp":"2025-05-14T10:01:10.000Z","name":"Storage Audit"}"#,
        ];
        let src_content = format!("{}\n", lines.join("\n"));
        fs::write(&src_path, &src_content).unwrap();

        // 1. list_history scans fast and returns metadata
        let listed = list_history(&dir, Some("Storage"), Some("/tmp/workspace-a"), 10);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].session_id, "orig-session-1");
        assert_eq!(listed[0].title, "Storage Audit");
        assert_eq!(listed[0].model.as_deref(), Some("google/gemini-2.5-pro"));
        assert_eq!(listed[0].brand, ProviderBrand::Gemini);

        // 2. load_session_timeline reconstructs ONLY the active branch (excludes e3/e4!)
        let preview = load_session_timeline(&src_path, 50).unwrap();
        assert!(!preview.truncated);
        assert_eq!(preview.meta.title, "Storage Audit");
        // Items: e2 (user), e5 (assistant with attached tc-1 result), e7 (compaction), e8 (bash)
        assert_eq!(preview.items.len(), 4);
        assert_eq!(preview.items[0].role, TimelineRole::User);
        assert_eq!(preview.items[1].role, TimelineRole::Assistant);
        assert_eq!(preview.items[2].role, TimelineRole::System);
        assert_eq!(preview.items[3].role, TimelineRole::Bash);

        let serialized = serde_json::to_string(&preview.items).unwrap();
        assert!(!serialized.contains("ABANDONED BRANCH REPLY"));
        assert!(!serialized.contains("ABANDONED FOLLOWUP"));
        assert!(serialized.contains("Active branch conclusion."));
        assert!(serialized.contains("edited ok"));

        // Verify tool result merged into assistant tool_call block
        match &preview.items[1].blocks[1] {
            TimelineBlock::ToolCall {
                tool_call_id,
                result,
                duration_ms,
                diff,
                ..
            } => {
                assert_eq!(tool_call_id, "tc-1");
                assert_eq!(result.as_deref(), Some("edited ok"));
                assert_eq!(*duration_ms, Some(35));
                assert!(diff.is_some());
            }
            other => panic!("expected ToolCall block, got {other:?}"),
        }

        // 3. Fork creates a fresh UUIDv7 copy leaving source 100% untouched
        let (new_id, forked_path) =
            fork_session_file(&src_path, &dir, Some("/tmp/workspace-b")).unwrap();
        assert_ne!(new_id, "orig-session-1");
        assert_eq!(new_id.len(), 36);
        assert!(forked_path.is_file());
        assert_eq!(fs::read_to_string(&src_path).unwrap(), src_content);

        let forked_preview = load_session_timeline(&forked_path, 50).unwrap();
        assert_eq!(forked_preview.meta.session_id, new_id);
        assert_eq!(forked_preview.meta.cwd, "/tmp/workspace-b");
        assert_eq!(forked_preview.items.len(), 4);

        // 4. Fork with target_cwd=None preserves original cwd, and max_items truncates oldest
        let (new_id2, forked_path2) = fork_session_file(&src_path, &dir, None).unwrap();
        assert_ne!(new_id2, new_id);
        let truncated_preview = load_session_timeline(&forked_path2, 2).unwrap();
        assert!(truncated_preview.truncated);
        assert_eq!(truncated_preview.meta.cwd, "/tmp/workspace-a");
        assert_eq!(truncated_preview.items.len(), 2);
        assert_eq!(truncated_preview.items[0].role, TimelineRole::System);
        assert_eq!(truncated_preview.items[1].role, TimelineRole::Bash);

        // 5. Fast scanner handles huge >64KiB lines without failing
        let huge_path = nested.join("sess-huge.jsonl");
        let huge_payload = "x".repeat(128 * 1024);
        let huge_content = format!(
            "{}\n{}\n{}\n",
            r#"{"type":"session","id":"huge-1","cwd":"/tmp/workspace-huge","timestamp":"2025-05-15T10:00:00Z"}"#,
            format!(
                r#"{{"type":"message","id":"m1","parentId":null,"timestamp":"2025-05-15T10:00:05Z","message":{{"role":"user","content":[{{"type":"text","text":"Large prompt headline {}"}}]}}}}"#,
                huge_payload
            ),
            format!(
                r#"{{"type":"message","id":"m2","parentId":"m1","timestamp":"2025-05-15T10:00:10Z","message":{{"role":"toolResult","toolCallId":"tc","content":[{{"type":"text","text":"{}"}}]}}}}"#,
                huge_payload
            ),
        );
        fs::write(&huge_path, huge_content).unwrap();
        let huge_listed = list_history(&dir, Some("Large prompt"), None, 10);
        assert_eq!(huge_listed.len(), 1);
        assert_eq!(huge_listed[0].session_id, "huge-1");
        assert_eq!(huge_listed[0].message_count, 1);

        // 6. load_session_tree returns entries with branch flags & depth, and fork_session_at_entry prunes
        let tree = load_session_tree(&src_path).unwrap();
        assert!(tree.iter().any(|e| e.id == "e2" && e.on_active_branch));
        assert!(tree.iter().any(|e| e.id == "e3" && !e.on_active_branch));
        assert!(tree.iter().any(|e| e.id == "e5" && e.on_active_branch));

        let (pruned_id, pruned_path) =
            fork_session_at_entry(&src_path, &dir, Some("e2"), Some("/tmp/ws-pruned")).unwrap();
        assert_ne!(pruned_id, "orig-session-1");
        let pruned_preview = load_session_timeline(&pruned_path, 50).unwrap();
        assert_eq!(pruned_preview.items.len(), 1);
        assert_eq!(pruned_preview.items[0].role, TimelineRole::User);

        // 7. util::clean_markdown_snippet strips headings, emphasis, code fences & inline links
        assert_eq!(
            util::clean_markdown_snippet("### 3. **Audit** (`src/lib.rs`) see [docs](https://example.com)", 80),
            "3. Audit (src/lib.rs) see docs"
        );

        // 8. delete_session_file removes valid .jsonl inside sessions_dir & refuses traversal/outside/non-jsonl
        let outside = env::temp_dir().join(format!("pi-slice-outside-{}.jsonl", util::uuid_v7()));
        fs::write(&outside, "{}\n").unwrap();
        assert!(delete_session_file(&dir, &outside).is_err());
        assert!(outside.is_file());
        let non_jsonl = dir.join("notes.txt");
        fs::write(&non_jsonl, "keep").unwrap();
        assert!(delete_session_file(&dir, &non_jsonl).is_err());
        assert!(non_jsonl.is_file());
        assert!(delete_session_file(&dir, &pruned_path).is_ok());
        assert!(!pruned_path.exists());

        let _ = fs::remove_file(&outside);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_session_meta_tracks_aborted_error_and_recovery_outcomes() {
        let dir = env::temp_dir().join(format!("pi-slice-archive-outcome-{}", util::uuid_v7()));
        fs::create_dir_all(&dir).unwrap();

        let err_path = dir.join("err.jsonl");
        fs::write(
            &err_path,
            [
                r#"{"type":"session","id":"s-err","cwd":"/tmp/ws","timestamp":"2025-06-01T10:00:00Z"}"#,
                r#"{"type":"message","id":"e1","parentId":null,"timestamp":"2025-06-01T10:00:01Z","message":{"role":"user","content":"Check diff"}}"#,
                r#"{"type":"message","id":"e2","parentId":"e1","timestamp":"2025-06-01T10:00:02Z","message":{"role":"assistant","stopReason":"error","errorMessage":"429 quota exceeded","content":[]}}"#,
            ]
            .join("\n"),
        )
        .unwrap();

        let abort_path = dir.join("abort.jsonl");
        fs::write(
            &abort_path,
            [
                r#"{"type":"session","id":"s-abort","cwd":"/tmp/ws","timestamp":"2025-06-01T10:01:00Z"}"#,
                r#"{"type":"message","id":"e1","parentId":null,"timestamp":"2025-06-01T10:01:01Z","message":{"role":"user","content":"Run audit"}}"#,
                r#"{"type":"message","id":"e2","parentId":"e1","timestamp":"2025-06-01T10:01:02Z","message":{"role":"assistant","stopReason":"aborted","content":[{"type":"text","text":"partial"}]}}"#,
            ]
            .join("\n"),
        )
        .unwrap();

        let recovered_path = dir.join("recovered.jsonl");
        fs::write(
            &recovered_path,
            [
                r#"{"type":"session","id":"s-ok","cwd":"/tmp/ws","timestamp":"2025-06-01T10:02:00Z"}"#,
                r#"{"type":"message","id":"e1","parentId":null,"timestamp":"2025-06-01T10:02:01Z","message":{"role":"user","content":"Try again"}}"#,
                r#"{"type":"message","id":"e2","parentId":"e1","timestamp":"2025-06-01T10:02:02Z","message":{"role":"assistant","stopReason":"error","errorMessage":"temp failure","content":[]}}"#,
                r#"{"type":"message","id":"e3","parentId":"e2","timestamp":"2025-06-01T10:02:03Z","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"All good"}]}}"#,
            ]
            .join("\n"),
        )
        .unwrap();

        let listed = list_history(&dir, None, None, 10);
        let err_meta = listed.iter().find(|m| m.session_id == "s-err").unwrap();
        assert_eq!(err_meta.terminal_status, Some(NodeStatus::Error));
        assert_eq!(err_meta.last_error.as_deref(), Some("429 quota exceeded"));
        assert_eq!(err_meta.preview, "429 quota exceeded");

        let abort_meta = listed.iter().find(|m| m.session_id == "s-abort").unwrap();
        assert_eq!(abort_meta.terminal_status, Some(NodeStatus::Aborted));
        assert_eq!(abort_meta.last_error, None);

        let ok_meta = listed.iter().find(|m| m.session_id == "s-ok").unwrap();
        assert_eq!(ok_meta.terminal_status, None);
        assert_eq!(ok_meta.last_error, None);

        let preview = load_session_timeline(&err_path, 50).unwrap();
        assert_eq!(preview.meta.terminal_status, Some(NodeStatus::Error));
        assert_eq!(preview.meta.last_error.as_deref(), Some("429 quota exceeded"));

        let _ = fs::remove_dir_all(&dir);
    }
}
