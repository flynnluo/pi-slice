use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::domain::{LiveActivity, TimelineBlock, TimelineItem, TimelineRole, TokenUsage};
use crate::util;

const MAX_READ_BYTES_PER_TICK: usize = 4 * 1024 * 1024;
const MAX_CHUNKS_PER_POLL: usize = 16;
const MAX_TOOL_RESULT_CHARS: usize = 8000;
const MAX_TIMELINE_ITEMS: usize = 240;

#[derive(Debug, Clone, Default)]
pub struct FileFingerprint {
    pub len: u64,
    pub mtime_ns: u128,
    pub inode: u64,
}

pub fn file_fingerprint(path: &Path) -> Option<FileFingerprint> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let inode = 0;

    Some(FileFingerprint {
        len: meta.len(),
        mtime_ns,
        inode,
    })
}

/// Incrementally reads complete `\n`-terminated lines from `path` starting at `offset`.
/// Returns `(lines, new_offset, reset, fp, has_more)`.
pub fn read_new_complete_lines(
    path: &Path,
    offset: u64,
    inode: u64,
) -> Result<(Vec<String>, u64, bool, FileFingerprint, bool), String> {
    let fp = file_fingerprint(path)
        .ok_or_else(|| format!("transcript unavailable: {}", path.display()))?;
    let reset = fp.len < offset || (inode != 0 && fp.inode != 0 && fp.inode != inode);
    let start = if reset { 0 } else { offset };
    if fp.len == start {
        return Ok((Vec::new(), start, reset, fp, false));
    }

    let mut file = File::open(path).map_err(|e| format!("failed to open transcript: {e}"))?;
    file.seek(SeekFrom::Start(start))
        .map_err(|e| format!("failed to seek transcript: {e}"))?;
    let remaining = fp.len - start;
    let to_read = remaining.min(MAX_READ_BYTES_PER_TICK as u64) as usize;
    let mut buf = vec![0u8; to_read];
    let n = file
        .read(&mut buf)
        .map_err(|e| format!("failed to read transcript: {e}"))?;
    buf.truncate(n);

    // Only consume up to the last complete newline to avoid parsing half-written JSON lines.
    let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else {
        // Guard against an oversized single corrupted line > MAX_READ_BYTES_PER_TICK spinning forever.
        let stalled_oversize = buf.len() == MAX_READ_BYTES_PER_TICK;
        return Ok((Vec::new(), start, reset, fp, !stalled_oversize && remaining > 0));
    };
    let consumed = last_nl + 1;
    let new_offset = start + consumed as u64;
    let has_more = new_offset < fp.len;
    let chunk = String::from_utf8_lossy(&buf[..consumed]);
    let lines: Vec<String> = chunk
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect();
    Ok((lines, new_offset, reset, fp, has_more))
}

/// Prefers lightweight `transcript.jsonl` over `transcript_full.jsonl` when the compact sibling exists.
pub fn prefer_compact_transcript_path(raw: &Path) -> PathBuf {
    let is_full = raw
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "transcript_full.jsonl");
    if is_full {
        let compact = raw.with_file_name("transcript.jsonl");
        if compact.is_file() {
            return compact;
        }
    }
    raw.to_path_buf()
}

/// Returns a concise cleaned fallback title from raw user input by stripping `@[...]` mentions,
/// leading slash triggers, and common filler openers, rejecting low-signal utterances.
pub fn clean_fallback_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = strip_leading_slash_trigger(trimmed);
    if body.is_empty() {
        return None;
    }
    // Strip @[plugin:foo] / @[file:bar] mentions so titles lead with human intent.
    let mut stripped = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(idx) = rest.find("@[") {
        stripped.push_str(&rest[..idx]);
        let after = &rest[idx + 2..];
        if let Some(end) = after.find(']') {
            let inner = &after[..end];
            if let Some((_, name)) = inner.split_once(':') {
                stripped.push_str(name.trim());
            } else {
                stripped.push_str(inner.trim());
            }
            rest = &after[end + 1..];
        } else {
            stripped.push_str(&rest[idx..]);
            rest = "";
        }
    }
    stripped.push_str(rest);

    let mut cleaned = util::clean_markdown_snippet(&stripped, 120);
    for prefix in [
        "对于 ",
        "对于",
        "关于 ",
        "关于",
        "请帮我 ",
        "请帮我",
        "帮我 ",
        "帮我",
        "麻烦 ",
        "麻烦",
        "请 ",
    ] {
        if let Some(after) = cleaned.strip_prefix(prefix) {
            let next = after.trim_start();
            if next.chars().count() >= 4 {
                cleaned = next.to_string();
                break;
            }
        }
    }
    // Prefer the first short clause / line when the prompt is long.
    let clause = cleaned
        .split(['\n', '。', '；', ';'])
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or(&cleaned);
    let final_title = util::truncate_chars(clause, 44);
    let final_title = final_title
        .trim()
        .trim_end_matches(['，', ',', '、', ':', '：'])
        .trim()
        .to_string();
    if final_title.is_empty() || is_low_signal_title(&final_title) {
        return None;
    }
    Some(final_title)
}

/// Returns `true` for trivial one-word acknowledgements, bare slash commands, or imperative
/// trigger sentences ("开始，完成后…") that make poor conversation fallback titles.
pub fn is_low_signal_title(s: &str) -> bool {
    let trimmed = s
        .trim()
        .trim_end_matches(['。', '.', '!', '！', '?', '？', '，', ',', ' ']);
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with("开始，")
        || trimmed.starts_with("开始,")
        || trimmed.starts_with("开始 ")
        || trimmed.starts_with("继续，")
        || trimmed.starts_with("继续,")
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "开始"
            | "开始吧"
            | "继续"
            | "继续吧"
            | "好"
            | "好的"
            | "行"
            | "可以"
            | "收到"
            | "谢谢"
            | "ok"
            | "okay"
            | "yes"
            | "yep"
            | "go"
            | "start"
            | "continue"
            | "proceed"
            | "run"
            | "next"
            | "done"
            | "hi"
            | "hello"
            | "/compact"
            | "/pi"
            | "@pi"
            | "/grill-me"
            | "/plan"
            | "/goal"
    )
}

/// Strips leading slash command triggers (`/grill-me`, `/pi`, `@pi`, `/compact`) so
/// fallback titles keep the substantive request body when present.
pub fn strip_leading_slash_trigger(raw: &str) -> &str {
    let trimmed = raw.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["/grill-me", "@[pi-slice]", "/compact", "/plan", "/goal", "/pi", "@pi"] {
        if lower.starts_with(prefix) {
            let rest = &trimmed[prefix.len()..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return rest.trim();
            }
        }
    }
    trimmed
}

/// Fast prefix read (first 16 KiB) extracting a substantive fallback title from `USER_INPUT`
/// `<USER_REQUEST>` (skipping bare commands & low-signal acks like "开始") and detecting child
/// subagent transcripts whose first line is a parent `<SYSTEM_MESSAGE>`.
pub fn extract_first_user_title_and_is_child(path: &Path) -> (Option<String>, bool) {
    let Ok(mut file) = File::open(path) else {
        return (None, false);
    };
    let mut buf = vec![0u8; 16384];
    let Ok(n) = file.read(&mut buf) else {
        return (None, false);
    };
    buf.truncate(n);
    let text = String::from_utf8_lossy(&buf);
    let mut is_child = false;
    let mut first_user_title = None;
    for (idx, line) in text.lines().take(24).enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            break;
        };
        let entry_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let content = obj.get("content").and_then(Value::as_str).unwrap_or("");
        if idx == 0 && entry_type == "SYSTEM_MESSAGE" && content.contains("sender=") {
            is_child = true;
            break;
        }
        if entry_type == "USER_INPUT" && first_user_title.is_none() {
            let cleaned = strip_user_request_tags(content);
            let stripped = strip_leading_slash_trigger(&cleaned);
            let snippet = util::clean_markdown_snippet(stripped, 80);
            if !snippet.is_empty() && !is_low_signal_title(&snippet) {
                first_user_title = Some(snippet);
                break;
            }
        }
    }
    (first_user_title, is_child)
}

/// Derives a sibling child subagent transcript path from an official parent `transcriptPath`,
/// supporting `antigravity/`, `antigravity-cli/`, and `antigravity-ide/`.
pub fn derive_child_transcript_path(parent_transcript: &Path, child_conv_id: &str) -> Option<PathBuf> {
    if !is_safe_conversation_id(child_conv_id) {
        return None;
    }
    let components: Vec<Component<'_>> = parent_transcript.components().collect();
    for i in 0..components.len() {
        let is_brain = matches!(components[i], Component::Normal(s) if s == "brain");
        if is_brain && i + 1 < components.len() {
            let mut logs_dir = PathBuf::new();
            for comp in &components[..=i] {
                logs_dir.push(comp.as_os_str());
            }
            logs_dir.push(child_conv_id);
            logs_dir.push(".system_generated");
            logs_dir.push("logs");
            let compact = logs_dir.join("transcript.jsonl");
            if compact.is_file() {
                return Some(compact);
            }
            let full = logs_dir.join("transcript_full.jsonl");
            if full.is_file() {
                return Some(full);
            }
            return Some(compact);
        }
    }
    None
}

pub fn is_safe_conversation_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Parses an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|±HH:MM)`) to Unix milliseconds.
pub fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || (bytes.get(10) != Some(&b'T') && bytes.get(10) != Some(&b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    let second: i64 = s.get(17..19)?.parse().ok()?;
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
        if digits_len > 0 {
            let frac = &after_dot[..digits_len];
            let mut ms_str = String::with_capacity(3);
            for i in 0..3 {
                ms_str.push(frac.as_bytes().get(i).copied().unwrap_or(b'0') as char);
            }
            millis = ms_str.parse().unwrap_or(0);
            rest = &after_dot[digits_len..];
        }
    }

    let offset_sec: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if let Some(off) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let (hh, mm) = off.split_once(':')?;
        let oh: i64 = hh.parse().ok()?;
        let om: i64 = mm.parse().ok()?;
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_sec;
    Some(secs * 1000 + millis)
}

/// Howard Hinnant's Gregorian civil date -> days since Unix epoch (1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn is_uuid_like(token: &str) -> bool {
    let b = token.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (idx, &ch) in b.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Extracts UUID-shaped subagent IDs from a parent `GENERIC` tool result or message,
/// skipping `parent_conv_id` itself.
pub fn extract_child_uuid(text: &str, parent_conv_id: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mentions_conv = lower.contains("conversationid")
        || lower.contains("conversation_id")
        || lower.contains("conversation id")
        || lower.contains("subagent")
        || lower.contains("invoked");
    if !mentions_conv {
        return None;
    }
    let parent_lower = parent_conv_id.trim().to_ascii_lowercase();

    // First pass: prefer UUIDs immediately following conversationId / conversation_id labels.
    for marker in ["conversationid", "conversation_id", "conversation id"] {
        let mut search_from = 0;
        while let Some(pos) = lower[search_from..].find(marker) {
            let abs = search_from + pos + marker.len();
            let window = &text[abs..text.len().min(abs + 80)];
            if let Some(uuid) = find_first_uuid(window, &parent_lower) {
                return Some(uuid);
            }
            search_from = abs;
        }
    }

    // Fallback when content explicitly describes subagent invocation.
    if lower.contains("subagent") || lower.contains("invoked") {
        return find_first_uuid(text, &parent_lower);
    }
    None
}

fn find_first_uuid(text: &str, exclude_lower: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    for i in 0..=bytes.len() - 36 {
        let prev_ok = i == 0 || !bytes[i - 1].is_ascii_hexdigit();
        let next_ok = i + 36 == bytes.len() || !bytes[i + 36].is_ascii_hexdigit();
        if !prev_ok || !next_ok {
            continue;
        }
        if let Ok(slice) = std::str::from_utf8(&bytes[i..i + 36]) {
            if is_uuid_like(slice) {
                let lower = slice.to_ascii_lowercase();
                if lower != exclude_lower {
                    return Some(lower);
                }
            }
        }
    }
    None
}

fn unwrap_json_string_value(val: &Value) -> Value {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.len() >= 2
                && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
                    || (trimmed.starts_with('{') && trimmed.ends_with('}'))
                    || (trimmed.starts_with('[') && trimmed.ends_with(']')))
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    return match parsed {
                        Value::Object(map) => Value::Object(
                            map.into_iter()
                                .map(|(k, v)| (k, unwrap_json_string_value(&v)))
                                .collect(),
                        ),
                        Value::Array(arr) => {
                            Value::Array(arr.iter().map(unwrap_json_string_value).collect())
                        }
                        other => other,
                    };
                }
            }
            val.clone()
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), unwrap_json_string_value(v)))
                .collect(),
        ),
        Value::Array(arr) => Value::Array(arr.iter().map(unwrap_json_string_value).collect()),
        other => other.clone(),
    }
}

fn parse_tool_args_value(raw: Option<&Value>) -> Value {
    match raw {
        Some(Value::Object(map)) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), unwrap_json_string_value(v)))
                .collect(),
        ),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s)
            .map(|v| unwrap_json_string_value(&v))
            .unwrap_or_else(|_| unwrap_json_string_value(&Value::String(s.clone()))),
        Some(Value::Null) | None => Value::Object(serde_json::Map::new()),
        Some(other) => unwrap_json_string_value(other),
    }
}

fn strip_user_request_tags(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(start) = trimmed.find("<USER_REQUEST>") {
        let after = &trimmed[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after.find("</USER_REQUEST>") {
            return after[..end].trim().to_string();
        }
        return after.trim().to_string();
    }
    trimmed.to_string()
}

/// Extracts clean message body from AGY `<SYSTEM_MESSAGE> ... content=... </SYSTEM_MESSAGE>` entries,
/// ignoring internal control/hook notices (e.g. `[agy-nudge]`).
fn strip_system_message_content(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.contains("<SYSTEM_MESSAGE>") || trimmed.contains("[agy-nudge]") {
        return None;
    }
    let start = trimmed.find("<SYSTEM_MESSAGE>")? + "<SYSTEM_MESSAGE>".len();
    let after = &trimmed[start..];
    let body = if let Some(end) = after.rfind("</SYSTEM_MESSAGE>") {
        &after[..end]
    } else {
        after
    };
    let body = body.trim();
    if let Some(content_pos) = body.find("content=") {
        let extracted = body[content_pos + "content=".len()..].trim();
        let cleaned = strip_user_request_tags(extracted);
        return (!cleaned.is_empty()).then_some(cleaned);
    }
    None
}

fn extract_send_message_body(tool_name: &str, args: &Value) -> Option<String> {
    if !tool_name.trim().eq_ignore_ascii_case("send_message") {
        return None;
    }
    let obj = args.as_object()?;
    let msg = obj
        .get("Message")
        .or_else(|| obj.get("message"))
        .and_then(Value::as_str)?
        .trim();
    (!msg.is_empty()).then(|| msg.to_string())
}

fn is_meta_send_ack(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let chars = trimmed.chars().count();
    if chars > 280
        || trimmed.contains("\n- ")
        || trimmed.contains("\n* ")
        || trimmed.contains("\n1. ")
        || trimmed.contains("\n\n")
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let zh_markers = [
        "已发送",
        "已经发送",
        "已通过",
        "已回复",
        "已发给",
        "已回传",
        "结果已发送",
        "报告已发送",
        "冷笑话已发送",
        "消息已发送",
    ];
    let en_markers = [
        "sent ",
        "sent.",
        "i sent ",
        "i have sent",
        "message sent",
        "reply sent",
        "results sent",
        "report sent",
        "delivered ",
        "reported ",
        "forwarded ",
        "returned ",
    ];
    let has_delivery_verb = zh_markers.iter().any(|m| trimmed.contains(m))
        || en_markers.iter().any(|m| lower.contains(m))
        || lower.contains("sent the ")
        || lower.contains("sent back");
    let references_caller = lower.contains("parent")
        || lower.contains("caller")
        || lower.contains("调用方")
        || lower.contains("主代理")
        || lower.contains("send_message")
        || lower.contains("back to the ")
        || lower.contains("concise bullet");
    if chars <= 120 && has_delivery_verb {
        return true;
    }
    references_caller && (has_delivery_verb || lower.contains("send_message"))
}

fn summarize_tool_activity(tool_name: &str, args: &Value) -> String {
    let hint = args
        .as_object()
        .and_then(|obj| {
            ["Path", "path", "file_path", "CommandLine", "command", "query", "pattern", "Role", "Recipient"]
                .iter()
                .find_map(|k| obj.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
        });
    match hint {
        Some(h) => {
            let short = if h.contains('/') {
                Path::new(h)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(h)
            } else {
                h
            };
            util::truncate_chars(&format!("{tool_name}: {short}"), 96)
        }
        None => format!("Running {tool_name}"),
    }
}

// ============================================================================
// Parent Transcript Incremental State
// ============================================================================

#[derive(Debug, Clone)]
pub struct DiscoveredInvoke {
    pub step_index: u64,
    pub ts: i64,
    pub subagent_type: Option<String>,
    pub role: Option<String>,
    pub model: Option<String>,
    pub workspace: Option<String>,
    pub prompt: Option<String>,
    pub child_conv_id: Option<String>,
    pub failed_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParentSubagentReply {
    pub child_conv_id: String,
    pub ts: i64,
    pub preview: String,
}

#[derive(Debug, Clone)]
pub struct ParentSendMessage {
    pub recipient: String,
    pub ts: i64,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParentKillEvent {
    pub action: String,
    pub ids: Vec<String>,
    pub ts: i64,
}

#[derive(Debug, Default)]
pub struct ParentTranscriptState {
    pub offset: u64,
    pub inode: u64,
    pub mtime_ns: u128,
    pub len: u64,
    pub valid_lines: usize,
    pub malformed_lines: usize,
    pub format_error: Option<String>,
    pub invokes: Vec<DiscoveredInvoke>,
    /// Tracks every tool call emitted in PLANNER_RESPONSE in exact order (`Some(idx)` for invoke_subagent, `None` for other tools).
    pending_tools: VecDeque<Option<usize>>,
    pub replies: Vec<ParentSubagentReply>,
    pub send_messages: Vec<ParentSendMessage>,
    pub kills: Vec<ParentKillEvent>,
    known_child_ids: HashSet<String>,
}

impl ParentTranscriptState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Returns `(changed, was_reset)`. Drains up to 16 chunks (64 MiB) in one call so long
    /// transcripts catch up immediately without stalling across many watcher ticks.
    pub fn poll_file(&mut self, path: &Path, parent_conv_id: &str) -> Result<(bool, bool), String> {
        let fp = file_fingerprint(path)
            .ok_or_else(|| format!("parent transcript missing: {}", path.display()))?;
        if fp.len == self.len && fp.mtime_ns == self.mtime_ns && fp.inode == self.inode {
            if let Some(ref err) = self.format_error {
                return Err(err.clone());
            }
            return Ok((false, false));
        }

        let mut any_changed = false;
        let mut any_reset = false;
        for _ in 0..MAX_CHUNKS_PER_POLL {
            let (lines, new_offset, was_reset, next_fp, has_more) =
                read_new_complete_lines(path, self.offset, self.inode)?;
            if was_reset {
                self.reset();
                any_reset = true;
                any_changed = true;
            }
            self.offset = new_offset;
            if !has_more {
                self.inode = next_fp.inode;
                self.mtime_ns = next_fp.mtime_ns;
                self.len = next_fp.len;
            } else {
                // Leave cached fingerprint stale so the next tick drains remaining bytes immediately.
                self.inode = next_fp.inode;
                self.len = 0;
                self.mtime_ns = 0;
            }

            let lines_empty = lines.is_empty();
            for line in lines {
                match serde_json::from_str::<Value>(&line) {
                    Ok(obj) => {
                        self.valid_lines += 1;
                        self.format_error = None;
                        if self.apply_entry(&obj, parent_conv_id) {
                            any_changed = true;
                        }
                    }
                    Err(_) => {
                        self.malformed_lines += 1;
                    }
                }
            }
            if !has_more || lines_empty {
                break;
            }
        }
        if self.valid_lines == 0 && self.malformed_lines > 0 {
            let msg = "Parent transcript format unrecognized".to_string();
            self.format_error = Some(msg.clone());
            return Err(msg);
        }
        Ok((any_changed, any_reset))
    }

    pub fn register_known_child(&mut self, child_id: &str) {
        let lower = child_id.trim().to_ascii_lowercase();
        if !lower.is_empty() {
            self.known_child_ids.insert(lower);
        }
    }

    fn apply_entry(&mut self, obj: &Value, parent_conv_id: &str) -> bool {
        let entry_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let step_index = obj.get("step_index").and_then(Value::as_u64).unwrap_or(0);
        let ts = obj
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms)
            .unwrap_or_else(util::now_ms);
        let status = obj.get("status").and_then(Value::as_str).unwrap_or("");
        let content = obj.get("content").and_then(Value::as_str).unwrap_or("");

        let mut changed = false;
        if entry_type == "PLANNER_RESPONSE" {
            if let Some(calls) = obj.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = parse_tool_args_value(call.get("args"));
                    match name {
                        "invoke_subagent" => {
                            let inv = DiscoveredInvoke {
                                step_index,
                                ts,
                                subagent_type: str_field(&args, "TypeName"),
                                role: str_field(&args, "Role"),
                                model: str_field(&args, "Model"),
                                workspace: str_field(&args, "Workspace"),
                                prompt: str_field(&args, "Prompt").map(|p| util::truncate_chars(&p, 4000)),
                                child_conv_id: None,
                                failed_error: None,
                            };
                            let idx = self.invokes.len();
                            self.invokes.push(inv);
                            self.pending_tools.push_back(Some(idx));
                            changed = true;
                        }
                        "send_message" => {
                            self.pending_tools.push_back(None);
                            if let Some(recipient) = str_field(&args, "Recipient") {
                                self.send_messages.push(ParentSendMessage {
                                    recipient: recipient.to_ascii_lowercase(),
                                    ts,
                                    message: str_field(&args, "Message").map(|m| util::truncate_chars(&m, 1000)),
                                });
                                changed = true;
                            }
                        }
                        "manage_subagents" => {
                            self.pending_tools.push_back(None);
                            if let Some(action) = str_field(&args, "Action") {
                                let act_lower = action.to_ascii_lowercase();
                                if act_lower == "kill" || act_lower == "kill_all" {
                                    let ids = args
                                        .get("ConversationIds")
                                        .and_then(Value::as_array)
                                        .map(|arr| {
                                            arr.iter()
                                                .filter_map(Value::as_str)
                                                .map(|s| s.trim().to_ascii_lowercase())
                                                .filter(|s| !s.is_empty())
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    self.kills.push(ParentKillEvent {
                                        action: act_lower,
                                        ids,
                                        ts,
                                    });
                                    changed = true;
                                }
                            }
                        }
                        _ => {
                            // Keep exact tool-call alignment so unrelated GENERIC results never pop invoke_subagent slots.
                            self.pending_tools.push_back(None);
                        }
                    }
                }
            }
            return changed;
        }

        if entry_type == "GENERIC" {
            if let Some(slot_opt) = self.pending_tools.pop_front() {
                if let Some(pending_idx) = slot_opt {
                    let is_err = status.eq_ignore_ascii_case("ERROR")
                        || obj.get("exit_code").and_then(Value::as_i64).is_some_and(|c| c != 0);
                    if let Some(child_id) = extract_child_uuid(content, parent_conv_id) {
                        if let Some(slot) = self.invokes.get_mut(pending_idx) {
                            slot.child_conv_id = Some(child_id.clone());
                            if is_err {
                                slot.failed_error = Some(util::clean_markdown_snippet(content, 240));
                            }
                        }
                        self.known_child_ids.insert(child_id);
                        return true;
                    }
                    if is_err
                        && (content.to_ascii_lowercase().contains("subagent")
                            || content.to_ascii_lowercase().contains("invoke_subagent"))
                    {
                        if let Some(slot) = self.invokes.get_mut(pending_idx) {
                            slot.failed_error = Some(util::clean_markdown_snippet(content, 240));
                        }
                        return true;
                    }
                }
            }
            // Deliberately do NOT synthesize native nodes from arbitrary GENERIC tool output
            // (e.g. read_file/grep mentioning example conversationId UUIDs).
            return changed;
        }

        // Check for subagent reply/completion messages injected into the parent transcript.
        if !content.is_empty() && entry_type != "PLANNER_RESPONSE" {
            let content_lower = content.to_ascii_lowercase();
            let looks_like_reply = entry_type == "SYSTEM_MESSAGE"
                || content_lower.contains("message from")
                || content_lower.contains("subagent")
                || content_lower.contains("<system_message>");
            if looks_like_reply {
                // Prefer deterministic earliest match across known child IDs (never HashSet iteration order).
                let matched_id = self
                    .known_child_ids
                    .iter()
                    .filter_map(|cid| content_lower.find(cid).map(|pos| (pos, cid.clone())))
                    .min_by_key(|(pos, cid)| (*pos, cid.clone()))
                    .map(|(_, cid)| cid);
                if let Some(cid) = matched_id {
                    let preview = util::clean_markdown_snippet(content, 280);
                    self.replies.push(ParentSubagentReply {
                        child_conv_id: cid,
                        ts,
                        preview,
                    });
                    return true;
                }
            }
        }

        changed
    }
}

fn str_field(val: &Value, key: &str) -> Option<String> {
    val.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

// ============================================================================
// Child Transcript Incremental State (Optional Read-Only Enhancement)
// ============================================================================

#[derive(Debug, Clone, Default)]
pub struct ChildTranscriptState {
    pub offset: u64,
    pub inode: u64,
    pub mtime_ns: u128,
    pub len: u64,
    pub valid_lines: usize,
    pub malformed_lines: usize,
    pub format_error: Option<String>,
    pub items: Vec<TimelineItem>,
    pub model: Option<String>,
    pub token_total: u64,
    pub conclusion_preview: Option<String>,
    pub last_send_message_preview: Option<String>,
    pub activity: Option<LiveActivity>,
    pub last_planner_done_no_tools: bool,
    pub last_event_ts: i64,
    pub last_error: Option<String>,
    pub revision: u64,
    // Tracks (item_index, block_index) of unresolved ToolCall blocks for FIFO GENERIC pairing.
    pending_tools: VecDeque<(usize, usize)>,
    seen_steps: HashMap<u64, usize>,
}

impl ChildTranscriptState {
    pub fn reset(&mut self) {
        let next_rev = self.revision.saturating_add(1);
        *self = Self::default();
        self.revision = next_rev;
    }

    /// Returns `(changed, was_reset)`. Drains up to 16 chunks in one poll so large child
    /// transcripts catch up immediately.
    pub fn poll_file(&mut self, path: &Path) -> Result<(bool, bool), String> {
        let fp = file_fingerprint(path)
            .ok_or_else(|| "Child transcript not available yet".to_string())?;
        if fp.len == self.len && fp.mtime_ns == self.mtime_ns && fp.inode == self.inode {
            if let Some(ref err) = self.format_error {
                return Err(err.clone());
            }
            return Ok((false, false));
        }

        let mut any_changed = false;
        let mut any_reset = false;
        for _ in 0..MAX_CHUNKS_PER_POLL {
            let (lines, new_offset, was_reset, next_fp, has_more) =
                read_new_complete_lines(path, self.offset, self.inode)?;
            if was_reset {
                self.reset();
                any_reset = true;
                any_changed = true;
            }
            self.offset = new_offset;
            if !has_more {
                self.inode = next_fp.inode;
                self.mtime_ns = next_fp.mtime_ns;
                self.len = next_fp.len;
            } else {
                self.inode = next_fp.inode;
                self.len = 0;
                self.mtime_ns = 0;
            }

            let lines_empty = lines.is_empty();
            for line in lines {
                match serde_json::from_str::<Value>(&line) {
                    Ok(obj) => {
                        self.valid_lines += 1;
                        self.format_error = None;
                        if self.apply_entry(&obj) {
                            any_changed = true;
                        }
                    }
                    Err(_) => {
                        self.malformed_lines += 1;
                    }
                }
            }
            if !has_more || lines_empty {
                break;
            }
        }
        if any_changed {
            self.revision = self.revision.saturating_add(1);
            if self.items.len() > MAX_TIMELINE_ITEMS {
                let drop_count = self.items.len() - MAX_TIMELINE_ITEMS;
                self.items.drain(0..drop_count);
                self.pending_tools.clear();
                self.seen_steps.clear();
            }
        }
        if self.valid_lines == 0 && self.malformed_lines > 0 {
            let msg = "Child transcript format unrecognized".to_string();
            self.format_error = Some(msg.clone());
            return Err(msg);
        }
        Ok((any_changed, any_reset))
    }

    fn apply_entry(&mut self, obj: &Value) -> bool {
        let entry_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let step_index = obj.get("step_index").and_then(Value::as_u64).unwrap_or(0);
        let status = obj.get("status").and_then(Value::as_str).unwrap_or("");
        let ts = obj
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms)
            .unwrap_or_else(util::now_ms);
        self.last_event_ts = self.last_event_ts.max(ts);

        match entry_type {
            "USER_INPUT" => {
                let raw = obj.get("content").and_then(Value::as_str).unwrap_or("");
                let text = strip_user_request_tags(raw);
                if text.is_empty() {
                    return false;
                }
                self.last_planner_done_no_tools = false;
                let item = TimelineItem {
                    id: format!("native-step-{step_index}"),
                    role: TimelineRole::User,
                    blocks: vec![TimelineBlock::Text { text }],
                    created_at: ts,
                    updated_at: ts,
                    streaming: false,
                    model: None,
                    error_message: None,
                    usage: None,
                };
                self.seen_steps.insert(step_index, self.items.len());
                self.items.push(item);
                self.activity = Some(LiveActivity::new("thinking", "Starting turn…", ts));
                true
            }
            "SYSTEM_MESSAGE" => {
                let raw = obj.get("content").and_then(Value::as_str).unwrap_or("");
                let Some(text) = strip_system_message_content(raw) else {
                    return false;
                };
                self.last_planner_done_no_tools = false;
                let item = TimelineItem {
                    id: format!("native-step-{step_index}"),
                    role: TimelineRole::User,
                    blocks: vec![TimelineBlock::Text { text }],
                    created_at: ts,
                    updated_at: ts,
                    streaming: false,
                    model: None,
                    error_message: None,
                    usage: None,
                };
                self.seen_steps.insert(step_index, self.items.len());
                self.items.push(item);
                self.activity = Some(LiveActivity::new("thinking", "Starting turn…", ts));
                true
            }
            "PLANNER_RESPONSE" => {
                let model = str_field(obj, "model");
                if let Some(ref m) = model {
                    self.model = Some(m.clone());
                }
                let input_tok = obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                let cache_tok = obj.get("cache_read_tokens").and_then(Value::as_u64).unwrap_or(0);
                let output_tok = obj.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                let turn_total = input_tok
                    .saturating_add(cache_tok)
                    .saturating_add(output_tok);
                if turn_total > 0 {
                    self.token_total = self.token_total.max(turn_total);
                }
                let usage = (turn_total > 0).then_some(TokenUsage {
                    input: input_tok,
                    output: output_tok,
                    cache_read: cache_tok,
                    cache_write: 0,
                    total: turn_total,
                });

                let mut blocks = Vec::new();
                if let Some(thinking) = obj
                    .get("thinking")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    blocks.push(TimelineBlock::Thinking {
                        text: thinking.to_string(),
                        collapsed: true,
                        duration_ms: None,
                    });
                }

                let text_content = obj
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(text) = text_content {
                    blocks.push(TimelineBlock::Text {
                        text: text.to_string(),
                    });
                    let clean = util::clean_markdown_snippet(text, 280);
                    if !clean.is_empty() {
                        let keep_sent = self
                            .last_send_message_preview
                            .as_ref()
                            .is_some_and(|sent| {
                                is_meta_send_ack(text)
                                    || (sent.chars().count() >= 24
                                        && (text.chars().count() <= 280
                                            && text.to_ascii_lowercase().contains("summar")))
                            });
                        if keep_sent {
                            if let Some(ref sent) = self.last_send_message_preview {
                                self.conclusion_preview = Some(sent.clone());
                            }
                        } else {
                            self.conclusion_preview = Some(clean);
                        }
                    }
                }

                let tool_calls = obj.get("tool_calls").and_then(Value::as_array);
                let has_tools = tool_calls.is_some_and(|c| !c.is_empty());
                let mut tool_block_indices = Vec::new();
                let mut last_tool_summary: Option<String> = None;

                if let Some(calls) = tool_calls {
                    for (idx, call) in calls.iter().enumerate() {
                        let name = call
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_string();
                        let args = parse_tool_args_value(call.get("args"));
                        if let Some(sent_body) = extract_send_message_body(&name, &args) {
                            let sent_preview = util::clean_markdown_snippet(&sent_body, 280);
                            if !sent_preview.is_empty() {
                                self.last_send_message_preview = Some(sent_preview.clone());
                                if self
                                    .conclusion_preview
                                    .as_deref()
                                    .is_none_or(is_meta_send_ack)
                                {
                                    self.conclusion_preview = Some(sent_preview);
                                }
                            }
                        }
                        last_tool_summary = Some(summarize_tool_activity(&name, &args));
                        let block_idx = blocks.len();
                        tool_block_indices.push(block_idx);
                        blocks.push(TimelineBlock::ToolCall {
                            tool_call_id: format!("native-{step_index}-{idx}"),
                            tool_name: name,
                            args,
                            result: None,
                            is_error: false,
                            duration_ms: None,
                            diff: None,
                            file_path: None,
                            status: "running".to_string(),
                        });
                    }
                }

                if blocks.is_empty() {
                    return false;
                }

                let done = status.eq_ignore_ascii_case("DONE");
                self.last_planner_done_no_tools = done && !has_tools;

                let err_msg = if status.eq_ignore_ascii_case("ERROR") {
                    Some("Subagent step reported an error".to_string())
                } else {
                    None
                };
                if let Some(ref e) = err_msg {
                    self.last_error = Some(e.clone());
                }

                let item_idx = self.items.len();
                self.items.push(TimelineItem {
                    id: format!("native-step-{step_index}"),
                    role: TimelineRole::Assistant,
                    blocks,
                    created_at: ts,
                    updated_at: ts,
                    streaming: !done,
                    model,
                    error_message: err_msg,
                    usage,
                });
                self.seen_steps.insert(step_index, item_idx);
                for b_idx in tool_block_indices {
                    self.pending_tools.push_back((item_idx, b_idx));
                }

                if let Some(summary) = last_tool_summary {
                    self.activity = Some(LiveActivity::new("tool", summary, ts));
                } else if self.last_planner_done_no_tools {
                    let msg = self
                        .conclusion_preview
                        .clone()
                        .unwrap_or_else(|| "Completed".to_string());
                    self.activity = Some(LiveActivity::settled(util::truncate_chars(&msg, 96), ts));
                } else if text_content.is_some() {
                    self.activity = Some(LiveActivity::new("streaming", "Writing response…", ts));
                } else {
                    self.activity = Some(LiveActivity::new("thinking", "Thinking…", ts));
                }
                true
            }
            "GENERIC" => {
                let raw = obj.get("content").and_then(Value::as_str).unwrap_or("");
                let exit_code = obj.get("exit_code").and_then(Value::as_i64);
                let is_err = status.eq_ignore_ascii_case("ERROR")
                    || exit_code.is_some_and(|c| c != 0);
                let result_text = util::truncate_chars(raw.trim(), MAX_TOOL_RESULT_CHARS);

                if let Some((item_idx, block_idx)) = self.pending_tools.pop_front() {
                    if let Some(item) = self.items.get_mut(item_idx) {
                        if let Some(TimelineBlock::ToolCall {
                            result,
                            is_error,
                            status: tc_status,
                            tool_name,
                            ..
                        }) = item.blocks.get_mut(block_idx)
                        {
                            *result = if result_text.is_empty() {
                                None
                            } else {
                                Some(result_text.clone())
                            };
                            *is_error = is_err;
                            *tc_status = if is_err { "error" } else { "done" }.to_string();
                            item.updated_at = ts;
                            if is_err {
                                self.last_error = Some(util::clean_markdown_snippet(raw, 200));
                                self.activity = Some(LiveActivity::new(
                                    "error",
                                    util::truncate_chars(&format!("{tool_name} failed"), 96),
                                    ts,
                                ));
                            } else {
                                self.activity = Some(LiveActivity::new(
                                    "tool",
                                    util::truncate_chars(&format!("Finished {tool_name}"), 96),
                                    ts,
                                ));
                            }
                            self.last_planner_done_no_tools = false;
                            return true;
                        }
                    }
                }
                false
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pi-slice-tr-{tag}-{}", util::uuid_v7()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn derives_child_path_across_flavors_and_rejects_traversal() {
        let p = Path::new(
            "/Users/dev/.gemini/antigravity/brain/11111111-1111-1111-1111-111111111111/.system_generated/logs/transcript.jsonl",
        );
        let child = derive_child_transcript_path(p, "22222222-2222-2222-2222-222222222222").unwrap();
        assert_eq!(
            child,
            PathBuf::from(
                "/Users/dev/.gemini/antigravity/brain/22222222-2222-2222-2222-222222222222/.system_generated/logs/transcript.jsonl"
            )
        );
        assert!(derive_child_transcript_path(p, "../etc/passwd").is_none());
        assert!(derive_child_transcript_path(Path::new("/tmp/other.jsonl"), "22222222-2222-2222-2222-222222222222").is_none());
    }

    #[test]
    fn parses_rfc3339_timestamps_accurately() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.25Z"), Some(1250));
        assert_eq!(parse_rfc3339_ms("1970-01-01T08:00:00+08:00"), Some(0));
        assert!(parse_rfc3339_ms("not-a-date").is_none());
    }

    #[test]
    fn extracts_child_uuid_excluding_parent() {
        let parent = "11111111-1111-1111-1111-111111111111";
        let child = "22222222-2222-2222-2222-222222222222";
        let msg = format!(
            "Subagent launched. parent conversationId={parent}, child conversationId: \"{child}\""
        );
        assert_eq!(extract_child_uuid(&msg, parent).as_deref(), Some(child));
        assert_eq!(extract_child_uuid("unrelated log with 22222222-2222-2222-2222-222222222222", parent), None);
    }

    #[test]
    fn parent_and_child_incremental_parsing_and_malformed_fallback() {
        let dir = temp_dir("inc");
        let parent_id = "11111111-1111-1111-1111-111111111111";
        let child_id = "22222222-2222-2222-2222-222222222222";
        let parent_path = dir.join("parent.jsonl");
        let child_path = dir.join("child.jsonl");

        let parent_lines = [
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:00Z",
                "tool_calls": [{ "name": "invoke_subagent", "args": null }]
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:01Z",
                "content": format!("Started subagent with conversationId: {child_id}")
            }),
            json!({
                "step_index": 3,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:10Z",
                "content": format!("Subagent {child_id} finished: Found 2 edge cases in parser.")
            }),
        ];
        fs::write(
            &parent_path,
            parent_lines.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        let mut ps = ParentTranscriptState::default();
        assert!(ps.poll_file(&parent_path, parent_id).unwrap().0);
        assert_eq!(ps.invokes.len(), 1);
        assert_eq!(ps.invokes[0].child_conv_id.as_deref(), Some(child_id));
        assert_eq!(ps.replies.len(), 1);
        assert!(ps.replies[0].preview.contains("Found 2 edge cases"));

        let child_lines = [
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:01Z",
                "content": "<USER_REQUEST>\nInspect parser.rs\n</USER_REQUEST>"
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "model": "gemini-helium-xhigh",
                "input_tokens": 1200,
                "output_tokens": 150,
                "created_at": "2026-12-30T12:00:03Z",
                "thinking": "Checking parser boundaries",
                "tool_calls": [{ "name": "read_file", "args": { "Path": "/repo/parser.rs" } }]
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "DONE",
                "exit_code": 0,
                "created_at": "2026-12-30T12:00:04Z",
                "content": "fn parse() {}"
            }),
            json!({
                "step_index": 3,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "model": "gemini-helium-xhigh",
                "created_at": "2026-12-30T12:00:06Z",
                "content": "Found 2 edge cases in parser."
            }),
        ];
        fs::write(
            &child_path,
            child_lines.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        let mut cs = ChildTranscriptState::default();
        assert!(cs.poll_file(&child_path).unwrap().0);
        assert_eq!(cs.items.len(), 3);
        assert_eq!(cs.model.as_deref(), Some("gemini-helium-xhigh"));
        assert!(cs.last_planner_done_no_tools);
        match &cs.items[1].blocks[1] {
            TimelineBlock::ToolCall { status, result, .. } => {
                assert_eq!(status, "done");
                assert_eq!(result.as_deref(), Some("fn parse() {}"));
            }
            other => panic!("expected tool_call, got {other:?}"),
        }

        // Unrecognized garbage file should degrade cleanly with Err AND persist error across polls.
        let bad_path = dir.join("bad.jsonl");
        fs::write(&bad_path, "not json at all\n").unwrap();
        let mut bad_cs = ChildTranscriptState::default();
        assert!(bad_cs.poll_file(&bad_path).is_err());
        assert!(bad_cs.poll_file(&bad_path).is_err());

        let mut bad_ps = ParentTranscriptState::default();
        assert!(bad_ps.poll_file(&bad_path, parent_id).is_err());
        assert!(bad_ps.poll_file(&bad_path, parent_id).is_err());

        // Truncating child transcript must advance revision monotonically (never reset back to 1).
        let prev_rev = cs.revision;
        fs::write(
            &child_path,
            format!(
                "{}\n",
                json!({
                    "step_index": 0,
                    "type": "USER_INPUT",
                    "status": "DONE",
                    "created_at": "2026-12-30T12:05:00Z",
                    "content": "<USER_REQUEST>Fresh</USER_REQUEST>"
                })
            ),
        )
        .unwrap();
        let (_, was_reset) = cs.poll_file(&child_path).unwrap();
        assert!(was_reset);
        assert!(cs.revision > prev_rev);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generic_output_uuids_never_create_ghost_nodes_and_pending_tools_stay_aligned() {
        let dir = temp_dir("ghost-guard");
        let parent_id = "11111111-1111-1111-1111-111111111111";
        let fake_doc_uuid = "ec33ebf9-0cba-4100-8142-c61503f6c587";
        let real_child_id = "22222222-2222-2222-2222-222222222222";
        let parent_path = dir.join("parent.jsonl");

        let lines = [
            // Unrelated read_file containing example conversationId UUID must never synthesize a node.
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:00Z",
                "tool_calls": [
                    { "name": "read_file", "args": { "Path": "/docs/hooks.md" } },
                    { "name": "invoke_subagent", "args": { "TypeName": "research", "Role": "Auditor" } }
                ]
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:01Z",
                "content": format!("Example JSON: {{\"conversationId\": \"{fake_doc_uuid}\"}} subagent docs")
            }),
            json!({
                "step_index": 3,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:02Z",
                "content": format!("Created subagent conversationId: {real_child_id}")
            }),
            // Stray GENERIC mentioning yet another UUID with no pending invoke_subagent must be ignored.
            json!({
                "step_index": 4,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:03Z",
                "content": "Docs mention subagent conversationId: 99999999-9999-9999-9999-999999999999"
            }),
        ];
        fs::write(
            &parent_path,
            lines.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        let mut ps = ParentTranscriptState::default();
        assert!(ps.poll_file(&parent_path, parent_id).unwrap().0);
        assert_eq!(ps.invokes.len(), 1);
        assert_eq!(ps.invokes[0].child_conv_id.as_deref(), Some(real_child_id));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unwraps_double_encoded_args_parses_system_message_and_promotes_send_message_preview() {
        let dir = temp_dir("round3");
        let child_path = dir.join("child.jsonl");
        let lines = [
            json!({
                "step_index": 0,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "created_at": "2026-12-30T13:54:20Z",
                "content": "The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-30T13:54:20Z sender=parent priority=HIGH content=Tell one short Chinese cold joke.\n</SYSTEM_MESSAGE>"
            }),
            json!({
                "step_index": 1,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "created_at": "2026-12-30T13:54:21Z",
                "content": "<SYSTEM_MESSAGE>\n[agy-nudge]\nlevel: 1/2\n</SYSTEM_MESSAGE>"
            }),
            json!({
                "step_index": 2,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "model": "gemini-helium-xhigh",
                "created_at": "2026-12-30T13:54:25Z",
                "thinking": "Drafting joke",
                "tool_calls": [{
                    "name": "send_message",
                    "args": {
                        "Message": "\"程序员去买花\\n含羞草是不是触发熔断了？\"",
                        "Recipient": "\"951b1434-8932-4b10-ad77-0e50dae475a7\""
                    }
                }]
            }),
            json!({
                "step_index": 3,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-12-30T13:54:26Z",
                "content": "Message sent."
            }),
            json!({
                "step_index": 4,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "model": "gemini-helium-xhigh",
                "created_at": "2026-12-30T13:54:27Z",
                "content": "已发送冷笑话给调用方。"
            }),
        ];
        fs::write(
            &child_path,
            lines.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        let mut cs = ChildTranscriptState::default();
        assert!(cs.poll_file(&child_path).unwrap().0);
        // Only the task SYSTEM_MESSAGE becomes a User bubble; [agy-nudge] is skipped.
        assert_eq!(cs.items[0].role, TimelineRole::User);
        assert!(matches!(&cs.items[0].blocks[0], TimelineBlock::Text { text } if text == "Tell one short Chinese cold joke."));
        assert_eq!(cs.items.len(), 3);

        // Double-encoded send_message args are unwrapped cleanly.
        let tool_block = cs.items[1]
            .blocks
            .iter()
            .find_map(|b| match b {
                TimelineBlock::ToolCall { args, .. } => Some(args),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            tool_block.get("Message").and_then(Value::as_str),
            Some("程序员去买花\n含羞草是不是触发熔断了？")
        );
        assert_eq!(
            tool_block.get("Recipient").and_then(Value::as_str),
            Some("951b1434-8932-4b10-ad77-0e50dae475a7")
        );

        // Short meta acknowledgement ("已发送冷笑话给调用方。") must NOT clobber send_message preview.
        let preview = cs.conclusion_preview.as_deref().unwrap_or("");
        assert!(preview.contains("含羞草"), "unexpected preview: {preview}");
        assert!(!preview.contains("已发送"), "unexpected meta ack preview: {preview}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefers_compact_transcript_and_distinguishes_top_level_vs_child() {
        let dir = temp_dir("compact-role");
        let full = dir.join("transcript_full.jsonl");
        let compact = dir.join("transcript.jsonl");
        fs::write(&full, "{}\n").unwrap();
        // When compact sibling does not exist, keep full path.
        assert_eq!(prefer_compact_transcript_path(&full), full);
        // Once compact exists, prefer compact.
        fs::write(
            &compact,
            format!(
                "{}\n",
                json!({
                    "step_index": 0,
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>Build v0.4.0-rc1 release</USER_REQUEST>"
                })
            ),
        )
        .unwrap();
        assert_eq!(prefer_compact_transcript_path(&full), compact);
        let (title, is_child) = extract_first_user_title_and_is_child(&compact);
        assert!(!is_child);
        assert!(title.as_deref().unwrap_or("").contains("Build v0.4.0-rc1 release"));

        let child = dir.join("child.jsonl");
        fs::write(
            &child,
            format!(
                "{}\n",
                json!({
                    "step_index": 0,
                    "type": "SYSTEM_MESSAGE",
                    "content": "<SYSTEM_MESSAGE>sender=parent content=Run audit</SYSTEM_MESSAGE>"
                })
            ),
        )
        .unwrap();
        let (_, child_flag) = extract_first_user_title_and_is_child(&child);
        assert!(child_flag);

        // Low-signal prompts ("开始", "/compact") are skipped in favor of substantive prompt.
        let noisy = dir.join("noisy.jsonl");
        fs::write(
            &noisy,
            format!(
                "{}\n{}\n{}\n",
                json!({ "step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>/compact</USER_REQUEST>" }),
                json!({ "step_index": 1, "type": "USER_INPUT", "content": "<USER_REQUEST>开始</USER_REQUEST>" }),
                json!({ "step_index": 2, "type": "USER_INPUT", "content": "<USER_REQUEST>/grill-me Refactor bind icons and global 2x2 grid</USER_REQUEST>" })
            ),
        )
        .unwrap();
        let (clean_title, is_child_noisy) = extract_first_user_title_and_is_child(&noisy);
        assert!(!is_child_noisy);
        assert_eq!(clean_title.as_deref(), Some("Refactor bind icons and global 2x2 grid"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_english_send_ack_does_not_clobber_send_message_conclusion() {
        let dir = temp_dir("long-ack");
        let tp = dir.join("child.jsonl");
        fs::write(
            &tp,
            format!(
                "{}\n{}\n{}\n",
                json!({
                    "step_index": 0,
                    "type": "SYSTEM_MESSAGE",
                    "content": "<SYSTEM_MESSAGE>sender=parent Summarize IPv4 fix</SYSTEM_MESSAGE>"
                }),
                json!({
                    "step_index": 1,
                    "type": "PLANNER_RESPONSE",
                    "tool_calls": [{
                        "name": "send_message",
                        "args": {
                            "Recipient": "parent-1",
                            "Message": "- IPv4-first resolution avoids [::1] timeout\n- Authoritative allow-list blocks stale hints"
                        }
                    }]
                }),
                json!({
                    "step_index": 2,
                    "type": "PLANNER_RESPONSE",
                    "content": "I have analyzed /Users/hfluo/MCP/pi-slice/src/native/conversation_service.rs and sent the 3 concise bullet points summarizing IPv4-first connection handling to the parent agent."
                })
            ),
        )
        .unwrap();
        let mut cs = ChildTranscriptState::default();
        assert!(cs.poll_file(&tp).unwrap().0);
        let preview = cs.conclusion_preview.as_deref().unwrap_or("");
        assert!(preview.contains("IPv4-first resolution avoids"), "got: {preview}");
        assert!(!preview.contains("I have analyzed"), "got: {preview}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn low_signal_title_rejects_imperative_triggers_and_allows_test() {
        assert!(!is_low_signal_title("test"));
        assert!(!is_low_signal_title("Build v0.4.0-rc3"));
        assert!(is_low_signal_title("开始"));
        assert!(is_low_signal_title("开始，完成后不急着交付，自我进行 3 轮迭代优化。"));
        assert!(is_low_signal_title("继续, 检查前端"));
    }
}
