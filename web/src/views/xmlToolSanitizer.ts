export type XmlTextSegment =
  | { kind: "markdown"; text: string }
  | { kind: "xml_tool_call"; toolName: string; summary: string; raw: string };

function extractXmlToolMeta(inner: string): { toolName: string; summary: string } {
  const fnMatch = inner.match(/<function\s*=\s*([^>\s]+)\s*>/i);
  const toolName = fnMatch ? fnMatch[1].trim() : "tool";
  const paramMatch = inner.match(
    /<parameter\s*=\s*[^>]+>([\s\S]*?)(?:<\/parameter>|<\/function>|$)/i,
  );
  const paramVal = paramMatch
    ? paramMatch[1].replace(/\s+/g, " ").trim()
    : "";
  const clipped =
    paramVal.length > 88 ? `${paramVal.slice(0, 87)}…` : paramVal;
  return {
    toolName,
    summary: clipped ? `Attempted ${toolName}: ${clipped}` : `Attempted ${toolName}`,
  };
}

/**
 * Splits assistant text around leaked `<tool_call>...</tool_call>` XML fragments
 * (including unclosed trailing tags from aborted streams) so prose renders cleanly
 * while malformed tags fold into compact disclosure chips.
 */
export function splitXmlToolCalls(text: string): XmlTextSegment[] {
  if (!text.includes("<tool_call>")) {
    return [{ kind: "markdown", text }];
  }
  const segments: XmlTextSegment[] = [];
  let cursor = 0;
  while (cursor < text.length) {
    const start = text.indexOf("<tool_call>", cursor);
    if (start < 0) {
      const tail = text.slice(cursor);
      if (tail.trim().length > 0) {
        segments.push({ kind: "markdown", text: tail });
      }
      break;
    }
    if (start > cursor) {
      const before = text.slice(cursor, start);
      if (before.trim().length > 0) {
        segments.push({ kind: "markdown", text: before });
      }
    }
    const afterStart = start + "<tool_call>".length;
    const endTag = text.indexOf("</tool_call>", afterStart);
    const rawEnd = endTag >= 0 ? endTag + "</tool_call>".length : text.length;
    const inner = endTag >= 0 ? text.slice(afterStart, endTag) : text.slice(afterStart);
    const { toolName, summary } = extractXmlToolMeta(inner);
    segments.push({
      kind: "xml_tool_call",
      toolName,
      summary,
      raw: text.slice(start, rawEnd),
    });
    cursor = rawEnd;
  }
  return segments;
}

/** Replaces leaked `<tool_call>` XML fragments with readable one-line summaries for card previews. */
export function sanitizeXmlToolCalls(text: string): string {
  if (!text.includes("<tool_call>")) return text;
  const segments = splitXmlToolCalls(text);
  return segments
    .map((seg) => (seg.kind === "xml_tool_call" ? seg.summary : seg.text))
    .join(" ")
    .replace(/\s+/g, " ")
    .trim();
}
