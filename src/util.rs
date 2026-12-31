use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::domain::ProviderBrand;

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);
static UUID_STATE: Mutex<(u64, u16)> = Mutex::new((0, 0));
static OVERRIDE_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Returns the current effective Unix user ID (`0` on non-Unix targets).
pub fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: geteuid is always safe to call and has no preconditions.
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Returns the current Unix timestamp in milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Computes a deterministic 64-bit FNV-1a lowercase hex digest.
pub fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn fill_random_bytes(buf: &mut [u8]) {
    #[cfg(unix)]
    if let Ok(mut f) = File::open("/dev/urandom") {
        if f.read_exact(buf).is_ok() {
            return;
        }
    }

    // Portable fallback PRNG (xorshift64*) if /dev/urandom is unavailable.
    let mut seed = (now_ms() as u64)
        ^ (u64::from(std::process::id()).wrapping_mul(0x9e3779b97f4a7c15))
        ^ TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed).wrapping_mul(0xbf58476d1ce4e5b9);
    if seed == 0 {
        seed = 0x2545f4914f6cdd1d;
    }
    for chunk in buf.chunks_mut(8) {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        let out = seed.wrapping_mul(0x2545f4914f6cdd1d).to_be_bytes();
        for (dst, src) in chunk.iter_mut().zip(out.iter()) {
            *dst = *src;
        }
    }
}

/// Generates a cryptographically random lowercase hexadecimal token of `num_bytes` bytes.
pub fn random_hex_token(num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    fill_random_bytes(&mut bytes);
    let mut out = String::with_capacity(num_bytes * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Generates a monotonically ordered RFC 9562 UUIDv7 string.
pub fn uuid_v7() -> String {
    let mut rand = [0u8; 10];
    fill_random_bytes(&mut rand);

    let (ts_ms, seq_12) = {
        let mut guard = UUID_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms().max(0) as u64;
        if now > guard.0 {
            guard.0 = now;
            // Seed sub-millisecond counter in lower half of 12-bit space to leave headroom.
            guard.1 = ((u16::from(rand[0]) << 8) | u16::from(rand[1])) & 0x07ff;
        } else {
            guard.1 = guard.1.wrapping_add(1) & 0x0fff;
            if guard.1 == 0 {
                guard.0 = guard.0.saturating_add(1);
            }
        }
        (guard.0, guard.1)
    };

    let mut bytes = [0u8; 16];
    // 48-bit big-endian Unix timestamp in milliseconds
    bytes[0] = ((ts_ms >> 40) & 0xff) as u8;
    bytes[1] = ((ts_ms >> 32) & 0xff) as u8;
    bytes[2] = ((ts_ms >> 24) & 0xff) as u8;
    bytes[3] = ((ts_ms >> 16) & 0xff) as u8;
    bytes[4] = ((ts_ms >> 8) & 0xff) as u8;
    bytes[5] = (ts_ms & 0xff) as u8;
    // Version 7 (0111) + 12-bit monotonic rand_a
    bytes[6] = 0x70 | (((seq_12 >> 8) & 0x0f) as u8);
    bytes[7] = (seq_12 & 0xff) as u8;
    // Variant 10xx + 62-bit rand_b
    bytes[8] = (rand[2] & 0x3f) | 0x80;
    bytes[9..16].copy_from_slice(&rand[3..10]);

    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

/// Sanitizes an arbitrary identifier into a safe path/file-stem component.
///
/// Only ASCII alphanumerics, `-`, and `_` are kept (`.` is avoided to prevent traversal
/// and hidden-file issues). Overlong or sanitized-away identifiers get a deterministic
/// FNV-1a suffix so distinct raw inputs do not collide.
pub fn sanitize_id(raw: &str) -> String {
    const MAX_LEN: usize = 80;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "default".to_string();
    }

    let mut clean = String::with_capacity(trimmed.len().min(MAX_LEN));
    let mut prev_sep = false;
    let mut altered = false;

    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            clean.push(ch);
            prev_sep = false;
        } else if ch == '-' || ch == '_' {
            if !clean.is_empty() && !prev_sep {
                clean.push(ch);
                prev_sep = true;
            } else {
                altered = true;
            }
        } else {
            altered = true;
            if !clean.is_empty() && !prev_sep {
                clean.push('_');
                prev_sep = true;
            }
        }
    }

    while clean.ends_with('_') || clean.ends_with('-') {
        clean.pop();
        altered = true;
    }

    if clean.is_empty() {
        return format!("id_{}", &fnv1a_hex(trimmed)[..12]);
    }

    if clean.len() > MAX_LEN {
        clean.truncate(MAX_LEN - 13);
        while clean.ends_with('_') || clean.ends_with('-') {
            clean.pop();
        }
        let hash = fnv1a_hex(trimmed);
        return format!("{clean}_{}", &hash[..12]);
    }

    if altered {
        // Keep clean readable prefix and attach a short hash when unsafe characters were replaced.
        let hash = fnv1a_hex(trimmed);
        let max_prefix = MAX_LEN - 9;
        if clean.len() > max_prefix {
            clean.truncate(max_prefix);
            while clean.ends_with('_') || clean.ends_with('-') {
                clean.pop();
            }
        }
        return format!("{clean}_{}", &hash[..8]);
    }

    clean
}

/// Creates a directory (and any missing parents) with `0o700` permissions on Unix.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !dir.exists() {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Atomically writes `bytes` to `path` via a sibling temp file, enforcing `0o700` on
/// created parent directories and `0o600` on the output file on Unix.
pub fn atomic_write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    ensure_private_dir(parent)?;

    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.flush()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

fn split_provider_and_model(model_spec: &str) -> (&str, &str) {
    let trimmed = model_spec.trim();
    match trimmed.split_once('/') {
        Some((provider, model)) => (provider.trim(), model.trim()),
        None => ("", trimmed),
    }
}

fn is_openai_reasoning_series(model_lower: &str) -> bool {
    for prefix in ["o1", "o3", "o4"] {
        if model_lower == prefix
            || model_lower.starts_with(&format!("{prefix}-"))
            || model_lower.starts_with(&format!("{prefix}_"))
            || model_lower.starts_with(&format!("{prefix}."))
        {
            return true;
        }
    }
    false
}

/// Classifies a model or `provider/model` string into its `ProviderBrand`.
pub fn classify_brand(model_spec: &str) -> ProviderBrand {
    let lower = model_spec.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return ProviderBrand::Other;
    }

    let (provider, model) = split_provider_and_model(&lower);

    // Check explicit model family tokens first (handles aggregators like openrouter/anthropic/...).
    if model.contains("gemini") || model.contains("gemma") {
        return ProviderBrand::Gemini;
    }
    if model.contains("claude")
        || model.contains("sonnet")
        || model.contains("opus")
        || model.contains("haiku")
    {
        return ProviderBrand::Claude;
    }
    if model.contains("deepseek") {
        return ProviderBrand::Deepseek;
    }
    if model.contains("qwen") || model.contains("qwq") {
        return ProviderBrand::Qwen;
    }
    if model.contains("kimi") || model.contains("moonshot") {
        return ProviderBrand::Kimi;
    }
    if model.contains("grok") {
        return ProviderBrand::Grok;
    }
    if model.contains("llama") {
        return ProviderBrand::Meta;
    }
    if model.contains("mimo") || model.contains("xiaomi") {
        return ProviderBrand::Xiaomi;
    }
    if model.contains("glm") || model.contains("chatglm") || model.contains("zhipu") {
        return ProviderBrand::Glm;
    }
    if model.contains("minimax") || model.contains("abab") {
        return ProviderBrand::Minimax;
    }
    if model.contains("mistral")
        || model.contains("mixtral")
        || model.contains("codestral")
        || model.contains("devstral")
        || model.contains("pixtral")
    {
        return ProviderBrand::Mistral;
    }
    if model.contains("gpt")
        || model.contains("codex")
        || model.contains("chatgpt")
        || is_openai_reasoning_series(model)
    {
        return ProviderBrand::Openai;
    }

    // Fall back to provider name when model id is generic or input is a bare provider ID.
    let prov = if provider.is_empty() { model } else { provider };
    if prov.contains("openai") || prov.contains("azure-openai") {
        return ProviderBrand::Openai;
    }
    if prov.contains("google") || prov.contains("gemini") || prov.contains("vertex") {
        return ProviderBrand::Gemini;
    }
    if prov.contains("anthropic") || prov.contains("claude") {
        return ProviderBrand::Claude;
    }
    if prov.contains("deepseek") {
        return ProviderBrand::Deepseek;
    }
    if prov.contains("qwen") || prov.contains("dashscope") || prov.contains("alibaba") {
        return ProviderBrand::Qwen;
    }
    if prov.contains("moonshot") || prov.contains("kimi") {
        return ProviderBrand::Kimi;
    }
    if prov == "xai" || prov == "x-ai" || prov.contains("grok") {
        return ProviderBrand::Grok;
    }
    if prov == "meta" || prov.contains("meta-llama") {
        return ProviderBrand::Meta;
    }
    if prov.contains("xiaomi") || prov.contains("mimo") {
        return ProviderBrand::Xiaomi;
    }
    if prov.contains("zhipu")
        || prov.contains("glm")
        || prov.contains("bigmodel")
        || prov == "zai"
        || prov == "z.ai"
        || prov.starts_with("zai-")
    {
        return ProviderBrand::Glm;
    }
    if prov.contains("minimax") {
        return ProviderBrand::Minimax;
    }
    if prov.contains("mistral") {
        return ProviderBrand::Mistral;
    }

    ProviderBrand::Other
}

/// Derives the pure model-family `@handle` slug (`gpt`, `gemini`, `claude`, `deepseek`,
/// `qwen`, `kimi`, `grok`, `llama`, or a cleaned custom token / `"pi"`).
pub fn derive_family_slug(model_spec: Option<&str>) -> String {
    let Some(raw) = model_spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return "pi".to_string();
    };

    match classify_brand(raw) {
        ProviderBrand::Openai => "gpt".to_string(),
        ProviderBrand::Gemini => "gemini".to_string(),
        ProviderBrand::Claude => "claude".to_string(),
        ProviderBrand::Deepseek => "deepseek".to_string(),
        ProviderBrand::Qwen => "qwen".to_string(),
        ProviderBrand::Kimi => "kimi".to_string(),
        ProviderBrand::Grok => "grok".to_string(),
        ProviderBrand::Meta => "llama".to_string(),
        ProviderBrand::Xiaomi => "mimo".to_string(),
        ProviderBrand::Glm => "glm".to_string(),
        ProviderBrand::Minimax => "minimax".to_string(),
        ProviderBrand::Mistral => "mistral".to_string(),
        ProviderBrand::Other => {
            let (_, model) = split_provider_and_model(raw);
            let target = if model.is_empty() { raw } else { model };
            let token = target
                .split(|c: char| !c.is_ascii_alphanumeric())
                .find(|seg| seg.chars().any(|c| c.is_ascii_alphabetic()))
                .unwrap_or("pi")
                .to_ascii_lowercase();
            let trimmed: String = token.chars().take(16).collect();
            if trimmed.is_empty() {
                "pi".to_string()
            } else {
                trimmed
            }
        }
    }
}

/// Produces a concise human-readable model label (strips provider prefix and noisy
/// trailing preview/date tags where present).
pub fn short_model_label(model_spec: &str) -> String {
    let trimmed = model_spec.trim();
    if trimmed.is_empty() {
        return "default".to_string();
    }
    // Strip leading provider prefix(es), keeping the final path segment.
    let mut name = trimmed.rsplit('/').next().unwrap_or(trimmed).to_string();

    // Trim trailing `-latest`
    if let Some(stripped) = name.strip_suffix("-latest") {
        if !stripped.is_empty() {
            name = stripped.to_string();
        }
    }

    // Trim trailing 8-digit date suffix like `-20250514`
    if name.len() > 9 {
        let split_at = name.len() - 9;
        if name.as_bytes()[split_at] == b'-'
            && name[split_at + 1..].bytes().all(|b| b.is_ascii_digit())
        {
            name.truncate(split_at);
        }
    }

    // Trim `-preview-...` or `-preview`
    if let Some(idx) = name.find("-preview") {
        if idx > 0 {
            name.truncate(idx);
        }
    }

    name
}

/// Sanitizes leaked XML `<tool_call><function=NAME><parameter=KEY>VAL...</parameter></function></tool_call>`
/// fragments into compact readable text for overview/history previews.
pub fn sanitize_xml_tool_calls(input: &str) -> String {
    if !input.contains("<tool_call>") {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<tool_call>") {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + "<tool_call>".len()..];
        let (chunk, remainder) = match after_start.find("</tool_call>") {
            Some(end) => (&after_start[..end], &after_start[end + "</tool_call>".len()..]),
            None => (after_start, ""),
        };
        let summary = summarize_xml_tool_call(chunk);
        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        out.push_str(&summary);
        rest = remainder;
    }
    out.push_str(rest);
    out
}

fn summarize_xml_tool_call(inner: &str) -> String {
    let fn_name = inner
        .find("<function=")
        .and_then(|pos| {
            let after = &inner[pos + "<function=".len()..];
            let end = after.find('>')?;
            let name = after[..end].trim();
            (!name.is_empty()).then_some(name)
        })
        .unwrap_or("tool");
    let first_param = inner.find("<parameter=").and_then(|pos| {
        let after = &inner[pos + "<parameter=".len()..];
        let gt = after.find('>')?;
        let val_start = &after[gt + 1..];
        let val_end = val_start
            .find("</parameter>")
            .or_else(|| val_start.find("</function>"))
            .unwrap_or(val_start.len());
        let val = val_start[..val_end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        (!val.is_empty()).then_some(val)
    });
    match first_param {
        Some(val) => format!("Attempted {fn_name}: {}", truncate_chars(&val, 90)),
        None => format!("Attempted {fn_name}"),
    }
}

/// Strips Markdown formatting (`###`, `**`, `__`, `` ` ``, horizontal rules, fences,
/// list/quote prefixes, leaked `<tool_call>` XML, and `[label](url)` links) into a clean single-line snippet.
/// Also unwraps JSON-quoted strings, decodes literal `\n` / `\r\n` / `\t` escapes, skips bare
/// fenced-code language tags, and preserves snake_case identifiers (`is_plugin_install_dir`).
pub fn clean_markdown_snippet(raw: &str, max_chars: usize) -> String {
    let unwrapped = unwrap_escaped_snippet_text(raw);
    let sanitized = sanitize_xml_tool_calls(&unwrapped);
    let mut cleaned = String::with_capacity(sanitized.len().min(max_chars.saturating_mul(2)));
    let mut skipped_lang_header = false;
    for line in sanitized.lines() {
        let mut s = line.trim();
        if s.is_empty() || s.starts_with("```") {
            continue;
        }
        // Skip bare code-fence language markers (e.g. `yaml`, `json`) at the very start.
        if cleaned.is_empty() && !skipped_lang_header {
            let lower = s.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "yaml" | "yml" | "json" | "toml" | "markdown" | "md" | "sh" | "bash" | "text"
            ) {
                skipped_lang_header = true;
                continue;
            }
        }
        // Skip horizontal rules like `---`, `***`, `___`.
        if s.len() >= 3
            && s.chars()
                .all(|c| matches!(c, '-' | '*' | '_' | ' ' | '\t'))
        {
            continue;
        }
        s = s.trim_start_matches('#').trim_start();
        s = s.trim_start_matches(['-', '*', '>']).trim_start();
        if s.is_empty() {
            continue;
        }
        // Strip standalone inline divider tokens like `---`; keep single `_` inside identifiers.
        let plain = strip_markdown_links(s)
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        let mut line_buf = String::new();
        for token in plain.split_whitespace() {
            if token.len() >= 3 && token.chars().all(|c| matches!(c, '-' | '*')) {
                continue;
            }
            if !line_buf.is_empty() {
                line_buf.push(' ');
            }
            line_buf.push_str(token);
        }
        if !line_buf.is_empty() {
            if !cleaned.is_empty() {
                let ends_terminal = cleaned.chars().last().is_some_and(|c| {
                    matches!(
                        c,
                        '.' | '!' | '?' | '。' | '！' | '？' | ':' | '：' | ';' | '；' | '—' | '–' | '-'
                    )
                });
                if ends_terminal {
                    cleaned.push(' ');
                } else {
                    cleaned.push_str(" — ");
                }
            }
            cleaned.push_str(&line_buf);
        }
        if cleaned.chars().count() >= max_chars.saturating_add(16) {
            break;
        }
    }
    truncate_chars(&cleaned, max_chars)
}

fn unwrap_escaped_snippet_text(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        if let Ok(decoded) = serde_json::from_str::<String>(&s) {
            s = decoded;
        } else {
            s = s[1..s.len() - 1].to_string();
        }
    }
    if s.contains("\\n") || s.contains("\\r\\n") {
        s = s
            .replace("\\r\\n", "\n")
            .replace("\\n", "\n")
            .replace("\\t", " ")
            .replace("\\\"", "\"");
    }
    s
}

fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open_b) = rest.find('[') {
        out.push_str(&rest[..open_b]);
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let label = &after_open[..close_b];
            let after_mid = &after_open[close_b + 2..];
            if let Some(close_p) = after_mid.find(')') {
                out.push_str(label);
                rest = &after_mid[close_p + 1..];
                continue;
            }
        }
        out.push('[');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

/// UTF-8 safe character-boundary truncation appending `"…"` when shortened.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() {
        return prefix;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut shortened: String = prefix.chars().take(max_chars - 1).collect();
    while shortened.ends_with(char::is_whitespace) {
        shortened.pop();
    }
    shortened.push('…');
    shortened
}

pub fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    let val = env::var(key).ok()?;
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed.starts_with("${") {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

/// Normalizes a CLI `--data-dir` value, ignoring empty strings or unexpanded `${...}` placeholders.
pub fn normalize_override_data_dir(path: &Path) -> Option<PathBuf> {
    match path.to_str() {
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed.starts_with("${") {
                None
            } else {
                Some(PathBuf::from(trimmed))
            }
        }
        None => {
            if path.as_os_str().is_empty() {
                None
            } else {
                Some(path.to_path_buf())
            }
        }
    }
}

/// Sets an explicit process-wide data directory override (e.g. from `--data-dir=...`).
pub fn set_override_data_dir(path: impl Into<PathBuf>) {
    let candidate = path.into();
    if let Some(valid) = normalize_override_data_dir(&candidate) {
        let _ = OVERRIDE_DATA_DIR.set(valid);
    }
}

/// Resolves the persistent plugin data directory (`${PLUGIN_DATA}`).
pub fn resolve_plugin_data_dir() -> PathBuf {
    if let Some(dir) = OVERRIDE_DATA_DIR.get() {
        return dir.clone();
    }
    if let Some(dir) = non_empty_env_path("PI_SLICE_DATA_DIR") {
        return dir;
    }
    if let Some(dir) = non_empty_env_path("PLUGIN_DATA") {
        return dir;
    }
    if let Some(xdg) = non_empty_env_path("XDG_DATA_HOME") {
        return xdg.join("pi-slice");
    }
    if let Some(home) = home_dir() {
        return home.join(".local").join("share").join("pi-slice");
    }
    PathBuf::from("/tmp/pi-slice-data")
}

/// Resolves the local `pi` binary path:
/// `PI_BIN` -> `~/.local/node/bin/pi` -> `~/.local/bin/pi` -> `pi` on `PATH`.
pub fn resolve_pi_bin() -> PathBuf {
    if let Some(explicit) = non_empty_env_path("PI_BIN") {
        return explicit;
    }
    if let Some(home) = home_dir() {
        let local_node = home.join(".local").join("node").join("bin").join("pi");
        if local_node.is_file() {
            return local_node;
        }
        let local_bin = home.join(".local").join("bin").join("pi");
        if local_bin.is_file() {
            return local_bin;
        }
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("pi");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from("pi")
}

/// Resolves `pi` user `settings.json` path:
/// `PI_SLICE_SETTINGS_PATH` -> `PI_CODING_AGENT_DIR/settings.json` -> `~/.pi/agent/settings.json`.
pub fn resolve_pi_settings_path() -> PathBuf {
    if let Some(explicit) = non_empty_env_path("PI_SLICE_SETTINGS_PATH") {
        return explicit;
    }
    if let Some(agent_dir) = non_empty_env_path("PI_CODING_AGENT_DIR") {
        return agent_dir.join("settings.json");
    }
    if let Some(home) = home_dir() {
        return home.join(".pi").join("agent").join("settings.json");
    }
    PathBuf::from(".pi/agent/settings.json")
}

/// Resolves the local `pi` sessions directory:
/// `PI_SESSIONS_DIR` -> `PI_CODING_AGENT_SESSION_DIR` -> `~/.pi/agent/sessions`.
pub fn resolve_pi_sessions_dir() -> PathBuf {
    if let Some(explicit) = non_empty_env_path("PI_SESSIONS_DIR") {
        return explicit;
    }
    if let Some(agent_sessions) = non_empty_env_path("PI_CODING_AGENT_SESSION_DIR") {
        return agent_sessions;
    }
    if let Some(home) = home_dir() {
        return home.join(".pi").join("agent").join("sessions");
    }
    PathBuf::from(".pi/agent/sessions")
}

/// Returns a `PATH` string with `~/.local/node/bin` and `~/.local/bin` prepended (deduplicated).
pub fn enhanced_child_path() -> String {
    let mut entries: Vec<PathBuf> = Vec::new();
    if let Some(home) = home_dir() {
        entries.push(home.join(".local").join("node").join("bin"));
        entries.push(home.join(".local").join("bin"));
    }
    if let Some(existing) = env::var_os("PATH") {
        for dir in env::split_paths(&existing) {
            if !entries.iter().any(|e| e == &dir) {
                entries.push(dir);
            }
        }
    }
    env::join_paths(entries)
        .map(|os| os.to_string_lossy().into_owned())
        .unwrap_or_else(|_| env::var("PATH").unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_v7_format_version_variant_and_monotonicity() {
        let mut prev = String::new();
        for _ in 0..64 {
            let id = uuid_v7();
            assert_eq!(id.len(), 36);
            let parts: Vec<&str> = id.split('-').collect();
            assert_eq!(parts.len(), 5);
            assert_eq!(parts[0].len(), 8);
            assert_eq!(parts[1].len(), 4);
            assert_eq!(parts[2].len(), 4);
            assert_eq!(parts[3].len(), 4);
            assert_eq!(parts[4].len(), 12);
            assert!(parts[2].starts_with('7'), "expected version 7 nibble in {id}");
            let variant = parts[3].chars().next().unwrap();
            assert!(
                matches!(variant, '8' | '9' | 'a' | 'b'),
                "expected RFC 9562 variant nibble in {id}"
            );
            if !prev.is_empty() {
                assert!(id > prev, "expected monotonic ordering: {prev} < {id}");
            }
            prev = id;
        }
    }

    #[test]
    fn classify_brand_covers_all_families() {
        assert_eq!(classify_brand("openai/gpt-5"), ProviderBrand::Openai);
        assert_eq!(classify_brand("openai/gpt-5.2-codex"), ProviderBrand::Openai);
        assert_eq!(classify_brand("o3"), ProviderBrand::Openai);
        assert_eq!(classify_brand("o4-mini"), ProviderBrand::Openai);
        assert_eq!(classify_brand("google/gemini-2.5-pro"), ProviderBrand::Gemini);
        assert_eq!(classify_brand("anthropic/claude-sonnet-4-5"), ProviderBrand::Claude);
        assert_eq!(classify_brand("opus-4"), ProviderBrand::Claude);
        assert_eq!(classify_brand("deepseek/deepseek-r1"), ProviderBrand::Deepseek);
        assert_eq!(classify_brand("alibaba/qwen-2.5-coder"), ProviderBrand::Qwen);
        assert_eq!(classify_brand("moonshot/kimi-k2"), ProviderBrand::Kimi);
        assert_eq!(classify_brand("xai/grok-3"), ProviderBrand::Grok);
        assert_eq!(classify_brand("meta/llama-4-scout"), ProviderBrand::Meta);
        assert_eq!(classify_brand("xiaomi-token-plan-cn/MiMo-V2.6-Pro"), ProviderBrand::Xiaomi);
        assert_eq!(classify_brand("zhipu/glm-4.5"), ProviderBrand::Glm);
        assert_eq!(classify_brand("minimax/minimax-m1"), ProviderBrand::Minimax);
        assert_eq!(classify_brand("mistral/mistral-large"), ProviderBrand::Mistral);
        assert_eq!(classify_brand("custom/my-local-model"), ProviderBrand::Other);

        // Bare provider IDs (used by /login and /logout)
        assert_eq!(classify_brand("google"), ProviderBrand::Gemini);
        assert_eq!(classify_brand("google-ai-ultra"), ProviderBrand::Gemini);
        assert_eq!(classify_brand("google-vertex"), ProviderBrand::Gemini);
        assert_eq!(classify_brand("anthropic"), ProviderBrand::Claude);
        assert_eq!(classify_brand("openai"), ProviderBrand::Openai);
        assert_eq!(classify_brand("openai-codex"), ProviderBrand::Openai);
        assert_eq!(classify_brand("deepseek"), ProviderBrand::Deepseek);
        assert_eq!(classify_brand("qwen-token-plan-cn"), ProviderBrand::Qwen);
        assert_eq!(classify_brand("kimi-coding"), ProviderBrand::Kimi);
        assert_eq!(classify_brand("moonshotai"), ProviderBrand::Kimi);
        assert_eq!(classify_brand("xai"), ProviderBrand::Grok);
        assert_eq!(classify_brand("meta"), ProviderBrand::Meta);
        assert_eq!(classify_brand("xiaomi-token-plan-cn"), ProviderBrand::Xiaomi);
        assert_eq!(classify_brand("zai"), ProviderBrand::Glm);
        assert_eq!(classify_brand("zai-coding-cn"), ProviderBrand::Glm);
        assert_eq!(classify_brand("minimax-cn"), ProviderBrand::Minimax);
        assert_eq!(classify_brand("mistral"), ProviderBrand::Mistral);
    }

    #[test]
    fn clean_markdown_snippet_strips_noise() {
        assert_eq!(
            clean_markdown_snippet(
                "### 3. **Audit** (`src/lib.rs`) --- see [docs](https://example.com)\n```\ncode\n```",
                80
            ),
            "3. Audit (src/lib.rs) see docs — code"
        );
        assert_eq!(
            clean_markdown_snippet("# Summary\n---\n__Done__ with `foo`", 80),
            "Summary — Done with foo"
        );
        assert_eq!(
            clean_markdown_snippet("Done.\nNext line", 80),
            "Done. Next line"
        );
        assert_eq!(
            clean_markdown_snippet(
                "<tool_call><function=bash><parameter=command>cd /repo && git status --short</parameter></function></tool_call>",
                80
            ),
            "Attempted bash: cd /repo && git status --short"
        );
        assert_eq!(
            clean_markdown_snippet(
                "<tool_call><function=bash><parameter=command>echo hi",
                80
            ),
            "Attempted bash: echo hi"
        );
        assert_eq!(
            clean_markdown_snippet(
                "\"### Pre-Lock Certification Audit — foo\\n\\nAudit conducted\"",
                80
            ),
            "Pre-Lock Certification Audit — foo — Audit conducted"
        );
        assert_eq!(
            clean_markdown_snippet(
                "\"yaml\\ngroup: stage6\\nsource: critic\\n\\n## Verdict: OK\"",
                80
            ),
            "group: stage6 — source: critic — Verdict: OK"
        );
        assert_eq!(
            clean_markdown_snippet(
                "Guard predicate — is_plugin_install_dir (src/mcp/mod.rs)",
                80
            ),
            "Guard predicate — is_plugin_install_dir (src/mcp/mod.rs)"
        );
    }

    #[test]
    fn derive_family_slug_maps_pure_family_handles() {
        assert_eq!(derive_family_slug(Some("openai/gpt-5")), "gpt");
        assert_eq!(derive_family_slug(Some("openai/codex-mini")), "gpt");
        assert_eq!(derive_family_slug(Some("o3-pro")), "gpt");
        assert_eq!(derive_family_slug(Some("google/gemini-2.5-pro")), "gemini");
        assert_eq!(derive_family_slug(Some("anthropic/claude-sonnet-4")), "claude");
        assert_eq!(derive_family_slug(Some("haiku-3.5")), "claude");
        assert_eq!(derive_family_slug(Some("deepseek/deepseek-reasoner")), "deepseek");
        assert_eq!(derive_family_slug(Some("qwen/qwen3-coder")), "qwen");
        assert_eq!(derive_family_slug(Some("moonshot/kimi-k2")), "kimi");
        assert_eq!(derive_family_slug(Some("xai/grok-3")), "grok");
        assert_eq!(derive_family_slug(Some("meta/llama-4")), "llama");
        assert_eq!(derive_family_slug(Some("xiaomi/mimo-v2.6-pro")), "mimo");
        assert_eq!(derive_family_slug(Some("zhipu/glm-4.5")), "glm");
        assert_eq!(derive_family_slug(Some("minimax/abab6.5")), "minimax");
        assert_eq!(derive_family_slug(Some("mistral/mistral-large")), "mistral");
        assert_eq!(derive_family_slug(None), "pi");
        assert_eq!(derive_family_slug(Some("   ")), "pi");
    }

    #[test]
    fn sanitize_id_blocks_traversal_and_preserves_clean_ids() {
        assert_eq!(
            sanitize_id("ec33ebf9-0cba-4100-8142-c61503f6c587"),
            "ec33ebf9-0cba-4100-8142-c61503f6c587"
        );
        let trav = sanitize_id("../../etc/passwd");
        assert!(!trav.contains('/'));
        assert!(!trav.contains('.'));
        assert!(trav.starts_with("etc_passwd_"));

        assert_eq!(sanitize_id("   "), "default");
        assert_ne!(sanitize_id("a/b"), sanitize_id("a:b"));

        let long_a = format!("{}a", "x".repeat(120));
        let long_b = format!("{}b", "x".repeat(120));
        let sa = sanitize_id(&long_a);
        let sb = sanitize_id(&long_b);
        assert!(sa.len() <= 80);
        assert!(sb.len() <= 80);
        assert_ne!(sa, sb);
    }

    #[test]
    fn short_model_label_and_truncate_chars_behave_cleanly() {
        assert_eq!(short_model_label("openai/gpt-5.2-codex"), "gpt-5.2-codex");
        assert_eq!(
            short_model_label("google/gemini-2.5-pro-preview-06-05"),
            "gemini-2.5-pro"
        );
        assert_eq!(
            short_model_label("anthropic/claude-sonnet-4-20250514"),
            "claude-sonnet-4"
        );
        assert_eq!(truncate_chars("hello", 10), "hello");
        assert_eq!(truncate_chars("hello world", 6), "hello…");
        assert_eq!(truncate_chars("你好世界测试", 4), "你好世…");
    }

    #[test]
    fn atomic_write_file_writes_with_private_permissions() {
        let dir = env::temp_dir().join(format!("pi-slice-util-test-{}", uuid_v7()));
        let file_path = dir.join("nested").join("board.json");
        atomic_write_file(&file_path, br#"{"ok":true}"#).unwrap();

        let content = fs::read_to_string(&file_path).unwrap();
        assert_eq!(content, r#"{"ok":true}"#);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            let dir_mode = fs::metadata(file_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
