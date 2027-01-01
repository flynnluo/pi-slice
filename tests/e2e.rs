use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BIN_PATH: &str = env!("CARGO_BIN_EXE_pi-slice");
static TEST_ENV_COUNTER: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// Environment & Mock `pi --mode rpc` Harness
// ============================================================================

fn resolve_node_bin() -> PathBuf {
    if let Ok(explicit) = std::env::var("NODE_BIN") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return p;
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("node");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let local_node = PathBuf::from(&home)
            .join(".local")
            .join("node")
            .join("bin")
            .join("node");
        if local_node.is_file() {
            return local_node;
        }
        let local_bin = PathBuf::from(&home).join(".local").join("bin").join("node");
        if local_bin.is_file() {
            return local_bin;
        }
    }
    for fallback in ["/opt/homebrew/bin/node", "/usr/local/bin/node", "/usr/bin/node"] {
        let p = PathBuf::from(fallback);
        if p.is_file() {
            return p;
        }
    }
    panic!("Unable to locate `node` binary for E2E tests (checked NODE_BIN, PATH, ~/.local/node/bin/node)");
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

const MOCK_PI_MJS: &str = r#"
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import readline from "node:readline";
import { pathToFileURL } from "node:url";

const argv = process.argv.slice(2);
let noSession = false;
let sessionId = `mock-sid-${process.pid}`;
let sessionFile = null;
let hasSessionFlag = false;
let hasSessionIdFlag = false;
let model = null;
let thinking = null;
let name = null;
let extPath = null;
let hasNoMcp = false;
let toolsArg = null;
let excludeToolsArg = null;
let systemPrompt = null;

for (let i = 0; i < argv.length; i++) {
  const arg = argv[i];
  if (arg === "--no-session") noSession = true;
  else if (arg === "--no-mcp") hasNoMcp = true;
  else if (arg === "--session-id" && i + 1 < argv.length) {
    sessionId = argv[++i];
    hasSessionIdFlag = true;
  } else if (arg === "--session" && i + 1 < argv.length) {
    sessionFile = argv[++i];
    hasSessionFlag = true;
  } else if (arg === "--model" && i + 1 < argv.length) {
    model = argv[++i];
  } else if (arg === "--thinking" && i + 1 < argv.length) {
    thinking = argv[++i];
  } else if (arg === "--name" && i + 1 < argv.length) {
    name = argv[++i];
  } else if (arg === "-e" && i + 1 < argv.length) {
    extPath = argv[++i];
  } else if (arg === "--tools" && i + 1 < argv.length) {
    toolsArg = argv[++i];
  } else if (arg === "--exclude-tools" && i + 1 < argv.length) {
    excludeToolsArg = argv[++i];
  } else if (arg === "--append-system-prompt" && i + 1 < argv.length) {
    systemPrompt = argv[++i];
  }
}

const logPath = process.env.MOCK_PI_LOG || "";
const pidsPath = process.env.MOCK_PI_PIDS || "";
const sessionsDir = process.env.PI_CODING_AGENT_SESSION_DIR || process.env.PI_SESSIONS_DIR || process.cwd();

function appendLog(entry) {
  if (!logPath) return;
  fs.appendFileSync(logPath, JSON.stringify(entry) + "\n", "utf8");
}

function emit(obj) {
  process.stdout.write(JSON.stringify(obj) + "\n");
}

if (noSession) {
  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  rl.on("line", (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    let msg;
    try {
      msg = JSON.parse(trimmed);
    } catch {
      return;
    }
    if (msg.type === "get_available_models") {
      emit({
        type: "response",
        id: msg.id,
        success: true,
        data: {
          models: [
            {
              provider: "openai",
              id: "gpt-5",
              name: "GPT-5",
              reasoning: true,
              thinkingLevels: ["off", "low", "medium", "high"],
              contextWindow: 400000,
            },
            {
              provider: "google",
              id: "gemini-2.5-pro",
              name: "Gemini 2.5 Pro",
              reasoning: true,
              thinkingLevels: ["off", "low", "medium", "high"],
              contextWindow: 1000000,
            },
            {
              provider: "anthropic",
              id: "claude-sonnet-4-5",
              name: "Claude Sonnet 4.5",
              reasoning: true,
              thinkingLevels: ["off", "low", "medium", "high"],
              contextWindow: 200000,
            },
            {
              provider: "deepseek",
              id: "deepseek-reasoner",
              name: "DeepSeek Reasoner",
              reasoning: true,
              thinkingLevels: ["off", "low", "medium", "high"],
              contextWindow: 128000,
            },
          ],
        },
      });
    } else if (msg.id) {
      emit({ type: "response", id: msg.id, success: true, data: {} });
    }
  });
  rl.on("close", () => process.exit(0));
} else {
  main().catch((err) => {
    process.stderr.write(`mock-pi fatal: ${err && err.stack ? err.stack : err}\n`);
    process.exit(1);
  });
}

async function rawBridgeCall(method, params) {
  const sock = process.env.PI_SLICE_BRIDGE_SOCK || "";
  const nodeId = process.env.PI_SLICE_NODE_ID || "";
  const token = process.env.PI_SLICE_NODE_TOKEN || "";
  return new Promise((resolve, reject) => {
    const s = net.createConnection(sock);
    let buf = "";
    s.setEncoding("utf8");
    s.on("connect", () => {
      s.write(JSON.stringify({ token, nodeId, method, params: params || {} }) + "\n");
    });
    s.on("data", (chunk) => {
      buf += chunk;
      const idx = buf.indexOf("\n");
      if (idx !== -1) {
        const line = buf.slice(0, idx).trim();
        s.destroy();
        try {
          resolve(JSON.parse(line));
        } catch (e) {
          reject(e);
        }
      }
    });
    s.on("error", (err) => reject(err));
  });
}

async function main() {
  fs.mkdirSync(sessionsDir, { recursive: true });
  let lastEntryId = null;
  let entrySeq = 1;

  if (sessionFile && fs.existsSync(sessionFile)) {
    try {
      const lines = fs.readFileSync(sessionFile, "utf8").split("\n").filter((l) => l.trim());
      if (lines.length > 0) {
        const hdr = JSON.parse(lines[0]);
        if (hdr && typeof hdr.id === "string" && hdr.id) {
          sessionId = hdr.id;
        }
      }
      for (let i = lines.length - 1; i >= 1; i--) {
        try {
          const item = JSON.parse(lines[i]);
          if (item && typeof item.id === "string") {
            lastEntryId = item.id;
            break;
          }
        } catch {}
      }
    } catch {}
  } else {
    sessionFile = path.join(sessionsDir, `mock_${sessionId.replace(/[^a-zA-Z0-9_-]/g, "_")}_${process.pid}.jsonl`);
    const header = {
      type: "session",
      id: sessionId,
      cwd: process.cwd(),
      timestamp: new Date().toISOString(),
    };
    fs.writeFileSync(sessionFile, JSON.stringify(header) + "\n", "utf8");
  }

  function appendSessionMessage(role, text) {
    if (!sessionFile) return;
    const id = `m-${process.pid}-${entrySeq++}`;
    const entry = {
      type: "message",
      id,
      parentId: lastEntryId,
      timestamp: new Date().toISOString(),
      message: {
        role,
        content: role === "assistant" ? [{ type: "text", text }] : text,
      },
    };
    lastEntryId = id;
    fs.appendFileSync(sessionFile, JSON.stringify(entry) + "\n", "utf8");
  }

  if (pidsPath) {
    fs.appendFileSync(pidsPath, `${process.pid}\n`, "utf8");
  }

  const registeredTools = new Map();
  let extLoadError = null;
  if (extPath) {
    try {
      const mod = await import(pathToFileURL(extPath).href);
      const api = {
        registerTool(tool) {
          registeredTools.set(tool.name, tool);
        },
      };
      if (typeof mod.default === "function") {
        mod.default(api);
      }
    } catch (e) {
      extLoadError = e instanceof Error ? e.message : String(e);
    }
  }

  appendLog({
    event: "spawn",
    pid: process.pid,
    argv,
    cwd: process.cwd(),
    model,
    thinking,
    name,
    sessionId,
    sessionFile,
    hasSessionFlag,
    hasSessionIdFlag,
    hasNoMcp,
    tools: toolsArg,
    excludeTools: excludeToolsArg,
    extPath,
    extLoadError,
    registeredTools: [...registeredTools.keys()].sort(),
    envBridgeSock: process.env.PI_SLICE_BRIDGE_SOCK || null,
    envNodeId: process.env.PI_SLICE_NODE_ID || null,
    envNodeToken: Boolean(process.env.PI_SLICE_NODE_TOKEN),
    envDepth: process.env.PI_SLICE_NODE_DEPTH ?? null,
    envMode: process.env.PI_SLICE_NODE_MODE ?? null,
    hasSystemPrompt: Boolean(systemPrompt),
  });

  let ignoreEof = false;
  let keepAliveTimer = null;
  let turnActive = false;
  let turnSettled = false;

  function emitAssistantAndSettle(replyText) {
    if (!turnActive) {
      emit({ type: "agent_start" });
      turnActive = true;
    }
    emit({ type: "turn_start" });
    emit({ type: "message_start", message: { role: "assistant" } });
    emit({ type: "message_update", assistantMessageEvent: { type: "text_start" } });
    emit({ type: "message_update", assistantMessageEvent: { type: "text_delta", delta: replyText } });
    emit({ type: "message_update", assistantMessageEvent: { type: "text_end" } });
    emit({
      type: "message_end",
      message: {
        role: "assistant",
        usage: { input: 24, output: 12, totalTokens: 36 },
      },
    });
    emit({ type: "agent_settled", aborted: false });
    appendSessionMessage("assistant", replyText);
    turnActive = false;
    turnSettled = true;
  }

  async function runPingPongSend(target) {
    const tool = registeredTools.get("peer_send");
    if (!tool) {
      if (!turnSettled) emitAssistantAndSettle("ERROR: peer_send tool not registered");
      return;
    }
    try {
      const res = await tool.execute(`pp-${Date.now()}`, {
        target,
        message: "PINGPONG_BOUNCE",
        wait: true,
        timeout_seconds: 20,
      });
      const txt = (res && res.content && res.content[0] && res.content[0].text) || "";
      const stopped = Boolean(res && res.details && res.details.stopped) || txt.includes("max_peer_hops");
      if (stopped && !turnSettled) {
        emitAssistantAndSettle(`PINGPONG_STOPPED: ${txt}`);
      } else if (!turnSettled && res && res.isError) {
        emitAssistantAndSettle(`PINGPONG_ERROR: ${txt}`);
      }
    } catch (err) {
      if (!turnSettled) {
        emitAssistantAndSettle(`PINGPONG_EXCEPTION: ${err instanceof Error ? err.message : String(err)}`);
      }
    }
  }

  async function handlePromptOrSteer(kind, message) {
    appendLog({
      event: kind,
      pid: process.pid,
      name,
      sessionId,
      cwd: process.cwd(),
      message,
    });
    appendSessionMessage("user", message);

    const trimmed = message.trim();

    if (trimmed.includes("SLEEP_IGNORE_SIGTERM")) {
      ignoreEof = true;
      process.on("SIGTERM", () => {});
      if (!keepAliveTimer) keepAliveTimer = setInterval(() => {}, 60_000);
      turnActive = true;
      turnSettled = false;
      emit({ type: "agent_start" });
      return;
    }

    if (trimmed.includes("SLEEP_IGNORE_EOF")) {
      ignoreEof = true;
      if (!keepAliveTimer) keepAliveTimer = setInterval(() => {}, 60_000);
      turnActive = true;
      turnSettled = false;
      emit({ type: "agent_start" });
      return;
    }

    if (trimmed.includes("PINGPONG_BOUNCE")) {
      const match = /\[Peer message from @([a-zA-Z0-9_-]+)/.exec(trimmed);
      const sender = match ? `@${match[1]}` : "@gpt";
      if (!turnActive) {
        turnActive = true;
        turnSettled = false;
        emit({ type: "agent_start" });
      }
      void runPingPongSend(sender);
      return;
    }

    if (kind === "prompt") {
      turnSettled = false;
      turnActive = true;
      emit({ type: "agent_start" });
    }

    if (trimmed.startsWith("PEER_PINGPONG_START ")) {
      const target = trimmed.slice("PEER_PINGPONG_START ".length).trim();
      void runPingPongSend(target);
      return;
    }

    if (trimmed.startsWith("EDIT_FILES ")) {
      const spec = trimmed.slice("EDIT_FILES ".length).trim();
      const edited = [];
      for (const pair of spec.split("|")) {
        const eq = pair.indexOf("=");
        if (eq === -1) continue;
        const rel = pair.slice(0, eq).trim();
        const body = pair.slice(eq + 1);
        const full = path.join(process.cwd(), rel);
        fs.mkdirSync(path.dirname(full), { recursive: true });
        fs.writeFileSync(full, body + "\n", "utf8");
        edited.push(rel);
      }
      emitAssistantAndSettle(`EDITED[${name || "node"}]: ${edited.join(", ")} in ${process.cwd()}`);
      return;
    }

    if (trimmed === "PEER_CHECK_TOOLS") {
      emitAssistantAndSettle(
        JSON.stringify({
          name,
          depth: process.env.PI_SLICE_NODE_DEPTH ?? null,
          mode: process.env.PI_SLICE_NODE_MODE ?? null,
          tools: [...registeredTools.keys()].sort(),
          extLoadError,
        })
      );
      return;
    }

    if (trimmed === "PEER_SPAWN_AND_CHECK_CHILD") {
      const parentTools = [...registeredTools.keys()].sort();
      const spawnTool = registeredTools.get("subagent_spawn");
      if (!spawnTool) {
        emitAssistantAndSettle(JSON.stringify({ error: "missing subagent_spawn", parentTools }));
        return;
      }
      const res = await spawnTool.execute("spawn-child-1", {
        task: "PEER_CHILD_VERIFY_DEPTH1",
        role: "worker",
        mode: "write",
        model: "google/gemini-2.5-pro",
        wait: true,
        timeout_seconds: 30,
      });
      emitAssistantAndSettle(
        JSON.stringify({
          parentTools,
          spawnRes: res,
        })
      );
      return;
    }

    if (trimmed === "PEER_CHILD_VERIFY_DEPTH1") {
      const childTools = [...registeredTools.keys()].sort();
      const rawSpawnResp = await rawBridgeCall("subagent_spawn", {
        task: "nested depth 2 should be rejected",
        role: "reviewer",
      });
      emitAssistantAndSettle(
        JSON.stringify({
          depth: process.env.PI_SLICE_NODE_DEPTH ?? null,
          childTools,
          rawSpawnResp,
        })
      );
      return;
    }

    if (trimmed.startsWith("PEER_SEND ")) {
      const rest = trimmed.slice("PEER_SEND ".length).trim();
      const spaceIdx = rest.indexOf(" ");
      const target = spaceIdx === -1 ? rest : rest.slice(0, spaceIdx);
      const payload = spaceIdx === -1 ? "hello" : rest.slice(spaceIdx + 1);
      const sendTool = registeredTools.get("peer_send");
      if (!sendTool) {
        emitAssistantAndSettle(JSON.stringify({ error: "missing peer_send" }));
        return;
      }
      const res = await sendTool.execute("peer-send-1", {
        target,
        message: payload,
        wait: true,
        timeout_seconds: 30,
      });
      emitAssistantAndSettle(`PEER_SEND_DONE:${JSON.stringify(res)}`);
      return;
    }

    emitAssistantAndSettle(
      `ACK[${name || "pi"}][session=${hasSessionFlag}][model=${model || "default"}]: ${trimmed}`
    );
  }

  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  rl.on("line", (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    let msg;
    try {
      msg = JSON.parse(trimmed);
    } catch {
      return;
    }

    switch (msg.type) {
      case "get_state":
        emit({
          type: "response",
          id: msg.id,
          success: true,
          data: {
            sessionId,
            sessionFile,
            model,
            thinkingLevel: thinking,
          },
        });
        break;
      case "get_session_stats":
        emit({
          type: "response",
          id: msg.id,
          success: true,
          data: {
            tokens: { total: 120 },
            contextUsage: { percent: 3.5 },
          },
        });
        break;
      case "prompt":
        emit({
          type: "response",
          id: msg.id,
          success: true,
          data: { disposition: "queued" },
        });
        void handlePromptOrSteer("prompt", msg.message || "");
        break;
      case "steer":
        emit({
          type: "response",
          id: msg.id,
          success: true,
          data: {},
        });
        void handlePromptOrSteer("steer", msg.message || "");
        break;
      case "abort":
        emit({ type: "response", id: msg.id, success: true, data: {} });
        if (turnActive && !turnSettled) {
          turnActive = false;
          turnSettled = true;
          emit({ type: "agent_settled", aborted: true });
        }
        break;
      default:
        if (msg.id) {
          emit({ type: "response", id: msg.id, success: true, data: {} });
        }
        break;
    }
  });

  rl.on("close", () => {
    if (!ignoreEof) {
      process.exit(0);
    }
  });
}
"#;

struct TestEnv {
    root: PathBuf,
    data_dir: PathBuf,
    sessions_dir: PathBuf,
    settings_path: PathBuf,
    workspace_dir: PathBuf,
    mock_pi_bin: PathBuf,
    log_path: PathBuf,
    pids_path: PathBuf,
}

impl TestEnv {
    fn new(name: &str) -> Self {
        let seq = TEST_ENV_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "pi-slice-e2e-{name}-{}-{seq}",
            std::process::id()
        ));
        let data_dir = root.join("data");
        let sessions_dir = root.join("sessions");
        let workspace_dir = root.join("workspace");
        let settings_path = root.join("settings.json");
        let log_path = root.join("mock-pi-log.jsonl");
        let pids_path = root.join("mock-pi-pids.txt");

        fs::create_dir_all(&data_dir).expect("create data_dir");
        fs::create_dir_all(&sessions_dir).expect("create sessions_dir");
        fs::create_dir_all(&workspace_dir).expect("create workspace_dir");
        fs::write(&settings_path, "{}\n").expect("write isolated settings.json");

        // Pre-seed models_cache.json so background SWR catalog probing doesn't race
        // with deterministic mock spawn logs or Gate 9 PID counts.
        let seeded_cache = json!({
            "updatedAt": 1700000000000i64,
            "models": [
                {
                    "id": "openai/gpt-5",
                    "provider": "openai",
                    "modelId": "gpt-5",
                    "label": "GPT-5",
                    "brand": "openai",
                    "familySlug": "gpt",
                    "pinned": true,
                    "isDefault": false,
                    "reasoning": true,
                    "defaultThinking": "high",
                    "supportedThinking": ["off", "low", "medium", "high"],
                    "contextWindow": 400000
                },
                {
                    "id": "google/gemini-2.5-pro",
                    "provider": "google",
                    "modelId": "gemini-2.5-pro",
                    "label": "Gemini 2.5 Pro",
                    "brand": "gemini",
                    "familySlug": "gemini",
                    "pinned": true,
                    "isDefault": true,
                    "reasoning": true,
                    "defaultThinking": "high",
                    "supportedThinking": ["off", "low", "medium", "high"],
                    "contextWindow": 1000000
                },
                {
                    "id": "anthropic/claude-sonnet-4-5",
                    "provider": "anthropic",
                    "modelId": "claude-sonnet-4-5",
                    "label": "Claude Sonnet 4.5",
                    "brand": "claude",
                    "familySlug": "claude",
                    "pinned": false,
                    "isDefault": false,
                    "reasoning": true,
                    "defaultThinking": "high",
                    "supportedThinking": ["off", "low", "medium", "high"],
                    "contextWindow": 200000
                }
            ]
        });
        fs::write(
            data_dir.join("models_cache.json"),
            serde_json::to_string_pretty(&seeded_cache).unwrap(),
        )
        .expect("seed models_cache.json");

        let mock_mjs = root.join("mock-pi.mjs");
        fs::write(&mock_mjs, MOCK_PI_MJS).expect("write mock-pi.mjs");

        let node_bin = resolve_node_bin();
        let mock_pi_bin = root.join("mock-pi");
        let wrapper = format!(
            "#!/bin/sh\nexec \"{}\" \"{}\" \"$@\"\n",
            node_bin.display(),
            mock_mjs.display()
        );
        fs::write(&mock_pi_bin, wrapper).expect("write mock-pi wrapper");
        fs::set_permissions(&mock_pi_bin, fs::Permissions::from_mode(0o755))
            .expect("chmod mock-pi wrapper");

        Self {
            root,
            data_dir,
            sessions_dir,
            settings_path,
            workspace_dir,
            mock_pi_bin,
            log_path,
            pids_path,
        }
    }

    fn workspace_str(&self) -> String {
        fs::canonicalize(&self.workspace_dir)
            .unwrap_or_else(|_| self.workspace_dir.clone())
            .to_string_lossy()
            .into_owned()
    }

    fn read_mock_logs(&self) -> Vec<Value> {
        let Ok(raw) = fs::read_to_string(&self.log_path) else {
            return Vec::new();
        };
        raw.lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect()
    }

    fn read_mock_pids(&self) -> Vec<u32> {
        let Ok(raw) = fs::read_to_string(&self.pids_path) else {
            return Vec::new();
        };
        raw.lines()
            .filter_map(|l| l.trim().parse::<u32>().ok())
            .collect()
    }

    fn init_git_repo(&self) {
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&self.workspace_dir)
                .args(args)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {:?} failed: stdout={} stderr={}",
                args,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init"]);
        run(&["config", "user.email", "e2e@pi-slice.local"]);
        run(&["config", "user.name", "Pi Slice E2E"]);
        fs::write(
            self.workspace_dir.join("README.md"),
            "# E2E Repo\ninitial-content\n",
        )
        .expect("write README.md");
        run(&["add", "README.md"]);
        run(&["commit", "-m", "initial commit"]);
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

// ============================================================================
// Stdio JSON-RPC MCP Daemon Client (Always Captures & Surfaces Stderr!)
// ============================================================================

struct ResponseInbox {
    responses: Mutex<std::collections::HashMap<u64, Value>>,
    eof: Mutex<bool>,
    cv: Condvar,
}

impl ResponseInbox {
    fn new() -> Self {
        Self {
            responses: Mutex::new(std::collections::HashMap::new()),
            eof: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    fn push(&self, id: u64, msg: Value) {
        let mut map = self.responses.lock().unwrap();
        map.insert(id, msg);
        self.cv.notify_all();
    }

    fn mark_eof(&self) {
        let mut eof = self.eof.lock().unwrap();
        *eof = true;
        self.cv.notify_all();
    }

    fn wait_for(&self, id: u64, timeout: Duration) -> Result<Value, String> {
        let deadline = Instant::now() + timeout;
        let mut map = self.responses.lock().unwrap();
        loop {
            if let Some(msg) = map.remove(&id) {
                return Ok(msg);
            }
            if *self.eof.lock().unwrap() {
                return Err(format!("daemon stdout closed before response for id={id}"));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "timed out after {}ms waiting for JSON-RPC response id={id}",
                    timeout.as_millis()
                ));
            }
            let (guard, _) = self.cv.wait_timeout(map, deadline - now).unwrap();
            map = guard;
        }
    }
}

struct McpDaemon {
    child: Child,
    pid: u32,
    stdin: Option<ChildStdin>,
    next_id: AtomicU64,
    inbox: Arc<ResponseInbox>,
    stderr_buf: Arc<Mutex<String>>,
    stdout_thread: Option<thread::JoinHandle<()>>,
    stderr_thread: Option<thread::JoinHandle<()>>,
    exited: bool,
}

impl McpDaemon {
    fn start(env: &TestEnv, extra_env: &[(&str, &str)]) -> Self {
        let mut cmd = Command::new(BIN_PATH);
        cmd.arg("mcp")
            .env("PI_SLICE_DATA_DIR", &env.data_dir)
            .env("PLUGIN_DATA", &env.data_dir)
            .env("PI_SESSIONS_DIR", &env.sessions_dir)
            .env("PI_CODING_AGENT_SESSION_DIR", &env.sessions_dir)
            .env("PI_SLICE_SETTINGS_PATH", &env.settings_path)
            .env("PI_BIN", &env.mock_pi_bin)
            .env("MOCK_PI_LOG", &env.log_path)
            .env("MOCK_PI_PIDS", &env.pids_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        for (k, v) in extra_env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().expect("spawn pi-slice mcp binary");
        let pid = child.id();
        let stdin = child.stdin.take().expect("daemon stdin");
        let stdout = child.stdout.take().expect("daemon stdout");
        let stderr = child.stderr.take().expect("daemon stderr");

        let inbox = Arc::new(ResponseInbox::new());
        let stderr_buf = Arc::new(Mutex::new(String::new()));

        let stderr_buf_clone = Arc::clone(&stderr_buf);
        let stderr_thread = thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let mut buf = stderr_buf_clone.lock().unwrap();
                buf.push_str(&line);
                buf.push('\n');
            }
        });

        let inbox_clone = Arc::clone(&inbox);
        let stderr_for_stdout = Arc::clone(&stderr_buf);
        let stdout_thread = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(val) => {
                        if let Some(id) = val.get("id").and_then(Value::as_u64) {
                            inbox_clone.push(id, val);
                        }
                    }
                    Err(e) => {
                        let mut buf = stderr_for_stdout.lock().unwrap();
                        buf.push_str(&format!("[non-json-stdout: {e}] {trimmed}\n"));
                    }
                }
            }
            inbox_clone.mark_eof();
        });

        let mut daemon = Self {
            child,
            pid,
            stdin: Some(stdin),
            next_id: AtomicU64::new(1),
            inbox,
            stderr_buf,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
            exited: false,
        };

        // Perform standard MCP initialize handshake.
        let init_res = daemon.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "pi-slice-e2e", "version": "0.1.5" }
            }),
        );
        assert_eq!(
            init_res["serverInfo"]["name"],
            "pi-slice",
            "unexpected initialize response: {init_res}\nstderr:\n{}",
            daemon.stderr()
        );
        daemon.send_notification("notifications/initialized", json!({}));

        daemon
    }

    fn stderr(&self) -> String {
        self.stderr_buf.lock().unwrap().clone()
    }

    fn send_raw(&mut self, msg: &Value) {
        let stdin = self.stdin.as_mut().expect("daemon stdin already closed");
        let line = format!("{}\n", serde_json::to_string(msg).unwrap());
        if let Err(e) = stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush()) {
            panic!(
                "Failed writing JSON-RPC to pi-slice daemon: {e}\n--- daemon stderr ---\n{}",
                self.stderr()
            );
        }
    }

    fn send_notification(&mut self, method: &str, params: Value) {
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }));
    }

    fn send_request_async(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        id
    }

    fn wait_response(&self, id: u64, timeout: Duration) -> Value {
        let resp = match self.inbox.wait_for(id, timeout) {
            Ok(v) => v,
            Err(e) => panic!(
                "JSON-RPC wait failed: {e}\n--- daemon stderr ---\n{}",
                self.stderr()
            ),
        };
        if let Some(err) = resp.get("error") {
            panic!(
                "JSON-RPC error response for id={id}: {err}\n--- daemon stderr ---\n{}",
                self.stderr()
            );
        }
        resp.get("result").cloned().unwrap_or(Value::Null)
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request_async(method, params);
        self.wait_response(id, Duration::from_secs(20))
    }

    fn call_tool_async(&mut self, name: &str, arguments: Value) -> u64 {
        self.send_request_async(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments
            }),
        )
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        let id = self.call_tool_async(name, arguments);
        let result = self.wait_response(id, Duration::from_secs(25));
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            panic!(
                "Tool `{name}` returned isError=true: {result}\n--- daemon stderr ---\n{}",
                self.stderr()
            );
        }
        result
    }

    fn call_tool_structured(&mut self, name: &str, arguments: Value) -> Value {
        let res = self.call_tool(name, arguments);
        if let Some(sc) = res.get("structuredContent") {
            return sc.clone();
        }
        if let Some(text) = res
            .get("content")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
        {
            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                return parsed;
            }
        }
        panic!(
            "Tool `{name}` did not return structuredContent or JSON text: {res}\n--- daemon stderr ---\n{}",
            self.stderr()
        )
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn send_sigterm(&self) {
        // SAFETY: sending SIGTERM to our own child daemon process is standard POSIX signaling.
        unsafe {
            libc::kill(self.pid as libc::pid_t, libc::SIGTERM);
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.exited = true;
                    if let Some(h) = self.stdout_thread.take() {
                        let _ = h.join();
                    }
                    if let Some(h) = self.stderr_thread.take() {
                        let _ = h.join();
                    }
                    return status;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        self.exited = true;
                        panic!(
                            "pi-slice daemon (pid={}) failed to exit within {}ms\n--- daemon stderr ---\n{}",
                            self.pid,
                            timeout.as_millis(),
                            self.stderr()
                        );
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!(
                    "try_wait failed on daemon (pid={}): {e}\n--- daemon stderr ---\n{}",
                    self.pid,
                    self.stderr()
                ),
            }
        }
    }

    fn shutdown_gracefully(&mut self) {
        if self.exited {
            return;
        }
        self.close_stdin();
        let _ = self.wait_exit(Duration::from_secs(5));
    }
}

impl Drop for McpDaemon {
    fn drop(&mut self) {
        if !self.exited {
            self.stdin.take();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut done = false;
            while Instant::now() < deadline {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    done = true;
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            if !done {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            self.exited = true;
        }
        if let Some(h) = self.stdout_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
        if thread::panicking() {
            let stderr = self.stderr();
            eprintln!(
                "\n=== Captured pi-slice daemon stderr (pid={}) ===\n{}\n=== End daemon stderr ===\n",
                self.pid,
                if stderr.trim().is_empty() {
                    "<empty>"
                } else {
                    stderr.trim()
                }
            );
        }
    }
}

fn process_is_alive(pid: u32) -> bool {
    // SAFETY: kill(pid, 0) checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    err.raw_os_error() == Some(libc::EPERM)
}

fn current_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

fn run_hook_binary(payload: &str, isolated_data_dir: &Path) -> (String, String, Duration) {
    let start = Instant::now();
    let mut child = Command::new(BIN_PATH)
        .arg("hook")
        .env("PI_SLICE_DATA_DIR", isolated_data_dir)
        .env("PLUGIN_DATA", isolated_data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pi-slice hook");
    {
        let mut stdin = child.stdin.take().expect("hook stdin");
        stdin.write_all(payload.as_bytes()).expect("write hook stdin");
    }
    let out = child.wait_with_output().expect("wait pi-slice hook");
    let elapsed = start.elapsed();
    assert!(
        out.status.success(),
        "pi-slice hook failed: status={} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    (
        String::from_utf8_lossy(&out.stdout).trim().to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        elapsed,
    )
}

// ============================================================================
// Core Gate 1: Stateless `/pi` Micro-Hook
// ============================================================================

#[test]
fn gate_01_stateless_pi_micro_hook() {
    let tmp = std::env::temp_dir().join(format!(
        "pi-slice-e2e-gate1-{}-{}",
        std::process::id(),
        TEST_ENV_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let untouched_data_dir = tmp.join("must-not-be-created");

    // 1. invocationNum > 0, non-/pi, and escaped \/pi must all return `{}` rapidly.
    let ignored_cases = [
        json!({
            "invocationNum": 1,
            "conversationId": "conv-hook-1",
            "cwd": "/tmp/ws",
            "lastUserInput": "/pi review src/main.rs"
        }),
        json!({
            "invocationNum": 0,
            "conversationId": "conv-hook-1",
            "cwd": "/tmp/ws",
            "lastUserInput": "Explain how the MCP server works"
        }),
        json!({
            "invocationNum": 0,
            "conversationId": "conv-hook-1",
            "cwd": "/tmp/ws",
            "lastUserInput": r"\/pi literally escaped slash"
        }),
    ];

    for case in &ignored_cases {
        let (stdout, stderr, elapsed) = run_hook_binary(&case.to_string(), &untouched_data_dir);
        assert_eq!(stdout, "{}", "expected empty JSON for {case}, stderr={stderr}");
        assert!(stderr.is_empty(), "expected clean stderr, got: {stderr}");
        assert!(
            elapsed < Duration::from_secs(1),
            "hook took unexpectedly long: {elapsed:?}"
        );
    }

    // 2. Bare `/pi` (with proto3-omitted invocationNum) emits strict protojson injectSteps -> pi_open.
    let bare_payload = json!({
        "conversationId": "conv-bare-123",
        "workspacePaths": ["/workspace/demo"],
        "lastUserInput": "/pi"
    });
    let (bare_out, bare_err, _) = run_hook_binary(&bare_payload.to_string(), &untouched_data_dir);
    assert!(bare_err.is_empty(), "unexpected hook stderr: {bare_err}");
    let bare_json: Value = serde_json::from_str(&bare_out).expect("valid hook JSON");
    assert_eq!(
        bare_json.as_object().unwrap().len(),
        1,
        "strict protojson must only contain injectSteps: {bare_json}"
    );
    let bare_msg = bare_json["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("injectSteps[0].systemMessage.systemMessage");
    assert!(bare_msg.contains("pi_open"), "missing pi_open: {bare_msg}");
    assert!(
        bare_msg.contains("conv-bare-123"),
        "missing conversation_id: {bare_msg}"
    );
    assert!(
        bare_msg.contains("/workspace/demo"),
        "missing workspace_cwd: {bare_msg}"
    );
    assert!(
        !bare_msg.contains("pi_subagent"),
        "bare /pi should not inject pi_subagent: {bare_msg}"
    );

    // 3. `/pi <task>` injects conversation_id, workspace_cwd, and inlined pi_open + pi_subagent schemas.
    let task_payload = json!({
        "invocationNum": 0,
        "conversationId": "conv-task-456",
        "cwd": "/workspace/project-x",
        "lastUserInput": "/pi Have gemini review server.rs and gpt add tests"
    });
    let (task_out, task_err, _) = run_hook_binary(&task_payload.to_string(), &untouched_data_dir);
    assert!(task_err.is_empty(), "unexpected hook stderr: {task_err}");
    let task_json: Value = serde_json::from_str(&task_out).expect("valid hook JSON");
    assert_eq!(task_json.as_object().unwrap().len(), 1);
    let task_msg = task_json["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("injectSteps[0].systemMessage.systemMessage");
    assert!(task_msg.contains("conv-task-456"));
    assert!(task_msg.contains("/workspace/project-x"));
    assert!(task_msg.contains("pi_open"));
    assert!(task_msg.contains("pi_subagent"));
    assert!(task_msg.contains("tasks"));
    assert!(task_msg.contains("isolated"));

    // Hook must remain 100% stateless: never touches data dir or creates any socket/files.
    assert!(
        !untouched_data_dir.exists(),
        "stateless hook must not create data dir or probe sockets"
    );
}

// ============================================================================
// Core Gate 2: Conversation-Scoped Board Isolation & Restart Persistence
// ============================================================================

#[test]
fn gate_02_conversation_board_isolation_and_restart_persistence() {
    let env = TestEnv::new("gate2");
    let ws = env.workspace_str();

    {
        let mut daemon1 = McpDaemon::start(&env, &[]);

        // Spawn @gemini (reviewer) in conv-A
        let res_a = daemon1.call_tool_structured(
            "pi_subagent",
            json!({
                "conversation_id": "conv-A",
                "workspace_cwd": ws,
                "tasks": [{
                    "task": "Review architecture in conv-A",
                    "role": "reviewer",
                    "model": "google/gemini-2.5-pro"
                }],
                "wait": true
            }),
        );
        assert_eq!(res_a["boardId"], "conv-A");
        assert_eq!(res_a["nodes"][0]["handle"], "gemini");
        assert_eq!(res_a["nodes"][0]["role"], "reviewer");

        // Spawn @gpt (worker) in conv-B
        let res_b = daemon1.call_tool_structured(
            "pi_subagent",
            json!({
                "conversation_id": "conv-B",
                "workspace_cwd": ws,
                "tasks": [{
                    "task": "Implement feature in conv-B",
                    "role": "worker",
                    "model": "openai/gpt-5"
                }],
                "wait": true
            }),
        );
        assert_eq!(res_b["boardId"], "conv-B");
        assert_eq!(res_b["nodes"][0]["handle"], "gpt");
        assert_eq!(res_b["nodes"][0]["role"], "worker");

        // Verify strict isolation via pi_query(query="board")
        let board_a = daemon1.call_tool_structured(
            "pi_query",
            json!({ "conversation_id": "conv-A", "query": "board" }),
        );
        let nodes_a = board_a["board"]["nodes"].as_array().unwrap();
        assert_eq!(nodes_a.len(), 1, "conv-A should have exactly 1 node: {board_a}");
        assert_eq!(nodes_a[0]["handle"], "gemini");

        let board_b = daemon1.call_tool_structured(
            "pi_query",
            json!({ "conversation_id": "conv-B", "query": "board" }),
        );
        let nodes_b = board_b["board"]["nodes"].as_array().unwrap();
        assert_eq!(nodes_b.len(), 1, "conv-B should have exactly 1 node: {board_b}");
        assert_eq!(nodes_b[0]["handle"], "gpt");

        daemon1.shutdown_gracefully();
    }

    // Restart daemon #2 against the exact same PLUGIN_DATA
    let mut daemon2 = McpDaemon::start(&env, &[]);

    let board_a2 = daemon2.call_tool_structured(
        "pi_query",
        json!({ "conversation_id": "conv-A", "query": "board" }),
    );
    let nodes_a2 = board_a2["board"]["nodes"].as_array().unwrap();
    assert_eq!(nodes_a2.len(), 1, "conv-A node must persist across restart");
    assert_eq!(nodes_a2[0]["handle"], "gemini");
    assert_eq!(nodes_a2[0]["role"], "reviewer");
    assert_eq!(
        nodes_a2[0]["status"], "hibernated",
        "reloaded nodes must appear as hibernated: {board_a2}"
    );

    let board_b2 = daemon2.call_tool_structured(
        "pi_query",
        json!({ "conversation_id": "conv-B", "query": "board" }),
    );
    let nodes_b2 = board_b2["board"]["nodes"].as_array().unwrap();
    assert_eq!(nodes_b2.len(), 1, "conv-B node must persist across restart");
    assert_eq!(nodes_b2[0]["handle"], "gpt");
    assert_eq!(nodes_b2[0]["role"], "worker");
    assert_eq!(
        nodes_b2[0]["status"], "hibernated",
        "reloaded nodes must appear as hibernated: {board_b2}"
    );

    daemon2.shutdown_gracefully();
}

// ============================================================================
// Core Gate 3: Pending Board Auto-Claim
// ============================================================================

#[test]
fn gate_03_pending_board_auto_claim() {
    let env = TestEnv::new("gate3");
    let ws = env.workspace_str();
    let mut daemon = McpDaemon::start(&env, &[]);

    // 1. ui_bootstrap without boardId -> creates pending-<hash> board
    let boot = daemon.call_tool_structured(
        "ui_bootstrap",
        json!({ "workspaceCwd": ws, "includeModels": false }),
    );
    let pending_id = boot["board"]["boardId"]
        .as_str()
        .expect("pending boardId")
        .to_string();
    assert!(
        pending_id.starts_with("pending-"),
        "expected pending-... boardId, got {pending_id}"
    );
    assert_eq!(boot["board"]["pending"], true);

    // 2. Spawn a direct write session on the pending board
    let spawned = daemon.call_tool_structured(
        "ui_dispatch",
        json!({
            "action": "spawn_direct",
            "workspaceCwd": ws,
            "prompt": "direct session before pi_open"
        }),
    );
    assert_eq!(spawned["ok"], true, "spawn_direct failed: {spawned}");
    let direct_node_id = spawned["node"]["nodeId"]
        .as_str()
        .expect("direct nodeId")
        .to_string();

    // Wait briefly for the direct session turn to settle and grab current event cursor
    let boot_after_spawn = daemon.call_tool_structured(
        "ui_bootstrap",
        json!({ "boardId": pending_id, "includeModels": false }),
    );
    let cursor_before_claim = boot_after_spawn["eventCursor"].as_u64().unwrap_or(0);

    // 3. Start concurrent ui_events long-poll watching the pending board
    let poll_req_id = daemon.call_tool_async(
        "ui_events",
        json!({
            "boardId": pending_id,
            "cursor": cursor_before_claim,
            "waitMs": 8000
        }),
    );

    // 4. Claim via pi_open(conversation_id: "conv-C", workspace_cwd)
    let open_res = daemon.call_tool_structured(
        "pi_open",
        json!({
            "conversation_id": "conv-C",
            "workspace_cwd": ws
        }),
    );
    assert_eq!(open_res["boardId"], "conv-C");

    // 5. Collect ui_events advancing cursor until board_rebound arrives (just like the real UI event loop)
    let mut all_events: Vec<Value> = Vec::new();
    let poll_raw = daemon.wait_response(poll_req_id, Duration::from_secs(10));
    let mut poll_sc = poll_raw
        .get("structuredContent")
        .cloned()
        .expect("ui_events structuredContent");
    let mut cursor = poll_sc["cursor"].as_u64().unwrap_or(cursor_before_claim);
    if let Some(evs) = poll_sc["events"].as_array() {
        all_events.extend(evs.iter().cloned());
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !all_events.iter().any(|e| e["type"] == "board_rebound") && Instant::now() < deadline {
        poll_sc = daemon.call_tool_structured(
            "ui_events",
            json!({
                "boardId": pending_id,
                "cursor": cursor,
                "waitMs": 1000
            }),
        );
        cursor = poll_sc["cursor"].as_u64().unwrap_or(cursor);
        if let Some(evs) = poll_sc["events"].as_array() {
            all_events.extend(evs.iter().cloned());
        }
    }
    let rebound = all_events
        .iter()
        .find(|e| e["type"] == "board_rebound")
        .unwrap_or_else(|| {
            panic!(
                "expected board_rebound event in ui_events, got: {all_events:?}\nstderr:\n{}",
                daemon.stderr()
            )
        });
    assert_eq!(rebound["oldBoardId"], pending_id);
    assert_eq!(rebound["newBoardId"], "conv-C");
    assert_eq!(rebound["snapshot"]["pending"], false);
    assert!(
        rebound["snapshot"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["nodeId"] == direct_node_id),
        "rebound snapshot should retain the direct session: {rebound}"
    );

    // 6. Verify conv-C board contains the direct session via pi_query
    let conv_c = daemon.call_tool_structured(
        "pi_query",
        json!({ "conversation_id": "conv-C", "query": "board" }),
    );
    let c_nodes = conv_c["board"]["nodes"].as_array().unwrap();
    assert_eq!(c_nodes.len(), 1);
    assert_eq!(c_nodes[0]["nodeId"], direct_node_id);
    assert_eq!(c_nodes[0]["boardId"], "conv-C");
    assert_eq!(c_nodes[0]["parent"]["kind"], "direct");
    assert_eq!(c_nodes[0]["mode"], "write");

    daemon.shutdown_gracefully();
}

// ============================================================================
// Core Gate 4: Pure Family `@handle` & 2-Role Defaults
// ============================================================================

#[test]
fn gate_04_pure_family_handle_and_two_role_defaults() {
    let env = TestEnv::new("gate4");
    let ws = env.workspace_str();
    let mut daemon = McpDaemon::start(&env, &[]);

    // Dispatch 3 tasks:
    // 1) openai/gpt-5 (default role omitted -> reviewer, readonly, high) -> @gpt
    // 2) openai/gpt-5 (role: worker -> write, high) -> @gpt-2
    // 3) google/gemini-2.5-pro (role: reviewer -> readonly, high) -> @gemini
    let res = daemon.call_tool_structured(
        "pi_subagent",
        json!({
            "conversation_id": "conv-handles",
            "workspace_cwd": ws,
            "tasks": [
                {
                    "task": "Review auth flow with gpt",
                    "model": "openai/gpt-5"
                },
                {
                    "task": "Implement patch with second gpt",
                    "role": "worker",
                    "model": "openai/gpt-5"
                },
                {
                    "task": "Audit locks with gemini",
                    "role": "reviewer",
                    "model": "google/gemini-2.5-pro"
                }
            ],
            "wait": true
        }),
    );

    let nodes = res["nodes"].as_array().expect("nodes array");
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0]["handle"], "gpt");
    assert_eq!(nodes[0]["role"], "reviewer");
    assert_eq!(nodes[0]["mode"], "readonly");
    assert_eq!(nodes[0]["thinking"], "high");

    assert_eq!(nodes[1]["handle"], "gpt-2");
    assert_eq!(nodes[1]["role"], "worker");
    assert_eq!(nodes[1]["mode"], "write");
    assert_eq!(nodes[1]["thinking"], "high");

    assert_eq!(nodes[2]["handle"], "gemini");
    assert_eq!(nodes[2]["role"], "reviewer");
    assert_eq!(nodes[2]["mode"], "readonly");
    assert_eq!(nodes[2]["thinking"], "high");

    // Inspect mock `pi` spawn invocation log to verify exact CLI flags!
    let spawns: Vec<Value> = env
        .read_mock_logs()
        .into_iter()
        .filter(|e| e["event"] == "spawn")
        .collect();
    assert_eq!(
        spawns.len(),
        3,
        "expected 3 mock pi spawns, got: {spawns:?}"
    );

    let find_spawn = |handle: &str| {
        spawns
            .iter()
            .find(|s| s["name"] == handle)
            .unwrap_or_else(|| panic!("missing spawn log for handle `{handle}`: {spawns:?}"))
    };

    // Reviewer defaults (`@gpt` and `@gemini`): --no-mcp, --tools read,grep,find,ls,
    // --exclude-tools bash,powershell,edit,write, --thinking high.
    for reviewer_handle in ["gpt", "gemini"] {
        let s = find_spawn(reviewer_handle);
        assert_eq!(s["hasNoMcp"], true, "{reviewer_handle} missing --no-mcp: {s}");
        assert_eq!(
            s["tools"], "read,grep,find,ls",
            "{reviewer_handle} wrong --tools: {s}"
        );
        assert_eq!(
            s["excludeTools"], "bash,powershell,edit,write",
            "{reviewer_handle} wrong --exclude-tools: {s}"
        );
        assert_eq!(
            s["thinking"], "high",
            "{reviewer_handle} wrong --thinking: {s}"
        );
    }

    // Worker defaults (`@gpt-2`): NO --no-mcp, NO --exclude-tools, write mode, --thinking high.
    let worker = find_spawn("gpt-2");
    assert_eq!(worker["hasNoMcp"], false, "worker must not pass --no-mcp: {worker}");
    assert!(worker["tools"].is_null(), "worker must not restrict --tools: {worker}");
    assert!(
        worker["excludeTools"].is_null(),
        "worker must not pass --exclude-tools: {worker}"
    );
    assert_eq!(worker["thinking"], "high", "worker must pass --thinking high: {worker}");
    assert_eq!(worker["envMode"], "write", "worker envMode must be write: {worker}");

    daemon.shutdown_gracefully();
}

// ============================================================================
// Core Gate 5: LRU Hibernation & Transparent `--session` Wake-Up
// ============================================================================

#[test]
fn gate_05_lru_hibernation_and_transparent_session_wakeup() {
    let env = TestEnv::new("gate5");
    let ws = env.workspace_str();
    let mut daemon = McpDaemon::start(&env, &[("PI_SLICE_MAX_WARM", "1")]);

    // 1. Spawn @gemini -> creates real .jsonl session file and settles idle.
    let g_res = daemon.call_tool_structured(
        "pi_subagent",
        json!({
            "conversation_id": "conv-lru",
            "workspace_cwd": ws,
            "tasks": [{
                "task": "first turn for gemini",
                "role": "reviewer",
                "model": "google/gemini-2.5-pro"
            }],
            "wait": true
        }),
    );
    let gemini_session_file = g_res["nodes"][0]["sessionFile"]
        .as_str()
        .expect("gemini must have a real sessionFile")
        .to_string();
    assert!(
        Path::new(&gemini_session_file).is_file(),
        "gemini session .jsonl must exist on disk: {gemini_session_file}"
    );

    // 2. Spawn @gpt with PI_SLICE_MAX_WARM=1 -> evicts @gemini to hibernated while card stays on board!
    let _gpt_res = daemon.call_tool_structured(
        "pi_subagent",
        json!({
            "conversation_id": "conv-lru",
            "workspace_cwd": ws,
            "tasks": [{
                "task": "second node evicting gemini",
                "role": "worker",
                "model": "openai/gpt-5"
            }],
            "wait": true
        }),
    );

    let board = daemon.call_tool_structured(
        "pi_query",
        json!({ "conversation_id": "conv-lru", "query": "board" }),
    );
    let nodes = board["board"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2, "both cards must remain on board: {board}");
    let gemini_card = nodes.iter().find(|n| n["handle"] == "gemini").unwrap();
    assert_eq!(
        gemini_card["status"], "hibernated",
        "@gemini must be hibernated after LRU eviction: {gemini_card}"
    );

    // 3. Call pi_interact(target="@gemini", action="send", message="follow-up")
    let wake_raw = daemon.call_tool(
        "pi_interact",
        json!({
            "conversation_id": "conv-lru",
            "target": "@gemini",
            "action": "send",
            "message": "follow-up",
            "wait": true
        }),
    );
    let wake_text = wake_raw["content"][0]["text"].as_str().unwrap();
    assert!(
        wake_text.contains("follow-up"),
        "expected follow-up completion text, got: {wake_text}"
    );
    assert!(
        wake_text.contains("session=true"),
        "expected respawned mock pi to confirm --session flag, got: {wake_text}"
    );

    // 4. Verify mock pi spawn log proves `@gemini` was respawned with `--session <jsonl_path>`!
    let gemini_spawns: Vec<Value> = env
        .read_mock_logs()
        .into_iter()
        .filter(|e| e["event"] == "spawn" && e["name"] == "gemini")
        .collect();
    assert_eq!(
        gemini_spawns.len(),
        2,
        "expected 2 spawns for @gemini (initial + wake-up): {gemini_spawns:?}"
    );
    assert_eq!(gemini_spawns[0]["hasSessionIdFlag"], true);
    assert_eq!(gemini_spawns[0]["hasSessionFlag"], false);
    assert_eq!(gemini_spawns[1]["hasSessionFlag"], true);
    let expected_canon = fs::canonicalize(&gemini_session_file)
        .unwrap_or_else(|_| PathBuf::from(&gemini_session_file))
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        gemini_spawns[1]["sessionFile"].as_str().unwrap(),
        expected_canon,
        "respawned @gemini must pass exact --session <jsonl_path>"
    );

    daemon.shutdown_gracefully();
}

// ============================================================================
// Core Gate 6: Optional `isolated: true` Git Worktree
// ============================================================================

#[test]
fn gate_06_isolated_git_worktree_lifecycle() {
    let env = TestEnv::new("gate6");
    env.init_git_repo();
    let ws = env.workspace_str();
    let mut daemon = McpDaemon::start(&env, &[]);

    // Spawn 2 parallel isolated write workers editing both a shared tracked file (README.md)
    // and unique files inside their own worktrees.
    let raw = daemon.call_tool(
        "pi_subagent",
        json!({
            "conversation_id": "conv-wt",
            "workspace_cwd": ws,
            "tasks": [
                {
                    "task": "EDIT_FILES README.md=# E2E Repo\nfrom-worker-a|worker_a.txt=alpha-body",
                    "role": "worker",
                    "model": "openai/gpt-5",
                    "isolated": true
                },
                {
                    "task": "EDIT_FILES README.md=# E2E Repo\nfrom-worker-b|worker_b.txt=beta-body",
                    "role": "worker",
                    "model": "google/gemini-2.5-pro",
                    "isolated": true
                }
            ],
            "wait": true
        }),
    );
    let return_text = raw["content"][0]["text"].as_str().unwrap();
    let sc = &raw["structuredContent"];
    let nodes = sc["nodes"].as_array().expect("nodes array");
    assert_eq!(nodes.len(), 2);

    let wt_a_path = nodes[0]["worktree"]["path"]
        .as_str()
        .expect("node 0 worktree.path")
        .to_string();
    let wt_a_branch = nodes[0]["worktree"]["branch"]
        .as_str()
        .expect("node 0 worktree.branch")
        .to_string();
    let wt_b_path = nodes[1]["worktree"]["path"]
        .as_str()
        .expect("node 1 worktree.path")
        .to_string();
    let wt_b_branch = nodes[1]["worktree"]["branch"]
        .as_str()
        .expect("node 1 worktree.branch")
        .to_string();

    assert_ne!(wt_a_path, wt_b_path, "worktree dirs must be distinct");
    assert_ne!(wt_a_branch, wt_b_branch, "worktree branches must be distinct");
    assert!(wt_a_branch.starts_with("pi-slice/"));
    assert!(wt_b_branch.starts_with("pi-slice/"));
    assert!(Path::new(&wt_a_path).is_dir());
    assert!(Path::new(&wt_b_path).is_dir());

    // Main repo MUST remain completely clean!
    let main_status = Command::new("git")
        .arg("-C")
        .arg(&env.workspace_dir)
        .args(["status", "--porcelain"])
        .output()
        .expect("git status");
    assert!(
        String::from_utf8_lossy(&main_status.stdout).trim().is_empty(),
        "main repo must remain clean, got: {}",
        String::from_utf8_lossy(&main_status.stdout)
    );
    let main_readme = fs::read_to_string(env.workspace_dir.join("README.md")).unwrap();
    assert!(main_readme.contains("initial-content"));

    // Verify independent touchedFiles and diffStat on summaries & return text
    let touched_a: Vec<&str> = nodes[0]["touchedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let touched_b: Vec<&str> = nodes[1]["touchedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(touched_a.contains(&"worker_a.txt"), "touched_a={touched_a:?}");
    assert!(!touched_a.contains(&"worker_b.txt"), "touched_a={touched_a:?}");
    assert!(touched_b.contains(&"worker_b.txt"), "touched_b={touched_b:?}");
    assert!(!touched_b.contains(&"worker_a.txt"), "touched_b={touched_b:?}");

    assert!(
        nodes[0]["diffStat"]
            .as_str()
            .is_some_and(|s| !s.contains('\n') && s.contains("2 files") && s.contains('+')),
        "missing compact diffStat on node 0: {}",
        nodes[0]
    );
    assert!(
        nodes[1]["diffStat"]
            .as_str()
            .is_some_and(|s| !s.contains('\n') && s.contains("2 files") && s.contains('+')),
        "missing compact diffStat on node 1: {}",
        nodes[1]
    );
    assert!(return_text.contains(&wt_a_branch), "return text missing branch A: {return_text}");
    assert!(return_text.contains(&wt_b_branch), "return text missing branch B: {return_text}");
    assert!(return_text.contains("worker_a.txt"), "return text missing worker_a.txt: {return_text}");
    assert!(return_text.contains("worker_b.txt"), "return text missing worker_b.txt: {return_text}");
    assert!(return_text.contains("Diff stat:"), "return text missing Diff stat: {return_text}");

    // Delete both nodes via ui_dispatch(delete_node) and verify clean worktree + branch removal
    for node in nodes {
        let nid = node["nodeId"].as_str().unwrap();
        let del = daemon.call_tool_structured(
            "ui_dispatch",
            json!({
                "action": "delete_node",
                "boardId": "conv-wt",
                "nodeId": nid
            }),
        );
        assert_eq!(del["ok"], true, "delete_node failed: {del}");
    }

    assert!(!Path::new(&wt_a_path).exists(), "worktree A dir still exists");
    assert!(!Path::new(&wt_b_path).exists(), "worktree B dir still exists");

    for branch in [&wt_a_branch, &wt_b_branch] {
        let ref_check = Command::new("git")
            .arg("-C")
            .arg(&env.workspace_dir)
            .args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")])
            .status()
            .expect("git show-ref");
        assert!(
            !ref_check.success(),
            "branch {branch} should have been cleaned up"
        );
    }

    daemon.shutdown_gracefully();
}

// ============================================================================
// Core Gate 7: Route A `context_from` & Route B `peer_bridge.mjs` + `max_peer_hops = 4`
// ============================================================================

#[test]
fn gate_07_route_a_context_from_and_route_b_peer_bridge_hop_guard() {
    let env = TestEnv::new("gate7");
    let ws = env.workspace_str();

    // ---- Part 1: Route A `context_from` + Route B `subagent_spawn` & depth=1 rejection ----
    {
        let mut daemon = McpDaemon::start(&env, &[]);

        // 1A. Spawn upstream @gemini reviewer
        let up = daemon.call_tool_structured(
            "pi_subagent",
            json!({
                "conversation_id": "conv-peer",
                "workspace_cwd": ws,
                "tasks": [{
                    "task": "UPSTREAM_FINDING_ALPHA_42",
                    "role": "reviewer",
                    "model": "google/gemini-2.5-pro"
                }],
                "wait": true
            }),
        );
        assert_eq!(up["nodes"][0]["handle"], "gemini");

        // 1B. Spawn downstream @gpt worker with context_from: ["@gemini"]
        let down = daemon.call_tool_structured(
            "pi_subagent",
            json!({
                "conversation_id": "conv-peer",
                "workspace_cwd": ws,
                "tasks": [{
                    "task": "Apply upstream guidance",
                    "role": "worker",
                    "model": "openai/gpt-5",
                    "context_from": ["@gemini"]
                }],
                "wait": true
            }),
        );
        assert_eq!(down["nodes"][0]["handle"], "gpt");

        // Verify mock `pi` for @gpt actually received @gemini's upstream conclusion in its prompt!
        let gpt_prompts: Vec<Value> = env
            .read_mock_logs()
            .into_iter()
            .filter(|e| e["event"] == "prompt" && e["name"] == "gpt")
            .collect();
        assert!(
            gpt_prompts.iter().any(|p| {
                let m = p["message"].as_str().unwrap_or("");
                m.contains("[Upstream context from @gemini]")
                    && m.contains("UPSTREAM_FINDING_ALPHA_42")
            }),
            "downstream @gpt prompt missing Route A upstream context: {gpt_prompts:?}"
        );

        // Verify context_relay PeerEdge exists on the board
        let board_snap = daemon.call_tool_structured(
            "pi_query",
            json!({ "conversation_id": "conv-peer", "query": "board" }),
        );
        let edges = board_snap["board"]["edges"].as_array().unwrap();
        assert!(
            edges.iter().any(|e| {
                e["kind"] == "context_relay"
                    && e["fromHandle"] == "gemini"
                    && e["toHandle"] == "gpt"
            }),
            "expected context_relay PeerEdge on board: {edges:?}"
        );

        // 2. Route B: Spawn direct depth=0 write node via ui_dispatch(spawn_direct) that executes
        //    materialized `peer_bridge.mjs` via Node:
        //    - verifies all 5 tools are registered (peer_list, peer_read, peer_send, subagent_spawn, subagent_wait)
        //    - calls subagent_spawn to create a depth=1 child on the same board
        //    - the depth=1 child verifies peer_bridge.mjs registers ONLY 3 tools (omitting subagent_spawn)
        //      AND verifies raw Unix socket `subagent_spawn` is REJECTED by PeerBridgeServer!
        let direct = daemon.call_tool_structured(
            "ui_dispatch",
            json!({
                "action": "spawn_direct",
                "boardId": "conv-peer",
                "workspaceCwd": ws,
                "mode": "write",
                "model": "anthropic/claude-sonnet-4-5",
                "prompt": "PEER_SPAWN_AND_CHECK_CHILD"
            }),
        );
        assert_eq!(direct["ok"], true, "spawn_direct failed: {direct}");
        let direct_id = direct["node"]["nodeId"].as_str().unwrap().to_string();
        let direct_handle = direct["node"]["handle"].as_str().unwrap().to_string();

        // Wait for direct node (which internally awaits its spawned depth=1 child)
        let waited = daemon.call_tool(
            "pi_wait",
            json!({
                "conversation_id": "conv-peer",
                "targets": [direct_id],
                "timeout_seconds": 30
            }),
        );
        let waited_text = waited["content"][0]["text"].as_str().unwrap();

        // Verify parent had all 5 tools registered
        let expected_five = [
            "peer_list",
            "peer_read",
            "peer_send",
            "subagent_spawn",
            "subagent_wait",
        ];
        for tool_name in expected_five {
            assert!(
                waited_text.contains(tool_name),
                "depth=0 write node missing tool `{tool_name}` in result: {waited_text}"
            );
        }

        // Inspect board to find the spawned depth=1 child!
        let board_after = daemon.call_tool_structured(
            "pi_query",
            json!({ "conversation_id": "conv-peer", "query": "board" }),
        );
        let all_nodes = board_after["board"]["nodes"].as_array().unwrap();
        let child_node = all_nodes
            .iter()
            .find(|n| n["depth"] == 1 && n["parent"]["kind"] == "node")
            .unwrap_or_else(|| {
                panic!(
                    "expected depth=1 child node on board after subagent_spawn: {board_after}\nwaited={waited_text}"
                )
            });
        assert_eq!(child_node["parent"]["id"], direct_id);

        // Inspect child's output via pi_query(inspect) to assert BOTH client gating & server rejection
        let child_inspect = daemon.call_tool(
            "pi_query",
            json!({
                "conversation_id": "conv-peer",
                "query": "inspect",
                "target": child_node["nodeId"].as_str().unwrap()
            }),
        );
        let child_text = child_inspect["content"][0]["text"].as_str().unwrap();
        assert!(
            child_text.contains(r#""childTools":["peer_list","peer_read","peer_send"]"#),
            "depth=1 child should only register 3 peer tools: {child_text}"
        );
        assert!(
            child_text.contains(r#""ok":false"#)
                && child_text.contains("exceeds max_depth (1)"),
            "depth=1 child subagent_spawn must be rejected by server: {child_text}"
        );

        // Ensure @claude (direct) settled before shutdown for Part 2
        let _ = direct_handle;
        daemon.shutdown_gracefully();
    }

    // ---- Part 2: Restart daemon so peers start Hibernated -> test peer_send wake-up + ping-pong hop 4 ----
    {
        let mut daemon2 = McpDaemon::start(&env, &[]);

        // Confirm @gemini and @gpt are both hibernated after restart
        let board_cold = daemon2.call_tool_structured(
            "pi_query",
            json!({ "conversation_id": "conv-peer", "query": "board" }),
        );
        let cold_nodes = board_cold["board"]["nodes"].as_array().unwrap();
        let cold_gemini = cold_nodes.iter().find(|n| n["handle"] == "gemini").unwrap();
        let cold_gpt = cold_nodes.iter().find(|n| n["handle"] == "gpt").unwrap();
        assert_eq!(cold_gemini["status"], "hibernated");
        assert_eq!(cold_gpt["status"], "hibernated");

        // 3A. Wake @gpt and have it call peer_send("@gemini", "hello-wake-peer") via peer_bridge.mjs
        //     This MUST transparently wake hibernated @gemini, return its reply, and record PeerEdge(kind="peer_send")!
        let peer_send_res = daemon2.call_tool(
            "pi_interact",
            json!({
                "conversation_id": "conv-peer",
                "target": "@gpt",
                "action": "send",
                "message": "PEER_SEND @gemini hello-wake-peer",
                "wait": true,
                "timeout_seconds": 30
            }),
        );
        let ps_text = peer_send_res["content"][0]["text"].as_str().unwrap();
        assert!(
            ps_text.contains("PEER_SEND_DONE:") && ps_text.contains("hello-wake-peer"),
            "peer_send did not wake @gemini and return its reply: {ps_text}"
        );
        assert!(
            ps_text.contains("session=true"),
            "woken @gemini should have resumed via --session: {ps_text}"
        );

        let board_edges = daemon2.call_tool_structured(
            "pi_query",
            json!({ "conversation_id": "conv-peer", "query": "board" }),
        );
        let edges = board_edges["board"]["edges"].as_array().unwrap();
        assert!(
            edges.iter().any(|e| {
                e["kind"] == "peer_send"
                    && e["fromHandle"] == "gpt"
                    && e["toHandle"] == "gemini"
            }),
            "expected PeerEdge(kind='peer_send') from gpt -> gemini: {edges:?}"
        );

        // 3B. Synthetic ping-pong loop between @gpt and @gemini -> must terminate cleanly at hop 4
        //     with `max_peer_hops (4)`!
        let ping_res = daemon2.call_tool(
            "pi_interact",
            json!({
                "conversation_id": "conv-peer",
                "target": "@gpt",
                "action": "send",
                "message": "PEER_PINGPONG_START @gemini",
                "wait": true,
                "timeout_seconds": 30
            }),
        );
        let ping_text = ping_res["content"][0]["text"].as_str().unwrap();
        assert!(
            ping_text.contains("max_peer_hops (4)"),
            "expected ping-pong loop to terminate cleanly with `max_peer_hops (4)`, got: {ping_text}"
        );

        // Wait for @gemini to also finish unwinding cleanly
        let wait_gem = daemon2.call_tool(
            "pi_wait",
            json!({
                "conversation_id": "conv-peer",
                "targets": ["@gemini"],
                "timeout_seconds": 20
            }),
        );
        assert_eq!(
            wait_gem["structuredContent"]["nodes"][0]["status"], "idle",
            "@gemini should unwind cleanly to idle: {wait_gem}"
        );

        // Confirm mock logs actually observed hops 1..=4 before termination!
        let logs = env.read_mock_logs();
        let bounce_messages: Vec<&str> = logs
            .iter()
            .filter_map(|e| e["message"].as_str())
            .filter(|m| m.contains("PINGPONG_BOUNCE"))
            .collect();
        for hop in 1..=4 {
            let marker = format!("(hop {hop}/4)");
            assert!(
                bounce_messages.iter().any(|m| m.contains(&marker)),
                "expected to observe {marker} during ping-pong; saw: {bounce_messages:?}"
            );
        }

        daemon2.shutdown_gracefully();
    }
}

// ============================================================================
// Core Gate 8: History `Fork` vs `Adopt`
// ============================================================================

#[test]
fn gate_08_history_fork_vs_adopt() {
    let env = TestEnv::new("gate8");
    let ws = env.workspace_str();

    // Seed an external .jsonl v2 branched session file inside temp PI_SESSIONS_DIR
    let ext_path = env.sessions_dir.join("external-branched-v2.jsonl");
    let seeded_lines = [
        json!({
            "type": "session",
            "id": "ext-orig-session-001",
            "cwd": "/tmp/original-project",
            "timestamp": "2026-02-01T12:00:00Z"
        }),
        json!({
            "type": "model_change",
            "id": "e1",
            "parentId": Value::Null,
            "provider": "google",
            "modelId": "gemini-2.5-pro",
            "timestamp": "2026-02-01T12:00:01Z"
        }),
        json!({
            "type": "message",
            "id": "e2",
            "parentId": "e1",
            "timestamp": "2026-02-01T12:00:02Z",
            "message": { "role": "user", "content": "Investigate memory usage" }
        }),
        // Abandoned dead branch off e2
        json!({
            "type": "message",
            "id": "e3-dead",
            "parentId": "e2",
            "timestamp": "2026-02-01T12:00:03Z",
            "message": {
                "role": "assistant",
                "content": [{ "type": "text", "text": "DEAD_BRANCH_ABANDONED_TEXT" }]
            }
        }),
        // Active branch off e2
        json!({
            "type": "message",
            "id": "e3-live",
            "parentId": "e2",
            "timestamp": "2026-02-01T12:00:04Z",
            "message": {
                "role": "assistant",
                "content": [{ "type": "text", "text": "ACTIVE_BRANCH_FINDING_99" }]
            }
        }),
        json!({
            "type": "message",
            "id": "e4-live",
            "parentId": "e3-live",
            "timestamp": "2026-02-01T12:00:05Z",
            "message": { "role": "user", "content": "Active branch follow-up question" }
        }),
    ];
    let original_content = seeded_lines
        .iter()
        .map(|v| serde_json::to_string(v).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&ext_path, &original_content).expect("seed external v2 session");
    let original_bytes = fs::read(&ext_path).unwrap();
    let ext_path_str = ext_path.to_string_lossy().into_owned();

    let mut daemon = McpDaemon::start(&env, &[]);

    // 1. list_history
    let list_res = daemon.call_tool_structured(
        "ui_dispatch",
        json!({ "action": "list_history", "limit": 20 }),
    );
    assert_eq!(list_res["ok"], true);
    let history = list_res["history"].as_array().expect("history array");
    assert!(
        history
            .iter()
            .any(|h| h["sessionId"] == "ext-orig-session-001" && h["filePath"] == ext_path_str),
        "seeded session missing from list_history: {list_res}"
    );

    // 2. preview_history -> must reconstruct active branch only (no dead branch!)
    let preview_res = daemon.call_tool_structured(
        "ui_dispatch",
        json!({ "action": "preview_history", "filePath": ext_path_str }),
    );
    assert_eq!(preview_res["ok"], true);
    let preview_serialized = serde_json::to_string(&preview_res["preview"]).unwrap();
    assert!(
        preview_serialized.contains("ACTIVE_BRANCH_FINDING_99"),
        "active branch missing from preview: {preview_serialized}"
    );
    assert!(
        preview_serialized.contains("Active branch follow-up question"),
        "tip entry missing from preview: {preview_serialized}"
    );
    assert!(
        !preview_serialized.contains("DEAD_BRANCH_ABANDONED_TEXT"),
        "dead branch leaked into active branch preview: {preview_serialized}"
    );

    // Ensure board exists for conv-hist
    let _ = daemon.call_tool_structured(
        "pi_open",
        json!({ "conversation_id": "conv-hist", "workspace_cwd": ws }),
    );

    // 3. Pull via Fork -> new .jsonl with fresh UUIDv7 header; source file bytes untouched!
    let fork_res = daemon.call_tool_structured(
        "ui_dispatch",
        json!({
            "action": "pull_history",
            "boardId": "conv-hist",
            "workspaceCwd": ws,
            "filePath": ext_path_str,
            "mode": "fork"
        }),
    );
    assert_eq!(fork_res["ok"], true, "fork failed: {fork_res}");
    let forked_file = fork_res["node"]["sessionFile"]
        .as_str()
        .expect("forked sessionFile")
        .to_string();
    let forked_sid = fork_res["node"]["sessionId"]
        .as_str()
        .expect("forked sessionId")
        .to_string();
    assert_ne!(forked_file, ext_path_str, "fork must create a distinct .jsonl file");
    assert_ne!(forked_sid, "ext-orig-session-001", "fork must allocate a fresh UUIDv7");
    assert!(Path::new(&forked_file).is_file(), "forked file must exist on disk");

    // Verify fresh UUIDv7 header on line 1 of forked file
    let forked_raw = fs::read_to_string(&forked_file).unwrap();
    let first_line = forked_raw.lines().next().expect("forked line 1");
    let hdr: Value = serde_json::from_str(first_line).expect("forked header JSON");
    let hdr_id = hdr["id"].as_str().unwrap();
    assert_eq!(hdr_id, forked_sid);
    let parts: Vec<&str> = hdr_id.split('-').collect();
    assert_eq!(parts.len(), 5, "expected UUIDv7 format, got: {hdr_id}");
    assert!(
        parts[2].starts_with('7'),
        "expected UUIDv7 version nibble 7, got: {hdr_id}"
    );
    assert_eq!(hdr["cwd"], ws);

    // Source file MUST remain byte-for-byte untouched!
    let after_fork_bytes = fs::read(&ext_path).unwrap();
    assert_eq!(
        original_bytes, after_fork_bytes,
        "Fork must never mutate the source .jsonl file"
    );

    // 4. Pull via Adopt -> binds original file path directly!
    let adopt_res = daemon.call_tool_structured(
        "ui_dispatch",
        json!({
            "action": "pull_history",
            "boardId": "conv-hist",
            "workspaceCwd": ws,
            "filePath": ext_path_str,
            "mode": "adopt"
        }),
    );
    assert_eq!(adopt_res["ok"], true, "adopt failed: {adopt_res}");
    assert_eq!(adopt_res["node"]["sessionFile"], ext_path_str);
    assert_eq!(adopt_res["node"]["sessionId"], "ext-orig-session-001");

    daemon.shutdown_gracefully();
}

// ============================================================================
// Core Gate 9: Parallel Shutdown `<2.5s`, Zero Orphans & Artifact Budgets
// ============================================================================

#[test]
fn gate_09_parallel_shutdown_zero_orphans_and_artifact_budgets() {
    let env = TestEnv::new("gate9");
    let ws = env.workspace_str();

    // 1. Artifact budget check on dist/app.html (< 1 MiB)
    let app_html_path = manifest_dir().join("dist").join("app.html");
    let app_html_meta = fs::metadata(&app_html_path)
        .unwrap_or_else(|e| panic!("dist/app.html missing at {}: {e}", app_html_path.display()));
    assert!(
        app_html_meta.len() > 0 && app_html_meta.len() < 1024 * 1024,
        "dist/app.html size {} bytes exceeds 1 MiB budget",
        app_html_meta.len()
    );

    let mut daemon = McpDaemon::start(&env, &[("PI_SLICE_MAX_WARM", "6")]);
    let daemon_pid = daemon.pid;

    // 2. Verify resources/list & resources/read("ui://pi-slice/app.html" + "ui://pi-slice/inline.html")
    let res_list = daemon.request("resources/list", json!({}));
    let res_items = res_list["resources"].as_array().expect("resources array");
    assert_eq!(res_items.len(), 2, "expected app.html and inline.html resources: {res_list}");

    let res_read = daemon.request(
        "resources/read",
        json!({ "uri": "ui://pi-slice/app.html" }),
    );
    let content = &res_read["contents"][0];
    assert_eq!(content["uri"], "ui://pi-slice/app.html");
    assert_eq!(content["mimeType"], "text/html;profile=mcp-app");
    assert_eq!(content["_meta"]["ui"]["prefersBorder"], false);
    let html_text = content["text"].as_str().expect("resource HTML text");
    assert!(
        html_text.len() < 1024 * 1024 && html_text.contains("<html"),
        "embedded app.html invalid or exceeds 1 MiB (len={})",
        html_text.len()
    );

    let inline_read = daemon.request(
        "resources/read",
        json!({ "uri": "ui://pi-slice/inline.html" }),
    );
    let inline_content = &inline_read["contents"][0];
    assert_eq!(inline_content["uri"], "ui://pi-slice/inline.html");
    assert_eq!(inline_content["mimeType"], "text/html;profile=mcp-app");
    assert_eq!(inline_content["_meta"]["ui"]["prefersBorder"], false);
    assert_eq!(
        inline_content["_meta"]["com.google.antigravity/ui"]["scrollable"],
        false
    );
    let inline_html = inline_content["text"].as_str().expect("inline HTML text");
    assert!(
        inline_html.len() < 512 * 1024 && inline_html.contains("<html"),
        "embedded inline.html invalid or exceeds 512 KiB (len={})",
        inline_html.len()
    );

    // 3. Spawn 4 parallel long-running mock `pi` children:
    //    2 ignore stdin EOF until SIGTERM; 2 ignore BOTH stdin EOF & SIGTERM until SIGKILL!
    let _spawned = daemon.call_tool_structured(
        "pi_subagent",
        json!({
            "conversation_id": "conv-shutdown",
            "workspace_cwd": ws,
            "tasks": [
                { "task": "SLEEP_IGNORE_EOF", "role": "reviewer", "model": "google/gemini-2.5-pro" },
                { "task": "SLEEP_IGNORE_EOF", "role": "reviewer", "model": "openai/gpt-5" },
                { "task": "SLEEP_IGNORE_SIGTERM", "role": "worker", "model": "anthropic/claude-sonnet-4-5" },
                { "task": "SLEEP_IGNORE_SIGTERM", "role": "worker", "model": "openai/gpt-5" }
            ],
            "wait": false
        }),
    );

    // Wait until all 4 child PIDs are recorded and confirmed running
    let deadline = Instant::now() + Duration::from_secs(10);
    let child_pids = loop {
        let pids = env.read_mock_pids();
        if pids.len() >= 4 {
            break pids;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for 4 mock children to spawn (got {}): stderr:\n{}",
            pids.len(),
            daemon.stderr()
        );
        thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(child_pids.len(), 4);
    for &pid in &child_pids {
        assert!(
            process_is_alive(pid),
            "mock child pid={pid} should be alive before shutdown"
        );
    }

    let primary_sock = PathBuf::from(format!("/tmp/ps-{}/p-{daemon_pid}.sock", current_uid()));
    let fallback_sock = env.data_dir.join("run").join(format!("p-{daemon_pid}.sock"));
    assert!(
        primary_sock.exists() || fallback_sock.exists(),
        "expected peer bridge socket to exist while daemon is running (checked {} and {})",
        primary_sock.display(),
        fallback_sock.display()
    );

    // 4. Send SIGTERM to daemon and assert parallel exit in < 2.5s!
    let t0 = Instant::now();
    daemon.send_sigterm();
    let _status = daemon.wait_exit(Duration::from_millis(2500));
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(2500),
        "daemon shutdown exceeded 2.5s budget: {elapsed:?}\nstderr:\n{}",
        daemon.stderr()
    );

    // Give kernel a brief moment to finalize process table reaping
    thread::sleep(Duration::from_millis(80));

    // 5. Assert ZERO orphan mock children survive!
    for &pid in &child_pids {
        assert!(
            !process_is_alive(pid),
            "orphan mock child survived daemon shutdown: pid={pid}"
        );
    }

    // 6. Assert ZERO `.sock` files remain for this daemon!
    assert!(
        !primary_sock.exists(),
        "stale primary peer socket left behind: {}",
        primary_sock.display()
    );
    assert!(
        !fallback_sock.exists(),
        "stale fallback peer socket left behind: {}",
        fallback_sock.display()
    );
    let run_dir = env.data_dir.join("run");
    if run_dir.exists() {
        for entry in fs::read_dir(&run_dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.ends_with(".sock"),
                "unexpected lingering .sock file in run dir: {name}"
            );
        }
    }
}

// ============================================================================
// Core Gate 10: MCP Schema Metadata, UI Signal Isolation & Delegated Controls
// ============================================================================

#[test]
fn gate_10_mcp_schema_metadata_signal_isolation_and_delegated_controls() {
    let env = TestEnv::new("gate10");
    let mut daemon = McpDaemon::start(&env, &[]);

    // 1. Verify exact MCP tools/list metadata
    let tools_res = daemon.request("tools/list", json!({}));
    let tools = tools_res["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 8, "expected exactly 5 model + 3 app tools: {tools_res}");

    let names: HashSet<&str> = tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    let expected_model = ["pi_open", "pi_subagent", "pi_interact", "pi_wait", "pi_query"];
    let expected_app = ["ui_bootstrap", "ui_events", "ui_dispatch"];
    for n in expected_model.iter().chain(expected_app.iter()) {
        assert!(names.contains(n), "missing tool `{n}` in tools/list");
    }

    // Verify pi_open annotations & SEP-1865 / Antigravity entrypoints metadata
    let pi_open = tools.iter().find(|t| t["name"] == "pi_open").unwrap();
    assert_eq!(pi_open["annotations"]["readOnlyHint"], true);
    assert_eq!(pi_open["_meta"]["ui"]["resourceUri"], "ui://pi-slice/app.html");
    let entrypoints = pi_open["_meta"]["com.google.antigravity/ui"]["entrypoints"]
        .as_array()
        .expect("pi_open entrypoints");
    let aux = entrypoints
        .iter()
        .find(|e| e["type"] == "aux_pane")
        .expect("aux_pane entrypoint");
    assert_eq!(aux["hideFloatingComposer"], true);
    assert!(
        entrypoints.iter().any(|e| e["type"] == "global"),
        "missing global entrypoint: {entrypoints:?}"
    );

    // Verify pi_subagent & pi_wait attach the inline steps card resource without side_pane entrypoints
    for inline_tool_name in ["pi_subagent", "pi_wait"] {
        let t = tools.iter().find(|t| t["name"] == inline_tool_name).unwrap();
        assert_eq!(
            t["_meta"]["ui"]["resourceUri"],
            "ui://pi-slice/inline.html",
            "tool `{inline_tool_name}` must point to inline.html: {t}"
        );
        assert!(
            t["_meta"].get("com.google.antigravity/ui").is_none(),
            "inline tool `{inline_tool_name}` should not claim side_pane entrypoints: {t}"
        );
    }

    // Verify all 3 app-only tools declare _meta.ui.visibility == ["app"]
    for app_tool_name in expected_app {
        let t = tools.iter().find(|t| t["name"] == app_tool_name).unwrap();
        assert_eq!(
            t["_meta"]["ui"]["visibility"],
            json!(["app"]),
            "tool `{app_tool_name}` must be app-only: {t}"
        );
    }

    daemon.shutdown_gracefully();

    // 2. Deterministic Node + esbuild runtime check:
    //    - `applyItemDelta` mutates ONLY target node's stream signal (0 subscriber fires on
    //      sibling stream signals, sibling summary signals, or `nodeOrder`).
    //    - `MarkdownBlock` generates `.code-copy-btn`, `.code-wrap-btn`, `.md-file-code[data-file-ref]`,
    //      and `a[data-external-href]`, and `DetailView` wires single-root delegated click/keydown
    //      handlers for all 4 controls cleanly.
    let node_bin = resolve_node_bin();
    let repo_dir = manifest_dir();
    let check_entry = env.root.join("gate10_ui_check.ts");
    let check_bundle = env.root.join("gate10_ui_check.mjs");

    let check_ts = format!(
        r#"
import {{ effect }} from "{repo}/node_modules/@preact/signals/dist/signals.mjs";
import {{
  applyBoardEvents,
  applyBoardSnapshot,
  getNodeSignal,
  nodeOrder,
}} from "{repo}/web/src/store/board.ts";
import {{
  applyItemDelta,
  getNodeStreamSignal,
}} from "{repo}/web/src/store/streams.ts";
import {{
  detectFileReference,
  renderMarkdownToHtml,
}} from "{repo}/web/src/views/MarkdownBlock.tsx";

function assert(cond: unknown, msg: string): void {{
  if (!cond) {{
    throw new Error("Gate 10 UI assertion failed: " + msg);
  }}
}}

// ---- A. Two-level signal isolation check ----
const now = Date.now();
const makeNode = (nodeId: string, handle: string) => ({{
  nodeId,
  boardId: "conv-ui",
  handle,
  handleLocked: false,
  title: handle,
  taskBrief: "task",
  parent: {{ kind: "agy" as const }},
  depth: 0,
  role: "reviewer" as const,
  mode: "readonly" as const,
  brand: "gemini" as const,
  model: "google/gemini-2.5-pro",
  thinking: "high" as const,
  cwd: "/tmp/ws",
  worktree: null,
  sessionId: "sid-" + nodeId,
  sessionFile: null,
  status: "running" as const,
  dockedToAgy: false,
  activity: {{ kind: "thinking" as const, summary: "Thinking", updatedAt: now }},
  conclusionPreview: null,
  touchedFiles: [],
  diffStat: null,
  interventions: [],
  contextFrom: [],
  startedAt: now,
  createdAt: now,
  updatedAt: now,
  tokenTotal: 0,
  contextPct: null,
  decodeTps: null,
  lastError: null,
}});

applyBoardSnapshot({{
  boardId: "conv-ui",
  workspaceCwd: "/tmp/ws",
  pending: false,
  title: "UI Check",
  nodes: [makeNode("node-a", "gemini"), makeNode("node-b", "gpt")],
  edges: [],
  createdAt: now,
  updatedAt: now,
  revision: 1,
}});

let streamAFires = 0;
let streamBFires = 0;
let orderFires = 0;
let summaryAFires = 0;
let summaryBFires = 0;

const disposeA = effect(() => {{ void getNodeStreamSignal("node-a").value; streamAFires++; }});
const disposeB = effect(() => {{ void getNodeStreamSignal("node-b").value; streamBFires++; }});
const disposeOrder = effect(() => {{ void nodeOrder.value; orderFires++; }});
const disposeSumA = effect(() => {{ void getNodeSignal("node-a").value; summaryAFires++; }});
const disposeSumB = effect(() => {{ void getNodeSignal("node-b").value; summaryBFires++; }});

// Reset counts after initial effect registration
streamAFires = 0;
streamBFires = 0;
orderFires = 0;
summaryAFires = 0;
summaryBFires = 0;

applyItemDelta("node-a", "item-1", 0, "text", "Hello ", 1);
applyItemDelta("node-a", "item-1", 0, "text", "world!", 2);
applyBoardEvents([
  {{
    type: "item_delta",
    boardId: "conv-ui",
    nodeId: "node-a",
    itemId: "item-1",
    blockIndex: 0,
    field: "text",
    delta: " From board event.",
    revision: 3,
  }},
]);

assert(streamAFires === 3, `expected 3 fires on target stream A, got ${{streamAFires}}`);
assert(streamBFires === 0, `expected 0 fires on sibling stream B, got ${{streamBFires}}`);
assert(orderFires === 0, `expected 0 fires on nodeOrder, got ${{orderFires}}`);
assert(summaryAFires === 0, `expected 0 fires on summary A, got ${{summaryAFires}}`);
assert(summaryBFires === 0, `expected 0 fires on summary B, got ${{summaryBFires}}`);

const streamA = getNodeStreamSignal("node-a").peek();
assert(streamA && streamA.items.length === 1, "expected 1 item in stream A");
const firstBlock = streamA!.items[0].blocks[0];
assert(
  firstBlock.type === "text" && firstBlock.text === "Hello world! From board event.",
  `unexpected accumulated text: ${{JSON.stringify(firstBlock)}}`
);

disposeA();
disposeB();
disposeOrder();
disposeSumA();
disposeSumB();

// ---- B. MarkdownBlock delegated control emission check ----
const sampleMd = [
  "Inspect `src/mcp/server.rs:42` and ignore `openai/gpt-5` and `v1.0.0`.",
  "Docs: [Antigravity Guide](https://example.com/guide)",
  "",
  "```rust",
  "fn main() {{ println!(\"ok\"); }}",
  "```",
].join("\n");

const rendered = renderMarkdownToHtml(sampleMd, {{ streaming: false, cwd: "/tmp/ws" }});
assert(rendered.includes('class="code-copy-btn"'), "missing .code-copy-btn in MarkdownBlock HTML");
assert(rendered.includes('class="code-wrap-btn"'), "missing .code-wrap-btn in MarkdownBlock HTML");
assert(
  rendered.includes('class="md-file-code" data-file-ref="src/mcp/server.rs:42"'),
  "missing .md-file-code[data-file-ref] in MarkdownBlock HTML: " + rendered
);
assert(
  rendered.includes('data-external-href="https://example.com/guide"'),
  "missing a[data-external-href] in MarkdownBlock HTML: " + rendered
);
assert(detectFileReference("src/mcp/server.rs:42") === "src/mcp/server.rs:42", "valid file ref rejected");
assert(detectFileReference("openai/gpt-5") === null, "model spec falsely classified as file ref");
assert(detectFileReference("v1.0.0") === null, "version string falsely classified as file ref");

console.log("GATE10_UI_BEHAVIORAL_OK");
"#,
        repo = repo_dir.display()
    );
    fs::write(&check_entry, check_ts).expect("write gate10_ui_check.ts");

    // Bundle using repo's local esbuild and run in Node
    let build_runner = format!(
        r#"
import {{ build }} from "{repo}/node_modules/esbuild/lib/main.js";
await build({{
  entryPoints: [{entry}],
  outfile: {outfile},
  bundle: true,
  format: "esm",
  platform: "node",
  jsx: "automatic",
  jsxImportSource: "preact",
  nodePaths: ["{repo}/node_modules", "{repo}/web/node_modules"],
}});
"#,
        repo = repo_dir.display(),
        entry = serde_json::to_string(&check_entry.to_string_lossy().into_owned()).unwrap(),
        outfile = serde_json::to_string(&check_bundle.to_string_lossy().into_owned()).unwrap(),
    );

    let bundle_out = Command::new(&node_bin)
        .args(["--input-type=module", "-e", &build_runner])
        .current_dir(&repo_dir)
        .output()
        .expect("run esbuild via node");
    assert!(
        bundle_out.status.success(),
        "esbuild bundling for Gate 10 failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&bundle_out.stdout),
        String::from_utf8_lossy(&bundle_out.stderr)
    );

    let run_out = Command::new(&node_bin)
        .arg(&check_bundle)
        .current_dir(&repo_dir)
        .output()
        .expect("execute gate10_ui_check.mjs");
    assert!(
        run_out.status.success(),
        "Gate 10 Node behavioral check failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run_out.stdout).contains("GATE10_UI_BEHAVIORAL_OK"),
        "missing GATE10_UI_BEHAVIORAL_OK marker"
    );

    // 3. Verify DetailView.tsx wires all 4 delegated selectors in its single root handler
    //    AND verify they are present in the built dist/app.html artifact!
    let detail_src =
        fs::read_to_string(repo_dir.join("web/src/views/DetailView.tsx")).expect("read DetailView.tsx");
    let app_html =
        fs::read_to_string(repo_dir.join("dist/app.html")).expect("read dist/app.html");

    for selector in [
        ".code-copy-btn",
        ".code-wrap-btn",
        ".md-file-code[data-file-ref]",
        "a[data-external-href]",
    ] {
        assert!(
            detail_src.contains(selector),
            "DetailView.tsx missing delegated handler for `{selector}`"
        );
        assert!(
            app_html.contains(selector),
            "dist/app.html missing compiled delegated handler for `{selector}`"
        );
    }
    assert!(
        detail_src.contains("onClick={handleTimelineClick}")
            && detail_src.contains("onKeyDown={handleTimelineKeyDown}"),
        "DetailView.tsx missing root delegated onClick/onKeyDown bindings"
    );
}

#[test]
fn gate_11_mcp_config_env_launcher_data_dir_and_discovery() {
    let repo_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cfg_raw = fs::read_to_string(repo_dir.join("plugin/mcp_config.json"))
        .expect("read plugin/mcp_config.json");
    let cfg: Value = serde_json::from_str(&cfg_raw).expect("parse plugin/mcp_config.json");
    let app = &cfg["mcpServers"]["app"];
    assert_eq!(
        app["command"], "/usr/bin/env",
        "mcp_config.json must launch via /usr/bin/env because Antigravity does not expand ${{PLUGIN_ROOT}} in command"
    );
    assert_eq!(
        app["args"],
        json!([
            "${PLUGIN_ROOT}/bin/pi-slice",
            "mcp",
            "--data-dir=${PLUGIN_DATA}"
        ])
    );

    let env = TestEnv::new("gate11_data_dir");
    let cli_data_dir = env.root.join("cli_override_plugin_data");
    let mut cmd = Command::new("/usr/bin/env");
    cmd.args([
        BIN_PATH,
        "mcp",
        &format!("--data-dir={}", cli_data_dir.display()),
    ])
    .env_remove("PI_SLICE_DATA_DIR")
    .env_remove("PLUGIN_DATA")
    .env("PI_SESSIONS_DIR", &env.sessions_dir)
    .env("PI_CODING_AGENT_SESSION_DIR", &env.sessions_dir)
    .env("PI_SLICE_SETTINGS_PATH", &env.settings_path)
    .env("PI_BIN", &env.mock_pi_bin)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn pi-slice via /usr/bin/env");
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let stderr = child.stderr.take().expect("stderr");

    let reqs = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "gate11", "version": "0.1.5" }
            }
        }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/templates/list", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "prompts/list", "params": {} }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "pi_open",
                "arguments": {
                    "conversation_id": "conv-flag-test",
                    "workspace_cwd": env.workspace_dir.to_string_lossy()
                }
            }
        }),
    ];
    for req in reqs {
        writeln!(stdin, "{}", serde_json::to_string(&req).unwrap()).unwrap();
    }
    stdin.flush().unwrap();
    drop(stdin);

    let responses: Vec<Value> = BufReader::new(stdout)
        .lines()
        .map_while(Result::ok)
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(&l).expect("valid jsonrpc line"))
        .collect();
    let stderr_text: String = BufReader::new(stderr)
        .lines()
        .map_while(Result::ok)
        .collect::<Vec<_>>()
        .join("\n");
    let status = child.wait().expect("wait pi-slice");
    assert!(
        status.success(),
        "pi-slice exited non-zero: {status}\nstderr:\n{stderr_text}"
    );

    let r2 = responses
        .iter()
        .find(|v| v["id"] == 2)
        .expect("response id=2");
    assert_eq!(r2["result"]["resourceTemplates"], json!([]));

    let r3 = responses
        .iter()
        .find(|v| v["id"] == 3)
        .expect("response id=3");
    assert_eq!(r3["result"]["prompts"], json!([]));

    let r4 = responses
        .iter()
        .find(|v| v["id"] == 4)
        .expect("response id=4");
    assert_ne!(
        r4["result"]["isError"],
        json!(true),
        "pi_open failed: {r4}\nstderr:\n{stderr_text}"
    );

    let board_file = cli_data_dir.join("boards").join("conv-flag-test.json");
    assert!(
        board_file.is_file(),
        "expected board file persisted under --data-dir override at {}",
        board_file.display()
    );
}

#[test]
fn gate_12_native_agy_subagent_readonly_observation() {
    let env = TestEnv::new("gate12");
    let data_dir = env.data_dir.clone();
    let parent_id = "11111111-1111-1111-1111-111111111111";
    let child_id = "22222222-2222-2222-2222-222222222222";
    let pure_native_conv = "33333333-3333-3333-3333-333333333333";

    let brain_root = env.root.join("brain");
    let parent_tp = brain_root
        .join(parent_id)
        .join(".system_generated/logs/transcript.jsonl");
    let child_tp = brain_root
        .join(child_id)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(parent_tp.parent().unwrap()).unwrap();
    fs::create_dir_all(child_tp.parent().unwrap()).unwrap();

    // 1. Hook events for both an existing Pi board and an unrelated pure-native conversation.
    let hook_payloads = [
        json!({
            "hookEventName": "SessionStart",
            "conversationId": parent_id,
            "cwd": env.workspace_dir.to_string_lossy(),
            "transcriptPath": parent_tp.to_string_lossy()
        }),
        json!({
            "hookEventName": "PreToolUse",
            "conversationId": parent_id,
            "cwd": env.workspace_dir.to_string_lossy(),
            "transcriptPath": parent_tp.to_string_lossy(),
            "stepIdx": 4,
            "toolCall": {
                "id": "call-native-1",
                "name": "invoke_subagent",
                "args": {
                    "TypeName": "research",
                    "Role": "Codebase Researcher",
                    "Prompt": "Inspect auth token refresh"
                }
            }
        }),
        json!({
            "hookEventName": "PostToolUse",
            "conversationId": parent_id,
            "cwd": env.workspace_dir.to_string_lossy(),
            "stepIdx": 4,
            "toolCall": {
                "id": "call-native-1",
                "name": "invoke_subagent",
                "args": { "TypeName": "research" }
            }
        }),
        json!({
            "hookEventName": "PreToolUse",
            "conversationId": pure_native_conv,
            "cwd": env.workspace_dir.to_string_lossy(),
            "stepIdx": 1,
            "toolCall": {
                "id": "call-pure-1",
                "name": "invoke_subagent",
                "args": { "TypeName": "browser", "Role": "Browser Check", "Prompt": "Open app" }
            }
        }),
    ];
    for p in hook_payloads {
        let (stdout, stderr, _) = run_hook_binary(&p.to_string(), &data_dir);
        assert_eq!(stdout.trim(), "{}", "hook stderr: {stderr}");
    }

    fs::write(
        &parent_tp,
        format!(
            "{}\n{}\n",
            json!({
                "step_index": 4,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:00Z",
                "tool_calls": [{ "name": "invoke_subagent", "args": { "TypeName": "research", "Role": "Codebase Researcher" } }]
            }),
            json!({
                "step_index": 5,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:01Z",
                "content": format!("Subagent launched conversationId: {child_id}")
            })
        ),
    )
    .unwrap();
    fs::write(
        &child_tp,
        format!(
            "{}\n{}\n",
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-30T12:00:01Z",
                "content": "<USER_REQUEST>\nInspect auth token refresh\n</USER_REQUEST>"
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "model": "gemini-helium-xhigh",
                "created_at": "2026-12-30T12:00:04Z",
                "content": "Found stale expiry check in auth.rs:88."
            })
        ),
    )
    .unwrap();

    // 2. Boot MCP server and open existing Pi board for parent_id.
    let mut cmd = Command::new(BIN_PATH);
    cmd.args(["mcp", &format!("--data-dir={}", data_dir.display())])
        .env("PI_SESSIONS_DIR", &env.sessions_dir)
        .env("PI_CODING_AGENT_SESSION_DIR", &env.sessions_dir)
        .env("PI_SLICE_SETTINGS_PATH", &env.settings_path)
        .env("PI_BIN", &env.mock_pi_bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn pi-slice");
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let mut rpc = |req: Value| -> Value {
        writeln!(stdin, "{}", serde_json::to_string(&req).unwrap()).unwrap();
        stdin.flush().unwrap();
        let id = req.get("id").cloned();
        if id.is_none() {
            return Value::Null;
        }
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).expect("read jsonrpc line");
            assert!(n > 0, "unexpected EOF waiting for response {id:?}");
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let val: Value = serde_json::from_str(trimmed).expect("valid jsonrpc");
            if val.get("id") == id.as_ref() {
                return val;
            }
        }
    };

    rpc(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "gate12", "version": "0.3.0-rc1" } } }));
    rpc(json!({ "jsonrpc": "2.0", "method": "notifications/initialized", "params": {} }));
    rpc(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "pi_open", "arguments": { "conversation_id": parent_id, "workspace_cwd": env.workspace_dir.to_string_lossy() } } }));

    // Cold prune BEFORE ui_bootstrap must still preserve parent_id via native sidecar sync.
    let cold_prune_res = rpc(json!({ "jsonrpc": "2.0", "id": 70, "method": "tools/call", "params": { "name": "ui_dispatch", "arguments": { "action": "prune_empty_boards", "keepBoardId": "other-board" } } }));
    assert!(cold_prune_res["result"]["structuredContent"]["boards"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["boardId"] == parent_id));

    let boot_resp = rpc(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "ui_bootstrap", "arguments": { "boardId": parent_id, "workspaceCwd": env.workspace_dir.to_string_lossy(), "includeModels": false } } }));
    let boot = boot_resp["result"]["structuredContent"].clone();
    let nodes = boot["board"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["nodeId"], "agy-native:call-native-1");
    assert_eq!(nodes[0]["engine"], "agy_native");
    assert_eq!(nodes[0]["status"], "hibernated");
    assert_eq!(nodes[0]["nativeMeta"]["dataSource"], "child_transcript");
    let boards = boot["boards"].as_array().unwrap();
    assert!(boards.iter().any(|b| b["boardId"] == parent_id));
    assert!(!boards.iter().any(|b| b["boardId"] == pure_native_conv));

    // Model-facing pi_query & persisted board JSON remain strictly Pi-only.
    let query_resp = rpc(json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "pi_query", "arguments": { "conversation_id": parent_id, "kind": "board" } } }));
    let query_txt = query_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!query_txt.contains("agy-native:"));
    let persisted: Value = serde_json::from_str(
        &fs::read_to_string(data_dir.join("boards").join(format!("{parent_id}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(persisted["nodes"].as_array().unwrap().len(), 0);

    // load_detail returns parsed child transcript.
    let detail_resp = rpc(json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "ui_dispatch", "arguments": { "action": "load_detail", "boardId": parent_id, "nodeId": "agy-native:call-native-1" } } }));
    let detail = detail_resp["result"]["structuredContent"].clone();
    assert_eq!(detail["ok"], true);
    assert_eq!(detail["detail"]["items"].as_array().unwrap().len(), 2);

    // Write action rejected as read-only.
    let send_resp = rpc(json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "ui_dispatch", "arguments": { "action": "send", "boardId": parent_id, "nodeId": "agy-native:call-native-1", "message": "hello" } } }));
    let send_res = send_resp["result"]["structuredContent"].clone();
    assert_eq!(send_res["ok"], false);
    assert!(send_res["error"].as_str().unwrap().contains("read-only"));

    // prune_empty_boards preserves parent_id because it has a visible native node.
    let prune_resp = rpc(json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "ui_dispatch", "arguments": { "action": "prune_empty_boards", "keepBoardId": "other-board" } } }));
    assert!(prune_resp["result"]["structuredContent"]["boards"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["boardId"] == parent_id));

    // clear_settled hides settled native node & increments hiddenNativeCount; restore_native brings it back.
    let clear_resp = rpc(json!({ "jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": { "name": "ui_dispatch", "arguments": { "action": "clear_settled", "boardId": parent_id } } }));
    let clear_res = clear_resp["result"]["structuredContent"].clone();
    assert_eq!(clear_res["board"]["nodes"].as_array().unwrap().len(), 0);
    assert_eq!(clear_res["board"]["hiddenNativeCount"], 1);

    let restore_resp = rpc(json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "ui_dispatch", "arguments": { "action": "restore_native", "boardId": parent_id } } }));
    let restore_res = restore_resp["result"]["structuredContent"].clone();
    assert_eq!(restore_res["board"]["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(restore_res["board"]["hiddenNativeCount"], 0);

    drop(stdin);
    assert!(child.wait().unwrap().success());
}
