// Zero-dependency SEP-1865 (MCP Apps) JSON-RPC 2.0 postMessage client.
// Replaces @modelcontextprotocol/ext-apps + @modelcontextprotocol/sdk + zod.

export const MCP_APPS_PROTOCOL_VERSION = "2026-01-26";

export interface McpUiHostStyles {
  variables?: Record<string, string | undefined>;
  css?: {
    fonts?: string;
  };
}

export interface McpUiHostCapabilities {
  openLinks?: Record<string, unknown>;
  downloadFile?: Record<string, unknown>;
  serverTools?: { listChanged?: boolean };
  serverResources?: { listChanged?: boolean };
  logging?: Record<string, unknown>;
  updateModelContext?: Record<string, unknown>;
  message?: Record<string, unknown>;
  sampling?: Record<string, unknown>;
  experimental?: Record<string, Record<string, unknown>>;
  [key: string]: unknown;
}

export interface McpUiHostContext {
  theme?: "light" | "dark";
  styles?: McpUiHostStyles;
  displayMode?: "inline" | "fullscreen" | "pip";
  availableDisplayModes?: Array<"inline" | "fullscreen" | "pip">;
  surface?: string;
  entrypoint?: string;
  locale?: string;
  timeZone?: string;
  platform?: "web" | "desktop" | "mobile";
  [key: string]: unknown;
}

export interface McpUiToolResult {
  isError?: boolean;
  structuredContent?: Record<string, unknown>;
  content?: Array<{ type: string; text?: string; [key: string]: unknown }>;
  [key: string]: unknown;
}

export interface McpHostClientOptions {
  autoResize?: boolean;
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (err: Error) => void;
  timer: number;
  timeoutMs: number;
  resetOnProgress: boolean;
}

interface JsonRpcMessage {
  jsonrpc?: string;
  id?: number | string | null;
  method?: string;
  params?: Record<string, unknown>;
  result?: unknown;
  error?: { code?: number; message?: string };
}

export function applyDocumentTheme(theme: string): void {
  const root = document.documentElement;
  root.setAttribute("data-theme", theme);
  root.style.colorScheme = theme;
}

export function applyHostStyleVariables(
  variables: Record<string, string | undefined>,
  target: HTMLElement = document.documentElement,
): void {
  for (const [key, value] of Object.entries(variables)) {
    if (value !== undefined) {
      target.style.setProperty(key, value);
    }
  }
}

export function applyHostFonts(css: string): void {
  if (!css || document.getElementById("__mcp-host-fonts")) return;
  const style = document.createElement("style");
  style.id = "__mcp-host-fonts";
  style.textContent = css;
  document.head.appendChild(style);
}

const DEFAULT_TIMEOUT_MS = 60_000;

export class McpHostClient {
  private readonly appInfo: { name: string; version: string };
  private readonly appCapabilities: Record<string, unknown>;
  private readonly options: McpHostClientOptions;
  private hostCapabilities: McpUiHostCapabilities | undefined;
  private hostInfo: { name?: string; version?: string } | undefined;
  private hostContext: McpUiHostContext | undefined;

  private nextId = 1;
  private readonly pending = new Map<number, PendingRequest>();
  private listener: ((event: MessageEvent) => void) | null = null;
  private stopResizeObserver: (() => void) | null = null;
  private closed = false;

  onhostcontextchanged?: (ctx: McpUiHostContext) => void;
  ontoolinput?: (params: { arguments?: Record<string, unknown> }) => void;
  ontoolresult?: (result: McpUiToolResult) => void;
  ontoolcancelled?: (params: { reason?: string }) => void;

  constructor(
    appInfo: { name: string; version: string },
    capabilities: Record<string, unknown> = {},
    options: McpHostClientOptions = { autoResize: true },
  ) {
    this.appInfo = appInfo;
    this.appCapabilities = capabilities;
    this.options = options;
  }

  getHostCapabilities(): McpUiHostCapabilities | undefined {
    return this.hostCapabilities;
  }

  getHostContext(): McpUiHostContext | undefined {
    return this.hostContext;
  }

  getHostVersion(): { name?: string; version?: string } | undefined {
    return this.hostInfo;
  }

  async connect(): Promise<void> {
    if (this.listener) return;
    this.closed = false;

    this.listener = (event: MessageEvent) => {
      let parentWin: Window | null = null;
      try {
        parentWin = window.parent;
      } catch {
        parentWin = null;
      }
      if (parentWin && event.source !== parentWin) return;
      const data = event.data as JsonRpcMessage | null | undefined;
      if (!data || typeof data !== "object" || data.jsonrpc !== "2.0") return;
      this.handleMessage(data);
    };
    window.addEventListener("message", this.listener);

    try {
      const initResult = await this.request<{
        hostCapabilities?: McpUiHostCapabilities;
        hostInfo?: { name?: string; version?: string };
        hostContext?: McpUiHostContext;
      }>({
        method: "ui/initialize",
        params: {
          appCapabilities: this.appCapabilities,
          appInfo: this.appInfo,
          protocolVersion: MCP_APPS_PROTOCOL_VERSION,
        },
      });
      if (!initResult || typeof initResult !== "object") {
        throw new Error("Host returned invalid ui/initialize result.");
      }
      this.hostCapabilities = initResult.hostCapabilities;
      this.hostInfo = initResult.hostInfo;
      this.hostContext = initResult.hostContext;
      this.notification("ui/notifications/initialized", {});
      if (this.options.autoResize !== false) {
        this.setupSizeChangedNotifications();
      }
    } catch (err) {
      this.close();
      throw err;
    }
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    if (this.listener) {
      window.removeEventListener("message", this.listener);
      this.listener = null;
    }
    if (this.stopResizeObserver) {
      this.stopResizeObserver();
      this.stopResizeObserver = null;
    }
    for (const [id, req] of this.pending) {
      window.clearTimeout(req.timer);
      req.reject(new Error("MCP host client closed."));
      this.pending.delete(id);
    }
  }

  private post(message: Record<string, unknown>): void {
    try {
      window.parent.postMessage(message, "*");
    } catch {
      // Sandboxed or detached frame
    }
  }

  private handleMessage(msg: JsonRpcMessage): void {
    // Response to an outgoing request
    if (msg.method === undefined && typeof msg.id === "number") {
      const req = this.pending.get(msg.id);
      if (!req) return;
      this.pending.delete(msg.id);
      window.clearTimeout(req.timer);
      if (msg.error) {
        req.reject(new Error(msg.error.message || "MCP host request failed."));
      } else {
        req.resolve(msg.result);
      }
      return;
    }

    // Incoming request from host requiring a response
    if (typeof msg.method === "string" && msg.id !== undefined && msg.id !== null) {
      if (msg.method === "ping" || msg.method === "ui/resource-teardown") {
        this.post({ jsonrpc: "2.0", id: msg.id, result: {} });
      } else {
        this.post({
          jsonrpc: "2.0",
          id: msg.id,
          error: { code: -32601, message: `Method not found: ${msg.method}` },
        });
      }
      return;
    }

    // Host notifications
    if (typeof msg.method === "string") {
      const params = (msg.params ?? {}) as Record<string, unknown>;
      switch (msg.method) {
        case "notifications/progress": {
          const token = params.progressToken;
          if (typeof token === "number") {
            const req = this.pending.get(token);
            if (req && req.resetOnProgress) {
              window.clearTimeout(req.timer);
              req.timer = window.setTimeout(() => {
                this.pending.delete(token);
                req.reject(new Error(`MCP request timed out after ${req.timeoutMs}ms.`));
              }, req.timeoutMs);
            }
          } else {
            for (const [id, req] of this.pending) {
              if (!req.resetOnProgress) continue;
              window.clearTimeout(req.timer);
              req.timer = window.setTimeout(() => {
                this.pending.delete(id);
                req.reject(new Error(`MCP request timed out after ${req.timeoutMs}ms.`));
              }, req.timeoutMs);
            }
          }
          return;
        }
        case "ui/notifications/host-context-changed": {
          const partial = params as McpUiHostContext;
          this.hostContext = { ...(this.hostContext ?? {}), ...partial };
          this.onhostcontextchanged?.(partial);
          return;
        }
        case "ui/notifications/tool-input": {
          this.ontoolinput?.(params as { arguments?: Record<string, unknown> });
          return;
        }
        case "ui/notifications/tool-result": {
          this.ontoolresult?.(params as McpUiToolResult);
          return;
        }
        case "ui/notifications/tool-cancelled": {
          this.ontoolcancelled?.(params as { reason?: string });
          return;
        }
      }
    }
  }

  request<T = unknown>(
    req: { method: string; params?: Record<string, unknown> },
    opts?: { timeout?: number; resetTimeoutOnProgress?: boolean },
  ): Promise<T> {
    if (this.closed) {
      return Promise.reject(new Error("MCP host client is closed."));
    }
    const id = this.nextId++;
    const timeoutMs = opts?.timeout ?? DEFAULT_TIMEOUT_MS;
    const resetOnProgress = Boolean(opts?.resetTimeoutOnProgress);

    return new Promise<T>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`MCP request "${req.method}" timed out after ${timeoutMs}ms.`));
      }, timeoutMs);

      this.pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
        timer,
        timeoutMs,
        resetOnProgress,
      });

      this.post({
        jsonrpc: "2.0",
        id,
        method: req.method,
        ...(req.params !== undefined ? { params: req.params } : {}),
      });
    });
  }

  notification(method: string, params?: Record<string, unknown>): void {
    if (this.closed) return;
    this.post({
      jsonrpc: "2.0",
      method,
      ...(params !== undefined ? { params } : {}),
    });
  }

  callServerTool(
    params: { name: string; arguments?: Record<string, unknown> },
    opts?: { timeout?: number },
  ): Promise<McpUiToolResult> {
    return this.request<McpUiToolResult>(
      { method: "tools/call", params },
      { timeout: opts?.timeout ?? DEFAULT_TIMEOUT_MS, resetTimeoutOnProgress: true },
    );
  }

  updateModelContext(params: {
    content?: unknown[];
    structuredContent?: Record<string, unknown>;
  }): Promise<unknown> {
    return this.request({ method: "ui/update-model-context", params });
  }

  sendMessage(params: {
    role: "user";
    content: unknown[];
  }): Promise<{ isError?: boolean }> {
    return this.request<{ isError?: boolean }>({ method: "ui/message", params });
  }

  openLink(params: { url: string }): Promise<{ isError?: boolean }> {
    return this.request<{ isError?: boolean }>({ method: "ui/open-link", params });
  }

  sendSizeChanged(params: { width?: number; height?: number }): void {
    this.notification("ui/notifications/size-changed", params);
  }

  private setupSizeChangedNotifications(): void {
    if (typeof ResizeObserver === "undefined") return;
    let scheduled = false;
    let lastW = 0;
    let lastH = 0;

    const measure = () => {
      if (scheduled || this.closed) return;
      scheduled = true;
      window.requestAnimationFrame(() => {
        scheduled = false;
        if (this.closed) return;
        const root = document.documentElement;
        const prevHeight = root.style.height;
        root.style.height = "max-content";
        const h = Math.ceil(root.getBoundingClientRect().height);
        root.style.height = prevHeight;
        const w = Math.ceil(window.innerWidth);
        if (w !== lastW || h !== lastH) {
          lastW = w;
          lastH = h;
          this.sendSizeChanged({ width: w, height: h });
        }
      });
    };

    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(document.documentElement);
    if (document.body) {
      observer.observe(document.body);
    }
    this.stopResizeObserver = () => observer.disconnect();
  }
}
