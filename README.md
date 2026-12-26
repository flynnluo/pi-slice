<div align="center">

<h3>pi-slice</h3>

<p>Standalone Antigravity multi-provider subagent workbench and native <code>pi</code> (<code>--mode rpc</code>) side-pane CLI.</p>

<p>
  <a href="https://github.com/flynnluo/pi-slice/tags"><img alt="Release v0.1.0" src="https://img.shields.io/badge/release-v0.1.0-0f172a?style=flat-square" /></a>
  <a href="LICENSE"><img alt="License MITNC-1.1" src="https://img.shields.io/badge/license-MITNC--1.1-dc2626?style=flat-square" /></a>
  <img alt="Rust 2021" src="https://img.shields.io/badge/rust-edition%202021-334155?style=flat-square" />
</p>

</div>

---

### Highlights

- **Conversation-scoped boards** — Isolated persistent boards per Antigravity `conversation_id` with automatic `pending` board claiming, real-time global `BoardsUpdated` sync with smart auto-follow, an async `tokio` LRU warm subprocess pool, transparent idle hibernation with `--session <jsonl>` wake-up, and cross-board move (drag-to-dock, card/detail menu, or `/move`).
- **Two built-in roles &amp; isolation** — `reviewer` (`readonly`, `high`) and `worker` (`write`, `high`), with optional `isolated: true` ephemeral `git worktree` sandboxes and scoped single-line diff summaries for parallel overlapping edits.
- **Native MCP App workbench** — Side-pane / global workbench (`ui://pi-slice/app.html`) and transparent Task-style inline steps card (`ui://pi-slice/inline.html`) featuring a left-to-right fan-out relationship topology (compact hub badges, 48px two-line micro-cards, 4-slot physical stacked deck, organic multi-mode SVG beams), 5-color semantic LEDs, live-activity cards, editorial `DetailView`, LCS `<DiffView />`, and History cascade delete with `Fork` &amp; `Adopt`.
- **Pure CLI slash composer** — Built-in `/model`, instant-save `/scoped-models`, `/tree`, `/session`, `/diff`, `/fork`, `/export`, `/reload`, and `/move`, plus discovery of local `pi` skills and prompt templates.
- **Peer relay &amp; zero-spam handoff** — Route A `context_from` upstream relay and Route B parent-child IPC socket (`max_peer_hops = 4`), concise settled English summaries on AGY-invoked calls, and manual Beam-to-AGY collapsed pill docking (`updateModelContext`).

### Quick Start

```bash
git clone git@github.com:flynnluo/pi-slice.git && cd pi-slice
npm install && make check && make install
```

> **Prerequisites:** Rust (edition 2021), Node.js (required to build the embedded UI bundles since `dist/` is gitignored), and local `pi` (`@earendil-works/pi-coding-agent`). Reload `pi-slice_app` in Antigravity's **MCP Servers** panel after installing or upgrading.

### Reference

<details>
<summary><b>MCP tools (5 model-visible + 3 app-only)</b></summary>

| Tool | Purpose |
| :--- | :--- |
| `pi_open` | Open or focus the conversation's Pi Slice board in the side pane |
| `pi_subagent` | Spawn 1–6 parallel subagents (`reviewer` / `worker`, optional `model`, `thinking`, `isolated`, `context_from`) |
| `pi_interact` | Drive an existing node (`send`, `steer`, `follow_up`, `abort`, `delete`); wakes hibernated nodes transparently |
| `pi_wait` | Await settlement of specified targets or all active nodes and return concise summaries |
| `pi_query` | Inspect `board`, `inspect` raw transcripts/diffs, list `models`, browse `history`, or `pull_session` (`fork` / `adopt`) |

App-only MCP tools (`ui_bootstrap`, `ui_events`, `ui_dispatch`) drive the two SEP-1865 UI resources: `ui://pi-slice/app.html` (`aux_pane` / `global`) and `ui://pi-slice/inline.html` (bound to `pi_subagent` and `pi_wait`).

</details>

<details>
<summary><b>Architecture &amp; verification</b></summary>

- **Rust async engine (`src/`)** — Stdio MCP server (`src/mcp/`), board storage, archive scanning, and `git worktree` isolation (`src/board/`), `tokio` subprocess pool &amp; event bus (`src/engine/`), parent-child peer IPC bridge (`src/peer/`), model catalog with real per-model `thinkingLevelMap` cache (`src/catalog.rs`), and `PreInvocation` hook (`src/hook.rs`).
- **Preact UI bundles (`web/`)** — Single-file offline HTML bundles compiled by `esbuild` with host theme variable mapping: `dist/app.html` (`<= 512 KiB`) and `dist/inline.html` (`<= 460 KiB`).
- **Verification gates (`make check`)** — Checks version sync across `Cargo.toml`, `plugin/plugin.json`, and `web/package.json`, validates `src/peer/peer_bridge.mjs` syntax, runs TypeScript typecheck, enforces bundle budgets, and executes all unit tests plus 11 end-to-end integration gates in `tests/e2e.rs`.

</details>

<details>
<summary><b>Repository layout &amp; runtime data</b></summary>

```text
pi-slice/
├── LICENSE             # MIT + No Capture License (MITNC-1.1)
├── Cargo.toml          # Standalone Rust crate & release profile
├── Makefile            # web, build, check, install, clean targets
├── plugin/             # Antigravity manifest, mcp_config, hooks, rules, skill, logo
├── src/                # Rust engine (board, engine, mcp, peer, catalog, hook)
├── web/                # Preact + @preact/signals workbench & inline steps UI
└── tests/              # End-to-end verification suite (11 gates)
```

- **Runtime data**: `~/.gemini/antigravity/plugin_data/pi-slice`
- **Install target**: `~/.gemini/config/plugins/pi-slice` (atomic binary replacement via `make install`, including `LICENSE`, `README.md`, manifest, rules, hooks, and `/pi` skill)

</details>

### License

Licensed under [**MITNC-1.1**](LICENSE) (`SPDX-License-Identifier: LicenseRef-MITNC-1.1`), derived from [`the-shop/mitnc`](https://github.com/the-shop/mitnc).

> Section 2 excludes foundation AI model providers engaging in asymmetric research restrictions or asymmetric VIP gating (and their Controlled Groups, pipelines, models, and covered hosting intermediaries); accordingly, MITNC-1.1 is a source-available license rather than an OSI-approved open-source license. Third-party dependencies retain their upstream licenses.
