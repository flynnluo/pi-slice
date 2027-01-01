use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::board::{archive, normalize_workspace_cwd, worktree};
use crate::catalog;
use crate::domain::{
    BeamPulse, BoardEvent, HistoryPreview, HistorySessionMeta, NodeStatus, ParentKind,
    SessionStatsInfo, TimelineBlock, TimelineItem, TimelineRole, TurnTelemetry, UiBootstrapRequest,
    UiBootstrapResponse, UiDispatchRequest, UiDispatchResponse, UiEventsRequest, UiEventsResponse,
};
use crate::mcp::{AppRuntime, SpawnNodeSpec, ToolCallContext, ToolResult};
use crate::native;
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

    // Sync ALL bound boards on bootstrap so Global and Overview never show stale native state.
    let _ = runtime.sync_all_bound_boards().await;
    let _ = runtime.prune_empty_boards_preserving_native(Some(&board.board_id));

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

    let merged_board = runtime
        .get_ui_board_snapshot(&board.board_id)
        .unwrap_or(board);
    let mut boards = runtime.list_ui_boards();
    let agy_conversations = runtime.native.discover_agy_conversations(&boards).await;
    let titles_changed = runtime.backfill_bound_conversation_titles(&agy_conversations);
    let lifecycle_changed = runtime.reconcile_board_lifecycles();
    if titles_changed || lifecycle_changed {
        boards = runtime.list_ui_boards();
    }
    let merged_board = runtime
        .get_ui_board_snapshot(&merged_board.board_id)
        .filter(|b| !b.archived)
        .or_else(|| {
            boards
                .iter()
                .find(|b| !b.archived)
                .and_then(|b| runtime.get_ui_board_snapshot(&b.board_id))
        })
        .or_else(|| runtime.get_ui_board_snapshot(&merged_board.board_id))
        .unwrap_or(merged_board);
    if !merged_board.archived {
        runtime.set_active_board_hint(&merged_board.board_id);
    }

    let response = UiBootstrapResponse {
        board: merged_board,
        boards,
        models,
        scoped_models,
        pi_commands,
        default_model,
        default_thinking,
        event_cursor: runtime.event_hub.current_cursor(),
        focus_node_id: None,
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        agy_conversations,
        agy_sync_status: Some(runtime.native.last_sync_status()),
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

fn native_readonly_err() -> UiDispatchResponse {
    UiDispatchResponse::err("Native AGY subagents are read-only")
}

async fn handle_archive_native(
    runtime: &Arc<AppRuntime>,
    board_id: Option<&str>,
    node_id: &str,
) -> UiDispatchResponse {
    let resolved_bid = board_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| runtime.get_active_board_hint());
    let Some(bid) = resolved_bid else {
        return UiDispatchResponse::err("No active board found");
    };
    let conv_id = runtime
        .board
        .get_snapshot(&bid)
        .and_then(|b| b.bound_conversation_id);
    let Some(cid) = conv_id else {
        return UiDispatchResponse::err("Board is not bound to an AGY conversation");
    };
    if let Err(e) = runtime.native.archive_node(&cid, node_id) {
        return UiDispatchResponse::err(e);
    }
    let latest_board = runtime.get_ui_board_snapshot(&bid);
    if let Some(ref snap) = latest_board {
        runtime.event_hub.publish(BoardEvent::BoardSnapshot {
            snapshot: snap.clone(),
        });
    }
    runtime.publish_boards_updated(None, None);
    let agy_conversations = runtime.publish_agy_conversations_updated().await;
    UiDispatchResponse {
        ok: true,
        message: Some("Archived native subagent to History".to_string()),
        board: latest_board,
        boards: Some(runtime.list_ui_boards()),
        agy_conversations: Some(agy_conversations),
        ..Default::default()
    }
}

async fn execute_dispatch(runtime: &Arc<AppRuntime>, req: UiDispatchRequest) -> UiDispatchResponse {
    match &req {
        UiDispatchRequest::Send { node_id, .. }
        | UiDispatchRequest::Steer { node_id, .. }
        | UiDispatchRequest::FollowUp { node_id, .. }
        | UiDispatchRequest::Abort { node_id, .. }
        | UiDispatchRequest::Bash { node_id, .. }
        | UiDispatchRequest::SetModel { node_id, .. }
        | UiDispatchRequest::SetThinking { node_id, .. }
        | UiDispatchRequest::SetMode { node_id, .. }
        | UiDispatchRequest::Rename { node_id, .. }
        | UiDispatchRequest::NewSession { node_id, .. }
        | UiDispatchRequest::Compact { node_id, .. }
        | UiDispatchRequest::ForkNode { node_id, .. }
        | UiDispatchRequest::GetTree { node_id, .. }
        | UiDispatchRequest::GetStats { node_id, .. }
        | UiDispatchRequest::GetDiff { node_id, .. }
        | UiDispatchRequest::ClearQueue { node_id, .. }
        | UiDispatchRequest::MoveNode { node_id, .. }
            if native::is_native_node_id(node_id) =>
        {
            return native_readonly_err();
        }
        UiDispatchRequest::MarkDocked { node_ids, .. }
            if node_ids.iter().any(|id| native::is_native_node_id(id)) =>
        {
            return native_readonly_err();
        }
        _ => {}
    }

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
                    board: runtime.get_ui_board_snapshot(&board.board_id),
                    boards: Some(runtime.list_ui_boards()),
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
            let effective_msg = runtime
                .consume_handoff_context(&resolved_board_id, &node, &message)
                .await;
            if let Err(e) = runtime
                .pool
                .send_prompt(&node.node_id, &effective_msg, images)
                .await
            {
                return UiDispatchResponse::err(e);
            }
            let updated = if !message.trim().is_empty() {
                let brief = util::clean_markdown_snippet(message.trim(), 240);
                if !brief.is_empty() {
                    // Keep `@handle` as the stable title anchor so first-turn prompts
                    // don't masquerade as node names on cards or in History.
                    let res = runtime
                        .board
                        .update_node(&resolved_board_id, &node.node_id, |slot| {
                            slot.task_brief = brief.clone();
                            if slot.title.trim().is_empty() {
                                slot.title = format!("@{}", slot.handle);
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
            if native::is_native_node_id(&node_id) {
                return handle_archive_native(runtime, board_id.as_deref(), &node_id).await;
            }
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
                        boards: Some(runtime.list_ui_boards()),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::HideNative { board_id, node_id }
        | UiDispatchRequest::ArchiveNative { board_id, node_id } => {
            handle_archive_native(runtime, board_id.as_deref(), &node_id).await
        }

        UiDispatchRequest::RestoreNative {
            board_id,
            node_id,
            conversation_id,
        } => {
            let resolved_conv = conversation_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    board_id
                        .as_deref()
                        .and_then(|bid| runtime.board.get_snapshot(bid))
                        .and_then(|b| b.bound_conversation_id)
                })
                .or_else(|| {
                    runtime
                        .get_active_board_hint()
                        .and_then(|bid| runtime.board.get_snapshot(&bid))
                        .and_then(|b| b.bound_conversation_id)
                });
            let Some(cid) = resolved_conv else {
                return UiDispatchResponse::err("No bound AGY conversation found to restore from");
            };
            let target_bid = board_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| runtime.board.find_board_by_conversation(&cid).map(|b| b.board_id));

            let restored = runtime.native.restore_native(&cid, node_id.as_deref());
            let latest_board = target_bid
                .as_deref()
                .and_then(|bid| runtime.get_ui_board_snapshot(bid));
            if let Some(ref snap) = latest_board {
                runtime.event_hub.publish(BoardEvent::BoardSnapshot {
                    snapshot: snap.clone(),
                });
            }
            runtime.publish_boards_updated(None, None);
            let agy_conversations = runtime.publish_agy_conversations_updated().await;
            UiDispatchResponse {
                ok: true,
                message: Some(if restored == 0 {
                    "No archived native subagents".to_string()
                } else {
                    format!(
                        "Restored {restored} native {}",
                        if restored == 1 { "subagent" } else { "subagents" }
                    )
                }),
                board: latest_board,
                boards: Some(runtime.list_ui_boards()),
                agy_conversations: Some(agy_conversations),
                ..Default::default()
            }
        }

        UiDispatchRequest::ListAgyConversations => {
            let mut boards = runtime.list_ui_boards();
            let conversations = runtime.native.discover_agy_conversations(&boards).await;
            let sync_status = runtime.native.last_sync_status();
            if runtime.backfill_bound_conversation_titles(&conversations) {
                boards = runtime.list_ui_boards();
            }
            let active_board = runtime
                .get_active_board_hint()
                .and_then(|id| runtime.get_ui_board_snapshot(&id));
            UiDispatchResponse {
                ok: true,
                board: active_board,
                boards: Some(boards),
                agy_conversations: Some(conversations),
                agy_sync_status: Some(sync_status),
                ..Default::default()
            }
        }

        UiDispatchRequest::HideAgyConversation { conversation_id } => {
            let hidden = runtime.native.hide_bind_conversation(&conversation_id);
            let boards = runtime.list_ui_boards();
            let conversations = runtime.native.discover_agy_conversations(&boards).await;
            let sync_status = runtime.native.last_sync_status();
            runtime.event_hub.publish(BoardEvent::AgyConversationsUpdated {
                conversations: conversations.clone(),
                sync_status: Some(sync_status.clone()),
            });
            UiDispatchResponse {
                ok: true,
                message: hidden.then(|| "Hidden locally (will re-sync when LS is live)".to_string()),
                agy_conversations: Some(conversations),
                agy_sync_status: Some(sync_status),
                ..Default::default()
            }
        }

        UiDispatchRequest::RestoreAgyConversations { conversation_id } => {
            let restored = runtime
                .native
                .restore_bind_conversations(conversation_id.as_deref());
            let boards = runtime.list_ui_boards();
            let conversations = runtime.native.discover_agy_conversations(&boards).await;
            let sync_status = runtime.native.last_sync_status();
            runtime.event_hub.publish(BoardEvent::AgyConversationsUpdated {
                conversations: conversations.clone(),
                sync_status: Some(sync_status.clone()),
            });
            UiDispatchResponse {
                ok: true,
                message: Some(if restored == 0 {
                    "No hidden conversations".to_string()
                } else {
                    format!(
                        "Restored {restored} hidden {}",
                        if restored == 1 { "conversation" } else { "conversations" }
                    )
                }),
                agy_conversations: Some(conversations),
                agy_sync_status: Some(sync_status),
                ..Default::default()
            }
        }

        UiDispatchRequest::BindBoard {
            board_id,
            conversation_id,
            title,
            workspace_cwd,
        } => {
            let cid = conversation_id.trim().to_string();
            let bid = board_id.trim().to_string();
            // Lookup discovered conversation metadata if caller omitted title/workspace.
            let boards_before = runtime.list_ui_boards();
            let discovered = runtime
                .native
                .discover_agy_conversations(&boards_before)
                .await
                .into_iter()
                .find(|c| c.conversation_id == cid);
            let final_title = title
                .filter(|s| !s.trim().is_empty())
                .or_else(|| discovered.as_ref().map(|c| c.title.clone()));
            let final_ws = workspace_cwd
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    discovered
                        .as_ref()
                        .map(|c| c.workspace_cwd.clone())
                        .filter(|s| !s.trim().is_empty())
                });

            let (bound, previous_owner) = match runtime.board.bind_board(
                &bid,
                &cid,
                final_title.as_deref(),
                final_ws.as_deref(),
            ) {
                Ok(pair) => pair,
                Err(e) => return UiDispatchResponse::err(e),
            };

            runtime.native.clear_board_summary_cache(&cid);
            let sync_cid = cid.clone();
            let sync_bid = bound.board_id.clone();
            let sync_ws = bound.workspace_cwd.clone();
            let native_mgr = Arc::clone(&runtime.native);
            let _ = tokio::task::spawn_blocking(move || {
                native_mgr.sync_conversation(&sync_cid, &sync_bid, Some(&sync_ws))
            })
            .await;

            if let Some(ref prev) = previous_owner {
                if let Some(prev_snap) = runtime.get_ui_board_snapshot(&prev.board_id) {
                    runtime.event_hub.publish(BoardEvent::BoardSnapshot {
                        snapshot: prev_snap,
                    });
                }
            }
            let merged = runtime
                .get_ui_board_snapshot(&bound.board_id)
                .unwrap_or(bound);
            runtime.event_hub.publish(BoardEvent::BoardSnapshot {
                snapshot: merged.clone(),
            });
            runtime.publish_boards_updated(None, None);
            let agy_conversations = runtime.publish_agy_conversations_updated().await;

            let label = final_title.unwrap_or_else(|| cid.chars().take(8).collect());
            let message = match previous_owner {
                Some(prev) => format!("Moved `{label}` from \"{}\"", prev.title),
                None => format!("Bound to `{label}`"),
            };
            UiDispatchResponse {
                ok: true,
                message: Some(message),
                board: Some(merged),
                boards: Some(runtime.list_ui_boards()),
                agy_conversations: Some(agy_conversations),
                ..Default::default()
            }
        }

        UiDispatchRequest::UnbindBoard { board_id } => {
            let bid = board_id.trim().to_string();
            let old_conv = runtime
                .board
                .get_snapshot(&bid)
                .and_then(|b| b.bound_conversation_id);
            let unbound = match runtime.board.unbind_board(&bid) {
                Ok(b) => b,
                Err(e) => return UiDispatchResponse::err(e),
            };
            if let Some(ref cid) = old_conv {
                runtime.native.clear_board_summary_cache(cid);
            }
            let merged = runtime
                .get_ui_board_snapshot(&unbound.board_id)
                .unwrap_or(unbound);
            runtime.event_hub.publish(BoardEvent::BoardSnapshot {
                snapshot: merged.clone(),
            });
            runtime.publish_boards_updated(None, None);
            let agy_conversations = runtime.publish_agy_conversations_updated().await;
            UiDispatchResponse {
                ok: true,
                message: Some("Unbound from AGY conversation".to_string()),
                board: Some(merged),
                boards: Some(runtime.list_ui_boards()),
                agy_conversations: Some(agy_conversations),
                ..Default::default()
            }
        }

        UiDispatchRequest::SyncBoards => {
            let deltas = runtime.sync_all_bound_boards().await;
            for d in deltas {
                for (bid, node) in d.upserts {
                    runtime.event_hub.publish(BoardEvent::NodeUpsert { board_id: bid, node });
                }
                for (bid, node_id, item, revision) in d.detail_changed {
                    runtime.event_hub.publish(BoardEvent::ItemUpsert {
                        board_id: bid,
                        node_id,
                        item,
                        revision,
                    });
                }
            }
            let mut boards = runtime.list_ui_boards();
            let agy_conversations = runtime.native.discover_agy_conversations(&boards).await;
            let sync_status = runtime.native.last_sync_status();
            let titles_changed = runtime.backfill_bound_conversation_titles(&agy_conversations);
            let lifecycle_changed = runtime.reconcile_board_lifecycles();
            if titles_changed || lifecycle_changed {
                boards = runtime.list_ui_boards();
            }
            let active_board = runtime
                .get_active_board_hint()
                .and_then(|id| runtime.get_ui_board_snapshot(&id));
            runtime.event_hub.publish(BoardEvent::BoardsUpdated {
                boards: boards.clone(),
                active_board_id: None,
                active_board_title: None,
            });
            runtime.event_hub.publish(BoardEvent::AgyConversationsUpdated {
                conversations: agy_conversations.clone(),
                sync_status: Some(sync_status.clone()),
            });
            UiDispatchResponse {
                ok: true,
                board: active_board,
                boards: Some(boards),
                agy_conversations: Some(agy_conversations),
                agy_sync_status: Some(sync_status),
                ..Default::default()
            }
        }

        UiDispatchRequest::ForkNativeToPi {
            board_id,
            conversation_id,
            node_id,
            target_board_id,
            model,
            name,
        } => {
            let resolved_conv = conversation_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    board_id
                        .as_deref()
                        .and_then(|bid| runtime.board.get_snapshot(bid))
                        .and_then(|b| b.bound_conversation_id)
                })
                .or_else(|| {
                    runtime
                        .get_active_board_hint()
                        .and_then(|bid| runtime.board.get_snapshot(&bid))
                        .and_then(|b| b.bound_conversation_id)
                });
            let Some(cid) = resolved_conv else {
                return UiDispatchResponse::err("No AGY conversation associated with this native subagent");
            };
            let dest_bid = target_board_id.or(board_id);
            match runtime
                .fork_native_to_pi(&cid, &node_id, dest_bid.as_deref(), model.as_deref(), name.as_deref())
                .await
            {
                Ok((node, detail, final_bid)) => UiDispatchResponse {
                    ok: true,
                    message: Some(format!("Forked to @{} (ready for follow-up)", node.handle)),
                    node: Some(node),
                    detail: Some(detail),
                    board: runtime.get_ui_board_snapshot(&final_bid),
                    boards: Some(runtime.list_ui_boards()),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::Fanout {
            board_id,
            workspace_cwd,
            prompt,
            models,
            role,
            mode,
            thinking,
            isolated,
        } => {
            let trimmed_prompt = prompt.trim().to_string();
            if trimmed_prompt.is_empty() {
                return UiDispatchResponse::err("Fanout requires a non-empty prompt");
            }
            let clean_models: Vec<String> = models
                .into_iter()
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty())
                .take(6)
                .collect();
            if clean_models.is_empty() {
                return UiDispatchResponse::err("Select at least 1 model for /fanout");
            }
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
            let mut prepared_list = Vec::with_capacity(clean_models.len());
            for m in clean_models {
                let prepared = match runtime
                    .prepare_node(SpawnNodeSpec {
                        board_id: board.board_id.clone(),
                        workspace_cwd: cwd.clone(),
                        parent: ParentKind::Direct,
                        depth: 0,
                        role: Some(role.unwrap_or(crate::domain::AgentRole::Reviewer)),
                        mode,
                        model: Some(m),
                        thinking,
                        isolated: isolated.unwrap_or(false),
                        name: None,
                        task_brief: trimmed_prompt.clone(),
                        initial_prompt: Some(trimmed_prompt.clone()),
                        images: Vec::new(),
                        context_from: Vec::new(),
                    })
                    .await
                {
                    Ok(p) => p,
                    Err(e) => return UiDispatchResponse::err(e),
                };
                prepared_list.push(prepared);
            }
            let mut join_set = tokio::task::JoinSet::new();
            for prepared in prepared_list {
                let rt = Arc::clone(runtime);
                join_set.spawn(async move { rt.launch_prepared_node(prepared).await });
            }
            let mut spawned = Vec::new();
            let mut errs = Vec::new();
            while let Some(res) = join_set.join_next().await {
                match res {
                    Ok(Ok(node)) => spawned.push(node),
                    Ok(Err(e)) => errs.push(e),
                    Err(e) => errs.push(format!("{e}")),
                }
            }
            if spawned.is_empty() {
                return UiDispatchResponse::err(format!("Fanout failed: {}", errs.join("; ")));
            }
            runtime.publish_boards_updated(None, None);
            let msg = format!(
                "Fanned out to {} {}",
                spawned.len(),
                if spawned.len() == 1 { "model" } else { "models" }
            );
            UiDispatchResponse {
                ok: true,
                message: Some(msg),
                node: spawned.first().cloned(),
                nodes: Some(spawned),
                board: runtime.get_ui_board_snapshot(&board.board_id),
                boards: Some(runtime.list_ui_boards()),
                ..Default::default()
            }
        }

        UiDispatchRequest::RetryWithModel {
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
            let last_prompt = runtime
                .pool
                .get_detail_stream(&node.node_id)
                .await
                .ok()
                .and_then(|s| {
                    s.items
                        .iter()
                        .rev()
                        .find(|it| it.role == TimelineRole::User)
                        .and_then(|it| {
                            it.blocks.iter().find_map(|b| match b {
                                TimelineBlock::Text { text } if !text.trim().is_empty() => {
                                    Some(text.clone())
                                }
                                _ => None,
                            })
                        })
                })
                .unwrap_or_else(|| node.task_brief.clone());
            if last_prompt.trim().is_empty() {
                return UiDispatchResponse::err("No previous prompt found to retry");
            }
            if let Err(e) = runtime
                .pool
                .set_model(&node.node_id, &canonical, thinking)
                .await
            {
                return UiDispatchResponse::err(e);
            }
            runtime.snapshot_git_before_turn(&node).await;
            if let Err(e) = runtime
                .pool
                .send_prompt(&node.node_id, &last_prompt, Vec::new())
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
                message: Some(format!("Retrying with {}", util::short_model_label(&canonical))),
                node: Some(updated),
                ..Default::default()
            }
        }

        UiDispatchRequest::ApplyWorktree {
            board_id,
            node_id,
            mode,
            cleanup,
        } => {
            let Some((resolved_board_id, node)) =
                resolve_ui_node(runtime, board_id.as_deref(), &node_id)
            else {
                return UiDispatchResponse::err(format!("Node `{node_id}` not found"));
            };
            let Some(wt) = node.worktree.clone() else {
                return UiDispatchResponse::err("Node does not use an isolated git worktree");
            };
            let repo_cwd = runtime
                .board
                .get_snapshot(&resolved_board_id)
                .map(|b| PathBuf::from(b.workspace_cwd))
                .unwrap_or_else(|| PathBuf::from(&node.cwd));
            let mode_norm = mode.trim().to_ascii_lowercase();
            let commit_msg = format!("pi-slice(@{}): {}", node.handle, util::truncate_chars(&node.title, 60));
            let wt_for_op = wt.clone();
            let repo_for_op = repo_cwd.clone();
            let outcome = tokio::task::spawn_blocking(move || match mode_norm.as_str() {
                "commit_merge" | "merge" => {
                    worktree::commit_and_merge_worktree(&repo_for_op, &wt_for_op, &commit_msg)
                }
                _ => worktree::apply_worktree_to_repo(&repo_for_op, &wt_for_op),
            })
            .await
            .map_err(|e| format!("Worktree op failed: {e}"));

            let msg = match outcome {
                Ok(Ok(m)) => m,
                Ok(Err(e)) | Err(e) => return UiDispatchResponse::err(e),
            };

            let mut updated_node = node.clone();
            if cleanup.unwrap_or(false) {
                let wt_rm = wt.clone();
                let repo_rm = repo_cwd.clone();
                let _ = tokio::task::spawn_blocking(move || worktree::remove_worktree(&repo_rm, &wt_rm)).await;
                if let Ok(u) = runtime
                    .board
                    .update_node(&resolved_board_id, &node.node_id, |slot| {
                        if let Some(ref mut w) = slot.worktree {
                            w.merged_or_cleaned = true;
                        }
                    })
                {
                    updated_node = u;
                    runtime.event_hub.publish(BoardEvent::NodeUpsert {
                        board_id: resolved_board_id.clone(),
                        node: updated_node.clone(),
                    });
                }
            }
            UiDispatchResponse {
                ok: true,
                message: Some(msg),
                node: Some(updated_node),
                board: runtime.get_ui_board_snapshot(&resolved_board_id),
                ..Default::default()
            }
        }

        UiDispatchRequest::ListOrphanWorktrees => {
            let data_dir = runtime.board.data_dir().to_path_buf();
            let active = runtime.active_worktree_paths();
            let orphans = tokio::task::spawn_blocking(move || {
                worktree::list_orphan_worktrees(&data_dir, &active)
            })
            .await
            .unwrap_or_default();
            UiDispatchResponse {
                ok: true,
                orphan_worktrees: Some(orphans),
                ..Default::default()
            }
        }

        UiDispatchRequest::PruneOrphanWorktrees { paths } => {
            let data_dir = runtime.board.data_dir().to_path_buf();
            let active = runtime.active_worktree_paths();
            match tokio::task::spawn_blocking(move || {
                worktree::prune_orphan_worktrees(&data_dir, &active, &paths)
            })
            .await
            {
                Ok(Ok(count)) => {
                    let msg = if count == 0 {
                        "No orphan worktrees to clean".to_string()
                    } else {
                        format!(
                            "Cleaned {count} orphan {}",
                            if count == 1 { "worktree" } else { "worktrees" }
                        )
                    };
                    UiDispatchResponse {
                        ok: true,
                        message: Some(msg),
                        orphan_worktrees: Some(Vec::new()),
                        ..Default::default()
                    }
                }
                Ok(Err(e)) => UiDispatchResponse::err(e),
                Err(e) => UiDispatchResponse::err(format!("Prune task failed: {e}")),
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
            let hidden_native = board
                .bound_conversation_id
                .as_deref()
                .map(|cid| runtime.native.archive_settled(cid))
                .unwrap_or(0);
            match runtime.board.clear_settled(&board.board_id) {
                Ok(removed) => {
                    let count = removed.len();
                    for n in &removed {
                        runtime.event_hub.publish(BoardEvent::NodeRemoved {
                            board_id: board.board_id.clone(),
                            node_id: n.node_id.clone(),
                        });
                    }
                    let latest_board = runtime.get_ui_board_snapshot(&board.board_id);
                    if hidden_native > 0 {
                        if let Some(ref snap) = latest_board {
                            runtime.event_hub.publish(BoardEvent::BoardSnapshot {
                                snapshot: snap.clone(),
                            });
                        }
                    }
                    runtime.publish_boards_updated(None, None);
                    let msg = match (count, hidden_native) {
                        (c, 0) => format!(
                            "Cleared {c} settled {}",
                            if c == 1 { "node" } else { "nodes" }
                        ),
                        (0, h) => format!(
                            "Hid {h} settled native {}",
                            if h == 1 { "subagent" } else { "subagents" }
                        ),
                        (c, h) => format!("Cleared {c} settled and hid {h} native"),
                    };
                    UiDispatchResponse {
                        ok: true,
                        message: Some(msg),
                        board: latest_board,
                        boards: Some(runtime.list_ui_boards()),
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
            let lim = limit.unwrap_or(50).clamp(1, 200);
            match build_merged_history(
                runtime,
                query.as_deref(),
                cwd_filter.as_deref(),
                lim,
            )
            .await
            {
                Ok(history) => UiDispatchResponse {
                    ok: true,
                    history: Some(history),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::PreviewHistory {
            file_path,
            max_items,
        } => {
            if let Some((cid, nid)) = parse_native_history_uri(&file_path) {
                let c_sync = cid.clone();
                let n_mgr = Arc::clone(&runtime.native);
                let _ = tokio::task::spawn_blocking(move || {
                    n_mgr.sync_conversation(&c_sync, &c_sync, None)
                })
                .await;
                let boards = runtime.list_ui_boards();
                let meta_opt = runtime
                    .native
                    .list_native_history(&boards, None)
                    .into_iter()
                    .find(|m| m.conversation_id.as_deref() == Some(cid.as_str()) && m.node_id.as_deref() == Some(nid.as_str()));
                return match runtime.native.load_detail_by_conv(Some(&cid), &cid, &nid) {
                    Ok((_, detail)) => {
                        let meta = meta_opt.unwrap_or_else(|| HistorySessionMeta {
                            session_id: nid.clone(),
                            file_path: file_path.clone(),
                            title: nid.clone(),
                            cwd: String::new(),
                            model: None,
                            brand: crate::domain::ProviderBrand::Other,
                            message_count: detail.items.len(),
                            preview: String::new(),
                            created_at: 0,
                            updated_at: 0,
                            file_size: 0,
                            live_status: None,
                            live_activity_kind: None,
                            terminal_status: None,
                            last_error: None,
                            board_only: Some(true),
                            board_id: None,
                            board_title: None,
                            node_id: Some(nid),
                            engine: Some(crate::domain::NodeEngine::AgyNative),
                            archived: None,
                            subagent_type: None,
                            conversation_id: Some(cid),
                            conversation_title: None,
                            conversation_state: None,
                            history_hidden: None,
                        });
                        UiDispatchResponse {
                            ok: true,
                            preview: Some(HistoryPreview {
                                meta,
                                items: detail.items,
                                truncated: false,
                            }),
                            ..Default::default()
                        }
                    }
                    Err(e) => UiDispatchResponse::err(e),
                };
            }
            if let Some((bid, nid)) = parse_board_history_uri(&file_path) {
                match preview_board_history_node(runtime, &bid, &nid).await {
                    Ok(preview) => {
                        return UiDispatchResponse {
                            ok: true,
                            preview: Some(preview),
                            ..Default::default()
                        };
                    }
                    Err(e) => return UiDispatchResponse::err(e),
                }
            }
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

            if let Some((cid, nid)) = parse_native_history_uri(&file_path) {
                return match runtime
                    .fork_native_to_pi(&cid, &nid, Some(&board.board_id), None, name.as_deref())
                    .await
                {
                    Ok((node, detail, final_bid)) => UiDispatchResponse {
                        ok: true,
                        message: Some(format!("Forked native subagent to @{}", node.handle)),
                        node: Some(node),
                        detail: Some(detail),
                        board: runtime.get_ui_board_snapshot(&final_bid),
                        boards: Some(runtime.list_ui_boards()),
                        ..Default::default()
                    },
                    Err(e) => UiDispatchResponse::err(e),
                };
            }
            if let Some((src_bid, src_nid)) = parse_board_history_uri(&file_path) {
                let Some(src_node) = runtime.board.resolve_node(&src_bid, &src_nid) else {
                    return UiDispatchResponse::err(format!("Board session `{src_nid}` not found"));
                };
                if let Some(ref sf) = src_node.session_file {
                    if Path::new(sf.trim()).is_file() {
                        return match runtime
                            .fork_existing_node(
                                &src_bid,
                                &src_node.node_id,
                                Some(&board.board_id),
                                None,
                                None,
                                name.as_deref(),
                            )
                            .await
                        {
                            Ok((node, detail, _, _)) => UiDispatchResponse {
                                ok: true,
                                node: Some(node),
                                detail: Some(detail),
                                board: runtime.get_ui_board_snapshot(&board.board_id),
                                boards: Some(runtime.list_ui_boards()),
                                ..Default::default()
                            },
                            Err(e) => UiDispatchResponse::err(e),
                        };
                    }
                }
                let prompt = src_node.task_brief.trim().to_string();
                let spawn_prompt = (!prompt.is_empty()).then_some(prompt.clone());
                return match runtime
                    .spawn_node(SpawnNodeSpec {
                        board_id: board.board_id.clone(),
                        workspace_cwd: cwd.to_string(),
                        parent: ParentKind::Direct,
                        depth: 0,
                        role: src_node.role,
                        mode: Some(src_node.mode),
                        model: src_node.model.clone(),
                        thinking: src_node.thinking,
                        isolated: false,
                        name,
                        task_brief: prompt,
                        initial_prompt: spawn_prompt,
                        images: Vec::new(),
                        context_from: Vec::new(),
                    })
                    .await
                {
                    Ok(node) => {
                        let detail = runtime.pool.get_detail_stream(&node.node_id).await.ok();
                        UiDispatchResponse {
                            ok: true,
                            node: Some(node),
                            detail,
                            board: runtime.get_ui_board_snapshot(&board.board_id),
                            boards: Some(runtime.list_ui_boards()),
                            ..Default::default()
                        }
                    }
                    Err(e) => UiDispatchResponse::err(e),
                };
            }

            match runtime
                .pull_history_session(&board.board_id, cwd, &file_path, mode, name.as_deref())
                .await
            {
                Ok((node, detail)) => UiDispatchResponse {
                    ok: true,
                    node: Some(node),
                    detail: Some(detail),
                    board: runtime.get_ui_board_snapshot(&board.board_id),
                    boards: Some(runtime.list_ui_boards()),
                    ..Default::default()
                },
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::SwitchBoard { board_id } => {
            let bid = board_id.trim();
            let Some(board_raw) = runtime.board.get_snapshot(bid) else {
                return UiDispatchResponse::err(format!("Board `{board_id}` not found"));
            };
            if let Some(ref conv_id) = board_raw.bound_conversation_id {
                let cid = conv_id.clone();
                let b_sync = board_raw.board_id.clone();
                let cwd_sync = board_raw.workspace_cwd.clone();
                let native_mgr = Arc::clone(&runtime.native);
                let _ = tokio::task::spawn_blocking(move || {
                    native_mgr.sync_conversation(&cid, &b_sync, Some(&cwd_sync))
                })
                .await;
            }
            let board = runtime
                .get_ui_board_snapshot(&board_raw.board_id)
                .unwrap_or(board_raw);
            runtime.set_active_board_hint(&board.board_id);
            UiDispatchResponse {
                ok: true,
                board: Some(board),
                boards: Some(runtime.list_ui_boards()),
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
                        boards: Some(runtime.list_ui_boards()),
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
                    if let Some(ref cid) = board.bound_conversation_id {
                        runtime.native.update_hint_alias(cid, &board.title);
                    }
                    let merged = runtime
                        .get_ui_board_snapshot(&board.board_id)
                        .unwrap_or(board);
                    runtime.event_hub.publish(BoardEvent::BoardSnapshot {
                        snapshot: merged.clone(),
                    });
                    runtime.publish_boards_updated(None, None);
                    let agy_conversations = runtime.publish_agy_conversations_updated().await;
                    UiDispatchResponse {
                        ok: true,
                        message: Some(format!("Renamed board to \"{}\"", merged.title)),
                        board: Some(merged),
                        boards: Some(runtime.list_ui_boards()),
                        agy_conversations: Some(agy_conversations),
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
            match runtime.prune_empty_boards_preserving_native(keep.as_deref()) {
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
                        boards: Some(runtime.list_ui_boards()),
                        ..Default::default()
                    }
                }
                Err(e) => UiDispatchResponse::err(e),
            }
        }

        UiDispatchRequest::ArchiveBoard { board_id } => {
            let target_id = board_id.trim().to_string();
            let archived = match runtime
                .board
                .archive_board(&target_id, crate::domain::BoardArchiveReason::Manual)
            {
                Ok(b) => b,
                Err(e) => return UiDispatchResponse::err(e),
            };
            let was_active =
                runtime.get_active_board_hint().as_deref() == Some(target_id.as_str());
            runtime.publish_boards_updated(None, None);
            let remaining = runtime.list_ui_boards();
            let next_board = if was_active {
                let first_active = remaining
                    .iter()
                    .find(|b| !b.archived)
                    .and_then(|b| runtime.get_ui_board_snapshot(&b.board_id));
                if let Some(ref nb) = first_active {
                    runtime.set_active_board_hint(&nb.board_id);
                } else {
                    runtime.clear_active_board_hint();
                }
                first_active
            } else {
                runtime
                    .get_active_board_hint()
                    .and_then(|id| runtime.get_ui_board_snapshot(&id))
            };
            UiDispatchResponse {
                ok: true,
                message: Some(format!("Archived board \"{}\"", archived.title)),
                board: next_board,
                boards: Some(remaining),
                event_cursor: Some(runtime.event_hub.current_cursor()),
                ..Default::default()
            }
        }

        UiDispatchRequest::RestoreBoard { board_id, unbind } => {
            let target_id = board_id.trim().to_string();
            let Some(existing) = runtime.board.get_snapshot(&target_id) else {
                return UiDispatchResponse::err(format!("Board `{target_id}` not found"));
            };
            let old_conv = existing.bound_conversation_id.clone();
            let auto_unbind = unbind
                || (existing.archive_reason
                    != Some(crate::domain::BoardArchiveReason::Manual)
                    && old_conv
                        .as_deref()
                        .is_some_and(|cid| {
                            matches!(
                                runtime.native.conversation_state(cid),
                                crate::domain::BoundConversationState::Archived
                                    | crate::domain::BoundConversationState::Deleted
                            )
                        }));
            let restored = match runtime.board.restore_board(&target_id, auto_unbind) {
                Ok(b) => b,
                Err(e) => return UiDispatchResponse::err(e),
            };
            if auto_unbind {
                if let Some(ref cid) = old_conv {
                    runtime.native.clear_board_summary_cache(cid);
                }
            }
            let merged = runtime
                .get_ui_board_snapshot(&restored.board_id)
                .unwrap_or(restored);
            runtime.set_active_board_hint(&merged.board_id);
            runtime.event_hub.publish(BoardEvent::BoardSnapshot {
                snapshot: merged.clone(),
            });
            runtime.publish_boards_updated(None, None);
            let agy_conversations = runtime.publish_agy_conversations_updated().await;
            let msg = if auto_unbind {
                format!("Restored \"{}\" as standalone board", merged.title)
            } else {
                format!("Restored board \"{}\"", merged.title)
            };
            UiDispatchResponse {
                ok: true,
                message: Some(msg),
                board: Some(merged),
                boards: Some(runtime.list_ui_boards()),
                event_cursor: Some(runtime.event_hub.current_cursor()),
                agy_conversations: Some(agy_conversations),
                ..Default::default()
            }
        }

        UiDispatchRequest::DeleteBoard { board_id } => {
            let target_id = board_id.trim().to_string();
            let Some(existing) = runtime.board.get_snapshot(&target_id) else {
                return UiDispatchResponse::err(format!("Board `{target_id}` not found"));
            };
            let was_active =
                runtime.get_active_board_hint().as_deref() == Some(target_id.as_str());
            for node in &existing.nodes {
                let _ = runtime.pool.kill_node(&node.node_id).await;
            }
            if let Some(ref cid) = existing.bound_conversation_id {
                runtime.native.clear_board_summary_cache(cid);
            }
            if let Err(e) = runtime.board.delete_board(&target_id) {
                return UiDispatchResponse::err(e);
            }
            runtime.publish_boards_updated(None, None);
            let agy_conversations = runtime.publish_agy_conversations_updated().await;
            let remaining = runtime.list_ui_boards();
            let current_active = if !was_active {
                runtime
                    .get_active_board_hint()
                    .and_then(|id| runtime.get_ui_board_snapshot(&id))
            } else {
                None
            };
            let next_board = if let Some(active) = current_active {
                Some(active)
            } else if let Some(first) = remaining
                .iter()
                .find(|b| !b.archived)
                .or_else(|| remaining.first())
            {
                let snap = runtime.get_ui_board_snapshot(&first.board_id);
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
                agy_conversations: Some(agy_conversations),
                ..Default::default()
            }
        }

        UiDispatchRequest::LoadDetail { board_id, node_id } => {
            if native::is_native_node_id(&node_id) {
                let resolved_bid = board_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| runtime.get_active_board_hint());
                let resolved_conv = resolved_bid
                    .as_deref()
                    .and_then(|bid| runtime.board.get_snapshot(bid))
                    .and_then(|b| b.bound_conversation_id);
                if let Some(ref cid) = resolved_conv {
                    let c_sync = cid.clone();
                    let b_sync = resolved_bid.clone().unwrap_or_else(|| cid.clone());
                    let native_mgr = Arc::clone(&runtime.native);
                    let _ = tokio::task::spawn_blocking(move || {
                        native_mgr.sync_conversation(&c_sync, &b_sync, None)
                    })
                    .await;
                }
                let target_bid = resolved_bid.as_deref().unwrap_or("");
                return match runtime
                    .native
                    .load_detail_by_conv(resolved_conv.as_deref(), target_bid, &node_id)
                {
                    Ok((node, detail)) => UiDispatchResponse {
                        ok: true,
                        node: Some(node),
                        detail: Some(detail),
                        ..Default::default()
                    },
                    Err(e) => UiDispatchResponse::err(e),
                };
            }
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
            if let Some((bid, nid)) = parse_board_history_uri(&file_path) {
                let _ = runtime.pool.kill_node(&nid).await;
                if let Err(e) = runtime.board.delete_node(&bid, &nid) {
                    return UiDispatchResponse::err(e);
                }
                runtime.event_hub.publish(BoardEvent::NodeRemoved {
                    board_id: bid,
                    node_id: nid,
                });
                let active_id = runtime.get_active_board_hint();
                let _ = runtime.prune_empty_boards_preserving_native(active_id.as_deref());
                runtime.publish_boards_updated(None, None);
                let history = build_merged_history(runtime, None, None, 50).await.ok();
                return UiDispatchResponse {
                    ok: true,
                    message: Some("Deleted session from board".to_string()),
                    board: active_id
                        .as_deref()
                        .and_then(|id| runtime.get_ui_board_snapshot(id)),
                    boards: Some(runtime.list_ui_boards()),
                    history,
                    ..Default::default()
                };
            }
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
                    let _ = runtime.prune_empty_boards_preserving_native(active_id.as_deref());
                    if removed_count > 0 {
                        runtime.publish_boards_updated(None, None);
                    }

                    let history = build_merged_history(runtime, None, None, 50).await.ok();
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
                            .and_then(|id| runtime.get_ui_board_snapshot(id)),
                        boards: Some(runtime.list_ui_boards()),
                        history,
                        ..Default::default()
                    }
                }
                Ok(Err(e)) => UiDispatchResponse::err(e),
                Err(e) => UiDispatchResponse::err(format!("Delete history task failed: {e}")),
            }
        }

        UiDispatchRequest::ClearNativeHistory {
            conversation_ids,
            conversation_id,
            node_id,
        } => {
            let ui_boards = runtime.list_ui_boards();
            let count = runtime.native.clear_native_history(
                &conversation_ids,
                conversation_id.as_deref(),
                node_id.as_deref(),
                &ui_boards,
            );
            let history = build_merged_history(runtime, None, None, 50).await.ok();
            let message = if count == 0 {
                "Nothing to clear".to_string()
            } else if node_id.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                "Removed subagent from history".to_string()
            } else if count == 1 {
                "Cleared 1 group from history".to_string()
            } else {
                format!("Cleared {count} groups from history")
            };
            UiDispatchResponse {
                ok: true,
                message: Some(message),
                history,
                ..Default::default()
            }
        }

        UiDispatchRequest::RestoreNativeHistory {
            conversation_ids,
            conversation_id,
            node_id,
        } => {
            let count = runtime.native.restore_native_history(
                &conversation_ids,
                conversation_id.as_deref(),
                node_id.as_deref(),
            );
            let history = build_merged_history(runtime, None, None, 50).await.ok();
            let message = if count == 0 {
                "Nothing to restore".to_string()
            } else if count == 1 {
                "Restored to history".to_string()
            } else {
                format!("Restored {count} groups to history")
            };
            UiDispatchResponse {
                ok: true,
                message: Some(message),
                history,
                ..Default::default()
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
                        board: runtime.get_ui_board_snapshot(&resolved_board_id),
                        boards: Some(runtime.list_ui_boards()),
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
            let mut turns = Vec::new();
            if let Some(ref d) = detail {
                msg_count = d.items.len();
                let mut turn_idx = 0usize;
                for it in &d.items {
                    if let Some(u) = it.usage {
                        turn_idx += 1;
                        input_tokens = input_tokens.saturating_add(u.input);
                        output_tokens = output_tokens.saturating_add(u.output);
                        cache_read = cache_read.saturating_add(u.cache_read);
                        cache_write = cache_write.saturating_add(u.cache_write);
                        turns.push(TurnTelemetry {
                            turn_index: turn_idx,
                            model: it.model.clone().or_else(|| node.model.clone()),
                            input_tokens: u.input,
                            output_tokens: u.output,
                            cache_read: u.cache_read,
                            cache_write: u.cache_write,
                            total_tokens: u.total,
                            timestamp: it.created_at,
                        });
                    }
                }
            }
            let prompt_tokens = input_tokens.saturating_add(cache_read).saturating_add(cache_write);
            let cache_hit_rate = if prompt_tokens > 0 {
                Some(((cache_read as f64 / prompt_tokens as f64) * 100.0) as f32)
            } else {
                None
            };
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
                cache_hit_rate,
                turns,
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
            let agy_conversations = runtime.publish_agy_conversations_updated().await;
            let sync_status = runtime.native.last_sync_status();
            let msg = match refreshed {
                Ok(list) => format!(
                    "Reloaded {} models, {} scoped, {} commands, {} AGY chats",
                    list.len(),
                    snap.scoped_models.len(),
                    pi_commands.len(),
                    agy_conversations.len()
                ),
                Err(err) => format!(
                    "Reloaded settings & {} commands (model probe: {err})",
                    pi_commands.len()
                ),
            };
            UiDispatchResponse {
                ok: true,
                message: Some(msg),
                models: Some(snap.models),
                scoped_models: Some(snap.scoped_models),
                pi_commands: Some(pi_commands),
                agy_conversations: Some(agy_conversations),
                agy_sync_status: Some(sync_status),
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
                board: runtime.get_ui_board_snapshot(&src_board_id),
                boards: Some(runtime.list_ui_boards()),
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

const BOARD_HISTORY_PREFIX: &str = "board://";
const NATIVE_HISTORY_PREFIX: &str = "native://";

fn parse_board_history_uri(raw: &str) -> Option<(String, String)> {
    let rest = raw.trim().strip_prefix(BOARD_HISTORY_PREFIX)?;
    let (board_id, node_id) = rest.split_once('/')?;
    if board_id.is_empty() || node_id.is_empty() {
        return None;
    }
    Some((board_id.to_string(), node_id.to_string()))
}

fn parse_native_history_uri(raw: &str) -> Option<(String, String)> {
    let rest = raw.trim().strip_prefix(NATIVE_HISTORY_PREFIX)?;
    let (conv_id, node_id) = rest.split_once('/')?;
    if conv_id.is_empty() || node_id.is_empty() {
        return None;
    }
    Some((conv_id.to_string(), node_id.to_string()))
}

fn node_status_keyword(status: NodeStatus) -> &'static str {
    match status {
        NodeStatus::Spawning => "spawning",
        NodeStatus::Running => "running",
        NodeStatus::Compacting => "compacting",
        NodeStatus::Idle => "idle",
        NodeStatus::Hibernated => "hibernated",
        NodeStatus::Aborted => "aborted",
        NodeStatus::Error => "error",
    }
}

fn synthesize_board_history_meta(
    board_id: String,
    board_title: String,
    node: &crate::domain::AgentNodeSummary,
) -> HistorySessionMeta {
    // Prefer `@handle` as the stable anchor on `ON BOARD` History rows so user prompts
    // never replace the agent's identity.
    let title_raw = if !node.handle.trim().is_empty() {
        format!("@{}", node.handle.trim())
    } else if !node.title.trim().is_empty() {
        node.title.trim().to_string()
    } else if !node.task_brief.trim().is_empty() {
        util::truncate_chars(&util::clean_markdown_snippet(&node.task_brief, 80), 80)
    } else {
        "session".to_string()
    };
    let preview = if node.status == NodeStatus::Error {
        node.last_error
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| util::truncate_chars(s.trim(), 180))
            .or_else(|| {
                node.conclusion_preview
                    .as_deref()
                    .map(|s| util::clean_markdown_snippet(s, 180))
            })
            .unwrap_or_else(|| util::clean_markdown_snippet(&node.task_brief, 180))
    } else if let Some(ref c) = node.conclusion_preview {
        util::clean_markdown_snippet(c, 180)
    } else {
        util::clean_markdown_snippet(&node.task_brief, 180)
    };
    let terminal_status =
        matches!(node.status, NodeStatus::Error | NodeStatus::Aborted).then_some(node.status);
    let has_brief = !node.task_brief.trim().is_empty();
    let has_reply = node
        .conclusion_preview
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || node.last_error.as_deref().is_some_and(|s| !s.trim().is_empty());
    let message_count = match (has_brief, has_reply) {
        (true, true) => 2,
        (true, false) | (false, true) => 1,
        (false, false) => 0,
    };

    HistorySessionMeta {
        session_id: node.session_id.clone(),
        file_path: format!("{BOARD_HISTORY_PREFIX}{board_id}/{}", node.node_id),
        title: title_raw,
        cwd: node.cwd.clone(),
        model: node.model.clone(),
        brand: node.brand,
        message_count,
        preview,
        created_at: node.created_at,
        updated_at: node.updated_at,
        file_size: 0,
        live_status: Some(node.status),
        live_activity_kind: Some(node.activity.kind.clone()),
        terminal_status,
        last_error: node.last_error.clone(),
        board_only: Some(true),
        board_id: Some(board_id),
        board_title: Some(board_title),
        node_id: Some(node.node_id.clone()),
        engine: Some(crate::domain::NodeEngine::Pi),
        archived: Some(false),
        subagent_type: None,
        conversation_id: None,
        conversation_title: None,
        conversation_state: None,
        history_hidden: None,
    }
}

async fn build_merged_history(
    runtime: &Arc<AppRuntime>,
    query: Option<&str>,
    cwd_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<HistorySessionMeta>, String> {
    let s_dir = runtime.sessions_dir.clone();
    let q_owned = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());
    let cwd_owned = cwd_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let board_nodes = runtime.board.list_all_board_nodes_for_history();
    let ui_boards = runtime.list_ui_boards();
    let native_mgr = Arc::clone(&runtime.native);
    let q_native = query.map(ToString::to_string);
    let native_items = tokio::task::spawn_blocking(move || {
        native_mgr.list_native_history(&ui_boards, q_native.as_deref())
    })
    .await
    .unwrap_or_default();

    let scan_query = q_owned.clone();
    let scan_cwd = cwd_owned.clone();
    tokio::task::spawn_blocking(move || {
        // When a query is active, scan unfiltered first so status keywords ("error"/"aborted")
        // and board-enriched fields match disk sessions too.
        let scan_limit = if scan_query.is_some() { 200 } else { limit };
        let mut disk_list = archive::list_history(&s_dir, None, scan_cwd.as_deref(), scan_limit);
        let mut matched_node_ids = std::collections::HashSet::new();

        for meta in &mut disk_list {
            let meta_path = Path::new(&meta.file_path);
            let meta_canon = std::fs::canonicalize(meta_path).ok();
            let best = board_nodes
                .iter()
                .filter(|(_, _, node)| {
                    if !meta.session_id.is_empty() && node.session_id == meta.session_id {
                        return true;
                    }
                    if let Some(ref sf) = node.session_file {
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
                .max_by_key(|(_, _, node)| {
                    if node.status.is_active() {
                        3u8
                    } else if node.status == NodeStatus::Idle {
                        2u8
                    } else {
                        1u8
                    }
                });

            if let Some((bid, btitle, node)) = best {
                matched_node_ids.insert(node.node_id.clone());
                meta.live_status = Some(node.status);
                meta.live_activity_kind = Some(node.activity.kind.clone());
                meta.board_id = Some(bid.clone());
                meta.board_title = Some(btitle.clone());
                meta.node_id = Some(node.node_id.clone());
                if meta.last_error.is_none() && node.last_error.is_some() {
                    meta.last_error = node.last_error.clone();
                }
                if meta.terminal_status.is_none()
                    && matches!(node.status, NodeStatus::Error | NodeStatus::Aborted)
                {
                    meta.terminal_status = Some(node.status);
                }
            }
        }

        let norm_cwd_filter = scan_cwd.as_deref().map(normalize_workspace_cwd);
        let mut merged: Vec<HistorySessionMeta> = disk_list
            .into_iter()
            .filter(|meta| {
                let Some(ref q) = scan_query else {
                    return true;
                };
                let status_match = meta
                    .live_status
                    .or(meta.terminal_status)
                    .map(node_status_keyword)
                    .is_some_and(|kw| kw.contains(q.as_str()));
                status_match
                    || meta.title.to_ascii_lowercase().contains(q)
                    || meta.preview.to_ascii_lowercase().contains(q)
                    || meta.cwd.to_ascii_lowercase().contains(q)
                    || meta.session_id.to_ascii_lowercase().contains(q)
                    || meta.file_path.to_ascii_lowercase().contains(q)
                    || meta
                        .last_error
                        .as_deref()
                        .is_some_and(|e| e.to_ascii_lowercase().contains(q))
                    || meta
                        .model
                        .as_deref()
                        .is_some_and(|m| m.to_ascii_lowercase().contains(q))
            })
            .collect();

        for (bid, btitle, node) in board_nodes {
            if matched_node_ids.contains(&node.node_id) {
                continue;
            }
            if let Some(ref filter_cwd) = norm_cwd_filter {
                let node_cwd = normalize_workspace_cwd(&node.cwd);
                let ok_cwd = node_cwd == *filter_cwd
                    || node_cwd
                        .strip_prefix(filter_cwd.as_str())
                        .is_some_and(|rest| rest.starts_with('/'));
                if !ok_cwd {
                    continue;
                }
            }
            if let Some(ref q) = scan_query {
                let status_kw = node_status_keyword(node.status);
                let hit = status_kw.contains(q.as_str())
                    || node.handle.to_ascii_lowercase().contains(q)
                    || node.title.to_ascii_lowercase().contains(q)
                    || node.task_brief.to_ascii_lowercase().contains(q)
                    || node.cwd.to_ascii_lowercase().contains(q)
                    || node.session_id.to_ascii_lowercase().contains(q)
                    || node
                        .last_error
                        .as_deref()
                        .is_some_and(|e| e.to_ascii_lowercase().contains(q))
                    || node
                        .conclusion_preview
                        .as_deref()
                        .is_some_and(|c| c.to_ascii_lowercase().contains(q))
                    || node
                        .model
                        .as_deref()
                        .is_some_and(|m| m.to_ascii_lowercase().contains(q));
                if !hit {
                    continue;
                }
            }
            merged.push(synthesize_board_history_meta(bid, btitle, &node));
        }

        merged.extend(native_items);

        merged.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.file_path.cmp(&b.file_path))
        });
        if limit > 0 && merged.len() > limit {
            merged.truncate(limit);
        }
        merged
    })
    .await
    .map_err(|e| format!("History scan failed: {e}"))
}

async fn preview_board_history_node(
    runtime: &Arc<AppRuntime>,
    board_id: &str,
    node_id: &str,
) -> Result<HistoryPreview, String> {
    let node = runtime
        .board
        .resolve_node(board_id, node_id)
        .ok_or_else(|| format!("Board session `{node_id}` not found"))?;
    let board_title = runtime
        .board
        .get_snapshot(board_id)
        .map(|b| b.title)
        .unwrap_or_else(|| board_id.to_string());
    let mut meta = synthesize_board_history_meta(board_id.to_string(), board_title, &node);

    let mut items = runtime
        .pool
        .get_detail_stream(&node.node_id)
        .await
        .map(|d| d.items)
        .unwrap_or_default();

    if items.is_empty() {
        if !node.task_brief.trim().is_empty() {
            items.push(TimelineItem {
                id: format!("brief-{}", node.node_id),
                role: TimelineRole::User,
                blocks: vec![TimelineBlock::Text {
                    text: node.task_brief.clone(),
                }],
                created_at: node.created_at,
                updated_at: node.created_at,
                streaming: false,
                model: None,
                error_message: None,
                usage: None,
            });
        }
        if node.status == NodeStatus::Error {
            let err_text = node
                .last_error
                .clone()
                .unwrap_or_else(|| "Subagent exited with an error.".to_string());
            items.push(TimelineItem {
                id: format!("err-{}", node.node_id),
                role: TimelineRole::Assistant,
                blocks: Vec::new(),
                created_at: node.finished_at.unwrap_or(node.updated_at),
                updated_at: node.updated_at,
                streaming: false,
                model: node.model.clone(),
                error_message: Some(err_text),
                usage: None,
            });
        } else if let Some(ref c) = node.conclusion_preview {
            items.push(TimelineItem {
                id: format!("conc-{}", node.node_id),
                role: TimelineRole::Assistant,
                blocks: vec![TimelineBlock::Text { text: c.clone() }],
                created_at: node.finished_at.unwrap_or(node.updated_at),
                updated_at: node.updated_at,
                streaming: false,
                model: node.model.clone(),
                error_message: None,
                usage: None,
            });
        } else if node.status == NodeStatus::Aborted {
            items.push(TimelineItem {
                id: format!("abort-{}", node.node_id),
                role: TimelineRole::System,
                blocks: vec![TimelineBlock::SystemNotice {
                    level: "warning".to_string(),
                    text: "Aborted before completion.".to_string(),
                }],
                created_at: node.finished_at.unwrap_or(node.updated_at),
                updated_at: node.updated_at,
                streaming: false,
                model: None,
                error_message: None,
                usage: None,
            });
        }
    }

    meta.message_count = items.len();
    Ok(HistoryPreview {
        meta,
        items,
        truncated: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AgentNodeSummary, ExecMode, LiveActivity, ProviderBrand};

    #[tokio::test]
    async fn merged_history_surfaces_previews_and_deletes_board_only_sessions() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-ui-hist-{}", util::uuid_v7()));
        let data_dir = tmp.join("data");
        let sessions_dir = tmp.join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();

        let runtime = AppRuntime::start_with_dirs(data_dir, sessions_dir)
            .await
            .unwrap();
        let board = runtime.board.create_board("/tmp/proj", Some("Proj")).unwrap();
        let now = util::now_ms();
        let err_node = AgentNodeSummary {
            node_id: "node-err-1".into(),
            board_id: board.board_id.clone(),
            handle: "neon-diff".into(),
            handle_locked: true,
            title: "Audit diff".into(),
            task_brief: "Audit uncommitted diff".into(),
            parent: ParentKind::Agy,
            depth: 0,
            role: None,
            mode: ExecMode::Readonly,
            brand: ProviderBrand::Gemini,
            model: Some("google-ai-ultra/gemini-4-neon".into()),
            thinking: None,
            cwd: "/tmp/proj".into(),
            worktree: None,
            session_id: "sess-missing-jsonl".into(),
            session_file: Some("/tmp/nonexistent/sess-missing-jsonl.jsonl".into()),
            status: NodeStatus::Error,
            docked_to_agy: false,
            activity: LiveActivity {
                kind: "error".into(),
                summary: "429 quota".into(),
                updated_at: now,
            },
            conclusion_preview: None,
            touched_files: Vec::new(),
            diff_stat: None,
            interventions: Vec::new(),
            context_from: Vec::new(),
            started_at: Some(now - 500),
            finished_at: Some(now),
            created_at: now - 500,
            updated_at: now,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: Some("429 quota exceeded".into()),
            engine: crate::domain::NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        };
        runtime
            .board
            .add_node(&board.board_id, err_node)
            .unwrap();

        let list = build_merged_history(&runtime, Some("error"), Some("/tmp/proj"), 20)
            .await
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].board_only, Some(true));
        assert_eq!(list[0].terminal_status, Some(NodeStatus::Error));
        assert_eq!(list[0].last_error.as_deref(), Some("429 quota exceeded"));
        assert!(list[0].file_path.starts_with("board://"));

        let (bid, nid) = parse_board_history_uri(&list[0].file_path).unwrap();
        let preview = preview_board_history_node(&runtime, &bid, &nid)
            .await
            .unwrap();
        assert_eq!(preview.items.len(), 2);
        assert_eq!(preview.items[1].error_message.as_deref(), Some("429 quota exceeded"));

        let del_resp = execute_dispatch(
            &runtime,
            UiDispatchRequest::DeleteHistory {
                file_path: list[0].file_path.clone(),
            },
        )
        .await;
        assert!(del_resp.ok);
        assert_eq!(del_resp.history.unwrap_or_default().len(), 0);
        assert!(runtime.board.resolve_node(&bid, &nid).is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn delete_non_active_board_preserves_active_board() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-del-board-{}", util::uuid_v7()));
        let data_dir = tmp.join("data");
        let sessions_dir = tmp.join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let runtime = AppRuntime::start_with_dirs(data_dir, sessions_dir)
            .await
            .unwrap();

        let active = runtime.board.create_board("/tmp/proj", Some("Active")).unwrap();
        let other = runtime.board.create_board("/tmp/proj", Some("Other")).unwrap();
        runtime.set_active_board_hint(&active.board_id);

        let resp = execute_dispatch(
            &runtime,
            UiDispatchRequest::DeleteBoard {
                board_id: other.board_id.clone(),
            },
        )
        .await;
        assert!(resp.ok);
        assert_eq!(
            runtime.get_active_board_hint().as_deref(),
            Some(active.board_id.as_str())
        );
        assert_eq!(
            resp.board.as_ref().map(|b| b.board_id.as_str()),
            Some(active.board_id.as_str())
        );
        assert_eq!(resp.boards.unwrap_or_default().len(), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn bind_unbind_fork_native_to_pi_and_handoff_consume_work() {
        let tmp = std::env::temp_dir().join(format!("pi-slice-bind-fork-{}", util::uuid_v7()));
        let data_dir = tmp.join("data");
        let sessions_dir = tmp.join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let runtime = AppRuntime::start_with_dirs(data_dir.clone(), sessions_dir)
            .await
            .unwrap();

        let conv_id = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
        let pre = serde_json::json!({
            "hookEventName": "PreToolUse",
            "conversationId": conv_id,
            "cwd": "/tmp/paper1",
            "stepIdx": 1,
            "toolCall": {
                "id": "ncall-1",
                "name": "invoke_subagent",
                "args": { "TypeName": "research", "Role": "Stage Verifier", "Prompt": "Audit stage 4" }
            }
        })
        .to_string();
        crate::hook::process_hook_payload_with_data_dir(&pre, Some(&data_dir));

        let board = runtime.board.create_board("/tmp/other", Some("Paper Board")).unwrap();
        let bind_resp = execute_dispatch(
            &runtime,
            UiDispatchRequest::BindBoard {
                board_id: board.board_id.clone(),
                conversation_id: conv_id.to_string(),
                title: Some("paper1 v0.4".to_string()),
                workspace_cwd: Some("/tmp/paper1".to_string()),
            },
        )
        .await;
        assert!(bind_resp.ok);
        let bound_board = bind_resp.board.unwrap();
        assert_eq!(bound_board.bound_conversation_id.as_deref(), Some(conv_id));
        assert_eq!(bound_board.workspace_cwd, "/tmp/paper1");
        assert_eq!(bound_board.nodes.len(), 1);
        assert_eq!(bound_board.nodes[0].node_id, "agy-native:ncall-1");

        // Fork native to idle Pi node with staged handoff context.
        let fork_resp = execute_dispatch(
            &runtime,
            UiDispatchRequest::ForkNativeToPi {
                board_id: Some(board.board_id.clone()),
                conversation_id: Some(conv_id.to_string()),
                node_id: "agy-native:ncall-1".to_string(),
                target_board_id: None,
                model: None,
                name: None,
            },
        )
        .await;
        assert!(fork_resp.ok);
        let pi_node = fork_resp.node.unwrap();
        assert_eq!(pi_node.status, NodeStatus::Idle);
        assert!(pi_node.handoff_context.is_some());

        // Consuming handoff prepends context once and clears it from storage.
        let first_prompt = runtime
            .consume_handoff_context(&board.board_id, &pi_node, "Follow up question")
            .await;
        assert!(first_prompt.contains("Stage Verifier"));
        assert!(first_prompt.contains("Follow up question"));
        let cleared = runtime.board.resolve_node(&board.board_id, &pi_node.node_id).unwrap();
        assert!(cleared.handoff_context.is_none());

        // Unbind removes native projection from the board immediately.
        let unbind_resp = execute_dispatch(
            &runtime,
            UiDispatchRequest::UnbindBoard {
                board_id: board.board_id.clone(),
            },
        )
        .await;
        assert!(unbind_resp.ok);
        let after = unbind_resp.board.unwrap();
        assert!(after.bound_conversation_id.is_none());
        assert!(after.nodes.iter().all(|n| !crate::native::is_native_node_id(&n.node_id)));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn synthesize_board_history_meta_anchors_handle_and_counts_empty_node_zero() {
        let mut node = crate::domain::AgentNodeSummary {
            node_id: "n-empty".to_string(),
            board_id: "b-1".to_string(),
            handle: "gemini".to_string(),
            handle_locked: false,
            title: "haha".to_string(),
            task_brief: String::new(),
            parent: ParentKind::Direct,
            depth: 0,
            role: None,
            mode: crate::domain::ExecMode::Write,
            brand: crate::domain::ProviderBrand::Gemini,
            model: Some("google-ai-ultra/gemini-helium".to_string()),
            thinking: Some(crate::domain::ThinkingEffort::High),
            cwd: "/Users/hfluo/MCP".to_string(),
            worktree: None,
            session_id: "s-1".to_string(),
            session_file: None,
            status: NodeStatus::Idle,
            docked_to_agy: false,
            activity: crate::domain::LiveActivity::settled("Ready", 10),
            conclusion_preview: None,
            touched_files: vec![],
            diff_stat: None,
            interventions: vec![],
            context_from: vec![],
            started_at: None,
            finished_at: None,
            created_at: 10,
            updated_at: 10,
            token_total: 0,
            context_pct: None,
            decode_tps: None,
            last_error: None,
            engine: crate::domain::NodeEngine::Pi,
            native_meta: None,
            handoff_context: None,
        };
        let empty_meta = synthesize_board_history_meta("b-1".to_string(), "MCP".to_string(), &node);
        assert_eq!(empty_meta.title, "@gemini");
        assert_eq!(empty_meta.message_count, 0);

        node.task_brief = "review auth".to_string();
        let brief_only = synthesize_board_history_meta("b-1".to_string(), "MCP".to_string(), &node);
        assert_eq!(brief_only.message_count, 1);

        node.conclusion_preview = Some("Looks solid".to_string());
        let with_reply = synthesize_board_history_meta("b-1".to_string(), "MCP".to_string(), &node);
        assert_eq!(with_reply.message_count, 2);
    }
}
