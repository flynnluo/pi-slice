pub mod archive;
pub mod storage;
pub mod worktree;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use crate::domain::{
    AgentNodeSummary, BoardArchiveReason, BoardEvent, BoardListEntry, BoardNodePreview,
    BoardSnapshot, BoardTitleSource, BoundConversationState, LiveActivity, NodeStatus, ParentKind,
    PeerEdge, WorktreeInfo,
};
use crate::util;

pub use storage::{normalize_workspace_cwd, pending_board_id};

/// Lightweight cross-board link between a live/mounted node and its archived `.jsonl` session.
#[derive(Debug, Clone)]
pub struct LiveSessionAttachment {
    pub board_id: String,
    pub board_title: String,
    pub node_id: String,
    pub session_id: String,
    pub session_file: Option<String>,
    pub status: NodeStatus,
    pub activity_kind: String,
}

const MAX_RETAINED_EDGES_PER_BOARD: usize = 64;

/// Sanitizes an explicit user-supplied handle into lowercase `[a-z0-9_-]` without leading `@`.
pub fn sanitize_handle(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('@');
    let mut out = String::with_capacity(trimmed.len().min(24));
    let mut prev_sep = false;

    for ch in trimmed.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_sep = false;
        } else if lower == '-' || lower == '_' {
            if !out.is_empty() && !prev_sep {
                out.push(lower);
                prev_sep = true;
            }
        } else if !out.is_empty() && !prev_sep {
            out.push('-');
            prev_sep = true;
        }
        if out.len() >= 24 {
            break;
        }
    }

    while out.ends_with('-') || out.ends_with('_') {
        out.pop();
    }
    out
}

fn derive_board_title(workspace_cwd: &str, _pending: bool) -> String {
    let base = Path::new(workspace_cwd)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match base {
        Some(name) => name.to_string(),
        None => "Pi Slice Board".to_string(),
    }
}

fn is_default_board_title(title: &str, workspace_cwd: &str) -> bool {
    let t = title.trim();
    if t.is_empty() {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    if lower == "untitled"
        || lower == "pi-slice"
        || lower == "pi slice board"
        || lower == "new board"
        || lower.ends_with("(pending)")
    {
        return true;
    }
    let base = Path::new(workspace_cwd)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .unwrap_or("");
    if !base.is_empty() && lower == base.to_ascii_lowercase() {
        return true;
    }
    false
}

/// Applies a bound-conversation title to `board` honoring `title_source` precedence.
/// Returns `true` when `board.title` or `board.title_source` changed.
fn apply_bound_title(
    board: &mut BoardSnapshot,
    cleaned: &str,
    live: bool,
    conv_changed: bool,
) -> bool {
    if board.title_source == BoardTitleSource::Manual {
        return false;
    }
    if !live && !conv_changed && board.title_source == BoardTitleSource::BoundLive {
        return false;
    }
    let next = util::truncate_chars(cleaned, 64);
    let next_src = if live {
        BoardTitleSource::BoundLive
    } else {
        BoardTitleSource::BoundFallback
    };
    let mut changed = false;
    if board.title != next {
        board.title = next;
        changed = true;
    }
    if board.title_source != next_src {
        board.title_source = next_src;
        changed = true;
    }
    changed
}

/// Reverts an auto-derived bound title back to the workspace basename (manual titles stay).
fn revert_auto_title(board: &mut BoardSnapshot) -> bool {
    if matches!(
        board.title_source,
        BoardTitleSource::Default | BoardTitleSource::Manual
    ) {
        return false;
    }
    board.title = derive_board_title(&board.workspace_cwd, false);
    board.title_source = BoardTitleSource::Default;
    true
}

fn allocate_unique_board_title(
    boards: &HashMap<String, BoardSnapshot>,
    base_title: String,
) -> String {
    let existing_titles: HashSet<String> = boards
        .values()
        .map(|b| b.title.trim().to_ascii_lowercase())
        .collect();
    if !existing_titles.contains(&base_title.to_ascii_lowercase()) {
        return base_title;
    }
    let mut idx = 2usize;
    loop {
        let candidate = format!("{base_title} {idx}");
        if !existing_titles.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
        idx += 1;
    }
}

fn make_unique_handle(base: &str, existing: &HashSet<String>) -> String {
    let base_lower = base.to_ascii_lowercase();
    if !existing.contains(&base_lower) {
        return base_lower;
    }
    let mut suffix: usize = 2;
    loop {
        let candidate = format!("{base_lower}-{suffix}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Thread-safe, conversation-scoped persistent board manager.
pub struct BoardManager {
    data_dir: PathBuf,
    boards: RwLock<HashMap<String, BoardSnapshot>>,
}

impl BoardManager {
    /// Loads all persisted conversation boards from `${data_dir}/boards/*.json`.
    /// Any node whose persisted status was active (`Spawning`/`Running`/`Compacting`) or
    /// `Idle` transitions to `NodeStatus::Hibernated` on cold daemon startup while keeping
    /// all cards intact.
    pub fn open(data_dir: PathBuf) -> Result<Self, String> {
        let loaded = storage::load_all_boards(&data_dir)?;
        let now = util::now_ms();
        let mut map = HashMap::with_capacity(loaded.len());

        for mut board in loaded {
            let mut dirty = false;
            if let Some(clean) = board.title.strip_suffix(" (pending)") {
                let trimmed = clean.trim();
                board.title = if trimmed.is_empty() {
                    derive_board_title(&board.workspace_cwd, false)
                } else {
                    trimmed.to_string()
                };
                dirty = true;
            } else if board.title == "Pending board" {
                board.title = derive_board_title(&board.workspace_cwd, false);
                dirty = true;
            }
            // v0.5.0-rc1 migration: infer `title_source` for boards persisted before the field existed.
            if board.title_source == BoardTitleSource::Default
                && !is_default_board_title(&board.title, &board.workspace_cwd)
            {
                board.title_source = if board.bound_conversation_title.as_deref()
                    == Some(board.title.as_str())
                {
                    BoardTitleSource::BoundFallback
                } else {
                    BoardTitleSource::Manual
                };
                dirty = true;
            }
            // Legacy migration: UUID-keyed boards from v0.3.0 automatically record bound_conversation_id.
            if !board.pending
                && board.bound_conversation_id.is_none()
                && !board.board_id.starts_with("board-")
                && !board.board_id.starts_with("pending-")
                && !board.board_id.trim().is_empty()
            {
                board.bound_conversation_id = Some(board.board_id.clone());
                dirty = true;
            }
            for node in &mut board.nodes {
                if node.status.is_active() || node.status == NodeStatus::Idle {
                    let was_active = node.status.is_active();
                    node.status = NodeStatus::Hibernated;
                    if was_active {
                        node.finished_at.get_or_insert(now);
                        node.activity = LiveActivity::settled("Hibernated after restart", now);
                    }
                    node.updated_at = now;
                    dirty = true;
                }
                if node.touched_files.is_empty() && node.diff_stat.is_some() {
                    node.diff_stat = None;
                    dirty = true;
                } else if node
                    .diff_stat
                    .as_deref()
                    .is_some_and(|s| s.contains('\n'))
                {
                    let count = node.touched_files.len();
                    let noun = if count == 1 { "file" } else { "files" };
                    node.diff_stat = Some(format!("{count} {noun}"));
                    dirty = true;
                }
            }
            if dirty {
                board.revision = board.revision.saturating_add(1);
                board.updated_at = now;
                storage::save_board(&data_dir, &board)?;
            }
            map.insert(board.board_id.clone(), board);
        }

        Ok(Self {
            data_dir,
            boards: RwLock::new(map),
        })
    }

    /// Returns the plugin data root directory backing this `BoardManager`.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Lists all persisted boards sorted by `updated_at` descending.
    pub fn list_boards(&self) -> Vec<BoardListEntry> {
        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<BoardListEntry> = guard
            .values()
            .map(|b| {
                let mut sorted_nodes = b.nodes.clone();
                sorted_nodes.sort_by(|a, b| {
                    let a_act = u8::from(a.status.is_active());
                    let b_act = u8::from(b.status.is_active());
                    b_act
                        .cmp(&a_act)
                        .then_with(|| b.created_at.cmp(&a.created_at))
                        .then_with(|| a.handle.cmp(&b.handle))
                });
                let nodes: Vec<BoardNodePreview> = sorted_nodes
                    .into_iter()
                    .map(|n| BoardNodePreview {
                        node_id: n.node_id,
                        handle: n.handle,
                        parent: n.parent,
                        brand: n.brand,
                        model: n.model,
                        thinking: n.thinking,
                        mode: n.mode,
                        status: n.status,
                        activity_kind: n.activity.kind,
                        activity_summary: util::truncate_chars(n.activity.summary.trim(), 80),
                        started_at: n.started_at,
                        finished_at: n.finished_at,
                        context_pct: n.context_pct,
                        decode_tps: n.decode_tps,
                        updated_at: n.updated_at,
                        engine: n.engine,
                        subagent_type: n.native_meta.as_ref().map(|m| m.subagent_type.clone()),
                        display_name: None,
                    })
                    .collect();

                BoardListEntry {
                    board_id: b.board_id.clone(),
                    workspace_cwd: b.workspace_cwd.clone(),
                    title: b.title.clone(),
                    pending: b.pending,
                    node_count: b.nodes.len(),
                    running_count: b.nodes.iter().filter(|n| n.status.is_active()).count(),
                    updated_at: b.updated_at,
                    nodes,
                    bound_conversation_id: b.bound_conversation_id.clone(),
                    bound_conversation_title: b.bound_conversation_title.clone(),
                    title_source: b.title_source,
                    bound_conversation_stale: false,
                    bound_conversation_state: BoundConversationState::Unknown,
                    archived: b.archived,
                    archived_at: b.archived_at,
                    archive_reason: b.archive_reason,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.board_id.cmp(&b.board_id))
        });
        out
    }

    /// Returns a cloned snapshot of `board_id` if present.
    pub fn get_snapshot(&self, board_id: &str) -> Option<BoardSnapshot> {
        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        guard.get(board_id).cloned()
    }

    /// Finds the board currently bound to AGY conversation `conv_id` (1:1 unique binding).
    pub fn find_board_by_conversation(&self, conv_id: &str) -> Option<BoardSnapshot> {
        let trimmed = conv_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        if let Some(exact) = guard.get(trimmed) {
            if exact.bound_conversation_id.as_deref() == Some(trimmed) {
                return Some(exact.clone());
            }
        }
        guard
            .values()
            .find(|b| b.bound_conversation_id.as_deref() == Some(trimmed))
            .cloned()
    }

    /// Binds `board_id` exclusively (1:1) to AGY conversation `conv_id`.
    /// If another board previously owned `conv_id`, clears that board's binding and returns it.
    pub fn bind_board(
        &self,
        board_id: &str,
        conv_id: &str,
        title: Option<&str>,
        workspace_cwd: Option<&str>,
    ) -> Result<(BoardSnapshot, Option<BoardSnapshot>), String> {
        let bid = board_id.trim();
        let cid = conv_id.trim();
        if bid.is_empty() || cid.is_empty() {
            return Err("board_id and conversation_id must not be empty".to_string());
        }
        let now = util::now_ms();
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        if !guard.contains_key(bid) {
            return Err(format!("board not found: {bid}"));
        }

        // Enforce 1:1 uniqueness by unbinding any previous owner of `cid`.
        let prev_owner_id = guard
            .iter()
            .find(|(k, b)| k.as_str() != bid && b.bound_conversation_id.as_deref() == Some(cid))
            .map(|(k, _)| k.clone());

        let previous_owner = if let Some(prev_id) = prev_owner_id {
            if let Some(prev) = guard.get_mut(&prev_id) {
                prev.bound_conversation_id = None;
                prev.bound_conversation_title = None;
                revert_auto_title(prev);
                prev.revision = prev.revision.saturating_add(1);
                prev.updated_at = now;
                storage::save_board(&self.data_dir, prev)?;
                Some(prev.clone())
            } else {
                None
            }
        } else {
            None
        };

        let target = guard.get_mut(bid).expect("verified above");
        let conv_changed = target.bound_conversation_id.as_deref() != Some(cid);
        target.bound_conversation_id = Some(cid.to_string());
        let cleaned_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| util::truncate_chars(s, 80));
        if let Some(ref ct) = cleaned_title {
            // Titles supplied at bind time come from the AGY list (live or fallback); a later
            // `update_bound_title(.., live = true)` upgrades fallback titles automatically.
            apply_bound_title(target, ct, false, conv_changed);
        }
        target.bound_conversation_title = cleaned_title;
        target.pending = false;
        if target.archived
            && matches!(
                target.archive_reason,
                Some(BoardArchiveReason::AgyArchived | BoardArchiveReason::AgyDeleted)
            )
        {
            target.archived = false;
            target.archived_at = None;
            target.archive_reason = None;
        }
        if let Some(ws) = workspace_cwd.map(str::trim).filter(|s| !s.is_empty()) {
            target.workspace_cwd = normalize_workspace_cwd(ws);
        }
        target.revision = target.revision.saturating_add(1);
        target.updated_at = now;
        storage::save_board(&self.data_dir, target)?;

        Ok((target.clone(), previous_owner))
    }

    /// Removes any AGY conversation binding from `board_id`, making it a standalone Pi board.
    pub fn unbind_board(&self, board_id: &str) -> Result<BoardSnapshot, String> {
        let bid = board_id.trim();
        let now = util::now_ms();
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let target = guard
            .get_mut(bid)
            .ok_or_else(|| format!("board not found: {bid}"))?;
        if target.bound_conversation_id.is_some() || target.bound_conversation_title.is_some() {
            target.bound_conversation_id = None;
            target.bound_conversation_title = None;
            revert_auto_title(target);
            target.revision = target.revision.saturating_add(1);
            target.updated_at = now;
            storage::save_board(&self.data_dir, target)?;
        }
        Ok(target.clone())
    }

    /// Updates `bound_conversation_title` on `board_id` (treated as a live LS title).
    pub fn update_bound_conversation_title(&self, board_id: &str, title: &str) -> bool {
        self.update_bound_title(board_id, title, true)
    }

    /// Updates the bound conversation title and keeps `board.title` aligned according to
    /// `title_source` precedence (`Manual` never overwritten; `BoundLive` never downgraded).
    pub fn update_bound_title(&self, board_id: &str, title: &str, live: bool) -> bool {
        let cleaned = util::truncate_chars(title.trim(), 80);
        if cleaned.is_empty() {
            return false;
        }
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let Some(board) = guard.get_mut(board_id.trim()) else {
            return false;
        };
        if board.bound_conversation_id.is_none() {
            return false;
        }
        if !live && board.title_source == BoardTitleSource::BoundLive {
            return false;
        }
        let bound_changed = board.bound_conversation_title.as_deref() != Some(cleaned.as_str());
        let title_changed = apply_bound_title(board, &cleaned, live, false);
        if !bound_changed && !title_changed {
            return false;
        }
        board.bound_conversation_title = Some(cleaned);
        board.revision = board.revision.saturating_add(1);
        let _ = storage::save_board(&self.data_dir, board);
        true
    }

    /// Marks a board as softly archived (preserving all Pi nodes, edges, and `.jsonl` files).
    pub fn archive_board(
        &self,
        board_id: &str,
        reason: BoardArchiveReason,
    ) -> Result<BoardSnapshot, String> {
        let bid = board_id.trim();
        let now = util::now_ms();
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let board = guard
            .get_mut(bid)
            .ok_or_else(|| format!("board not found: {bid}"))?;
        if !board.archived || board.archive_reason != Some(reason) {
            board.archived = true;
            board.archived_at.get_or_insert(now);
            board.archive_reason = Some(reason);
            board.revision = board.revision.saturating_add(1);
            board.updated_at = now;
            storage::save_board(&self.data_dir, board)?;
        }
        Ok(board.clone())
    }

    /// Restores an archived board back to the default Global/Switcher lists.
    /// When `unbind` is `true`, also removes its AGY conversation binding (turning it into a
    /// standalone board so it won't be re-archived by a deleted/archived AGY parent).
    pub fn restore_board(
        &self,
        board_id: &str,
        unbind: bool,
    ) -> Result<BoardSnapshot, String> {
        let bid = board_id.trim();
        let now = util::now_ms();
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let board = guard
            .get_mut(bid)
            .ok_or_else(|| format!("board not found: {bid}"))?;
        let mut changed = false;
        if board.archived || board.archived_at.is_some() || board.archive_reason.is_some() {
            board.archived = false;
            board.archived_at = None;
            board.archive_reason = None;
            changed = true;
        }
        if unbind && (board.bound_conversation_id.is_some() || board.bound_conversation_title.is_some())
        {
            board.bound_conversation_id = None;
            board.bound_conversation_title = None;
            revert_auto_title(board);
            changed = true;
        }
        if changed {
            board.revision = board.revision.saturating_add(1);
            board.updated_at = now;
            storage::save_board(&self.data_dir, board)?;
        }
        Ok(board.clone())
    }

    /// Updates only the `archive_reason` on an already-archived board (e.g. `AgyArchived` -> `AgyDeleted`).
    pub fn update_archive_reason(&self, board_id: &str, reason: BoardArchiveReason) -> bool {
        let bid = board_id.trim();
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let Some(board) = guard.get_mut(bid) else {
            return false;
        };
        if !board.archived || board.archive_reason == Some(reason) {
            return false;
        }
        board.archive_reason = Some(reason);
        if reason == BoardArchiveReason::AgyDeleted {
            revert_auto_title(board);
        }
        board.revision = board.revision.saturating_add(1);
        let _ = storage::save_board(&self.data_dir, board);
        true
    }

    /// Opens or creates a `pending: true` board keyed by the workspace hash when `AuxPane`
    /// launches before AGY binds a `conversation_id`.
    pub fn open_or_create_pending(&self, workspace_cwd: &str) -> Result<BoardSnapshot, String> {
        let norm_cwd = normalize_workspace_cwd(workspace_cwd);
        let board_id = pending_board_id(&norm_cwd);

        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&board_id) {
            return Ok(existing.clone());
        }

        let now = util::now_ms();
        let title = allocate_unique_board_title(&guard, derive_board_title(&norm_cwd, true));
        let board = BoardSnapshot {
            board_id: board_id.clone(),
            workspace_cwd: norm_cwd.clone(),
            pending: true,
            title,
            nodes: Vec::new(),
            edges: Vec::new(),
            created_at: now,
            updated_at: now,
            revision: 1,
            hidden_native_count: 0,
            bound_conversation_id: None,
            bound_conversation_title: None,
            title_source: BoardTitleSource::Default,
            bound_conversation_stale: false,
            bound_conversation_state: BoundConversationState::Unknown,
            archived: false,
            archived_at: None,
            archive_reason: None,
        };
        storage::save_board(&self.data_dir, &board)?;
        guard.insert(board_id, board.clone());
        Ok(board)
    }

    /// Opens an existing conversation board (either keyed by `conversation_id` or bound via
    /// `bound_conversation_id`), or atomically claims a matching `pending` board for the same
    /// normalized `workspace_cwd` (`pending = false`, re-keyed on disk and in every
    /// `AgentNodeSummary`), emitting `Some(BoardEvent::BoardRebound { .. })`.
    pub fn open_or_claim_board(
        &self,
        conversation_id: &str,
        workspace_cwd: &str,
    ) -> Result<(BoardSnapshot, Option<BoardEvent>), String> {
        let conv_id = conversation_id.trim();
        if conv_id.is_empty() {
            let pending = self.open_or_create_pending(workspace_cwd)?;
            return Ok((pending, None));
        }

        let norm_cwd = normalize_workspace_cwd(workspace_cwd);
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());

        // 1a. Existing board explicitly bound via bound_conversation_id (including manual board-<uuid>).
        let bound_key = guard
            .iter()
            .find(|(_, b)| b.bound_conversation_id.as_deref() == Some(conv_id))
            .map(|(k, _)| k.clone());
        if let Some(key) = bound_key {
            let existing = guard.get_mut(&key).expect("verified above");
            let mut dirty = false;
            if (existing.workspace_cwd.is_empty() || existing.workspace_cwd == ".")
                && norm_cwd != "."
            {
                existing.workspace_cwd = norm_cwd;
                dirty = true;
            }
            if existing.pending {
                existing.pending = false;
                dirty = true;
            }
            if dirty {
                existing.revision = existing.revision.saturating_add(1);
                existing.updated_at = util::now_ms();
                storage::save_board(&self.data_dir, existing)?;
            }
            return Ok((existing.clone(), None));
        }

        // 1b. Existing legacy board keyed directly by conversation_id -> backfill binding.
        if let Some(existing) = guard.get_mut(conv_id) {
            let mut dirty = false;
            if existing.bound_conversation_id.is_none() {
                existing.bound_conversation_id = Some(conv_id.to_string());
                dirty = true;
            }
            if (existing.workspace_cwd.is_empty() || existing.workspace_cwd == ".")
                && norm_cwd != "."
            {
                existing.workspace_cwd = norm_cwd;
                dirty = true;
            }
            if dirty {
                existing.revision = existing.revision.saturating_add(1);
                existing.updated_at = util::now_ms();
                storage::save_board(&self.data_dir, existing)?;
            }
            return Ok((existing.clone(), None));
        }

        // 2. Check for an existing pending board matching the same normalized workspace_cwd.
        let expected_pending_id = pending_board_id(&norm_cwd);
        let pending_key = if guard
            .get(&expected_pending_id)
            .map(|b| b.pending)
            .unwrap_or(false)
        {
            Some(expected_pending_id)
        } else {
            guard
                .values()
                .filter(|b| b.pending && normalize_workspace_cwd(&b.workspace_cwd) == norm_cwd)
                .max_by_key(|b| b.updated_at)
                .map(|b| b.board_id.clone())
        };

        if let Some(old_board_id) = pending_key {
            if let Some(mut board) = guard.remove(&old_board_id) {
                let now = util::now_ms();
                board.board_id = conv_id.to_string();
                board.pending = false;
                board.bound_conversation_id = Some(conv_id.to_string());
                board.workspace_cwd = norm_cwd.clone();
                if board.title.ends_with(" (pending)") || board.title == "Pending board" {
                    board.title = derive_board_title(&norm_cwd, false);
                }
                for node in &mut board.nodes {
                    node.board_id = conv_id.to_string();
                    node.updated_at = now;
                }
                board.revision = board.revision.saturating_add(1);
                board.updated_at = now;

                // Write new file first, then remove old pending file for crash safety.
                storage::save_board(&self.data_dir, &board)?;
                storage::delete_board_file(&self.data_dir, &old_board_id)?;
                guard.insert(conv_id.to_string(), board.clone());

                let event = BoardEvent::BoardRebound {
                    old_board_id,
                    new_board_id: conv_id.to_string(),
                    snapshot: board.clone(),
                };
                return Ok((board, Some(event)));
            }
        }

        // 3. Create brand-new conversation board.
        let now = util::now_ms();
        let title = allocate_unique_board_title(&guard, derive_board_title(&norm_cwd, false));
        let board = BoardSnapshot {
            board_id: conv_id.to_string(),
            workspace_cwd: norm_cwd.clone(),
            pending: false,
            title,
            nodes: Vec::new(),
            edges: Vec::new(),
            created_at: now,
            updated_at: now,
            revision: 1,
            hidden_native_count: 0,
            bound_conversation_id: Some(conv_id.to_string()),
            bound_conversation_title: None,
            title_source: BoardTitleSource::Default,
            bound_conversation_stale: false,
            bound_conversation_state: BoundConversationState::Unknown,
            archived: false,
            archived_at: None,
            archive_reason: None,
        };
        storage::save_board(&self.data_dir, &board)?;
        guard.insert(conv_id.to_string(), board.clone());
        Ok((board, None))
    }

    /// Ensures `board_id` exists in memory and on disk, creating it if absent.
    pub fn ensure_board(
        &self,
        board_id: &str,
        workspace_cwd: &str,
    ) -> Result<BoardSnapshot, String> {
        let trimmed = board_id.trim();
        if trimmed.is_empty() {
            return self.open_or_create_pending(workspace_cwd);
        }
        let norm_cwd = normalize_workspace_cwd(workspace_cwd);

        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get_mut(trimmed) {
            if (existing.workspace_cwd.is_empty() || existing.workspace_cwd == ".")
                && norm_cwd != "."
            {
                existing.workspace_cwd = norm_cwd;
                existing.revision = existing.revision.saturating_add(1);
                existing.updated_at = util::now_ms();
                storage::save_board(&self.data_dir, existing)?;
            }
            return Ok(existing.clone());
        }

        let now = util::now_ms();
        let pending = trimmed.starts_with("pending-");
        let bound_conv = (!pending && !trimmed.starts_with("board-")).then(|| trimmed.to_string());
        let title = allocate_unique_board_title(&guard, derive_board_title(&norm_cwd, pending));
        let board = BoardSnapshot {
            board_id: trimmed.to_string(),
            workspace_cwd: norm_cwd.clone(),
            pending,
            title,
            nodes: Vec::new(),
            edges: Vec::new(),
            created_at: now,
            updated_at: now,
            revision: 1,
            hidden_native_count: 0,
            bound_conversation_id: bound_conv,
            bound_conversation_title: None,
            title_source: BoardTitleSource::Default,
            bound_conversation_stale: false,
            bound_conversation_state: BoundConversationState::Unknown,
            archived: false,
            archived_at: None,
            archive_reason: None,
        };
        storage::save_board(&self.data_dir, &board)?;
        guard.insert(trimmed.to_string(), board.clone());
        Ok(board)
    }

    /// Allocates a unique per-board `@handle` (without leading `@`) and returns `(handle, handle_locked)`.
    /// Explicit names are sanitized and locked (`handle_locked = true`); otherwise the pure
    /// model-family slug (`gpt`, `gemini`, `claude`, `deepseek`, ...) is used with `handle_locked = false`.
    pub fn allocate_handle(
        &self,
        board_id: &str,
        explicit_name: Option<&str>,
        model_spec: Option<&str>,
    ) -> (String, bool) {
        let (base, locked) = match explicit_name.map(sanitize_handle).filter(|s| !s.is_empty()) {
            Some(name) => (name, true),
            None => (util::derive_family_slug(model_spec), false),
        };

        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        let existing: HashSet<String> = guard
            .get(board_id)
            .map(|b| {
                b.nodes
                    .iter()
                    .map(|n| n.handle.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();

        (make_unique_handle(&base, &existing), locked)
    }

    /// Adds (or replaces by `node_id`) a node on `board_id` and persists atomically.
    pub fn add_node(
        &self,
        board_id: &str,
        mut node: AgentNodeSummary,
    ) -> Result<AgentNodeSummary, String> {
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let board = guard
            .get_mut(board_id)
            .ok_or_else(|| format!("board not found: {board_id}"))?;

        let now = util::now_ms();
        node.board_id = board_id.to_string();
        if node.created_at == 0 {
            node.created_at = now;
        }
        node.updated_at = now;

        if let Some(existing) = board.nodes.iter_mut().find(|n| n.node_id == node.node_id) {
            *existing = node.clone();
        } else {
            board.nodes.push(node.clone());
        }

        board.revision = board.revision.saturating_add(1);
        board.updated_at = now;
        storage::save_board(&self.data_dir, board)?;
        Ok(node)
    }

    /// Resolves a node on `board_id` by exact `node_id` OR case-insensitive `@handle`/`handle`.
    pub fn resolve_node(&self, board_id: &str, target: &str) -> Option<AgentNodeSummary> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return None;
        }
        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        let board = guard.get(board_id)?;

        if let Some(node) = board.nodes.iter().find(|n| n.node_id == trimmed) {
            return Some(node.clone());
        }

        let handle_query = trimmed.trim_start_matches('@');
        board
            .nodes
            .iter()
            .find(|n| n.handle.eq_ignore_ascii_case(handle_query))
            .cloned()
    }

    /// Locates `(board_id, AgentNodeSummary)` across all boards by `node_id`.
    pub fn find_node_board(&self, node_id: &str) -> Option<(String, AgentNodeSummary)> {
        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        for (board_id, board) in guard.iter() {
            if let Some(node) = board.nodes.iter().find(|n| n.node_id == node_id) {
                return Some((board_id.clone(), node.clone()));
            }
        }
        None
    }

    /// Mutates a node in place, bumps revision & `updated_at`, and persists atomically.
    pub fn update_node<F>(
        &self,
        board_id: &str,
        node_id: &str,
        f: F,
    ) -> Result<AgentNodeSummary, String>
    where
        F: FnOnce(&mut AgentNodeSummary),
    {
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let board = guard
            .get_mut(board_id)
            .ok_or_else(|| format!("board not found: {board_id}"))?;
        let node = board
            .nodes
            .iter_mut()
            .find(|n| n.node_id == node_id)
            .ok_or_else(|| format!("node '{node_id}' not found on board '{board_id}'"))?;

        f(node);

        let now = util::now_ms();
        node.board_id = board_id.to_string();
        node.updated_at = now;
        let updated = node.clone();

        board.revision = board.revision.saturating_add(1);
        board.updated_at = now;
        storage::save_board(&self.data_dir, board)?;
        Ok(updated)
    }

    /// Renames a node's `@handle`, sanitizing and deduplicating against sibling nodes on the
    /// same board, setting `handle_locked = true`, and keeping edge handles in sync.
    pub fn rename_node(
        &self,
        board_id: &str,
        node_id: &str,
        new_handle: &str,
    ) -> Result<AgentNodeSummary, String> {
        let sanitized = sanitize_handle(new_handle);
        if sanitized.is_empty() {
            return Err("new handle must contain at least one alphanumeric character".to_string());
        }

        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let board = guard
            .get_mut(board_id)
            .ok_or_else(|| format!("board not found: {board_id}"))?;

        if !board.nodes.iter().any(|n| n.node_id == node_id) {
            return Err(format!("node '{node_id}' not found on board '{board_id}'"));
        }

        let sibling_handles: HashSet<String> = board
            .nodes
            .iter()
            .filter(|n| n.node_id != node_id)
            .map(|n| n.handle.to_ascii_lowercase())
            .collect();

        let unique = make_unique_handle(&sanitized, &sibling_handles);
        let now = util::now_ms();

        for edge in &mut board.edges {
            if edge.from_node_id == node_id {
                edge.from_handle = unique.clone();
            }
            if edge.to_node_id == node_id {
                edge.to_handle = unique.clone();
            }
        }

        let node = board
            .nodes
            .iter_mut()
            .find(|n| n.node_id == node_id)
            .expect("node presence verified above");
        node.handle = unique;
        node.handle_locked = true;
        node.updated_at = now;
        let updated = node.clone();

        board.revision = board.revision.saturating_add(1);
        board.updated_at = now;
        storage::save_board(&self.data_dir, board)?;
        Ok(updated)
    }

    /// Updates `docked_to_agy` for the specified node IDs on `board_id` and persists atomically.
    pub fn mark_docked(
        &self,
        board_id: &str,
        node_ids: &[String],
        docked: bool,
    ) -> Result<Vec<AgentNodeSummary>, String> {
        let targets: HashSet<&str> = node_ids.iter().map(String::as_str).collect();
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let board = guard
            .get_mut(board_id)
            .ok_or_else(|| format!("board not found: {board_id}"))?;

        let now = util::now_ms();
        let mut updated = Vec::new();
        for node in &mut board.nodes {
            if targets.contains(node.node_id.as_str()) {
                node.docked_to_agy = docked;
                node.updated_at = now;
                updated.push(node.clone());
            }
        }

        if !updated.is_empty() {
            board.revision = board.revision.saturating_add(1);
            board.updated_at = now;
            storage::save_board(&self.data_dir, board)?;
        }

        Ok(updated)
    }

    /// Upserts a `PeerEdge` by `id` on `board_id`, capping retained edges at 64.
    pub fn record_edge(&self, board_id: &str, edge: PeerEdge) -> Result<PeerEdge, String> {
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let board = guard
            .get_mut(board_id)
            .ok_or_else(|| format!("board not found: {board_id}"))?;

        if let Some(existing) = board.edges.iter_mut().find(|e| e.id == edge.id) {
            *existing = edge.clone();
        } else {
            board.edges.push(edge.clone());
        }

        while board.edges.len() > MAX_RETAINED_EDGES_PER_BOARD {
            if let Some(pos) = board.edges.iter().position(|e| !e.active) {
                board.edges.remove(pos);
            } else {
                board.edges.remove(0);
            }
        }

        let now = util::now_ms();
        board.revision = board.revision.saturating_add(1);
        board.updated_at = now;
        storage::save_board(&self.data_dir, board)?;
        Ok(edge)
    }

    /// Removes `node_id` from `board_id`, persists the board, and cleans up any isolated
    /// git worktree outside the board lock.
    pub fn delete_node(
        &self,
        board_id: &str,
        node_id: &str,
    ) -> Result<Option<AgentNodeSummary>, String> {
        let (removed, cleanup_target): (Option<AgentNodeSummary>, Option<(String, WorktreeInfo)>) = {
            let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
            let board = guard
                .get_mut(board_id)
                .ok_or_else(|| format!("board not found: {board_id}"))?;

            let Some(pos) = board.nodes.iter().position(|n| n.node_id == node_id) else {
                return Ok(None);
            };
            let node = board.nodes.remove(pos);
            board
                .edges
                .retain(|e| e.from_node_id != node_id && e.to_node_id != node_id);

            let now = util::now_ms();
            board.revision = board.revision.saturating_add(1);
            board.updated_at = now;
            storage::save_board(&self.data_dir, board)?;

            let cleanup = node
                .worktree
                .clone()
                .map(|wt| (board.workspace_cwd.clone(), wt));
            (Some(node), cleanup)
        };

        if let Some((repo_cwd, wt)) = cleanup_target {
            if let Err(err) = worktree::remove_worktree(Path::new(&repo_cwd), &wt) {
                eprintln!(
                    "pi-slice: worktree cleanup warning for '{}': {err}",
                    wt.path
                );
            }
        }

        Ok(removed)
    }

    /// Permanently deletes an entire conversation board, removes its persisted `.json` file,
    /// and cleans up any isolated git worktrees owned by its nodes outside the board lock.
    pub fn delete_board(&self, board_id: &str) -> Result<Vec<AgentNodeSummary>, String> {
        let (removed_nodes, cleanups): (Vec<AgentNodeSummary>, Vec<(String, WorktreeInfo)>) = {
            let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
            let Some(board) = guard.remove(board_id) else {
                return Err(format!("board not found: {board_id}"));
            };
            storage::delete_board_file(&self.data_dir, &board.board_id)?;
            let wt_cleanups: Vec<(String, WorktreeInfo)> = board
                .nodes
                .iter()
                .filter_map(|n| {
                    n.worktree
                        .clone()
                        .map(|wt| (board.workspace_cwd.clone(), wt))
                })
                .collect();
            (board.nodes, wt_cleanups)
        };

        for (repo_cwd, wt) in cleanups {
            if let Err(err) = worktree::remove_worktree(Path::new(&repo_cwd), &wt) {
                eprintln!(
                    "pi-slice: worktree cleanup warning for '{}': {err}",
                    wt.path
                );
            }
        }

        Ok(removed_nodes)
    }

    /// Creates a brand-new persisted board for `workspace_cwd` with an optional explicit title
    /// (otherwise derives a unique title from the workspace folder name).
    pub fn create_board(
        &self,
        workspace_cwd: &str,
        title: Option<&str>,
    ) -> Result<BoardSnapshot, String> {
        let norm_cwd = normalize_workspace_cwd(workspace_cwd);
        let board_id = format!("board-{}", util::uuid_v7());

        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let explicit_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| util::truncate_chars(s, 64));
        let title_source = if explicit_title.is_some() {
            BoardTitleSource::Manual
        } else {
            BoardTitleSource::Default
        };
        let base_title =
            explicit_title.unwrap_or_else(|| derive_board_title(&norm_cwd, false));

        let final_title = allocate_unique_board_title(&guard, base_title);

        let now = util::now_ms();
        let board = BoardSnapshot {
            board_id: board_id.clone(),
            workspace_cwd: norm_cwd,
            pending: false,
            title: final_title,
            nodes: Vec::new(),
            edges: Vec::new(),
            created_at: now,
            updated_at: now,
            revision: 1,
            hidden_native_count: 0,
            bound_conversation_id: None,
            bound_conversation_title: None,
            title_source,
            bound_conversation_stale: false,
            bound_conversation_state: BoundConversationState::Unknown,
            archived: false,
            archived_at: None,
            archive_reason: None,
        };
        storage::save_board(&self.data_dir, &board)?;
        guard.insert(board_id, board.clone());
        Ok(board)
    }

    /// Renames a persisted board's display title atomically. When bound to a conversation whose
    /// local display title is missing, low-signal (e.g. "开始"), or matched the old board title,
    /// keeps `bound_conversation_title` aligned so the UI stays consistent without LS credentials.
    pub fn rename_board(&self, board_id: &str, title: &str) -> Result<BoardSnapshot, String> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err("Board title cannot be empty".to_string());
        }
        let next_title = util::truncate_chars(trimmed, 64);

        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let board = guard
            .get_mut(board_id)
            .ok_or_else(|| format!("board not found: {board_id}"))?;
        let old_title = board.title.clone();
        board.title = next_title.clone();
        board.title_source = BoardTitleSource::Manual;
        if board.bound_conversation_id.is_some() {
            let sync_bound_alias = board.bound_conversation_title.as_deref().is_none_or(|t| {
                t == old_title || crate::native::transcript::is_low_signal_title(t)
            });
            if sync_bound_alias {
                board.bound_conversation_title = Some(next_title);
            }
        }
        board.revision = board.revision.saturating_add(1);
        board.updated_at = util::now_ms();
        storage::save_board(&self.data_dir, board)?;
        Ok(board.clone())
    }

    /// Removes all empty boards (0 nodes) except `keep_board_id` from memory and disk.
    pub fn prune_empty_boards(&self, keep_board_id: Option<&str>) -> Result<usize, String> {
        let empty = HashSet::new();
        self.prune_empty_boards_except(keep_board_id, &empty)
    }

    /// Removes all empty boards (0 Pi nodes) except `keep_board_id` and any board IDs in
    /// `protected_ids` (e.g. boards carrying visible virtual native subagents).
    pub fn prune_empty_boards_except(
        &self,
        keep_board_id: Option<&str>,
        protected_ids: &HashSet<String>,
    ) -> Result<usize, String> {
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        let to_remove: Vec<String> = guard
            .values()
            .filter(|b| {
                b.nodes.is_empty()
                    && !b.archived
                    && keep_board_id != Some(b.board_id.as_str())
                    && !protected_ids.contains(&b.board_id)
            })
            .map(|b| b.board_id.clone())
            .collect();

        let mut pruned = 0usize;
        for id in to_remove {
            guard.remove(&id);
            storage::delete_board_file(&self.data_dir, &id)?;
            pruned += 1;
        }
        Ok(pruned)
    }

    /// Returns all `(board_id, node_id)` pairs across every board whose `session_file`
    /// matches `raw_path` or `canonical_path`.
    pub fn find_nodes_by_session_file(
        &self,
        raw_path: &Path,
        canonical_path: Option<&Path>,
    ) -> Vec<(String, String)> {
        let raw_trimmed = raw_path.to_string_lossy();
        let raw_str = raw_trimmed.trim();
        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        let mut matches = Vec::new();

        for (board_id, board) in guard.iter() {
            for node in &board.nodes {
                let Some(sf) = node.session_file.as_deref() else {
                    continue;
                };
                let sf_trim = sf.trim();
                if sf_trim.is_empty() {
                    continue;
                }
                let sf_path = Path::new(sf_trim);
                let is_match = sf_path == raw_path
                    || sf_trim == raw_str
                    || (canonical_path.is_some()
                        && std::fs::canonicalize(sf_path).ok().as_deref() == canonical_path);
                if is_match {
                    matches.push((board_id.clone(), node.node_id.clone()));
                }
            }
        }
        matches
    }

    /// Returns lightweight attachment records for every node across every persisted board
    /// so History scans can display live status LEDs and jump straight to mounted nodes.
    pub fn list_live_session_attachments(&self) -> Vec<LiveSessionAttachment> {
        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for board in guard.values() {
            for node in &board.nodes {
                out.push(LiveSessionAttachment {
                    board_id: board.board_id.clone(),
                    board_title: board.title.clone(),
                    node_id: node.node_id.clone(),
                    session_id: node.session_id.clone(),
                    session_file: node.session_file.clone(),
                    status: node.status,
                    activity_kind: node.activity.kind.clone(),
                });
            }
        }
        out
    }

    /// Returns `(board_id, board_title, node)` for every persisted node across every board,
    /// enabling History to surface board-only sessions whose `.jsonl` file does not exist yet.
    pub fn list_all_board_nodes_for_history(&self) -> Vec<(String, String, AgentNodeSummary)> {
        let guard = self.boards.read().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for board in guard.values() {
            for node in &board.nodes {
                out.push((board.board_id.clone(), board.title.clone(), node.clone()));
            }
        }
        out
    }

    /// Moves a node cleanly from `from_board_id` to `to_board_id` (or reparents in place
    /// on the same board when `target_parent` differs) without killing its warm subprocess.
    pub fn move_node(
        &self,
        from_board_id: &str,
        node_id: &str,
        to_board_id: &str,
        target_parent: Option<ParentKind>,
    ) -> Result<AgentNodeSummary, String> {
        let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
        if from_board_id == to_board_id {
            let Some(new_parent) = target_parent else {
                return Err("Node is already on this board".to_string());
            };
            let board = guard
                .get_mut(from_board_id)
                .ok_or_else(|| format!("board not found: {from_board_id}"))?;
            let Some(node) = board.nodes.iter_mut().find(|n| n.node_id == node_id) else {
                return Err(format!("node '{node_id}' not found on board '{from_board_id}'"));
            };
            if node.parent == new_parent {
                return Err("Node is already under that hub".to_string());
            }
            let now = util::now_ms();
            node.parent = new_parent;
            node.updated_at = now;
            let updated = node.clone();
            board.revision = board.revision.saturating_add(1);
            board.updated_at = now;
            storage::save_board(&self.data_dir, board)?;
            return Ok(updated);
        }

        if !guard.contains_key(from_board_id) {
            return Err(format!("source board not found: {from_board_id}"));
        }
        if !guard.contains_key(to_board_id) {
            return Err(format!("destination board not found: {to_board_id}"));
        }

        let now = util::now_ms();
        let (mut node, src_snapshot) = {
            let src = guard.get_mut(from_board_id).expect("checked above");
            let Some(pos) = src.nodes.iter().position(|n| n.node_id == node_id) else {
                return Err(format!("node '{node_id}' not found on board '{from_board_id}'"));
            };
            let removed = src.nodes.remove(pos);
            src.edges
                .retain(|e| e.from_node_id != node_id && e.to_node_id != node_id);
            src.revision = src.revision.saturating_add(1);
            src.updated_at = now;
            (removed, src.clone())
        };

        let dst_snapshot = {
            let dst = guard.get_mut(to_board_id).expect("checked above");
            let existing: HashSet<String> = dst
                .nodes
                .iter()
                .map(|n| n.handle.to_ascii_lowercase())
                .collect();
            let unique_handle = make_unique_handle(&node.handle, &existing);
            node.handle = unique_handle;
            node.board_id = to_board_id.to_string();
            if let Some(tp) = target_parent {
                node.parent = tp;
            }
            node.updated_at = now;
            dst.nodes.push(node.clone());
            dst.revision = dst.revision.saturating_add(1);
            dst.updated_at = now;
            dst.clone()
        };

        storage::save_board(&self.data_dir, &src_snapshot)?;
        storage::save_board(&self.data_dir, &dst_snapshot)?;
        Ok(node)
    }

    /// Removes all settled (`status.is_settled()`) nodes from `board_id`, persists the board,
    /// and cleans up any isolated git worktrees outside the board lock.
    pub fn clear_settled(&self, board_id: &str) -> Result<Vec<AgentNodeSummary>, String> {
        let (removed, cleanups): (Vec<AgentNodeSummary>, Vec<(String, WorktreeInfo)>) = {
            let mut guard = self.boards.write().unwrap_or_else(|e| e.into_inner());
            let board = guard
                .get_mut(board_id)
                .ok_or_else(|| format!("board not found: {board_id}"))?;

            let mut kept = Vec::with_capacity(board.nodes.len());
            let mut cleared = Vec::new();
            let mut removed_ids = HashSet::new();
            let mut wt_cleanups = Vec::new();

            for node in board.nodes.drain(..) {
                if node.status.is_settled() {
                    removed_ids.insert(node.node_id.clone());
                    if let Some(wt) = node.worktree.clone() {
                        wt_cleanups.push((board.workspace_cwd.clone(), wt));
                    }
                    cleared.push(node);
                } else {
                    kept.push(node);
                }
            }
            board.nodes = kept;

            if !cleared.is_empty() {
                board.edges.retain(|e| {
                    !removed_ids.contains(&e.from_node_id) && !removed_ids.contains(&e.to_node_id)
                });
                let now = util::now_ms();
                board.revision = board.revision.saturating_add(1);
                board.updated_at = now;
                storage::save_board(&self.data_dir, board)?;
            }

            (cleared, wt_cleanups)
        };

        for (repo_cwd, wt) in cleanups {
            if let Err(err) = worktree::remove_worktree(Path::new(&repo_cwd), &wt) {
                eprintln!(
                    "pi-slice: worktree cleanup warning for '{}': {err}",
                    wt.path
                );
            }
        }

        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::fs;

    use crate::domain::{AgentRole, ExecMode, ParentKind, ProviderBrand, ThinkingEffort};

    fn make_node(
        board_id: &str,
        handle: &str,
        status: NodeStatus,
        model: Option<&str>,
    ) -> AgentNodeSummary {
        let now = util::now_ms();
        AgentNodeSummary {
            node_id: util::uuid_v7(),
            board_id: board_id.to_string(),
            handle: handle.to_string(),
            handle_locked: false,
            title: format!("Task for @{handle}"),
            task_brief: "Inspect module".to_string(),
            parent: ParentKind::Agy,
            depth: 0,
            role: Some(AgentRole::Reviewer),
            mode: ExecMode::Readonly,
            brand: model
                .map(util::classify_brand)
                .unwrap_or(ProviderBrand::Other),
            model: model.map(ToString::to_string),
            thinking: Some(ThinkingEffort::High),
            cwd: "/tmp/ws".to_string(),
            worktree: None,
            session_id: util::uuid_v7(),
            session_file: Some("/tmp/s.jsonl".to_string()),
            status,
            docked_to_agy: false,
            activity: LiveActivity::settled("Ready", now),
            conclusion_preview: None,
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: Vec::new(),
            started_at: Some(now),
            finished_at: None,
            created_at: now,
            updated_at: now,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine: crate::domain::NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        }
    }

    #[test]
    fn conversation_isolation_and_restart_hibernation() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-iso-{}", util::uuid_v7()));
        let mgr = BoardManager::open(data_dir.clone()).unwrap();

        let (board_a, ev_a) = mgr.open_or_claim_board("conv-A", "/tmp/repo-a").unwrap();
        let (board_b, ev_b) = mgr.open_or_claim_board("conv-B", "/tmp/repo-b").unwrap();
        assert!(ev_a.is_none());
        assert!(ev_b.is_none());
        assert_eq!(board_a.board_id, "conv-A");
        assert_eq!(board_b.board_id, "conv-B");

        let n_idle = make_node("conv-A", "gemini", NodeStatus::Idle, Some("google/gemini-2.5-pro"));
        let n_run = make_node("conv-A", "gpt", NodeStatus::Running, Some("openai/gpt-5"));
        let n_err = make_node("conv-B", "claude", NodeStatus::Error, Some("anthropic/claude-sonnet-4-5"));

        mgr.add_node("conv-A", n_idle.clone()).unwrap();
        mgr.add_node("conv-A", n_run.clone()).unwrap();
        mgr.add_node("conv-B", n_err.clone()).unwrap();

        assert_eq!(mgr.get_snapshot("conv-A").unwrap().nodes.len(), 2);
        assert_eq!(mgr.get_snapshot("conv-B").unwrap().nodes.len(), 1);
        assert!(mgr.resolve_node("conv-A", "@GEMINI").is_some());
        assert!(mgr.resolve_node("conv-B", "@gemini").is_none());
        assert_eq!(
            mgr.find_node_board(&n_err.node_id).unwrap().0,
            "conv-B"
        );

        // Cold restart: Idle & Running -> Hibernated; Error stays Error; cards intact!
        let restarted = BoardManager::open(data_dir.clone()).unwrap();
        let snap_a = restarted.get_snapshot("conv-A").unwrap();
        assert_eq!(snap_a.nodes.len(), 2);
        assert_eq!(snap_a.nodes[0].status, NodeStatus::Hibernated);
        assert_eq!(snap_a.nodes[1].status, NodeStatus::Hibernated);

        let snap_b = restarted.get_snapshot("conv-B").unwrap();
        assert_eq!(snap_b.nodes.len(), 1);
        assert_eq!(snap_b.nodes[0].status, NodeStatus::Error);

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn pending_board_auto_claim_rebinds_and_replaces_disk_file() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-pending-{}", util::uuid_v7()));
        let ws_dir = env::temp_dir().join(format!("pi-slice-ws-{}", util::uuid_v7()));
        fs::create_dir_all(&ws_dir).unwrap();
        let ws_str = ws_dir.to_string_lossy().into_owned();

        let mgr = BoardManager::open(data_dir.clone()).unwrap();
        let pending = mgr.open_or_create_pending(&ws_str).unwrap();
        assert!(pending.pending);
        assert!(pending.board_id.starts_with("pending-"));
        assert!(storage::board_file_path(&data_dir, &pending.board_id).is_file());

        let node = make_node(
            &pending.board_id,
            "gpt",
            NodeStatus::Idle,
            Some("openai/gpt-5"),
        );
        mgr.add_node(&pending.board_id, node.clone()).unwrap();

        // Claim pending board using same workspace with trailing slash
        let ws_with_slash = format!("{ws_str}/");
        let (claimed, event) = mgr.open_or_claim_board("conv-C", &ws_with_slash).unwrap();
        assert_eq!(claimed.board_id, "conv-C");
        assert!(!claimed.pending);
        assert_eq!(claimed.nodes.len(), 1);
        assert_eq!(claimed.nodes[0].board_id, "conv-C");
        assert_eq!(claimed.nodes[0].node_id, node.node_id);

        match event {
            Some(BoardEvent::BoardRebound {
                old_board_id,
                new_board_id,
                snapshot,
            }) => {
                assert_eq!(old_board_id, pending.board_id);
                assert_eq!(new_board_id, "conv-C");
                assert_eq!(snapshot.nodes.len(), 1);
            }
            other => panic!("expected BoardRebound event, got {other:?}"),
        }

        // Old pending file deleted, new conversation file persisted
        assert!(!storage::board_file_path(&data_dir, &pending.board_id).exists());
        assert!(storage::board_file_path(&data_dir, "conv-C").is_file());

        let _ = fs::remove_dir_all(&data_dir);
        let _ = fs::remove_dir_all(&ws_dir);
    }

    #[test]
    fn handle_allocation_collision_rename_edges_and_clear_settled() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-handles-{}", util::uuid_v7()));
        let mgr = BoardManager::open(data_dir.clone()).unwrap();
        mgr.ensure_board("conv-H", "/tmp/repo-h").unwrap();

        // Pure model-family handle allocation & collision increment
        let (h1, lock1) = mgr.allocate_handle("conv-H", None, Some("openai/gpt-5"));
        assert_eq!(h1, "gpt");
        assert!(!lock1);
        let n1 = make_node("conv-H", &h1, NodeStatus::Idle, Some("openai/gpt-5"));
        mgr.add_node("conv-H", n1.clone()).unwrap();

        let (h2, lock2) = mgr.allocate_handle("conv-H", None, Some("openai/gpt-5.2-codex"));
        assert_eq!(h2, "gpt-2");
        assert!(!lock2);
        let n2 = make_node("conv-H", &h2, NodeStatus::Running, Some("openai/gpt-5.2-codex"));
        mgr.add_node("conv-H", n2.clone()).unwrap();

        // Explicit name sanitization + collision
        let (h3, lock3) = mgr.allocate_handle("conv-H", Some("@GPT"), Some("google/gemini-2.5-pro"));
        assert_eq!(h3, "gpt-3");
        assert!(lock3);

        // Rename locks handle and deduplicates against siblings
        let renamed = mgr.rename_node("conv-H", &n2.node_id, "@My_Worker!").unwrap();
        assert_eq!(renamed.handle, "my_worker");
        assert!(renamed.handle_locked);

        // Mark docked
        let docked = mgr
            .mark_docked("conv-H", &[n1.node_id.clone()], true)
            .unwrap();
        assert_eq!(docked.len(), 1);
        assert!(docked[0].docked_to_agy);

        // Record >64 edges caps at 64
        for i in 0..70 {
            mgr.record_edge(
                "conv-H",
                PeerEdge {
                    id: format!("edge-{i}"),
                    from_node_id: n1.node_id.clone(),
                    from_handle: n1.handle.clone(),
                    to_node_id: n2.node_id.clone(),
                    to_handle: renamed.handle.clone(),
                    kind: "peer_send".to_string(),
                    active: false,
                    label: None,
                    timestamp: util::now_ms() + i,
                },
            )
            .unwrap();
        }
        assert_eq!(mgr.get_snapshot("conv-H").unwrap().edges.len(), 64);

        // clear_settled removes Idle n1 while keeping Running n2
        let cleared = mgr.clear_settled("conv-H").unwrap();
        assert_eq!(cleared.len(), 1);
        assert_eq!(cleared[0].node_id, n1.node_id);
        let remaining = mgr.get_snapshot("conv-H").unwrap();
        assert_eq!(remaining.nodes.len(), 1);
        assert_eq!(remaining.nodes[0].node_id, n2.node_id);

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn delete_node_and_clear_settled_clean_up_isolated_worktrees() {
        let repo = env::temp_dir().join(format!("pi-slice-bm-repo-{}", util::uuid_v7()));
        let data_dir = env::temp_dir().join(format!("pi-slice-bm-data-{}", util::uuid_v7()));
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@pi-slice.local"],
            vec!["config", "user.name", "Pi Slice Test"],
        ] {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(&args)
                .output()
                .unwrap();
            assert!(out.status.success());
        }
        fs::write(repo.join("lib.rs"), "pub fn ok() -> bool { true }\n").unwrap();
        assert!(std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["add", "lib.rs"])
            .output()
            .unwrap()
            .status
            .success());
        assert!(std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["commit", "-m", "init"])
            .output()
            .unwrap()
            .status
            .success());

        let repo_str = repo.to_string_lossy().into_owned();
        let mgr = BoardManager::open(data_dir.clone()).unwrap();
        mgr.ensure_board("conv-WT", &repo_str).unwrap();

        let mut n1 = make_node("conv-WT", "gpt", NodeStatus::Idle, Some("openai/gpt-5"));
        let wt1 = worktree::create_worktree(&repo, &data_dir, "conv-WT", "gpt", &n1.node_id).unwrap();
        let wt1_path = PathBuf::from(&wt1.path);
        n1.cwd = wt1.path.clone();
        n1.worktree = Some(wt1);
        mgr.add_node("conv-WT", n1.clone()).unwrap();

        let mut n2 = make_node("conv-WT", "gemini", NodeStatus::Hibernated, Some("google/gemini-2.5-pro"));
        let wt2 = worktree::create_worktree(&repo, &data_dir, "conv-WT", "gemini", &n2.node_id).unwrap();
        let wt2_path = PathBuf::from(&wt2.path);
        n2.cwd = wt2.path.clone();
        n2.worktree = Some(wt2);
        mgr.add_node("conv-WT", n2.clone()).unwrap();

        assert!(wt1_path.is_dir());
        assert!(wt2_path.is_dir());

        // delete_node removes n1 and its worktree
        let deleted = mgr.delete_node("conv-WT", &n1.node_id).unwrap();
        assert!(deleted.is_some());
        assert!(!wt1_path.exists());
        assert!(wt2_path.is_dir());

        // clear_settled removes n2 (Hibernated is settled) and its worktree
        let cleared = mgr.clear_settled("conv-WT").unwrap();
        assert_eq!(cleared.len(), 1);
        assert!(!wt2_path.exists());

        // delete_board removes board file and remaining worktrees cleanly
        let mut n3 = make_node("conv-WT", "claude", NodeStatus::Idle, Some("anthropic/claude-sonnet-4-5"));
        let wt3 = worktree::create_worktree(&repo, &data_dir, "conv-WT", "claude", &n3.node_id).unwrap();
        let wt3_path = PathBuf::from(&wt3.path);
        n3.cwd = wt3.path.clone();
        n3.worktree = Some(wt3);
        mgr.add_node("conv-WT", n3).unwrap();
        assert!(wt3_path.is_dir());

        let removed_nodes = mgr.delete_board("conv-WT").unwrap();
        assert_eq!(removed_nodes.len(), 1);
        assert!(mgr.get_snapshot("conv-WT").is_none());
        assert!(!storage::board_file_path(&data_dir, "conv-WT").exists());
        assert!(!wt3_path.exists());

        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn create_rename_prune_empty_boards_and_find_by_session_file() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-mgmt-{}", util::uuid_v7()));
        let mgr = BoardManager::open(data_dir.clone()).unwrap();

        let b1 = mgr.create_board("/tmp/templates", None).unwrap();
        let b2 = mgr.create_board("/tmp/templates", None).unwrap();
        let b3 = mgr.create_board("/tmp/other", Some("Keep Empty")).unwrap();
        assert_eq!(b1.title, "templates");
        assert_eq!(b2.title, "templates 2");
        assert_eq!(b3.title, "Keep Empty");

        let renamed = mgr.rename_board(&b2.board_id, "Refactored").unwrap();
        assert_eq!(renamed.title, "Refactored");
        assert!(mgr.rename_board(&b2.board_id, "   ").is_err());

        // Attach a node with a real session file on b1
        let session_path = data_dir.join("s-alpha.jsonl");
        fs::write(&session_path, "{\"type\":\"session\"}\n").unwrap();
        let mut node = make_node(&b1.board_id, "gemini", NodeStatus::Idle, Some("google/gemini-2.5-pro"));
        node.session_file = Some(session_path.to_string_lossy().into_owned());
        mgr.add_node(&b1.board_id, node.clone()).unwrap();

        let canon = fs::canonicalize(&session_path).ok();
        let linked = mgr.find_nodes_by_session_file(&session_path, canon.as_deref());
        assert_eq!(linked, vec![(b1.board_id.clone(), node.node_id.clone())]);

        let listed = mgr.list_boards();
        let listed_b1 = listed.iter().find(|b| b.board_id == b1.board_id).unwrap();
        assert_eq!(listed_b1.nodes.len(), 1);
        assert_eq!(listed_b1.nodes[0].handle, "gemini");

        // Prune empty boards keeping b3 -> removes b2 (empty & inactive), keeps b1 (non-empty) & b3 (kept)
        let pruned = mgr.prune_empty_boards(Some(&b3.board_id)).unwrap();
        assert_eq!(pruned, 1);
        assert!(mgr.get_snapshot(&b1.board_id).is_some());
        assert!(mgr.get_snapshot(&b2.board_id).is_none());
        assert!(!storage::board_file_path(&data_dir, &b2.board_id).exists());
        assert!(mgr.get_snapshot(&b3.board_id).is_some());

        // Protect an otherwise empty board via protected_ids (e.g. visible virtual native nodes).
        let b4 = mgr.create_board("/tmp/ws-d", Some("Protected")).unwrap();
        let mut protected = HashSet::new();
        protected.insert(b4.board_id.clone());
        let pruned2 = mgr
            .prune_empty_boards_except(Some(&b1.board_id), &protected)
            .unwrap();
        assert_eq!(pruned2, 1);
        assert!(mgr.get_snapshot(&b3.board_id).is_none());
        assert!(mgr.get_snapshot(&b4.board_id).is_some());

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn move_node_transfers_between_boards_and_deduplicates_handle() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-move-{}", util::uuid_v7()));
        let mgr = BoardManager::open(data_dir.clone()).unwrap();

        let src = mgr.create_board("/tmp/alpha", Some("Alpha")).unwrap();
        let dst = mgr.create_board("/tmp/beta", Some("Beta")).unwrap();

        let n1 = make_node(&src.board_id, "gemini", NodeStatus::Running, Some("google/gemini-2.5-pro"));
        let n2 = make_node(&dst.board_id, "gemini", NodeStatus::Idle, Some("google/gemini-2.5-pro"));
        mgr.add_node(&src.board_id, n1.clone()).unwrap();
        mgr.add_node(&dst.board_id, n2).unwrap();

        let moved = mgr
            .move_node(&src.board_id, &n1.node_id, &dst.board_id, Some(ParentKind::Direct))
            .unwrap();
        assert_eq!(moved.board_id, dst.board_id);
        assert_eq!(moved.handle, "gemini-2");
        assert_eq!(moved.parent, ParentKind::Direct);
        assert_eq!(mgr.get_snapshot(&src.board_id).unwrap().nodes.len(), 0);
        assert_eq!(mgr.get_snapshot(&dst.board_id).unwrap().nodes.len(), 2);

        // Same-board reparenting Direct -> Agy
        let reparented = mgr
            .move_node(&dst.board_id, &moved.node_id, &dst.board_id, Some(ParentKind::Agy))
            .unwrap();
        assert_eq!(reparented.parent, ParentKind::Agy);
        assert_eq!(mgr.get_snapshot(&dst.board_id).unwrap().nodes.len(), 2);

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn auto_created_boards_deduplicate_titles_across_same_workspace() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-titles-{}", util::uuid_v7()));
        let mgr = BoardManager::open(data_dir.clone()).unwrap();

        let (b1, _) = mgr.open_or_claim_board("conv-1", "/tmp/myrepo").unwrap();
        let b2 = mgr.ensure_board("conv-2", "/tmp/myrepo").unwrap();
        let b3 = mgr.create_board("/tmp/myrepo", None).unwrap();

        assert_eq!(b1.title, "myrepo");
        assert_eq!(b2.title, "myrepo 2");
        assert_eq!(b3.title, "myrepo 3");

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn legacy_uuid_board_migrates_and_bind_enforces_one_to_one_uniqueness() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-bind-{}", util::uuid_v7()));
        fs::create_dir_all(data_dir.join("boards")).unwrap();

        // Simulate legacy v0.3.0 UUID-keyed board without boundConversationId.
        let legacy_id = "8800d366-6a73-470c-bca8-a4782fbe3870";
        let legacy_json = serde_json::json!({
            "boardId": legacy_id,
            "workspaceCwd": "/tmp/legacy",
            "pending": false,
            "title": "Legacy",
            "nodes": [],
            "edges": [],
            "createdAt": 1,
            "updatedAt": 1,
            "revision": 1
        });
        fs::write(
            storage::board_file_path(&data_dir, legacy_id),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let mgr = BoardManager::open(data_dir.clone()).unwrap();
        let migrated = mgr.get_snapshot(legacy_id).unwrap();
        assert_eq!(migrated.bound_conversation_id.as_deref(), Some(legacy_id));

        // Bind the same conversation to a manual board-<uuid> -> previous owner is unbound.
        let manual = mgr.create_board("/tmp/fallback", Some("Paper 1")).unwrap();
        assert!(manual.bound_conversation_id.is_none());
        let (bound, prev) = mgr
            .bind_board(
                &manual.board_id,
                legacy_id,
                Some("paper1 v0.3.0"),
                Some("/tmp/paper1"),
            )
            .unwrap();
        assert_eq!(bound.bound_conversation_id.as_deref(), Some(legacy_id));
        assert_eq!(bound.bound_conversation_title.as_deref(), Some("paper1 v0.3.0"));
        assert_eq!(bound.workspace_cwd, "/tmp/paper1");
        assert!(prev.is_some());
        assert_eq!(prev.unwrap().board_id, legacy_id);
        assert!(mgr.get_snapshot(legacy_id).unwrap().bound_conversation_id.is_none());

        // open_or_claim_board reuses the manually bound board-<uuid>.
        let (reused, ev) = mgr.open_or_claim_board(legacy_id, "/tmp/paper1").unwrap();
        assert!(ev.is_none());
        assert_eq!(reused.board_id, manual.board_id);

        // unbind_board clears binding cleanly.
        let unbound = mgr.unbind_board(&manual.board_id).unwrap();
        assert!(unbound.bound_conversation_id.is_none());
        assert!(unbound.bound_conversation_title.is_none());

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn board_title_source_transitions_and_manual_is_sticky() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-titles-{}", util::uuid_v7()));
        let mgr = BoardManager::open(data_dir.clone()).unwrap();
        let b = mgr.create_board("/tmp/paper1", None).unwrap();
        assert_eq!(b.title, "paper1");
        assert_eq!(b.title_source, BoardTitleSource::Default);

        let (bound, _) = mgr
            .bind_board(&b.board_id, "conv-1", Some("first prompt title"), None)
            .unwrap();
        assert_eq!(bound.title, "first prompt title");
        assert_eq!(bound.title_source, BoardTitleSource::BoundFallback);

        assert!(mgr.update_bound_title(&b.board_id, "Real AGY Title", true));
        let snap = mgr.get_snapshot(&b.board_id).unwrap();
        assert_eq!(snap.title, "Real AGY Title");
        assert_eq!(snap.title_source, BoardTitleSource::BoundLive);

        // A fallback never downgrades a live title.
        assert!(!mgr.update_bound_title(&b.board_id, "cleaned first prompt", false));
        assert_eq!(mgr.get_snapshot(&b.board_id).unwrap().title, "Real AGY Title");

        // Unbind reverts to the workspace name.
        let unbound = mgr.unbind_board(&b.board_id).unwrap();
        assert_eq!(unbound.title, "paper1");
        assert_eq!(unbound.title_source, BoardTitleSource::Default);

        // Manual rename is sticky, including across bind/update and unbind.
        let renamed = mgr.rename_board(&b.board_id, "My Board").unwrap();
        assert_eq!(renamed.title_source, BoardTitleSource::Manual);
        let (bound2, _) = mgr
            .bind_board(&b.board_id, "conv-2", Some("another title"), None)
            .unwrap();
        assert_eq!(bound2.title, "My Board");
        assert!(!mgr.update_bound_title(&b.board_id, "Live Title", true) || mgr.get_snapshot(&b.board_id).unwrap().title == "My Board");
        assert_eq!(mgr.get_snapshot(&b.board_id).unwrap().title, "My Board");
        let unbound2 = mgr.unbind_board(&b.board_id).unwrap();
        assert_eq!(unbound2.title, "My Board");

        // Explicit title at creation is manual.
        let explicit = mgr.create_board("/tmp/paper2", Some("Explicit")).unwrap();
        assert_eq!(explicit.title_source, BoardTitleSource::Manual);
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn board_title_source_legacy_migration_on_open() {
        let data_dir = env::temp_dir().join(format!("pi-slice-board-title-mig-{}", util::uuid_v7()));
        let mgr = BoardManager::open(data_dir.clone()).unwrap();
        let default_b = mgr.create_board("/tmp/mig-default", None).unwrap();
        let bound_b = mgr.create_board("/tmp/mig-bound", None).unwrap();
        let other_b = mgr.create_board("/tmp/mig-other", None).unwrap();
        drop(mgr);

        // Simulate pre-rc1 persisted boards (no `titleSource`, titles set by old heuristics).
        for (id, title, bound_title) in [
            (&bound_b.board_id, "Bound Title", Some("Bound Title")),
            (&other_b.board_id, "Renamed By User", Some("Different Alias")),
        ] {
            let mut snap = storage::load_all_boards(&data_dir)
                .unwrap()
                .into_iter()
                .find(|b| &b.board_id == id)
                .unwrap();
            snap.title = title.to_string();
            snap.bound_conversation_title = bound_title.map(ToString::to_string);
            snap.title_source = BoardTitleSource::Default;
            storage::save_board(&data_dir, &snap).unwrap();
        }

        let mgr = BoardManager::open(data_dir.clone()).unwrap();
        assert_eq!(
            mgr.get_snapshot(&default_b.board_id).unwrap().title_source,
            BoardTitleSource::Default
        );
        assert_eq!(
            mgr.get_snapshot(&bound_b.board_id).unwrap().title_source,
            BoardTitleSource::BoundFallback
        );
        assert_eq!(
            mgr.get_snapshot(&other_b.board_id).unwrap().title_source,
            BoardTitleSource::Manual
        );
        let _ = fs::remove_dir_all(&data_dir);
    }
}
