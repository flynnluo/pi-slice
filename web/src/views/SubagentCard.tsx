import { useComputed, type ReadonlySignal } from "@preact/signals";
import type { JSX } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { formatContextPct, formatNativeModelMeta, shortModelName } from "../bridge";
import {
  AntigravityHubIcon,
  ArchiveIcon,
  BeamToAgyIcon,
  BrandIcon,
  CheckIcon,
  CloseIcon,
  ForkIcon,
  PlusIcon,
  RetryIcon,
  StatusLed,
  StopIcon,
  TrashIcon,
  WorktreeBranchIcon,
  brandColorVar,
} from "../icons";
import {
  beamSweepIds,
  clockNow,
  hoveredNodeId,
  isActiveStatus,
  isNativeNode,
  justArrivedIds,
  recentlyBeamedIds,
  showToast,
} from "../store/board";
import type { AgentNodeSummary, BoardListEntry, ModelCatalogEntry } from "../types";
import { cleanPreviewText } from "./previewText";
import { classifyNodeError } from "./errorKind";
import { pendingComposerCommand } from "../store/board";

const STAGGER_MS = [0, 32, 56, 74, 88];

function isGenericNativeActivity(summary: string): boolean {
  const s = summary.trim().toLowerCase();
  return (
    !s ||
    s === "running natively…" ||
    s === "running natively..." ||
    s === "launching native subagent…" ||
    s === "launching native subagent..." ||
    s === "thinking…" ||
    s === "thinking..."
  );
}

export interface SubagentCardProps {
  nodeSignal: ReadonlySignal<AgentNodeSummary | null>;
  arrivalIndex?: number;
  unfoldIndex?: number | null;
  canDockToAgy?: boolean;
  boards?: BoardListEntry[];
  models?: ModelCatalogEntry[];
  currentBoardId?: string;
  onSelect: (nodeId: string) => void;
  onBeamToAgy: (nodeId: string) => void;
  onAbort: (nodeId: string) => void;
  onDelete: (nodeId: string) => void;
  onForkNode?: (nodeId: string, targetBoardId?: string) => void;
  onForkNativeToPi?: (nodeId: string) => void;
  onRetryWithModel?: (nodeId: string, model: string) => void;
  onOpenFile: (filePath: string, cwd?: string) => void;
}

function formatElapsed(startedAt: number | null, now: number): string {
  if (!startedAt) return "0s";
  const sec = Math.max(0, Math.floor((now - startedAt) / 1000));
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  const rem = sec % 60;
  if (min < 60) return `${min}m ${rem}s`;
  const hr = Math.floor(min / 60);
  return `${hr}h ${min % 60}m`;
}

function formatRelativeAge(updatedAt: number, now: number): string {
  if (!updatedAt) return "";
  const sec = Math.max(0, Math.floor((now - updatedAt) / 1000));
  if (sec < 10) return "just now";
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  const hr = Math.floor(min / 60);
  if (hr < 24) return `${hr}h ago`;
  return `${Math.floor(hr / 24)}d ago`;
}

function formatTokensCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

function shortBranchLabel(branch: string): string {
  return branch.replace(/^pi-slice\//, "");
}

function shortFileLabel(filePath: string): string {
  const normalized = filePath.replace(/\\/g, "/");
  const parts = normalized.split("/");
  if (parts.length <= 2) return normalized;
  return `${parts[parts.length - 2]}/${parts[parts.length - 1]}`;
}

function compactDiffStat(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const summary = trimmed.includes("\n")
    ? (trimmed.split("\n").filter((l) => l.trim().length > 0).pop() ?? "").trim()
    : trimmed;
  if (!summary) return null;
  return summary.length > 36 ? `${summary.slice(0, 35)}…` : summary;
}

async function copyBranchMergeCmd(branch: string): Promise<void> {
  const cmd = `git merge --no-ff ${branch}`;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(cmd);
      showToast("info", `Copied: ${cmd}`);
      return;
    }
  } catch {
    // ignore clipboard fallback below
  }
  showToast("info", `Merge command: ${cmd}`);
}

export function SubagentCard({
  nodeSignal,
  arrivalIndex = 0,
  unfoldIndex = null,
  canDockToAgy = true,
  boards = [],
  models = [],
  currentBoardId = "",
  onSelect,
  onBeamToAgy,
  onAbort,
  onDelete,
  onForkNode,
  onForkNativeToPi,
  onRetryWithModel,
  onOpenFile,
}: SubagentCardProps): JSX.Element | null {
  const node = nodeSignal.value;
  const [forkOpen, setForkOpen] = useState(false);
  const [retryOpen, setRetryOpen] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [justSettled, setJustSettled] = useState(false);
  const prevStatusRef = useRef<AgentNodeSummary["status"] | null>(null);
  const forkRef = useRef<HTMLDivElement>(null);
  const retryRef = useRef<HTMLDivElement>(null);
  const deleteRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const curStatus = node?.status ?? null;
    const prev = prevStatusRef.current;
    prevStatusRef.current = curStatus;
    if (prev && isActiveStatus(prev) && curStatus === "idle") {
      setJustSettled(true);
      const t = window.setTimeout(() => setJustSettled(false), 720);
      return () => window.clearTimeout(t);
    }
  }, [node?.status]);

  useEffect(() => {
    if (!forkOpen && !retryOpen) return;
    const onDown = (e: MouseEvent) => {
      if (forkOpen && forkRef.current && !forkRef.current.contains(e.target as Node)) {
        setForkOpen(false);
      }
      if (retryOpen && retryRef.current && !retryRef.current.contains(e.target as Node)) {
        setRetryOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setForkOpen(false);
        setRetryOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [forkOpen, retryOpen]);

  useEffect(() => {
    if (!confirmDelete) return;
    const onDown = (e: MouseEvent) => {
      if (deleteRef.current && !deleteRef.current.contains(e.target as Node)) {
        setConfirmDelete(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setConfirmDelete(false);
    };
    const timer = window.setTimeout(() => setConfirmDelete(false), 4000);
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [confirmDelete]);

  const isHighlightedSig = useComputed(() => {
    const cur = nodeSignal.value;
    return cur !== null && hoveredNodeId.value === cur.nodeId;
  });
  const isHighlighted = isHighlightedSig.value;

  const justBeamedSig = useComputed(() => {
    const cur = nodeSignal.value;
    return cur !== null && Boolean(recentlyBeamedIds.value[cur.nodeId]);
  });
  const justBeamed = justBeamedSig.value;

  const arrivalOriginSig = useComputed(() => {
    const cur = nodeSignal.value;
    return cur !== null ? justArrivedIds.value[cur.nodeId] ?? null : null;
  });
  const arrivalOrigin = arrivalOriginSig.value;

  const isBeamSweepingSig = useComputed(() => {
    const cur = nodeSignal.value;
    return cur !== null && Boolean(beamSweepIds.value[cur.nodeId]);
  });
  const isBeamSweeping = isBeamSweepingSig.value;

  const active = node !== null && isActiveStatus(node.status);
  const now = clockNow.value;

  if (!node) return null;

  const isNative = isNativeNode(node);
  const nativeMeta = node.nativeMeta ?? null;
  const displayName = isNative
    ? (nativeMeta?.roleLabel?.trim() || node.title.trim() || nativeMeta?.subagentType || node.handle)
    : `@${node.handle}`;
  const brandColor = isNative && node.brand === "other" ? "var(--text-secondary)" : brandColorVar(node.brand);
  const nativeModelInfo = isNative
    ? formatNativeModelMeta(node.model, nativeMeta?.subagentType)
    : null;
  const modelText = nativeModelInfo ? nativeModelInfo.model : shortModelName(node.model);
  const thinkingText = nativeModelInfo
    ? nativeModelInfo.thinking
    : node.thinking && node.thinking !== "off"
      ? node.thinking
      : null;

  const isStreaming =
    node.status === "running" && node.activity.kind === "streaming";
  const isTooling =
    node.status === "compacting" ||
    (node.status === "running" &&
      (node.activity.kind === "tool" ||
        node.activity.kind === "bash" ||
        node.activity.kind === "peer"));
  const staggerMs = STAGGER_MS[Math.min(arrivalIndex, STAGGER_MS.length - 1)] ?? 88;
  const titleIsHandle =
    node.title.trim().replace(/^@+/, "").toLowerCase() ===
    node.handle.trim().toLowerCase();
  const rawBrief =
    node.taskBrief.trim() || (!titleIsHandle ? node.title.trim() : "");
  const brief = cleanPreviewText(rawBrief);
  const conclusion = node.conclusionPreview
    ? cleanPreviewText(node.conclusionPreview)
    : "";
  const visibleFiles = node.touchedFiles.slice(0, 4);
  const extraFileCount = Math.max(0, node.touchedFiles.length - visibleFiles.length);
  const diffSummary = compactDiffStat(node.diffStat);
  const pinnedActionCount =
    !isNative ? (active ? 1 : 0) + (canDockToAgy && justBeamed ? 1 : 0) : 0;

  const handleCardKeyDown = (e: KeyboardEvent) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onSelect(node.nodeId);
    }
  };

  return (
    <article
      class={`subagent-card${isNative ? " is-native" : ""}${active ? " is-running" : ""}${isStreaming ? " is-streaming" : ""}${isTooling ? " is-tooling" : ""}${justSettled ? " is-just-settled" : ""}${unfoldIndex !== null ? " is-unfold-item" : arrivalOrigin === "agy" ? " is-arrive-agy" : arrivalOrigin === "direct" ? " is-arrive-direct" : ""}${isBeamSweeping ? " is-beam-sweeping" : ""}${isHighlighted ? " is-highlighted" : ""}${forkOpen || retryOpen || confirmDelete ? " has-menu-open" : ""}${node.status === "error" ? " is-error" : ""}${node.status === "aborted" ? " is-aborted" : ""}`}
      style={
        {
          "--card-brand": brandColor,
          "--arrive-delay": `${staggerMs}ms`,
          ...(unfoldIndex !== null ? { "--unfold-idx": String(unfoldIndex) } : {}),
        } as JSX.CSSProperties
      }
      role="button"
      tabIndex={0}
      aria-label={`Open ${displayName} detail view`}
      onClick={() => onSelect(node.nodeId)}
      onKeyDown={handleCardKeyDown}
      onMouseEnter={() => {
        hoveredNodeId.value = node.nodeId;
      }}
      onMouseLeave={() => {
        if (hoveredNodeId.peek() === node.nodeId) {
          hoveredNodeId.value = null;
        }
      }}
    >
      {/* Row 1: Bare True-Color Brand Icon, Bright @handle, LED, Semantic Role Pill, Timer & Smart-Reveal Actions */}
      <div class="card-header">
        <div class="card-identity">
          {isNative ? (
            <AntigravityHubIcon size={16} className="card-brand-icon is-native-icon" />
          ) : (
            <BrandIcon brand={node.brand} size={16} className="card-brand-icon" />
          )}

          <span class="card-handle" title={displayName}>{displayName}</span>

          <StatusLed
            status={node.status}
            activityKind={node.activity.kind}
            isNative={isNative}
            size="sm"
          />

          {isNative ? (
            <span class="card-pill card-pill-role is-native">Native</span>
          ) : (
            <>
              {node.role ? (
                <span class={`card-pill card-pill-role is-${node.role}`}>
                  {node.role === "worker" ? "Worker" : "Reviewer"}
                </span>
              ) : null}
              <span class={`card-pill card-pill-mode is-${node.mode}`}>
                {node.mode === "readonly" ? "Read Only" : "Write"}
              </span>
            </>
          )}
        </div>

        <div
          class={`card-right-slot${pinnedActionCount === 2 ? " has-pin-2" : pinnedActionCount === 1 ? " has-pin-1" : ""}`}
        >
          <span class={`card-timer${active ? " is-live" : ""}`}>
            {active
              ? `Running ${formatElapsed(node.startedAt ?? node.createdAt, now)}`
              : formatRelativeAge(node.finishedAt ?? node.updatedAt, now)}
          </span>

          <div
            class={`card-actions${!isNative && active ? " is-active-only" : ""}${!isNative && justBeamed ? " is-beamed-pin" : ""}${forkOpen || retryOpen ? " is-menu-open" : ""}${confirmDelete ? " is-confirming" : ""}`}
          >
            {isNative ? (
              <>
                {onForkNativeToPi ? (
                  <button
                    type="button"
                    class="card-action-btn"
                    title="Fork conclusion to a ready Pi node"
                    aria-label={`Fork ${displayName} to Pi`}
                    onClick={(e) => {
                      e.stopPropagation();
                      onForkNativeToPi(node.nodeId);
                    }}
                  >
                    <ForkIcon size={14} />
                  </button>
                ) : null}
                <button
                  type="button"
                  class="card-action-btn card-delete-btn"
                  title="Archive to History → Native"
                  aria-label={`Archive ${displayName}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onDelete(node.nodeId);
                  }}
                >
                  <ArchiveIcon size={14} />
                </button>
              </>
            ) : (
              <>
            {canDockToAgy ? (
              <button
                type="button"
                class={`card-action-btn card-beam-btn${justBeamed ? " is-beamed" : ""}`}
                title={
                  justBeamed
                    ? "Attached to Antigravity"
                    : "Attach summary to Antigravity"
                }
                aria-label="Attach summary to Antigravity"
                onClick={(e) => {
                  e.stopPropagation();
                  onBeamToAgy(node.nodeId);
                }}
              >
                {justBeamed ? (
                  <CheckIcon size={16} />
                ) : (
                  <BeamToAgyIcon size={16} />
                )}
              </button>
            ) : null}

            {active ? (
              <button
                type="button"
                class="card-action-btn card-stop-btn is-always-visible"
                title="Stop subagent"
                aria-label={`Stop @${node.handle}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onAbort(node.nodeId);
                }}
              >
                <StopIcon size={14} />
              </button>
            ) : null}

            {(node.status === "error" || node.status === "aborted") &&
            onRetryWithModel &&
            models.length > 0 ? (
              <div class="move-pop-wrap" ref={retryRef} onClick={(e) => e.stopPropagation()}>
                <button
                  type="button"
                  class="card-action-btn"
                  title="Retry with another model"
                  aria-label={`Retry @${node.handle} with model`}
                  aria-haspopup="menu"
                  aria-expanded={retryOpen}
                  onClick={() => setRetryOpen((prev) => !prev)}
                >
                  <RetryIcon size={14} />
                </button>
                {retryOpen ? (
                  <div class="move-popover" role="menu">
                    {models.slice(0, 12).map((m) => (
                      <button
                        key={m.id}
                        type="button"
                        class="move-pop-item"
                        onClick={() => {
                          setRetryOpen(false);
                          onRetryWithModel(node.nodeId, m.id);
                        }}
                      >
                        <BrandIcon brand={m.brand} size={13} />
                        <span>{shortModelName(m.id)}</span>
                      </button>
                    ))}
                  </div>
                ) : null}
              </div>
            ) : null}

            {onForkNode ? (() => {
              const otherBoards = boards.filter(
                (b) => b.boardId !== (currentBoardId || node.boardId),
              );
              return (
                <div class="move-pop-wrap" ref={forkRef} onClick={(e) => e.stopPropagation()}>
                  <button
                    type="button"
                    class="card-action-btn"
                    title="Fork conversation"
                    aria-label={`Fork @${node.handle}`}
                    aria-haspopup="menu"
                    aria-expanded={forkOpen}
                    onClick={() => setForkOpen((prev) => !prev)}
                  >
                    <ForkIcon size={15} />
                  </button>
                  {forkOpen ? (
                    <div class="move-popover" role="menu">
                      <button
                        type="button"
                        class="move-pop-item"
                        onClick={() => {
                          setForkOpen(false);
                          onForkNode(node.nodeId);
                        }}
                      >
                        <ForkIcon size={13} />
                        <span>This board</span>
                      </button>
                      {otherBoards.length > 0 ? (
                        <div class="move-pop-sep" role="separator" />
                      ) : null}
                      {otherBoards.map((b) => (
                        <button
                          key={b.boardId}
                          type="button"
                          class="move-pop-item"
                          onClick={() => {
                            setForkOpen(false);
                            onForkNode(node.nodeId, b.boardId);
                          }}
                        >
                          <span>{b.title}</span>
                        </button>
                      ))}
                      <button
                        type="button"
                        class="move-pop-item is-new"
                        onClick={() => {
                          setForkOpen(false);
                          onForkNode(node.nodeId, "__new__");
                        }}
                      >
                        <PlusIcon size={13} />
                        <span>New board</span>
                      </button>
                    </div>
                  ) : null}
                </div>
              );
            })() : null}

            <div
              class="card-delete-wrap"
              ref={deleteRef}
              onClick={(e) => e.stopPropagation()}
            >
              {confirmDelete ? (
                <div class="pi-del-confirm-icons">
                  <button
                    type="button"
                    class="pi-del-cancel-btn"
                    title="Cancel delete"
                    aria-label="Cancel delete"
                    onClick={() => setConfirmDelete(false)}
                  >
                    <CloseIcon size={13} />
                  </button>
                  <button
                    type="button"
                    class="pi-del-confirm-pill"
                    onClick={() => {
                      setConfirmDelete(false);
                      onDelete(node.nodeId);
                    }}
                  >
                    Confirm
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  class="card-action-btn card-delete-btn"
                  title="Delete from board"
                  aria-label={`Delete @${node.handle}`}
                  onClick={() => setConfirmDelete(true)}
                >
                  <TrashIcon size={16} />
                </button>
              )}
            </div>
              </>
            )}
          </div>
        </div>
      </div>

      {/* Row 2: Clean Metadata Strip */}
      <div class="card-meta-row">
        <span
          class={`card-model${nativeModelInfo?.isFallback ? " is-type-fallback" : ""}`}
          title={
            nativeModelInfo?.isFallback
              ? `Subagent type: ${modelText}`
              : (node.model ?? "Default model")
          }
        >
          {modelText}
        </span>
        {thinkingText ? (
          <>
            <span class="card-meta-dot">·</span>
            <span class="card-thinking-tag">{thinkingText}</span>
          </>
        ) : null}

        {node.worktree && !node.worktree.mergedOrCleaned ? (
          <>
            <span class="card-meta-dot">·</span>
            <button
              type="button"
              class="card-worktree-chip"
              title={`Isolated worktree ${node.worktree.branch} — click to copy git merge command`}
              onClick={(e) => {
                e.stopPropagation();
                void copyBranchMergeCmd(node.worktree!.branch);
              }}
            >
              <WorktreeBranchIcon size={13} />
              <span>{shortBranchLabel(node.worktree.branch)}</span>
            </button>
          </>
        ) : null}

        {!isNative && node.status === "hibernated" ? (
          <>
            <span class="card-meta-dot">·</span>
            <span
              class="card-meta-muted"
              title="Process hibernated to save memory; resumes automatically on send"
            >
              Sleeping
            </span>
          </>
        ) : null}

        <span class="card-meta-spacer" />

        {(() => {
          if (active) {
            const parts: string[] = [];
            if (node.decodeTps && node.decodeTps > 0) {
              parts.push(`${Math.round(node.decodeTps)} tok/s`);
            }
            const ctxLabel = formatContextPct(node.contextPct, node.tokenTotal);
            if (ctxLabel) {
              parts.push(ctxLabel);
            } else if (node.tokenTotal > 0 && parts.length === 0) {
              parts.push(`${formatTokensCompact(node.tokenTotal)} tok`);
            }
            if (parts.length > 0) {
              return (
                <span
                  class={`card-meta-metric${node.contextPct !== null && node.contextPct !== undefined && node.contextPct >= 80 ? " is-warn" : ""}`}
                >
                  {parts.join(" · ")}
                </span>
              );
            }
            return null;
          }
          const ctxLabel = formatContextPct(node.contextPct, node.tokenTotal);
          if (ctxLabel) {
            return (
              <span
                class={`card-meta-metric${node.contextPct !== null && node.contextPct !== undefined && node.contextPct >= 80 ? " is-warn" : ""}`}
                title="Context window usage"
              >
                {ctxLabel}
              </span>
            );
          }
          return null;
        })()}
      </div>

      {/* Row 3: Live Activity or Clean 2-Line Summary */}
      {active ? (() => {
        const cleanedAct = cleanPreviewText(node.activity.summary || "");
        const showTicker = isNative
          ? !isGenericNativeActivity(cleanedAct)
          : true;
        return showTicker ? (
          <>
            <div class="card-ticker" aria-live="polite">
              <span key={node.activity.kind} class="card-ticker-text">
                {cleanedAct ||
                  (node.status === "spawning"
                    ? "Starting pi subprocess…"
                    : node.status === "compacting"
                      ? "Compacting conversation context…"
                      : "Thinking…")}
              </span>
            </div>
            {brief ? <p class="card-brief is-single">{brief}</p> : null}
          </>
        ) : brief ? (
          <p class="card-brief">{brief}</p>
        ) : null;
      })() : node.status === "error" ? (() => {
        const errText = cleanPreviewText(
          node.lastError || node.activity.summary || "Subagent exited with an error.",
        );
        const classified = classifyNodeError(node.lastError || node.activity.summary, node.model);
        return (
          <div class="card-error-line">
            {classified?.badge ? (
              <span class="card-error-badge">{classified.badge}</span>
            ) : null}
            <span class="card-error-text">{errText}</span>
            {classified?.kind === "auth_expired" ? (
              <button
                type="button"
                class="card-error-cta"
                onClick={(e) => {
                  e.stopPropagation();
                  pendingComposerCommand.value = classified.provider
                    ? `/login ${classified.provider}`
                    : "/login";
                }}
              >
                {classified.actionLabel || "Sign in"}
              </button>
            ) : null}
          </div>
        );
      })() : conclusion ? (
        <p class="card-conclusion">{conclusion}</p>
      ) : brief ? (
        <p class="card-brief">{brief}</p>
      ) : node.status === "aborted" ? (
        <div class="card-aborted-line">Aborted before completion.</div>
      ) : (
        <p class="card-empty-hint">
          {isNative
            ? "Idle — read-only transcript"
            : node.status === "hibernated"
              ? "Sleeping — send a message to wake"
              : "Ready — send a message to start"}
        </p>
      )}

      {/* Row 4: Touched Files & Diff Stat Footer */}
      {visibleFiles.length > 0 ||
      diffSummary ||
      node.interventions.length > 0 ? (
        <div class="card-footer">
          {visibleFiles.map((file) => (
            <button
              key={file}
              type="button"
              class="card-file-pill"
              title={`Open ${file} in side pane`}
              onClick={(e) => {
                e.stopPropagation();
                onOpenFile(file, node.worktree?.path || node.cwd);
              }}
            >
              {shortFileLabel(file)}
            </button>
          ))}
          {extraFileCount > 0 ? (
            <span class="card-file-more">+{extraFileCount}</span>
          ) : null}
          {diffSummary ? (
            <span class="card-diff-stat" title={node.diffStat ?? diffSummary}>
              {diffSummary}
            </span>
          ) : null}
          {node.interventions.length > 0 ? (
            <span
              class="card-intervention-pill"
              title={node.interventions.join(" · ")}
            >
              Intervened
            </span>
          ) : null}
        </div>
      ) : null}
    </article>
  );
}
