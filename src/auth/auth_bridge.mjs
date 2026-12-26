// Pi Slice Native Auth Bridge (ESM helper invoking the locally installed pi ModelRuntime)
// Never logs, prints, or returns API keys, OAuth tokens, or stored secret values.
import readline from "node:readline";
import { pathToFileURL } from "node:url";

function emit(obj) {
  process.stdout.write(`${JSON.stringify(obj)}\n`);
}

function readSingleJsonLine() {
  return new Promise((resolve, reject) => {
    let data = "";
    const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
    let done = false;
    rl.on("line", (line) => {
      if (done) return;
      const trimmed = line.trim();
      if (!trimmed) return;
      done = true;
      rl.close();
      try {
        resolve(JSON.parse(trimmed));
      } catch (err) {
        reject(new Error(`Invalid JSON on stdin: ${err instanceof Error ? err.message : String(err)}`));
      }
    });
    rl.on("close", () => {
      if (!done) {
        done = true;
        reject(new Error("Stdin closed before receiving payload."));
      }
    });
    rl.on("error", (err) => {
      if (!done) {
        done = true;
        reject(err);
      }
    });
    // Guard against unused var lint
    void data;
  });
}

function sanitizeError(err) {
  if (!err) return "Unknown error";
  const msg = err instanceof Error ? err.message : String(err);
  return msg.replace(/sk-[A-Za-z0-9_-]{8,}/g, "sk-***").slice(0, 400);
}

async function loadPiModules() {
  const entry = process.env.PI_PACKAGE_ENTRY;
  if (!entry) {
    throw new Error("PI_PACKAGE_ENTRY is not set.");
  }
  const mod = await import(pathToFileURL(entry).href);
  if (!mod.ModelRuntime) {
    throw new Error("Installed pi package does not export ModelRuntime.");
  }
  return mod;
}

async function createRuntime(ModelRuntime) {
  return ModelRuntime.create({ refreshOnCreate: false });
}

async function handleList(ModelRuntime) {
  const runtime = await createRuntime(ModelRuntime);
  try {
    const storedList = await runtime.listCredentials({
      signal: AbortSignal.timeout(10_000),
    });
    const storedMap = new Map();
    for (const item of storedList) {
      if (item && item.providerId) {
        storedMap.set(item.providerId, item.type || "api_key");
      }
    }

    const providers = [];
    for (const provider of runtime.getProviders()) {
      const hasOauth = Boolean(provider.auth && provider.auth.oauth);
      const hasApiKey = Boolean(provider.auth && provider.auth.apiKey && provider.auth.apiKey.login);
      if (!hasOauth && !hasApiKey && !storedMap.has(provider.id)) {
        continue;
      }
      const authStatus = runtime.getProviderAuthStatus(provider.id);
      const configured = Boolean(authStatus && authStatus.configured);
      const configuredType = configured
        ? runtime.isUsingOAuth(provider.id)
          ? "oauth"
          : "api_key"
        : null;
      const configuredSource = configured
        ? String(authStatus.label || authStatus.source || "")
        : null;
      const storedType = storedMap.get(provider.id) || null;
      const oauthLabel =
        provider.auth && provider.auth.oauth && typeof provider.auth.oauth.loginLabel === "string"
          ? provider.auth.oauth.loginLabel
          : null;

      providers.push({
        id: String(provider.id),
        name: String(provider.name || provider.id),
        hasOauth,
        hasApiKey,
        oauthLabel,
        configured,
        configuredType,
        configuredSource: configuredSource || null,
        stored: Boolean(storedType),
        storedType,
      });
    }

    providers.sort((a, b) => {
      if (a.configured !== b.configured) return a.configured ? -1 : 1;
      if (a.stored !== b.stored) return a.stored ? -1 : 1;
      return a.name.localeCompare(b.name);
    });

    emit({ ok: true, providers });
  } finally {
    await runtime.dispose().catch(() => {});
  }
}

async function handleLogout(ModelRuntime, providerId) {
  if (!providerId) {
    emit({ ok: false, error: "Provider ID is required." });
    process.exitCode = 1;
    return;
  }
  const runtime = await createRuntime(ModelRuntime);
  try {
    const provider = runtime.getProvider(providerId);
    const name = provider?.name || providerId;
    await runtime.logout(providerId, {
      signal: AbortSignal.timeout(15_000),
    });
    emit({ ok: true, message: `Logged out of ${name}.` });
  } finally {
    await runtime.dispose().catch(() => {});
  }
}

async function handleLoginApiKey(ModelRuntime, providerId) {
  if (!providerId) {
    emit({ ok: false, error: "Provider ID is required." });
    process.exitCode = 1;
    return;
  }
  const payload = await readSingleJsonLine();
  const apiKey = typeof payload?.apiKey === "string" ? payload.apiKey.trim() : "";
  if (!apiKey) {
    emit({ ok: false, error: "API key cannot be empty." });
    process.exitCode = 1;
    return;
  }

  const runtime = await createRuntime(ModelRuntime);
  try {
    const provider = runtime.getProvider(providerId);
    const name = provider?.name || providerId;
    await runtime.login(providerId, "api_key", {
      signal: AbortSignal.timeout(15_000),
      prompt: async () => apiKey,
      notify: () => {},
    });
    emit({ ok: true, message: `Saved API key for ${name}.` });
  } finally {
    await runtime.dispose().catch(() => {});
  }
}

async function handleLoginOAuth(ModelRuntime, SettingsManager, providerId) {
  if (!providerId) {
    emit({ type: "error", message: "Provider ID is required." });
    process.exitCode = 1;
    return;
  }

  const runtime = await createRuntime(ModelRuntime);
  const controller = new AbortController();
  const settingsManager =
    SettingsManager && typeof SettingsManager.create === "function"
      ? SettingsManager.create()
      : null;

  let pendingPrompt = null;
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
    if (msg.type === "cancel") {
      if (pendingPrompt) {
        const p = pendingPrompt;
        pendingPrompt = null;
        p.reject(new Error("Login cancelled"));
      }
      controller.abort();
      return;
    }
    if (msg.type === "prompt_response" && pendingPrompt) {
      const p = pendingPrompt;
      pendingPrompt = null;
      p.resolve(typeof msg.value === "string" ? msg.value : String(msg.value ?? ""));
    }
  });
  rl.on("close", () => {
    if (pendingPrompt) {
      const p = pendingPrompt;
      pendingPrompt = null;
      p.reject(new Error("Login cancelled"));
    }
    controller.abort();
  });

  const awaitPromptResponse = (signal) =>
    new Promise((resolve, reject) => {
      if (signal && signal.aborted) {
        reject(new Error("Login cancelled"));
        return;
      }
      let onAbort = null;
      const cleanup = () => {
        if (signal && onAbort) {
          signal.removeEventListener("abort", onAbort);
        }
      };
      pendingPrompt = {
        resolve: (val) => {
          cleanup();
          resolve(val);
        },
        reject: (err) => {
          cleanup();
          reject(err);
        },
      };
      if (signal) {
        onAbort = () => {
          if (pendingPrompt) {
            const p = pendingPrompt;
            pendingPrompt = null;
            p.reject(new Error("Login cancelled"));
          }
        };
        signal.addEventListener("abort", onAbort, { once: true });
      }
    });

  try {
    const provider = runtime.getProvider(providerId);
    const name = provider?.name || providerId;
    emit({ type: "progress", message: `Starting ${name} sign-in…` });

    const loginOpts =
      settingsManager && typeof settingsManager.getOrCreateDeviceId === "function"
        ? { getDeviceId: () => settingsManager.getOrCreateDeviceId() }
        : undefined;

    await runtime.login(
      providerId,
      "oauth",
      {
        signal: controller.signal,
        prompt: (prompt) => {
          emit({
            type: "prompt",
            kind: String(prompt.type || "text"),
            message: String(prompt.message || "Enter response"),
            placeholder: typeof prompt.placeholder === "string" ? prompt.placeholder : null,
            options: Array.isArray(prompt.options)
              ? prompt.options.map((o) => ({
                  id: String(o.id),
                  label: String(o.label || o.id),
                }))
              : [],
          });
          return awaitPromptResponse(prompt.signal || controller.signal);
        },
        notify: (ev) => {
          if (!ev || typeof ev !== "object") return;
          if (ev.type === "auth_url") {
            emit({
              type: "auth_url",
              url: String(ev.url || ""),
              instructions: typeof ev.instructions === "string" ? ev.instructions : null,
            });
          } else if (ev.type === "device_code") {
            emit({
              type: "device_code",
              userCode: String(ev.userCode || ev.user_code || ""),
              verificationUri: String(ev.verificationUri || ev.verification_uri || ev.url || ""),
              instructions: typeof ev.instructions === "string" ? ev.instructions : null,
            });
          } else if (ev.type === "info") {
            emit({ type: "info", message: String(ev.message || "") });
          } else if (ev.message) {
            emit({ type: "progress", message: String(ev.message) });
          }
        },
      },
      loginOpts,
    );

    const signedInLabel =
      provider?.auth?.oauth?.signedInLabel || `Signed in to ${name}.`;
    emit({ type: "completed", message: String(signedInLabel) });
  } catch (err) {
    const msg = sanitizeError(err);
    if (msg === "Login cancelled" || controller.signal.aborted) {
      emit({ type: "cancelled", message: "Sign-in cancelled." });
    } else {
      emit({ type: "error", message: msg });
      process.exitCode = 1;
    }
  } finally {
    rl.close();
    await runtime.dispose().catch(() => {});
  }
}

async function main() {
  const [, , cmd, providerId] = process.argv;
  try {
    const { ModelRuntime, SettingsManager } = await loadPiModules();
    if (cmd === "list") {
      await handleList(ModelRuntime);
    } else if (cmd === "logout") {
      await handleLogout(ModelRuntime, providerId);
    } else if (cmd === "login-apikey") {
      await handleLoginApiKey(ModelRuntime, providerId);
    } else if (cmd === "login-oauth") {
      await handleLoginOAuth(ModelRuntime, SettingsManager, providerId);
    } else {
      emit({ ok: false, error: `Unknown auth bridge command: ${cmd || ""}` });
      process.exitCode = 1;
    }
  } catch (err) {
    const msg = sanitizeError(err);
    if (cmd === "login-oauth") {
      emit({ type: "error", message: msg });
    } else {
      emit({ ok: false, error: msg });
    }
    process.exitCode = 1;
  }
}

void main();
