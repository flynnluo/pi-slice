import { signal, type ReadonlySignal, type Signal } from "@preact/signals";
import type {
  ItemDeltaField,
  NodeDetailStream,
  TimelineBlock,
  TimelineItem,
} from "../types";

const streamSignals = new Map<string, Signal<NodeDetailStream | null>>();

function ensureStreamSignal(nodeId: string): Signal<NodeDetailStream | null> {
  let sig = streamSignals.get(nodeId);
  if (!sig) {
    sig = signal<NodeDetailStream | null>(null);
    streamSignals.set(nodeId, sig);
  }
  return sig;
}

/**
 * Returns a per-node signal containing that node's detail timeline stream.
 * Updates mutate ONLY the target node's signal — sibling nodes and overview cards
 * experience zero re-renders during streaming.
 */
export function getNodeStreamSignal(
  nodeId: string,
): ReadonlySignal<NodeDetailStream | null> {
  return ensureStreamSignal(nodeId);
}

/** Non-reactive snapshot read for context building / export without subscribing. */
export function getNodeStreamSnapshot(nodeId: string): NodeDetailStream | null {
  return streamSignals.get(nodeId)?.peek() ?? null;
}

export function setNodeDetailStream(detail: NodeDetailStream): void {
  const sig = ensureStreamSignal(detail.nodeId);
  const current = sig.peek();
  if (
    current &&
    current.items.length > 0 &&
    detail.revision < current.revision &&
    detail.revision !== 0
  ) {
    return;
  }
  sig.value = detail;
}

export function applyItemUpsert(
  nodeId: string,
  item: TimelineItem,
  revision: number,
): void {
  const sig = ensureStreamSignal(nodeId);
  const current = sig.peek();

  if (!current) {
    sig.value = {
      nodeId,
      items: [item],
      queuedSteer: [],
      queuedFollowUp: [],
      revision,
    };
    return;
  }

  const idx = current.items.findIndex((existing) => existing.id === item.id);
  const nextItems =
    idx >= 0
      ? [
          ...current.items.slice(0, idx),
          item,
          ...current.items.slice(idx + 1),
        ]
      : [...current.items, item];

  sig.value = {
    ...current,
    items: nextItems,
    revision: Math.max(current.revision, revision),
  };
}

function createEmptyBlockForField(field: ItemDeltaField): TimelineBlock {
  switch (field) {
    case "thinking":
      return { type: "thinking", text: "", collapsed: false };
    case "output":
      return {
        type: "bash",
        command: "",
        output: "",
        exitCode: null,
        isError: false,
        running: true,
        excludeFromContext: false,
      };
    case "tool_partial":
      return {
        type: "tool_call",
        toolCallId: "",
        toolName: "tool",
        args: {},
        result: "",
        isError: false,
        durationMs: null,
        diff: null,
        filePath: null,
        status: "running",
      };
    case "text":
    default:
      return { type: "text", text: "" };
  }
}

function appendDeltaToBlock(
  block: TimelineBlock,
  field: ItemDeltaField,
  delta: string,
): TimelineBlock {
  if (field === "thinking" && block.type === "thinking") {
    return { ...block, text: block.text + delta };
  }
  if (field === "output" && block.type === "bash") {
    return { ...block, output: block.output + delta, running: true };
  }
  if (field === "tool_partial" && block.type === "tool_call") {
    return { ...block, result: (block.result ?? "") + delta };
  }
  if (block.type === "text") {
    return { ...block, text: block.text + delta };
  }
  if (block.type === "thinking") {
    return { ...block, text: block.text + delta };
  }
  if (block.type === "bash") {
    return { ...block, output: block.output + delta };
  }
  if (block.type === "tool_call") {
    return { ...block, result: (block.result ?? "") + delta };
  }
  return block;
}

export function applyItemDelta(
  nodeId: string,
  itemId: string,
  blockIndex: number,
  field: ItemDeltaField,
  delta: string,
  revision: number,
): void {
  if (!delta) return;

  const sig = ensureStreamSignal(nodeId);
  const current = sig.peek();
  const now = Date.now();
  const targetBlockIdx = Math.max(0, blockIndex);

  const baseStream: NodeDetailStream = current ?? {
    nodeId,
    items: [],
    queuedSteer: [],
    queuedFollowUp: [],
    revision,
  };

  let itemIdx = baseStream.items.findIndex((it) => it.id === itemId);
  const nextItems = baseStream.items.slice();

  let item: TimelineItem;
  if (itemIdx >= 0) {
    item = nextItems[itemIdx];
  } else {
    item = {
      id: itemId,
      role: field === "output" ? "bash" : "assistant",
      blocks: [],
      createdAt: now,
      updatedAt: now,
      streaming: true,
    };
    itemIdx = nextItems.length;
    nextItems.push(item);
  }

  const nextBlocks = item.blocks.slice();
  while (nextBlocks.length <= targetBlockIdx) {
    nextBlocks.push(createEmptyBlockForField(field));
  }
  nextBlocks[targetBlockIdx] = appendDeltaToBlock(
    nextBlocks[targetBlockIdx],
    field,
    delta,
  );

  nextItems[itemIdx] = {
    ...item,
    blocks: nextBlocks,
    updatedAt: now,
    streaming: true,
  };

  sig.value = {
    ...baseStream,
    items: nextItems,
    revision: Math.max(baseStream.revision, revision),
  };
}

export function applyQueueUpdate(
  nodeId: string,
  queuedSteer: string[],
  queuedFollowUp: string[],
  revision: number,
): void {
  const sig = ensureStreamSignal(nodeId);
  const current = sig.peek();

  if (!current) {
    sig.value = {
      nodeId,
      items: [],
      queuedSteer,
      queuedFollowUp,
      revision,
    };
    return;
  }

  sig.value = {
    ...current,
    queuedSteer,
    queuedFollowUp,
    revision: Math.max(current.revision, revision),
  };
}

export function removeNodeStream(nodeId: string): void {
  const sig = streamSignals.get(nodeId);
  if (sig) {
    sig.value = null;
    streamSignals.delete(nodeId);
  }
}

export function clearAllStreams(): void {
  for (const sig of streamSignals.values()) {
    sig.value = null;
  }
  streamSignals.clear();
}
