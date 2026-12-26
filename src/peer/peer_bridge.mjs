// Pi Slice Peer Bridge Extension (zero-dependency Node ESM for `pi -e <path>`)
import net from "node:net";

const SOCK_PATH = process.env.PI_SLICE_BRIDGE_SOCK || "";
const NODE_ID = process.env.PI_SLICE_NODE_ID || "";
const NODE_TOKEN = process.env.PI_SLICE_NODE_TOKEN || "";
const NODE_DEPTH = Number(process.env.PI_SLICE_NODE_DEPTH ?? "1");
const NODE_MODE = (process.env.PI_SLICE_NODE_MODE || "readonly").toLowerCase();

const LONG_METHODS = new Set(["peer_send", "subagent_spawn", "subagent_wait"]);

function callBridge(method, params) {
  return new Promise((resolve, reject) => {
    if (!SOCK_PATH || !NODE_ID || !NODE_TOKEN) {
      reject(new Error("Pi Slice peer bridge environment is not configured."));
      return;
    }

    const timeoutMs = LONG_METHODS.has(method) ? 180_000 : 30_000;
    const socket = net.createConnection(SOCK_PATH);
    let settled = false;
    let buffer = "";

    const finish = (err, value) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      socket.destroy();
      if (err) reject(err);
      else resolve(value);
    };

    const timer = setTimeout(() => {
      finish(new Error(`Peer bridge call "${method}" timed out after ${timeoutMs}ms.`));
    }, timeoutMs);

    socket.setEncoding("utf8");

    socket.on("connect", () => {
      const payload = JSON.stringify({
        token: NODE_TOKEN,
        nodeId: NODE_ID,
        method,
        params: params || {},
      });
      socket.write(`${payload}\n`);
    });

    socket.on("data", (chunk) => {
      buffer += chunk;
      const newlineIdx = buffer.indexOf("\n");
      if (newlineIdx === -1) return;
      const line = buffer.slice(0, newlineIdx).trim();
      if (!line) return;
      try {
        const parsed = JSON.parse(line);
        finish(null, parsed);
      } catch (parseErr) {
        finish(new Error(`Invalid JSON from peer bridge: ${parseErr.message}`));
      }
    });

    socket.on("error", (err) => {
      finish(new Error(`Peer bridge socket error: ${err.message}`));
    });

    socket.on("end", () => {
      if (settled) return;
      const trimmed = buffer.trim();
      if (!trimmed) {
        finish(new Error("Peer bridge closed connection without a response."));
        return;
      }
      try {
        finish(null, JSON.parse(trimmed));
      } catch (parseErr) {
        finish(new Error(`Invalid JSON from peer bridge: ${parseErr.message}`));
      }
    });
  });
}

function normalizeParams(arg1, arg2) {
  if (typeof arg1 === "string") {
    return arg2 && typeof arg2 === "object" ? arg2 : {};
  }
  return arg1 && typeof arg1 === "object" ? arg1 : {};
}

function formatBridgeResult(resp) {
  if (!resp || resp.ok !== true) {
    const errText = (resp && resp.error) || "Peer bridge call failed.";
    return {
      content: [{ type: "text", text: String(errText) }],
      details: resp || null,
      isError: true,
    };
  }
  const result = resp.result;
  const text =
    typeof result === "string"
      ? result
      : result && typeof result === "object" && typeof result.message === "string" && Object.keys(result).length <= 4 && result.stopped === true
        ? result.message
        : JSON.stringify(result ?? {}, null, 2);
  return {
    content: [{ type: "text", text }],
    details: result ?? null,
  };
}

function makeTool(name, label, description, parameters) {
  return {
    name,
    label,
    description,
    parameters,
    async execute(arg1, arg2) {
      const params = normalizeParams(arg1, arg2);
      try {
        const resp = await callBridge(name, params);
        return formatBridgeResult(resp);
      } catch (err) {
        return {
          content: [{ type: "text", text: err instanceof Error ? err.message : String(err) }],
          isError: true,
        };
      }
    },
  };
}

export default function piSlicePeerBridge(pi) {
  if (!pi || typeof pi.registerTool !== "function") {
    return;
  }

  pi.registerTool(
    makeTool(
      "peer_list",
      "List Board Peers",
      "List sibling subagent nodes on the current Pi Slice board along with their @handles, roles, models, and statuses.",
      {
        type: "object",
        properties: {},
      }
    )
  );

  pi.registerTool(
    makeTool(
      "peer_read",
      "Read Peer Node",
      "Read the current summary, touched files, and recent messages of another node on the same Pi Slice board.",
      {
        type: "object",
        properties: {
          target: {
            type: "string",
            description: "Target sibling @handle (e.g. \"@gemini\") or node_id.",
          },
          max_items: {
            type: "number",
            description: "Optional maximum number of recent timeline items to return.",
          },
        },
        required: ["target"],
      }
    )
  );

  pi.registerTool(
    makeTool(
      "peer_send",
      "Message Peer Node",
      "Send a message to a sibling node on this board (steers if running, wakes if idle/hibernated) and optionally wait for its reply.",
      {
        type: "object",
        properties: {
          target: {
            type: "string",
            description: "Target sibling @handle (e.g. \"@gpt\") or node_id.",
          },
          message: {
            type: "string",
            description: "Concise message or question for the sibling node.",
          },
          wait: {
            type: "boolean",
            description: "Whether to wait for the peer's reply (defaults to true).",
          },
          timeout_seconds: {
            type: "number",
            description: "Optional wait timeout in seconds.",
          },
        },
        required: ["target", "message"],
      }
    )
  );

  if (NODE_DEPTH === 0 && NODE_MODE !== "readonly") {
    pi.registerTool(
      makeTool(
        "subagent_spawn",
        "Spawn Child Subagent",
        "Spawn a depth-1 child subagent on the current Pi Slice board to handle a delegated subtask.",
        {
          type: "object",
          properties: {
            task: {
              type: "string",
              description: "Task instructions for the child subagent.",
            },
            role: {
              type: "string",
              enum: ["reviewer", "worker"],
              description: "Built-in role preset (defaults to reviewer).",
            },
            model: {
              type: "string",
              description: "Optional model identifier or family name.",
            },
            thinking: {
              type: "string",
              enum: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
              description: "Optional thinking effort override.",
            },
            mode: {
              type: "string",
              enum: ["readonly", "write"],
              description: "Optional execution mode override.",
            },
            isolated: {
              type: "boolean",
              description: "When true for write workers, isolates edits in a dedicated git worktree.",
            },
            name: {
              type: "string",
              description: "Optional custom handle override.",
            },
            wait: {
              type: "boolean",
              description: "Wait for the child subagent to settle before returning (defaults to true).",
            },
            timeout_seconds: {
              type: "number",
              description: "Optional wait timeout in seconds.",
            },
          },
          required: ["task"],
        }
      )
    );

    pi.registerTool(
      makeTool(
        "subagent_wait",
        "Wait for Subagents",
        "Wait for one or more spawned child subagents on this board to finish and return their summaries.",
        {
          type: "object",
          properties: {
            targets: {
              type: "array",
              items: { type: "string" },
              description: "Optional list of @handles or node_ids (defaults to all running child subagents).",
            },
            timeout_seconds: {
              type: "number",
              description: "Optional wait timeout in seconds.",
            },
          },
        }
      )
    );
  }
}
