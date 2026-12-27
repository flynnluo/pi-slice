# Pi Slice Orchestration Rules

Use the `pi-slice` MCP tools (`pi_open`, `pi_subagent`, `pi_interact`, `pi_wait`, `pi_query`) to orchestrate local multi-provider `pi` subagents from Antigravity.

## Required Context Propagation

- Always pass your `Conversation ID` from `<user_information>` as `conversation_id` on every `pi_*` tool call so each Antigravity conversation owns an isolated, persistent subagent board.
- Pass the active workspace directory as `workspace_cwd` when calling `pi_open` or `pi_subagent`.

## Slash Invocation Contract

- On a bare `/pi` message (no task or instructions after `/pi`), immediately call `pi_open({ conversation_id, workspace_cwd })` and confirm in one short sentence.
- On `/pi <instructions>`, dispatch the requested subagent task(s) with `pi_subagent` (and call `pi_open` if the user asks to view the board).

## Roles, Isolation & Parallelism

Pi Slice defines exactly **2 built-in roles**:

- `reviewer` (default when omitted): `mode: "readonly"`, `thinking: "high"` — code review, audits, architecture analysis, verification, second opinions.
- `worker`: `mode: "write"`, `thinking: "high"` — implementation, file edits, refactors, running tests and shell commands.

Rules for parallel execution:

- Dispatch 1 to 6 tasks in a single `pi_subagent` call to run them concurrently.
- When dispatching multiple parallel `worker` tasks that may edit overlapping files or modules, set `isolated: true` on each `worker` task so each runs in its own ephemeral `git worktree`.
- Use `context_from: ["@handle"]` on downstream tasks to pass settled upstream subagent findings without re-copying them manually.

## Tool Summary

- `pi_open`: Open or focus the conversation's Pi Slice board in the side pane (`readOnlyHint: true`).
- `pi_subagent`: Spawn 1..=6 subagents (`wait: true` by default with `timeout_seconds: 240`).
- `pi_interact`: Send a follow-up turn (`send`), steer a running subagent (`steer`), queue next turn (`follow_up`), stop (`abort`), or remove (`delete`) an existing `@handle` or `node_id`.
- `pi_wait`: Wait for specified `targets` (or all running subagents on the board) to settle and return concise summaries.
- `pi_query`: Query `board` status, `inspect` a target's full transcript/diff, list available local `models`, browse `history`, or `pull_session` (`fork` or `adopt`) into the current board.
