use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use crate::domain::{BoardEvent, UiEventsResponse};

/// Default bounded ring log capacity for buffered board events.
pub const DEFAULT_RING_CAPACITY: usize = 2048;

/// Default coalescing window for consecutive matching `BoardEvent::ItemDelta` events.
pub const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(20);

/// Maximum long-poll wait duration permitted by `poll_events`.
pub const MAX_WAIT_MS: u64 = 25_000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeltaKey {
    board_id: String,
    node_id: String,
    item_id: String,
    block_index: usize,
    field: String,
}

impl DeltaKey {
    fn from_event(event: &BoardEvent) -> Option<Self> {
        match event {
            BoardEvent::ItemDelta {
                board_id,
                node_id,
                item_id,
                block_index,
                field,
                ..
            } => Some(Self {
                board_id: board_id.clone(),
                node_id: node_id.clone(),
                item_id: item_id.clone(),
                block_index: *block_index,
                field: field.clone(),
            }),
            _ => None,
        }
    }
}

struct PendingDelta {
    key: DeltaKey,
    event: BoardEvent,
    flush_at: Instant,
    generation: u64,
}

struct EventHubInner {
    capacity: usize,
    coalesce_window: Duration,
    last_seq: u64,
    ring: VecDeque<(u64, BoardEvent)>,
    pending: Option<PendingDelta>,
    pending_gen: u64,
}

impl EventHubInner {
    fn new(capacity: usize, coalesce_window: Duration) -> Self {
        Self {
            capacity: capacity.max(1),
            coalesce_window,
            last_seq: 0,
            ring: VecDeque::with_capacity(capacity.min(256)),
            pending: None,
            pending_gen: 0,
        }
    }

    fn commit_event(&mut self, event: BoardEvent) -> u64 {
        self.last_seq = self.last_seq.saturating_add(1);
        let seq = self.last_seq;
        if self.ring.len() >= self.capacity {
            self.ring.pop_front();
        }
        self.ring.push_back((seq, event));
        seq
    }

    fn flush_pending(&mut self) -> Option<u64> {
        let pending = self.pending.take()?;
        Some(self.commit_event(pending.event))
    }

    fn flush_if_expired(&mut self, now: Instant) -> Option<u64> {
        if self.pending.as_ref().is_some_and(|p| now >= p.flush_at) {
            self.flush_pending()
        } else {
            None
        }
    }

    fn collect_since(&self, board_id: Option<&str>, cursor: u64) -> CollectResult {
        let min_valid_cursor = match self.ring.front() {
            Some((oldest, _)) => oldest.saturating_sub(1),
            None => self.last_seq,
        };

        if cursor > self.last_seq || cursor < min_valid_cursor {
            return CollectResult::Reset {
                head_cursor: self.last_seq,
            };
        }

        let mut events = Vec::new();
        let mut effective_board_id = board_id.map(str::to_string);

        for (seq, ev) in &self.ring {
            if *seq <= cursor {
                continue;
            }
            if event_matches_board(ev, effective_board_id.as_deref()) {
                if let BoardEvent::BoardRebound {
                    old_board_id,
                    new_board_id,
                    ..
                } = ev
                {
                    if effective_board_id.as_deref() == Some(old_board_id.as_str()) {
                        effective_board_id = Some(new_board_id.clone());
                    }
                }
                events.push(ev.clone());
            }
        }

        CollectResult::Events {
            head_cursor: self.last_seq,
            effective_board_id: effective_board_id.unwrap_or_default(),
            events,
        }
    }
}

enum CollectResult {
    Reset {
        head_cursor: u64,
    },
    Events {
        head_cursor: u64,
        effective_board_id: String,
        events: Vec<BoardEvent>,
    },
}

/// RAII guard tracking an active side-pane `ui_events` long-poll connection.
pub struct PanelPollerGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for PanelPollerGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Async event broker combining a bounded monotonic ring log, `tokio::sync::broadcast`
/// wakeup notifications, and 20ms coalescing for consecutive matching `ItemDelta` events.
pub struct EventHub {
    inner: Arc<Mutex<EventHubInner>>,
    tx: broadcast::Sender<u64>,
    panel_pollers: Arc<AtomicUsize>,
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventHub {
    pub fn new() -> Self {
        Self::with_config(DEFAULT_RING_CAPACITY, DEFAULT_COALESCE_WINDOW)
    }

    pub fn with_config(capacity: usize, coalesce_window: Duration) -> Self {
        let (tx, _rx) = broadcast::channel(512);
        Self {
            inner: Arc::new(Mutex::new(EventHubInner::new(capacity, coalesce_window))),
            tx,
            panel_pollers: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn enter_panel_poller(&self) -> PanelPollerGuard {
        self.panel_pollers.fetch_add(1, Ordering::Relaxed);
        PanelPollerGuard {
            counter: Arc::clone(&self.panel_pollers),
        }
    }

    pub fn has_live_panel_poller(&self) -> bool {
        self.panel_pollers.load(Ordering::Relaxed) > 0
    }

    /// Publishes an event onto the broker and returns its assigned (or prospective coalesced)
    /// monotonic sequence cursor starting at `1`.
    ///
    /// Consecutive `BoardEvent::ItemDelta` events matching `(board_id, node_id, item_id,
    /// block_index, field)` within the coalescing window are merged by concatenating `delta`.
    /// Any non-delta event or different delta key immediately flushes any buffered delta first
    /// so strict event ordering is always preserved.
    pub fn publish(&self, event: BoardEvent) -> u64 {
        let now = Instant::now();
        let mut notify_seq: Option<u64> = None;
        let mut schedule_flush: Option<(u64, Duration)> = None;

        let assigned_seq = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());

            // Flush any expired pending delta first.
            if let Some(seq) = guard.flush_if_expired(now) {
                notify_seq = Some(seq);
            }

            let window = guard.coalesce_window;
            if window > Duration::ZERO {
                if let Some(key) = DeltaKey::from_event(&event) {
                    if let Some(pending) = guard.pending.as_mut() {
                        if pending.key == key {
                            if let (
                                BoardEvent::ItemDelta {
                                    delta: existing_delta,
                                    revision: existing_rev,
                                    ..
                                },
                                BoardEvent::ItemDelta {
                                    delta: incoming_delta,
                                    revision: incoming_rev,
                                    ..
                                },
                            ) = (&mut pending.event, event)
                            {
                                existing_delta.push_str(&incoming_delta);
                                *existing_rev = incoming_rev;
                            }
                            let prospective = guard.last_seq.saturating_add(1);
                            drop(guard);
                            if let Some(seq) = notify_seq {
                                let _ = self.tx.send(seq);
                            }
                            return prospective;
                        }
                    }

                    // Different delta key: flush prior pending delta before buffering this one.
                    if let Some(seq) = guard.flush_pending() {
                        notify_seq = Some(seq);
                    }

                    guard.pending_gen = guard.pending_gen.saturating_add(1);
                    let generation = guard.pending_gen;
                    guard.pending = Some(PendingDelta {
                        key,
                        event,
                        flush_at: now + window,
                        generation,
                    });
                    schedule_flush = Some((generation, window));
                    guard.last_seq.saturating_add(1)
                } else {
                    // Non-delta event: flush prior pending delta first to preserve ordering.
                    let _ = guard.flush_pending();
                    let seq = guard.commit_event(event);
                    notify_seq = Some(seq);
                    seq
                }
            } else {
                let _ = guard.flush_pending();
                let seq = guard.commit_event(event);
                notify_seq = Some(seq);
                seq
            }
        };

        if let Some(seq) = notify_seq {
            let _ = self.tx.send(seq);
        }

        if let Some((target_gen, sleep_dur)) = schedule_flush {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let inner = Arc::clone(&self.inner);
                let tx = self.tx.clone();
                handle.spawn(async move {
                    tokio::time::sleep(sleep_dur).await;
                    let flushed_seq = {
                        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                        if guard
                            .pending
                            .as_ref()
                            .is_some_and(|p| p.generation == target_gen)
                        {
                            guard.flush_pending()
                        } else {
                            None
                        }
                    };
                    if let Some(seq) = flushed_seq {
                        let _ = tx.send(seq);
                    }
                });
            }
        }

        assigned_seq
    }

    /// Publishes a batch of events in order, returning the last assigned sequence number (or
    /// `current_cursor()` if the batch is empty).
    pub fn publish_all(&self, events: impl IntoIterator<Item = BoardEvent>) -> u64 {
        let mut last = None;
        for ev in events {
            last = Some(self.publish(ev));
        }
        last.unwrap_or_else(|| self.current_cursor())
    }

    /// Immediately flushes any buffered coalesced delta into the ring log.
    pub fn flush(&self) -> Option<u64> {
        let flushed = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.flush_pending()
        };
        if let Some(seq) = flushed {
            let _ = self.tx.send(seq);
        }
        flushed
    }

    /// Returns the latest committed monotonic cursor (`0` when no events have been committed).
    pub fn current_cursor(&self) -> u64 {
        let now = Instant::now();
        let (cursor, flushed) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let flushed = guard.flush_if_expired(now);
            (guard.last_seq, flushed)
        };
        if let Some(seq) = flushed {
            let _ = self.tx.send(seq);
        }
        cursor
    }

    /// Returns buffered events matching `board_id` (plus global events) after `cursor`, or
    /// waits asynchronously up to `wait_ms.min(25_000)` for new matching events.
    ///
    /// Sets `reset: true` if `cursor` fell behind the bounded ring tail or exceeds the head.
    pub async fn poll_events(
        &self,
        board_id: Option<&str>,
        cursor: u64,
        wait_ms: u64,
    ) -> UiEventsResponse {
        let clamped_wait = Duration::from_millis(wait_ms.min(MAX_WAIT_MS));
        let deadline = tokio::time::Instant::now() + clamped_wait;
        let mut scan_cursor = cursor;
        let board_label = board_id.unwrap_or("").to_string();

        loop {
            // Subscribe BEFORE reading ring state so no notification is missed between checks.
            let mut rx = self.tx.subscribe();

            let (collected, flushed_seq) = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let flushed_seq = guard.flush_if_expired(Instant::now());
                let collected = guard.collect_since(board_id, scan_cursor);
                (collected, flushed_seq)
            };
            if let Some(seq) = flushed_seq {
                let _ = self.tx.send(seq);
            }

            match collected {
                CollectResult::Reset { head_cursor } => {
                    return UiEventsResponse {
                        board_id: board_label,
                        cursor: head_cursor,
                        reset: true,
                        events: Vec::new(),
                    };
                }
                CollectResult::Events {
                    head_cursor,
                    effective_board_id,
                    events,
                } => {
                    if !events.is_empty() {
                        return UiEventsResponse {
                            board_id: effective_board_id,
                            cursor: head_cursor,
                            reset: false,
                            events,
                        };
                    }
                    // Advance scan cursor past non-matching events already in the ring.
                    scan_cursor = head_cursor;

                    let now = tokio::time::Instant::now();
                    if wait_ms == 0 || now >= deadline {
                        return UiEventsResponse {
                            board_id: board_label,
                            cursor: head_cursor,
                            reset: false,
                            events: Vec::new(),
                        };
                    }

                    let remaining = deadline.saturating_duration_since(now);
                    match tokio::time::timeout(remaining, rx.recv()).await {
                        Ok(Ok(_seq)) => continue,
                        Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                        Ok(Err(broadcast::error::RecvError::Closed)) => {
                            return UiEventsResponse {
                                board_id: board_label,
                                cursor: self.current_cursor(),
                                reset: false,
                                events: Vec::new(),
                            };
                        }
                        Err(_elapsed) => {
                            // Final expired-delta check before returning empty on timeout.
                            let final_collected = {
                                let mut guard =
                                    self.inner.lock().unwrap_or_else(|e| e.into_inner());
                                let _ = guard.flush_if_expired(Instant::now());
                                guard.collect_since(board_id, scan_cursor)
                            };
                            return match final_collected {
                                CollectResult::Reset { head_cursor } => UiEventsResponse {
                                    board_id: board_label,
                                    cursor: head_cursor,
                                    reset: true,
                                    events: Vec::new(),
                                },
                                CollectResult::Events {
                                    head_cursor,
                                    effective_board_id,
                                    events,
                                } => UiEventsResponse {
                                    board_id: if events.is_empty() {
                                        board_label
                                    } else {
                                        effective_board_id
                                    },
                                    cursor: head_cursor,
                                    reset: false,
                                    events,
                                },
                            };
                        }
                    }
                }
            }
        }
    }
}

fn event_matches_board(event: &BoardEvent, filter_board_id: Option<&str>) -> bool {
    let Some(target) = filter_board_id else {
        return true;
    };
    match event {
        BoardEvent::BoardSnapshot { snapshot } => snapshot.board_id == target,
        BoardEvent::BoardRebound {
            old_board_id,
            new_board_id,
            ..
        } => old_board_id == target || new_board_id == target,
        BoardEvent::NodeUpsert { board_id, .. }
        | BoardEvent::NodeRemoved { board_id, .. }
        | BoardEvent::ItemUpsert { board_id, .. }
        | BoardEvent::ItemDelta { board_id, .. }
        | BoardEvent::QueueUpdated { board_id, .. }
        | BoardEvent::PeerEdgeUpsert { board_id, .. } => board_id == target,
        BoardEvent::BeamPulse { pulse } => pulse.board_id == target,
        BoardEvent::CatalogUpdated { .. }
        | BoardEvent::AuthState { .. }
        | BoardEvent::BoardsUpdated { .. }
        | BoardEvent::AgyConversationsUpdated { .. }
        | BoardEvent::FocusNode { .. } => true,
        BoardEvent::Notice { board_id, .. } => {
            board_id.is_none() || board_id.as_deref() == Some(target)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{BoardSnapshot, ModelCatalogEntry, ProviderBrand};

    fn make_delta(board_id: &str, item_id: &str, field: &str, delta: &str, rev: u64) -> BoardEvent {
        BoardEvent::ItemDelta {
            board_id: board_id.to_string(),
            node_id: "node-1".to_string(),
            item_id: item_id.to_string(),
            block_index: 0,
            field: field.to_string(),
            delta: delta.to_string(),
            revision: rev,
        }
    }

    #[tokio::test]
    async fn coalesces_consecutive_deltas_within_20ms_window() {
        let hub = Arc::new(EventHub::with_config(64, Duration::from_millis(20)));
        hub.publish(make_delta("b1", "it1", "text", "Hel", 1));
        hub.publish(make_delta("b1", "it1", "text", "lo ", 2));
        hub.publish(make_delta("b1", "it1", "text", "world!", 3));

        let resp = hub.poll_events(Some("b1"), 0, 200).await;
        assert!(!resp.reset);
        assert_eq!(resp.cursor, 1);
        assert_eq!(resp.events.len(), 1);
        match &resp.events[0] {
            BoardEvent::ItemDelta {
                delta, revision, ..
            } => {
                assert_eq!(delta, "Hello world!");
                assert_eq!(*revision, 3);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn preserves_ordering_when_non_delta_or_different_key_interleaves() {
        let hub = EventHub::with_config(64, Duration::from_millis(40));
        hub.publish(make_delta("b1", "it1", "text", "A", 1));
        hub.publish(make_delta("b1", "it1", "text", "B", 2));
        hub.publish(make_delta("b1", "it1", "thinking", "T1", 3));
        hub.publish(make_delta("b1", "it1", "thinking", "T2", 4));
        hub.publish(BoardEvent::Notice {
            board_id: Some("b1".to_string()),
            level: "info".to_string(),
            message: "done".to_string(),
        });

        let resp = hub.poll_events(Some("b1"), 0, 0).await;
        assert!(!resp.reset);
        assert_eq!(resp.cursor, 3);
        assert_eq!(resp.events.len(), 3);

        match &resp.events[0] {
            BoardEvent::ItemDelta { field, delta, .. } => {
                assert_eq!(field, "text");
                assert_eq!(delta, "AB");
            }
            other => panic!("expected first coalesced text delta, got {other:?}"),
        }
        match &resp.events[1] {
            BoardEvent::ItemDelta { field, delta, .. } => {
                assert_eq!(field, "thinking");
                assert_eq!(delta, "T1T2");
            }
            other => panic!("expected second coalesced thinking delta, got {other:?}"),
        }
        match &resp.events[2] {
            BoardEvent::Notice { message, .. } => assert_eq!(message, "done"),
            other => panic!("expected notice third, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn sets_reset_true_when_cursor_lags_behind_ring_tail() {
        let hub = EventHub::with_config(4, Duration::ZERO);
        for i in 1..=7 {
            hub.publish(BoardEvent::Notice {
                board_id: Some("b1".to_string()),
                level: "info".to_string(),
                message: format!("m{i}"),
            });
        }
        // Ring holds seq 4..=7, so min_valid_cursor is 3.
        let lagged = hub.poll_events(Some("b1"), 2, 0).await;
        assert!(lagged.reset);
        assert_eq!(lagged.cursor, 7);
        assert!(lagged.events.is_empty());

        // Cursor 3 is exact boundary: receives seq 4..=7 without reset.
        let exact = hub.poll_events(Some("b1"), 3, 0).await;
        assert!(!exact.reset);
        assert_eq!(exact.cursor, 7);
        assert_eq!(exact.events.len(), 4);

        // Cursor ahead of head triggers reset.
        let ahead = hub.poll_events(Some("b1"), 99, 0).await;
        assert!(ahead.reset);
        assert_eq!(ahead.cursor, 7);
    }

    #[tokio::test]
    async fn filters_by_board_and_delivers_global_and_rebound_events() {
        let hub = Arc::new(EventHub::with_config(32, Duration::ZERO));
        hub.publish(BoardEvent::Notice {
            board_id: Some("other-board".to_string()),
            level: "info".to_string(),
            message: "ignore".to_string(),
        });
        hub.publish(BoardEvent::Notice {
            board_id: None,
            level: "warning".to_string(),
            message: "global".to_string(),
        });
        hub.publish(BoardEvent::CatalogUpdated {
            models: vec![ModelCatalogEntry {
                id: "openai/gpt-5".to_string(),
                provider: "openai".to_string(),
                model_id: "gpt-5".to_string(),
                label: "gpt-5".to_string(),
                brand: ProviderBrand::Openai,
                family_slug: "gpt".to_string(),
                pinned: true,
                is_default: true,
                reasoning: true,
                default_thinking: None,
                supported_thinking: vec![],
                context_window: None,
            }],
        });
        let snapshot = BoardSnapshot {
            board_id: "conv-1".to_string(),
            workspace_cwd: "/tmp".to_string(),
            pending: false,
            title: "Board".to_string(),
            nodes: vec![],
            edges: vec![],
            created_at: 1,
            updated_at: 1,
            revision: 1,
            hidden_native_count: 0,
            bound_conversation_id: None,
            bound_conversation_title: None,
            title_source: crate::domain::BoardTitleSource::Default,
            bound_conversation_stale: false,
            bound_conversation_state: crate::domain::BoundConversationState::Unknown,
            archived: false,
            archived_at: None,
            archive_reason: None,
        };
        hub.publish(BoardEvent::BoardRebound {
            old_board_id: "pending-1".to_string(),
            new_board_id: "conv-1".to_string(),
            snapshot,
        });

        let resp = hub.poll_events(Some("pending-1"), 0, 0).await;
        assert!(!resp.reset);
        assert_eq!(resp.board_id, "conv-1");
        assert_eq!(resp.events.len(), 3);
        assert!(matches!(resp.events[0], BoardEvent::Notice { board_id: None, .. }));
        assert!(matches!(resp.events[1], BoardEvent::CatalogUpdated { .. }));
        assert!(matches!(resp.events[2], BoardEvent::BoardRebound { .. }));
    }

    #[tokio::test]
    async fn long_poll_wakes_immediately_on_matching_event() {
        let hub = Arc::new(EventHub::with_config(32, Duration::ZERO));
        let hub_bg = Arc::clone(&hub);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            hub_bg.publish(BoardEvent::Notice {
                board_id: Some("b2".to_string()),
                level: "info".to_string(),
                message: "other".to_string(),
            });
            tokio::time::sleep(Duration::from_millis(20)).await;
            hub_bg.publish(BoardEvent::Notice {
                board_id: Some("b1".to_string()),
                level: "info".to_string(),
                message: "wake".to_string(),
            });
        });

        let started = Instant::now();
        let resp = hub.poll_events(Some("b1"), 0, 2000).await;
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(resp.events.len(), 1);
        match &resp.events[0] {
            BoardEvent::Notice { message, .. } => assert_eq!(message, "wake"),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn boards_updated_is_delivered_across_different_board_filters() {
        let hub = Arc::new(EventHub::with_config(32, Duration::ZERO));
        hub.publish(BoardEvent::BoardsUpdated {
            boards: vec![],
            active_board_id: Some("board-paper".to_string()),
            active_board_title: Some("Paper".to_string()),
        });

        let resp = hub.poll_events(Some("board-old"), 0, 0).await;
        assert!(!resp.reset);
        assert_eq!(resp.events.len(), 1);
        match &resp.events[0] {
            BoardEvent::BoardsUpdated {
                active_board_id,
                active_board_title,
                ..
            } => {
                assert_eq!(active_board_id.as_deref(), Some("board-paper"));
                assert_eq!(active_board_title.as_deref(), Some("Paper"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
