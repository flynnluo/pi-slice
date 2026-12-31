use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use crate::domain::{OrphanWorktreeInfo, WorktreeInfo};
use crate::util;

const WORKTREE_BRANCH_PREFIX: &str = "pi-slice/";
const MAX_HASH_FILE_BYTES: u64 = 4 * 1024 * 1024;

fn run_git(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("failed to execute git {}: {e}", args.join(" ")))
}

fn sanitize_git_slug(raw: &str, fallback: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().trim_start_matches('@').chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '_' {
            out.push(lower);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= max_len {
            break;
        }
    }
    while out.ends_with('-') || out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

/// Creates an isolated ephemeral git worktree on branch `pi-slice/<handle>-<short8>`
/// under `${data_dir}/worktrees/<board_short>/<handle>-<short8>`.
pub fn create_worktree(
    repo_cwd: &Path,
    data_dir: &Path,
    board_id: &str,
    handle: &str,
    node_id: &str,
) -> Result<WorktreeInfo, String> {
    let head_out = run_git(repo_cwd, &["rev-parse", "--verify", "HEAD"])?;
    if !head_out.status.success() {
        let stderr = String::from_utf8_lossy(&head_out.stderr);
        return Err(format!(
            "cannot create isolated worktree: '{}' is not a git repo with a valid HEAD ({})",
            repo_cwd.display(),
            stderr.trim()
        ));
    }
    let base_commit = String::from_utf8_lossy(&head_out.stdout).trim().to_string();
    if base_commit.is_empty() {
        return Err("git rev-parse HEAD returned empty commit".to_string());
    }

    let safe_handle = sanitize_git_slug(handle, "worker", 20);
    let node_alnum: String = node_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let short8 = if node_alnum.len() >= 8 {
        node_alnum[node_alnum.len() - 8..].to_string()
    } else {
        util::fnv1a_hex(node_id)[..8].to_string()
    };

    let board_sanitized = util::sanitize_id(board_id);
    let board_short = if board_sanitized.len() > 24 {
        format!(
            "{}_{}",
            &board_sanitized[..15],
            &util::fnv1a_hex(board_id)[..8]
        )
    } else {
        board_sanitized
    };

    let slug = format!("{safe_handle}-{short8}");
    let branch = format!("{WORKTREE_BRANCH_PREFIX}{slug}");
    let wt_path: PathBuf = data_dir.join("worktrees").join(&board_short).join(&slug);

    if let Some(parent) = wt_path.parent() {
        util::ensure_private_dir(parent)
            .map_err(|e| format!("failed to prepare worktrees directory: {e}"))?;
    }

    // If a stale directory exists at the same path from an aborted attempt, clear it first.
    if wt_path.exists() {
        let _ = run_git(
            repo_cwd,
            &["worktree", "remove", "--force", &wt_path.to_string_lossy()],
        );
        if wt_path.exists() {
            let _ = fs::remove_dir_all(&wt_path);
        }
    }

    let wt_str = wt_path.to_string_lossy().into_owned();
    let add_out = run_git(
        repo_cwd,
        &["worktree", "add", "-b", &branch, &wt_str, &base_commit],
    )?;

    if !add_out.status.success() {
        let stderr = String::from_utf8_lossy(&add_out.stderr);
        return Err(format!("git worktree add failed: {}", stderr.trim()));
    }

    Ok(WorktreeInfo {
        branch,
        path: wt_str,
        base_commit,
        merged_or_cleaned: false,
    })
}

/// Captures a bounded unified `git diff` (capped at 64 KiB) for `/diff` inspection.
pub fn capture_git_full_diff(dir: &Path, base_commit: Option<&str>) -> String {
    const MAX_DIFF_BYTES: usize = 64 * 1024;
    let args: Vec<&str> = match base_commit.map(str::trim).filter(|s| !s.is_empty()) {
        Some(base) => vec!["diff", "--no-color", base],
        None => vec!["diff", "--no-color", "HEAD"],
    };
    let out = match run_git(dir, &args) {
        Ok(o) if o.status.success() => o,
        _ => match run_git(dir, &["diff", "--no-color"]) {
            Ok(o) if o.status.success() => o,
            _ => return String::new(),
        },
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.len() > MAX_DIFF_BYTES {
        text = util::truncate_chars(&text, MAX_DIFF_BYTES / 2);
        text.push_str("\n\n… (diff truncated)");
    }
    text
}

fn file_fingerprint(dir: &Path, rel_path: &str) -> String {
    let full = dir.join(rel_path);
    let Ok(meta) = fs::symlink_metadata(&full) else {
        return "missing".to_string();
    };
    let len = meta.len();
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    if meta.is_file() && len <= MAX_HASH_FILE_BYTES {
        if let Ok(bytes) = fs::read(&full) {
            let mut hash: u64 = 0xcbf29ce484222325;
            for b in bytes {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x100000001b3);
            }
            return format!("f:{len}:{hash:016x}");
        }
    }
    format!("m:{len}:{mtime_ns}")
}

/// Parses `git status --porcelain=v2 -z` output into `(path, status_header)` pairs.
fn parse_porcelain_v2_z(raw: &[u8]) -> Vec<(String, String)> {
    let mut results = Vec::new();
    let mut iter = raw.split(|&b| b == 0);

    while let Some(chunk) = iter.next() {
        if chunk.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(chunk);
        if let Some(rest) = line.strip_prefix("1 ") {
            // 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>
            let parts: Vec<&str> = rest.splitn(8, ' ').collect();
            if parts.len() == 8 {
                let path = parts[7].to_string();
                let header = format!("1:{}", parts[0]);
                results.push((path, header));
            }
        } else if let Some(rest) = line.strip_prefix("2 ") {
            // 2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<origPath>\0
            let parts: Vec<&str> = rest.splitn(9, ' ').collect();
            let orig = iter.next().map(|b| String::from_utf8_lossy(b).into_owned());
            if parts.len() == 9 {
                let path = parts[8].to_string();
                let header = format!("2:{}:{}", parts[0], orig.as_deref().unwrap_or(""));
                results.push((path, header));
            }
        } else if let Some(rest) = line.strip_prefix("u ") {
            // u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
            let parts: Vec<&str> = rest.splitn(10, ' ').collect();
            if parts.len() == 10 {
                let path = parts[9].to_string();
                let header = format!("u:{}", parts[0]);
                results.push((path, header));
            }
        } else if let Some(path) = line.strip_prefix("? ") {
            results.push((path.to_string(), "?".to_string()));
        }
    }

    results
}

/// Captures a snapshot of dirty/untracked files in `dir` keyed by relative path with
/// status+content fingerprints, for pre/post turn change detection.
pub fn capture_git_snapshot(dir: &Path) -> BTreeMap<String, String> {
    let Ok(out) = run_git(
        dir,
        &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
    ) else {
        return BTreeMap::new();
    };
    if !out.status.success() {
        return BTreeMap::new();
    }

    let mut map = BTreeMap::new();
    for (path, header) in parse_porcelain_v2_z(&out.stdout) {
        let fp = file_fingerprint(dir, &path);
        map.insert(path, format!("{header}|{fp}"));
    }
    map
}

/// Computes `(touched_files, diff_stat)` for `dir`, optionally relative to `base_commit`
/// and/or a pre-turn `before` snapshot from `capture_git_snapshot`.
pub fn capture_git_changes(
    dir: &Path,
    base_commit: Option<&str>,
    before: Option<&BTreeMap<String, String>>,
) -> (Vec<String>, Option<String>) {
    let after = capture_git_snapshot(dir);
    let mut touched = BTreeSet::new();

    if let Some(before_map) = before {
        for (path, after_val) in &after {
            if before_map.get(path) != Some(after_val) {
                touched.insert(path.clone());
            }
        }
        for path in before_map.keys() {
            if !after.contains_key(path) {
                touched.insert(path.clone());
            }
        }
    } else {
        for path in after.keys() {
            touched.insert(path.clone());
        }
    }

    // Include committed changes relative to base_commit when isolating in a worktree.
    let clean_base = base_commit.map(str::trim).filter(|s| !s.is_empty());
    if let Some(base) = clean_base {
        if let Ok(out) = run_git(dir, &["diff", "--name-only", base]) {
            if out.status.success() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        touched.insert(trimmed.to_string());
                    }
                }
            }
        }
    }

    let diff_stat = compute_diff_stat(dir, clean_base, &touched);
    (touched.into_iter().collect(), diff_stat)
}

fn compute_diff_stat(
    dir: &Path,
    base_commit: Option<&str>,
    touched: &BTreeSet<String>,
) -> Option<String> {
    if touched.is_empty() {
        return None;
    }

    let file_count = touched.len();
    let noun = if file_count == 1 { "file" } else { "files" };
    let path_args: Vec<&str> = touched.iter().map(String::as_str).collect();

    let mut numstat_args: Vec<&str> = vec!["diff", "--numstat"];
    if let Some(base) = base_commit {
        numstat_args.push(base);
    } else {
        numstat_args.push("HEAD");
    }
    numstat_args.push("--");
    numstat_args.extend(&path_args);

    let out = run_git(dir, &numstat_args)
        .ok()
        .filter(|o| o.status.success())
        .or_else(|| {
            let mut fallback: Vec<&str> = vec!["diff", "--numstat", "--"];
            fallback.extend(&path_args);
            run_git(dir, &fallback).ok().filter(|o| o.status.success())
        });

    let mut total_add: u64 = 0;
    let mut total_del: u64 = 0;

    if let Some(output) = out {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let mut parts = line.split('\t');
            let Some(add_str) = parts.next() else {
                continue;
            };
            let Some(del_str) = parts.next() else {
                continue;
            };
            if let Ok(a) = add_str.trim().parse::<u64>() {
                total_add = total_add.saturating_add(a);
            }
            if let Ok(d) = del_str.trim().parse::<u64>() {
                total_del = total_del.saturating_add(d);
            }
        }
    }

    if total_add > 0 && total_del > 0 {
        Some(format!("+{total_add} -{total_del} · {file_count} {noun}"))
    } else if total_add > 0 {
        Some(format!("+{total_add} · {file_count} {noun}"))
    } else if total_del > 0 {
        Some(format!("-{total_del} · {file_count} {noun}"))
    } else {
        Some(format!("{file_count} {noun} changed"))
    }
}

/// Removes an isolated git worktree (`git worktree remove --force`) and deletes its
/// temporary `pi-slice/*` branch safely. Idempotent if already removed.
pub fn remove_worktree(repo_cwd: &Path, info: &WorktreeInfo) -> Result<(), String> {
    let wt_path = Path::new(&info.path);

    // 1. Remove the worktree via git if possible, then prune & clean residual directory.
    if repo_cwd.exists() {
        let remove_out = run_git(repo_cwd, &["worktree", "remove", "--force", &info.path]);
        let removed_via_git = remove_out
            .as_ref()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !removed_via_git {
            if wt_path.exists() {
                fs::remove_dir_all(wt_path).map_err(|e| {
                    format!(
                        "failed to remove worktree directory '{}': {e}",
                        wt_path.display()
                    )
                })?;
            }
            let _ = run_git(repo_cwd, &["worktree", "prune"]);
        }
    } else if wt_path.exists() {
        fs::remove_dir_all(wt_path).map_err(|e| {
            format!(
                "failed to remove worktree directory '{}': {e}",
                wt_path.display()
            )
        })?;
    }

    // 2. Safely delete temporary `pi-slice/*` branch if it still exists.
    if repo_cwd.exists() && info.branch.starts_with(WORKTREE_BRANCH_PREFIX) {
        let ref_name = format!("refs/heads/{}", info.branch);
        let exists = run_git(repo_cwd, &["show-ref", "--verify", "--quiet", &ref_name])
            .map(|o| o.status.success())
            .unwrap_or(false);
        if exists {
            let del_out = run_git(repo_cwd, &["branch", "-D", &info.branch])?;
            if !del_out.status.success() {
                let stderr = String::from_utf8_lossy(&del_out.stderr);
                return Err(format!(
                    "failed to delete worktree branch '{}': {}",
                    info.branch,
                    stderr.trim()
                ));
            }
        }
    }

    Ok(())
}

fn run_git_with_stdin(dir: &Path, args: &[&str], input: &[u8]) -> Result<std::process::Output, String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn git {}: {e}", args.join(" ")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input)
            .map_err(|e| format!("failed to write git stdin: {e}"))?;
    }
    child
        .wait_with_output()
        .map_err(|e| format!("failed to wait on git {}: {e}", args.join(" ")))
}

/// Safely applies both tracked changes (via `git apply --check` + `git apply`) and
/// untracked files from an isolated worktree onto `repo_cwd` for human review before commit.
pub fn apply_worktree_to_repo(repo_cwd: &Path, wt: &WorktreeInfo) -> Result<String, String> {
    let wt_path = Path::new(&wt.path);
    if !wt_path.is_dir() {
        return Err(format!("Worktree directory missing: {}", wt_path.display()));
    }
    let patch_out = run_git(wt_path, &["diff", "--binary", &wt.base_commit])?;
    if !patch_out.status.success() {
        let stderr = String::from_utf8_lossy(&patch_out.stderr);
        return Err(format!("Failed to generate worktree patch: {}", stderr.trim()));
    }
    let patch_bytes = patch_out.stdout;

    let untracked_out = run_git(wt_path, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    let untracked: Vec<String> = if untracked_out.status.success() {
        untracked_out
            .stdout
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect()
    } else {
        Vec::new()
    };

    if patch_bytes.is_empty() && untracked.is_empty() {
        return Err("No changes in worktree to apply.".to_string());
    }

    // Preflight 1: verify tracked patch applies cleanly with zero mutation.
    if !patch_bytes.is_empty() {
        let check = run_git_with_stdin(repo_cwd, &["apply", "--check", "-"], &patch_bytes)?;
        if !check.status.success() {
            let stderr = String::from_utf8_lossy(&check.stderr);
            return Err(format!(
                "Patch conflict detected (workspace untouched): {}",
                stderr.trim()
            ));
        }
    }

    // Preflight 2: ensure untracked files won't overwrite different files in repo_cwd.
    for rel in &untracked {
        let src = wt_path.join(rel);
        let dst = repo_cwd.join(rel);
        if dst.exists() {
            let same = match (fs::read(&src), fs::read(&dst)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
            if !same {
                return Err(format!(
                    "Untracked file conflict at `{rel}` (workspace untouched)"
                ));
            }
        }
    }

    // Apply tracked patch.
    if !patch_bytes.is_empty() {
        let apply = run_git_with_stdin(repo_cwd, &["apply", "-"], &patch_bytes)?;
        if !apply.status.success() {
            let stderr = String::from_utf8_lossy(&apply.stderr);
            return Err(format!("Failed to apply patch: {}", stderr.trim()));
        }
    }

    // Copy untracked files.
    for rel in &untracked {
        let src = wt_path.join(rel);
        let dst = repo_cwd.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create parent dir for `{rel}`: {e}"))?;
        }
        fs::copy(&src, &dst)
            .map_err(|e| format!("Failed to copy untracked file `{rel}`: {e}"))?;
    }

    let mut parts = Vec::new();
    if !patch_bytes.is_empty() {
        let names = run_git(wt_path, &["diff", "--name-only", &wt.base_commit])?;
        let n = String::from_utf8_lossy(&names.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        parts.push(format!("{n} tracked {}", if n == 1 { "file" } else { "files" }));
    }
    if !untracked.is_empty() {
        let n = untracked.len();
        parts.push(format!("{n} new {}", if n == 1 { "file" } else { "files" }));
    }
    Ok(format!("Applied {} to workspace", parts.join(" + ")))
}

/// Commits dirty changes inside `wt.path` and runs `git merge --no-ff` into `repo_cwd`.
/// Requires `repo_cwd` to be clean; on merge conflict immediately aborts and leaves repo intact.
pub fn commit_and_merge_worktree(
    repo_cwd: &Path,
    wt: &WorktreeInfo,
    commit_msg: &str,
) -> Result<String, String> {
    let wt_path = Path::new(&wt.path);
    if !wt_path.is_dir() {
        return Err(format!("Worktree directory missing: {}", wt_path.display()));
    }
    let repo_status = run_git(repo_cwd, &["status", "--porcelain"])?;
    if !repo_status.status.success() {
        return Err("Failed to inspect main workspace status.".to_string());
    }
    if !String::from_utf8_lossy(&repo_status.stdout).trim().is_empty() {
        return Err(
            "Main workspace has uncommitted changes. Commit/stash first or use Apply Patch."
                .to_string(),
        );
    }

    let wt_status = run_git(wt_path, &["status", "--porcelain"])?;
    if !String::from_utf8_lossy(&wt_status.stdout).trim().is_empty() {
        let add_out = run_git(wt_path, &["add", "-A"])?;
        if !add_out.status.success() {
            return Err(format!(
                "git add failed in worktree: {}",
                String::from_utf8_lossy(&add_out.stderr).trim()
            ));
        }
        let msg = if commit_msg.trim().is_empty() {
            format!("pi-slice: merge {}", wt.branch)
        } else {
            commit_msg.trim().to_string()
        };
        let commit_out = run_git(wt_path, &["commit", "-m", &msg])?;
        if !commit_out.status.success() {
            return Err(format!(
                "git commit failed in worktree: {}",
                String::from_utf8_lossy(&commit_out.stderr).trim()
            ));
        }
    }

    let ahead_range = format!("HEAD..{}", wt.branch);
    let ahead = run_git(repo_cwd, &["rev-list", "--count", &ahead_range])?;
    let count: u64 = String::from_utf8_lossy(&ahead.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    if count == 0 {
        return Err(format!("Branch `{}` has no commits ahead of HEAD.", wt.branch));
    }

    let merge_msg = if commit_msg.trim().is_empty() {
        format!("Merge {}", wt.branch)
    } else {
        commit_msg.trim().to_string()
    };
    let merge_out = run_git(
        repo_cwd,
        &["merge", "--no-ff", &wt.branch, "-m", &merge_msg],
    )?;
    if !merge_out.status.success() {
        let stderr = String::from_utf8_lossy(&merge_out.stderr).trim().to_string();
        let _ = run_git(repo_cwd, &["merge", "--abort"]);
        return Err(format!("Merge conflict (rolled back cleanly): {stderr}"));
    }

    Ok(format!(
        "Merged {} ({count} {}) into current branch",
        wt.branch,
        if count == 1 { "commit" } else { "commits" }
    ))
}

/// Scans `${data_dir}/worktrees/<board_short>/<slug>` for directories not owned by any live node.
pub fn list_orphan_worktrees(
    data_dir: &Path,
    active_paths: &HashSet<String>,
) -> Vec<OrphanWorktreeInfo> {
    let root = data_dir.join("worktrees");
    if !root.is_dir() {
        return Vec::new();
    }
    let norm_active: HashSet<String> = active_paths
        .iter()
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p)).to_string_lossy().into_owned())
        .collect();

    let mut out = Vec::new();
    let Ok(board_dirs) = fs::read_dir(&root) else {
        return Vec::new();
    };
    for bd in board_dirs.flatten() {
        let bpath = bd.path();
        if !bpath.is_dir() {
            continue;
        }
        let board_hint = bd.file_name().to_string_lossy().into_owned();
        let Ok(slug_dirs) = fs::read_dir(&bpath) else {
            continue;
        };
        for sd in slug_dirs.flatten() {
            let spath = sd.path();
            if !spath.is_dir() {
                continue;
            }
            let canon = fs::canonicalize(&spath)
                .unwrap_or_else(|_| spath.clone())
                .to_string_lossy()
                .into_owned();
            if norm_active.contains(&canon) {
                continue;
            }
            let branch = run_git(&spath, &["rev-parse", "--abbrev-ref", "HEAD"])
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty() && s != "HEAD");
            let updated_at = fs::metadata(&spath)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            out.push(OrphanWorktreeInfo {
                path: spath.to_string_lossy().into_owned(),
                branch,
                board_hint: board_hint.clone(),
                updated_at,
            });
        }
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    out
}

/// Removes orphan worktree directories strictly inside `${data_dir}/worktrees`.
/// If `target_paths` is empty, prunes all discovered orphan worktrees.
pub fn prune_orphan_worktrees(
    data_dir: &Path,
    active_paths: &HashSet<String>,
    target_paths: &[String],
) -> Result<usize, String> {
    let root = data_dir.join("worktrees");
    if !root.is_dir() {
        return Ok(0);
    }
    let root_canon = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let orphans = list_orphan_worktrees(data_dir, active_paths);
    let filter: HashSet<&str> = target_paths.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();

    let mut removed = 0usize;
    for item in orphans {
        if !filter.is_empty() && !filter.contains(item.path.as_str()) {
            continue;
        }
        let p = PathBuf::from(&item.path);
        let p_canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if !p_canon.starts_with(&root_canon) || p_canon == root_canon {
            continue;
        }
        if p.exists() {
            fs::remove_dir_all(&p)
                .map_err(|e| format!("failed to prune orphan worktree '{}': {e}", p.display()))?;
            removed += 1;
        }
        // Remove empty board folder if now unused.
        if let Some(parent) = p.parent() {
            if parent != root_canon {
                let _ = fs::remove_dir(parent);
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn init_temp_git_repo() -> PathBuf {
        let repo = env::temp_dir().join(format!("pi-slice-wt-repo-{}", util::uuid_v7()));
        fs::create_dir_all(&repo).unwrap();

        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@pi-slice.local"],
            vec!["config", "user.name", "Pi Slice Test"],
        ] {
            let out = run_git(&repo, &args).unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        }

        fs::write(repo.join("README.md"), "# Test Repo\ninitial line\n").unwrap();
        let add = run_git(&repo, &["add", "README.md"]).unwrap();
        assert!(add.status.success());
        let commit = run_git(&repo, &["commit", "-m", "initial commit"]).unwrap();
        assert!(commit.status.success());

        repo
    }

    #[test]
    fn worktree_lifecycle_create_modify_capture_and_cleanup() {
        let repo = init_temp_git_repo();
        let data_dir = env::temp_dir().join(format!("pi-slice-wt-data-{}", util::uuid_v7()));
        fs::create_dir_all(&data_dir).unwrap();

        let node_id = util::uuid_v7();
        let info = create_worktree(&repo, &data_dir, "conv-wt-1", "@gpt", &node_id).unwrap();

        assert!(info.branch.starts_with("pi-slice/gpt-"));
        assert!(!info.base_commit.is_empty());
        assert!(Path::new(&info.path).is_dir());
        assert!(Path::new(&info.path).join("README.md").is_file());

        // Capture clean baseline inside worktree
        let wt_dir = Path::new(&info.path);
        let before = capture_git_snapshot(wt_dir);
        assert!(before.is_empty());

        // Modify tracked file and add new untracked file
        fs::write(
            wt_dir.join("README.md"),
            "# Test Repo\ninitial line\nupdated by worker\n",
        )
        .unwrap();
        fs::write(wt_dir.join("notes.txt"), "new worker output\n").unwrap();

        let (touched, diff_stat) =
            capture_git_changes(wt_dir, Some(&info.base_commit), Some(&before));
        assert_eq!(touched, vec!["README.md".to_string(), "notes.txt".to_string()]);
        let stat = diff_stat.expect("expected non-empty diff_stat");
        assert!(!stat.contains('\n'), "expected single-line diff_stat: {stat}");
        assert!(stat.contains('+'), "expected additions in diff_stat: {stat}");
        assert!(stat.contains("2 files"), "expected file count in diff_stat: {stat}");

        // Main repo remains completely clean
        let main_snap = capture_git_snapshot(&repo);
        assert!(main_snap.is_empty());

        // Second snapshot with no further changes reports zero newly touched files and no diff_stat
        let mid = capture_git_snapshot(wt_dir);
        let (touched_again, stat_again) = capture_git_changes(wt_dir, None, Some(&mid));
        assert!(touched_again.is_empty());
        assert!(
            stat_again.is_none(),
            "expected no diff_stat when touched is empty, got: {stat_again:?}"
        );

        // Cleanup worktree and branch
        remove_worktree(&repo, &info).unwrap();
        assert!(!Path::new(&info.path).exists());

        // Verify branch was removed
        let ref_name = format!("refs/heads/{}", info.branch);
        let branch_check = run_git(&repo, &["show-ref", "--verify", "--quiet", &ref_name]).unwrap();
        assert!(!branch_check.status.success());

        // Idempotent second cleanup succeeds
        remove_worktree(&repo, &info).unwrap();

        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn porcelain_v2_parser_handles_spaces_and_renames() {
        let raw = b"1 .M N... 100644 100644 100644 aaa bbb src/my file.rs\0\
2 R. N... 100644 100644 100644 aaa bbb R100 new dir/renamed file.rs\0old dir/orig.rs\0\
? untracked file.txt\0";
        let parsed = parse_porcelain_v2_z(raw);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].0, "src/my file.rs");
        assert_eq!(parsed[1].0, "new dir/renamed file.rs");
        assert_eq!(parsed[2].0, "untracked file.txt");
    }

    #[test]
    fn apply_commit_merge_and_orphan_prune_closed_loop() {
        let repo = init_temp_git_repo();
        let data_dir = env::temp_dir().join(format!("pi-slice-wt-data2-{}", util::uuid_v7()));
        fs::create_dir_all(&data_dir).unwrap();

        let info = create_worktree(&repo, &data_dir, "board-1", "gpt", "node-12345678").unwrap();
        let wt_path = PathBuf::from(&info.path);

        // Modify tracked file and add untracked file in worktree.
        fs::write(wt_path.join("README.md"), "# Test Repo\nmodified line\n").unwrap();
        fs::write(wt_path.join("new_note.md"), "# note\n").unwrap();

        // Apply patch cleanly onto main repo (leaves repo uncommitted for review).
        let applied = apply_worktree_to_repo(&repo, &info).unwrap();
        assert!(applied.contains("1 tracked file"), "got: {applied}");
        assert!(applied.contains("1 new file"), "got: {applied}");
        assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "# Test Repo\nmodified line\n");
        assert_eq!(fs::read_to_string(repo.join("new_note.md")).unwrap(), "# note\n");

        // Dirty main repo must reject commit_and_merge_worktree loudly.
        assert!(commit_and_merge_worktree(&repo, &info, "merge test").is_err());

        // Reset main repo cleanly, then commit & merge succeeds.
        assert!(run_git(&repo, &["checkout", "--", "README.md"]).unwrap().status.success());
        let _ = fs::remove_file(repo.join("new_note.md"));
        let merged = commit_and_merge_worktree(&repo, &info, "merge worker").unwrap();
        assert!(merged.contains("Merged pi-slice/"));
        assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "# Test Repo\nmodified line\n");

        // Orphan detection: empty active_paths marks worktree as orphan and prunes it cleanly.
        let active = HashSet::new();
        let orphans = list_orphan_worktrees(&data_dir, &active);
        assert_eq!(orphans.len(), 1);
        let pruned = prune_orphan_worktrees(&data_dir, &active, &[]).unwrap();
        assert_eq!(pruned, 1);
        assert!(list_orphan_worktrees(&data_dir, &active).is_empty());

        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&data_dir);
    }
}
