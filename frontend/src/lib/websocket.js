import { get } from 'svelte/store';
import { logEnrichment } from './enrichmentLog.js';
import { createConnectionLog } from './connectionLog.js';
import { confirmCardReceived, reviewRevision } from './stores.js';
import { activeHistoryItemId, sessionState, pendingCards, connected, ankiStatus, enhancementQueue, syncPositionFromSessionState, isSeekLocked, isPlayLocked, applySubtitlePayload, applyAudioTracksPayload, showErrorToast, flashEnhancementSuccess, forceResync } from './stores.js';

let ws = null;
let reconnectTimer = null;
let lastMessageAt = 0;
let resyncWatchdog = null;
let connectionLog = null;

export function connectWebSocket() {
  if (ws && ws.readyState === WebSocket.OPEN) return;

  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = `${proto}//${location.host}/ws`;
  const diagnostics = createConnectionLog('website', url);
  connectionLog = diagnostics;
  try { ws = new WebSocket(url); }
  catch (error) { diagnostics.error(error); throw error; }
  const socket = ws;

  ws.onopen = () => {
    connected.set(true);
    diagnostics.opened();
    if (reconnectTimer) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
  };

  ws.onclose = event => {
    diagnostics.closed(event);
    connected.set(false);
    ankiStatus.set({ state: 'unknown', message: null });
    enhancementQueue.set([]);
    // Drop the stale playback clock so the fresh `init` snapshot re-anchors cleanly.
    forceResync();
    diagnostics.event('reconnect_scheduled', { retry_in_ms: 2000, reason: 'socket_closed' });
    reconnectTimer = setTimeout(connectWebSocket, 2000);
  };

  ws.onerror = (e) => {
    diagnostics.error(e, socket.readyState);
  };

  ws.onmessage = (event) => {
    lastMessageAt = Date.now();
    try {
      const msg = JSON.parse(event.data);
      diagnostics.message(msg);
      handleMessage(msg);
    } catch (e) {
      diagnostics.event('message_processing_failed', { message: e.message }, 'warn');
    }
  };
}

/** Tear down the current socket and reconnect immediately, skipping the backoff timer. */
function reconnectNow(reason = 'requested') {
  connectionLog?.event('reconnect_requested', { reason });
  if (reconnectTimer) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
  if (ws) {
    // Detach handlers so the imminent close doesn't schedule a duplicate reconnect.
    ws.onclose = null;
    ws.onerror = null;
    try { ws.close(); } catch (_) { /* ignore */ }
    ws = null;
  }
  connectWebSocket();
}

/**
 * Called when the page returns to the foreground (e.g. mobile tab resumed).
 * Mobile browsers freeze timers and can leave the WebSocket in a "zombie" state
 * that no longer delivers messages, so the local playback clock drifts out of
 * sync. Re-anchor on the next server snapshot and revive the socket if needed.
 */
export function resyncFromBackground() {
  // Re-anchor to whatever the server reports next, discarding drifted projection.
  forceResync();

  // Dead or closing socket: reconnect right away instead of waiting out the backoff.
  if (!ws || ws.readyState === WebSocket.CLOSING || ws.readyState === WebSocket.CLOSED) {
    reconnectNow('socket_unavailable_on_resume');
    return;
  }

  // Socket claims to be open. It may be a zombie after backgrounding — watch for a
  // fresh message and force a reconnect if none arrives shortly (the server pushes
  // state every 50ms while connected).
  if (ws.readyState === WebSocket.OPEN) {
    const seenAt = lastMessageAt;
    clearTimeout(resyncWatchdog);
    resyncWatchdog = setTimeout(() => {
      if (lastMessageAt === seenAt) {
        reconnectNow('no_messages_within_1500ms_of_resume');
      }
    }, 1500);
  }
}

export function handleMessage(msg) {
  if (msg.anki_status) {
    ankiStatus.set(msg.anki_status);
  }
  if (Object.prototype.hasOwnProperty.call(msg, 'enhancement_queue')) {
    enhancementQueue.set(msg.enhancement_queue || []);
  }

  switch (msg.type) {
    case 'init':
      reviewRevision.update(n => n + 1);
    case 'full_update':
      if (Array.isArray(msg.pending_cards)) pendingCards.set(msg.pending_cards);
      if (msg.state) {
        sessionState.set(msg.state);
        syncPositionFromSessionState(msg.state);
      }
      if (msg.subtitles && !get(activeHistoryItemId)) {
        applySubtitlePayload(msg.subtitles);
      }
      if (msg.audio_tracks) {
        applyAudioTracksPayload(msg.audio_tracks);
      }
      break;

    case 'position':
      if (msg.state) {
        const cur = get(sessionState);
        if (
          cur.active_session_id !== msg.state.active_session_id
          || cur.now_playing?.history_id !== msg.state.now_playing?.history_id
        ) {
          // Commands and the projected clock belong to one device and item.
          forceResync();
        }
        // During a play-lock, preserve the optimistic is_paused value
        if (isPlayLocked() && msg.state.now_playing) {
          if (cur.now_playing) {
            msg.state.now_playing.is_paused = cur.now_playing.is_paused;
          }
        }
        sessionState.set(msg.state);

        // During a seek-lock, don't overwrite position or activeLineIndex
        // so rapid remote-control clicks accumulate correctly.
        if (!isSeekLocked()) {
          syncPositionFromSessionState(msg.state);
        }
      }
      break;

    case 'new_card':
      if (msg.new_card) {
        logEnrichment(msg.new_card.event.note_id, 'received');
        confirmCardReceived(msg.new_card.event.note_id);
        reviewRevision.update(n => n + 1);
        pendingCards.update(cards => {
          if (msg.new_card.source === 'mining_history') return cards;
          const noteId = msg.new_card.event.note_id;
          if (cards.some(c => c.event.note_id === noteId)) {
            return cards.map(c => c.event.note_id === noteId ? msg.new_card : c);
          }
          // Mirror the server-side intake bound. If a burst arrives while this
          // tab is open, do not let already-evicted cards accumulate locally.
          return [...cards, msg.new_card].slice(-10);
        });
      }
      break;

    case 'review_saved':
      if (msg.dismiss) pendingCards.update(cards => cards.filter(c => c.event.note_id !== msg.note_id));
      reviewRevision.update(n => n + 1);
      break;

    case 'enhancement_result':
      if (msg.enhancement_result) {
        const r = msg.enhancement_result;
        reviewRevision.update(n => n + 1);
        if (r.success && !r.defaults_applied) pendingCards.update(cards => cards.filter(c => c.event.note_id !== r.note_id));
        console.log('[WS] enhancement_result:', r);
        if (r.success) {
          // No toast — just a brief checkmark next to the connection status.
          flashEnhancementSuccess();
        } else {
          showErrorToast(r.message);
        }
      }
      break;

    case 'remote_result':
      if (msg.remote_result && !msg.remote_result.success) {
        console.warn('[WS] remote_result error:', msg.remote_result);
        showErrorToast(msg.remote_result.error || 'Remote control command failed');
      }
      break;
  }
}

export function disconnect() {
  connectionLog?.event('connection_stopped', { reason: 'client_disconnected' });
  if (ws) {
    ws.close();
    ws = null;
  }
  enhancementQueue.set([]);
  if (reconnectTimer) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
  if (resyncWatchdog) {
    clearTimeout(resyncWatchdog);
    resyncWatchdog = null;
  }
}
