use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::board::{archive, worktree};
use crate::catalog;
use crate::domain::{
    BeamPulse, BoardEvent, NodeStatus, ParentKind, SessionStatsInfo, UiBootstrapRequest,
    UiBootstrapResponse, UiDispatchRequest, UiDispatchResponse, UiEventsRequest, UiEventsResponse,
};
use crate::mcp::{AppRuntime, SpawnNodeSpec, ToolCallContext, ToolResult};
use crate::util;

/// Returns MCP tool descriptors for the 3 app-only tools (`visibility: ["app"]`).
pub fn tool_definitions() -> Vec<Value> {
    let app_only = json!({ "ui": { "visibility": ["app"] } });
    vec![
        json!({
            "name": "ui_bootstrap",
            "title": "Bootstrap Pi Slice UI",
            "description": "App-only: hydrate board snapshot, boards list, local model catalog, and event cursor.",
            "_meta": app_only,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "boardId": { "type": "string" },
                    "workspaceCwd": { "type": "string" },
                    "includeModels": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "ui_events",
            "title": "Long-Poll Pi Slice Events",
            "description": "App-only: async long-poll returning coalesced board and per-node streaming deltas.",
            "_meta": app_only,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "boardId": { "type": "string" },
                    "cursor": { "type": "number" },
                    "waitMs": { "type": "number" },
                    "client": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "ui_dispatch",
            "title": "Dispatch Pi Slice UI Action",
            "description": "App-only: unified UI mutation and query endpoint for direct sessions, node steering, docking, history, and board switching.",
            "_meta": app_only,
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string" }
                },
                "additionalProperties": true
            }
        }),
    ]
}

/// Dispatches one of the 3 app-only UI tools. Returns `None` if `name` is not a UI tool.
pub async fn dispatch(
    runtime: &Arc<AppRuntime>,
    name: &str,
    args: Value,
    ctx: &ToolCallContext,
) -> Option<ToolResult> {
    match name {
        "ui_bootstrap" => Some(handle_ui_bootstrap(runtime, args).await),
        "ui_events" => Some(handle_ui_events(runtime, args, ctx).await),
        "ui_dispatch" => Some(handle_ui_dispatch(runtime, args).await),
        _ => None,
    }
}

async fn handle_ui_bootstrap(runtime: &Arc<AppRuntime>, args: Value) -> ToolResult {
    let req: UiBootstrapRequest = serde_json::from_value(args).unwrap_or_default();
    let board = match runtime.resolve_or_create_ui_board(
        req.board_id.as_deref(),
        req.workspace_cwd.as_deref(),
    ) {
        Ok(b) => b,
        Err(e) => return ToolResult::error(e),
    };

    if !board.pending || runtime.get_active_board_hint().is_none() {
        runtime.set_active_board_hint(&board.board_id);
    }

    let _ = runtime.board.prune_empty_boards(Some(&board.board_id));

    let include_models = req.include_models.unwrap_or(true);
    let (models, scoped_models, default_model, default_thinking) = if include_models {
        let snap = runtime.catalog.snapshot().await;
        if snap.models.is_empty() {
            runtime.spawn_catalog_refresh();
        }
        (
            snap.models,
            snap.scoped_models,
            snap.default_model,
            snap.default_thinking,
        )
    } else {
        (Vec::new(), Vec::new(), None, None)
    };

    let ws_for_cmds = board.workspace_cwd.clone();
    let pi_commands = tokio::task::spawn_blocking(move || {
        catalog::discover_pi_commands(Some(&ws_for_cmds))
    })
    .await
    .unwrap_or_default();

    let response = UiBootstrapResponse {
        board,
        boards: runtime.board.list_boards(),
        models,
        scoped_models,
        pi_commands,
        default_model,
        default_thinking,
        event_cursor: runtime.event_hub.current_cursor(),
        focus_node_id: None,
        server_version: env!("CARGO_PKG_VERSION").to_string(),
    };

    match ToolResult::ok_json(&response) {
        Ok(r) => r,
        Err(e) => ToolResult::error(e),
    }
}

async fn handle_ui_events(
    runtime: &Arc<AppRuntime>,
    args: Value,
    ctx: &ToolCallContext,
) -> ToolResult {
    let req: UiEventsRequest = serde_json::from_value(args).unwrap_or_default();
    let wait_ms = req.wait_ms.unwrap_or(25_000);
    let board_id_owned = req.board_id.clone().unwrap_or_default();
    let _panel_guard = if req.client.as_deref() != Some("inline") {
        Some(runtime.event_hub.enter_panel_poller())
    } else {
        None
    };

    let response = tokio::select! {
        biased;
        _ = ctx.cancelled() => UiEventsResponse {
            board_id: board_id_owned,
            cursor: req.cursor,
            reset: false,
            events: Vec::new(),
        },
        res = runtime.event_hub.poll_events(req.board_id.as_deref(), req.cursor, wait_ms) => res,
    };

    match ToolResult::ok_json(&response) {
        Ok(r) => r,
        Err(e) => ToolResult::error(e),
    }
}

async fn handle_ui_dispatch(runtime: &Arc<AppRuntime>, args: Value) -> ToolResult {
    let req: UiDispatchRequest = match serde_json::from_value(args) {
        Ok(r) => r,
        Err(e) => {
            let resp = UiDispatchResponse::err(format!("Invalid ui_dispatch request: {e}"));
            return ToolResult::ok_json(&resp).unwrap_or_else(ToolResult::error);
        }
    };

    let resp = execute_dispatch(runtime, req).await;
    match ToolResult::ok_json(&resp) {
        Ok(r) => r,
        Err(e) => ToolResult::error(e),
    }
}

async fn execute_dispatch(runtime: &Arc<AppRuntime>, req: UiDispatchRequest) -> UiDispatchResponse {
    match req {
        UiDispatchRequest::SpawnDirect {
            board_id,
            workspace_cwd,
            prompt,
            role,
            mode,
            model,
            thinking,
            isolated,
            name,
            images,
        } => {
            let board = match runtime.resolve_or_create_ui_board(
                board_id.as_deref(),
                workspace_cwd.as_deref(),
            ) {
                Ok(b) => b,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let cwd = workspace_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| board.workspace_cwd.clone());
            let brief = prompt.as_deref().unwrap_or("").trim().to_string();

            match runtime
                .spawn_node(SpawnNodeSpec {
                    board_id: board.board_id.clone(),
                    workspace_cwd: cwd,
                    parent: ParentKind::Direct,
                    depth: 0,
                    role,
                    mode,
                    model,
                    thinking,
                    isolated: isolated.unwrap_or(false),
                    name,
                    task_brief: brief,
                    initial_prompt: prompt,
                    images,
                    context_from: Vec::new(),
                })
                .await
            {
                Ok(node) => UiDispatchResponse {
                    ok: true,
                    node: Some(node),
                    board: runtime.board.get_snapshot(&board.board_id),
                    boards: Some(runtime.board.list_boards()),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::Send {
            board_id,
            node_id,
            message,
            images,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            runtime.snapshot_git_before_turn(&node).await;
            if let Err(e) = runtime
                .pool
                .send_prompt(&node.node_id, &message, images)
                .await
            {
                return UiDispatchResponse::err(e);
            }
            let updated = if node.task_brief.trim().is_empty() && !message.trim().is_empty() {
                let brief = util::clean_markdown_snippet(message.trim(), 240);
                if !brief.is_empty() {
                    let handle_title = format!("@{}", node.handle);
                    let next_title =
                        if node.title.trim().is_empty() || node.title.trim() == handle_title {
                            Some(util::truncate_chars(&brief, 72))
                        } else {
                            None
                        };
                    let res = runtime
                        .board
                        .update_node(&resolved_board_id, &node.node_id, |slot| {
                            slot.task_brief = brief.clone();
                            if let Some(ref t) = next_title {
                                slot.title = t.clone();
                            }
                        });
                    if let Ok(ref n) = res {
                        runtime.event_hub.publish(BoardEvent::NodeUpsert {
                            board_id: resolved_board_id.clone(),
                            node: n.clone(),
                        });
                    }
                    res.ok()
                } else {
                    None
                }
            } else {
                None
            }
            .or_else(|| runtime.board.resolve_node(&resolved_board_id, &node.node_id))
            .unwrap_or(node);
            UiDispatchResponse {
                ok: true,
                node: Some(updated),
                ..Default::default()
            }
        }

        UiDispatchRequest::Steer {
            board_id,
            node_id,
            message,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            runtime.snapshot_git_before_turn(&node).await;
            if let Err(e) = runtime.pool.steer(&node.node_id, &message).await {
                return UiDispatchResponse::err(e);
            }
            let note = format!("steered: {}", util::truncate_chars(message.trim(), 60));
            let updated = record_agy_intervention_if_needed(
                runtime,
                &resolved_board_id,
                &node.node_id,
                &note,
            )
            .await
            .or_else(|| runtime.board.resolve_node(&resolved_board_id, &node.node_id))
            .unwrap_or(node);
            UiDispatchResponse {
                ok: true,
                node: Some(updated),
                ..Default::default()
            }
        }

        UiDispatchRequest::FollowUp {
            board_id,
            node_id,
            message,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            runtime.snapshot_git_before_turn(&node).await;
            if let Err(e) = runtime.pool.follow_up(&node.node_id, &message).await {
                return UiDispatchResponse::err(e);
            }
            let updated = runtime
                .board
                .resolve_node(&resolved_board_id, &node.node_id)
                .unwrap_or(node);
            UiDispatchResponse {
                ok: true,
                node: Some(updated),
                ..Default::default()
            }
        }

        UiDispatchRequest::Abort { board_id, node_id } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let aborted = match runtime.pool.abort(&node.node_id).await {
                Ok(n) => n,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let updated = record_agy_intervention_if_needed(
                runtime,
                &resolved_board_id,
                &node.node_id,
                "aborted by user",
            )
            .await
            .unwrap_or(aborted);
            UiDispatchResponse {
                ok: true,
                node: Some(updated),
                ..Default::default()
            }
        }

        UiDispatchRequest::Bash {
            board_id,
            node_id,
            command,
            exclude_from_context,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            runtime.snapshot_git_before_turn(&node).await;
            if let Err(e) = runtime
                .pool
                .run_bash(&node.node_id, &command, exclude_from_context)
                .await
            {
                return UiDispatchResponse::err(e);
            }
            let updated = runtime
                .board
                .resolve_node(&resolved_board_id, &node.node_id)
                .unwrap_or(node);
            UiDispatchResponse {
                ok: true,
                node: Some(updated),
                ..Default::default()
            }
        }

        UiDispatchRequest::SetModel {
            board_id,
            node_id,
            model,
            thinking,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let resolved = runtime.catalog.resolve_model(Some(&model)).await;
            let canonical = resolved.model.unwrap_or(model);
            let updated = match runtime
                .pool
                .set_model(&node.node_id, &canonical, thinking)
                .await
            {
                Ok(n) => n,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let note = format!("model switched to {}", util::short_model_label(&canonical));
            let final_node = record_agy_intervention_if_needed(
                runtime,
                &resolved_board_id,
                &node.node_id,
                &note,
            )
            .await
            .unwrap_or(updated);
            UiDispatchResponse {
                ok: true,
                node: Some(final_node),
                ..Default::default()
            }
        }

        UiDispatchRequest::SetThinking {
            board_id,
            node_id,
            thinking,
        } => {
            let Some((_, node)) = resolve_ui_node(runtime, board_id.as_deref(), &node_id) else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            match runtime.pool.set_thinking(&node.node_id, thinking).await {
                Ok(updated) => UiDispatchResponse {
                    ok: true,
                    node: Some(updated),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::SetMode {
            board_id,
            node_id,
            mode,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let updated = match runtime.pool.set_mode(&node.node_id, mode).await {
                Ok(n) => n,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let note = format!("mode changed to {}", mode.as_str());
            let final_node = record_agy_intervention_if_needed(
                runtime,
                &resolved_board_id,
                &node.node_id,
                &note,
            )
            .await
            .unwrap_or(updated);
            UiDispatchResponse {
                ok: true,
                node: Some(final_node),
                ..Default::default()
            }
        }

        UiDispatchRequest::Rename {
            board_id,
            node_id,
            handle,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let renamed = match runtime
                .board
                .rename_node(&resolved_board_id, &node.node_id, &handle)
            {
                Ok(n) => n,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let _ = runtime.pool.rename(&node.node_id, &renamed.handle).await;
            runtime.pool.register_node(renamed.clone(), None).await;
            runtime.event_hub.publish(BoardEvent::NodeUpsert {
                board_id: resolved_board_id,
                node: renamed.clone(),
            });
            UiDispatchResponse {
                ok: true,
                node: Some(renamed),
                ..Default::default()
            }
        }

        UiDispatchRequest::NewSession { board_id, node_id } => {
            let Some((_, node)) = resolve_ui_node(runtime, board_id.as_deref(), &node_id) else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            match runtime.pool.new_session(&node.node_id).await {
                Ok(updated) => UiDispatchResponse {
                    ok: true,
                    node: Some(updated),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::Compact {
            board_id,
            node_id,
            instructions,
        } => {
            let Some((_, node)) = resolve_ui_node(runtime, board_id.as_deref(), &node_id) else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            match runtime
                .pool
                .compact(&node.node_id, instructions.as_deref())
                .await
            {
                Ok(_) => UiDispatchResponse::ok_message("Compaction started"),
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::MarkDocked {
            board_id,
            node_ids,
            docked,
        } => {
            let board = match runtime.resolve_or_create_ui_board(board_id.as_deref(), None) {
                Ok(b) => b,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let docked_flag = docked.unwrap_or(true);
            let updated_nodes = match runtime
                .board
                .mark_docked(&board.board_id, &node_ids, docked_flag)
            {
                Ok(list) => list,
                Err(e) => return UiDispatchResponse::err(e),
            };

            let now = util::now_ms();
            for node in &updated_nodes {
                runtime.pool.register_node(node.clone(), None).await;
                runtime.event_hub.publish(BoardEvent::NodeUpsert {
                    board_id: board.board_id.clone(),
                    node: node.clone(),
                });
                if docked_flag {
                    runtime.event_hub.publish(BoardEvent::BeamPulse {
                        pulse: BeamPulse {
                            id: util::uuid_v7(),
                            board_id: board.board_id.clone(),
                            from_node_id: node.node_id.clone(),
                            to_target: "agy".to_string(),
                            kind: "beam_agy".to_string(),
                            timestamp: now,
                        },
                    });
                }
            }

            UiDispatchResponse {
                ok: true,
                node: updated_nodes.into_iter().next(),
                ..Default::default()
            }
        }

        UiDispatchRequest::DeleteNode { board_id, node_id } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let _ = runtime.pool.kill_node(&node.node_id).await;
            match runtime.board.delete_node(&resolved_board_id, &node.node_id) {
                Ok(_) => {
                    runtime.event_hub.publish(BoardEvent::NodeRemoved {
                        board_id: resolved_board_id,
                        node_id: node.node_id,
                    });
                    runtime.publish_boards_updated(None, None);
                    UiDispatchResponse {
                        ok: true,
                        boards: Some(runtime.board.list_boards()),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::ClearSettled { board_id } => {
            let board = match runtime.resolve_or_create_ui_board(board_id.as_deref(), None) {
                Ok(b) => b,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let settled_ids: Vec<String> = board
                .nodes
                .iter()
                .filter(|n| n.status.is_settled())
                .map(|n| n.node_id.clone())
                .collect();
            for id in &settled_ids {
                let _ = runtime.pool.kill_node(id).await;
            }
            match runtime.board.clear_settled(&board.board_id) {
                Ok(removed) => {
                    let count = removed.len();
                    for n in &removed {
                        runtime.event_hub.publish(BoardEvent::NodeRemoved {
                            board_id: board.board_id.clone(),
                            node_id: n.node_id.clone(),
                        });
                    }
                    runtime.publish_boards_updated(None, None);
                    let latest_board = runtime.board.get_snapshot(&board.board_id);
                    UiDispatchResponse {
                        ok: true,
                        message: Some(format!(
                            "Cleared {count} settled {}",
                            if count == 1 { "node" } else { "nodes" }
                        )),
                        board: latest_board,
                        boards: Some(runtime.board.list_boards()),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::ListHistory {
            query,
            cwd_filter,
            limit,
        } => {
            let s_dir = runtime.sessions_dir.clone();
            let lim = limit.unwrap_or(50).clamp(1, 200);
            let attachments = runtime.board.list_live_session_attachments();
            match tokio::task::spawn_blocking(move || {
                let mut list =
                    archive::list_history(&s_dir, query.as_deref(), cwd_filter.as_deref(), lim);
                for meta in &mut list {
                    let meta_path = Path::new(&meta.file_path);
                    let meta_canon = std::fs::canonicalize(meta_path).ok();
                    let best = attachments
                        .iter()
                        .filter(|att| {
                            if !meta.session_id.is_empty() && att.session_id == meta.session_id {
                                return true;
                            }
                            if let Some(ref sf) = att.session_file {
                                let sf_path = Path::new(sf.trim());
                                if sf_path == meta_path || sf.trim() == meta.file_path.trim() {
                                    return true;
                                }
                                if meta_canon.is_some()
                                    && std::fs::canonicalize(sf_path).ok().as_deref()
                                        == meta_canon.as_deref()
                                {
                                    return true;
                                }
                            }
                            false
                        })
                        .max_by_key(|att| {
                            if att.status.is_active() {
                                3u8
                            } else if att.status == NodeStatus::Idle {
                                2u8
                            } else {
                                1u8
                            }
                        });
                    if let Some(att) = best {
                        meta.live_status = Some(att.status);
                        meta.live_activity_kind = Some(att.activity_kind.clone());
                        meta.board_id = Some(att.board_id.clone());
                        meta.board_title = Some(att.board_title.clone());
                        meta.node_id = Some(att.node_id.clone());
                    }
                }
                list
            })
            .await
            {
                Ok(history) => UiDispatchResponse {
                    ok: true,
                    history: Some(history),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(format!("History scan failed: {e}")),
            }
        }

        UiDispatchRequest::PreviewHistory {
            file_path,
            max_items,
        } => {
            let path = PathBuf::from(file_path);
            let max_it = max_items.unwrap_or(150).clamp(1, 500);
            match tokio::task::spawn_blocking(move || archive::load_session_timeline(&path, max_it))
                .await
            {
                Ok(Ok(preview)) => UiDispatchResponse {
                    ok: true,
                    preview: Some(preview),
                    ..Default::default()
                },
                Ok(Err(e)) => UiDispatchResponse::err(e),
                Err(e) => UiDispatchResponse::err(format!("Preview task failed: {e}")),
            }
        }

        UiDispatchRequest::PullHistory {
            board_id,
            workspace_cwd,
            file_path,
            mode,
            name,
        } => {
            let board = match runtime.resolve_or_create_ui_board(
                board_id.as_deref(),
                workspace_cwd.as_deref(),
            ) {
                Ok(b) => b,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let cwd = workspace_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&board.workspace_cwd);

            match runtime
                .pull_history_session(&board.board_id, cwd, &file_path, mode, name.as_deref())
                .await
            {
                Ok((node, detail)) => UiDispatchResponse {
                    ok: true,
                    node: Some(node),
                    detail: Some(detail),
                    board: runtime.board.get_snapshot(&board.board_id),
                    boards: Some(runtime.board.list_boards()),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::SwitchBoard { board_id } => {
            let Some(board) = runtime.board.get_snapshot(board_id.trim()) else {
                return UiDispatchResponse::err(format!("Board `{board_id}` not found"));
            };
            runtime.set_active_board_hint(&board.board_id);
            let _ = runtime.board.prune_empty_boards(Some(&board.board_id));
            UiDispatchResponse {
                ok: true,
                board: Some(board),
                boards: Some(runtime.board.list_boards()),
                event_cursor: Some(runtime.event_hub.current_cursor()),
                ..Default::default()
            }
        }

        UiDispatchRequest::CreateBoard {
            workspace_cwd,
            title,
        } => {
            let cwd = workspace_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    runtime
                        .get_active_board_hint()
                        .and_then(|id| runtime.board.get_snapshot(&id))
                        .map(|b| b.workspace_cwd)
                })
                .unwrap_or_else(|| runtime.fallback_workspace_cwd());
            match runtime.board.create_board(&cwd, title.as_deref()) {
                Ok(board) => {
                    runtime.set_active_board_hint(&board.board_id);
                    runtime.publish_boards_updated(None, None);
                    UiDispatchResponse {
                        ok: true,
                        message: Some(format!("Created board \"{}\"", board.title)),
                        board: Some(board),
                        boards: Some(runtime.board.list_boards()),
                        event_cursor: Some(runtime.event_hub.current_cursor()),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::RenameBoard { board_id, title } => {
            match runtime.board.rename_board(board_id.trim(), &title) {
                Ok(board) => {
                    runtime.event_hub.publish(BoardEvent::BoardSnapshot {
                        snapshot: board.clone(),
                    });
                    runtime.publish_boards_updated(None, None);
                    UiDispatchResponse {
                        ok: true,
                        message: Some(format!("Renamed board to \"{}\"", board.title)),
                        board: Some(board),
                        boards: Some(runtime.board.list_boards()),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::PruneEmptyBoards { keep_board_id } => {
            let keep = keep_board_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| runtime.get_active_board_hint());
            match runtime.board.prune_empty_boards(keep.as_deref()) {
                Ok(count) => {
                    if count > 0 {
                        runtime.publish_boards_updated(None, None);
                    }
                    let msg = if count == 0 {
                        "No empty boards to clear".to_string()
                    } else if count == 1 {
                        "Cleared 1 empty board".to_string()
                    } else {
                        format!("Cleared {count} empty boards")
                    };
                    UiDispatchResponse {
                        ok: true,
                        message: Some(msg),
                        boards: Some(runtime.board.list_boards()),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::DeleteBoard { board_id } => {
            let target_id = board_id.trim().to_string();
            let Some(existing) = runtime.board.get_snapshot(&target_id) else {
                return UiDispatchResponse::err(format!("Board `{target_id}` not found"));
            };
            for node in &existing.nodes {
                let _ = runtime.pool.kill_node(&node.node_id).await;
            }
            if let Err(e) = runtime.board.delete_board(&target_id) {
                return UiDispatchResponse::err(e);
            }
            runtime.publish_boards_updated(None, None);
            let remaining = runtime.board.list_boards();
            let next_board = if let Some(first) = remaining.first() {
                let snap = runtime.board.get_snapshot(&first.board_id);
                if let Some(ref nb) = snap {
                    runtime.set_active_board_hint(&nb.board_id);
                }
                snap
            } else {
                runtime.clear_active_board_hint();
                None
            };
            UiDispatchResponse {
                ok: true,
                message: Some(format!("Deleted board \"{}\"", existing.title)),
                board: next_board,
                boards: Some(remaining),
                event_cursor: Some(runtime.event_hub.current_cursor()),
                ..Default::default()
            }
        }

        UiDispatchRequest::LoadDetail { board_id, node_id } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            match runtime.pool.get_detail_stream(&node.node_id).await {
                Ok(detail) => UiDispatchResponse {
                    ok: true,
                    node: runtime.board.resolve_node(&resolved_board_id, &node.node_id),
                    detail: Some(detail),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::DeleteHistory { file_path } => {
            let s_dir = runtime.sessions_dir.clone();
            let target = PathBuf::from(file_path.trim());
            let canonical = std::fs::canonicalize(&target).ok();
            let del_target = target.clone();
            match tokio::task::spawn_blocking(move || archive::delete_session_file(&s_dir, &del_target))
                .await
            {
                Ok(Ok(())) => {
                    let linked = runtime
                        .board
                        .find_nodes_by_session_file(&target, canonical.as_deref());
                    let removed_count = linked.len();
                    for (bid, nid) in &linked {
                        let _ = runtime.pool.kill_node(nid).await;
                        if runtime.board.delete_node(bid, nid).is_ok() {
                            runtime.event_hub.publish(BoardEvent::NodeRemoved {
                                board_id: bid.clone(),
                                node_id: nid.clone(),
                            });
                        }
                    }

                    let active_id = runtime.get_active_board_hint();
                    let _ = runtime.board.prune_empty_boards(active_id.as_deref());
                    if removed_count > 0 {
                        runtime.publish_boards_updated(None, None);
                    }

                    let s_dir2 = runtime.sessions_dir.clone();
                    let history = tokio::task::spawn_blocking(move || {
                        archive::list_history(&s_dir2, None, None, 50)
                    })
                    .await
                    .ok();
                    let message = if removed_count > 0 {
                        "Deleted session and removed from board".to_string()
                    } else {
                        "Deleted archived session".to_string()
                    };
                    UiDispatchResponse {
                        ok: true,
                        message: Some(message),
                        board: active_id
                            .as_deref()
                            .and_then(|id| runtime.board.get_snapshot(id)),
                        boards: Some(runtime.board.list_boards()),
                        history,
                        ..Default::default()
                    }
                }
                Ok(Err(e)) => UiDispatchResponse::err(e),
                Err(e) => UiDispatchResponse::err(format!("Delete history task failed: {e}")),
            }
        }

        UiDispatchRequest::ForkNode {
            board_id,
            node_id,
            target_board_id,
            target_parent,
            entry_id,
            name,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let parsed_parent = parse_target_parent(target_parent.as_deref());
            match runtime
                .fork_existing_node(
                    &resolved_board_id,
                    &node.node_id,
                    target_board_id.as_deref(),
                    parsed_parent,
                    entry_id.as_deref(),
                    name.as_deref(),
                )
                .await
            {
                Ok((forked, detail, dest_board_id, dest_title)) => {
                    let message = if dest_board_id == resolved_board_id {
                        format!("Forked @{} into @{}", node.handle, forked.handle)
                    } else {
                        format!("Forked @{} to \"{}\"", node.handle, dest_title)
                    };
                    UiDispatchResponse {
                        ok: true,
                        message: Some(message),
                        node: Some(forked),
                        detail: Some(detail),
                        board: runtime.board.get_snapshot(&resolved_board_id),
                        boards: Some(runtime.board.list_boards()),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::GetTree { board_id, node_id } => {
            let Some((_, node)) = resolve_ui_node(runtime, board_id.as_deref(), &node_id) else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let Some(sf) = node.session_file.clone() else {
                return UiDispatchResponse::err(format!(
                    "@{} has no persisted .jsonl session tree yet",
                    node.handle
                ));
            };
            let path = PathBuf::from(sf);
            match tokio::task::spawn_blocking(move || archive::load_session_tree(&path)).await {
                Ok(Ok(tree)) => UiDispatchResponse {
                    ok: true,
                    tree: Some(tree),
                    ..Default::default()
                },
                Ok(Err(e)) => UiDispatchResponse::err(e),
                Err(e) => UiDispatchResponse::err(format!("Tree scan failed: {e}")),
            }
        }

        UiDispatchRequest::GetStats { board_id, node_id } => {
            let Some((_, node)) = resolve_ui_node(runtime, board_id.as_deref(), &node_id) else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let detail = runtime.pool.get_detail_stream(&node.node_id).await.ok();
            let live_stats = runtime.pool.query_live_stats(&node.node_id).await;

            let mut input_tokens = 0u64;
            let mut output_tokens = 0u64;
            let mut cache_read = 0u64;
            let mut cache_write = 0u64;
            let mut msg_count = 0usize;
            if let Some(ref d) = detail {
                msg_count = d.items.len();
                for it in &d.items {
                    if let Some(u) = it.usage {
                        input_tokens = input_tokens.saturating_add(u.input);
                        output_tokens = output_tokens.saturating_add(u.output);
                        cache_read = cache_read.saturating_add(u.cache_read);
                        cache_write = cache_write.saturating_add(u.cache_write);
                    }
                }
            }
            let mut token_total = node
                .token_total
                .max(input_tokens + output_tokens + cache_read + cache_write);
            let mut context_pct = node.context_pct;
            if let Some(ref raw) = live_stats {
                if let Some(t) = raw
                    .get("tokens")
                    .and_then(|v| v.get("total"))
                    .or_else(|| raw.get("totalTokens"))
                    .and_then(Value::as_u64)
                {
                    token_total = token_total.max(t);
                }
                if let Some(p) = raw
                    .get("contextUsagePercent")
                    .or_else(|| raw.get("contextPercent"))
                    .and_then(Value::as_f64)
                {
                    context_pct = Some(p as f32);
                }
            }

            let stats = SessionStatsInfo {
                node_id: node.node_id.clone(),
                handle: node.handle.clone(),
                session_id: node.session_id.clone(),
                session_file: node.session_file.clone(),
                model: node.model.clone(),
                thinking: node.thinking,
                cwd: node.cwd.clone(),
                token_total,
                input_tokens,
                output_tokens,
                cache_read,
                cache_write,
                context_pct,
                message_count: msg_count,
                worktree_branch: node.worktree.as_ref().map(|w| w.branch.clone()),
                worktree_path: node.worktree.as_ref().map(|w| w.path.clone()),
                diff_stat: node.diff_stat.clone(),
                touched_files: node.touched_files.clone(),
            };
            UiDispatchResponse {
                ok: true,
                stats: Some(stats),
                ..Default::default()
            }
        }

        UiDispatchRequest::GetDiff { board_id, node_id } => {
            let Some((_, node)) = resolve_ui_node(runtime, board_id.as_deref(), &node_id) else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let dir = PathBuf::from(&node.cwd);
            let base = node.worktree.as_ref().map(|w| w.base_commit.clone());
            match tokio::task::spawn_blocking(move || {
                worktree::capture_git_full_diff(&dir, base.as_deref())
            })
            .await
            {
                Ok(diff) => UiDispatchResponse {
                    ok: true,
                    node: Some(node),
                    diff: Some(diff),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(format!("Git diff task failed: {e}")),
            }
        }

        UiDispatchRequest::ClearQueue { board_id, node_id } => {
            let Some((_, node)) = resolve_ui_node(runtime, board_id.as_deref(), &node_id) else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            match runtime.pool.clear_queue(&node.node_id).await {
                Ok(updated) => UiDispatchResponse {
                    ok: true,
                    message: Some(format!("Cleared queued messages for @{}", updated.handle)),
                    node: Some(updated),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::ReloadCatalog { workspace_cwd } => {
            let refreshed = runtime.catalog.refresh().await;
            let snap = runtime.catalog.snapshot().await;
            let ws = workspace_cwd.unwrap_or_else(|| runtime.fallback_workspace_cwd());
            let pi_commands =
                tokio::task::spawn_blocking(move || catalog::discover_pi_commands(Some(&ws)))
                    .await
                    .unwrap_or_default();
            runtime.event_hub.publish(BoardEvent::CatalogUpdated {
                models: snap.models.clone(),
            });
            let msg = match refreshed {
                Ok(list) => format!(
                    "Reloaded {} models, {} scoped, {} local commands",
                    list.len(),
                    snap.scoped_models.len(),
                    pi_commands.len()
                ),
                Err(err) => format!(
                    "Reloaded settings & {} local commands (model probe: {err})",
                    pi_commands.len()
                ),
            };
            UiDispatchResponse {
                ok: true,
                message: Some(msg),
                models: Some(snap.models),
                scoped_models: Some(snap.scoped_models),
                pi_commands: Some(pi_commands),
                ..Default::default()
            }
        }

        UiDispatchRequest::SetScopedModels { models } => {
            match runtime.catalog.set_scoped_models(models).await {
                Ok((scoped, catalog_models)) => {
                    runtime.event_hub.publish(BoardEvent::CatalogUpdated {
                        models: catalog_models.clone(),
                    });
                    UiDispatchResponse {
                        ok: true,
                        message: Some(format!("Saved {} scoped model(s) to settings.json", scoped.len())),
                        models: Some(catalog_models),
                        scoped_models: Some(scoped),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::AuthListProviders => match runtime.auth.list_providers().await {
            Ok(providers) => UiDispatchResponse {
                ok: true,
                auth_providers: Some(providers),
                ..Default::default()
            },
            Err(e) => UiDispatchResponse::err(e),
        },

        UiDispatchRequest::AuthStartOauth { provider_id } => {
            match runtime
                .auth
                .start_oauth(
                    &provider_id,
                    Arc::clone(&runtime.event_hub),
                    runtime.catalog.clone(),
                )
                .await
            {
                Ok(state) => UiDispatchResponse {
                    ok: true,
                    auth_state: Some(state),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::AuthSubmitInput { session_id, value } => {
            match runtime.auth.submit_input(&session_id, &value).await {
                Ok(()) => UiDispatchResponse::ok(),
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::AuthCancel { session_id } => {
            match runtime.auth.cancel_oauth(&session_id).await {
                Ok(state) => {
                    runtime.event_hub.publish(BoardEvent::AuthState {
                        state: state.clone(),
                    });
                    UiDispatchResponse {
                        ok: true,
                        message: state.message.clone(),
                        auth_state: Some(state),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::AuthSaveApiKey {
            provider_id,
            api_key,
        } => match runtime.auth.save_api_key(&provider_id, &api_key).await {
            Ok(msg) => {
                runtime.spawn_catalog_refresh();
                UiDispatchResponse::ok_message(msg)
            }
            Err(e) => UiDispatchResponse::err(e),
        },

        UiDispatchRequest::AuthLogout { provider_id } => {
            match runtime.auth.logout(&provider_id).await {
                Ok(msg) => {
                    runtime.spawn_catalog_refresh();
                    UiDispatchResponse::ok_message(msg)
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::MoveNode {
            board_id,
            node_id,
            target_board_id,
            target_parent,
        } => {
            let Some((src_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node \"{node_id}\" not found"));
            };

            let (dest_id, dest_title) = if target_board_id.trim() == "__new__" {
                match runtime.board.create_board(&node.cwd, None) {
                    Ok(nb) => (nb.board_id, nb.title),
                    Err(e) => return UiDispatchResponse::err(e),
                }
            } else {
                let tid = target_board_id.trim().to_string();
                let Some(dest_snap) = runtime.board.get_snapshot(&tid) else {
                    return UiDispatchResponse::err(format!("Board \"{tid}\" not found"));
                };
                (dest_snap.board_id, dest_snap.title)
            };

            let parsed_parent = parse_target_parent(target_parent.as_deref());
            let moved = match runtime.board.move_node(
                &src_board_id,
                &node.node_id,
                &dest_id,
                parsed_parent,
            ) {
                Ok(n) => n,
                Err(e) => return UiDispatchResponse::err(e),
            };

            let is_same_board = src_board_id == dest_id;
            if !is_same_board {
                runtime.pool.rebind_node_board(&node.node_id, &dest_id).await;
                runtime.event_hub.publish(BoardEvent::NodeRemoved {
                    board_id: src_board_id.clone(),
                    node_id: node.node_id.clone(),
                });
            }
            runtime.event_hub.publish(BoardEvent::NodeUpsert {
                board_id: dest_id.clone(),
                node: moved.clone(),
            });
            runtime.publish_boards_updated(None, None);

            let msg = if is_same_board {
                let hub_name = match moved.parent {
                    ParentKind::Agy => "AGY",
                    _ => "Pi",
                };
                format!("Moved @{} under {hub_name}", moved.handle)
            } else {
                format!("Moved @{} to \"{}\"", moved.handle, dest_title)
            };

            UiDispatchResponse {
                ok: true,
                message: Some(msg),
                node: Some(moved),
                board: runtime.board.get_snapshot(&src_board_id),
                boards: Some(runtime.board.list_boards()),
                ..Default::default()
            }
        }

        UiDispatchRequest::FocusPanel {
            board_id,
            node_id,
            handle,
        } => {
            if !runtime.event_hub.has_live_panel_poller() {
                return UiDispatchResponse::ok_message("panel_closed");
            }
            let resolved_board = board_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    node_id
                        .as_deref()
                        .and_then(|nid| runtime.board.find_node_board(nid))
                        .map(|(bid, _)| bid)
                })
                .or_else(|| runtime.get_active_board_hint())
                .or_else(|| runtime.board.list_boards().first().map(|b| b.board_id.clone()));

            let Some(bid) = resolved_board else {
                return UiDispatchResponse::ok_message("panel_closed");
            };

            let resolved_node_id = node_id.clone().or_else(|| {
                handle
                    .as_deref()
                    .and_then(|h| runtime.board.resolve_node(&bid, h))
                    .map(|n| n.node_id)
            });

            runtime.event_hub.publish(BoardEvent::FocusNode {
                board_id: bid,
                node_id: resolved_node_id,
                handle,
            });
            UiDispatchResponse::ok_message("focused")
        }
    }
}

fn parse_target_parent(raw: Option<&str>) -> Option<ParentKind> {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("agy") | Some("antigravity") => Some(ParentKind::Agy),
        Some("direct") | Some("pi") => Some(ParentKind::Direct),
        _ => None,
    }
}

fn resolve_ui_node(
    runtime: &Arc<AppRuntime>,
    board_id: Option<&str>,
    target: &str,
) -> Option<(String, crate::domain::AgentNodeSummary)> {
    if let Some(bid) = board_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(node) = runtime.board.resolve_node(bid, target) {
            return Some((bid.to_string(), node));
        }
    }
    runtime.board.find_node_board(target)
}

async fn record_agy_intervention_if_needed(
    runtime: &Arc<AppRuntime>,
    board_id: &str,
    node_id: &str,
    note: &str,
) -> Option<crate::domain::AgentNodeSummary> {
    let current = runtime.board.resolve_node(board_id, node_id)?;
    if current.parent != ParentKind::Agy {
        return Some(current);
    }
    if current.interventions.iter().any(|existing| existing == note) {
        return Some(current);
    }
    let updated = runtime
        .board
        .update_node(board_id, node_id, |slot| {
            if !slot.interventions.iter().any(|existing| existing == note) {
                slot.interventions.push(note.to_string());
            }
        })
        .ok()?;
    runtime.pool.register_node(updated.clone(), None).await;
    runtime.event_hub.publish(BoardEvent::NodeUpsert {
        board_id: board_id.to_string(),
        node: updated.clone(),
    });
    Some(updated)
}
