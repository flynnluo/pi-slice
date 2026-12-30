<div align="center">

<h3>pi-slice</h3>

<p>Standalone Antigravity multi-provider subagent workbench and native <code>pi</code> (<code>--mode rpc</code>) side-pane CLI.</p>

<p>
  <a href="https://github.com/flynnluo/pi-slice/tags"><img alt="Release v0.3.0" src="https://img.shields.io/badge/release-v0.3.0-0f172a?style=flat-square" /></a>
  <a href="LICENSE"><img alt="License MITNC-1.1" src="https://img.shields.io/badge/license-MITNC--1.1-dc2626?style=flat-square" /></a>
  <img alt="Rust 2021" src="https://img.shields.io/badge/rust-edition%202021-334155?style=flat-square" />
</p>

</div>

---

### Highlights

- **Conversation-scoped boards &amp; Global wall** — Isolated persistent boards per Antigravity `conversation_id` with automatic `pending` board claiming, real-time global `BoardsUpdated` sync with smart auto-follow, an async `tokio` LRU warm subprocess pool, transparent idle hibernation with `--session <jsonl>` wake-up, read-only Antigravity native `invoke_subagent` observation (lifecycle hooks + `transcriptPath` with optional child transcript parsing, sidecar isolation outside `boards/*.json`, Frost-Silver `Native` badge, `Pi`-first ordering across Overview/Topology/Global, reversible hide/restore, and `CliComposer` `@` exclusion), and a paged 2×2 Global multi-board topology wall (`@container`-responsive spine-tree cards, drag-to-move / `⌥`-drag-to-fork with explicit AGY/Pi target dock, and board drag-reorder).
- **Two built-in roles &amp; isolation** — `reviewer` (`readonly`, `high`) and `worker` (`write`, `high`), with optional `isolated: true` ephemeral `git worktree` sandboxes and scoped single-line diff summaries for parallel overlapping edits.
- **Native MCP App workbench** — Zero-dependency SEP-1865 bridge serving the side-pane / global workbench (`ui://pi-slice/app.html`) and transparent Task-style inline steps card (`ui://pi-slice/inline.html`), featuring a centered adaptive LR topology (hub-click collapse, pure-GPU tidal rounded-square mist breathing, multi-particle `offset-path` comets, focus dimming), zero-shift overlay actions, widescreen dual-domain Overview &amp; Master-Detail split rail, AGY-native `DetailView` reading (nested Markdown lists, scrollable tables, cross-turn exploration rail, grep-first tool summaries), synced frozen-duration inline timers, 5-color semantic LEDs, LCS `<DiffView />`, and History cascade delete with `Fork` &amp; `Adopt`.
- **Pure CLI slash composer &amp; native auth** — Grouped `/` command palette (`/model`, instant-save `/scoped-models`, `/thinking`, `/mode`, `/spawn`, `/fork`, `/tree`, `/session`, `/diff`, `/resume`, `/new`, `/compact`, `/stop`, `/name`, `/move`, `/delete`, `/clear`, `/ctx`, `/global`, `/login`, `/logout`), local `pi` skills &amp; prompt template discovery, and full keyboard flow (`/` quick-focus in Overview &amp; Detail, `⌘↑/↓` timeline jump, `⌥↑/↓` sibling switching, `⌘K` History).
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

App-only MCP tools (`ui_bootstrap`, `ui_events`, `ui_dispatch`) drive the two SEP-1865 UI resources: `ui://pi-slice/app.html` (`aux_pane` / `global`) and `ui://pi-slice/inline.html` (bound to `pi_subagent`, `pi_wait`, and `pi_interact`).

</details>

<details>
<summary><b>Architecture &amp; verification</b></summary>

- **Rust async engine (`src/`)** — Stdio MCP server (`src/mcp/`), board storage, archive scanning, and `git worktree` isolation (`src/board/`), `tokio` subprocess pool &amp; event bus (`src/engine/`), read-only AGY native subagent observer &amp; incremental transcript parser (`src/native/`), native provider auth bridge (`src/auth/`), parent-child peer IPC bridge (`src/peer/`), model catalog with real per-model `thinkingLevelMap` cache (`src/catalog.rs`), and lifecycle micro-hook (`src/hook.rs`).
- **Preact UI bundles (`web/`)** — Zero-dependency SEP-1865 host bridge compiled into single-file offline HTML bundles by `esbuild` with host theme variable mapping: `dist/app.html` (`<= 1 MiB`) and `dist/inline.html` (`<= 512 KiB`).
- **Verification gates (`make check`)** — Checks version sync across `Cargo.toml`, `plugin/plugin.json`, and `web/package.json`, validates `src/peer/peer_bridge.mjs` and `src/auth/auth_bridge.mjs` syntax, runs TypeScript typecheck, enforces bundle budgets, and executes all unit tests plus 12 end-to-end integration gates in `tests/e2e.rs`.

</details>

<details>
<summary><b>Repository layout &amp; runtime data</b></summary>

```text
pi-slice/
├── LICENSE             # MIT + No Capture License (MITNC-1.1)
├── Cargo.toml          # Standalone Rust crate & release profile
├── Makefile            # web, build, check, install, clean targets
├── plugin/             # Antigravity manifest, mcp_config, hooks, rules, skill, logo
├── src/                # Rust engine (auth, board, engine, mcp, native, peer, catalog, hook)
├── web/                # Preact + @preact/signals workbench & inline steps UI
└── tests/              # End-to-end verification suite (12 gates)
```

- **Runtime data**: `~/.gemini/antigravity/plugin_data/pi-slice`
- **Install target**: `~/.gemini/config/plugins/pi-slice` (atomic binary replacement via `make install`, including `LICENSE`, `README.md`, manifest, rules, hooks, and `/pi` skill)

</details>

### License

Licensed under [**MITNC-1.1**](LICENSE) (`SPDX-License-Identifier: LicenseRef-MITNC-1.1`), derived from [`the-shop/mitnc`](https://github.com/the-shop/mitnc).

> Section 2 excludes foundation AI model providers engaging in asymmetric research restrictions or asymmetric VIP gating (and their Controlled Groups, pipelines, models, and covered hosting intermediaries); accordingly, MITNC-1.1 is a source-available license rather than an OSI-approved open-source license. Third-party dependencies retain their upstream licenses.
