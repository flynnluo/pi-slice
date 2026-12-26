use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock};
use tokio::time::timeout;

use crate::domain::{
    ModelCatalogEntry, PiSettingsInfo, PiSlashCommandEntry, ProviderBrand, ThinkingEffort,
};
use crate::util;

const MODELS_CACHE_FILE: &str = "models_cache.json";
const RPC_PROBE_TIMEOUT: Duration = Duration::from_secs(12);
const CLI_PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// Parsed user settings from `~/.pi/agent/settings.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiUserSettings {
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    pub default_thinking_level: Option<ThinkingEffort>,
    #[serde(default)]
    pub model_thinking_levels: HashMap<String, ThinkingEffort>,
    #[serde(default)]
    pub enabled_models: Vec<String>,
}

impl PiUserSettings {
    /// Returns the canonical default model string (`provider/model` or `model`) when configured.
    pub fn canonical_default_model(&self) -> Option<String> {
        let model = self
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        if model.contains('/') {
            return Some(model.to_string());
        }
        if let Some(provider) = self
            .default_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(format!("{provider}/{model}"));
        }
        Some(model.to_string())
    }

    fn thinking_for_model(&self, id: &str, model_id: &str) -> Option<ThinkingEffort> {
        let id_lower = id.to_ascii_lowercase();
        let mid_lower = model_id.to_ascii_lowercase();
        for (k, v) in &self.model_thinking_levels {
            let kl = k.trim().to_ascii_lowercase();
            if kl == id_lower || kl == mid_lower {
                return Some(*v);
            }
        }
        None
    }

    fn is_enabled_model(&self, id: &str, model_id: &str) -> bool {
        let id_lower = id.to_ascii_lowercase();
        let mid_lower = model_id.to_ascii_lowercase();
        self.enabled_models.iter().any(|raw| {
            let (base, _) = split_optional_thinking_suffix(raw.trim());
            let bl = base.to_ascii_lowercase();
            bl == id_lower
                || bl == mid_lower
                || wildcard_match(&bl, &id_lower)
                || wildcard_match(&bl, &mid_lower)
        })
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') {
        return false;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut pos = 0usize;
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx == 0 && !pattern.starts_with('*') {
            if !text.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if idx == parts.len() - 1 && !pattern.ends_with('*') {
            return text[pos..].ends_with(part);
        } else if let Some(found) = text[pos..].find(part) {
            pos += found + part.len();
        } else {
            return false;
        }
    }
    true
}

/// Result of resolving an optional user/tool model specification against the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedModel {
    pub model: Option<String>,
    pub brand: ProviderBrand,
    pub family_slug: String,
    pub default_thinking: Option<ThinkingEffort>,
    pub supported_thinking: Vec<ThinkingEffort>,
}

/// Immutable point-in-time snapshot of the model catalog and user defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSnapshot {
    pub models: Vec<ModelCatalogEntry>,
    #[serde(default)]
    pub scoped_models: Vec<String>,
    pub default_model: Option<String>,
    pub default_thinking: Option<ThinkingEffort>,
}

const MODELS_CACHE_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelsCacheFile {
    #[serde(default)]
    schema_version: u32,
    updated_at: i64,
    models: Vec<ModelCatalogEntry>,
}

#[derive(Debug, Default)]
struct CatalogState {
    models: Vec<ModelCatalogEntry>,
    settings: PiUserSettings,
    settings_stamp: Option<(SystemTime, u64)>,
    settings_loaded: bool,
    last_refreshed_at: Option<i64>,
}

/// Thread-safe local `pi` model catalog with mtime-cached settings, on-disk cache,
/// async SWR RPC probing, and smart flagship model resolution.
#[derive(Clone)]
pub struct ModelCatalog {
    data_dir: PathBuf,
    settings_path: PathBuf,
    state: Arc<RwLock<CatalogState>>,
    refresh_lock: Arc<Mutex<()>>,
}

impl ModelCatalog {
    /// Opens the catalog using `data_dir` and `util::resolve_pi_settings_path()`.
    pub fn open(data_dir: PathBuf) -> Self {
        Self::with_settings_path(data_dir, util::resolve_pi_settings_path())
    }

    /// Opens the catalog with an explicit `settings.json` path (useful for isolated tests).
    pub fn with_settings_path(data_dir: PathBuf, settings_path: PathBuf) -> Self {
        let mut initial = CatalogState::default();

        if let Some((stamp, settings)) = read_settings_if_exists(&settings_path) {
            initial.settings = settings;
            initial.settings_stamp = stamp;
            initial.settings_loaded = true;
        }

        let cache_path = data_dir.join(MODELS_CACHE_FILE);
        if let Ok(raw) = fs::read_to_string(&cache_path) {
            if let Ok(parsed) = serde_json::from_str::<ModelsCacheFile>(&raw) {
                initial.models = parsed.models;
                if parsed.schema_version >= MODELS_CACHE_SCHEMA_VERSION {
                    initial.last_refreshed_at = Some(parsed.updated_at);
                } else {
                    initial.last_refreshed_at = None;
                }
            } else if let Ok(models) = serde_json::from_str::<Vec<ModelCatalogEntry>>(&raw) {
                initial.models = models;
                initial.last_refreshed_at = None;
            }
        }

        // Always recompute brand & family slug from canonical id so newly added brand
        // families (e.g. Xiaomi/MiMo, GLM, MiniMax, Mistral) take effect immediately.
        for entry in &mut initial.models {
            entry.brand = util::classify_brand(&entry.id);
            entry.family_slug = util::derive_family_slug(Some(&entry.id));
        }

        apply_settings_to_entries(&mut initial.models, &initial.settings);

        Self {
            data_dir,
            settings_path,
            state: Arc::new(RwLock::new(initial)),
            refresh_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Returns the path where `models_cache.json` is persisted.
    pub fn cache_path(&self) -> PathBuf {
        self.data_dir.join(MODELS_CACHE_FILE)
    }

    /// Reloads `settings.json` only if its mtime or size has changed since the last read.
    async fn sync_settings_if_stale(&self) {
        let current_stamp = read_file_stamp(&self.settings_path);

        {
            let guard = self.state.read().await;
            if guard.settings_loaded && guard.settings_stamp == current_stamp {
                return;
            }
        }

        let (loaded_stamp, parsed_settings) = match read_settings_if_exists(&self.settings_path) {
            Some((st, s)) => (st, s),
            None => (None, PiUserSettings::default()),
        };

        let mut guard = self.state.write().await;
        guard.settings = parsed_settings;
        guard.settings_stamp = loaded_stamp;
        guard.settings_loaded = true;
        let settings_clone = guard.settings.clone();
        apply_settings_to_entries(&mut guard.models, &settings_clone);
    }

    /// Returns true if no valid current-schema cache is loaded and a refresh should run.
    pub async fn needs_refresh(&self) -> bool {
        self.state.read().await.last_refreshed_at.is_none()
    }

    /// Returns a snapshot of cached models and user defaults (refreshing `settings.json`
    /// if its mtime changed).
    pub async fn snapshot(&self) -> CatalogSnapshot {
        self.sync_settings_if_stale().await;
        let guard = self.state.read().await;
        let default_model = resolve_effective_default_model(&guard.models, &guard.settings);
        CatalogSnapshot {
            models: guard.models.clone(),
            scoped_models: guard.settings.enabled_models.clone(),
            default_model,
            default_thinking: guard.settings.default_thinking_level,
        }
    }

    /// Updates `enabledModels` in `~/.pi/agent/settings.json` (preserving all other keys),
    /// writes atomically, and updates in-memory catalog pinned flags.
    pub async fn set_scoped_models(
        &self,
        models: Vec<String>,
    ) -> Result<(Vec<String>, Vec<ModelCatalogEntry>), String> {
        let mut deduped = Vec::new();
        let mut seen = HashSet::new();
        for raw in models {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_ascii_lowercase();
            if seen.insert(key) {
                deduped.push(trimmed.to_string());
            }
        }

        let mut root_obj = match fs::read_to_string(&self.settings_path) {
            Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Object(map)) => map,
                Ok(_) => {
                    return Err("settings.json root is not a JSON object".to_string());
                }
                Err(e) => {
                    return Err(format!("failed to parse existing settings.json: {e}"));
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
            Err(err) => {
                return Err(format!(
                    "failed to read settings.json '{}': {err}",
                    self.settings_path.display()
                ));
            }
        };

        root_obj.insert(
            "enabledModels".to_string(),
            Value::Array(deduped.iter().cloned().map(Value::String).collect()),
        );
        let serialized = serde_json::to_vec_pretty(&Value::Object(root_obj))
            .map_err(|e| format!("failed to serialize settings.json: {e}"))?;
        util::atomic_write_file(&self.settings_path, &serialized).map_err(|e| {
            format!(
                "failed to write settings.json '{}': {e}",
                self.settings_path.display()
            )
        })?;

        let new_stamp = read_file_stamp(&self.settings_path);
        let mut guard = self.state.write().await;
        guard.settings.enabled_models = deduped.clone();
        guard.settings_stamp = new_stamp;
        guard.settings_loaded = true;
        let settings_clone = guard.settings.clone();
        apply_settings_to_entries(&mut guard.models, &settings_clone);
        Ok((deduped, guard.models.clone()))
    }

    /// Reads user settings summary from `~/.pi/agent/settings.json` (preserving mtime cache).
    pub async fn get_settings_info(&self) -> PiSettingsInfo {
        self.sync_settings_if_stale().await;
        let guard = self.state.read().await;
        let s = &guard.settings;
        PiSettingsInfo {
            default_provider: s.default_provider.clone(),
            default_model: s.default_model.clone(),
            canonical_default_model: s.canonical_default_model(),
            default_thinking_level: s.default_thinking_level,
            scoped_count: s.enabled_models.len(),
            settings_path: self.settings_path.display().to_string(),
        }
    }

    /// Updates default model and/or thinking level in `~/.pi/agent/settings.json` atomically,
    /// preserving all unrelated keys.
    pub async fn update_settings(
        &self,
        default_model: Option<String>,
        default_thinking: Option<ThinkingEffort>,
        clear_default_model: bool,
        clear_default_thinking: bool,
    ) -> Result<(PiSettingsInfo, CatalogSnapshot), String> {
        let mut root_obj = match fs::read_to_string(&self.settings_path) {
            Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Object(map)) => map,
                Ok(_) => {
                    return Err("settings.json root is not a JSON object".to_string());
                }
                Err(e) => {
                    return Err(format!("failed to parse existing settings.json: {e}"));
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
            Err(err) => {
                return Err(format!(
                    "failed to read settings.json '{}': {err}",
                    self.settings_path.display()
                ));
            }
        };

        let mut next_provider: Option<String> = root_obj
            .get("defaultProvider")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let mut next_model: Option<String> = root_obj
            .get("defaultModel")
            .and_then(Value::as_str)
            .map(ToString::to_string);

        if clear_default_model {
            root_obj.remove("defaultProvider");
            root_obj.remove("defaultModel");
            next_provider = None;
            next_model = None;
        } else if let Some(spec) = default_model.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            if let Some((prov, mid)) = spec.split_once('/') {
                let p = prov.trim();
                let m = mid.trim();
                if !p.is_empty() && !m.is_empty() {
                    root_obj.insert("defaultProvider".to_string(), Value::String(p.to_string()));
                    root_obj.insert("defaultModel".to_string(), Value::String(m.to_string()));
                    next_provider = Some(p.to_string());
                    next_model = Some(m.to_string());
                }
            } else {
                root_obj.remove("defaultProvider");
                root_obj.insert("defaultModel".to_string(), Value::String(spec.clone()));
                next_provider = None;
                next_model = Some(spec);
            }
        }

        let mut next_thinking = self.state.read().await.settings.default_thinking_level;
        if clear_default_thinking {
            root_obj.remove("defaultThinkingLevel");
            next_thinking = None;
        } else if let Some(effort) = default_thinking {
            let effort_val = serde_json::to_value(effort)
                .map_err(|e| format!("failed to serialize thinking effort: {e}"))?;
            root_obj.insert("defaultThinkingLevel".to_string(), effort_val);
            next_thinking = Some(effort);
        }

        let serialized = serde_json::to_vec_pretty(&Value::Object(root_obj))
            .map_err(|e| format!("failed to serialize settings.json: {e}"))?;
        util::atomic_write_file(&self.settings_path, &serialized).map_err(|e| {
            format!(
                "failed to write settings.json '{}': {e}",
                self.settings_path.display()
            )
        })?;

        let new_stamp = read_file_stamp(&self.settings_path);
        let mut guard = self.state.write().await;
        guard.settings.default_provider = next_provider;
        guard.settings.default_model = next_model;
        guard.settings.default_thinking_level = next_thinking;
        guard.settings_stamp = new_stamp;
        guard.settings_loaded = true;
        let settings_clone = guard.settings.clone();
        apply_settings_to_entries(&mut guard.models, &settings_clone);
        let info = PiSettingsInfo {
            default_provider: guard.settings.default_provider.clone(),
            default_model: guard.settings.default_model.clone(),
            canonical_default_model: guard.settings.canonical_default_model(),
            default_thinking_level: guard.settings.default_thinking_level,
            scoped_count: guard.settings.enabled_models.len(),
            settings_path: self.settings_path.display().to_string(),
        };
        let eff_default = resolve_effective_default_model(&guard.models, &guard.settings);
        let snap = CatalogSnapshot {
            models: guard.models.clone(),
            scoped_models: guard.settings.enabled_models.clone(),
            default_model: eff_default,
            default_thinking: guard.settings.default_thinking_level,
        };
        Ok((info, snap))
    }

    /// Resolves a model specification (`None`, `"provider/id"`, `"id"`, or family alias like
    /// `"gemini"`, `"gpt"`, `"claude"`, `"deepseek"`) against cached models and user settings.
    pub async fn resolve_model(&self, spec: Option<&str>) -> ResolvedModel {
        self.sync_settings_if_stale().await;
        let guard = self.state.read().await;
        resolve_model_in_catalog(spec, &guard.models, &guard.settings)
    }

    /// Spawns a background SWR refresh task without blocking the caller.
    pub fn spawn_background_refresh(&self) -> tokio::task::JoinHandle<Result<Vec<ModelCatalogEntry>, String>> {
        let catalog = self.clone();
        tokio::spawn(async move { catalog.refresh().await })
    }

    /// Async SWR probe: spawns `pi --mode rpc --no-session`, sends `get_available_models`,
    /// and falls back to `pi --offline --list-models` if RPC fails. Updates memory and
    /// atomically persists `${PLUGIN_DATA}/models_cache.json`.
    pub async fn refresh(&self) -> Result<Vec<ModelCatalogEntry>, String> {
        let _singleflight = self.refresh_lock.lock().await;
        self.sync_settings_if_stale().await;

        let pi_bin = util::resolve_pi_bin();
        let child_path = util::enhanced_child_path();

        let probed = match probe_models_via_rpc(&pi_bin, &child_path).await {
            Ok(models) if !models.is_empty() => models,
            rpc_res => {
                let rpc_err = match rpc_res {
                    Ok(_) => "RPC get_available_models returned empty model list".to_string(),
                    Err(e) => e,
                };
                match probe_models_via_cli(&pi_bin, &child_path).await {
                    Ok(models) if !models.is_empty() => models,
                    Ok(_) => {
                        return Err(format!(
                            "{rpc_err}; fallback --offline --list-models returned no models"
                        ));
                    }
                    Err(cli_err) => {
                        return Err(format!(
                            "{rpc_err}; fallback --offline --list-models failed: {cli_err}"
                        ));
                    }
                }
            }
        };

        let now = util::now_ms();
        let updated_models = {
            let mut guard = self.state.write().await;
            let mut models = probed;
            apply_settings_to_entries(&mut models, &guard.settings);
            guard.models = models.clone();
            guard.last_refreshed_at = Some(now);
            models
        };

        let payload = ModelsCacheFile {
            schema_version: MODELS_CACHE_SCHEMA_VERSION,
            updated_at: now,
            models: updated_models.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
            let _ = util::atomic_write_file(&self.cache_path(), &bytes);
        }

        Ok(updated_models)
    }

    /// Replaces the in-memory model list (and persists cache) — useful for callers or tests
    /// that already obtained models from a live `pi` runner.
    pub async fn update_cached_models(&self, mut models: Vec<ModelCatalogEntry>) {
        self.sync_settings_if_stale().await;
        let now = util::now_ms();
        let stored = {
            let mut guard = self.state.write().await;
            apply_settings_to_entries(&mut models, &guard.settings);
            guard.models = models.clone();
            guard.last_refreshed_at = Some(now);
            models
        };
        let payload = ModelsCacheFile {
            schema_version: MODELS_CACHE_SCHEMA_VERSION,
            updated_at: now,
            models: stored,
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
            let _ = util::atomic_write_file(&self.cache_path(), &bytes);
        }
    }
}

/// Discovers local `pi` slash commands (user skills in `~/.pi/agent/skills/*/SKILL.md`
/// and `<workspace>/.pi/skills/*/SKILL.md`, plus prompt templates in `prompts/*.md`).
pub fn discover_pi_commands(workspace_cwd: Option<&str>) -> Vec<PiSlashCommandEntry> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(parent) = util::resolve_pi_settings_path().parent() {
        roots.push(parent.to_path_buf());
    }
    if let Some(ws) = workspace_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let ws_pi = PathBuf::from(ws).join(".pi");
        if !roots.iter().any(|r| r == &ws_pi) {
            roots.push(ws_pi);
        }
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for root in roots {
        // 1. Skills: <root>/skills/<dir>/SKILL.md -> /skill:<name>
        let skills_dir = root.join("skills");
        if let Ok(entries) = fs::read_dir(&skills_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let skill_md = if p.is_dir() {
                    p.join("SKILL.md")
                } else {
                    continue;
                };
                if !skill_md.is_file() {
                    continue;
                }
                let fallback_name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("skill")
                    .to_string();
                let (fm_name, fm_desc) = read_markdown_frontmatter(&skill_md);
                let raw_name = fm_name.unwrap_or(fallback_name);
                let cmd_name = format!("/skill:{}", raw_name.trim());
                let key = cmd_name.to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(PiSlashCommandEntry {
                        name: cmd_name,
                        description: fm_desc.unwrap_or_else(|| "Local pi skill".to_string()),
                        source: "skill".to_string(),
                        path: Some(skill_md.to_string_lossy().into_owned()),
                    });
                }
            }
        }

        // 2. Prompt templates: <root>/prompts/<stem>.md -> /<stem>
        let prompts_dir = root.join("prompts");
        if let Ok(entries) = fs::read_dir(&prompts_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if stem.starts_with('.') {
                    continue;
                }
                let (fm_name, fm_desc) = read_markdown_frontmatter(&p);
                let cmd_name = format!("/{}", fm_name.as_deref().unwrap_or(stem).trim());
                let key = cmd_name.to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(PiSlashCommandEntry {
                        name: cmd_name,
                        description: fm_desc.unwrap_or_else(|| "Pi prompt template".to_string()),
                        source: "prompt".to_string(),
                        path: Some(p.to_string_lossy().into_owned()),
                    });
                }
            }
        }
    }

    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn read_markdown_frontmatter(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return (None, None);
    };
    let mut lines = raw.lines();
    let Some(first) = lines.next() else {
        return (None, None);
    };
    if first.trim() != "---" {
        // Fallback: first non-empty heading or text line as description
        let desc = raw
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| util::truncate_chars(l.trim_start_matches('#').trim(), 96));
        return (None, desc);
    }

    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut reading_desc_block = false;
    let mut desc_buf = String::new();

    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if reading_desc_block {
            if line.starts_with(' ') || line.starts_with('\t') {
                if !desc_buf.is_empty() {
                    desc_buf.push(' ');
                }
                desc_buf.push_str(trimmed);
                continue;
            } else {
                reading_desc_block = false;
                if !desc_buf.is_empty() {
                    description = Some(util::truncate_chars(&desc_buf, 110));
                }
            }
        }
        if let Some(rest) = trimmed.strip_prefix("name:") {
            let v = rest.trim().trim_matches(['"', '\'']);
            if !v.is_empty() {
                name = Some(v.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("description:") {
            let v = rest.trim();
            if v == ">-" || v == ">" || v == "|" || v == "|-" {
                reading_desc_block = true;
                desc_buf.clear();
            } else {
                let clean = v.trim_matches(['"', '\'']);
                if !clean.is_empty() {
                    description = Some(util::truncate_chars(clean, 110));
                }
            }
        }
    }
    if reading_desc_block && !desc_buf.is_empty() && description.is_none() {
        description = Some(util::truncate_chars(&desc_buf, 110));
    }
    (name, description)
}

// ============================================================================
// Pure Parsing & Matching Helpers
// ============================================================================

fn read_file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    Some((mtime, meta.len()))
}

fn read_settings_if_exists(path: &Path) -> Option<(Option<(SystemTime, u64)>, PiUserSettings)> {
    let stamp = read_file_stamp(path)?;
    let raw = fs::read_to_string(path).ok()?;
    match parse_settings_json(&raw) {
        Ok(settings) => Some((Some(stamp), settings)),
        Err(_) => Some((Some(stamp), PiUserSettings::default())),
    }
}

fn split_optional_thinking_suffix(spec: &str) -> (&str, Option<ThinkingEffort>) {
    if let Some((left, right)) = spec.rsplit_once(':') {
        if !left.is_empty() {
            if let Some(effort) = ThinkingEffort::parse(right) {
                return (left.trim(), Some(effort));
            }
        }
    }
    (spec, None)
}

/// Parses `~/.pi/agent/settings.json` into `PiUserSettings`.
pub fn parse_settings_json(raw: &str) -> Result<PiUserSettings, String> {
    let root: Value = serde_json::from_str(raw)
        .map_err(|e| format!("failed to parse settings.json: {e}"))?;
    let obj = root
        .as_object()
        .ok_or_else(|| "settings.json root must be a JSON object".to_string())?;

    let default_provider = obj
        .get("defaultProvider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let default_model = obj
        .get("defaultModel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let default_thinking_level = obj
        .get("defaultThinkingLevel")
        .and_then(Value::as_str)
        .and_then(ThinkingEffort::parse);

    let mut model_thinking_levels = HashMap::new();
    if let Some(map) = obj.get("modelThinkingLevels").and_then(Value::as_object) {
        for (key, val) in map {
            let trimmed_key = key.trim();
            if trimmed_key.is_empty() {
                continue;
            }
            if let Some(level) = val.as_str().and_then(ThinkingEffort::parse) {
                model_thinking_levels.insert(trimmed_key.to_string(), level);
            }
        }
    }

    let mut enabled_models = Vec::new();
    if let Some(arr) = obj.get("enabledModels").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let (base, inline_thinking) = split_optional_thinking_suffix(s);
                if !base.is_empty() {
                    enabled_models.push(base.to_string());
                    if let Some(effort) = inline_thinking {
                        model_thinking_levels
                            .entry(base.to_string())
                            .or_insert(effort);
                    }
                }
            }
        }
    }

    Ok(PiUserSettings {
        default_provider,
        default_model,
        default_thinking_level,
        model_thinking_levels,
        enabled_models,
    })
}

/// Parses a single `pi --mode rpc` response JSON line (or raw `data` payload) for
/// `get_available_models` into normalized `ModelCatalogEntry` items.
pub fn parse_rpc_models_response(raw: &str) -> Result<Vec<ModelCatalogEntry>, String> {
    let val: Value = serde_json::from_str(raw.trim())
        .map_err(|e| format!("failed to parse RPC models response: {e}"))?;

    if let Some(false) = val.get("success").and_then(Value::as_bool) {
        let msg = val
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| val.get("message").and_then(Value::as_str))
            .unwrap_or("unknown RPC error");
        return Err(format!("get_available_models failed: {msg}"));
    }

    let models_arr = val
        .get("data")
        .and_then(|d| d.get("models").or(Some(d)))
        .and_then(Value::as_array)
        .or_else(|| val.get("models").and_then(Value::as_array))
        .or_else(|| val.as_array())
        .ok_or_else(|| "RPC models response missing models array".to_string())?;

    let mut seen = HashSet::new();
    let mut entries = Vec::with_capacity(models_arr.len());

    for item in models_arr {
        let Some(entry) = parse_single_model_value(item) else {
            continue;
        };
        let key = entry.id.to_ascii_lowercase();
        if seen.insert(key) {
            entries.push(entry);
        }
    }

    Ok(entries)
}

fn parse_single_model_value(item: &Value) -> Option<ModelCatalogEntry> {
    if let Some(raw_str) = item.as_str() {
        return build_entry_from_pair("", raw_str, None, false, None, Vec::new(), None);
    }
    let obj = item.as_object()?;

    let raw_provider = obj
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let raw_id = obj
        .get("id")
        .or_else(|| obj.get("modelId"))
        .or_else(|| obj.get("model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;

    let raw_label = obj
        .get("name")
        .or_else(|| obj.get("label"))
        .or_else(|| obj.get("displayName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (supported_thinking, has_explicit_map) =
        if let Some(map_obj) = obj.get("thinkingLevelMap").and_then(Value::as_object) {
            (parse_thinking_level_map(map_obj), true)
        } else {
            let list = parse_thinking_list(
                obj.get("thinkingLevels")
                    .or_else(|| obj.get("supportedThinking"))
                    .or_else(|| obj.get("supportedThinkingLevels"))
                    .or_else(|| obj.get("reasoningEfforts")),
            );
            let explicit = !list.is_empty();
            (list, explicit)
        };

    let reasoning = if has_explicit_map {
        !supported_thinking.is_empty()
    } else {
        obj.get("reasoning")
            .or_else(|| obj.get("supportsReasoning"))
            .or_else(|| obj.get("thinking"))
            .and_then(Value::as_bool)
            .or_else(|| {
                obj.get("capabilities")
                    .and_then(|c| c.get("reasoning"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false)
    };

    let default_thinking = obj
        .get("defaultThinking")
        .or_else(|| obj.get("defaultThinkingLevel"))
        .and_then(Value::as_str)
        .and_then(ThinkingEffort::parse);

    let context_window = obj
        .get("contextWindow")
        .or_else(|| obj.get("context_window"))
        .or_else(|| obj.get("maxContextTokens"))
        .and_then(Value::as_u64);

    build_entry_from_pair_inner(
        raw_provider,
        raw_id,
        raw_label,
        reasoning,
        default_thinking,
        supported_thinking,
        has_explicit_map,
        context_window,
    )
}

fn parse_thinking_level_map(map_obj: &serde_json::Map<String, Value>) -> Vec<ThinkingEffort> {
    const ORDER: [(&str, ThinkingEffort); 7] = [
        ("off", ThinkingEffort::Off),
        ("minimal", ThinkingEffort::Minimal),
        ("low", ThinkingEffort::Low),
        ("medium", ThinkingEffort::Medium),
        ("high", ThinkingEffort::High),
        ("xhigh", ThinkingEffort::Xhigh),
        ("max", ThinkingEffort::Max),
    ];
    let mut out = Vec::new();
    for (key, effort) in ORDER {
        if let Some(val) = map_obj.get(key) {
            let enabled = match val {
                Value::Null => false,
                Value::Bool(b) => *b,
                Value::String(s) => !s.trim().is_empty(),
                _ => true,
            };
            if enabled {
                out.push(effort);
            }
        }
    }
    out
}

fn parse_thinking_list(val: Option<&Value>) -> Vec<ThinkingEffort> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(level) = item.as_str().and_then(ThinkingEffort::parse) {
            if !out.contains(&level) {
                out.push(level);
            }
        }
    }
    out
}

fn build_entry_from_pair(
    raw_provider: &str,
    raw_id: &str,
    raw_label: Option<&str>,
    reasoning: bool,
    default_thinking: Option<ThinkingEffort>,
    supported_thinking: Vec<ThinkingEffort>,
    context_window: Option<u64>,
) -> Option<ModelCatalogEntry> {
    let explicit = !supported_thinking.is_empty();
    build_entry_from_pair_inner(
        raw_provider,
        raw_id,
        raw_label,
        reasoning,
        default_thinking,
        supported_thinking,
        explicit,
        context_window,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_entry_from_pair_inner(
    raw_provider: &str,
    raw_id: &str,
    raw_label: Option<&str>,
    reasoning: bool,
    default_thinking: Option<ThinkingEffort>,
    mut supported_thinking: Vec<ThinkingEffort>,
    has_explicit_map: bool,
    context_window: Option<u64>,
) -> Option<ModelCatalogEntry> {
    let trimmed_id = raw_id.trim();
    if trimmed_id.is_empty() {
        return None;
    }

    let (provider, model_id, canonical_id) = if raw_provider.is_empty() {
        match trimmed_id.split_once('/') {
            Some((p, m)) if !p.trim().is_empty() && !m.trim().is_empty() => {
                let p = p.trim().to_string();
                let m = m.trim().to_string();
                let cid = format!("{p}/{m}");
                (p, m, cid)
            }
            _ => (String::new(), trimmed_id.to_string(), trimmed_id.to_string()),
        }
    } else if let Some((p, m)) = trimmed_id.split_once('/') {
        if p.eq_ignore_ascii_case(raw_provider) && !m.trim().is_empty() {
            let p = p.trim().to_string();
            let m = m.trim().to_string();
            let cid = format!("{p}/{m}");
            (p, m, cid)
        } else {
            let p = raw_provider.trim().to_string();
            let m = trimmed_id.to_string();
            let cid = format!("{p}/{m}");
            (p, m, cid)
        }
    } else {
        let p = raw_provider.trim().to_string();
        let m = trimmed_id.to_string();
        let cid = format!("{p}/{m}");
        (p, m, cid)
    };

    if !has_explicit_map && supported_thinking.is_empty() && reasoning {
        supported_thinking = vec![
            ThinkingEffort::Off,
            ThinkingEffort::Minimal,
            ThinkingEffort::Low,
            ThinkingEffort::Medium,
            ThinkingEffort::High,
            ThinkingEffort::Xhigh,
        ];
    }

    let brand = util::classify_brand(&canonical_id);
    let family_slug = util::derive_family_slug(Some(&canonical_id));
    let label = raw_label
        .map(ToString::to_string)
        .unwrap_or_else(|| util::short_model_label(&canonical_id));

    Some(ModelCatalogEntry {
        id: canonical_id,
        provider,
        model_id,
        label,
        brand,
        family_slug,
        pinned: false,
        is_default: false,
        reasoning,
        default_thinking,
        supported_thinking,
        context_window,
    })
}

/// Parses stdout from `pi --offline --list-models` into `ModelCatalogEntry` items.
pub fn parse_list_models_output(raw: &str) -> Vec<ModelCatalogEntry> {
    let cleaned = strip_ansi_escapes(raw);
    let mut entries = Vec::new();
    let mut seen = HashSet::new();

    for line in cleaned.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("---")
            || trimmed.starts_with("===")
            || trimmed.starts_with("───")
        {
            continue;
        }

        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.is_empty() {
            continue;
        }

        // Skip table header rows like "provider model context max-out thinking images".
        let first_lower = cols[0].to_ascii_lowercase();
        if first_lower == "provider" || first_lower == "model" || first_lower == "id" {
            continue;
        }

        let entry = if cols[0].contains('/') {
            let context_window = cols.get(1).and_then(|s| parse_token_count(s));
            let reasoning = cols
                .iter()
                .skip(1)
                .any(|c| matches!(c.to_ascii_lowercase().as_str(), "yes" | "true" | "reasoning" | "thinking"));
            build_entry_from_pair("", cols[0], None, reasoning, None, Vec::new(), context_window)
        } else if cols.len() >= 2 && is_valid_provider_token(cols[0]) {
            let context_window = cols.get(2).and_then(|s| parse_token_count(s));
            // In `pi --list-models`, columns are typically:
            // provider | model | context | max-out | thinking | images
            let reasoning = cols
                .get(4)
                .map(|c| matches!(c.to_ascii_lowercase().as_str(), "yes" | "true" | "✓"))
                .unwrap_or_else(|| {
                    cols.iter()
                        .skip(2)
                        .any(|c| matches!(c.to_ascii_lowercase().as_str(), "thinking" | "reasoning"))
                });
            build_entry_from_pair(
                cols[0],
                cols[1],
                None,
                reasoning,
                None,
                Vec::new(),
                context_window,
            )
        } else {
            None
        };

        if let Some(e) = entry {
            if seen.insert(e.id.to_ascii_lowercase()) {
                entries.push(e);
            }
        }
    }

    entries
}

fn is_valid_provider_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn parse_token_count(s: &str) -> Option<u64> {
    let clean = s.trim().replace(',', "").to_ascii_uppercase();
    if let Some(num) = clean.strip_suffix('M') {
        let v: f64 = num.parse().ok()?;
        return Some((v * 1_000_000.0).round() as u64);
    }
    if let Some(num) = clean.strip_suffix('K') {
        let v: f64 = num.parse().ok()?;
        return Some((v * 1_000.0).round() as u64);
    }
    clean.parse::<u64>().ok()
}

fn strip_ansi_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn apply_settings_to_entries(entries: &mut [ModelCatalogEntry], settings: &PiUserSettings) {
    let canonical_default = settings
        .canonical_default_model()
        .map(|s| s.to_ascii_lowercase());
    let bare_default = settings
        .default_model
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut matched_exact_default = false;
    if let Some(ref def) = canonical_default {
        for e in entries.iter() {
            if e.id.to_ascii_lowercase() == *def {
                matched_exact_default = true;
                break;
            }
        }
    }

    for entry in entries.iter_mut() {
        entry.pinned = settings.is_enabled_model(&entry.id, &entry.model_id);
        entry.is_default = if let Some(ref def) = canonical_default {
            if matched_exact_default {
                entry.id.to_ascii_lowercase() == *def
            } else {
                bare_default
                    .as_deref()
                    .map(|b| entry.model_id.to_ascii_lowercase() == b)
                    .unwrap_or(false)
            }
        } else {
            false
        };

        if let Some(override_thinking) = settings.thinking_for_model(&entry.id, &entry.model_id) {
            entry.default_thinking = Some(override_thinking);
        } else if entry.is_default && entry.default_thinking.is_none() {
            entry.default_thinking = settings.default_thinking_level;
        }
    }
}

fn resolve_effective_default_model(
    entries: &[ModelCatalogEntry],
    settings: &PiUserSettings,
) -> Option<String> {
    if let Some(entry) = entries.iter().find(|e| e.is_default) {
        return Some(entry.id.clone());
    }
    settings.canonical_default_model()
}

/// Pure model resolution logic operating on an explicit catalog slice and user settings.
pub fn resolve_model_in_catalog(
    spec: Option<&str>,
    entries: &[ModelCatalogEntry],
    settings: &PiUserSettings,
) -> ResolvedModel {
    let trimmed_spec = spec.map(str::trim).filter(|s| !s.is_empty());

    // Empty / unspecified model -> resolve user's configured default model if any.
    let Some(raw_spec) = trimmed_spec else {
        if let Some(default_id) = resolve_effective_default_model(entries, settings) {
            return resolve_non_empty_spec(&default_id, entries, settings);
        }
        return ResolvedModel {
            model: None,
            brand: ProviderBrand::Other,
            family_slug: "pi".to_string(),
            default_thinking: settings.default_thinking_level,
            supported_thinking: Vec::new(),
        };
    };

    resolve_non_empty_spec(raw_spec, entries, settings)
}

fn resolve_non_empty_spec(
    raw_spec: &str,
    entries: &[ModelCatalogEntry],
    settings: &PiUserSettings,
) -> ResolvedModel {
    let spec_lower = raw_spec.to_ascii_lowercase();

    // Tier 1: Exact `provider/id` match.
    if let Some(entry) = entries
        .iter()
        .find(|e| e.id.to_ascii_lowercase() == spec_lower)
    {
        return entry_to_resolved(entry, settings);
    }

    // If caller explicitly passed a `provider/model` string that is not in catalog,
    // preserve it verbatim via raw fallback instead of silently remapping providers/versions.
    if raw_spec.contains('/') {
        return raw_fallback(raw_spec, settings);
    }

    // Tier 2: Unique (or preferred native/pinned) exact `model_id` match.
    let exact_model_matches: Vec<&ModelCatalogEntry> = entries
        .iter()
        .filter(|e| e.model_id.to_ascii_lowercase() == spec_lower)
        .collect();
    if exact_model_matches.len() == 1 {
        return entry_to_resolved(exact_model_matches[0], settings);
    } else if exact_model_matches.len() > 1 {
        if let Some(best) = pick_best_candidate(&exact_model_matches, &spec_lower) {
            return entry_to_resolved(best, settings);
        }
    }

    // Tier 3: Family / alias / flagship preference.
    let spec_brand = util::classify_brand(raw_spec);
    let is_family_alias = is_broad_family_or_tier_alias(&spec_lower);

    let mut candidates: Vec<&ModelCatalogEntry> = entries
        .iter()
        .filter(|e| {
            let id_l = e.id.to_ascii_lowercase();
            let mid_l = e.model_id.to_ascii_lowercase();
            let lbl_l = e.label.to_ascii_lowercase();

            if mid_l.contains(&spec_lower) || id_l.contains(&spec_lower) || lbl_l.contains(&spec_lower) {
                return true;
            }
            if is_family_alias && spec_brand != ProviderBrand::Other && e.brand == spec_brand {
                return true;
            }
            if is_family_alias && e.family_slug.eq_ignore_ascii_case(&spec_lower) {
                return true;
            }
            false
        })
        .collect();

    if !candidates.is_empty() {
        let explicitly_budget = spec_requests_budget_variant(&spec_lower);
        if !explicitly_budget {
            let non_budget: Vec<&ModelCatalogEntry> = candidates
                .iter()
                .copied()
                .filter(|e| !is_budget_variant(&e.model_id.to_ascii_lowercase()))
                .collect();
            if !non_budget.is_empty() {
                candidates = non_budget;
            }
        }

        if let Some(best) = pick_best_candidate(&candidates, &spec_lower) {
            return entry_to_resolved(best, settings);
        }
    }

    // Tier 4: Raw fallback preserving user's literal spec.
    raw_fallback(raw_spec, settings)
}

fn entry_to_resolved(entry: &ModelCatalogEntry, settings: &PiUserSettings) -> ResolvedModel {
    let default_thinking = settings
        .thinking_for_model(&entry.id, &entry.model_id)
        .or(entry.default_thinking)
        .or(settings.default_thinking_level);
    ResolvedModel {
        model: Some(entry.id.clone()),
        brand: entry.brand,
        family_slug: entry.family_slug.clone(),
        default_thinking,
        supported_thinking: entry.supported_thinking.clone(),
    }
}

fn raw_fallback(raw_spec: &str, settings: &PiUserSettings) -> ResolvedModel {
    let brand = util::classify_brand(raw_spec);
    let family_slug = util::derive_family_slug(Some(raw_spec));
    let model_part = raw_spec.rsplit('/').next().unwrap_or(raw_spec);
    let default_thinking = settings
        .thinking_for_model(raw_spec, model_part)
        .or(settings.default_thinking_level);
    ResolvedModel {
        model: Some(raw_spec.to_string()),
        brand,
        family_slug,
        default_thinking,
        supported_thinking: Vec::new(),
    }
}

fn is_broad_family_or_tier_alias(spec_lower: &str) -> bool {
    matches!(
        spec_lower,
        "gpt"
            | "openai"
            | "codex"
            | "gemini"
            | "google"
            | "claude"
            | "anthropic"
            | "sonnet"
            | "opus"
            | "haiku"
            | "deepseek"
            | "qwen"
            | "kimi"
            | "moonshot"
            | "grok"
            | "xai"
            | "llama"
            | "meta"
    )
}

fn has_segment_token(text_lower: &str, token: &str) -> bool {
    if token.contains('-') {
        return text_lower.contains(token);
    }
    text_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|seg| seg == token)
}

fn is_budget_variant(model_id_lower: &str) -> bool {
    has_segment_token(model_id_lower, "flash-lite")
        || has_segment_token(model_id_lower, "lite")
        || has_segment_token(model_id_lower, "mini")
        || has_segment_token(model_id_lower, "nano")
}

fn spec_requests_budget_variant(spec_lower: &str) -> bool {
    has_segment_token(spec_lower, "flash-lite")
        || has_segment_token(spec_lower, "lite")
        || has_segment_token(spec_lower, "mini")
        || has_segment_token(spec_lower, "nano")
}

fn is_native_provider(provider_lower: &str, brand: ProviderBrand) -> bool {
    match brand {
        ProviderBrand::Openai => provider_lower == "openai" || provider_lower == "openai-codex",
        ProviderBrand::Gemini => {
            provider_lower == "google"
                || provider_lower == "gemini"
                || provider_lower == "google-gemini-cli"
                || provider_lower == "google-antigravity"
        }
        ProviderBrand::Claude => provider_lower == "anthropic" || provider_lower == "claude",
        ProviderBrand::Deepseek => provider_lower == "deepseek",
        ProviderBrand::Qwen => {
            provider_lower == "qwen"
                || provider_lower == "dashscope"
                || provider_lower == "alibaba"
        }
        ProviderBrand::Kimi => provider_lower == "moonshot" || provider_lower == "kimi",
        ProviderBrand::Grok => provider_lower == "xai" || provider_lower == "x-ai",
        ProviderBrand::Meta => provider_lower == "meta" || provider_lower == "meta-llama",
        ProviderBrand::Xiaomi => provider_lower.contains("xiaomi") || provider_lower.contains("mimo"),
        ProviderBrand::Glm => {
            provider_lower.contains("zhipu")
                || provider_lower.contains("glm")
                || provider_lower.contains("bigmodel")
        }
        ProviderBrand::Minimax => provider_lower.contains("minimax"),
        ProviderBrand::Mistral => provider_lower.contains("mistral"),
        ProviderBrand::Other => false,
    }
}

/// Extracts a comparable `(major, minor)` numeric version tuple from a model id.
/// E.g., `"gemini-2.5-pro"` -> `(2, 5)`, `"claude-sonnet-4-5"` -> `(4, 5)`, `"gpt-5.2"` -> `(5, 2)`.
fn extract_version_score(model_id_lower: &str) -> (u32, u32) {
    let mut nums: Vec<u32> = Vec::new();
    let mut cur = String::new();
    for ch in model_id_lower.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(n) = cur.parse::<u32>() {
                // Ignore 8-digit date stamps like 20250514 and 4-digit years.
                if n < 1000 {
                    nums.push(n);
                }
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if let Ok(n) = cur.parse::<u32>() {
            if n < 1000 {
                nums.push(n);
            }
        }
    }

    let major = nums.first().copied().unwrap_or(0);
    let minor = nums.get(1).copied().unwrap_or(0);
    (major, minor)
}

fn candidate_flagship_score(entry: &ModelCatalogEntry, spec_lower: &str) -> (i64, u32, u32) {
    let mid = entry.model_id.to_ascii_lowercase();
    let prov = entry.provider.to_ascii_lowercase();
    let mut score: i64 = 0;

    if entry.is_default {
        score += 35;
    }
    if entry.pinned {
        score += 45;
    }
    if mid == spec_lower {
        score += 60;
    } else if mid.contains(spec_lower) {
        score += 25;
    }
    if is_native_provider(&prov, entry.brand) {
        score += 18;
    }
    if entry.reasoning {
        score += 8;
    }

    // Flagship tier preferences.
    if has_segment_token(&mid, "opus") {
        score += 20;
    }
    if has_segment_token(&mid, "pro") {
        score += 18;
    }
    if has_segment_token(&mid, "sonnet") {
        score += 16;
    }
    if has_segment_token(&mid, "max") {
        score += 14;
    }
    if has_segment_token(&mid, "reasoner") || has_segment_token(&mid, "r1") {
        score += 12;
    }
    if has_segment_token(&mid, "codex") {
        score += 6;
    }
    if has_segment_token(&mid, "flash") && !has_segment_token(spec_lower, "flash") {
        score -= 8;
    }
    if has_segment_token(&mid, "haiku") && !has_segment_token(spec_lower, "haiku") {
        score -= 16;
    }
    if is_budget_variant(&mid) && !spec_requests_budget_variant(spec_lower) {
        score -= 40;
    }
    if has_segment_token(&mid, "preview") || has_segment_token(&mid, "exp") {
        score -= 2;
    }

    let (major, minor) = extract_version_score(&mid);
    (score, major, minor)
}

fn pick_best_candidate<'a>(
    candidates: &[&'a ModelCatalogEntry],
    spec_lower: &str,
) -> Option<&'a ModelCatalogEntry> {
    candidates.iter().copied().max_by(|a, b| {
        let sa = candidate_flagship_score(a, spec_lower);
        let sb = candidate_flagship_score(b, spec_lower);
        sa.cmp(&sb).then_with(|| b.id.cmp(&a.id))
    })
}

// ============================================================================
// Subprocess Probes
// ============================================================================

async fn probe_models_via_rpc(
    pi_bin: &Path,
    child_path: &str,
) -> Result<Vec<ModelCatalogEntry>, String> {
    let mut child = Command::new(pi_bin)
        .args(["--mode", "rpc", "--no-session"])
        .env("PATH", child_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("failed to spawn {} --mode rpc: {e}", pi_bin.display()))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "failed to acquire pi RPC stdin".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to acquire pi RPC stdout".to_string())?;

    let probe_fut = async {
        stdin
            .write_all(b"{\"id\":\"req-1\",\"type\":\"get_available_models\"}\n")
            .await
            .map_err(|e| format!("failed to write RPC get_available_models: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("failed to flush RPC stdin: {e}"))?;

        let mut reader = BufReader::new(stdout).lines();
        while let Some(line) = reader
            .next_line()
            .await
            .map_err(|e| format!("failed to read RPC stdout: {e}"))?
        {
            let trimmed = line.trim();
            if trimmed.is_empty() || !trimmed.starts_with('{') {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                let is_response = val.get("type").and_then(Value::as_str) == Some("response");
                let matches_id = val.get("id").and_then(Value::as_str) == Some("req-1");
                if is_response && matches_id {
                    return parse_rpc_models_response(trimmed);
                }
            }
        }
        Err("pi RPC stdout closed before get_available_models response".to_string())
    };

    let result = timeout(RPC_PROBE_TIMEOUT, probe_fut)
        .await
        .map_err(|_| "timed out waiting for pi RPC get_available_models".to_string())?;

    drop(stdin);
    let _ = child.kill().await;
    let _ = child.wait().await;
    result
}

async fn probe_models_via_cli(
    pi_bin: &Path,
    child_path: &str,
) -> Result<Vec<ModelCatalogEntry>, String> {
    let mut cmd = Command::new(pi_bin);
    cmd.args(["--offline", "--list-models"])
        .env("PATH", child_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = timeout(CLI_PROBE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "timed out waiting for pi --offline --list-models".to_string())?
        .map_err(|e| format!("failed to run pi --offline --list-models: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "exit status {}: {}",
            output.status,
            stderr.trim()
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_list_models_output(&stdout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn sample_rpc_json() -> &'static str {
        r#"{
          "type": "response",
          "id": "req-1",
          "command": "get_available_models",
          "success": true,
          "data": {
            "models": [
              { "provider": "openai", "id": "gpt-5-nano", "reasoning": true, "contextWindow": 128000 },
              { "provider": "openai", "id": "gpt-5-mini", "reasoning": true, "contextWindow": 200000 },
              { "provider": "openai", "id": "gpt-5", "name": "GPT-5", "reasoning": true, "contextWindow": 400000, "thinkingLevels": ["off", "low", "medium", "high"] },
              { "provider": "google", "id": "gemini-2.5-flash-lite", "reasoning": false, "contextWindow": 1000000 },
              { "provider": "google", "id": "gemini-2.5-flash", "reasoning": true, "contextWindow": 1000000 },
              { "provider": "google", "id": "gemini-2.5-pro", "reasoning": true, "contextWindow": 1000000 },
              { "provider": "anthropic", "id": "claude-haiku-4", "reasoning": false, "contextWindow": 200000 },
              { "provider": "anthropic", "id": "claude-sonnet-4-5", "reasoning": true, "contextWindow": 200000 },
              { "provider": "anthropic", "id": "claude-opus-4-5", "reasoning": true, "contextWindow": 200000 },
              { "provider": "deepseek", "id": "deepseek-chat", "reasoning": false, "contextWindow": 128000 },
              { "provider": "deepseek", "id": "deepseek-reasoner", "reasoning": true, "contextWindow": 128000 }
            ]
          }
        }"#
    }

    #[test]
    fn parse_settings_json_extracts_all_fields() {
        let raw = r#"{
            "defaultProvider": "google",
            "defaultModel": "gemini-2.5-pro",
            "defaultThinkingLevel": "high",
            "modelThinkingLevels": {
                "openai/gpt-5": "xhigh",
                "claude-sonnet-4-5": "medium"
            },
            "enabledModels": [
                "openai/gpt-5",
                "anthropic/claude-sonnet-4-5:high"
            ]
        }"#;

        let settings = parse_settings_json(raw).unwrap();
        assert_eq!(settings.default_provider.as_deref(), Some("google"));
        assert_eq!(settings.default_model.as_deref(), Some("gemini-2.5-pro"));
        assert_eq!(
            settings.canonical_default_model().as_deref(),
            Some("google/gemini-2.5-pro")
        );
        assert_eq!(settings.default_thinking_level, Some(ThinkingEffort::High));
        assert_eq!(
            settings.model_thinking_levels.get("openai/gpt-5"),
            Some(&ThinkingEffort::Xhigh)
        );
        assert_eq!(
            settings.model_thinking_levels.get("anthropic/claude-sonnet-4-5"),
            Some(&ThinkingEffort::High)
        );
        assert_eq!(
            settings.enabled_models,
            vec!["openai/gpt-5", "anthropic/claude-sonnet-4-5"]
        );
    }

    #[test]
    fn parse_rpc_models_response_and_flagship_resolution() {
        let mut models = parse_rpc_models_response(sample_rpc_json()).unwrap();
        assert_eq!(models.len(), 11);

        let settings = parse_settings_json(
            r#"{
                "defaultProvider": "openai",
                "defaultModel": "gpt-5",
                "defaultThinkingLevel": "high",
                "modelThinkingLevels": { "openai/gpt-5": "xhigh" },
                "enabledModels": ["anthropic/claude-sonnet-4-5"]
            }"#,
        )
        .unwrap();
        apply_settings_to_entries(&mut models, &settings);

        // Exact provider/id match
        let exact = resolve_model_in_catalog(Some("google/gemini-2.5-flash"), &models, &settings);
        assert_eq!(exact.model.as_deref(), Some("google/gemini-2.5-flash"));
        assert_eq!(exact.brand, ProviderBrand::Gemini);
        assert_eq!(exact.family_slug, "gemini");

        // Unique model_id match
        let unique = resolve_model_in_catalog(Some("gpt-5"), &models, &settings);
        assert_eq!(unique.model.as_deref(), Some("openai/gpt-5"));
        assert_eq!(unique.default_thinking, Some(ThinkingEffort::Xhigh));
        assert_eq!(
            unique.supported_thinking,
            vec![
                ThinkingEffort::Off,
                ThinkingEffort::Low,
                ThinkingEffort::Medium,
                ThinkingEffort::High
            ]
        );

        // Family flagship skips lite/mini/nano
        let gem = resolve_model_in_catalog(Some("gemini"), &models, &settings);
        assert_eq!(gem.model.as_deref(), Some("google/gemini-2.5-pro"));
        assert_eq!(gem.family_slug, "gemini");

        let gpt = resolve_model_in_catalog(Some("gpt"), &models, &settings);
        assert_eq!(gpt.model.as_deref(), Some("openai/gpt-5"));
        assert_eq!(gpt.family_slug, "gpt");

        // Pinned model in family wins flagship preference (sonnet is pinned)
        let claude = resolve_model_in_catalog(Some("claude"), &models, &settings);
        assert_eq!(claude.model.as_deref(), Some("anthropic/claude-sonnet-4-5"));

        // Explicit lite/mini/nano request resolves to budget variant
        let lite = resolve_model_in_catalog(Some("flash-lite"), &models, &settings);
        assert_eq!(lite.model.as_deref(), Some("google/gemini-2.5-flash-lite"));

        let mini = resolve_model_in_catalog(Some("gpt-5-mini"), &models, &settings);
        assert_eq!(mini.model.as_deref(), Some("openai/gpt-5-mini"));

        // DeepSeek prefers reasoner flagship over chat
        let ds = resolve_model_in_catalog(Some("deepseek"), &models, &settings);
        assert_eq!(ds.model.as_deref(), Some("deepseek/deepseek-reasoner"));

        // None resolves to user default
        let def = resolve_model_in_catalog(None, &models, &settings);
        assert_eq!(def.model.as_deref(), Some("openai/gpt-5"));
        assert_eq!(def.default_thinking, Some(ThinkingEffort::Xhigh));

        // Explicit unknown provider/id preserves raw fallback
        let custom = resolve_model_in_catalog(Some("openrouter/my-custom-x1"), &models, &settings);
        assert_eq!(custom.model.as_deref(), Some("openrouter/my-custom-x1"));
        assert_eq!(custom.brand, ProviderBrand::Other);
        assert_eq!(custom.family_slug, "my");
    }

    #[test]
    fn parse_list_models_output_handles_table_and_slash_formats() {
        let table = "\
provider    model                  context  max-out  thinking  images
openai      gpt-5                  400K     128K     yes       yes
google      gemini-2.5-pro         1M       64K      yes       yes
deepseek/deepseek-r1 128K reasoning
";
        let entries = parse_list_models_output(table);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].id, "openai/gpt-5");
        assert_eq!(entries[0].context_window, Some(400_000));
        assert!(entries[0].reasoning);
        assert_eq!(entries[1].id, "google/gemini-2.5-pro");
        assert_eq!(entries[1].context_window, Some(1_000_000));
        assert_eq!(entries[2].id, "deepseek/deepseek-r1");
        assert!(entries[2].reasoning);
    }

    #[tokio::test]
    async fn catalog_persists_cache_and_reloads_settings_on_change() {
        let dir = env::temp_dir().join(format!("pi-slice-catalog-test-{}", util::uuid_v7()));
        fs::create_dir_all(&dir).unwrap();
        let settings_path = dir.join("settings.json");

        fs::write(
            &settings_path,
            r#"{"defaultProvider":"google","defaultModel":"gemini-2.5-pro","defaultThinkingLevel":"medium"}"#,
        )
        .unwrap();

        let catalog = ModelCatalog::with_settings_path(dir.clone(), settings_path.clone());
        let parsed = parse_rpc_models_response(sample_rpc_json()).unwrap();
        catalog.update_cached_models(parsed).await;

        let snap = catalog.snapshot().await;
        assert_eq!(snap.default_model.as_deref(), Some("google/gemini-2.5-pro"));
        assert_eq!(snap.default_thinking, Some(ThinkingEffort::Medium));
        assert!(catalog.cache_path().is_file());

        // Reload fresh catalog from cache on disk
        let reloaded = ModelCatalog::with_settings_path(dir.clone(), settings_path.clone());
        let snap2 = reloaded.snapshot().await;
        assert_eq!(snap2.models.len(), 11);
        assert_eq!(snap2.default_model.as_deref(), Some("google/gemini-2.5-pro"));

        let resolved = reloaded.resolve_model(Some("gemini")).await;
        assert_eq!(resolved.model.as_deref(), Some("google/gemini-2.5-pro"));

        // Edit settings.json -> mtime/size stamp invalidates cache automatically
        fs::write(
            &settings_path,
            r#"{"defaultProvider":"openai","defaultModel":"gpt-5","defaultThinkingLevel":"xhigh","enabledModels":["deepseek/deepseek-reasoner"]}"#,
        )
        .unwrap();
        let snap3 = reloaded.snapshot().await;
        assert_eq!(snap3.default_model.as_deref(), Some("openai/gpt-5"));
        assert_eq!(snap3.default_thinking, Some(ThinkingEffort::Xhigh));
        assert!(snap3
            .models
            .iter()
            .any(|m| m.id == "deepseek/deepseek-reasoner" && m.pinned));

        // set_scoped_models preserves unrelated settings keys and supports glob `*` matching
        fs::write(
            &settings_path,
            r#"{"defaultProvider":"openai","defaultModel":"gpt-5","customField":"preserve-me","enabledModels":["openai/gpt-5"]}"#,
        )
        .unwrap();
        let (updated_scoped, _updated_models) = reloaded
            .set_scoped_models(vec![
                "google/*".to_string(),
                "deepseek/deepseek-reasoner".to_string(),
            ])
            .await
            .unwrap();
        assert_eq!(updated_scoped.len(), 2);
        let raw_settings: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(raw_settings["customField"], "preserve-me");
        assert_eq!(raw_settings["defaultProvider"], "openai");
        assert_eq!(
            raw_settings["enabledModels"],
            serde_json::json!(["google/*", "deepseek/deepseek-reasoner"])
        );
        let snap4 = reloaded.snapshot().await;
        assert_eq!(snap4.scoped_models.len(), 2);
        assert!(snap4
            .models
            .iter()
            .any(|m| m.provider == "google" && m.pinned));
        assert!(snap4
            .models
            .iter()
            .any(|m| m.id == "deepseek/deepseek-reasoner" && m.pinned));
        assert!(snap4
            .models
            .iter()
            .all(|m| m.provider != "openai" || !m.pinned));

        // discover_pi_commands scans workspace .pi/{skills,prompts}
        let ws = dir.join("ws");
        fs::create_dir_all(ws.join(".pi/skills/my-audit")).unwrap();
        fs::write(
            ws.join(".pi/skills/my-audit/SKILL.md"),
            "---\nname: my-audit\ndescription: Custom audit skill\n---\n# Body\n",
        )
        .unwrap();
        fs::create_dir_all(ws.join(".pi/prompts")).unwrap();
        fs::write(
            ws.join(".pi/prompts/quick-review.md"),
            "---\ndescription: Quick review prompt\n---\nReview the diff.\n",
        )
        .unwrap();
        let cmds = discover_pi_commands(Some(ws.to_str().unwrap()));
        assert!(cmds.iter().any(|c| c.name == "/skill:my-audit" && c.source == "skill"));
        assert!(cmds.iter().any(|c| c.name == "/quick-review" && c.source == "prompt"));

        // Verify thinkingLevelMap exact extraction (MiMo, Carbon, Neon, Helium)
        let map_rpc = r#"{"type":"response","success":true,"data":{"models":[
            {"provider":"xiaomi-token-plan-cn","id":"mimo-v2.6-pro","name":"MiMo-V2.6-Pro","reasoning":true,"thinkingLevelMap":{"off":"off","minimal":null,"low":null,"medium":null,"high":"high","xhigh":null,"max":null}},
            {"provider":"google-ai-ultra","id":"gemini-4-carbon","name":"Gemini Carbon","reasoning":true,"thinkingLevelMap":{"off":null,"minimal":null,"low":"low","medium":"medium","high":"high","xhigh":null,"max":null}},
            {"provider":"google-ai-ultra","id":"gemini-4-neon","name":"Gemini Neon","reasoning":true,"thinkingLevelMap":{"off":null,"minimal":null,"low":"low","medium":"medium","high":"high","xhigh":"xhigh","max":null}},
            {"provider":"google-ai-ultra","id":"gemini-helium","name":"Gemini Helium","reasoning":true,"thinkingLevelMap":{"off":null,"minimal":"minimal","low":"low","medium":"medium","high":"high","xhigh":"xhigh","max":null}}
        ]}}"#;
        let mapped = parse_rpc_models_response(map_rpc).unwrap();
        assert_eq!(mapped[0].brand, ProviderBrand::Xiaomi);
        assert_eq!(
            mapped[0].supported_thinking,
            vec![ThinkingEffort::Off, ThinkingEffort::High]
        );
        assert_eq!(
            mapped[1].supported_thinking,
            vec![
                ThinkingEffort::Low,
                ThinkingEffort::Medium,
                ThinkingEffort::High
            ]
        );
        assert_eq!(
            mapped[2].supported_thinking,
            vec![
                ThinkingEffort::Low,
                ThinkingEffort::Medium,
                ThinkingEffort::High,
                ThinkingEffort::Xhigh
            ]
        );
        assert_eq!(
            mapped[3].supported_thinking,
            vec![
                ThinkingEffort::Minimal,
                ThinkingEffort::Low,
                ThinkingEffort::Medium,
                ThinkingEffort::High,
                ThinkingEffort::Xhigh
            ]
        );

        // Stale cache (no schemaVersion) re-classifies brand & clears last_refreshed_at
        let stale_cache_dir = dir.join("stale");
        fs::create_dir_all(&stale_cache_dir).unwrap();
        fs::write(
            stale_cache_dir.join(MODELS_CACHE_FILE),
            r#"{"updatedAt":1700000000000,"models":[{"id":"xiaomi-token-plan-cn/mimo-v2.6-pro","provider":"xiaomi-token-plan-cn","modelId":"mimo-v2.6-pro","label":"MiMo-V2.6-Pro","brand":"other","familySlug":"mimo","pinned":false,"isDefault":false,"reasoning":true,"defaultThinking":null,"supportedThinking":[],"contextWindow":200000}]}"#,
        )
        .unwrap();
        let stale_cat = ModelCatalog::with_settings_path(stale_cache_dir, settings_path.clone());
        let stale_snap = stale_cat.snapshot().await;
        assert_eq!(stale_snap.models[0].brand, ProviderBrand::Xiaomi);
        assert!(stale_cat.state.read().await.last_refreshed_at.is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn subprocess_rpc_and_cli_fallback_probes_work_with_mock_pi() {
        use std::os::unix::fs::PermissionsExt;

        let dir = env::temp_dir().join(format!("pi-slice-probe-test-{}", util::uuid_v7()));
        fs::create_dir_all(&dir).unwrap();

        // 1. Mock RPC binary
        let mock_rpc = dir.join("mock-pi-rpc");
        fs::write(
            &mock_rpc,
            r#"#!/bin/sh
echo '{"type":"session_ready"}'
while IFS= read -r line; do
  case "$line" in
    *get_available_models*)
      echo '{"type":"response","id":"req-1","success":true,"data":{"models":[{"provider":"openai","id":"gpt-5","reasoning":true},{"provider":"google","id":"gemini-2.5-pro","reasoning":true}]}}'
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();
        fs::set_permissions(&mock_rpc, fs::Permissions::from_mode(0o755)).unwrap();

        let rpc_models = probe_models_via_rpc(&mock_rpc, &util::enhanced_child_path())
            .await
            .unwrap();
        assert_eq!(rpc_models.len(), 2);
        assert_eq!(rpc_models[0].id, "openai/gpt-5");
        assert_eq!(rpc_models[1].id, "google/gemini-2.5-pro");

        // 2. Mock CLI --offline --list-models binary
        let mock_cli = dir.join("mock-pi-cli");
        fs::write(
            &mock_cli,
            r#"#!/bin/sh
cat <<'EOF'
provider   model            context  max-out  thinking  images
anthropic  claude-sonnet-4  200K     64K      yes       yes
EOF
"#,
        )
        .unwrap();
        fs::set_permissions(&mock_cli, fs::Permissions::from_mode(0o755)).unwrap();

        let cli_models = probe_models_via_cli(&mock_cli, &util::enhanced_child_path())
            .await
            .unwrap();
        assert_eq!(cli_models.len(), 1);
        assert_eq!(cli_models[0].id, "anthropic/claude-sonnet-4");
        assert!(cli_models[0].reasoning);

        let _ = fs::remove_dir_all(&dir);
    }
}
