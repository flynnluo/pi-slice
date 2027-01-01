use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::native::transcript::parse_rfc3339_ms;
use crate::util;

const SYNC_TIMEOUT: Duration = Duration::from_millis(800);
const SYNC_LIST_TIMEOUT: Duration = Duration::from_millis(2500);
const ASYNC_TIMEOUT: Duration = Duration::from_millis(3000);
const MAX_HTTP_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Non-secret metadata fetched from Antigravity's local `ConversationService`.
/// CSRF tokens are read solely from process env in memory and NEVER persisted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteConversationMeta {
    pub id: String,
    pub title: Option<String>,
    pub parent_conversation_id: Option<String>,
    pub run_state: Option<String>,
    pub updated_at: i64,
    pub pinned: bool,
    pub archived: bool,
}

/// Resolves `host:port` and sorts IPv4 addresses ahead of IPv6 so loopback calls on macOS
/// hit Antigravity LS's IPv4 listener immediately instead of failing on `[::1]`.
pub(crate) fn resolve_addrs_ipv4_first(addr: &str) -> Vec<SocketAddr> {
    let Ok(iter) = addr.to_socket_addrs() else {
        return Vec::new();
    };
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for sock in iter {
        if sock.is_ipv4() {
            v4.push(sock);
        } else {
            v6.push(sock);
        }
    }
    v4.extend(v6);
    v4
}

fn connect_sync_ipv4_first(addr: &str, timeout: Duration) -> Option<TcpStream> {
    for sock in resolve_addrs_ipv4_first(addr) {
        if let Ok(stream) = TcpStream::connect_timeout(&sock, timeout) {
            let _ = stream.set_read_timeout(Some(timeout));
            let _ = stream.set_write_timeout(Some(timeout));
            return Some(stream);
        }
    }
    None
}

fn read_ls_env() -> Option<(String, String)> {
    let addr = std::env::var("ANTIGRAVITY_LS_ADDRESS").ok()?;
    let token = std::env::var("ANTIGRAVITY_CSRF_TOKEN").ok()?;
    let addr = addr.trim();
    let token = token.trim();
    if addr.is_empty() || token.is_empty() {
        return None;
    }
    let clean_addr = addr
        .strip_prefix("http://")
        .or_else(|| addr.strip_prefix("https://"))
        .unwrap_or(addr)
        .trim_end_matches('/')
        .to_string();
    if clean_addr.is_empty() || clean_addr.contains('/') {
        return None;
    }
    Some((clean_addr, token.to_string()))
}

fn build_http_request(host: &str, path: &str, csrf_token: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {host}\r\n\
         Content-Type: application/json\r\n\
         Connect-Protocol-Version: 1\r\n\
         x-antigravity-csrf-token: {csrf_token}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len()
    )
}

fn decode_chunked(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let rel_end = raw[pos..].windows(2).position(|w| w == b"\r\n")?;
        let size_line = std::str::from_utf8(&raw[pos..pos + rel_end]).ok()?.trim();
        let size_hex = size_line.split(';').next()?.trim();
        let chunk_len = usize::from_str_radix(size_hex, 16).ok()?;
        pos += rel_end + 2;
        if chunk_len == 0 {
            return Some(out);
        }
        if pos + chunk_len > raw.len() || out.len() + chunk_len > MAX_HTTP_BODY_BYTES {
            return None;
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len;
        if raw.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        } else {
            return None;
        }
    }
    Some(out)
}

fn parse_http_json_response(raw: &[u8]) -> Option<Value> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let header_bytes = &raw[..split];
    let body_bytes = &raw[split + 4..];
    let header_str = std::str::from_utf8(header_bytes).ok()?;
    let status_line = header_str.lines().next()?;
    let mut parts = status_line.split_whitespace();
    let _http = parts.next()?;
    let code: u16 = parts.next()?.parse().ok()?;
    if !(200..300).contains(&code) {
        return None;
    }

    let is_chunked = header_str.lines().skip(1).any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });

    if is_chunked {
        let decoded = decode_chunked(body_bytes)?;
        serde_json::from_slice::<Value>(&decoded).ok()
    } else {
        serde_json::from_slice::<Value>(body_bytes).ok()
    }
}

fn parse_conversation_object(obj: &Value) -> Option<RemoteConversationMeta> {
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let title = obj
        .get("annotations")
        .and_then(|a| a.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            obj.get("state")
                .and_then(|s| s.get("summary"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(|s| util::truncate_chars(s, 80));

    let parent_conversation_id = obj
        .get("metadata")
        .and_then(|m| m.get("parentConversationId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let run_state = obj
        .get("state")
        .and_then(|s| s.get("runState"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let updated_at = obj
        .get("state")
        .and_then(|s| s.get("updateTime"))
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .or_else(|| {
            obj.get("metadata")
                .and_then(|m| m.get("createTime"))
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_ms)
        })
        .unwrap_or(0);

    let pinned = obj
        .get("annotations")
        .and_then(|a| a.get("pinned"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let archived = obj
        .get("annotations")
        .and_then(|a| a.get("archived"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Some(RemoteConversationMeta {
        id,
        title,
        parent_conversation_id,
        run_state,
        updated_at,
        pinned,
        archived,
    })
}

/// Synchronously queries `ConversationService/GetConversation` (bounded 350ms timeout, fail-open).
/// Used by the stateless lifecycle hook binary to enrich `hint.json` without persisting tokens.
pub fn get_conversation_sync(conv_id: &str) -> Option<RemoteConversationMeta> {
    let trimmed = conv_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (addr, token) = read_ls_env()?;
    let mut stream = connect_sync_ipv4_first(&addr, SYNC_TIMEOUT)?;

    let body = json!({ "conversationId": trimmed }).to_string();
    let req = build_http_request(
        &addr,
        "/product.v1.ConversationService/GetConversation",
        &token,
        &body,
    );
    stream.write_all(req.as_bytes()).ok()?;
    let _ = stream.flush();

    let mut resp = Vec::new();
    let mut limited = stream.take(MAX_HTTP_BODY_BYTES as u64);
    limited.read_to_end(&mut resp).ok()?;

    let val = parse_http_json_response(&resp)?;
    let conv_obj = val.get("conversation").unwrap_or(&val);
    parse_conversation_object(conv_obj)
}

/// Synchronously queries `ConversationService/ListConversations` for top-level conversations
/// (including archived ones so callers can distinguish live vs archived vs deleted). Returns `None`
/// when env is missing or the LS API is unreachable (distinguishing unreachable from `Some(vec![])`).
pub fn list_top_level_conversations_sync(page_size: usize) -> Option<Vec<RemoteConversationMeta>> {
    let (addr, token) = read_ls_env()?;
    let mut stream = connect_sync_ipv4_first(&addr, SYNC_LIST_TIMEOUT)?;
    let clamped = page_size.clamp(1, 100);
    let body = json!({
        "pageSize": clamped,
        "parentConversationId": "",
        "includeArchived": true
    })
    .to_string();
    let req = build_http_request(
        &addr,
        "/product.v1.ConversationService/ListConversations",
        &token,
        &body,
    );
    stream.write_all(req.as_bytes()).ok()?;
    let _ = stream.flush();

    let mut resp = Vec::new();
    let mut limited = stream.take(MAX_HTTP_BODY_BYTES as u64);
    limited.read_to_end(&mut resp).ok()?;

    let val = parse_http_json_response(&resp)?;
    let arr = val.get("conversations").and_then(Value::as_array)?;
    Some(
        arr.iter()
            .filter_map(parse_conversation_object)
            .filter(|c| c.parent_conversation_id.is_none())
            .collect(),
    )
}

/// Asynchronously queries `ConversationService/ListConversations` for top-level conversations
/// (including archived ones; bounded 1500ms timeout). Returns `None` when unreachable / env missing.
pub async fn list_top_level_conversations_async(
    page_size: usize,
) -> Option<Vec<RemoteConversationMeta>> {
    let (addr, token) = read_ls_env()?;
    let clamped = page_size.clamp(1, 100);
    let body = json!({
        "pageSize": clamped,
        "parentConversationId": "",
        "includeArchived": true
    })
    .to_string();
    let req = build_http_request(
        &addr,
        "/product.v1.ConversationService/ListConversations",
        &token,
        &body,
    );

    let addrs = resolve_addrs_ipv4_first(&addr);
    if addrs.is_empty() {
        return None;
    }

    let result = tokio::time::timeout(ASYNC_TIMEOUT, async move {
        let mut connected = None;
        for sock in addrs {
            if let Ok(s) = tokio::net::TcpStream::connect(sock).await {
                connected = Some(s);
                break;
            }
        }
        let mut stream = connected?;
        stream.write_all(req.as_bytes()).await.ok()?;
        stream.flush().await.ok()?;
        let mut resp = Vec::new();
        let mut limited = stream.take(MAX_HTTP_BODY_BYTES as u64);
        limited.read_to_end(&mut resp).await.ok()?;
        parse_http_json_response(&resp)
    })
    .await;

    let Ok(Some(val)) = result else {
        return None;
    };
    let arr = val.get("conversations").and_then(Value::as_array)?;
    Some(
        arr.iter()
            .filter_map(parse_conversation_object)
            .filter(|c| c.parent_conversation_id.is_none())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_length_and_chunked_responses() {
        let raw_plain = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"conversation\":{\"id\":\"c-1\",\"annotations\":{\"title\":\"Paper 1\",\"pinned\":true},\"metadata\":{},\"state\":{\"runState\":\"RUN_STATE_RUNNING\",\"updateTime\":\"2026-12-30T17:00:00Z\"}}}";
        let val = parse_http_json_response(raw_plain).unwrap();
        let meta = parse_conversation_object(val.get("conversation").unwrap()).unwrap();
        assert_eq!(meta.id, "c-1");
        assert_eq!(meta.title.as_deref(), Some("Paper 1"));
        assert_eq!(meta.run_state.as_deref(), Some("RUN_STATE_RUNNING"));
        assert!(meta.pinned);
        assert!(!meta.archived);
        assert!(meta.parent_conversation_id.is_none());
        assert!(meta.updated_at > 0);

        let body = b"{\"conversations\":[{\"id\":\"top\",\"annotations\":{\"archived\":true},\"state\":{\"summary\":\"Top summary\"}}]}";
        let chunked = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            body.len(),
            std::str::from_utf8(body).unwrap()
        );
        let cval = parse_http_json_response(chunked.as_bytes()).unwrap();
        let list = cval.get("conversations").and_then(Value::as_array).unwrap();
        assert_eq!(list.len(), 1);
        let m2 = parse_conversation_object(&list[0]).unwrap();
        assert_eq!(m2.title.as_deref(), Some("Top summary"));
        assert!(!m2.pinned);
        assert!(m2.archived);
    }

    #[test]
    fn resolve_addrs_puts_ipv4_before_ipv6() {
        let addrs = resolve_addrs_ipv4_first("localhost:57168");
        assert!(!addrs.is_empty());
        let first_v6 = addrs.iter().position(|a| a.is_ipv6());
        let last_v4 = addrs.iter().rposition(|a| a.is_ipv4());
        if let (Some(v4_i), Some(v6_i)) = (last_v4, first_v6) {
            assert!(v4_i < v6_i, "expected IPv4 before IPv6, got {addrs:?}");
        }
    }

    #[test]
    fn rejects_non_2xx_http_responses() {
        let raw = b"HTTP/1.1 403 Forbidden\r\n\r\n{\"error\":\"denied\"}";
        assert!(parse_http_json_response(raw).is_none());
    }
}
