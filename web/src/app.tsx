import { render } from "preact";
import { useCallback, useEffect, useRef, useState } from "preact/hooks";
import "./styles/tokens.css";
import "./styles/layout.css";
import "./styles/graph.css";
import "./styles/cards.css";
import "./styles/global.css";
import "./styles/detail.css";
import "./styles/composer.css";

import {
  buildAgyPillBlock,
  callUiBootstrap,
  callUiDispatch,
  canSendMessage,
  canUpdateModelContext,
  connectApp,
  dockNodesToAgyPill,
  openExternalUrl,
  openFileInSidePane,
  sendToAgyWithPill,
} from "./bridge";
import { CliComposer } from "./composer/CliComposer";
import { BeamToAgyIcon, BrandIcon, DynamicLinkIcon, GridOverviewIcon, HistoryIcon } from "./icons";
import {
  activeView,
  agyConversations,
  agySyncStatus,
  pendingComposerCommand,
  applyBoardSnapshot,
  backToOverview,
  boardMeta,
  boardsList,
  clearActiveBoard,
  connectionState,
  defaultModel,
  defaultThinking,
  dismissToast,
  eventCursor,
  findNodeByHandle,
  getAllNodes,
  getNodeSignal,
  getNodeSnapshot,
  historyOpen,
  hydrateBootstrap,
  isGlobalSurface,
  isNativeNode,
  markNodesRecentlyBeamed,
  modelsCatalog,
  navDirection,
  openGlobalView,
  openNodeDetail,
  orderNodesVisually,
  pauseToastTimer,
  pendingAutoFollowBoard,
  pendingFocusEvent,
  piCommands,
  portalFlashSeq,
  removeNodeSummary,
  resumeToastTimer,
  scopedModels,
  selectedNodeId,
  setOwnerConversationId,
  showToast,
  startEventLoop,
  stopEventLoop,
  toastMessage,
  triggerLocalBeamPulse,
  upsertNodeSummary,
} from "./store/board";
import {
  getNodeStreamSignal,
  getNodeStreamSnapshot,
  setNodeDetailStream,
} from "./store/streams";
import type {
  AgyConversationSummary,
  HistoryPreview,
  HistorySessionMeta,
  PiOpenHint,
  ProviderBrand,
  PullMode,
  UiDispatchRequest,
  UiDispatchResponse,
} from "./types";
import { useNavShortcuts } from "./navKeys";
import { rememberBoard } from "./store/navMemory";
import { AgyBindPopover } from "./views/AgyBindPopover";
import { BoardSwitcher } from "./views/BoardSwitcher";
import { DetailView } from "./views/DetailView";
import { GlobalBoardsView } from "./views/GlobalBoardsView";
import { HistorySheet } from "./views/HistorySheet";
import { HoverTip } from "./views/HoverTip";
import { ActiveSummaryPill, BindHereCapsule, OverviewView } from "./views/OverviewView";
import { RelationshipGraph } from "./views/RelationshipGraph";

const EMPTY_NODE_SIGNAL = getNodeSignal("__empty__");
const EMPTY_STREAM_SIGNAL = getNodeStreamSignal("__empty__");

function renderBrandGlyph(brand: ProviderBrand, size = 15) {
  return <BrandIcon brand={brand} size={size} colored />;
}

function renderBeamGlyph(size = 15) {
  return <BeamToAgyIcon size={size} />;
}

function attachBoardId(
  req: UiDispatchRequest,
  currentBoardId: string | undefined,
): UiDispatchRequest {
  if (!currentBoardId) return req;
  switch (req.action) {
    case "list_history":
    case "preview_history":
    case "delete_history":
    case "clear_native_history":
    case "restore_native_history":
    case "switch_board":
    case "delete_board":
    case "archive_board":
    case "restore_board":
    case "create_board":
    case "rename_board":
    case "prune_empty_boards":
    case "focus_panel":
    case "list_agy_conversations":
    case "hide_agy_conversation":
    case "restore_agy_conversations":
    case "sync_boards":
    case "bind_board":
    case "unbind_board":
    case "list_orphan_worktrees":
    case "prune_orphan_worktrees":
    case "reload_catalog":
    case "set_scoped_models":
    case "auth_list_providers":
    case "auth_start_oauth":
    case "auth_submit_input":
    case "auth_cancel":
    case "auth_save_api_key":
    case "auth_logout":
      return req;
    default:
      if (req.boardId) return req;
      return { ...req, boardId: currentBoardId };
  }
}

function App() {
  const [canDock, setCanDock] = useState<boolean>(true);
  const [detailLoading, setDetailLoading] = useState<boolean>(false);
  const [historySessions, setHistorySessions] = useState<HistorySessionMeta[]>(
    [],
  );
  const [historyLoading, setHistoryLoading] = useState<boolean>(false);
  const [historyPreview, setHistoryPreview] = useState<HistoryPreview | null>(
    null,
  );
  const [previewLoading, setPreviewLoading] = useState<boolean>(false);
  const [prefillCommand, setPrefillCommand] = useState<{
    text: string;
    seq: number;
  } | null>(null);
  const [railBindOpen, setRailBindOpen] = useState<boolean>(false);
  const [railJustBound, setRailJustBound] = useState<boolean>(false);
  const prevRailBoundRef = useRef<string | null>(null);

  const shellRef = useRef<HTMLDivElement>(null);
  const [shellWidth, setShellWidth] = useState<number>(() =>
    typeof window !== "undefined" ? window.innerWidth : 440,
  );
  const bootstrappedRef = useRef<boolean>(false);
  const loadedDetailIdsRef = useRef<Set<string>>(new Set());
  const lastWorkspaceCwdRef = useRef<string>("");

  useEffect(() => {
    const el = shellRef.current;
    if (!el) return;
    const update = () => {
      const w = el.getBoundingClientRect().width;
      if (w > 0) setShellWidth(Math.round(w));
    };
    update();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", update);
      return () => window.removeEventListener("resize", update);
    }
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const loadNodeDetail = useCallback(async (nodeId: string, force = false) => {
    const existing = getNodeStreamSnapshot(nodeId);
    if (!force && loadedDetailIdsRef.current.has(nodeId) && existing) {
      return existing;
    }

    setDetailLoading(true);
    try {
      const boardId = boardMeta.peek()?.boardId;
      const res = await callUiDispatch({
        action: "load_detail",
        ...(boardId ? { boardId } : {}),
        nodeId,
      });
      if (res.ok && res.detail) {
        setNodeDetailStream(res.detail);
        loadedDetailIdsRef.current.add(nodeId);
        if (res.node) {
          upsertNodeSummary(res.node);
        }
        return res.detail;
      }
      if (!res.ok && res.error) {
        showToast("error", res.error);
      }
      return existing;
    } catch (err) {
      showToast(
        "error",
        err instanceof Error ? err.message : "Failed to load session detail",
      );
      return existing;
    } finally {
      setDetailLoading(false);
    }
  }, []);

  const focusNodeAndLoad = useCallback(
    (nodeId: string) => {
      openNodeDetail(nodeId);
      void loadNodeDetail(nodeId, false);
    },
    [loadNodeDetail],
  );

  const bootstrapBoard = useCallback(
    async (
      reqBoardId?: string,
      reqWorkspaceCwd?: string,
      focusNodeId?: string,
      focusHandle?: string,
    ) => {
      try {
        const res = await callUiBootstrap({
          ...(reqBoardId ? { boardId: reqBoardId } : {}),
          ...(reqWorkspaceCwd ? { workspaceCwd: reqWorkspaceCwd } : {}),
          includeModels: true,
        });
        bootstrappedRef.current = true;
        loadedDetailIdsRef.current.clear();
        hydrateBootstrap(res);

        const targetId =
          focusNodeId ??
          res.focusNodeId ??
          (focusHandle ? findNodeByHandle(focusHandle)?.nodeId : undefined);
        if (targetId && getNodeSnapshot(targetId)) {
          focusNodeAndLoad(targetId);
        }
      } catch (err) {
        connectionState.value = "offline";
        showToast(
          "error",
          err instanceof Error
            ? err.message
            : "Failed to connect to Pi Slice server",
        );
      }
    },
    [focusNodeAndLoad],
  );

  const handleOpenHint = useCallback(
    (hint: PiOpenHint) => {
      setOwnerConversationId(hint.conversationId);
      const currentBoardId = boardMeta.peek()?.boardId;
      const needsRebootstrap =
        !bootstrappedRef.current ||
        (Boolean(hint.boardId) && hint.boardId !== currentBoardId);

      if (needsRebootstrap) {
        void bootstrapBoard(
          hint.boardId || undefined,
          hint.workspaceCwd,
          hint.focusNodeId,
          hint.focusHandle,
        );
        return;
      }

      if (hint.focusNodeId && getNodeSnapshot(hint.focusNodeId)) {
        focusNodeAndLoad(hint.focusNodeId);
        return;
      }
      if (hint.focusHandle) {
        const matched = findNodeByHandle(hint.focusHandle);
        if (matched) {
          focusNodeAndLoad(matched.nodeId);
        }
      }
    },
    [bootstrapBoard, focusNodeAndLoad],
  );

  useEffect(() => {
    let disposed = false;

    void (async () => {
      try {
        const info = await connectApp({
          onHostContext: (_ctx, surface, caps) => {
            if (disposed) return;
            isGlobalSurface.value = surface === "global";
            setCanDock(Boolean(caps?.updateModelContext));
          },
          onOpenHint: (hint) => {
            if (disposed) return;
            handleOpenHint(hint);
          },
        });

        if (disposed) return;
        isGlobalSurface.value = info.surface === "global";
        setCanDock(
          Boolean(info.hostCapabilities?.updateModelContext) &&
            info.surface !== "global",
        );

        if (!bootstrappedRef.current) {
          await bootstrapBoard();
        }
        if (disposed) return;

        startEventLoop({
          onRebootstrap: async (boardId) => {
            await bootstrapBoard(boardId);
          },
        });
      } catch (err) {
        if (disposed) return;
        connectionState.value = "offline";
        showToast(
          "error",
          err instanceof Error ? err.message : "Failed to initialize Pi Slice",
        );
      }
    })();

    return () => {
      disposed = true;
      stopEventLoop();
    };
  }, [bootstrapBoard, handleOpenHint]);

  const handleDispatch = useCallback(
    async (req: UiDispatchRequest): Promise<UiDispatchResponse> => {
      const currentBoardId = boardMeta.peek()?.boardId;
      const payload = attachBoardId(req, currentBoardId);
      try {
        const res = await callUiDispatch(payload);
        if (res.ok) {
          if (res.board) {
            if (res.board.workspaceCwd) {
              lastWorkspaceCwdRef.current = res.board.workspaceCwd;
            }
            const stayInGlobal =
              activeView.peek() === "global" &&
              (payload.action === "delete_board" ||
                payload.action === "archive_board" ||
                payload.action === "restore_board" ||
                payload.action === "create_board");
            applyBoardSnapshot(
              res.board,
              payload.action !== "switch_board" &&
                payload.action !== "delete_board" &&
                payload.action !== "archive_board" &&
                payload.action !== "restore_board" &&
                payload.action !== "create_board",
              stayInGlobal,
            );
          } else if (
            payload.action === "delete_board" ||
            payload.action === "archive_board"
          ) {
            clearActiveBoard(activeView.peek() === "global");
          }
          if (res.boards) {
            boardsList.value = res.boards;
          }
          if (res.agyConversations) {
            agyConversations.value = res.agyConversations;
          }
          if (res.agySyncStatus) {
            agySyncStatus.value = res.agySyncStatus;
          }
          if (res.models) {
            modelsCatalog.value = res.models;
          }
          if (res.scopedModels) {
            scopedModels.value = res.scopedModels;
          }
          if (res.piCommands) {
            piCommands.value = res.piCommands;
          }
          if (res.node) {
            upsertNodeSummary(res.node);
          }
          if (res.detail) {
            setNodeDetailStream(res.detail);
            loadedDetailIdsRef.current.add(res.detail.nodeId);
          }
          if (typeof res.eventCursor === "number") {
            eventCursor.value = res.eventCursor;
          }
          if (payload.action === "delete_node") {
            removeNodeSummary(payload.nodeId);
          }
        }
        return res;
      } catch (err) {
        return {
          ok: false,
          error:
            err instanceof Error ? err.message : "Dispatch request failed",
        };
      }
    },
    [],
  );

  const buildPillBlocks = useCallback(async (nodeIds: string[]) => {
    const blocks = [];
    for (const nodeId of nodeIds) {
      const node = getNodeSnapshot(nodeId);
      if (!node) continue;
      let stream = getNodeStreamSnapshot(nodeId);
      if (!stream || stream.items.length === 0) {
        try {
          const boardId = boardMeta.peek()?.boardId;
          const res = await callUiDispatch({
            action: "load_detail",
            ...(boardId ? { boardId } : {}),
            nodeId,
          });
          if (res.ok && res.detail) {
            stream = res.detail;
            setNodeDetailStream(res.detail);
            loadedDetailIdsRef.current.add(nodeId);
          }
        } catch {
          // Fall back to summary conclusionPreview
        }
      }
      blocks.push(buildAgyPillBlock(node, stream));
    }
    return blocks;
  }, []);

  const handleBeamNodesToAgy = useCallback(
    async (nodeIds: string[]) => {
      const uniqueIds = Array.from(new Set(nodeIds)).filter((id) =>
        Boolean(getNodeSnapshot(id)),
      );
      if (uniqueIds.length === 0) return;

      if (!canUpdateModelContext()) {
        showToast(
          "warning",
          "Beam-to-AGY is unavailable in this surface (open Pi Slice in a conversation side pane).",
        );
        return;
      }

      for (const id of uniqueIds) {
        triggerLocalBeamPulse(id, "agy", "beam_agy");
      }

      try {
        const blocks = await buildPillBlocks(uniqueIds);
        if (blocks.length === 0) return;
        await dockNodesToAgyPill(blocks);
        markNodesRecentlyBeamed(uniqueIds);
        showToast(
          "info",
          blocks.length === 1
            ? `Attached @${blocks[0].handle} to Antigravity`
            : `Attached ${blocks.length} subagents to Antigravity`,
        );
      } catch (err) {
        showToast(
          "error",
          err instanceof Error
            ? err.message
            : "Failed to attach context to Antigravity",
        );
      }
    },
    [buildPillBlocks],
  );

  const handleBeamSingleNode = useCallback(
    (nodeId: string) => {
      void handleBeamNodesToAgy([nodeId]);
    },
    [handleBeamNodesToAgy],
  );

  const handleSendToAgy = useCallback(
    async (nodeIds: string[], shortMessage: string) => {
      const uniqueIds = Array.from(new Set(nodeIds)).filter((id) =>
        Boolean(getNodeSnapshot(id)),
      );
      if (!canSendMessage()) {
        showToast(
          "warning",
          "Messaging Antigravity is unavailable in this view.",
        );
        return;
      }

      for (const id of uniqueIds) {
        triggerLocalBeamPulse(id, "agy", "beam_agy");
      }

      try {
        const blocks = await buildPillBlocks(uniqueIds);
        await sendToAgyWithPill(blocks, shortMessage);
        if (uniqueIds.length > 0) {
          markNodesRecentlyBeamed(uniqueIds);
        }
        showToast("info", "Sent summary pill and message to Antigravity");
      } catch (err) {
        showToast(
          "error",
          err instanceof Error
            ? err.message
            : "Failed to send message to Antigravity",
        );
      }
    },
    [buildPillBlocks],
  );

  const handleAbortNode = useCallback(
    (nodeId: string) => {
      void handleDispatch({ action: "abort", nodeId }).then((res) => {
        if (!res.ok && res.error) showToast("error", res.error);
      });
    },
    [handleDispatch],
  );

  const handleHideNative = useCallback(
    (nodeId: string) => {
      if (selectedNodeId.peek() === nodeId) {
        backToOverview();
      }
      void handleDispatch({ action: "archive_native", nodeId }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.board) {
          applyBoardSnapshot(res.board, true);
        }
        if (res.boards) {
          boardsList.value = res.boards;
        }
        if (res.ok && res.message) {
          showToast("info", res.message);
        }
      });
    },
    [handleDispatch],
  );

  const handleBindBoard = useCallback(
    (boardId: string, conv: AgyConversationSummary) => {
      void handleDispatch({
        action: "bind_board",
        boardId,
        conversationId: conv.conversationId,
        ...(conv.title ? { title: conv.title } : {}),
        ...(conv.workspaceCwd ? { workspaceCwd: conv.workspaceCwd } : {}),
      }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.message) {
          showToast("info", res.message);
        }
      });
    },
    [handleDispatch],
  );

  const handleUnbindBoard = useCallback(
    (boardId: string) => {
      void handleDispatch({ action: "unbind_board", boardId }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.message) {
          showToast("info", res.message);
        }
      });
    },
    [handleDispatch],
  );

  const handleRefreshAgyConversations = useCallback(async () => {
    await handleDispatch({ action: "list_agy_conversations" });
  }, [handleDispatch]);

  const handleHideAgyConversation = useCallback(
    async (conversationId: string) => {
      const res = await handleDispatch({
        action: "hide_agy_conversation",
        conversationId,
      });
      if (!res.ok && res.error) {
        showToast("error", res.error);
      } else if (res.message) {
        showToast("info", res.message, 4600, {
          actionLabel: "Undo",
          onAction: () => {
            void handleDispatch({
              action: "restore_agy_conversations",
              conversationId,
            });
          },
        });
      }
    },
    [handleDispatch],
  );

  const handleRestoreAgyConversations = useCallback(async () => {
    const res = await handleDispatch({ action: "restore_agy_conversations" });
    if (!res.ok && res.error) {
      showToast("error", res.error);
    } else if (res.message) {
      showToast("info", res.message);
    }
  }, [handleDispatch]);

  const handleTriggerLogin = useCallback((provider?: string) => {
    if (historyOpen.peek()) {
      historyOpen.value = false;
    }
    const clean = provider?.trim();
    pendingComposerCommand.value = clean ? `/login ${clean}` : "/login";
  }, []);

  const handleOpenGlobalSynced = useCallback(() => {
    openGlobalView();
    void handleDispatch({ action: "sync_boards" });
  }, [handleDispatch]);

  // ⌥[ / ⌥] hierarchical navigation (Detail → Overview → Global and back).
  useNavShortcuts(handleOpenGlobalSynced, focusNodeAndLoad);

  // Remember the last active board for navigation memory (persisted; never auto-navigates).
  const activeBoardIdForNav = boardMeta.value?.boardId ?? "";
  useEffect(() => {
    if (activeBoardIdForNav) rememberBoard(activeBoardIdForNav);
  }, [activeBoardIdForNav]);

  const handleForkNativeToPi = useCallback(
    (nodeId: string) => {
      void handleDispatch({ action: "fork_native_to_pi", nodeId }).then((res) => {
        if (!res.ok) {
          if (res.error) showToast("error", res.error);
          return;
        }
        if (res.message) showToast("info", res.message);
        if (res.node) {
          openNodeDetail(res.node.nodeId);
        }
      });
    },
    [handleDispatch],
  );

  const handleRetryWithModel = useCallback(
    (nodeId: string, model: string) => {
      void handleDispatch({ action: "retry_with_model", nodeId, model }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.message) {
          showToast("info", res.message);
        }
      });
    },
    [handleDispatch],
  );

  const handleDeleteNode = useCallback(
    (nodeId: string) => {
      if (isNativeNode(getNodeSnapshot(nodeId))) {
        handleHideNative(nodeId);
        return;
      }
      void handleDispatch({ action: "delete_node", nodeId }).then((res) => {
        if (!res.ok && res.error) showToast("error", res.error);
      });
    },
    [handleDispatch, handleHideNative],
  );

  const handleRenameNode = useCallback(
    (nodeId: string, newHandle: string) => {
      if (isNativeNode(getNodeSnapshot(nodeId))) return;
      void handleDispatch({
        action: "rename",
        nodeId,
        handle: newHandle,
      }).then((res) => {
        if (!res.ok && res.error) showToast("error", res.error);
      });
    },
    [handleDispatch],
  );

  const handleRetryNode = useCallback(
    (nodeId: string, promptText: string) => {
      if (isNativeNode(getNodeSnapshot(nodeId))) return;
      void handleDispatch({
        action: "send",
        nodeId,
        message: promptText,
      }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else {
          showToast("info", "Retrying with current model");
        }
      });
    },
    [handleDispatch],
  );

  const handleClearSettled = useCallback(() => {
    void handleDispatch({ action: "clear_settled" }).then((res) => {
      if (!res.ok && res.error) {
        showToast("error", res.error);
      } else if (res.message) {
        showToast("info", res.message);
      }
    });
  }, [handleDispatch]);

  const handleSwitchBoard = useCallback(
    (boardId: string) => {
      loadedDetailIdsRef.current.clear();
      void handleDispatch({ action: "switch_board", boardId }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else {
          backToOverview();
        }
      });
    },
    [handleDispatch],
  );

  const handleOpenNodeFromGlobal = useCallback(
    (boardId: string, nodeId: string) => {
      if (boardId === boardMeta.peek()?.boardId) {
        focusNodeAndLoad(nodeId);
        return;
      }
      loadedDetailIdsRef.current.clear();
      void handleDispatch({ action: "switch_board", boardId }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
          return;
        }
        focusNodeAndLoad(nodeId);
      });
    },
    [focusNodeAndLoad, handleDispatch],
  );

  const handleDeleteBoard = useCallback(
    (boardId: string) => {
      loadedDetailIdsRef.current.clear();
      void handleDispatch({ action: "delete_board", boardId }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.message) {
          showToast("info", res.message);
        }
      });
    },
    [handleDispatch],
  );

  const handleArchiveBoard = useCallback(
    (boardId: string) => {
      loadedDetailIdsRef.current.clear();
      void handleDispatch({ action: "archive_board", boardId }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.message) {
          showToast("info", res.message);
        }
      });
    },
    [handleDispatch],
  );

  const handleRestoreBoard = useCallback(
    (boardId: string, unbind = false) => {
      loadedDetailIdsRef.current.clear();
      void handleDispatch({ action: "restore_board", boardId, unbind }).then(
        (res) => {
          if (!res.ok && res.error) {
            showToast("error", res.error);
          } else if (res.message) {
            showToast("info", res.message);
          }
        },
      );
    },
    [handleDispatch],
  );

  const handleCreateBoard = useCallback(() => {
    const ws = boardMeta.peek()?.workspaceCwd || lastWorkspaceCwdRef.current;
    loadedDetailIdsRef.current.clear();
    void handleDispatch({
      action: "create_board",
      ...(ws ? { workspaceCwd: ws } : {}),
    }).then((res) => {
      if (!res.ok && res.error) {
        showToast("error", res.error);
      } else {
        backToOverview();
        if (res.message) showToast("info", res.message);
      }
    });
  }, [handleDispatch]);

  const handleCreateBoardFromGlobal = useCallback(
    async (bindConv?: AgyConversationSummary): Promise<string | null> => {
      const ws =
        bindConv?.workspaceCwd ||
        boardMeta.peek()?.workspaceCwd ||
        lastWorkspaceCwdRef.current;
      loadedDetailIdsRef.current.clear();
      const res = await handleDispatch({
        action: "create_board",
        ...(ws ? { workspaceCwd: ws } : {}),
        ...(bindConv ? { title: bindConv.title } : {}),
      });
      if (!res.ok) {
        if (res.error) showToast("error", res.error);
        return null;
      }
      const newId = res.board?.boardId ?? null;
      if (newId && bindConv) {
        const bindRes = await handleDispatch({
          action: "bind_board",
          boardId: newId,
          conversationId: bindConv.conversationId,
          title: bindConv.title,
          ...(bindConv.workspaceCwd ? { workspaceCwd: bindConv.workspaceCwd } : {}),
        });
        if (bindRes.ok && bindRes.message) {
          showToast("info", bindRes.message);
        } else if (!bindRes.ok && bindRes.error) {
          showToast("error", bindRes.error);
        }
      } else if (res.message) {
        showToast("info", res.message);
      }
      return newId;
    },
    [handleDispatch],
  );

  const handleRenameBoard = useCallback(
    (boardId: string, title: string) => {
      void handleDispatch({ action: "rename_board", boardId, title }).then(
        (res) => {
          if (!res.ok && res.error) {
            showToast("error", res.error);
          } else if (res.message) {
            showToast("info", res.message);
          }
        },
      );
    },
    [handleDispatch],
  );

  const handleForkNode = useCallback(
    (nodeId: string, targetBoardId?: string) => {
      const currentBoardId = boardMeta.peek()?.boardId;
      const isSameBoard = !targetBoardId || targetBoardId === currentBoardId;
      void handleDispatch({
        action: "fork_node",
        nodeId,
        ...(targetBoardId ? { targetBoardId } : {}),
      }).then((res) => {
        if (!res.ok) {
          if (res.error) showToast("error", res.error);
          return;
        }
        if (isSameBoard && res.node) {
          focusNodeAndLoad(res.node.nodeId);
        }
        if (res.message) showToast("info", res.message);
      });
    },
    [focusNodeAndLoad, handleDispatch],
  );

  const handleMoveNodeFromGlobal = useCallback(
    (
      srcBoardId: string,
      nodeId: string,
      targetBoardId: string,
      targetParent?: "agy" | "direct",
    ) => {
      void handleDispatch({
        action: "move_node",
        boardId: srcBoardId,
        nodeId,
        targetBoardId,
        ...(targetParent ? { targetParent } : {}),
      }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.message) {
          showToast("info", res.message);
        }
      });
    },
    [handleDispatch],
  );

  const handleForkNodeFromGlobal = useCallback(
    (
      srcBoardId: string,
      nodeId: string,
      targetBoardId: string,
      targetParent?: "agy" | "direct",
    ) => {
      void handleDispatch({
        action: "fork_node",
        boardId: srcBoardId,
        nodeId,
        targetBoardId,
        ...(targetParent ? { targetParent } : {}),
      }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.message) {
          showToast("info", res.message);
        }
      });
    },
    [handleDispatch],
  );

  const handleJumpToNodeFromHistory = useCallback(
    (boardId: string, nodeId: string) => {
      historyOpen.value = false;
      handleOpenNodeFromGlobal(boardId, nodeId);
    },
    [handleOpenNodeFromGlobal],
  );

  // React to live FocusNode events dispatched from inline cards
  const focusEv = pendingFocusEvent.value;
  useEffect(() => {
    if (!focusEv) return;
    const currentId = boardMeta.peek()?.boardId;
    if (focusEv.boardId && focusEv.boardId !== currentId) {
      void bootstrapBoard(
        focusEv.boardId,
        undefined,
        focusEv.nodeId ?? undefined,
        focusEv.handle ?? undefined,
      );
      return;
    }
    if (focusEv.nodeId && getNodeSnapshot(focusEv.nodeId)) {
      focusNodeAndLoad(focusEv.nodeId);
      return;
    }
    if (focusEv.handle) {
      const matched = findNodeByHandle(focusEv.handle);
      if (matched) {
        focusNodeAndLoad(matched.nodeId);
        return;
      }
    }
    backToOverview();
  }, [focusEv?.seq]);

  // Smart Auto-Follow when AGY dispatches on another board while current board is idle/empty
  const autoFollowEv = pendingAutoFollowBoard.value;
  useEffect(() => {
    if (!autoFollowEv) return;
    pendingAutoFollowBoard.value = null;
    if (autoFollowEv.boardId === boardMeta.peek()?.boardId) return;
    if (activeView.peek() === "global") {
      showToast("info", `Dispatched on ${autoFollowEv.title}`);
      return;
    }
    void bootstrapBoard(autoFollowEv.boardId);
    showToast("info", `Switched to ${autoFollowEv.title}`);
  }, [autoFollowEv?.seq, bootstrapBoard]);

  const handleQuickCommand = useCallback((cmd: string) => {
    setPrefillCommand((prev) => ({ text: cmd, seq: (prev?.seq ?? 0) + 1 }));
  }, []);

  // Escape from Global returns to current board Overview; "/" focuses Overview Composer
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape" && activeView.peek() === "global" && !historyOpen.peek()) {
        if (e.defaultPrevented) return;
        const target = e.target as HTMLElement | null;
        if (target?.tagName === "INPUT" || target?.tagName === "TEXTAREA") return;
        e.preventDefault();
        backToOverview();
        return;
      }
      if (
        e.key === "/" &&
        !e.metaKey &&
        !e.ctrlKey &&
        !e.altKey &&
        (activeView.peek() === "overview" || activeView.peek() === "detail") &&
        !historyOpen.peek()
      ) {
        const curSel = selectedNodeId.peek();
        if (activeView.peek() === "detail" && curSel && isNativeNode(getNodeSnapshot(curSel))) {
          return;
        }
        const target = e.target as HTMLElement | null;
        const tag = target?.tagName;
        if (
          tag === "INPUT" ||
          tag === "TEXTAREA" ||
          tag === "SELECT" ||
          target?.isContentEditable
        ) {
          return;
        }
        const ta = document.querySelector<HTMLTextAreaElement>(".cli-textarea");
        e.preventDefault();
        if (ta && ta.value.trim().length > 0) {
          ta.focus();
        } else {
          handleQuickCommand("/");
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [handleQuickCommand]);

  const handlePruneEmptyBoards = useCallback(() => {
    const currentId = boardMeta.peek()?.boardId;
    void handleDispatch({
      action: "prune_empty_boards",
      ...(currentId ? { keepBoardId: currentId } : {}),
    }).then((res) => {
      if (!res.ok && res.error) {
        showToast("error", res.error);
      } else if (res.message) {
        showToast("info", res.message);
      }
    });
  }, [handleDispatch]);

  const handleDeleteHistory = useCallback(
    async (filePath: string) => {
      const res = await handleDispatch({
        action: "delete_history",
        filePath,
      });
      if (!res.ok) {
        showToast("error", res.error || "Failed to delete session");
        return;
      }
      if (res.history) {
        setHistorySessions(res.history);
      } else {
        setHistorySessions((prev) => prev.filter((s) => s.filePath !== filePath));
      }
      if (historyPreview?.meta.filePath === filePath) {
        setHistoryPreview(null);
      }
      showToast("info", res.message || "Deleted archived session");
    },
    [handleDispatch, historyPreview?.meta.filePath],
  );

  const handleRestoreNativeHistory = useCallback(
    async (target: {
      conversationIds?: string[];
      conversationId?: string;
      nodeId?: string;
    }) => {
      const res = await handleDispatch({
        action: "restore_native_history",
        ...(target.conversationIds?.length
          ? { conversationIds: target.conversationIds }
          : {}),
        ...(target.conversationId ? { conversationId: target.conversationId } : {}),
        ...(target.nodeId ? { nodeId: target.nodeId } : {}),
      });
      if (!res.ok) {
        showToast("error", res.error || "Failed to restore history");
        return;
      }
      if (res.history) {
        setHistorySessions(res.history);
      }
      showToast("info", res.message || "Restored to history");
    },
    [handleDispatch],
  );

  const handleClearNativeHistory = useCallback(
    async (target: {
      conversationIds?: string[];
      conversationId?: string;
      nodeId?: string;
    }) => {
      const res = await handleDispatch({
        action: "clear_native_history",
        ...(target.conversationIds?.length
          ? { conversationIds: target.conversationIds }
          : {}),
        ...(target.conversationId ? { conversationId: target.conversationId } : {}),
        ...(target.nodeId ? { nodeId: target.nodeId } : {}),
      });
      if (!res.ok) {
        showToast("error", res.error || "Failed to clear history");
        return;
      }
      if (res.history) {
        setHistorySessions(res.history);
      }
      const sel = historyPreview?.meta;
      if (
        sel &&
        ((target.nodeId && sel.nodeId === target.nodeId && sel.conversationId === target.conversationId) ||
          (!target.nodeId &&
            sel.conversationId &&
            (sel.conversationId === target.conversationId ||
              target.conversationIds?.includes(sel.conversationId))))
      ) {
        setHistoryPreview(null);
      }
      showToast(
        "info",
        res.message || "Cleared from history",
        5200,
        {
          actionLabel: "Undo",
          onAction: () => {
            void handleRestoreNativeHistory(target);
          },
        },
      );
    },
    [handleDispatch, handleRestoreNativeHistory, historyPreview?.meta],
  );

  const handleOpenFile = useCallback((filePath: string, cwd?: string) => {
    const baseCwd = cwd || boardMeta.peek()?.workspaceCwd;
    void openFileInSidePane(filePath, baseCwd);
  }, []);

  const handleOpenExternal = useCallback((url: string) => {
    void openExternalUrl(url);
  }, []);

  const fetchHistory = useCallback(
    async (query: string) => {
      setHistoryLoading(true);
      try {
        const res = await handleDispatch({
          action: "list_history",
          ...(query.trim() ? { query: query.trim() } : {}),
          limit: 60,
        });
        if (res.ok && res.history) {
          setHistorySessions(res.history);
        } else if (!res.ok && res.error) {
          showToast("error", res.error);
        }
      } finally {
        setHistoryLoading(false);
      }
    },
    [handleDispatch],
  );

  const handleOpenHistory = useCallback(() => {
    historyOpen.value = true;
    setHistoryPreview(null);
    void fetchHistory("");
  }, [fetchHistory]);

  const handleRestoreNativeItem = useCallback(
    (conversationId: string, nodeId: string) => {
      void handleDispatch({
        action: "restore_native",
        conversationId,
        nodeId,
      }).then((res) => {
        if (!res.ok && res.error) {
          showToast("error", res.error);
        } else if (res.message) {
          showToast("info", res.message);
          void fetchHistory("");
        }
      });
    },
    [handleDispatch, fetchHistory],
  );

  const handleCloseHistory = useCallback(() => {
    historyOpen.value = false;
  }, []);

  const handleSelectHistoryPreview = useCallback(
    (filePath: string) => {
      setPreviewLoading(true);
      void handleDispatch({
        action: "preview_history",
        filePath,
        maxItems: 120,
      })
        .then((res) => {
          if (res.ok && res.preview) {
            setHistoryPreview(res.preview);
          } else if (!res.ok && res.error) {
            showToast("error", res.error);
          }
        })
        .finally(() => {
          setPreviewLoading(false);
        });
    },
    [handleDispatch],
  );

  const handlePullHistory = useCallback(
    (filePath: string, mode: PullMode) => {
      const ws = boardMeta.peek()?.workspaceCwd;
      void handleDispatch({
        action: "pull_history",
        ...(ws ? { workspaceCwd: ws } : {}),
        filePath,
        mode,
      }).then((res) => {
        if (!res.ok) {
          showToast("error", res.error || "Failed to pull session");
          return;
        }
        historyOpen.value = false;
        if (res.node) {
          showToast(
            "info",
            mode === "fork"
              ? `Forked @${res.node.handle} into board`
              : `Resumed @${res.node.handle} on board`,
          );
          focusNodeAndLoad(res.node.nodeId);
        }
      });
    },
    [focusNodeAndLoad, handleDispatch],
  );

  const view = activeView.value;
  const curNodeId = selectedNodeId.value;
  const meta = boardMeta.value;
  if (meta?.workspaceCwd) {
    lastWorkspaceCwdRef.current = meta.workspaceCwd;
  }
  const workspaceCwd = meta?.workspaceCwd || lastWorkspaceCwdRef.current;
  const allNodes = getAllNodes();
  const orderedNodes = orderNodesVisually(allNodes);
  const railBoundId = meta?.boundConversationId ?? null;
  const railBoundState = meta?.boundConversationState ?? "unknown";
  const railBoundStale = Boolean(
    railBoundId &&
      (railBoundState === "archived" ||
        railBoundState === "deleted" ||
        meta?.boundConversationStale),
  );
  const railBoundDeleted = Boolean(railBoundId && railBoundState === "deleted");
  const railBoundTitle =
    meta?.boundConversationTitle || (railBoundId ? railBoundId.slice(0, 8) : null);
  const hasUnboundActiveNative = agyConversations.value.some(
    (c) => !c.boundBoardId && c.activeNativeCount > 0,
  );
  useEffect(() => {
    if (prevRailBoundRef.current === null && railBoundId === null) {
      prevRailBoundRef.current = null;
      return;
    }
    if (prevRailBoundRef.current !== railBoundId) {
      prevRailBoundRef.current = railBoundId;
      setRailJustBound(true);
      const t = window.setTimeout(() => setRailJustBound(false), 480);
      return () => window.clearTimeout(t);
    }
  }, [railBoundId]);
  const activeNodeSignal = curNodeId
    ? getNodeSignal(curNodeId)
    : EMPTY_NODE_SIGNAL;
  const activeStreamSignal = curNodeId
    ? getNodeStreamSignal(curNodeId)
    : EMPTY_STREAM_SIGNAL;
  const activeNode = curNodeId ? activeNodeSignal.value : null;
  const toast = toastMessage.value;
  const showHistory = historyOpen.value;
  const catalog = modelsCatalog.value;
  const scoped = scopedModels.value;
  const localPiCommands = piCommands.value;
  const defModel = defaultModel.value;
  const defThinking = defaultThinking.value;

  const isWideOverview = shellWidth >= 740;
  const isWideHistory = shellWidth >= 780;
  const isMasterDetail = shellWidth >= 920;
  const inGlobal = view === "global";
  const inMasterDetail = isMasterDetail && view === "detail" && Boolean(curNodeId);
  const viewingNativeDetail = view === "detail" && isNativeNode(activeNode);
  const dir = navDirection.value;
  const paneDirCls = dir !== "none" ? ` is-dir-${dir}` : "";
  const portalSeq = portalFlashSeq.value;

  const composerEl = (
    <CliComposer
      activeView={view === "detail" ? "detail" : "overview"}
      activeNode={view === "detail" ? activeNode : null}
      nodes={allNodes}
      models={catalog}
      scopedModels={scoped}
      boards={boardsList.value}
      currentBoardId={meta?.boardId ?? ""}
      piCommands={localPiCommands}
      defaultModel={defModel}
      defaultThinking={defThinking}
      workspaceCwd={workspaceCwd}
      prefillCommand={prefillCommand}
      onDispatch={handleDispatch}
      onBeamToAgy={handleBeamNodesToAgy}
      onSendToAgy={handleSendToAgy}
      onOpenHistory={handleOpenHistory}
      onOpenGlobal={handleOpenGlobalSynced}
      onOpenExternal={handleOpenExternal}
      onSelectNode={focusNodeAndLoad}
      onBackToOverview={backToOverview}
      onNotify={(level, msg) => showToast(level, msg)}
      renderBrandIcon={renderBrandGlyph}
    />
  );

  return (
    <div
      ref={shellRef}
      class={`pi-shell${isWideOverview ? " is-wide" : ""}${isMasterDetail ? " is-master-detail" : ""}`}
    >
      {portalSeq > 0 ? (
        <div key={`portal-${portalSeq}`} class="pi-portal-seam" aria-hidden="true" />
      ) : null}
      <main class="pi-stage">
        {inGlobal ? (
          <div key="global" class={`pi-view-pane${paneDirCls}`}>
            <GlobalBoardsView
              boards={boardsList.value}
              currentBoardId={meta?.boardId ?? ""}
              onSelectBoard={handleSwitchBoard}
              onOpenNode={handleOpenNodeFromGlobal}
              onCreateBoard={handleCreateBoardFromGlobal}
              onRenameBoard={handleRenameBoard}
              onDeleteBoard={handleDeleteBoard}
              onArchiveBoard={handleArchiveBoard}
              onRestoreBoard={handleRestoreBoard}
              onPruneEmptyBoards={handlePruneEmptyBoards}
              onBindBoard={handleBindBoard}
              onUnbindBoard={handleUnbindBoard}
              onRefreshConversations={handleRefreshAgyConversations}
              onHideConversation={handleHideAgyConversation}
              onRestoreHidden={handleRestoreAgyConversations}
              onOpenHistory={handleOpenHistory}
              onCloseGlobal={backToOverview}
              onMoveNode={handleMoveNodeFromGlobal}
              onForkNode={handleForkNodeFromGlobal}
            />
          </div>
        ) : inMasterDetail && curNodeId ? (
          <div key="master-detail" class="pi-workspace-split">
            <aside class="pi-master-rail" aria-label="Board navigation rail">
              <header class="pi-rail-header">
                <div class="pi-rail-header-left">
                  <button
                    type="button"
                    class="pi-icon-btn pi-global-crumb-btn"
                    data-tip="Global (⌥[)"
                    aria-label="Global boards overview"
                    onClick={handleOpenGlobalSynced}
                  >
                    <GridOverviewIcon size={15} />
                  </button>
                  <span class="pi-crumb-sep" aria-hidden="true">/</span>
                  <BoardSwitcher
                    currentBoardId={meta?.boardId ?? ""}
                    boards={boardsList.value}
                    fallbackTitle={meta?.title}
                    onSwitchBoard={handleSwitchBoard}
                    onDeleteBoard={handleDeleteBoard}
                    onArchiveBoard={handleArchiveBoard}
                    onCreateBoard={handleCreateBoard}
                    onRenameBoard={handleRenameBoard}
                    onPruneEmptyBoards={handlePruneEmptyBoards}
                  />
                  {meta ? (
                    <div class="ov-bind-wrap">
                      <button
                        type="button"
                        class={`ov-bind-btn${railBoundId ? " is-linked" : " is-unlinked"}${railBoundDeleted ? " is-deleted" : railBoundStale ? " is-stale" : ""}${railJustBound ? " is-just-bound" : ""}`}
                        data-tip={
                          railBoundId
                            ? railBoundDeleted
                              ? `Bound AGY conversation "${railBoundTitle}" was deleted — click to rebind or unbind`
                              : railBoundStale
                                ? `Bound AGY conversation "${railBoundTitle}" is archived — click to rebind or unbind`
                                : `Bound to AGY: ${railBoundTitle} (${railBoundId.slice(0, 8)}) — click to manage`
                            : "Standalone Pi board — click to bind an AGY conversation"
                        }
                        aria-label={
                          railBoundId
                            ? railBoundDeleted
                              ? `Deleted AGY binding ${railBoundTitle}`
                              : railBoundStale
                                ? `Archived AGY binding ${railBoundTitle}`
                                : `Bound to AGY ${railBoundTitle}`
                            : "Bind to AGY conversation"
                        }
                        aria-haspopup="dialog"
                        aria-expanded={railBindOpen}
                        onClick={() => setRailBindOpen((v) => !v)}
                      >
                        <DynamicLinkIcon linked={Boolean(railBoundId)} size={13} />
                        {!railBoundId && hasUnboundActiveNative ? (
                          <span class="ov-bind-dot" aria-label="Unbound active native subagents" />
                        ) : null}
                      </button>
                      {railBindOpen ? (
                        <AgyBindPopover
                          conversations={agyConversations.value}
                          currentBoundConversationId={railBoundId}
                          currentBoundStale={railBoundStale}
                          currentBoundState={railBoundState}
                          currentBoardId={meta.boardId}
                          align="left"
                          onSelectConversation={(conv) => handleBindBoard(meta.boardId, conv)}
                          onUnbind={() => handleUnbindBoard(meta.boardId)}
                          onRefresh={handleRefreshAgyConversations}
                          onHideConversation={handleHideAgyConversation}
                          onRestoreHidden={handleRestoreAgyConversations}
                          onClose={() => setRailBindOpen(false)}
                        />
                      ) : null}
                    </div>
                  ) : null}
                  {meta ? (
                    <BindHereCapsule
                      boardId={meta.boardId}
                      boundId={railBoundId}
                      onBind={handleBindBoard}
                    />
                  ) : null}
                  <ActiveSummaryPill interactiveNative={true} />
                </div>
                <div class="pi-rail-header-actions">
                  <button
                    type="button"
                    class="pi-icon-btn"
                    data-tip="Session History (⌘K)"
                    aria-label="Open Session History"
                    onClick={handleOpenHistory}
                  >
                    <HistoryIcon size={16} />
                  </button>
                </div>
              </header>
              <div class="pi-rail-scroll">
                <RelationshipGraph
                  onSelectNode={focusNodeAndLoad}
                  selectedNodeId={curNodeId}
                  compact={true}
                />
              </div>
            </aside>
            <section class="pi-detail-pane">
              <DetailView
                hideSiblings={true}
                nodeSignal={activeNodeSignal}
                streamSignal={activeStreamSignal}
                siblings={orderedNodes}
                loading={detailLoading}
                onBack={backToOverview}
                onSelectNode={focusNodeAndLoad}
                onBeamToAgy={handleBeamSingleNode}
                onAbort={handleAbortNode}
                onDelete={handleDeleteNode}
                onRename={handleRenameNode}
                onRetry={handleRetryNode}
                onRetryWithModel={handleRetryWithModel}
                onForkNode={handleForkNode}
                onForkNativeToPi={handleForkNativeToPi}
                models={catalog}
                boards={boardsList.value}
                currentBoardId={meta?.boardId ?? ""}
                onOpenFile={(fileRef) =>
                  handleOpenFile(fileRef, activeNode?.cwd || workspaceCwd)
                }
                onOpenExternal={handleOpenExternal}
                onNotify={(level, msg) => showToast(level, msg)}
                renderBrandIcon={renderBrandGlyph}
                renderBeamIcon={renderBeamGlyph}
              />
              {!viewingNativeDetail ? composerEl : null}
            </section>
          </div>
        ) : view === "detail" && curNodeId ? (
          <div key="detail" class={`pi-view-pane${paneDirCls}`}>
            <DetailView
              hideSiblings={false}
              nodeSignal={activeNodeSignal}
              streamSignal={activeStreamSignal}
              siblings={orderedNodes}
              loading={detailLoading}
              onBack={backToOverview}
              onSelectNode={focusNodeAndLoad}
              onBeamToAgy={handleBeamSingleNode}
              onAbort={handleAbortNode}
              onDelete={handleDeleteNode}
              onRename={handleRenameNode}
              onRetry={handleRetryNode}
              onRetryWithModel={handleRetryWithModel}
              onForkNode={handleForkNode}
              onForkNativeToPi={handleForkNativeToPi}
              models={catalog}
              boards={boardsList.value}
              currentBoardId={meta?.boardId ?? ""}
              onOpenFile={(fileRef) =>
                handleOpenFile(fileRef, activeNode?.cwd || workspaceCwd)
              }
              onOpenExternal={handleOpenExternal}
              onNotify={(level, msg) => showToast(level, msg)}
              renderBrandIcon={renderBrandGlyph}
              renderBeamIcon={renderBeamGlyph}
            />
          </div>
        ) : (
          <div key="overview" class={`pi-view-pane${paneDirCls}`}>
            <OverviewView
              isWide={isWideOverview}
              canDockToAgy={canDock}
              models={catalog}
              onSelectNode={focusNodeAndLoad}
              onBeamToAgy={handleBeamSingleNode}
              onAbortNode={handleAbortNode}
              onDeleteNode={handleDeleteNode}
              onClearSettled={handleClearSettled}
              onOpenHistory={handleOpenHistory}
              onSwitchBoard={handleSwitchBoard}
              onDeleteBoard={handleDeleteBoard}
              onArchiveBoard={handleArchiveBoard}
              onCreateBoard={handleCreateBoard}
              onRenameBoard={handleRenameBoard}
              onPruneEmptyBoards={handlePruneEmptyBoards}
              onBindBoard={handleBindBoard}
              onUnbindBoard={handleUnbindBoard}
              onRefreshConversations={handleRefreshAgyConversations}
              onHideConversation={handleHideAgyConversation}
              onRestoreHidden={handleRestoreAgyConversations}
              onForkNode={handleForkNode}
              onForkNativeToPi={handleForkNativeToPi}
              onRetryWithModel={handleRetryWithModel}
              onOpenGlobal={handleOpenGlobalSynced}
              onQuickCommand={handleQuickCommand}
              onOpenFile={handleOpenFile}
            />
          </div>
        )}
      </main>

      {!inMasterDetail && !inGlobal && !viewingNativeDetail ? composerEl : null}

      <HistorySheet
        open={showHistory}
        isWide={isWideHistory}
        sessions={historySessions}
        loading={historyLoading}
        preview={historyPreview}
        previewLoading={previewLoading}
        workspaceCwd={workspaceCwd}
        currentBoundConversationId={meta?.boundConversationId ?? null}
        onClose={handleCloseHistory}
        onSearch={(q) => void fetchHistory(q)}
        onSelectPreview={handleSelectHistoryPreview}
        onPull={handlePullHistory}
        onRestoreNative={handleRestoreNativeItem}
        onClearNativeHistory={(target) => void handleClearNativeHistory(target)}
        onRestoreNativeHistory={(target) => void handleRestoreNativeHistory(target)}
        onJumpToNode={handleJumpToNodeFromHistory}
        onDeleteSession={handleDeleteHistory}
        onTriggerLogin={handleTriggerLogin}
        renderBrandIcon={renderBrandGlyph}
      />

      {toast ? (
        <div
          key={toast.id}
          class={`pi-toast is-${toast.level}${toast.exiting ? " is-exiting" : ""}`}
          role="status"
          aria-live="polite"
          onMouseEnter={pauseToastTimer}
          onMouseLeave={resumeToastTimer}
          onClick={dismissToast}
        >
          <span class="pi-toast-dot" aria-hidden="true" />
          <span class="pi-toast-text">{toast.message}</span>
          {toast.actionLabel && toast.onAction ? (
            <button
              type="button"
              class="pi-toast-action"
              onClick={(e) => {
                e.stopPropagation();
                const fn = toast.onAction;
                dismissToast();
                fn?.();
              }}
            >
              {toast.actionLabel}
            </button>
          ) : null}
        </div>
      ) : null}
      <HoverTip />
    </div>
  );
}

const root = document.getElementById("app");
if (root) {
  render(<App />, root);
}
