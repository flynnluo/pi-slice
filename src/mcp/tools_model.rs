use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::task::JoinSet;

use crate::board::archive;
use crate::domain::{
    AgentRole, BoardEvent, ParentKind, PiOpenHint, PullMode, SpawnTaskInput,
};
use crate::mcp::format;
use crate::mcp::{AppRuntime, SpawnNodeSpec, ToolCallContext, ToolResult};

pub const UI_RESOURCE_URI: &str = "ui://pi-slice/app.html";
pub const INLINE_RESOURCE_URI: &str = "ui://pi-slice/inline.html";

/// Returns MCP tool descriptors for the 5 model-facing tools.
pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "pi_open",
            "title": "Pi Slice",
            "description": "Open or focus the conversation's Pi Slice subagent board in the side pane. Claims any unbound pending board for the same workspace.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "_meta": {
                "ui": { "resourceUri": UI_RESOURCE_URI },
                "com.google.antigravity/ui": {
                    "entrypoints": [
                        { "type": "aux_pane", "title": "Pi Slice", "hideFloatingComposer": true },
                        { "type": "global", "title": "Pi Slice" }
                    ]
                }
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversation_id": {
                        "type": "string",
                        "description": "Antigravity Conversation ID from <user_information>."
                    },
                    "conversation_title": {
                        "type": "string",
                        "description": "Optional Antigravity conversation title for display and board naming."
                    },
                    "workspace_cwd": {
                        "type": "string",
                        "description": "Absolute path to the active workspace directory."
                    },
                    "focus_handle": {
                        "type": "string",
                        "description": "Optional @handle or node_id to open directly in Detail view."
                    }
                }
            }
        }),
        json!({
            "name": "pi_subagent",
            "title": "Dispatch Pi Subagents",
            "description": "Spawn 1 to 6 multi-provider pi subagents in parallel on the conversation's board. Defaults to role='reviewer' (readonly, high thinking) and wait=true (240s default timeout). Set isolated=true for parallel write workers editing overlapping files.",
            "_meta": {
                "ui": {
                    "resourceUri": INLINE_RESOURCE_URI,
                    "visibility": ["model"]
                }
            },
            "inputSchema": {
                "type": "object",
                "required": ["workspace_cwd", "tasks"],
                "properties": {
                    "conversation_id": {
                        "type": "string",
                        "description": "Antigravity Conversation ID from <user_information>."
                    },
                    "conversation_title": {
                        "type": "string",
                        "description": "Optional Antigravity conversation title for display and board naming."
                    },
                    "workspace_cwd": {
                        "type": "string",
                        "description": "Absolute workspace directory for the subagent(s)."
                    },
                    "tasks": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 6,
                        "description": "1 to 6 tasks to dispatch in parallel.",
                        "items": {
                            "type": "object",
                            "required": ["task"],
                            "properties": {
                                "task": { "type": "string", "description": "Clear English instructions for the subagent." },
                                "role": { "type": "string", "enum": ["reviewer", "worker"], "description": "Built-in role preset (defaults to reviewer)." },
                                "model": { "type": "string", "description": "Optional model spec or family alias (e.g. 'gemini', 'gpt', 'google/gemini-2.5-pro', 'openai/gpt-5')." },
                                "thinking": { "type": "string", "enum": ["off", "minimal", "low", "medium", "high", "xhigh", "max"], "description": "Optional thinking effort override (role default: high)." },
                                "mode": { "type": "string", "enum": ["readonly", "write"], "description": "Optional mode override (reviewer=readonly, worker=write)." },
                                "isolated": { "type": "boolean", "description": "When true for write workers, isolates edits in an ephemeral git worktree." },
                                "name": { "type": "string", "description": "Optional custom @handle override." },
                                "context_from": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Optional upstream sibling @handles on this board whose settled conclusions/diffs are prepended automatically."
                                }
                            }
                        }
                    },
                    "wait": {
                        "type": "boolean",
                        "description": "Wait for spawned subagents to settle before returning (defaults to true)."
                    },
                    "timeout_seconds": {
                        "type": "number",
                        "description": "Wait timeout in seconds (defaults to 240)."
                    }
                }
            }
        }),
        json!({
            "name": "pi_interact",
            "title": "Interact",
            "description": "Send a follow-up turn (auto-waking hibernated nodes), steer a running subagent, queue a follow-up, abort an active run, or delete a subagent node from the board.",
            "_meta": {
                "ui": {
                    "resourceUri": INLINE_RESOURCE_URI,
                    "visibility": ["model"]
                }
            },
            "inputSchema": {
                "type": "object",
                "required": ["target", "action"],
                "properties": {
                    "conversation_id": { "type": "string" },
                    "target": { "type": "string", "description": "Target @handle (e.g. '@gemini') or node_id." },
                    "action": { "type": "string", "enum": ["send", "steer", "follow_up", "abort", "delete"] },
                    "message": { "type": "string", "description": "Required for send, steer, and follow_up." },
                    "wait": { "type": "boolean", "description": "Wait for settlement (defaults to true for send, false for steer/follow_up)." },
                    "timeout_seconds": { "type": "number", "description": "Wait timeout in seconds (defaults to 240)." }
                }
            }
        }),
        json!({
            "name": "pi_wait",
            "title": "Wait",
            "description": "Wait for specified subagents (or all currently running subagents on the board) to settle and return concise English summaries.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "_meta": {
                "ui": {
                    "resourceUri": INLINE_RESOURCE_URI,
                    "visibility": ["model"]
                }
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversation_id": { "type": "string" },
                    "targets": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional @handles or node_ids to wait on (defaults to all active nodes)."
                    },
                    "timeout_seconds": { "type": "number", "description": "Wait timeout in seconds (defaults to 240)." }
                }
            }
        }),
        json!({
            "name": "pi_query",
            "title": "Query Pi Slice",
            "description": "Inspect the conversation board, read a subagent's full timeline/diff, list available local pi models, browse local .jsonl session history, or pull (fork/adopt) an external session into the board.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            },
            "_meta": {
                "ui": { "visibility": ["model"] }
            },
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "conversation_id": { "type": "string" },
                    "query": {
                        "type": "string",
                        "enum": ["board", "inspect", "models", "history", "pull_session"]
                    },
                    "target": { "type": "string", "description": "Required when query='inspect' (@handle or node_id)." },
                    "session_file": { "type": "string", "description": "Required when query='pull_session' (absolute path to .jsonl)." },
                    "pull_mode": { "type": "string", "enum": ["fork", "adopt"], "description": "Pull mode for pull_session (defaults to 'fork')." },
                    "refresh": { "type": "boolean", "description": "When query='models', probes local pi for the latest available models." },
                    "max_items": { "type": "number", "description": "Maximum items for inspect/history results." },
                    "workspace_cwd": { "type": "string", "description": "Optional workspace path filter/target." },
                    "name": { "type": "string", "description": "Optional handle override when pulling a session." }
                }
            }
        }),
    ]
}

/// Dispatches one of the 5 model-facing tools. Returns `None` if `name` is not a model tool.
pub async fn dispatch(
    runtime: &Arc<AppRuntime>,
    name: &str,
    args: Value,
    ctx: &ToolCallContext,
) -> Option<ToolResult> {
    match name {
        "pi_open" => Some(handle_pi_open(runtime, args).await),
        "pi_subagent" => Some(handle_pi_subagent(runtime, args, ctx).await),
        "pi_interact" => Some(handle_pi_interact(runtime, args, ctx).await),
        "pi_wait" => Some(handle_pi_wait(runtime, args, ctx).await),
        "pi_query" => Some(handle_pi_query(runtime, args).await),
        _ => None,
    }
}

#[derive(Debug, Default, Deserialize)]
struct PiOpenArgs {
    #[serde(default, alias = "conversationId")]
    conversation_id: Option<String>,
    #[serde(default, alias = "conversationTitle")]
    conversation_title: Option<String>,
    #[serde(default, alias = "workspaceCwd")]
    workspace_cwd: Option<String>,
    #[serde(default, alias = "focusHandle")]
    focus_handle: Option<String>,
}

async fn handle_pi_open(runtime: &Arc<AppRuntime>, args: Value) -> ToolResult {
    let req: PiOpenArgs = serde_json::from_value(args).unwrap_or_default();
    let cwd = req
        .workspace_cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| runtime.fallback_workspace_cwd());

    let board = match req
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(conv_id) => match runtime.open_or_claim_board(conv_id, &cwd).await {
            Ok(b) => {
                runtime.native.set_owner_conversation(conv_id);
                if let Some(title) = req
                    .conversation_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if runtime.board.update_bound_conversation_title(&b.board_id, title) {
                        runtime.publish_boards_updated(None, None);
                    }
                }
                runtime.board.get_snapshot(&b.board_id).unwrap_or(b)
            }
            Err(e) => return ToolResult::error(e),
        },
        None => {
            if req
                .workspace_cwd
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                match runtime.board.open_or_create_pending(&cwd) {
                    Ok(b) => {
                        runtime.set_active_board_hint(&b.board_id);
                        b
                    }
                    Err(e) => return ToolResult::error(e),
                }
            } else if let Some(hint) = runtime.get_active_board_hint() {
                if let Some(b) = runtime.board.get_snapshot(&hint) {
                    b
                } else {
                    match runtime.board.open_or_create_pending(&cwd) {
                        Ok(b) => {
                            runtime.set_active_board_hint(&b.board_id);
                            b
                        }
                        Err(e) => return ToolResult::error(e),
                    }
                }
            } else {
                match runtime.board.open_or_create_pending(&cwd) {
                    Ok(b) => {
                        runtime.set_active_board_hint(&b.board_id);
                        b
                    }
                    Err(e) => return ToolResult::error(e),
                }
            }
        }
    };

    let focus_handle = req
        .focus_handle
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_start_matches('@').to_string());
    let focus_node_id = focus_handle
        .as_deref()
        .and_then(|h| runtime.board.resolve_node(&board.board_id, h))
        .map(|n| n.node_id);

    let hint = PiOpenHint {
        board_id: board.board_id.clone(),
        conversation_id: req
            .conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        workspace_cwd: Some(board.workspace_cwd.clone()),
        focus_node_id,
        focus_handle: focus_handle.clone(),
    };

    if let Some(ref conv_id) = board.bound_conversation_id {
        let cid = conv_id.clone();
        let bid = board.board_id.clone();
        let cwd_sync = board.workspace_cwd.clone();
        let native_mgr = Arc::clone(&runtime.native);
        let _ = tokio::task::spawn_blocking(move || {
            native_mgr.sync_conversation(&cid, &bid, Some(&cwd_sync))
        })
        .await;
    }

    let running = board.nodes.iter().filter(|n| n.status.is_active()).count();
    let msg = if let Some(ref fh) = focus_handle {
        format!(
            "Pi Slice panel opened for board `{}` (focused @{fh}; {} node(s), {} active).",
            board.board_id,
            board.nodes.len(),
            running
        )
    } else {
        format!(
            "Pi Slice panel opened for board `{}` ({} node(s), {} active).",
            board.board_id,
            board.nodes.len(),
            running
        )
    };

    let structured = serde_json::to_value(&hint).unwrap_or_else(|_| json!({ "boardId": board.board_id }));
    runtime.publish_boards_updated(Some(&board.board_id), Some(&board.title));
    ToolResult::ok_structured(msg, structured)
}

#[derive(Debug, Deserialize)]
struct PiSubagentArgs {
    #[serde(default, alias = "conversationId")]
    conversation_id: Option<String>,
    #[serde(default, alias = "conversationTitle")]
    conversation_title: Option<String>,
    #[serde(default, alias = "workspaceCwd")]
    workspace_cwd: Option<String>,
    tasks: Vec<SpawnTaskInput>,
    #[serde(default)]
    wait: Option<bool>,
    #[serde(default, alias = "timeoutSeconds")]
    timeout_seconds: Option<u64>,
}

async fn handle_pi_subagent(
    runtime: &Arc<AppRuntime>,
    args: Value,
    ctx: &ToolCallContext,
) -> ToolResult {
    let req: PiSubagentArgs = match serde_json::from_value(args) {
        Ok(r) => r,
        Err(e) => return ToolResult::error(format!("Invalid pi_subagent arguments: {e}")),
    };

    if req.tasks.is_empty() || req.tasks.len() > 6 {
        return ToolResult::error(format!(
            "pi_subagent requires between 1 and 6 tasks (got {})",
            req.tasks.len()
        ));
    }

    let workspace_cwd = req
        .workspace_cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            req.conversation_id
                .as_deref()
                .and_then(|cid| runtime.board.get_snapshot(cid))
                .map(|b| b.workspace_cwd)
        })
        .unwrap_or_else(|| runtime.fallback_workspace_cwd());

    let board = match req
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(cid) => match runtime.open_or_claim_board(cid, &workspace_cwd).await {
            Ok(b) => {
                if let Some(title) = req
                    .conversation_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if runtime.board.update_bound_conversation_title(&b.board_id, title) {
                        runtime.publish_boards_updated(None, None);
                    }
                }
                runtime.board.get_snapshot(&b.board_id).unwrap_or(b)
            }
            Err(e) => return ToolResult::error(e),
        },
        None => match runtime.resolve_or_create_ui_board(None, Some(&workspace_cwd)) {
            Ok(b) => {
                runtime.set_active_board_hint(&b.board_id);
                b
            }
            Err(e) => return ToolResult::error(e),
        },
    };

    // Prepare sequentially so handle allocation (@gpt, @gpt-2) is deterministic.
    let mut prepared_list = Vec::with_capacity(req.tasks.len());
    for task in req.tasks {
        let trimmed_task = task.task.trim();
        if trimmed_task.is_empty() {
            return ToolResult::error("Each task in pi_subagent must have a non-empty `task` prompt");
        }
        let role = task.role.unwrap_or(AgentRole::Reviewer);
        let prepared = match runtime
            .prepare_node(SpawnNodeSpec {
                board_id: board.board_id.clone(),
                workspace_cwd: workspace_cwd.clone(),
                parent: ParentKind::Agy,
                depth: 0,
                role: Some(role),
                mode: task.mode,
                model: task.model,
                thinking: task.thinking,
                isolated: task.isolated.unwrap_or(false),
                name: task.name,
                task_brief: trimmed_task.to_string(),
                initial_prompt: Some(trimmed_task.to_string()),
                images: Vec::new(),
                context_from: task.context_from,
            })
            .await
        {
            Ok(p) => p,
            Err(e) => return ToolResult::error(e),
        };
        prepared_list.push(prepared);
    }

    // Launch all prepared nodes in parallel.
    let count = prepared_list.len();
    let mut launch_set = JoinSet::new();
    for (idx, prepared) in prepared_list.into_iter().enumerate() {
        let rt = Arc::clone(runtime);
        launch_set.spawn(async move { (idx, rt.launch_prepared_node(prepared).await) });
    }

    let mut launched: Vec<Option<Result<crate::domain::AgentNodeSummary, String>>> =
        vec![None; count];
    while let Some(res) = launch_set.join_next().await {
        match res {
            Ok((idx, outcome)) => launched[idx] = Some(outcome),
            Err(e) => return ToolResult::error(format!("Subagent launch task panicked: {e}")),
        }
    }

    let mut spawned_nodes = Vec::with_capacity(count);
    let mut launch_errors = Vec::new();
    for entry in launched {
        match entry {
            Some(Ok(node)) => spawned_nodes.push(node),
            Some(Err(err)) => launch_errors.push(err),
            None => launch_errors.push("Subagent launch did not complete".to_string()),
        }
    }

    if spawned_nodes.is_empty() {
        return ToolResult::error(format!(
            "All subagent launches failed: {}",
            launch_errors.join("; ")
        ));
    }

    runtime.publish_boards_updated(Some(&board.board_id), Some(&board.title));

    let should_wait = req.wait.unwrap_or(true);
    let timeout_secs = req.timeout_seconds.unwrap_or(240);

    if !should_wait {
        let pairs: Vec<_> = spawned_nodes
            .iter()
            .map(|n| (n.clone(), None, false, false))
            .collect();
        let mut text = format::format_subagent_batch(&board.board_id, &pairs, false);
        if !launch_errors.is_empty() {
            text.push_str(&format!("\n\nLaunch errors: {}", launch_errors.join("; ")));
        }
        return ToolResult::ok_structured(
            text,
            json!({
                "tool": "pi_subagent",
                "boardId": board.board_id,
                "waited": false,
                "nodes": spawned_nodes,
                "errors": launch_errors,
            }),
        );
    }

    let node_ids: Vec<String> = spawned_nodes.iter().map(|n| n.node_id.clone()).collect();
    let outcomes = runtime
        .wait_nodes_with_progress(&node_ids, timeout_secs, ctx)
        .await;

    let formatted_pairs: Vec<_> = outcomes
        .iter()
        .map(|o| {
            (
                o.node.clone(),
                Some(o.final_text.clone()),
                o.timed_out,
                o.cancelled,
            )
        })
        .collect();
    let mut text = format::format_subagent_batch(&board.board_id, &formatted_pairs, true);
    if !launch_errors.is_empty() {
        text.push_str(&format!("\n\nLaunch errors: {}", launch_errors.join("; ")));
    }

    let settled_nodes: Vec<_> = outcomes.iter().map(|o| &o.node).collect();
    ToolResult::ok_structured(
        text,
        json!({
            "tool": "pi_subagent",
            "boardId": board.board_id,
            "waited": true,
            "nodes": settled_nodes,
            "errors": launch_errors,
        }),
    )
}

#[derive(Debug, Deserialize)]
struct PiInteractArgs {
    #[serde(default, alias = "conversationId")]
    conversation_id: Option<String>,
    target: String,
    action: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    wait: Option<bool>,
    #[serde(default, alias = "timeoutSeconds")]
    timeout_seconds: Option<u64>,
}

async fn handle_pi_interact(
    runtime: &Arc<AppRuntime>,
    args: Value,
    ctx: &ToolCallContext,
) -> ToolResult {
    let req: PiInteractArgs = match serde_json::from_value(args) {
        Ok(r) => r,
        Err(e) => return ToolResult::error(format!("Invalid pi_interact arguments: {e}")),
    };

    let board = match runtime.resolve_existing_board(req.conversation_id.as_deref()) {
        Ok(b) => b,
        Err(e) => return ToolResult::error(e),
    };
    let node = match runtime.board.resolve_node(&board.board_id, &req.target) {
        Some(n) => n,
        None => {
            return ToolResult::error(format!(
                "Node `{}` not found on board `{}`",
                req.target, board.board_id
            ))
        }
    };

    let action = req.action.trim().to_ascii_lowercase();
    let timeout_secs = req.timeout_seconds.unwrap_or(240);

    match action.as_str() {
        "send" => {
            let msg = match req.message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(m) => m,
                None => return ToolResult::error("action='send' requires a non-empty `message`"),
            };
            runtime.snapshot_git_before_turn(&node).await;
            let effective_msg = runtime
                .consume_handoff_context(&board.board_id, &node, msg)
                .await;
            if let Err(e) = runtime
                .pool
                .send_prompt(&node.node_id, &effective_msg, Vec::new())
                .await
            {
                return ToolResult::error(e);
            }
            runtime.publish_boards_updated(None, None);
            if req.wait.unwrap_or(true) {
                let outcomes = runtime
                    .wait_nodes_with_progress(&[node.node_id.clone()], timeout_secs, ctx)
                    .await;
                if let Some(outcome) = outcomes.into_iter().next() {
                    let text = format::format_settled_node(
                        &outcome.node,
                        Some(&outcome.final_text),
                        outcome.timed_out,
                        outcome.cancelled,
                    );
                    return ToolResult::ok_structured(
                        text,
                        json!({
                            "tool": "pi_interact",
                            "action": "send",
                            "boardId": board.board_id,
                            "node": outcome.node,
                            "nodes": [outcome.node],
                        }),
                    );
                }
            }
            let updated = runtime
                .board
                .resolve_node(&board.board_id, &node.node_id)
                .unwrap_or(node);
            ToolResult::ok_structured(
                format!("Sent message to @{} (running asynchronously).", updated.handle),
                json!({
                    "tool": "pi_interact",
                    "action": "send",
                    "boardId": board.board_id,
                    "node": updated,
                    "nodes": [updated],
                }),
            )
        }
        "steer" => {
            let msg = match req.message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(m) => m,
                None => return ToolResult::error("action='steer' requires a non-empty `message`"),
            };
            // Preserve prior human interventions (AGY's own pi_interact is not a human UI intervention).
            let prior_interventions = node.interventions.clone();
            runtime.snapshot_git_before_turn(&node).await;
            if let Err(e) = runtime.pool.steer(&node.node_id, msg).await {
                return ToolResult::error(e);
            }
            if let Ok(cleaned) = runtime
                .board
                .update_node(&board.board_id, &node.node_id, |slot| {
                    slot.interventions = prior_interventions.clone();
                })
            {
                runtime.pool.register_node(cleaned, None).await;
            }
            if req.wait.unwrap_or(false) {
                let outcomes = runtime
                    .wait_nodes_with_progress(&[node.node_id.clone()], timeout_secs, ctx)
                    .await;
                if let Some(outcome) = outcomes.into_iter().next() {
                    let text = format::format_settled_node(
                        &outcome.node,
                        Some(&outcome.final_text),
                        outcome.timed_out,
                        outcome.cancelled,
                    );
                    return ToolResult::ok_structured(
                        text,
                        json!({
                            "tool": "pi_interact",
                            "action": "steer",
                            "boardId": board.board_id,
                            "node": outcome.node,
                            "nodes": [outcome.node],
                        }),
                    );
                }
            }
            let cur = runtime
                .board
                .resolve_node(&board.board_id, &node.node_id)
                .unwrap_or(node.clone());
            ToolResult::ok_structured(
                format!("Steered @{}.", node.handle),
                json!({
                    "tool": "pi_interact",
                    "action": "steer",
                    "boardId": board.board_id,
                    "nodeId": node.node_id,
                    "handle": node.handle,
                    "node": cur,
                    "nodes": [cur],
                }),
            )
        }
        "follow_up" => {
            let msg = match req.message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(m) => m,
                None => return ToolResult::error("action='follow_up' requires a non-empty `message`"),
            };
            runtime.snapshot_git_before_turn(&node).await;
            if let Err(e) = runtime.pool.follow_up(&node.node_id, msg).await {
                return ToolResult::error(e);
            }
            if req.wait.unwrap_or(false) {
                let outcomes = runtime
                    .wait_nodes_with_progress(&[node.node_id.clone()], timeout_secs, ctx)
                    .await;
                if let Some(outcome) = outcomes.into_iter().next() {
                    let text = format::format_settled_node(
                        &outcome.node,
                        Some(&outcome.final_text),
                        outcome.timed_out,
                        outcome.cancelled,
                    );
                    return ToolResult::ok_structured(
                        text,
                        json!({
                            "tool": "pi_interact",
                            "action": "follow_up",
                            "boardId": board.board_id,
                            "node": outcome.node,
                            "nodes": [outcome.node],
                        }),
                    );
                }
            }
            let cur = runtime
                .board
                .resolve_node(&board.board_id, &node.node_id)
                .unwrap_or(node.clone());
            ToolResult::ok_structured(
                format!("Queued follow-up message for @{}.", node.handle),
                json!({
                    "tool": "pi_interact",
                    "action": "follow_up",
                    "boardId": board.board_id,
                    "nodeId": node.node_id,
                    "handle": node.handle,
                    "node": cur,
                    "nodes": [cur],
                }),
            )
        }
        "abort" => {
            let prior_interventions = node.interventions.clone();
            let aborted = match runtime.pool.abort(&node.node_id).await {
                Ok(n) => n,
                Err(e) => return ToolResult::error(e),
            };
            runtime.publish_boards_updated(None, None);
            let final_node = match runtime
                .board
                .update_node(&board.board_id, &node.node_id, |slot| {
                    slot.interventions = prior_interventions.clone();
                }) {
                Ok(cleaned) => {
                    runtime.pool.register_node(cleaned.clone(), None).await;
                    cleaned
                }
                Err(_) => aborted,
            };
            ToolResult::ok_structured(
                format!("Aborted @{}.", final_node.handle),
                json!({
                    "tool": "pi_interact",
                    "action": "abort",
                    "boardId": board.board_id,
                    "node": final_node,
                    "nodes": [final_node],
                }),
            )
        }
        "delete" => {
            let _ = runtime.pool.kill_node(&node.node_id).await;
            match runtime.board.delete_node(&board.board_id, &node.node_id) {
                Ok(_) => {
                    runtime.event_hub.publish(BoardEvent::NodeRemoved {
                        board_id: board.board_id.clone(),
                        node_id: node.node_id.clone(),
                    });
                    runtime.publish_boards_updated(None, None);
                    ToolResult::ok_structured(
                        format!("Deleted @{} from board `{}`.", node.handle, board.board_id),
                        json!({
                            "tool": "pi_interact",
                            "action": "delete",
                            "boardId": board.board_id,
                            "deletedNodeId": node.node_id,
                            "deletedHandle": node.handle,
                        }),
                    )
                }
                Err(e) => ToolResult::error(e),
            }
        }
        other => ToolResult::error(format!(
            "Unsupported pi_interact action `{other}` (expected send, steer, follow_up, abort, or delete)"
        )),
    }
}

#[derive(Debug, Default, Deserialize)]
struct PiWaitArgs {
    #[serde(default, alias = "conversationId")]
    conversation_id: Option<String>,
    #[serde(default)]
    targets: Vec<String>,
    #[serde(default, alias = "timeoutSeconds")]
    timeout_seconds: Option<u64>,
}

async fn handle_pi_wait(
    runtime: &Arc<AppRuntime>,
    args: Value,
    ctx: &ToolCallContext,
) -> ToolResult {
    let req: PiWaitArgs = match serde_json::from_value(args) {
        Ok(r) => r,
        Err(e) => return ToolResult::error(format!("Invalid pi_wait arguments: {e}")),
    };

    let board = match runtime.resolve_existing_board(req.conversation_id.as_deref()) {
        Ok(b) => b,
        Err(e) => return ToolResult::error(e),
    };

    let target_ids: Vec<String> = if !req.targets.is_empty() {
        let mut resolved = Vec::with_capacity(req.targets.len());
        for t in &req.targets {
            match runtime.board.resolve_node(&board.board_id, t) {
                Some(n) => resolved.push(n.node_id),
                None => {
                    return ToolResult::error(format!(
                        "Target `{t}` not found on board `{}`",
                        board.board_id
                    ))
                }
            }
        }
        resolved
    } else {
        board
            .nodes
            .iter()
            .filter(|n| n.status.is_active())
            .map(|n| n.node_id.clone())
            .collect()
    };

    if target_ids.is_empty() {
        return ToolResult::ok_structured(
            format!(
                "No currently running subagents on board `{}`.\n\n{}",
                board.board_id,
                format::format_board_summary(&board)
            ),
            json!({
                "tool": "pi_wait",
                "boardId": board.board_id,
                "nodes": board.nodes,
            }),
        );
    }

    let timeout_secs = req.timeout_seconds.unwrap_or(240);
    let outcomes = runtime
        .wait_nodes_with_progress(&target_ids, timeout_secs, ctx)
        .await;
    let pairs: Vec<_> = outcomes
        .iter()
        .map(|o| {
            (
                o.node.clone(),
                Some(o.final_text.clone()),
                o.timed_out,
                o.cancelled,
            )
        })
        .collect();
    let text = format::format_subagent_batch(&board.board_id, &pairs, true);
    let nodes: Vec<_> = outcomes.iter().map(|o| &o.node).collect();
    ToolResult::ok_structured(
        text,
        json!({
            "tool": "pi_wait",
            "boardId": board.board_id,
            "nodes": nodes,
        }),
    )
}

#[derive(Debug, Deserialize)]
struct PiQueryArgs {
    #[serde(default, alias = "conversationId")]
    conversation_id: Option<String>,
    query: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default, alias = "sessionFile")]
    session_file: Option<String>,
    #[serde(default, alias = "pullMode")]
    pull_mode: Option<String>,
    #[serde(default)]
    refresh: Option<bool>,
    #[serde(default, alias = "maxItems")]
    max_items: Option<usize>,
    #[serde(default, alias = "workspaceCwd")]
    workspace_cwd: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

async fn handle_pi_query(runtime: &Arc<AppRuntime>, args: Value) -> ToolResult {
    let req: PiQueryArgs = match serde_json::from_value(args) {
        Ok(r) => r,
        Err(e) => return ToolResult::error(format!("Invalid pi_query arguments: {e}")),
    };

    match req.query.trim().to_ascii_lowercase().as_str() {
        "board" => {
            let board = match runtime.resolve_existing_board(req.conversation_id.as_deref()) {
                Ok(b) => runtime.get_ui_board_snapshot(&b.board_id).unwrap_or(b),
                Err(e) => return ToolResult::error(e),
            };
            let text = format::format_board_summary(&board);
            ToolResult::ok_structured(text, json!({ "board": board }))
        }
        "inspect" => {
            let target_ref = match req.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(t) => t,
                None => return ToolResult::error("query='inspect' requires `target` (@handle or node_id)"),
            };
            let board = match runtime.resolve_existing_board(req.conversation_id.as_deref()) {
                Ok(b) => b,
                Err(e) => return ToolResult::error(e),
            };
            let node = match runtime.board.resolve_node(&board.board_id, target_ref) {
                Some(n) => n,
                None => {
                    return ToolResult::error(format!(
                        "Node `{target_ref}` not found on board `{}`",
                        board.board_id
                    ))
                }
            };
            let stream = match runtime.pool.get_detail_stream(&node.node_id).await {
                Ok(s) => s,
                Err(e) => return ToolResult::error(e),
            };
            let max_items = req.max_items.unwrap_or(50);
            let text = format::format_inspect_node(&node, &stream, max_items);
            ToolResult::ok_structured(text, json!({ "node": node, "detail": stream }))
        }
        "models" => {
            if req.refresh.unwrap_or(false) {
                match runtime.catalog.refresh().await {
                    Ok(models) => {
                        runtime
                            .event_hub
                            .publish(BoardEvent::CatalogUpdated { models });
                    }
                    Err(err) => {
                        let snap = runtime.catalog.snapshot().await;
                        let text = format!(
                            "Model refresh warning: {err}\n\n{}",
                            format::format_models_catalog(&snap)
                        );
                        return ToolResult::ok_structured(
                            text,
                            json!({ "catalog": snap, "refreshError": err }),
                        );
                    }
                }
            }
            let snap = runtime.catalog.snapshot().await;
            let text = format::format_models_catalog(&snap);
            ToolResult::ok_structured(text, json!({ "catalog": snap }))
        }
        "history" => {
            let s_dir = runtime.sessions_dir.clone();
            let query_str = req.target.clone();
            let cwd_filter = req.workspace_cwd.clone();
            let limit = req.max_items.unwrap_or(20).clamp(1, 200);
            let sessions = match tokio::task::spawn_blocking(move || {
                archive::list_history(
                    &s_dir,
                    query_str.as_deref(),
                    cwd_filter.as_deref(),
                    limit,
                )
            })
            .await
            {
                Ok(list) => list,
                Err(e) => return ToolResult::error(format!("History scan failed: {e}")),
            };
            let text = format::format_history_list(&sessions);
            ToolResult::ok_structured(text, json!({ "history": sessions }))
        }
        "pull_session" => {
            let file_path = match req
                .session_file
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(f) => f,
                None => {
                    return ToolResult::error(
                        "query='pull_session' requires `session_file` (.jsonl path)",
                    )
                }
            };
            let pull_mode = match req.pull_mode.as_deref() {
                Some(raw) => match PullMode::parse(raw) {
                    Some(m) => m,
                    None => {
                        return ToolResult::error(format!(
                            "Invalid pull_mode `{raw}` (expected 'fork' or 'adopt')"
                        ))
                    }
                },
                None => PullMode::Fork,
            };
            let cwd = req
                .workspace_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| runtime.fallback_workspace_cwd());

            let board = match req
                .conversation_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(cid) => match runtime.open_or_claim_board(cid, &cwd).await {
                    Ok(b) => b,
                    Err(e) => return ToolResult::error(e),
                },
                None => match runtime.resolve_or_create_ui_board(None, Some(&cwd)) {
                    Ok(b) => b,
                    Err(e) => return ToolResult::error(e),
                },
            };

            match runtime
                .pull_history_session(
                    &board.board_id,
                    &board.workspace_cwd,
                    file_path,
                    pull_mode,
                    req.name.as_deref(),
                )
                .await
            {
                Ok((node, detail)) => {
                    runtime.publish_boards_updated(None, None);
                    let verb = if pull_mode == PullMode::Fork {
                        "Forked"
                    } else {
                        "Adopted"
                    };
                    let text = format!(
                        "{verb} session into board `{}` as @{} ({} timeline items; hibernated — send a message with pi_interact to wake).",
                        board.board_id,
                        node.handle,
                        detail.items.len()
                    );
                    ToolResult::ok_structured(
                        text,
                        json!({ "boardId": board.board_id, "node": node, "mode": pull_mode }),
                    )
                }
                Err(e) => ToolResult::error(e),
            }
        }
        other => ToolResult::error(format!(
            "Unsupported pi_query mode `{other}` (expected board, inspect, models, history, or pull_session)"
        )),
    }
}
