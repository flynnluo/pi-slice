<div align="center">

<h3>pi-slice</h3>

<p>Standalone Antigravity multi-provider subagent workbench and native <code>pi</code> (<code>--mode rpc</code>) side-pane CLI.</p>

<p>
  <a href="https://github.com/flynnluo/pi-slice/tags"><img alt="Release v0.5.0-rc1" src="https://img.shields.io/badge/release-v0.5.0--rc1-0f172a?style=flat-square" /></a>
  <a href="LICENSE"><img alt="License MIT" src="https://img.shields.io/badge/license-MIT-2563eb?style=flat-square" /></a>
  <img alt="Rust 2021" src="https://img.shields.io/badge/rust-edition%202021-334155?style=flat-square" />
</p>

</div>

---

### Highlights

- **Conversation-scoped boards &amp; AGY lifecycle sync** — Isolated persistent boards per Antigravity `conversation_id` with automatic `pending` board claiming, live AGY binding (`All | Linked | Standalone`, `This chat` pinning, top-bar drag-to-bind, green refresh spinner/check with freshness footer, and agent-relayed `/pi sync`), fail-open `schemaVersion: 2` conversation snapshots with paginated LS lookup and persistent `conversation_titles.json` title caching, soft-archive linkage (`Manual` / `Archived` / `Deleted` via `Archived N` toggle, never interrupting active Pi nodes), real-time `BoardsUpdated` sync, LRU warm subprocess pool with transparent `--session <jsonl>` wake-up, `pi-slice sync-conversations [--data-dir=<path>]`, and zero-secret `pi-slice doctor [--data-dir=<path>] [--json]` diagnostics.
- **Fixed 2×2 Global wall &amp; tactile drag** — Paged 2×2 multi-board topology wall with `@container`-responsive spine-tree cards (dual-hub AGY-above-Pi stacking with corner count chips), drag-to-move / `⌥`-drag-to-fork with single-focus `Move to` dock and outward branch halo ring, board drag-reorder, and grab-point contracted board drag into the top-bar `Bind` drop panel.
- **Read-only native observation &amp; independent stacks** — Sidecar-isolated Antigravity `invoke_subagent` observer outside `boards/*.json` with persisted `.state.json` model/conclusion snapshots, 60s idle-to-hibernated transition, normalized model names, solid status LEDs, AGY-above/left-of-Pi hub hierarchy, intra-group sorting (`active → Pi before Native → updatedAt → handle`), and **independent** folding between Topology (fixed `> 4` deck per hub: 3 cards + `+N more`) and Overview cards (mixed boards fold idle native via `Stack ^`; native-only boards use `> 4` folding), aligned on a shared `24px` section bar with custom `HoverTip` tooltips.
- **Decoupled Session History (`⌘K`) &amp; AGY-native reading** — Separate `Pi` and `Native` tabs with authoritative AGY title resolution (including archived conversations), `Current` / `All` workspace scoping, `Issues` filter, and a collapsed `PAST N` section for `Deleted` / `Archived` groups; `Clear` / `Hide` controls write only to `history_visibility.json` (union-hidden across Bind and History with Toast `Undo` and a `Cleared N` restore view), while conservative background GC prunes only explicitly cleared `Deleted` sidecars after 30 days. Pairs with full-width Task Brief cards, inline file-code spans, nested Markdown, compact tables with thin rounded scrollbars, LCS `<DiffView />`, error classification with `/login` CTA, and `Fork` / `Adopt` / cascade delete.
- **Two built-in roles, CLI composer &amp; peer relay** — `reviewer` (`readonly`, `high`) and `worker` (`write`, `high`) with optional `isolated: true` ephemeral `git worktree` sandboxes, grouped `/` command palette (`/model`, `/scoped-models`, `/thinking`, `/mode`, `/spawn`, `/fork`, `/tree`, `/session`, `/diff`, `/resume`, `/new`, `/reset`, `/compact`, `/stop`, `/name`, `/move`, `/delete`, `/clear`, `/ctx`, `/back`, `/forward`, `/global`, `/login`, `/logout`), local `pi` skills discovery, unified `⌥[` / `⌥]` hierarchical navigation (Global ⇄ Overview ⇄ Detail with per-board node memory), visual `Ctrl+Tab` conversation switching, Route A `context_from` relay, Route B parent-child IPC (`max_peer_hops = 4`), and manual Beam-to-AGY docking.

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
- **Live conversation sync &amp; diagnostics CLI** — Run `pi-slice sync-conversations [--data-dir=<path>]` from an Antigravity shell (where `ANTIGRAVITY_LS_ADDRESS` / `ANTIGRAVITY_CSRF_TOKEN` are available) to refresh `${PLUGIN_DATA}/native/live_conversations.json` (`schemaVersion: 2`, with `archived` flags and no stored secrets) and `conversation_titles.json`. Run `pi-slice doctor [--data-dir=<path>] [--json]` for zero-secret diagnostics (counts, ages, and boolean env/reachability checks only).

</details>

<details>
<summary><b>Repository layout &amp; runtime data</b></summary>

```text
pi-slice/
├── LICENSE             # MIT License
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

Licensed under the [**MIT License**](LICENSE). Third-party dependencies retain their upstream licenses.
