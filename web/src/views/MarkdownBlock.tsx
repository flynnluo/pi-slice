import { useMemo } from "preact/hooks";
import { highlightCode } from "./highlight";

export interface MarkdownBlockProps {
  text: string;
  streaming?: boolean;
  cwd?: string;
  className?: string;
}

const KNOWN_BARE_FILENAMES = new Set([
  "Makefile",
  "Dockerfile",
  "Cargo.toml",
  "Cargo.lock",
  "package.json",
  "package-lock.json",
  "tsconfig.json",
  "README.md",
  "LICENSE",
  "CHANGELOG.md",
  "AGENTS.md",
  "SKILL.md",
  ".gitignore",
  ".env",
  ".env.example",
]);

const KNOWN_EXTENSIONS = new Set([
  "rs",
  "ts",
  "tsx",
  "js",
  "jsx",
  "mjs",
  "cjs",
  "json",
  "jsonl",
  "toml",
  "yaml",
  "yml",
  "md",
  "mdx",
  "css",
  "scss",
  "less",
  "html",
  "htm",
  "xml",
  "svg",
  "sql",
  "sh",
  "bash",
  "zsh",
  "fish",
  "py",
  "go",
  "c",
  "h",
  "cc",
  "cpp",
  "cxx",
  "hpp",
  "java",
  "kt",
  "kts",
  "swift",
  "rb",
  "php",
  "lua",
  "zig",
  "nix",
  "vue",
  "svelte",
  "astro",
  "proto",
  "graphql",
  "gql",
  "prisma",
  "lock",
  "txt",
  "log",
  "ini",
  "cfg",
  "conf",
  "env",
  "csv",
  "tsv",
  "wasm",
  "png",
  "jpg",
  "jpeg",
  "webp",
  "gif",
]);

export function escapeHtml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function escapeAttr(raw: string): string {
  return escapeHtml(raw)
    .replace(/\r/g, "&#13;")
    .replace(/\n/g, "&#10;");
}

function sanitizeExternalUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (/^(https?:|mailto:)/i.test(trimmed)) {
    return trimmed;
  }
  return null;
}

/**
 * Detects whether an inline code token or path link refers to a workspace file,
 * optionally carrying a `:line`, `:line:col`, or `#L10[-L20]` locator.
 * Rejects URLs, CLI flags, version strings (`v1.0.0`), and model IDs (`openai/gpt-5`).
 */
export function detectFileReference(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0 || trimmed.length > 260) return null;
  if (/\s/.test(trimmed)) return null;
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(trimmed)) return null;
  if (trimmed.startsWith("-") || trimmed.startsWith("@")) return null;
  if (/[*?"<>|{}()[\]$`!]/.test(trimmed)) return null;

  // Strip optional line/column or line-range locator suffix
  let pathPart = trimmed;
  const hashLineMatch = /#L\d+(?:-L?\d+)?$/i.exec(pathPart);
  if (hashLineMatch) {
    pathPart = pathPart.slice(0, hashLineMatch.index);
  } else {
    const colonLineMatch = /:(\d+)(?:[-:](\d+))?$/.exec(pathPart);
    if (colonLineMatch) {
      pathPart = pathPart.slice(0, colonLineMatch.index);
    }
  }

  if (pathPart.length === 0 || pathPart.endsWith("/")) return null;

  const segments = pathPart.split("/");
  const base = segments[segments.length - 1];
  if (!base || base === "." || base === "..") return null;

  if (KNOWN_BARE_FILENAMES.has(base)) {
    return trimmed;
  }

  const dotIdx = base.lastIndexOf(".");
  if (dotIdx <= 0 || dotIdx === base.length - 1) {
    return null;
  }

  const ext = base.slice(dotIdx + 1).toLowerCase();
  if (!KNOWN_EXTENSIONS.has(ext)) {
    return null;
  }

  // Require either a path separator, relative prefix, or explicit non-ambiguous extension
  const hasSlash = segments.length > 1;
  if (!hasSlash) {
    // Avoid catching plain prose tokens like `e.g` (already filtered by KNOWN_EXTENSIONS)
    // or version-like `v1.0` (ext would be numeric, already filtered)
    if (!/^[A-Za-z0-9_.-]+$/.test(base)) return null;
  }

  return trimmed;
}

interface InlineCodeToken {
  content: string;
  fileRef: string | null;
}

function safeDecodeUri(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

function shortenFileDisplayLabel(raw: string, cwd?: string): string {
  const norm = raw.replace(/\\/g, "/");
  if (cwd) {
    const normCwd = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
    if (normCwd && normCwd !== "/" && norm.startsWith(`${normCwd}/`)) {
      return norm.slice(normCwd.length + 1);
    }
  }
  const homeMatch = /^\/(?:Users|home)\/[^/]+\/(.+)$/.exec(norm);
  if (homeMatch) {
    return `~/${homeMatch[1]}`;
  }
  return raw;
}

function renderInline(raw: string, cwd?: string): string {
  const htmlTokens: string[] = [];
  const codeTokens: InlineCodeToken[] = [];

  const stashHtml = (html: string): string => {
    const idx = htmlTokens.length;
    htmlTokens.push(html);
    return `\u0000H${idx}\u0000`;
  };

  const stashCode = (content: string, fileRef: string | null): string => {
    const idx = codeTokens.length;
    codeTokens.push({ content, fileRef });
    return `\u0000C${idx}\u0000`;
  };

  const restoreLabelCodes = (escapedLabel: string): string =>
    escapedLabel.replace(/\u0000C(\d+)\u0000/g, (_m, idxStr: string) => {
      const tok = codeTokens[Number.parseInt(idxStr, 10)];
      return tok ? `<code class="md-inline-code">${escapeHtml(tok.content)}</code>` : "";
    });

  // 1. Protect inline code spans first (supports single and multi-backtick spans)
  let work = raw.replace(/(`+)([\s\S]*?)\1/g, (_m, _ticks: string, body: string) => {
    const content = body.length >= 2 && body.startsWith(" ") && body.endsWith(" ")
      ? body.slice(1, -1)
      : body;
    return stashCode(content, detectFileReference(content));
  });

  // 2. Markdown links [label](target) — never nest <button> inside <a> or <button>
  work = work.replace(/\[([^\]]+)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g, (_m, label: string, target: string) => {
    const formattedLabel = restoreLabelCodes(formatEmphasis(escapeHtml(label)));
    const safeUrl = sanitizeExternalUrl(target);
    if (safeUrl) {
      return stashHtml(
        `<a class="md-link" href="${escapeAttr(safeUrl)}" data-external-href="${escapeAttr(safeUrl)}" rel="noopener noreferrer">${formattedLabel}</a>`,
      );
    }
    if (target.startsWith("file://")) {
      const localPath = safeDecodeUri(target.slice("file://".length));
      return stashHtml(
        `<span role="button" tabindex="0" class="md-file-code md-file-link" data-file-ref="${escapeAttr(localPath)}" title="Open ${escapeAttr(localPath)}">${formattedLabel}</span>`,
      );
    }
    const fileRef = detectFileReference(target);
    if (fileRef) {
      return stashHtml(
        `<span role="button" tabindex="0" class="md-file-code md-file-link" data-file-ref="${escapeAttr(fileRef)}" title="Open ${escapeAttr(fileRef)}">${formattedLabel}</span>`,
      );
    }
    return formattedLabel;
  });

  // 3. Escape all remaining raw HTML
  work = escapeHtml(work);

  // 4. Bare autolinks (https:// or http://) without swallowing HTML entities
  work = work.replace(
    /(^|[\s(]|&lt;)(https?:\/\/[^\s<>"')]+)/g,
    (_m, lead: string, url: string) => {
      let cleanUrl = url;
      let trailing = "";
      const entityStop = /(&(lt|gt|quot|#39);.*)$/.exec(cleanUrl);
      if (entityStop) {
        trailing = entityStop[1] + trailing;
        cleanUrl = cleanUrl.slice(0, entityStop.index);
      }
      while (/[.,;:!?]$/.test(cleanUrl)) {
        trailing = cleanUrl.slice(-1) + trailing;
        cleanUrl = cleanUrl.slice(0, -1);
      }
      if (!cleanUrl) return lead + url;
      const unescaped = cleanUrl.replace(/&amp;/g, "&");
      return (
        lead +
        stashHtml(
          `<a class="md-link" href="${escapeAttr(unescaped)}" data-external-href="${escapeAttr(unescaped)}" rel="noopener noreferrer">${cleanUrl}</a>`,
        ) +
        trailing
      );
    },
  );

  // 5. Emphasis & strikethrough
  work = formatEmphasis(work);

  // 6. Restore standalone inline code tokens (turning file refs into clickable buttons)
  work = work.replace(/\u0000C(\d+)\u0000/g, (_m, idxStr: string) => {
    const tok = codeTokens[Number.parseInt(idxStr, 10)];
    if (!tok) return "";
    if (tok.fileRef) {
      const displayLabel = shortenFileDisplayLabel(tok.content, cwd);
      return `<span role="button" tabindex="0" class="md-file-code" data-file-ref="${escapeAttr(tok.fileRef)}" title="Open ${escapeAttr(tok.fileRef)}"><code>${escapeHtml(displayLabel)}</code></span>`;
    }
    return `<code class="md-inline-code">${escapeHtml(tok.content)}</code>`;
  });

  // 7. Restore stashed HTML tokens (links / file-links)
  return work.replace(/\u0000H(\d+)\u0000/g, (_m, idxStr: string) => {
    const idx = Number.parseInt(idxStr, 10);
    return htmlTokens[idx] ?? "";
  });
}

function formatEmphasis(escaped: string): string {
  let out = escaped;
  out = out.replace(/~~([^~\n]+?)~~/g, "<del>$1</del>");
  out = out.replace(/\*\*\*([^*\n]+?)\*\*\*/g, "<strong><em>$1</em></strong>");
  out = out.replace(/\*\*([^\s\n](?:(?!\*\*)[^\n]*?[^\s\n])?)\*\*/g, "<strong>$1</strong>");
  out = out.replace(/(^|[^\w])__([^\s\n](?:(?!__)[^\n]*?[^\s\n])?)__(?=[^\w]|$)/g, "$1<strong>$2</strong>");
  out = out.replace(/(^|[^*])\*([^*\n]+?)\*(?!\*)/g, "$1<em>$2</em>");
  out = out.replace(/(^|[^\w])_([^_\n]+?)_(?=[^\w]|$)/g, "$1<em>$2</em>");
  return out;
}

function renderCodeBlock(code: string, lang: string, unclosed: boolean): string {
  const cleanLang = lang.trim().toLowerCase().replace(/[^a-z0-9_+#.-]/g, "");
  const displayLang = cleanLang || "text";
  const streamingClass = unclosed ? " is-streaming" : "";
  return (
    `<div class="md-code-block${streamingClass}" data-lang="${escapeAttr(displayLang)}">` +
    `<div class="md-code-header">` +
    `<span class="md-code-lang">${escapeHtml(displayLang)}</span>` +
    `<div class="md-code-actions">` +
    `<button type="button" class="code-wrap-btn" aria-pressed="false" title="Toggle line wrap">Wrap</button>` +
    `<button type="button" class="code-copy-btn" data-code="${escapeAttr(code)}" title="Copy code">Copy</button>` +
    `</div>` +
    `</div>` +
    `<pre class="md-code-pre"><code>${highlightCode(code, displayLang)}</code></pre>` +
    `</div>`
  );
}

function isTableSeparator(line: string): boolean {
  const trimmed = line.trim();
  if (!trimmed.includes("-")) return false;
  const stripped = trimmed.replace(/^\|/, "").replace(/\|$/, "");
  const cells = stripped.split("|");
  if (cells.length === 0) return false;
  return cells.every((cell) => /^\s*:?-{3,}:?\s*$/.test(cell));
}

function parseTableCells(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((c) => c.trim());
}

function parseTableAlignments(line: string): Array<"left" | "center" | "right"> {
  return parseTableCells(line).map((cell) => {
    const left = cell.startsWith(":");
    const right = cell.endsWith(":");
    if (left && right) return "center";
    if (right) return "right";
    return "left";
  });
}

function isBlockStarter(lines: string[], idx: number): boolean {
  const line = lines[idx];
  const trimmed = line.trim();
  if (trimmed.length === 0) return true;
  if (/^(`{3,}|~{3,})/.test(trimmed)) return true;
  if (/^#{1,6}\s+/.test(trimmed)) return true;
  if (/^([-*_])\s*\1\s*\1[\s\-*_]*$/.test(trimmed)) return true;
  if (/^>\s?/.test(trimmed)) return true;
  if (/^\s*[-*+]\s+/.test(line)) return true;
  if (/^\s*\d+[.)]\s+/.test(line)) return true;
  if (
    trimmed.includes("|") &&
    idx + 1 < lines.length &&
    isTableSeparator(lines[idx + 1])
  ) {
    return true;
  }
  return false;
}

interface ListItemMatch {
  indent: number;
  ordered: boolean;
  start: number;
  body: string;
}

function measureIndent(raw: string): number {
  let col = 0;
  for (let k = 0; k < raw.length; k++) {
    const ch = raw[k];
    if (ch === " ") col += 1;
    else if (ch === "\t") col += 2;
    else break;
  }
  return col;
}

function matchListItem(line: string): ListItemMatch | null {
  const ul = /^(\s*)[-*+]\s+(.*)$/.exec(line);
  if (ul) {
    return {
      indent: measureIndent(ul[1]),
      ordered: false,
      start: 1,
      body: ul[2],
    };
  }
  const ol = /^(\s*)(\d+)[.)]\s+(.*)$/.exec(line);
  if (ol) {
    return {
      indent: measureIndent(ol[1]),
      ordered: true,
      start: Number.parseInt(ol[2], 10),
      body: ol[3],
    };
  }
  return null;
}

function parseListBlock(
  lines: string[],
  startIdx: number,
  baseIndent: number,
  ordered: boolean,
  options?: { streaming?: boolean; cwd?: string },
): { html: string; nextIdx: number } {
  const first = matchListItem(lines[startIdx]);
  const startNum = ordered && first ? first.start : 1;
  const tag = ordered ? "ol" : "ul";
  const items: string[] = [];
  let i = startIdx;

  while (i < lines.length) {
    const m = matchListItem(lines[i]);
    if (!m || m.indent !== baseIndent || m.ordered !== ordered) break;

    let itemBody = m.body;
    const nestedParts: string[] = [];
    i++;

    while (i < lines.length) {
      const next = lines[i];

      if (next.trim().length === 0) {
        let peekIdx = i;
        while (peekIdx < lines.length && lines[peekIdx].trim().length === 0) {
          peekIdx++;
        }
        if (peekIdx >= lines.length) {
          i = peekIdx;
          break;
        }
        const peekList = matchListItem(lines[peekIdx]);
        if (peekList && peekList.indent > baseIndent) {
          i = peekIdx;
          continue;
        }
        if (peekList && peekList.indent === baseIndent && peekList.ordered === ordered) {
          i = peekIdx;
          break;
        }
        const peekIndent = measureIndent(lines[peekIdx]);
        if (peekIndent > baseIndent) {
          i = peekIdx;
          continue;
        }
        break;
      }

      const nextList = matchListItem(next);
      if (nextList) {
        if (nextList.indent > baseIndent) {
          const sub = parseListBlock(lines, i, nextList.indent, nextList.ordered, options);
          nestedParts.push(sub.html);
          i = sub.nextIdx > i ? sub.nextIdx : i + 1;
          continue;
        }
        break;
      }

      const nextIndent = measureIndent(next);
      if (nextIndent <= baseIndent) break;

      const trimmedNext = next.trim();
      const fenceMatch = /^(`{3,}|~{3,})([^\n]*)$/.exec(trimmedNext);
      if (fenceMatch) {
        const marker = fenceMatch[1];
        const markerChar = marker[0];
        const markerLen = marker.length;
        const lang = fenceMatch[2].trim().split(/\s+/)[0] ?? "";
        i++;
        const codeLines: string[] = [];
        let closed = false;
        while (i < lines.length) {
          const closeLine = lines[i].trim();
          if (
            closeLine.length >= markerLen &&
            closeLine.startsWith(markerChar.repeat(markerLen)) &&
            new RegExp(`^\\${markerChar}{${markerLen},}\\s*$`).test(closeLine)
          ) {
            closed = true;
            i++;
            break;
          }
          codeLines.push(lines[i].replace(new RegExp(`^\\s{0,${nextIndent}}`), ""));
          i++;
        }
        nestedParts.push(
          renderCodeBlock(codeLines.join("\n"), lang, !closed && Boolean(options?.streaming)),
        );
        continue;
      }

      itemBody += " " + trimmedNext;
      i++;
    }

    const nestedHtml = nestedParts.join("");
    const taskMatch = /^\[(x|X| )\]\s+(.*)$/.exec(itemBody);
    if (taskMatch) {
      const checked = taskMatch[1].toLowerCase() === "x";
      items.push(
        `<li class="md-task-item"><span class="md-checkbox${checked ? " is-checked" : ""}" aria-hidden="true">${checked ? "✓" : ""}</span><span>${renderInline(taskMatch[2], options?.cwd)}${nestedHtml}</span></li>`,
      );
    } else {
      items.push(`<li>${renderInline(itemBody, options?.cwd)}${nestedHtml}</li>`);
    }
  }

  const startAttr = ordered && startNum !== 1 ? ` start="${startNum}"` : "";
  return {
    html: `<${tag} class="md-list md-${tag}"${startAttr}>${items.join("")}</${tag}>`,
    nextIdx: i,
  };
}

export function renderMarkdownToHtml(
  text: string,
  options?: { streaming?: boolean; cwd?: string },
): string {
  if (!text) return "";
  const streaming = Boolean(options?.streaming);
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  const out: string[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (trimmed.length === 0) {
      i++;
      continue;
    }

    // 1. Fenced code block (gracefully handles unclosed fence when streaming or at EOF)
    const fenceMatch = /^(`{3,}|~{3,})([^\n]*)$/.exec(trimmed);
    if (fenceMatch) {
      const marker = fenceMatch[1];
      const markerChar = marker[0];
      const markerLen = marker.length;
      const lang = fenceMatch[2].trim().split(/\s+/)[0] ?? "";
      i++;
      const codeLines: string[] = [];
      let closed = false;
      while (i < lines.length) {
        const closeLine = lines[i].trim();
        if (
          closeLine.length >= markerLen &&
          closeLine.startsWith(markerChar.repeat(markerLen)) &&
          new RegExp(`^\\${markerChar}{${markerLen},}\\s*$`).test(closeLine)
        ) {
          closed = true;
          i++;
          break;
        }
        codeLines.push(lines[i]);
        i++;
      }
      out.push(renderCodeBlock(codeLines.join("\n"), lang, !closed && streaming));
      continue;
    }

    // 2. Horizontal rule
    if (/^([-*_])\s*\1\s*\1[\s\-*_]*$/.test(trimmed)) {
      out.push('<hr class="md-hr" />');
      i++;
      continue;
    }

    // 3. Heading (h1-h4; h5/h6 map to h4 with modifier class)
    const headingMatch = /^(#{1,6})\s+(.*)$/.exec(trimmed);
    if (headingMatch) {
      const rawLevel = headingMatch[1].length;
      const tagLevel = Math.min(rawLevel, 4);
      const headingText = headingMatch[2].replace(/\s+#+\s*$/, "");
      out.push(
        `<h${tagLevel} class="md-heading md-h${rawLevel}">${renderInline(headingText, options?.cwd)}</h${tagLevel}>`,
      );
      i++;
      continue;
    }

    // 4. Blockquote
    if (/^>\s?/.test(trimmed)) {
      const quoteLines: string[] = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        quoteLines.push(lines[i].replace(/^\s*>\s?/, ""));
        i++;
      }
      out.push(
        `<blockquote class="md-blockquote">${renderMarkdownToHtml(quoteLines.join("\n"), options)}</blockquote>`,
      );
      continue;
    }

    // 5. GFM Table
    if (
      trimmed.includes("|") &&
      i + 1 < lines.length &&
      isTableSeparator(lines[i + 1])
    ) {
      const headers = parseTableCells(lines[i]);
      const aligns = parseTableAlignments(lines[i + 1]);
      i += 2;
      const bodyRows: string[][] = [];
      while (i < lines.length) {
        const rowTrimmed = lines[i].trim();
        if (rowTrimmed.length === 0 || !rowTrimmed.includes("|")) break;
        bodyRows.push(parseTableCells(lines[i]));
        i++;
      }

      const thead =
        "<thead><tr>" +
        headers
          .map((cell, idx) => {
            const align = aligns[idx] ?? "left";
            return `<th style="text-align:${align}">${renderInline(cell, options?.cwd)}</th>`;
          })
          .join("") +
        "</tr></thead>";

      const tbody =
        "<tbody>" +
        bodyRows
          .map(
            (cells) =>
              "<tr>" +
              headers
                .map((_, idx) => {
                  const align = aligns[idx] ?? "left";
                  return `<td style="text-align:${align}">${renderInline(cells[idx] ?? "", options?.cwd)}</td>`;
                })
                .join("") +
              "</tr>",
          )
          .join("") +
        "</tbody>";

      out.push(`<div class="md-table-wrap"><table class="md-table">${thead}${tbody}</table></div>`);
      continue;
    }

    // 6. Unordered or Ordered List (supports nested sub-lists & <ol start="N">)
    const listMatch = matchListItem(line);
    if (listMatch) {
      const parsed = parseListBlock(lines, i, listMatch.indent, listMatch.ordered, options);
      out.push(parsed.html);
      i = parsed.nextIdx > i ? parsed.nextIdx : i + 1;
      continue;
    }

    // 7. Paragraph
    const paraLines: string[] = [];
    while (i < lines.length) {
      const cur = lines[i];
      if (paraLines.length > 0 && isBlockStarter(lines, i)) {
        break;
      }
      paraLines.push(cur);
      i++;
    }

    const renderedPara = paraLines
      .map((pl, idx) => {
        const isLast = idx === paraLines.length - 1;
        if (!isLast && (pl.endsWith("  ") || pl.endsWith("\\"))) {
          return renderInline(pl.replace(/(?:  |\\)$/, ""), options?.cwd) + "<br />";
        }
        return renderInline(pl.trimEnd(), options?.cwd) + (isLast ? "" : "<br />");
      })
      .join("");

    out.push(`<p class="md-p">${renderedPara}</p>`);
  }

  return out.join("");
}

export function MarkdownBlock({
  text,
  streaming = false,
  cwd,
  className,
}: MarkdownBlockProps) {
  const html = useMemo(
    () => renderMarkdownToHtml(text, { streaming, cwd }),
    [text, streaming, cwd],
  );

  return (
    <div
      class={className ? `md-root ${className}` : "md-root"}
      dangerouslySetInnerHTML={{ __html: html }}
    />
  );
}
