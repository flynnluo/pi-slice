use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use crate::domain::WorktreeInfo;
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
}
