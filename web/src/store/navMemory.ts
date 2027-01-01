/**
 * Navigation memory: remembers the last node opened in Detail per board, plus the last board,
 * so ⌥] ("down one level, back to where I was") can return to it. Persisted best-effort in
 * localStorage (sandboxed iframes may block it → in-memory fallback).
 */

const STORAGE_KEY = "pi-slice:nav-v1";
const MAX_BOARDS = 64;

interface NavMemoryState {
  lastBoardId: string | null;
  lastNodeByBoard: Record<string, string>;
}

let state: NavMemoryState | null = null;

function load(): NavMemoryState {
  if (state) return state;
  const fresh: NavMemoryState = { lastBoardId: null, lastNodeByBoard: {} };
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<NavMemoryState> | null;
      if (parsed && typeof parsed === "object") {
        if (typeof parsed.lastBoardId === "string") fresh.lastBoardId = parsed.lastBoardId;
        if (parsed.lastNodeByBoard && typeof parsed.lastNodeByBoard === "object") {
          for (const [k, v] of Object.entries(parsed.lastNodeByBoard)) {
            if (typeof v === "string") fresh.lastNodeByBoard[k] = v;
          }
        }
      }
    }
  } catch {
    // storage unavailable or corrupt → start empty (in-memory only)
  }
  state = fresh;
  return fresh;
}

function persist(): void {
  if (!state) return;
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(state));
  } catch {
    // in-memory fallback
  }
}

export function rememberNode(boardId: string, nodeId: string): void {
  if (!boardId || !nodeId) return;
  const s = load();
  if (s.lastNodeByBoard[boardId] === nodeId && s.lastBoardId === boardId) return;
  // Re-insert so the most recently used board is last (for pruning oldest first).
  delete s.lastNodeByBoard[boardId];
  s.lastNodeByBoard[boardId] = nodeId;
  const keys = Object.keys(s.lastNodeByBoard);
  for (const k of keys.slice(0, Math.max(0, keys.length - MAX_BOARDS))) {
    delete s.lastNodeByBoard[k];
  }
  s.lastBoardId = boardId;
  persist();
}

export function getLastNode(boardId: string): string | null {
  return load().lastNodeByBoard[boardId] ?? null;
}

export function rememberBoard(boardId: string): void {
  if (!boardId) return;
  const s = load();
  if (s.lastBoardId === boardId) return;
  s.lastBoardId = boardId;
  persist();
}

export function getLastBoard(): string | null {
  return load().lastBoardId;
}
