import { useMemo, useState } from "preact/hooks";
import type { ToolDiff } from "../types";

export interface DiffViewProps {
  diff?: ToolDiff | null;
  before?: string | null;
  after?: string | null;
  unified?: string | null;
  filePath?: string | null;
  maxLines?: number;
  onOpenFile?: (path: string) => void;
}

type DiffRowKind = "ctx" | "add" | "del" | "hunk";

interface DiffRow {
  kind: DiffRowKind;
  oldLine: number | null;
  newLine: number | null;
  text: string;
}

interface CollapsedSegment {
  type: "collapsed";
  id: string;
  rows: DiffRow[];
}

interface VisibleSegment {
  type: "rows";
  rows: DiffRow[];
}

type DiffSegment = CollapsedSegment | VisibleSegment;

interface ComputedDiff {
  rows: DiffRow[];
  added: number;
  removed: number;
  inferredPath: string | null;
  truncatedLcs: boolean;
}

const MAX_LCS_SIDE = 400;
const MAX_LCS_CELLS = 160_000;
const CONTEXT_RADIUS = 3;
const COLLAPSE_THRESHOLD = 8;
const DEFAULT_MAX_LINES = 240;

function splitLines(text: string): string[] {
  if (text.length === 0) return [];
  const normalized = text.replace(/\r\n/g, "\n");
  const lines = normalized.split("\n");
  if (lines.length > 0 && lines[lines.length - 1] === "") {
    lines.pop();
  }
  return lines;
}

export function parseUnifiedDiff(unified: string): ComputedDiff {
  const rawLines = unified.replace(/\r\n/g, "\n").split("\n");
  const rows: DiffRow[] = [];
  let added = 0;
  let removed = 0;
  let inferredPath: string | null = null;
  let oldLine = 1;
  let newLine = 1;
  let sawHunk = false;

  const hunkRe = /^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@(.*)$/;

  for (let i = 0; i < rawLines.length; i++) {
    const line = rawLines[i];
    if (i === rawLines.length - 1 && line === "") break;

    if (line.startsWith("diff --git ") || line.startsWith("index ")) {
      continue;
    }
    if (line.startsWith("--- ")) {
      continue;
    }
    if (line.startsWith("+++ ")) {
      const candidate = line.slice(4).trim().replace(/^b\//, "");
      if (candidate && candidate !== "/dev/null") {
        inferredPath = candidate;
      }
      continue;
    }

    const hunkMatch = hunkRe.exec(line);
    if (hunkMatch) {
      sawHunk = true;
      oldLine = Number.parseInt(hunkMatch[1], 10) || 1;
      newLine = Number.parseInt(hunkMatch[2], 10) || 1;
      rows.push({
        kind: "hunk",
        oldLine: null,
        newLine: null,
        text: line,
      });
      continue;
    }

    if (line.startsWith("\\ No newline at end of file")) {
      continue;
    }

    if (line.startsWith("+")) {
      added++;
      rows.push({
        kind: "add",
        oldLine: null,
        newLine: newLine++,
        text: line.slice(1),
      });
    } else if (line.startsWith("-")) {
      removed++;
      rows.push({
        kind: "del",
        oldLine: oldLine++,
        newLine: null,
        text: line.slice(1),
      });
    } else if (line.startsWith(" ")) {
      rows.push({
        kind: "ctx",
        oldLine: oldLine++,
        newLine: newLine++,
        text: line.slice(1),
      });
    } else if (sawHunk || rows.length > 0) {
      rows.push({
        kind: "ctx",
        oldLine: oldLine++,
        newLine: newLine++,
        text: line,
      });
    }
  }

  return { rows, added, removed, inferredPath, truncatedLcs: false };
}

export function computeBoundedDiff(before: string, after: string): ComputedDiff {
  const a = splitLines(before);
  const b = splitLines(after);

  let prefix = 0;
  const minLen = Math.min(a.length, b.length);
  while (prefix < minLen && a[prefix] === b[prefix]) {
    prefix++;
  }

  let suffix = 0;
  while (
    suffix < minLen - prefix &&
    a[a.length - 1 - suffix] === b[b.length - 1 - suffix]
  ) {
    suffix++;
  }

  const rows: DiffRow[] = [];
  let added = 0;
  let removed = 0;

  for (let i = 0; i < prefix; i++) {
    rows.push({
      kind: "ctx",
      oldLine: i + 1,
      newLine: i + 1,
      text: a[i],
    });
  }

  const midAStart = prefix;
  const midAEnd = a.length - suffix;
  const midBStart = prefix;
  const midBEnd = b.length - suffix;
  const m = midAEnd - midAStart;
  const n = midBEnd - midBStart;

  let truncatedLcs = false;

  if (m === 0 && n > 0) {
    for (let j = 0; j < n; j++) {
      added++;
      rows.push({
        kind: "add",
        oldLine: null,
        newLine: midBStart + j + 1,
        text: b[midBStart + j],
      });
    }
  } else if (n === 0 && m > 0) {
    for (let i = 0; i < m; i++) {
      removed++;
      rows.push({
        kind: "del",
        oldLine: midAStart + i + 1,
        newLine: null,
        text: a[midAStart + i],
      });
    }
  } else if (m > 0 && n > 0) {
    if (m <= MAX_LCS_SIDE && n <= MAX_LCS_SIDE && m * n <= MAX_LCS_CELLS) {
      // Exact bounded LCS using flat typed array
      const cols = n + 1;
      const dp = new Uint16Array((m + 1) * cols);

      for (let i = m - 1; i >= 0; i--) {
        const lineA = a[midAStart + i];
        const rowOffset = i * cols;
        const nextRowOffset = (i + 1) * cols;
        for (let j = n - 1; j >= 0; j--) {
          if (lineA === b[midBStart + j]) {
            dp[rowOffset + j] = dp[nextRowOffset + j + 1] + 1;
          } else {
            const down = dp[nextRowOffset + j];
            const right = dp[rowOffset + j + 1];
            dp[rowOffset + j] = down >= right ? down : right;
          }
        }
      }

      let i = 0;
      let j = 0;
      while (i < m && j < n) {
        if (a[midAStart + i] === b[midBStart + j]) {
          rows.push({
            kind: "ctx",
            oldLine: midAStart + i + 1,
            newLine: midBStart + j + 1,
            text: a[midAStart + i],
          });
          i++;
          j++;
        } else if (dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)]) {
          removed++;
          rows.push({
            kind: "del",
            oldLine: midAStart + i + 1,
            newLine: null,
            text: a[midAStart + i],
          });
          i++;
        } else {
          added++;
          rows.push({
            kind: "add",
            oldLine: null,
            newLine: midBStart + j + 1,
            text: b[midBStart + j],
          });
          j++;
        }
      }

      while (i < m) {
        removed++;
        rows.push({
          kind: "del",
          oldLine: midAStart + i + 1,
          newLine: null,
          text: a[midAStart + i],
        });
        i++;
      }
      while (j < n) {
        added++;
        rows.push({
          kind: "add",
          oldLine: null,
          newLine: midBStart + j + 1,
          text: b[midBStart + j],
        });
        j++;
      }
    } else {
      // Bounded fallback for large files: emit prefix/suffix-trimmed change hunk
      truncatedLcs = true;
      rows.push({
        kind: "hunk",
        oldLine: null,
        newLine: null,
        text: `@@ -${midAStart + 1},${m} +${midBStart + 1},${n} @@ (large diff fallback)`,
      });
      for (let i = 0; i < m; i++) {
        removed++;
        rows.push({
          kind: "del",
          oldLine: midAStart + i + 1,
          newLine: null,
          text: a[midAStart + i],
        });
      }
      for (let j = 0; j < n; j++) {
        added++;
        rows.push({
          kind: "add",
          oldLine: null,
          newLine: midBStart + j + 1,
          text: b[midBStart + j],
        });
      }
    }
  }

  const suffixAStart = a.length - suffix;
  const suffixBStart = b.length - suffix;
  for (let k = 0; k < suffix; k++) {
    rows.push({
      kind: "ctx",
      oldLine: suffixAStart + k + 1,
      newLine: suffixBStart + k + 1,
      text: a[suffixAStart + k],
    });
  }

  return { rows, added, removed, inferredPath: null, truncatedLcs };
}

function buildSegments(rows: DiffRow[]): DiffSegment[] {
  if (rows.length === 0) return [];

  const keep = new Uint8Array(rows.length);
  let hasChange = false;

  for (let i = 0; i < rows.length; i++) {
    if (rows[i].kind !== "ctx") {
      hasChange = true;
      const start = Math.max(0, i - CONTEXT_RADIUS);
      const end = Math.min(rows.length - 1, i + CONTEXT_RADIUS);
      for (let k = start; k <= end; k++) {
        keep[k] = 1;
      }
    }
  }

  if (!hasChange) {
    if (rows.length <= COLLAPSE_THRESHOLD) {
      return [{ type: "rows", rows }];
    }
    return [
      { type: "rows", rows: rows.slice(0, CONTEXT_RADIUS) },
      {
        type: "collapsed",
        id: `span-${CONTEXT_RADIUS}-${rows.length - CONTEXT_RADIUS}`,
        rows: rows.slice(CONTEXT_RADIUS, rows.length - CONTEXT_RADIUS),
      },
      { type: "rows", rows: rows.slice(rows.length - CONTEXT_RADIUS) },
    ];
  }

  const segments: DiffSegment[] = [];
  let i = 0;
  while (i < rows.length) {
    if (keep[i] === 1) {
      const start = i;
      while (i < rows.length && keep[i] === 1) i++;
      segments.push({ type: "rows", rows: rows.slice(start, i) });
    } else {
      const start = i;
      while (i < rows.length && keep[i] === 0) i++;
      const span = rows.slice(start, i);
      if (span.length >= COLLAPSE_THRESHOLD) {
        segments.push({
          type: "collapsed",
          id: `span-${start}-${i}`,
          rows: span,
        });
      } else {
        segments.push({ type: "rows", rows: span });
      }
    }
  }

  return segments;
}

export function DiffView({
  diff,
  before,
  after,
  unified,
  filePath,
  maxLines = DEFAULT_MAX_LINES,
  onOpenFile,
}: DiffViewProps) {
  const effectiveUnified = unified ?? diff?.unified ?? null;
  const effectiveBefore = before ?? diff?.before ?? null;
  const effectiveAfter = after ?? diff?.after ?? null;
  const explicitPath = filePath ?? diff?.filePath ?? null;

  const [expandedSpans, setExpandedSpans] = useState<Record<string, boolean>>({});
  const [showAllLines, setShowAllLines] = useState(false);

  const computed = useMemo<ComputedDiff | null>(() => {
    if (effectiveUnified && effectiveUnified.trim().length > 0) {
      return parseUnifiedDiff(effectiveUnified);
    }
    if (effectiveBefore != null || effectiveAfter != null) {
      return computeBoundedDiff(effectiveBefore ?? "", effectiveAfter ?? "");
    }
    return null;
  }, [effectiveUnified, effectiveBefore, effectiveAfter]);

  const segments = useMemo<DiffSegment[]>(() => {
    if (!computed) return [];
    return buildSegments(computed.rows);
  }, [computed]);

  if (!computed || computed.rows.length === 0) {
    return null;
  }

  const resolvedPath = explicitPath ?? computed.inferredPath;

  const toggleSpan = (id: string) => {
    setExpandedSpans((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  // Apply maxLines truncation unless expanded
  let remainingBudget = showAllLines ? Number.POSITIVE_INFINITY : Math.max(20, maxLines);
  let hiddenLinesCount = 0;
  const renderedEntries: Array<
    | { kind: "row"; row: DiffRow; key: string }
    | { kind: "collapse"; id: string; count: number; key: string }
  > = [];

  for (let sIdx = 0; sIdx < segments.length; sIdx++) {
    const seg = segments[sIdx];
    if (seg.type === "collapsed" && !expandedSpans[seg.id]) {
      if (remainingBudget > 0) {
        renderedEntries.push({
          kind: "collapse",
          id: seg.id,
          count: seg.rows.length,
          key: seg.id,
        });
      } else {
        hiddenLinesCount += seg.rows.length;
      }
      continue;
    }

    const list = seg.rows;
    for (let rIdx = 0; rIdx < list.length; rIdx++) {
      if (remainingBudget > 0) {
        renderedEntries.push({
          kind: "row",
          row: list[rIdx],
          key: `${sIdx}-${rIdx}`,
        });
        remainingBudget--;
      } else {
        hiddenLinesCount++;
      }
    }
  }

  return (
    <div class="diff-view">
      <div class="diff-header">
        <div class="diff-header-left">
          {resolvedPath ? (
            onOpenFile ? (
              <button
                type="button"
                class="diff-file-btn"
                onClick={() => onOpenFile(resolvedPath)}
                title={`Open ${resolvedPath} in side pane`}
              >
                <span class="diff-file-path">{resolvedPath}</span>
              </button>
            ) : (
              <span class="diff-file-path">{resolvedPath}</span>
            )
          ) : (
            <span class="diff-file-path">Changes</span>
          )}
          {computed.truncatedLcs && (
            <span class="diff-badge-muted" title="Fast hunk diff used for large file">
              fast diff
            </span>
          )}
        </div>
        <div class="diff-stats" aria-label={`+${computed.added} additions, -${computed.removed} deletions`}>
          {computed.added > 0 && <span class="diff-stat-add">+{computed.added}</span>}
          {computed.removed > 0 && <span class="diff-stat-del">-{computed.removed}</span>}
        </div>
      </div>

      <div class="diff-scroll">
        <table class="diff-table" role="presentation">
          <tbody>
            {renderedEntries.map((entry) => {
              if (entry.kind === "collapse") {
                return (
                  <tr key={entry.key} class="diff-row diff-row-collapse">
                    <td colSpan={4}>
                      <button
                        type="button"
                        class="diff-expand-btn"
                        onClick={() => toggleSpan(entry.id)}
                      >
                        ··· {entry.count} unchanged {entry.count === 1 ? "line" : "lines"} ···
                      </button>
                    </td>
                  </tr>
                );
              }

              const { row } = entry;
              if (row.kind === "hunk") {
                return (
                  <tr key={entry.key} class="diff-row diff-row-hunk">
                    <td class="diff-ln" colSpan={2}>
                      @@
                    </td>
                    <td class="diff-code" colSpan={2}>
                      {row.text}
                    </td>
                  </tr>
                );
              }

              const marker = row.kind === "add" ? "+" : row.kind === "del" ? "-" : " ";
              return (
                <tr key={entry.key} class={`diff-row diff-row-${row.kind}`}>
                  <td class="diff-ln diff-ln-old">{row.oldLine ?? ""}</td>
                  <td class="diff-ln diff-ln-new">{row.newLine ?? ""}</td>
                  <td class="diff-sign" aria-hidden="true">
                    {marker}
                  </td>
                  <td class="diff-code">
                    <span>{row.text.length > 0 ? row.text : "\u00a0"}</span>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      {hiddenLinesCount > 0 && (
        <div class="diff-footer">
          <button
            type="button"
            class="diff-show-more-btn"
            onClick={() => setShowAllLines(true)}
          >
            Show {hiddenLinesCount} more {hiddenLinesCount === 1 ? "line" : "lines"}
          </button>
        </div>
      )}
    </div>
  );
}
