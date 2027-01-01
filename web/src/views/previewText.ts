import { sanitizeXmlToolCalls } from "./xmlToolSanitizer";

/**
 * Shared client-side preview sanitizer for Pi and Native AGY cards, stacked decks, and History.
 * Unwraps JSON-quoted strings (including backend-truncated leading quotes), unescapes literal
 * newlines/quotes, strips leaked XML tool calls and markdown chrome, and collapses to one line.
 */
export function cleanPreviewText(raw: string): string {
  if (!raw) return "";
  let text = raw.trim();
  if (!text) return "";

  if (text.length >= 2 && text.startsWith('"') && text.endsWith('"')) {
    try {
      const parsed = JSON.parse(text);
      if (typeof parsed === "string") text = parsed;
    } catch {
      text = text.slice(1, -1);
    }
  } else if (text.startsWith('"') || text.startsWith("“")) {
    // Handle backend-truncated JSON-quoted previews like `"# 对 pro...` or `"已核验...`
    text = text.slice(1);
    if ((text.endsWith('"') && !text.endsWith('\\"')) || text.endsWith("”")) {
      text = text.slice(0, -1);
    }
  }

  if (text.includes("\\n") || text.includes("\\r\\n") || text.includes('\\"')) {
    text = text
      .replace(/\\r\\n/g, "\n")
      .replace(/\\n/g, "\n")
      .replace(/\\t/g, " ")
      .replace(/\\"/g, '"');
  }

  text = sanitizeXmlToolCalls(text)
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
    .replace(/^[ \t]*#{1,6}[ \t]+/gm, "")
    .replace(/^[ \t]*(?:-{3,}|\*{3,}|_{3,})[ \t]*$/gm, "")
    .replace(/^[ \t]*[-*>+][ \t]+/gm, "")
    .replace(/\*\*/g, "")
    .replace(/__/g, "")
    .replace(/~~/g, "")
    .replace(/`/g, "");

  const lines = text
    .split(/\r?\n+/)
    .map((l) => l.replace(/[ \t]+/g, " ").trim())
    .filter(Boolean);

  if (lines.length === 0) return "";
  if (
    lines.length > 1 &&
    /^(yaml|yml|json|toml|markdown|md|sh|bash|text)$/i.test(lines[0])
  ) {
    lines.shift();
  }

  let out = lines[0] ?? "";
  for (let i = 1; i < lines.length; i += 1) {
    const sep = /[.!?。！？:：;；—–-]$/.test(out) ? " " : " — ";
    out += sep + lines[i];
  }

  return out
    .replace(/^["“”]\s*(?=[#*\-`>\p{L}\p{N}])/u, "")
    .replace(/(^|\s)#{1,6}\s+/g, "$1")
    .replace(/(^|\s)\*(\S)/g, "$1$2")
    .replace(/(\S)\*(\s|$)/g, "$1$2")
    .replace(/\s+/g, " ")
    .trim();
}
