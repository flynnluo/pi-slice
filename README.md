<div align="center">

<h3>pi-slice</h3>

<p>Standalone Antigravity multi-provider subagent workbench and native <code>pi</code> (<code>--mode rpc</code>) side-pane CLI.</p>

<p>
  <a href="https://github.com/flynnluo/pi-slice/tags"><img alt="Release v0.4.0" src="https://img.shields.io/badge/release-v0.4.0-0f172a?style=flat-square" /></a>
  <a href="LICENSE"><img alt="License MITNC-1.1" src="https://img.shields.io/badge/license-MITNC--1.1-dc2626?style=flat-square" /></a>
  <img alt="Rust 2021" src="https://img.shields.io/badge/rust-edition%202021-334155?style=flat-square" />
</p>

</div>

---

### Highlights

- **Conversation-scoped boards &amp; AGY lifecycle sync** — Isolated persistent boards per Antigravity `conversation_id` with automatic `pending` board claiming, live AGY binding (`All | Linked | Standalone` + top-bar drag-to-bind), fail-open `schemaVersion: 2` conversation snapshots with soft-archive linkage (`Manual` / `Archived` / `Deleted` via `Archived N` toggle, never interrupting active Pi nodes), real-time `BoardsUpdated` sync, LRU warm subprocess pool with transparent `--session <jsonl>` wake-up, and `pi-slice sync-conversations [--data-dir=<path>]` for on-demand cache refresh.
- **Fixed 2×2 Global wall &amp; tactile drag** — Paged 2×2 multi-board topology wall with `@container`-responsive spine-tree cards, drag-to-move / `⌥`-drag-to-fork with single-focus `Move to` dock and outward branch halo ring, board drag-reorder, and grab-point contracted board drag into the top-bar `Bind` drop panel.
- **Read-only native observation &amp; diagonal stacks** — Sidecar-isolated Antigravity `invoke_subagent` observer outside `boards/*.json` with persisted `.state.json` model/conclusion snapshots, 60s idle-to-hibernated transition, normalized model names, `Pi`-first ordering, and shared left-to-right 3-layer skeuomorphic `CardStackDeck` stacks aligned flush across Overview, Topology, and Global (smooth expand/collapse, zero obstructing hover tooltips).
- **Decoupled Session History (`⌘K`) &amp; AGY-native reading** — Separate `Pi` and `Native` tabs with authoritative AGY title resolution (including archived conversations), `Current` / `All` workspace scoping, `Issues` filter, and a collapsed `PAST N` section for `Deleted` / `Archived` groups; `Clear` / `Hide` controls write only to `history_visibility.json` (skipping hidden sidecar scans, keeping local snapshots with Toast `Undo` and a `Cleared N` restore view), while conservative background GC prunes only explicitly cleared `Deleted` sidecars after 30 days. Pairs with full-width Task Brief cards, inline file-code spans, nested Markdown, LCS `<DiffView />`, and `Fork` / `Adopt` / cascade delete.
- **Two built-in roles, CLI composer &amp; peer relay** — `reviewer` (`readonly`, `high`) and `worker` (`write`, `high`) with optional `isolated: true` ephemeral `git worktree` sandboxes, grouped `/` command palette (`/model`, `/scoped-models`, `/thinking`, `/mode`, `/spawn`, `/fork`, `/tree`, `/session`, `/diff`, `/resume`, `/new`, `/compact`, `/stop`, `/name`, `/move`, `/delete`, `/clear`, `/ctx`, `/global`, `/login`, `/logout`), local `pi` skills discovery, visual `Ctrl+Tab` switching, Route A `context_from` relay, Route B parent-child IPC (`max_peer_hops = 4`), and manual Beam-to-AGY docking.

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
- **Verification gates (`make check`)** — Checks version sync across `Cargo.toml`, `plugin/plugin.json`, `web/package.json`, and `package.json`, validates `src/peer/peer_bridge.mjs` and `src/auth/auth_bridge.mjs` syntax, runs TypeScript typecheck, enforces bundle budgets, and executes all unit tests plus 12 end-to-end integration gates in `tests/e2e.rs`.
- **Live conversation sync CLI** — Run `pi-slice sync-conversations [--data-dir=<path>]` from an Antigravity shell (where `ANTIGRAVITY_LS_ADDRESS` / `ANTIGRAVITY_CSRF_TOKEN` are available) to refresh `${PLUGIN_DATA}/native/live_conversations.json` (`schemaVersion: 2`, with `archived` flags and no stored secrets).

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
