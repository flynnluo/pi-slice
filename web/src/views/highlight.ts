const MAX_HIGHLIGHT_LEN = 40_000;

export function escapeHtmlSlice(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function wrap(cls: string, raw: string): string {
  return `<span class="tok-${cls}">${escapeHtmlSlice(raw)}</span>`;
}

function isIdentStart(ch: number): boolean {
  return (
    (ch >= 65 && ch <= 90) ||
    (ch >= 97 && ch <= 122) ||
    ch === 95 ||
    ch === 36
  );
}

function isIdentPart(ch: number): boolean {
  return isIdentStart(ch) || (ch >= 48 && ch <= 57);
}

function isDigit(ch: number): boolean {
  return ch >= 48 && ch <= 57;
}

function isUpper(ch: number): boolean {
  return ch >= 65 && ch <= 90;
}

function isHexDigit(ch: number): boolean {
  return (
    isDigit(ch) ||
    (ch >= 65 && ch <= 70) ||
    (ch >= 97 && ch <= 102)
  );
}

function scanQuoted(code: string, start: number, quote: string): number {
  let i = start + 1;
  const n = code.length;
  while (i < n) {
    const c = code[i];
    if (c === "\\") {
      i += 2;
      continue;
    }
    if (c === quote) return i + 1;
    if (quote !== "`" && c === "\n") return i;
    i += 1;
  }
  return n;
}

function scanNumber(code: string, start: number): number {
  const n = code.length;
  let i = start;
  if (code[i] === "0" && i + 1 < n) {
    const next = code[i + 1];
    if (next === "x" || next === "X" || next === "b" || next === "B" || next === "o" || next === "O") {
      i += 2;
      while (i < n && (isHexDigit(code.charCodeAt(i)) || code[i] === "_")) i += 1;
      return i;
    }
  }
  while (i < n && (isDigit(code.charCodeAt(i)) || code[i] === "_")) i += 1;
  if (i < n && code[i] === "." && i + 1 < n && isDigit(code.charCodeAt(i + 1))) {
    i += 1;
    while (i < n && (isDigit(code.charCodeAt(i)) || code[i] === "_")) i += 1;
  }
  if (i < n && (code[i] === "e" || code[i] === "E")) {
    let j = i + 1;
    if (j < n && (code[j] === "+" || code[j] === "-")) j += 1;
    if (j < n && isDigit(code.charCodeAt(j))) {
      i = j;
      while (i < n && isDigit(code.charCodeAt(i))) i += 1;
    }
  }
  return i;
}

function highlightDiff(code: string): string {
  const lines = code.split("\n");
  const out: string[] = [];
  for (let idx = 0; idx < lines.length; idx += 1) {
    const line = lines[idx];
    if (line.startsWith("@@")) {
      out.push(wrap("func", line));
    } else if (
      line.startsWith("diff ") ||
      line.startsWith("index ") ||
      line.startsWith("--- ") ||
      line.startsWith("+++ ")
    ) {
      out.push(wrap("cmt", line));
    } else if (line.startsWith("+")) {
      out.push(wrap("str", line));
    } else if (line.startsWith("-")) {
      out.push(wrap("attr", line));
    } else {
      out.push(escapeHtmlSlice(line));
    }
  }
  return out.join("\n");
}

function highlightJson(code: string): string {
  const n = code.length;
  let i = 0;
  let out = "";
  while (i < n) {
    const ch = code[i];
    if (ch === "/" && code[i + 1] === "/") {
      let j = code.indexOf("\n", i + 2);
      if (j < 0) j = n;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === "/" && code[i + 1] === "*") {
      let j = code.indexOf("*/", i + 2);
      j = j < 0 ? n : j + 2;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === '"') {
      const end = scanQuoted(code, i, '"');
      let k = end;
      while (k < n && (code[k] === " " || code[k] === "\t")) k += 1;
      const isKey = code[k] === ":";
      out += wrap(isKey ? "attr" : "str", code.slice(i, end));
      i = end;
      continue;
    }
    if (
      (ch === "-" && i + 1 < n && isDigit(code.charCodeAt(i + 1))) ||
      isDigit(code.charCodeAt(i))
    ) {
      const start = i;
      if (ch === "-") i += 1;
      const end = scanNumber(code, i);
      out += wrap("num", code.slice(start, end));
      i = end;
      continue;
    }
    if (isIdentStart(code.charCodeAt(i))) {
      let j = i + 1;
      while (j < n && isIdentPart(code.charCodeAt(j))) j += 1;
      const word = code.slice(i, j);
      if (word === "true" || word === "false" || word === "null") {
        out += wrap("kw", word);
      } else {
        out += escapeHtmlSlice(word);
      }
      i = j;
      continue;
    }
    out += escapeHtmlSlice(ch);
    i += 1;
  }
  return out;
}

const C_LIKE_KEYWORDS = new Set([
  "abstract", "as", "async", "await", "break", "case", "catch", "class", "const",
  "continue", "crate", "debugger", "default", "defer", "delete", "do", "dyn",
  "else", "enum", "export", "extends", "extern", "fallthrough", "false", "final",
  "finally", "fn", "for", "from", "func", "function", "get", "go", "goto", "if",
  "impl", "implements", "import", "in", "instanceof", "interface", "is", "let",
  "loop", "map", "match", "mod", "move", "mut", "namespace", "new", "nil", "null",
  "override", "package", "private", "protected", "pub", "public", "range", "readonly",
  "ref", "return", "satisfies", "select", "self", "Self", "set", "static", "struct",
  "super", "switch", "this", "throw", "throws", "trait", "true", "try", "type",
  "typedef", "typeof", "undefined", "unsafe", "use", "var", "void", "where",
  "while", "with", "yield", "auto", "bool", "char", "double", "float", "int",
  "long", "short", "signed", "sizeof", "unsigned", "i8", "i16", "i32", "i64",
  "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64",
  "str", "string", "number", "boolean", "any", "never", "unknown", "object",
]);

function highlightCLike(code: string, isRust: boolean): string {
  const n = code.length;
  let i = 0;
  let out = "";
  while (i < n) {
    const ch = code[i];
    const next = code[i + 1];

    if (ch === "/" && next === "/") {
      let j = code.indexOf("\n", i + 2);
      if (j < 0) j = n;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === "/" && next === "*") {
      let j = code.indexOf("*/", i + 2);
      j = j < 0 ? n : j + 2;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (isRust && ch === "#" && (next === "[" || (next === "!" && code[i + 2] === "["))) {
      let j = code.indexOf("]", i);
      j = j < 0 ? n : j + 1;
      out += wrap("attr", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === '"' || ch === "`") {
      const end = scanQuoted(code, i, ch);
      out += wrap("str", code.slice(i, end));
      i = end;
      continue;
    }
    if (ch === "'") {
      if (isRust && i + 1 < n && isIdentStart(code.charCodeAt(i + 1)) && code[i + 2] !== "'") {
        let j = i + 2;
        while (j < n && isIdentPart(code.charCodeAt(j))) j += 1;
        out += wrap("attr", code.slice(i, j));
        i = j;
        continue;
      }
      const end = scanQuoted(code, i, "'");
      out += wrap("str", code.slice(i, end));
      i = end;
      continue;
    }
    if (isDigit(code.charCodeAt(i))) {
      const end = scanNumber(code, i);
      out += wrap("num", code.slice(i, end));
      i = end;
      continue;
    }
    if (isIdentStart(code.charCodeAt(i))) {
      let j = i + 1;
      while (j < n && isIdentPart(code.charCodeAt(j))) j += 1;
      const word = code.slice(i, j);
      if (isRust && code[j] === "!" && code[j + 1] !== "=") {
        out += wrap("func", code.slice(i, j + 1));
        i = j + 1;
        continue;
      }
      if (C_LIKE_KEYWORDS.has(word)) {
        out += wrap("kw", word);
      } else if (code[j] === "(") {
        out += wrap("func", word);
      } else if (isUpper(word.charCodeAt(0)) && word.length > 1) {
        out += wrap("type", word);
      } else {
        out += escapeHtmlSlice(word);
      }
      i = j;
      continue;
    }
    if (ch === "=" || ch === "+" || ch === "-" || ch === "*" || ch === "/" || ch === "%" || ch === "!" || ch === "&" || ch === "|" || ch === "<" || ch === ">" || ch === "?" || ch === ":") {
      out += wrap("op", ch);
      i += 1;
      continue;
    }
    out += escapeHtmlSlice(ch);
    i += 1;
  }
  return out;
}

const PY_KEYWORDS = new Set([
  "False", "None", "True", "and", "as", "assert", "async", "await", "break",
  "class", "continue", "def", "del", "elif", "else", "except", "finally", "for",
  "from", "global", "if", "import", "in", "is", "lambda", "match", "case",
  "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
  "yield", "self", "cls",
]);

const PY_TYPES = new Set([
  "int", "float", "str", "bool", "bytes", "list", "dict", "set", "tuple",
  "object", "type", "Any", "Optional", "Union", "List", "Dict", "Tuple", "Set",
  "Callable", "Iterable", "Sequence", "Mapping", "Exception",
]);

function highlightPython(code: string): string {
  const n = code.length;
  let i = 0;
  let out = "";
  while (i < n) {
    const ch = code[i];
    if (ch === "#") {
      let j = code.indexOf("\n", i + 1);
      if (j < 0) j = n;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === '"' || ch === "'") {
      if (code.slice(i, i + 3) === ch.repeat(3)) {
        const close = code.indexOf(ch.repeat(3), i + 3);
        const end = close < 0 ? n : close + 3;
        out += wrap("str", code.slice(i, end));
        i = end;
        continue;
      }
      const end = scanQuoted(code, i, ch);
      out += wrap("str", code.slice(i, end));
      i = end;
      continue;
    }
    if (ch === "@" && i + 1 < n && isIdentStart(code.charCodeAt(i + 1))) {
      let j = i + 2;
      while (j < n && (isIdentPart(code.charCodeAt(j)) || code[j] === ".")) j += 1;
      out += wrap("attr", code.slice(i, j));
      i = j;
      continue;
    }
    if (isDigit(code.charCodeAt(i))) {
      const end = scanNumber(code, i);
      out += wrap("num", code.slice(i, end));
      i = end;
      continue;
    }
    if (isIdentStart(code.charCodeAt(i))) {
      let j = i + 1;
      while (j < n && isIdentPart(code.charCodeAt(j))) j += 1;
      const word = code.slice(i, j);
      if (PY_KEYWORDS.has(word)) {
        out += wrap("kw", word);
      } else if (PY_TYPES.has(word) || (isUpper(word.charCodeAt(0)) && word.length > 1)) {
        out += wrap("type", word);
      } else if (code[j] === "(") {
        out += wrap("func", word);
      } else {
        out += escapeHtmlSlice(word);
      }
      i = j;
      continue;
    }
    out += escapeHtmlSlice(ch);
    i += 1;
  }
  return out;
}

const SHELL_KEYWORDS = new Set([
  "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done",
  "case", "esac", "in", "function", "select", "return", "exit", "export",
  "local", "readonly", "unset", "source", "eval", "exec", "set", "shift",
  "trap", "cd", "echo", "printf", "read", "test", "true", "false",
]);

function highlightShell(code: string): string {
  const n = code.length;
  let i = 0;
  let out = "";
  while (i < n) {
    const ch = code[i];
    if (ch === "#" && (i === 0 || code[i - 1] === " " || code[i - 1] === "\t" || code[i - 1] === "\n" || code[i - 1] === ";")) {
      let j = code.indexOf("\n", i + 1);
      if (j < 0) j = n;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      const end = scanQuoted(code, i, ch);
      out += wrap("str", code.slice(i, end));
      i = end;
      continue;
    }
    if (ch === "$") {
      let j = i + 1;
      if (code[j] === "{") {
        const close = code.indexOf("}", j + 1);
        j = close < 0 ? n : close + 1;
      } else if (j < n && (isIdentStart(code.charCodeAt(j)) || isDigit(code.charCodeAt(j)) || "?@*#$!".includes(code[j]))) {
        j += 1;
        while (j < n && isIdentPart(code.charCodeAt(j))) j += 1;
      }
      if (j > i + 1) {
        out += wrap("attr", code.slice(i, j));
        i = j;
        continue;
      }
    }
    if (ch === "-" && (i === 0 || code[i - 1] === " " || code[i - 1] === "\t") && i + 1 < n && (code[i + 1] === "-" || isIdentStart(code.charCodeAt(i + 1)))) {
      let j = i + 1;
      while (j < n && (isIdentPart(code.charCodeAt(j)) || code[j] === "-")) j += 1;
      out += wrap("func", code.slice(i, j));
      i = j;
      continue;
    }
    if (isDigit(code.charCodeAt(i))) {
      const end = scanNumber(code, i);
      out += wrap("num", code.slice(i, end));
      i = end;
      continue;
    }
    if (isIdentStart(code.charCodeAt(i))) {
      let j = i + 1;
      while (j < n && isIdentPart(code.charCodeAt(j))) j += 1;
      const word = code.slice(i, j);
      out += SHELL_KEYWORDS.has(word) ? wrap("kw", word) : escapeHtmlSlice(word);
      i = j;
      continue;
    }
    out += escapeHtmlSlice(ch);
    i += 1;
  }
  return out;
}

function highlightCss(code: string): string {
  const n = code.length;
  let i = 0;
  let out = "";
  let inBlock = false;
  while (i < n) {
    const ch = code[i];
    if (ch === "/" && code[i + 1] === "*") {
      let j = code.indexOf("*/", i + 2);
      j = j < 0 ? n : j + 2;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === '"' || ch === "'") {
      const end = scanQuoted(code, i, ch);
      out += wrap("str", code.slice(i, end));
      i = end;
      continue;
    }
    if (ch === "{") {
      inBlock = true;
      out += escapeHtmlSlice(ch);
      i += 1;
      continue;
    }
    if (ch === "}") {
      inBlock = false;
      out += escapeHtmlSlice(ch);
      i += 1;
      continue;
    }
    if (ch === "-" && code[i + 1] === "-") {
      let j = i + 2;
      while (j < n && (isIdentPart(code.charCodeAt(j)) || code[j] === "-")) j += 1;
      out += wrap("attr", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === "#" && inBlock && i + 1 < n && isHexDigit(code.charCodeAt(i + 1))) {
      let j = i + 1;
      while (j < n && isHexDigit(code.charCodeAt(j))) j += 1;
      out += wrap("num", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === "@" && i + 1 < n && isIdentStart(code.charCodeAt(i + 1))) {
      let j = i + 1;
      while (j < n && (isIdentPart(code.charCodeAt(j)) || code[j] === "-")) j += 1;
      out += wrap("kw", code.slice(i, j));
      i = j;
      continue;
    }
    if (isDigit(code.charCodeAt(i))) {
      let j = scanNumber(code, i);
      while (j < n && ((code.charCodeAt(j) >= 97 && code.charCodeAt(j) <= 122) || code[j] === "%")) j += 1;
      out += wrap("num", code.slice(i, j));
      i = j;
      continue;
    }
    if (isIdentStart(code.charCodeAt(i)) || (!inBlock && (ch === "." || ch === "#"))) {
      let j = i + 1;
      while (j < n && (isIdentPart(code.charCodeAt(j)) || code[j] === "-")) j += 1;
      const word = code.slice(i, j);
      if (!inBlock) {
        out += wrap("func", word);
      } else {
        let k = j;
        while (k < n && (code[k] === " " || code[k] === "\t")) k += 1;
        out += code[k] === ":" ? wrap("attr", word) : escapeHtmlSlice(word);
      }
      i = j;
      continue;
    }
    out += escapeHtmlSlice(ch);
    i += 1;
  }
  return out;
}

function highlightMarkup(code: string): string {
  const n = code.length;
  let i = 0;
  let out = "";
  while (i < n) {
    if (code.startsWith("<!--", i)) {
      let j = code.indexOf("-->", i + 4);
      j = j < 0 ? n : j + 3;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (code[i] === "<") {
      let j = i + 1;
      let prefix = "<";
      if (code[j] === "/" || code[j] === "!" || code[j] === "?") {
        prefix += code[j];
        j += 1;
      }
      let nameEnd = j;
      while (nameEnd < n && (isIdentPart(code.charCodeAt(nameEnd)) || code[nameEnd] === "-" || code[nameEnd] === ":" || code[nameEnd] === ".")) {
        nameEnd += 1;
      }
      if (nameEnd === j) {
        out += escapeHtmlSlice("<");
        i += 1;
        continue;
      }
      out += wrap("op", prefix) + wrap("kw", code.slice(j, nameEnd));
      i = nameEnd;
      while (i < n) {
        const ch = code[i];
        if (ch === ">") {
          out += wrap("op", ">");
          i += 1;
          break;
        }
        if (ch === "/" && code[i + 1] === ">") {
          out += wrap("op", "/>");
          i += 2;
          break;
        }
        if (ch === '"' || ch === "'") {
          const end = scanQuoted(code, i, ch);
          out += wrap("str", code.slice(i, end));
          i = end;
          continue;
        }
        if (isIdentStart(code.charCodeAt(i))) {
          let aEnd = i + 1;
          while (aEnd < n && (isIdentPart(code.charCodeAt(aEnd)) || code[aEnd] === "-" || code[aEnd] === ":")) {
            aEnd += 1;
          }
          out += wrap("attr", code.slice(i, aEnd));
          i = aEnd;
          continue;
        }
        out += escapeHtmlSlice(ch);
        i += 1;
      }
      continue;
    }
    out += escapeHtmlSlice(code[i]);
    i += 1;
  }
  return out;
}

function highlightConfig(code: string): string {
  const lines = code.split("\n");
  const out: string[] = [];
  for (const line of lines) {
    const trimmed = line.trimStart();
    if (trimmed.startsWith("#")) {
      out.push(wrap("cmt", line));
      continue;
    }
    if (trimmed.startsWith("[") && trimmed.endsWith("]")) {
      out.push(wrap("type", line));
      continue;
    }
    const eqIdx = line.search(/[:=]/);
    if (eqIdx > 0) {
      const lead = line.slice(0, eqIdx);
      const sep = line[eqIdx];
      const rest = line.slice(eqIdx + 1);
      if (/^\s*(?:-\s+)?[A-Za-z0-9_."'-]+\s*$/.test(lead)) {
        const val = rest.trimStart();
        const pad = rest.slice(0, rest.length - val.length);
        let highlightedVal = escapeHtmlSlice(val);
        const cmtIdx = val.indexOf(" #");
        const mainVal = cmtIdx >= 0 ? val.slice(0, cmtIdx) : val;
        const tailCmt = cmtIdx >= 0 ? wrap("cmt", val.slice(cmtIdx)) : "";
        const mv = mainVal.trim();
        if (mv === "true" || mv === "false" || mv === "null" || mv === "~") {
          highlightedVal = wrap("kw", mainVal) + tailCmt;
        } else if (/^-?\d+(?:\.\d+)?$/.test(mv)) {
          highlightedVal = wrap("num", mainVal) + tailCmt;
        } else if ((mv.startsWith('"') && mv.endsWith('"')) || (mv.startsWith("'") && mv.endsWith("'"))) {
          highlightedVal = wrap("str", mainVal) + tailCmt;
        } else {
          highlightedVal = escapeHtmlSlice(mainVal) + tailCmt;
        }
        out.push(wrap("attr", lead) + wrap("op", sep) + escapeHtmlSlice(pad) + highlightedVal);
        continue;
      }
    }
    out.push(escapeHtmlSlice(line));
  }
  return out.join("\n");
}

const SQL_KEYWORDS = new Set([
  "select", "from", "where", "join", "inner", "left", "right", "outer", "full",
  "cross", "on", "as", "and", "or", "not", "null", "is", "in", "exists", "like",
  "between", "insert", "into", "values", "update", "set", "delete", "create",
  "table", "index", "view", "alter", "drop", "primary", "key", "foreign",
  "references", "default", "unique", "check", "order", "by", "group", "having",
  "limit", "offset", "union", "all", "distinct", "case", "when", "then", "else",
  "end", "asc", "desc", "begin", "commit", "rollback", "true", "false",
]);

function highlightSql(code: string): string {
  const n = code.length;
  let i = 0;
  let out = "";
  while (i < n) {
    const ch = code[i];
    if (ch === "-" && code[i + 1] === "-") {
      let j = code.indexOf("\n", i + 2);
      if (j < 0) j = n;
      out += wrap("cmt", code.slice(i, j));
      i = j;
      continue;
    }
    if (ch === "'" || ch === '"') {
      const end = scanQuoted(code, i, ch);
      out += wrap("str", code.slice(i, end));
      i = end;
      continue;
    }
    if (isDigit(code.charCodeAt(i))) {
      const end = scanNumber(code, i);
      out += wrap("num", code.slice(i, end));
      i = end;
      continue;
    }
    if (isIdentStart(code.charCodeAt(i))) {
      let j = i + 1;
      while (j < n && isIdentPart(code.charCodeAt(j))) j += 1;
      const word = code.slice(i, j);
      out += SQL_KEYWORDS.has(word.toLowerCase()) ? wrap("kw", word) : escapeHtmlSlice(word);
      i = j;
      continue;
    }
    out += escapeHtmlSlice(ch);
    i += 1;
  }
  return out;
}

export function highlightCode(code: string, lang: string): string {
  if (!code || code.length > MAX_HIGHLIGHT_LEN) {
    return escapeHtmlSlice(code);
  }
  const l = lang.trim().toLowerCase();
  if (l === "diff" || l === "patch") return highlightDiff(code);
  if (l === "json" || l === "jsonc" || l === "json5") return highlightJson(code);
  if (
    l === "js" || l === "javascript" || l === "ts" || l === "typescript" ||
    l === "tsx" || l === "jsx" || l === "mjs" || l === "cjs" ||
    l === "go" || l === "java" || l === "c" || l === "h" || l === "cpp" ||
    l === "cc" || l === "cxx" || l === "hpp" || l === "kt" || l === "swift"
  ) {
    return highlightCLike(code, false);
  }
  if (l === "rs" || l === "rust") return highlightCLike(code, true);
  if (l === "py" || l === "python") return highlightPython(code);
  if (l === "sh" || l === "bash" || l === "zsh" || l === "shell" || l === "console") {
    return highlightShell(code);
  }
  if (l === "css" || l === "scss" || l === "less") return highlightCss(code);
  if (l === "html" || l === "htm" || l === "xml" || l === "svg" || l === "vue" || l === "svelte") {
    return highlightMarkup(code);
  }
  if (l === "yaml" || l === "yml" || l === "toml" || l === "ini" || l === "cfg" || l === "env") {
    return highlightConfig(code);
  }
  if (l === "sql") return highlightSql(code);
  return escapeHtmlSlice(code);
}
