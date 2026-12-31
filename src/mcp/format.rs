use crate::catalog::CatalogSnapshot;
use crate::domain::{
    AgentNodeSummary, BoardSnapshot, ExecMode, HistorySessionMeta, NodeDetailStream, NodeStatus,
    ThinkingEffort, TimelineBlock, TimelineRole,
};
use crate::util;

const MAX_CONCLUSION_CHARS: usize = 3600;

/// Formats a single settled (or timed-out/cancelled) subagent outcome into a high-signal,
/// collapsed-friendly English summary for Antigravity.
pub fn format_settled_node(
    node: &AgentNodeSummary,
    final_text: Option<&str>,
    timed_out: bool,
    cancelled: bool,
) -> String {
    let role_label = match node.role {
        Some(role) => role.as_str().to_ascii_uppercase(),
        None => "DIRECT".to_string(),
    };
    let model_base = node
        .model
        .as_deref()
        .map(util::short_model_label)
        .unwrap_or_else(|| "default".to_string());
    let model_label = match node.thinking {
        Some(effort) if effort != ThinkingEffort::Off => {
            format!("{model_base}:{}", effort.as_str())
        }
        _ => model_base,
    };
    let mode_label = match node.mode {
        ExecMode::Readonly => "readonly",
        ExecMode::Write => "write",
    };

    let elapsed_secs = match node.started_at {
        Some(start) => {
            let end = node.finished_at.unwrap_or(node.updated_at);
            if end >= start {
                let secs = (end - start) as f64 / 1000.0;
                if secs < 10.0 {
                    format!("{secs:.1}s")
                } else {
                    format!("{}s", secs.round() as i64)
                }
            } else {
                "0s".to_string()
            }
        }
        _ => "0s".to_string(),
    };

    let mut header = format!(
        "@{} [{} · {} · {} · {}]",
        node.handle, role_label, model_label, mode_label, elapsed_secs
    );
    if let Some(ref wt) = node.worktree {
        if !wt.merged_or_cleaned {
            header.push_str(&format!(" [worktree: {} @ {}]", wt.branch, wt.path));
        }
    }
    if timed_out {
        header.push_str(" (timed out — still running; call pi_wait to continue waiting)");
    } else if cancelled {
        header.push_str(" (wait cancelled)");
    } else if node.status == NodeStatus::Error {
        header.push_str(" (error)");
    } else if node.status == NodeStatus::Aborted {
        header.push_str(" (aborted)");
    }

    let mut lines = vec![header];

    if !node.interventions.is_empty() {
        lines.push(format!(
            "[Human intervention in Pi Slice: {}]",
            node.interventions.join("; ")
        ));
    }

    let body = final_text
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            node.conclusion_preview
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            node.last_error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| node.activity.summary.trim());

    if !body.is_empty() {
        lines.push(util::truncate_chars(body, MAX_CONCLUSION_CHARS));
    }

    if !node.touched_files.is_empty() {
        let preview_limit = 16;
        let listed: Vec<&str> = node
            .touched_files
            .iter()
            .take(preview_limit)
            .map(String::as_str)
            .collect();
        let overflow = if node.touched_files.len() > preview_limit {
            format!(" (+{} more)", node.touched_files.len() - preview_limit)
        } else {
            String::new()
        };
        lines.push(format!("Changed files: {}{}", listed.join(", "), overflow));
    }

    if let Some(ref diff_stat) = node.diff_stat {
        let compact = diff_stat.trim();
        if !compact.is_empty() {
            lines.push(format!("Diff stat:\n{compact}"));
        }
    }

    lines.push(format!(
        "Details: pi_query(query=\"inspect\", target=\"@{}\")",
        node.handle
    ));

    lines.join("\n")
}

/// Formats a batch of spawned or waited subagent outcomes for `pi_subagent` / `pi_wait`.
pub fn format_subagent_batch(
    board_id: &str,
    outcomes: &[(AgentNodeSummary, Option<String>, bool, bool)],
    waited: bool,
) -> String {
    if outcomes.is_empty() {
        return format!("Board `{board_id}`: no matching subagents.");
    }

    if !waited {
        let mut lines = vec![format!(
            "Dispatched {} subagent(s) on board `{board_id}` (running asynchronously):",
            outcomes.len()
        )];
        for (node, _, _, _) in outcomes {
            let role = node
                .role
                .map(|r| r.as_str().to_ascii_uppercase())
                .unwrap_or_else(|| "DIRECT".to_string());
            let model = node
                .model
                .as_deref()
                .map(util::short_model_label)
                .unwrap_or_else(|| "default".to_string());
            let mut row = format!(
                "- @{} [{} · {} · {}] — {}",
                node.handle,
                role,
                model,
                node.mode.as_str(),
                util::truncate_chars(&node.task_brief, 120)
            );
            if let Some(ref wt) = node.worktree {
                row.push_str(&format!(" [worktree: {} @ {}]", wt.branch, wt.path));
            }
            lines.push(row);
        }
        lines.push("Call `pi_wait` to await completion and collect summaries.".to_string());
        return lines.join("\n");
    }

    let blocks: Vec<String> = outcomes
        .iter()
        .map(|(node, text, timed_out, cancelled)| {
            format_settled_node(node, text.as_deref(), *timed_out, *cancelled)
        })
        .collect();
    blocks.join("\n\n---\n\n")
}

/// Formats `pi_query(query="board")`.
pub fn format_board_summary(snapshot: &BoardSnapshot) -> String {
    let running = snapshot
        .nodes
        .iter()
        .filter(|n| n.status.is_active())
        .count();
    let mut lines = vec![format!(
        "Board `{}` ({}) — {} node(s), {} active",
        snapshot.board_id,
        snapshot.workspace_cwd,
        snapshot.nodes.len(),
        running
    )];

    if snapshot.nodes.is_empty() {
        lines.push("No subagents on this board yet.".to_string());
        return lines.join("\n");
    }

    for node in &snapshot.nodes {
        let role = node
            .role
            .map(|r| r.as_str().to_ascii_uppercase())
            .unwrap_or_else(|| "DIRECT".to_string());
        let model = node
            .model
            .as_deref()
            .map(util::short_model_label)
            .unwrap_or_else(|| "default".to_string());
        let status = serde_json::to_value(node.status)
            .ok()
            .and_then(|v| v.as_str().map(ToString::to_string))
            .unwrap_or_else(|| format!("{:?}", node.status).to_ascii_lowercase());
        let snippet = node
            .conclusion_preview
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(node.activity.summary.as_str());
        let mut row = format!(
            "- @{} ({}) [{} · {} · {}] — {}",
            node.handle,
            status,
            role,
            model,
            node.mode.as_str(),
            util::truncate_chars(snippet.trim(), 120)
        );
        if let Some(ref wt) = node.worktree {
            if !wt.merged_or_cleaned {
                row.push_str(&format!(" [worktree: {}]", wt.branch));
            }
        }
        if !node.touched_files.is_empty() {
            row.push_str(&format!(" ({} files changed)", node.touched_files.len()));
        }
        lines.push(row);
    }

    if !snapshot.edges.is_empty() {
        lines.push(format!("Peer edges: {} recorded", snapshot.edges.len()));
    }

    lines.join("\n")
}

/// Formats `pi_query(query="inspect", target="@handle")`.
pub fn format_inspect_node(
    node: &AgentNodeSummary,
    stream: &NodeDetailStream,
    max_items: usize,
) -> String {
    let mut lines = vec![format!(
        "Inspect @{} (id: {}, status: {:?}, mode: {}, cwd: {})",
        node.handle,
        node.node_id,
        node.status,
        node.mode.as_str(),
        node.cwd
    )];

    if let Some(ref model) = node.model {
        let thinking = node
            .thinking
            .map(|t| format!(":{}", t.as_str()))
            .unwrap_or_default();
        lines.push(format!("Model: {model}{thinking}"));
    }
    if let Some(ref wt) = node.worktree {
        lines.push(format!(
            "Worktree: {} @ {} (base {})",
            wt.branch, wt.path, wt.base_commit
        ));
    }
    if !node.interventions.is_empty() {
        lines.push(format!(
            "Human interventions: {}",
            node.interventions.join("; ")
        ));
    }
    if !node.touched_files.is_empty() {
        lines.push(format!("Changed files: {}", node.touched_files.join(", ")));
    }
    if let Some(ref diff_stat) = node.diff_stat {
        lines.push(format!("Diff stat:\n{diff_stat}"));
    }

    let limit = if max_items == 0 { 40 } else { max_items };
    let total = stream.items.len();
    let start = total.saturating_sub(limit);
    if start > 0 {
        lines.push(format!("(Showing last {limit} of {total} timeline items)"));
    }

    for item in &stream.items[start..] {
        let role_tag = match item.role {
            TimelineRole::User => "USER",
            TimelineRole::Assistant => "ASSISTANT",
            TimelineRole::Peer => "PEER",
            TimelineRole::Bash => "BASH",
            TimelineRole::System => "SYSTEM",
        };
        lines.push(format!("\n### {role_tag}"));
        for block in &item.blocks {
            match block {
                TimelineBlock::Text { text } => {
                    if !text.trim().is_empty() {
                        lines.push(util::truncate_chars(text.trim(), 2400));
                    }
                }
                TimelineBlock::Thinking { text, .. } => {
                    if !text.trim().is_empty() {
                        lines.push(format!(
                            "[thinking] {}",
                            util::truncate_chars(text.trim(), 400)
                        ));
                    }
                }
                TimelineBlock::ToolCall {
                    tool_name,
                    file_path,
                    result,
                    is_error,
                    status,
                    diff,
                    ..
                } => {
                    let target = file_path
                        .as_deref()
                        .map(|p| format!(" ({p})"))
                        .unwrap_or_default();
                    let err_mark = if *is_error { " [ERROR]" } else { "" };
                    lines.push(format!("[tool:{tool_name}{target}] {status}{err_mark}"));
                    if let Some(ref res) = result {
                        if !res.trim().is_empty() {
                            lines.push(util::truncate_chars(res.trim(), 800));
                        }
                    }
                    if let Some(ref d) = diff {
                        if let Some(ref unified) = d.unified {
                            lines.push(format!(
                                "```diff\n{}\n```",
                                util::truncate_chars(unified.trim(), 1200)
                            ));
                        }
                    }
                }
                TimelineBlock::Bash {
                    command,
                    output,
                    exit_code,
                    ..
                } => {
                    let code = exit_code
                        .map(|c| format!(" (exit {c})"))
                        .unwrap_or_default();
                    lines.push(format!("$ {command}{code}"));
                    if !output.trim().is_empty() {
                        lines.push(util::truncate_chars(output.trim(), 1000));
                    }
                }
                TimelineBlock::PeerMessage {
                    direction,
                    peer_handle,
                    text,
                    hop_count,
                    ..
                } => {
                    let arrow = if direction == "in" { "<-" } else { "->" };
                    lines.push(format!(
                        "[peer {arrow} @{peer_handle} hop={hop_count}] {}",
                        util::truncate_chars(text.trim(), 600)
                    ));
                }
                TimelineBlock::SystemNotice { level, text } => {
                    lines.push(format!("[{level}] {text}"));
                }
                TimelineBlock::Compaction { summary, .. } => {
                    lines.push(format!(
                        "[compaction] {}",
                        util::truncate_chars(summary.trim(), 400)
                    ));
                }
                TimelineBlock::Image { mime_type, .. } => {
                    lines.push(format!("[image: {mime_type}]"));
                }
            }
        }
    }

    lines.join("\n")
}

/// Formats `pi_query(query="models")`.
pub fn format_models_catalog(snapshot: &CatalogSnapshot) -> String {
    let mut lines = Vec::new();
    let default_m = snapshot.default_model.as_deref().unwrap_or("none");
    let default_t = snapshot
        .default_thinking
        .map(|t| t.as_str())
        .unwrap_or("unset");
    lines.push(format!(
        "Local pi model catalog ({} models; default: {default_m}, default thinking: {default_t}):",
        snapshot.models.len()
    ));

    if snapshot.models.is_empty() {
        lines.push(
            "No cached models yet. Call pi_query(query=\"models\", refresh=true) to probe local `pi`."
                .to_string(),
        );
        return lines.join("\n");
    }

    let mut sorted = snapshot.models.clone();
    sorted.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.is_default.cmp(&a.is_default))
            .then_with(|| a.id.cmp(&b.id))
    });

    for entry in sorted.iter().take(48) {
        let mut tags = Vec::new();
        if entry.pinned {
            tags.push("pinned");
        }
        if entry.is_default {
            tags.push("default");
        }
        if entry.reasoning {
            tags.push("reasoning");
        }
        let tag_str = if tags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", tags.join(", "))
        };
        lines.push(format!(
            "- {} (family: @{}){}",
            entry.id, entry.family_slug, tag_str
        ));
    }

    if sorted.len() > 48 {
        lines.push(format!("... and {} more models", sorted.len() - 48));
    }

    lines.join("\n")
}

/// Formats `pi_query(query="history")`.
pub fn format_history_list(sessions: &[HistorySessionMeta]) -> String {
    if sessions.is_empty() {
        return "No local pi session history files found.".to_string();
    }

    let mut lines = vec![format!(
        "Local pi session history ({} matching):",
        sessions.len()
    )];
    for meta in sessions {
        let model = meta
            .model
            .as_deref()
            .map(util::short_model_label)
            .unwrap_or_else(|| "default".to_string());
        lines.push(format!(
            "- {} [{} · {} msgs] cwd={} file={}",
            util::truncate_chars(&meta.title, 72),
            model,
            meta.message_count,
            meta.cwd,
            meta.file_path
        ));
    }
    lines.push(
        "Use pi_query(query=\"pull_session\", session_file=\"...\", pull_mode=\"fork\") to import a session."
            .to_string(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AgentRole, LiveActivity, ParentKind, ProviderBrand, WorktreeInfo};

    fn sample_node() -> AgentNodeSummary {
        AgentNodeSummary {
            node_id: "n-1".to_string(),
            board_id: "conv-1".to_string(),
            handle: "gemini".to_string(),
            handle_locked: false,
            title: "Review pool".to_string(),
            task_brief: "Audit pool.rs".to_string(),
            parent: ParentKind::Agy,
            depth: 0,
            role: Some(AgentRole::Reviewer),
            mode: ExecMode::Readonly,
            brand: ProviderBrand::Gemini,
            model: Some("google/gemini-2.5-pro".to_string()),
            thinking: Some(ThinkingEffort::High),
            cwd: "/repo".to_string(),
            worktree: None,
            session_id: "s-1".to_string(),
            session_file: None,
            status: NodeStatus::Idle,
            docked_to_agy: false,
            activity: LiveActivity::settled("Settled", 15_000),
            conclusion_preview: Some("Found 1 race condition.".to_string()),
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: Vec::new(),
            started_at: Some(10_000),
            finished_at: None,
            created_at: 9_000,
            updated_at: 15_200,
            token_total: 1200,
            context_pct: Some(12.0),
            decode_tps: None,
            last_error: None,
            engine: crate::domain::NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        }
    }

    #[test]
    fn settled_summary_omits_intervention_banner_when_empty_and_shows_when_present() {
        let node = sample_node();
        let plain = format_settled_node(&node, Some("All locks look sound."), false, false);
        assert!(plain.contains("@gemini [REVIEWER · gemini-2.5-pro:high · readonly · 5.2s]"));
        assert!(!plain.contains("[Human intervention in Pi Slice:"));
        assert!(plain.contains("All locks look sound."));
        assert!(plain.contains(r#"pi_query(query="inspect", target="@gemini")"#));

        let mut edited = node;
        edited.role = Some(AgentRole::Worker);
        edited.mode = ExecMode::Write;
        edited.worktree = Some(WorktreeInfo {
            branch: "pi-slice/gpt-12345678".to_string(),
            path: "/tmp/wt/gpt".to_string(),
            base_commit: "abc123".to_string(),
            merged_or_cleaned: false,
        });
        edited.interventions = vec!["steered: focus on retry path".to_string()];
        edited.touched_files = vec!["src/retry.rs".to_string()];
        edited.diff_stat = Some(" src/retry.rs | 14 +++++++-------".to_string());

        let rich = format_settled_node(&edited, Some("Refactored retry backoff."), false, false);
        assert!(rich.contains("[worktree: pi-slice/gpt-12345678 @ /tmp/wt/gpt]"));
        assert!(rich.contains("[Human intervention in Pi Slice: steered: focus on retry path]"));
        assert!(rich.contains("Changed files: src/retry.rs"));
        assert!(rich.contains("src/retry.rs | 14"));
    }
}
