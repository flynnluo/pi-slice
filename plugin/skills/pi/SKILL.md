---
name: pi
description: >-
  Orchestrate local multi-provider pi (--mode rpc) subagents and the Pi Slice
  side-pane workbench in Antigravity. Use when the user invokes /pi or asks to
  delegate code reviews, second opinions, or parallel implementation work to
  specific models (gemini, gpt, deepseek, claude, qwen, kimi, grok).
---

# Pi Slice Subagent Orchestration (`v0.5.0-rc1`)

Pi Slice connects Antigravity to local `pi` (`@earendil-works/pi-coding-agent --mode rpc`) sessions through conversation-scoped boards and five model-facing MCP tools.

## Core Rules

1. **Always pass `conversation_id`**: Read `Conversation ID` from `<user_information>` and include it as `conversation_id` on every `pi_*` call so boards stay isolated per conversation.
2. **Bare `/pi`**: Call `pi_open({ conversation_id, workspace_cwd })` and reply with one concise sentence confirming the Pi Slice panel is open.
3. **2 Built-In Roles**:
   - `reviewer` (default): `mode: "readonly"`, `thinking: "high"` — read-only code review, analysis, and planning.
   - `worker`: `mode: "write"`, `thinking: "high"` — file edits, builds, and test execution.
4. **Parallel `worker` isolation**: Set `isolated: true` on parallel `worker` tasks that might touch overlapping files so each runs in a dedicated ephemeral `git worktree`.
5. **No polling loops**: `pi_subagent` defaults to `wait: true` (`timeout_seconds: 240`). When dispatching asynchronously (`wait: false`), await settlement with `pi_wait`.
6. **Conversation sync & diagnostics**: When asked to run `/pi sync` (or diagnose stale AGY titles/lists), run `pi-slice sync-conversations` (and optionally `pi-slice doctor --json`) from an Antigravity shell — never log or print `ANTIGRAVITY_LS_ADDRESS` or `ANTIGRAVITY_CSRF_TOKEN`.

## Model Tool Reference

### `pi_open`
Opens or focuses the conversation's Pi Slice board in the side pane.
- Args: `{ conversation_id?: string, workspace_cwd?: string, focus_handle?: string }`

### `pi_subagent`
Spawns 1 to 6 parallel subagents on the conversation board.
- Args:
  ```json
  {
    "conversation_id": "<Conversation ID>",
    "workspace_cwd": "/abs/path/to/workspace",
    "tasks": [
      {
        "task": "Review error handling in src/engine/",
        "role": "reviewer",
        "model": "google/gemini-2.5-pro",
        "thinking": "high",
        "mode": "readonly",
        "isolated": false,
        "name": "gemini",
        "context_from": ["@gpt"]
      }
    ],
    "wait": true,
    "timeout_seconds": 240
  }
  ```
- Nodes receive automatic model-family `@handle` names (`@gpt`, `@gemini`, `@deepseek`, `@claude`, `@qwen`, `@kimi`, `@grok`, `@llama`) unless `name` is specified.
- Only `task` is required per item. Unspecified `role` defaults to `"reviewer"` (`readonly`, `high`).

### `pi_interact`
Drives an existing subagent on the board (hibernated nodes wake transparently on `send`).
- Args: `{ conversation_id?: string, target: "@handle | node_id", action: "send" | "steer" | "follow_up" | "abort" | "delete", message?: string, wait?: boolean, timeout_seconds?: number }`

### `pi_wait`
Waits for specified targets (or all currently running subagents) to settle and returns concise English summaries.
- Args: `{ conversation_id?: string, targets?: string[], timeout_seconds?: number }`

### `pi_query`
Inspects board state, detailed transcripts, available models, or local `pi` `.jsonl` history.
- Args: `{ conversation_id?: string, query: "board" | "inspect" | "models" | "history" | "pull_session", target?: string, session_file?: string, pull_mode?: "fork" | "adopt", refresh?: boolean, max_items?: number }`
- Use `query: "inspect"` with `target` when you need raw tool outputs or diffs beyond the concise settled summary.
- Use `query: "pull_session"` with `session_file` and `pull_mode: "fork"` (clones `.jsonl` safely with a new session ID) or `"adopt"` (attaches existing `.jsonl`) to bring prior sessions into the active board.
