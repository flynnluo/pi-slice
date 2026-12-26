use std::fs;
use std::path::{Path, PathBuf};

use crate::domain::BoardSnapshot;
use crate::util;

const BOARDS_SUBDIR: &str = "boards";

/// Returns `${data_dir}/boards`.
pub fn boards_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(BOARDS_SUBDIR)
}

/// Returns `${data_dir}/boards/<sanitize_id(board_id)>.json`.
pub fn board_file_path(data_dir: &Path, board_id: &str) -> PathBuf {
    boards_dir(data_dir).join(format!("{}.json", util::sanitize_id(board_id)))
}

/// Canonicalizes a workspace path when it exists on disk, otherwise trims trailing slashes
/// so equivalent workspace paths hash deterministically.
pub fn normalize_workspace_cwd(workspace_cwd: &str) -> String {
    let trimmed = workspace_cwd.trim();
    if trimmed.is_empty() {
        return ".".to_string();
    }
    let path = Path::new(trimmed);
    if let Ok(canon) = fs::canonicalize(path) {
        return canon.to_string_lossy().into_owned();
    }
    if trimmed == "/" {
        return "/".to_string();
    }
    trimmed.trim_end_matches('/').to_string()
}

/// Computes the deterministic Pending Board identifier for an unbound `AuxPane` workspace.
pub fn pending_board_id(workspace_cwd: &str) -> String {
    let canonical = normalize_workspace_cwd(workspace_cwd);
    format!("pending-{}", util::fnv1a_hex(&canonical))
}

/// Atomically persists a `BoardSnapshot` to `${data_dir}/boards/<sanitized_id>.json`
/// with private permissions (`0o700` dir / `0o600` file).
pub fn save_board(data_dir: &Path, board: &BoardSnapshot) -> Result<(), String> {
    let path = board_file_path(data_dir, &board.board_id);
    let bytes = serde_json::to_vec_pretty(board)
        .map_err(|e| format!("failed to serialize board '{}': {e}", board.board_id))?;
    util::atomic_write_file(&path, &bytes)
        .map_err(|e| format!("failed to write board file '{}': {e}", path.display()))
}

/// Deletes a persisted board file if it exists (idempotent).
pub fn delete_board_file(data_dir: &Path, board_id: &str) -> Result<(), String> {
    let path = board_file_path(data_dir, board_id);
    if !path.exists() {
        return Ok(());
    }
    fs::remove_file(&path)
        .map_err(|e| format!("failed to delete board file '{}': {e}", path.display()))
}

/// Scans `${data_dir}/boards/*.json` and deserializes all valid board files.
pub fn load_all_boards(data_dir: &Path) -> Result<Vec<BoardSnapshot>, String> {
    let dir = boards_dir(data_dir);
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let entries = fs::read_dir(&dir)
        .map_err(|e| format!("failed to read boards dir '{}': {e}", dir.display()))?;

    let mut boards = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".json") {
            continue;
        }
        match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<BoardSnapshot>(&raw) {
                Ok(board) => boards.push(board),
                Err(err) => {
                    eprintln!(
                        "pi-slice: skipping unreadable board file '{}': {err}",
                        path.display()
                    );
                }
            },
            Err(err) => {
                eprintln!(
                    "pi-slice: failed to read board file '{}': {err}",
                    path.display()
                );
            }
        }
    }

    Ok(boards)
}
