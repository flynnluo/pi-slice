import {
  McpHostClient,
  applyDocumentTheme,
  applyHostStyleVariables,
} from "./mcp-host";
import { render } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import "./styles/tokens.css";
import "./styles/inline.css";

import { BrandIcon, CheckIcon, ChevronIcon, PiSliceMark, StatusLed } from "./icons";
import type {
  AgentNodeSummary,
  LiveActivityKind,
  NodeStatus,
  ProviderBrand,
  UiBootstrapResponse,
  UiEventsResponse,
} from "./types";

type InlineToolKind = "subagents" | "wait" | "interact";

interface InlineRow {
  key: string;
  nodeId?: string;
  handle: string;
  brand: ProviderBrand;
  model: string | null;
  thinking: string | null;
  status: NodeStatus;
  activityKind: LiveActivityKind;
  activityText: string;
  startedAt: number | null;
  finishedAt: number | null;
  updatedAt: number;
}

function classifyBrandClient(spec?: string | null): ProviderBrand {
  const s = (spec ?? "").toLowerCase();
  if (s.includes("gemini") || s.includes("gemma")) return "gemini";
  if (s.includes("claude") || s.includes("sonnet") || s.includes("opus") || s.includes("haiku"))
    return "claude";
  if (s.includes("deepseek")) return "deepseek";
  if (s.includes("qwen") || s.includes("qwq")) return "qwen";
  if (s.includes("kimi") || s.includes("moonshot")) return "kimi";
  if (s.includes("grok")) return "grok";
  if (s.includes("llama")) return "meta";
  if (s.includes("mimo") || s.includes("xiaomi")) return "xiaomi";
  if (s.includes("glm") || s.includes("chatglm") || s.includes("zhipu")) return "glm";
  if (s.includes("minimax") || s.includes("abab")) return "minimax";
  if (s.includes("mistral") || s.includes("mixtral") || s.includes("codestral") || s.includes("devstral"))
    return "mistral";
  if (s.includes("gpt") || s.includes("codex") || s.includes("openai") || /\bo[134]\b/.test(s))
    return "openai";
  return "other";
}

function cleanPreviewText(raw: string): string {
  return raw
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
    .replace(/(?:^|\s)#{1,6}\s+/g, " ")
    .replace(/(?:^|\s)(?:-{3,}|\*{3,}|_{3,})(?=\s|$)/g, " ")
    .replace(/^\s*[-*>]\s+/gm, "")
    .replace(/\*\*/g, "")
    .replace(/__/g, "")
    .replace(/`/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function shortModel(spec?: string | null): string {
  if (!spec) return "default";
  const slash = spec.lastIndexOf("/");
  return slash >= 0 ? spec.slice(slash + 1) : spec;
}

function isRunning(status: NodeStatus): boolean {
  return status === "spawning" || status === "running" || status === "compacting";
}

function formatDurationSec(sec: number): string {
  const s = Math.max(0, Math.floor(sec));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return rem > 0 ? `${m}m ${rem}s` : `${m}m`;
}

function parseJsonToolResult<T>(res: unknown): T | null {
  if (!res || typeof res !== "object") return null;
  const r = res as Record<string, unknown>;
  if (r.structuredContent && typeof r.structuredContent === "object") {
    return r.structuredContent as T;
  }
  const content = r.content;
  if (Array.isArray(content)) {
    for (const part of content) {
      if (part && typeof part === "object" && (part as Record<string, unknown>).type === "text") {
        const txt = (part as Record<string, unknown>).text;
        if (typeof txt === "string") {
          try {
            return JSON.parse(txt) as T;
          } catch {
            // ignore non-json text
          }
        }
      }
    }
  }
  return null;
}

function formatCompactPhase(node: AgentNodeSummary): string {
  if (node.status === "spawning") return "Starting…";
  if (node.status === "compacting") return "Compacting…";
  if (node.status === "error") return "Error";
  if (node.status === "aborted") return "Aborted";
  if (!isRunning(node.status)) return "";

  const kind = node.activity.kind;
  if (kind === "streaming") return "Responding…";
  if (kind === "bash") return "Running shell…";
  if (kind === "peer") return "Syncing peer…";
  if (kind === "tool") {
    const cleaned = cleanPreviewText(node.activity.summary || "");
    if (!cleaned) return "Running tool…";
    return cleaned.length > 26 ? `${cleaned.slice(0, 25)}…` : cleaned;
  }
  return "Thinking…";
}

function nodeToRow(node: AgentNodeSummary): InlineRow {
  const running = isRunning(node.status);
  return {
    key: node.nodeId,
    nodeId: node.nodeId,
    handle: node.handle,
    brand: node.brand,
    model: node.model,
    thinking: node.thinking,
    status: node.status,
    activityKind: node.activity.kind,
    activityText: formatCompactPhase(node),
    startedAt: node.startedAt ?? node.createdAt,
    finishedAt: node.finishedAt ?? (!running ? node.updatedAt : null),
    updatedAt: node.updatedAt,
  };
}

function InlineStepsApp() {
  const appRef = useRef<McpHostClient | null>(null);
  const boardIdRef = useRef<string | undefined>(undefined);
  const workspaceCwdRef = useRef<string | undefined>(undefined);
  const targetHandlesRef = useRef<Set<string>>(new Set());
  const targetNodeIdsRef = useRef<Set<string>>(new Set());
  const startTimeRef = useRef<number>(Date.now());
  const userToggledRef = useRef<boolean>(false);
  const toolResultReceivedRef = useRef<boolean>(false);
  const shouldStopPollingRef = useRef<boolean>(false);

  const [rows, setRows] = useState<InlineRow[]>([]);
  const [toolKind, setToolKind] = useState<InlineToolKind>("subagents");
  const [interactAction, setInteractAction] = useState<string | null>(null);
  const [toolResultReceived, setToolResultReceived] = useState<boolean>(false);
  const [expanded, setExpanded] = useState<boolean>(true);
  const [now, setNow] = useState<number>(() => Date.now());
  const [focusedKey, setFocusedKey] = useState<string | null>(null);
  const [panelHint, setPanelHint] = useState<string | null>(null);
  const hintTimerRef = useRef<number | null>(null);
  const focusTimerRef = useRef<number | null>(null);

  const hasRunning = rows.some((r) => isRunning(r.status));
  const shouldTickClock =
    hasRunning || (!toolResultReceived && rows.length === 0);

  // Stop background polling strictly when BOTH tool result arrived AND all tracked rows settled.
  useEffect(() => {
    const done = toolResultReceived && !hasRunning;
    shouldStopPollingRef.current = done;
    if (done && !userToggledRef.current) {
      setExpanded(false);
    }
  }, [toolResultReceived, hasRunning]);

  // Synchronized 1s clock + immediate visibilitychange catch-up (no 3s throttle jumps).
  useEffect(() => {
    if (!shouldTickClock) return;
    setNow(Date.now());
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    const onVis = () => {
      if (document.visibilityState === "visible") {
        setNow(Date.now());
      }
    };
    document.addEventListener("visibilitychange", onVis);
    return () => {
      window.clearInterval(t);
      document.removeEventListener("visibilitychange", onVis);
    };
  }, [shouldTickClock]);

  useEffect(() => {
    let disposed = false;
    let cursor = 0;

    const app = new McpHostClient({ name: "Pi Slice Inline", version: "0.2.0" }, {}, { autoResize: true });
    appRef.current = app;

    const applyHostCtx = (ctx: ReturnType<McpHostClient["getHostContext"]>) => {
      if (!ctx) return;
      if (ctx.theme) {
        applyDocumentTheme(ctx.theme);
        document.documentElement.setAttribute("data-theme", ctx.theme);
      }
      if (ctx.styles?.variables) {
        applyHostStyleVariables(ctx.styles.variables);
      }
    };

    const syncNodes = (allNodes: AgentNodeSummary[]) => {
      let filtered = allNodes;
      if (targetNodeIdsRef.current.size > 0) {
        const byId = allNodes.filter((n) => targetNodeIdsRef.current.has(n.nodeId));
        if (byId.length > 0) filtered = byId;
      } else if (targetHandlesRef.current.size > 0) {
        const byHandle = allNodes.filter((n) =>
          targetHandlesRef.current.has(n.handle.toLowerCase()),
        );
        if (byHandle.length > 0) filtered = byHandle;
      } else {
        const active = allNodes.filter((n) => isRunning(n.status));
        filtered = active.length > 0 ? active : allNodes.slice(-4);
      }
      if (filtered.length > 0) {
        setRows(filtered.map(nodeToRow));
      }
    };

    app.onhostcontextchanged = (ctx) => applyHostCtx(ctx);

    app.ontoolinput = ({ arguments: args }) => {
      if (disposed || !args || typeof args !== "object") return;
      const rec = args as Record<string, unknown>;
      if (typeof rec.conversation_id === "string" && rec.conversation_id.trim()) {
        boardIdRef.current = rec.conversation_id.trim();
      }
      if (typeof rec.workspace_cwd === "string" && rec.workspace_cwd.trim()) {
        workspaceCwdRef.current = rec.workspace_cwd.trim();
      }
      startTimeRef.current = Date.now();
      toolResultReceivedRef.current = false;
      shouldStopPollingRef.current = false;
      setToolResultReceived(false);
      if (!userToggledRef.current) setExpanded(true);

      if (Array.isArray(rec.tasks)) {
        setToolKind("subagents");
        setInteractAction(null);
        const seedRows: InlineRow[] = [];
        targetHandlesRef.current.clear();
        rec.tasks.forEach((rawTask, idx) => {
          const t = (rawTask ?? {}) as Record<string, unknown>;
          const model = typeof t.model === "string" ? t.model : null;
          const thinking = typeof t.thinking === "string" ? t.thinking : "high";
          const explicitName =
            typeof t.name === "string" && t.name.trim()
              ? t.name.trim().replace(/^@+/, "")
              : null;
          const brand = classifyBrandClient(model);
          const handle =
            explicitName ??
            (brand === "openai"
              ? "gpt"
              : brand === "other"
                ? `sub-${idx + 1}`
                : brand);
          if (explicitName) {
            targetHandlesRef.current.add(explicitName.toLowerCase());
          }
          const tNow = Date.now();
          seedRows.push({
            key: `seed-${idx}-${handle}`,
            handle,
            brand,
            model,
            thinking,
            status: "spawning",
            activityKind: "thinking",
            activityText: "Starting…",
            startedAt: tNow,
            finishedAt: null,
            updatedAt: tNow,
          });
        });
        if (seedRows.length > 0) {
          setRows(seedRows);
        }
      } else if (typeof rec.target === "string" && typeof rec.action === "string") {
        setToolKind("interact");
        setInteractAction(rec.action.trim().toLowerCase());
        const target = rec.target.trim().replace(/^@+/, "");
        targetHandlesRef.current.clear();
        if (target) {
          targetHandlesRef.current.add(target.toLowerCase());
        }
      } else {
        setToolKind("wait");
        setInteractAction(null);
        targetHandlesRef.current.clear();
        if (Array.isArray(rec.targets)) {
          for (const t of rec.targets) {
            if (typeof t === "string" && t.trim()) {
              targetHandlesRef.current.add(t.trim().replace(/^@+/, "").toLowerCase());
            }
          }
        }
      }
    };

    app.ontoolresult = (result) => {
      if (disposed) return;
      const parsed = parseJsonToolResult<{
        tool?: string;
        action?: string;
        boardId?: string;
        waited?: boolean;
        node?: AgentNodeSummary;
        nodes?: AgentNodeSummary[];
      }>(result);
      if (parsed?.boardId) {
        boardIdRef.current = parsed.boardId;
      }
      if (parsed?.tool === "pi_wait") {
        setToolKind("wait");
      } else if (parsed?.tool === "pi_interact") {
        setToolKind("interact");
        if (typeof parsed.action === "string") {
          setInteractAction(parsed.action);
        }
      } else if (parsed?.tool === "pi_subagent") {
        setToolKind("subagents");
      }

      const resultNodes = Array.isArray(parsed?.nodes) && parsed.nodes.length > 0
        ? parsed.nodes
        : parsed?.node
          ? [parsed.node]
          : [];

      toolResultReceivedRef.current = true;
      setToolResultReceived(true);

      if (resultNodes.length > 0) {
        targetNodeIdsRef.current = new Set(resultNodes.map((n) => n.nodeId));
        setRows(resultNodes.map(nodeToRow));
        const allDone = resultNodes.every((n) => !isRunning(n.status));
        if (allDone) {
          shouldStopPollingRef.current = true;
          if (!userToggledRef.current) {
            setExpanded(false);
          }
        }
      } else {
        if (!userToggledRef.current) {
          setExpanded(false);
        }
      }
    };

    const pollLoop = async () => {
      try {
        await app.connect();
        applyHostCtx(app.getHostContext());
      } catch {
        return;
      }

      // Brief delay so ontoolinput arrives first if available
      await new Promise((r) => window.setTimeout(r, 120));

      const nodeMap = new Map<string, AgentNodeSummary>();

      const bootstrap = async () => {
        try {
          const res = await app.callServerTool({
            name: "ui_bootstrap",
            arguments: {
              ...(boardIdRef.current ? { boardId: boardIdRef.current } : {}),
              ...(workspaceCwdRef.current ? { workspaceCwd: workspaceCwdRef.current } : {}),
              includeModels: false,
            },
          });
          const data = parseJsonToolResult<UiBootstrapResponse>(res);
          if (!data || disposed) return;
          boardIdRef.current = data.board.boardId;
          cursor = data.eventCursor;
          nodeMap.clear();
          for (const n of data.board.nodes) {
            nodeMap.set(n.nodeId, n);
          }
          syncNodes(Array.from(nodeMap.values()));
        } catch {
          // ignore transient bootstrap failure
        }
      };

      await bootstrap();

      while (!disposed && !shouldStopPollingRef.current) {
        try {
          const res = await app.callServerTool({
            name: "ui_events",
            arguments: {
              ...(boardIdRef.current ? { boardId: boardIdRef.current } : {}),
              cursor,
              waitMs: 12_000,
              client: "inline",
            },
          });
          const evRes = parseJsonToolResult<UiEventsResponse>(res);
          if (!evRes || disposed) {
            if (shouldStopPollingRef.current) break;
            await new Promise((r) => window.setTimeout(r, 1500));
            continue;
          }
          if (evRes.reset) {
            await bootstrap();
            continue;
          }
          cursor = Math.max(cursor, evRes.cursor);
          let touched = false;
          for (const ev of evRes.events) {
            if (ev.type === "node_upsert") {
              nodeMap.set(ev.node.nodeId, ev.node);
              touched = true;
            } else if (ev.type === "board_snapshot" || ev.type === "board_rebound") {
              boardIdRef.current = ev.snapshot.boardId;
              nodeMap.clear();
              for (const n of ev.snapshot.nodes) {
                nodeMap.set(n.nodeId, n);
              }
              touched = true;
            }
          }
          if (touched) {
            syncNodes(Array.from(nodeMap.values()));
          }
        } catch {
          if (shouldStopPollingRef.current) break;
          await new Promise((r) => window.setTimeout(r, 2000));
        }
      }
    };

    void pollLoop();

    return () => {
      disposed = true;
      if (hintTimerRef.current !== null) window.clearTimeout(hintTimerRef.current);
      if (focusTimerRef.current !== null) window.clearTimeout(focusTimerRef.current);
    };
  }, []);

  const showHint = (msg: string) => {
    setPanelHint(msg);
    if (hintTimerRef.current !== null) window.clearTimeout(hintTimerRef.current);
    hintTimerRef.current = window.setTimeout(() => {
      setPanelHint(null);
      hintTimerRef.current = null;
    }, 2600);
  };

  const openPanel = (rowKey?: string, nodeId?: string, focusHandle?: string) => {
    const app = appRef.current;
    if (!app) return;
    void app
      .callServerTool({
        name: "ui_dispatch",
        arguments: {
          action: "focus_panel",
          ...(boardIdRef.current ? { boardId: boardIdRef.current } : {}),
          ...(nodeId ? { nodeId } : {}),
          ...(focusHandle ? { handle: focusHandle } : {}),
        },
      })
      .then((raw) => {
        const res = parseJsonToolResult<{ ok?: boolean; message?: string }>(raw);
        if (res?.message === "focused") {
          setPanelHint(null);
          if (rowKey) {
            setFocusedKey(rowKey);
            if (focusTimerRef.current !== null) window.clearTimeout(focusTimerRef.current);
            focusTimerRef.current = window.setTimeout(() => {
              setFocusedKey(null);
              focusTimerRef.current = null;
            }, 1000);
          }
        } else {
          showHint("Open Pi Slice tab (+) to inspect");
        }
      })
      .catch(() => {
        showHint("Open Pi Slice tab (+) to inspect");
      });
  };

  const totalCount = rows.length;
  const doneCount = rows.filter((r) => !isRunning(r.status)).length;
  const activeCount = totalCount - doneCount;
  const hasErrors = rows.some((r) => r.status === "error");
  const minStarted =
    rows.length > 0
      ? Math.min(...rows.map((r) => r.startedAt ?? startTimeRef.current))
      : startTimeRef.current;
  const maxEnd = hasRunning
    ? now
    : rows.length > 0
      ? Math.max(...rows.map((r) => r.finishedAt ?? r.updatedAt))
      : toolResultReceived
        ? minStarted
        : now;
  const overallElapsedSec = Math.max(0, Math.floor((maxEnd - minStarted) / 1000));
  const elapsedLabel = formatDurationSec(overallElapsedSec);

  let summaryText = "";
  if (toolKind === "wait") {
    if (totalCount === 0) {
      summaryText = toolResultReceived ? "Wait · settled" : "Waiting…";
    } else if (activeCount > 0) {
      summaryText = `Wait · ${doneCount}/${totalCount} done · ${elapsedLabel}`;
    } else if (hasErrors) {
      summaryText = `Wait · ${doneCount}/${totalCount} finished with error · ${elapsedLabel}`;
    } else {
      summaryText = `Wait · ${totalCount}/${totalCount} done · ${elapsedLabel}`;
    }
  } else if (toolKind === "interact") {
    if (totalCount === 1) {
      summaryText = `@${rows[0].handle} · ${elapsedLabel}`;
    } else if (totalCount > 1) {
      summaryText = `Interact · ${doneCount}/${totalCount} done · ${elapsedLabel}`;
    } else {
      summaryText = `Interact · ${interactAction ?? (toolResultReceived ? "done" : "running")}`;
    }
  } else {
    if (totalCount === 0) {
      summaryText = toolResultReceived ? "Subagents settled" : "Dispatching Subagents…";
    } else if (activeCount > 0) {
      summaryText = `Subagents · ${doneCount}/${totalCount} done · ${elapsedLabel}`;
    } else if (hasErrors) {
      summaryText = `Subagents · ${doneCount}/${totalCount} finished with error · ${elapsedLabel}`;
    } else {
      summaryText = `Subagents · ${totalCount}/${totalCount} done · ${elapsedLabel}`;
    }
  }

  return (
    <div class="inline-steps">
      <div class="inline-steps-bar">
        <button
          type="button"
          class="inline-steps-toggle"
          aria-expanded={expanded}
          onClick={() => {
            userToggledRef.current = true;
            setExpanded((prev) => !prev);
          }}
        >
          <PiSliceMark size={14} />
          <span class="inline-steps-label">{summaryText}</span>
          <ChevronIcon
            size={14}
            direction={expanded ? "up" : "down"}
            className="inline-steps-chevron"
          />
        </button>

        {panelHint ? (
          <div class="inline-bar-right">
            <span class="inline-hint-pill" role="status">
              {panelHint}
            </span>
          </div>
        ) : null}
      </div>

      {expanded && rows.length > 0 ? (
        <div class="inline-steps-list" role="list">
          {rows.map((row) => {
            const running = isRunning(row.status);
            const isCleanDone =
              row.status === "idle" || row.status === "hibernated";
            const rowEnd = running ? now : (row.finishedAt ?? row.updatedAt);
            const rowElapsed =
              row.startedAt != null
                ? formatDurationSec((rowEnd - row.startedAt) / 1000)
                : "";
            const modelSpec =
              row.thinking && row.thinking !== "off"
                ? `${shortModel(row.model)}:${row.thinking}`
                : shortModel(row.model);
            const showActivity =
              running || row.status === "error" || row.status === "aborted";
            const phaseToneCls =
              row.status === "running" && row.activityKind === "streaming"
                ? " is-streaming"
                : row.status === "compacting" ||
                    (row.status === "running" &&
                      (row.activityKind === "tool" ||
                        row.activityKind === "bash" ||
                        row.activityKind === "peer"))
                  ? " is-tooling"
                  : running
                    ? " is-thinking"
                    : "";

            return (
              <button
                key={row.key}
                type="button"
                role="listitem"
                class={`inline-step-row${phaseToneCls}${row.status === "error" ? " is-error" : ""}${row.status === "aborted" ? " is-aborted" : ""}${focusedKey === row.key ? " is-focused" : ""}`}
                title={`Focus @${row.handle} in Pi Slice`}
                onClick={() => openPanel(row.key, row.nodeId, row.handle)}
              >
                <span class="inline-step-status">
                  {isCleanDone ? (
                    <CheckIcon size={14} className="inline-step-check" />
                  ) : (
                    <StatusLed
                      status={row.status}
                      activityKind={row.activityKind}
                      size="sm"
                    />
                  )}
                </span>

                <span class="inline-step-brand">
                  <BrandIcon brand={row.brand} size={15} />
                </span>

                <span class="inline-step-main">
                  <span class="inline-step-handle">@{row.handle}</span>
                  <span class="inline-step-model">{modelSpec}</span>
                </span>

                <span class="inline-step-right">
                  {showActivity && row.activityText ? (
                    <span class="inline-step-activity">{row.activityText}</span>
                  ) : null}
                  {rowElapsed ? (
                    <span class="inline-step-time">{rowElapsed}</span>
                  ) : null}
                </span>
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}

const root = document.getElementById("app");
if (root) {
  render(<InlineStepsApp />, root);
}
