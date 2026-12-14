import { requestJson as api } from '#runtime';
import { showErrorToast, pendingCards } from './stores.js';

export async function getState() {
  return api('/api/state');
}

export async function getSessions() {
  return api('/api/sessions');
}

export async function selectSession(sessionId) {
  return api('/api/sessions/select', {
    method: 'POST',
    body: JSON.stringify({ session_id: sessionId }),
  });
}

export async function getSubtitles() {
  return api('/api/subtitles');
}

export async function selectSubtitleTrack(candidateId = null) {
  const body = { candidate_id: candidateId };
  return api('/api/subtitles/select', {
    method: 'POST',
    body: JSON.stringify(body),
  });
}

/**
 * Adjust the subtitle timing offset.
 * Pass `deltaMs` to nudge by a relative amount, or `offsetMs` for an absolute value.
 * `historyId` targets a specific past item; defaults to the active session.
 *
 * @param {{ offsetMs?: number, deltaMs?: number, historyId?: string|null }} args
 */
export async function setSubtitleOffset({ offsetMs = null, deltaMs = null, historyId = null } = {}) {
  const body = {};
  if (offsetMs != null) body.offset_ms = offsetMs;
  if (deltaMs != null) body.delta_ms = deltaMs;
  if (historyId) body.history_id = historyId;
  return api('/api/subtitles/offset', {
    method: 'POST',
    body: JSON.stringify(body),
  });
}

export async function enrichCard({
  noteId,
  sentence,
  translation = null,
  startMs,
  endMs,
  generateAvif = true,
  itemId = null,
  matchedLineIndex = null,
  includedLineFirst = null,
  includedLineLast = null,
  reuseAssetsFromNoteId = null,
  confirmReview = false,
  grouping = null,
  watchEncounters = false,
}) {
  const body = {
    note_id: noteId,
    sentence,
    start_ms: startMs,
    end_ms: endMs,
    generate_avif: generateAvif,
    confirm_review: confirmReview,
    grouping,
    watch_encounters: watchEncounters,
  };
  if (translation != null) body.translation = translation;
  if (matchedLineIndex != null) body.matched_line_index = matchedLineIndex;
  if (includedLineFirst != null) body.included_line_first = includedLineFirst;
  if (includedLineLast != null) body.included_line_last = includedLineLast;
  if (itemId) body.item_id = itemId;
  if (reuseAssetsFromNoteId != null) body.reuse_assets_from_note_id = reuseAssetsFromNoteId;
  return api('/api/enrich', {
    method: 'POST',
    body: JSON.stringify(body),
  });
}

export async function skipEnrichment(noteId, deferReview = false) {
  return api('/api/enrich/skip', {
    method: 'POST',
    body: JSON.stringify({ note_id: noteId, defer_review: deferReview }),
  });
}

export async function getPendingEnrichments() {
  return api('/api/enrich/pending');
}

export async function getMinedHistory() {
  return api('/api/mined');
}

export const getReviewSessions = () => api('/api/review');
export const getReviewSession = (id) => id.startsWith('episode:')
  ? api(`/api/review/episodes/${encodeURIComponent(id.slice(8))}`)
  : api(`/api/review/${encodeURIComponent(id)}`);
export const getReviewSubtitles = (noteId) => api(`/api/review/notes/${noteId}/subtitles`);
export const getGrouping = noteId => api(`/api/review/notes/${noteId}/grouping`);
export const markCardReviewed = (noteId, reviewed, watchEncounters = false) => api(`/api/review/notes/${noteId}`, {
  method: 'PUT', body: JSON.stringify({ reviewed, watch_encounters: watchEncounters }),
});

export async function getDialogByNoteId(noteId) {
  return api(`/api/dialog/note/${noteId}`);
}

export async function getDialogByCardId(cardId) {
  return api(`/api/dialog/card/${cardId}`);
}

export async function getConfig() {
  return api('/api/config');
}

export const getKechimochiStatus = () => api('/api/kechimochi/status');
export const testKechimochiConnection = () => api('/api/kechimochi/test', { method: 'POST' });
export const syncKechimochi = () => api('/api/kechimochi/sync', { method: 'POST' });

/**
 * List the users available on each enabled media server for the per-server
 * allowlist. Connection settings must be saved first.
 * @returns {Promise<Array<{ server_kind: string, users: Array<{id: string, name: string}>, error?: string }>>}
 */
export async function getServerUsers() {
  return api('/api/users');
}

export async function getServerLibraries() {
  return api('/api/libraries');
}

export async function seekTo(positionMs) {
  return api('/api/seek', {
    method: 'POST',
    body: JSON.stringify({ position_ms: positionMs }),
  });
}

/**
 * Fire-and-forget seek. Returns immediately after sending.
 * Errors are reported asynchronously via WebSocket remote_result messages.
 */
export function fireSeek(positionMs) {
  seekTo(positionMs).catch(e => {
    console.warn('[fireSeek] network error:', e);
    showErrorToast('Seek request failed');
  });
}

/**
 * Toggle play/pause. Pass `paused` to force a specific state, or omit to toggle.
 * @param {boolean} [paused]
 */
export async function playPause(paused) {
  const body = {};
  if (paused !== undefined) body.paused = paused;
  return api('/api/play-pause', {
    method: 'POST',
    body: JSON.stringify(body),
  });
}

/**
 * Fire-and-forget play/pause. Returns immediately after sending.
 * Errors are reported asynchronously via WebSocket remote_result messages.
 * @param {boolean} [paused]
 */
export function firePlayPause(paused) {
  playPause(paused).catch(e => {
    console.warn('[firePlayPause] network error:', e);
    showErrorToast('Play/pause request failed');
  });
}

export async function previewAudio(startMs, endMs, itemId = null, noteId = null) {
  const body = { start_ms: startMs, end_ms: endMs };
  if (noteId != null) body.note_id = noteId;
  if (itemId) body.item_id = itemId;
  return api('/api/preview-audio', {
    method: 'POST',
    body: JSON.stringify(body),
  });
}

export async function previewScreenshot(timeMs, itemId = null) {
  const body = { time_ms: timeMs };
  if (itemId) body.item_id = itemId;
  return api('/api/preview-screenshot', {
    method: 'POST',
    body: JSON.stringify(body),
  });
}

export async function getHistory() {
  return api('/api/history');
}

export async function getHistorySubtitles(itemId) {
  return api(`/api/history/${itemId}/subtitles`);
}

export async function activateHistoryItem(itemId) {
  return api(`/api/history/${itemId}/activate`, { method: 'POST' });
}

export async function getSubtitleMatches(sentence, itemId = null) {
  const body = { sentence };
  if (itemId) body.item_id = itemId;
  return api('/api/subtitle/matches', {
    method: 'POST',
    body: JSON.stringify(body),
  });
}

export async function updateConfig(config) {
  return api('/api/config', {
    method: 'PUT',
    body: JSON.stringify(config),
  });
}

export async function testTadokuConnection() {
  return api('/api/tadoku/test', {
    method: 'POST',
  });
}

export async function refreshTadokuLogin() {
  return api('/api/tadoku/auth/refresh', { method: 'POST' });
}

export async function clearTadokuLogin() {
  return api('/api/tadoku/auth/clear', { method: 'POST' });
}

export async function getTadokuCandidates() {
  return api('/api/tadoku/candidates');
}

export async function updateTadokuCandidateTitle(historyId, title) {
  return api(`/api/tadoku/candidates/${encodeURIComponent(historyId)}`, {
    method: 'PUT',
    body: JSON.stringify({ title }),
  });
}

export async function syncTadokuCandidates(historyIds) {
  return api('/api/tadoku/sync', {
    method: 'POST',
    body: JSON.stringify({ history_ids: historyIds }),
  });
}

export async function declineTadokuCandidates(historyIds) {
  return api('/api/tadoku/decline', {
    method: 'POST',
    body: JSON.stringify({ history_ids: historyIds }),
  });
}

// === Audio track management ===

export async function getAudioTracks() {
  return api('/api/audio-tracks');
}

export async function selectAudioTrack(streamIndex) {
  return api('/api/audio-tracks/select', {
    method: 'POST',
    body: JSON.stringify({ stream_index: streamIndex }),
  });
}

export async function previewAudioTrack(streamIndex, itemId = null) {
  const body = { stream_index: streamIndex };
  if (itemId) body.item_id = itemId;
  return api('/api/audio-tracks/preview', {
    method: 'POST',
    body: JSON.stringify(body),
  });
}

// === Sequential enrichment queue ===
// Serializes enrichCard API calls so rapid confirms don't exhaust
// the browser's connection pool (which starves subsequent requests).
const _enrichQueue = [];
let _enrichDraining = false;

export function queueEnrichCard(payload, fallback = null) {
  _enrichQueue.push({ payload, fallback });
  console.log('[enrich-queue] Queued note', payload.noteId, `(${_enrichQueue.length} pending)`);
  _drainEnrichQueue();
}

async function _drainEnrichQueue() {
  if (_enrichDraining) return;
  _enrichDraining = true;
  while (_enrichQueue.length > 0) {
    const { payload, fallback } = _enrichQueue.shift();
    try {
      console.log('[enrich-queue] Sending note', payload.noteId);
      const result = await enrichCard(payload);
      console.log('[enrich-queue] Response for note', payload.noteId, result);
      if (!result.success) {
        throw new Error(result.error || 'Could not queue enhancement');
      }
    } catch (e) {
      if (fallback && fallback.source !== 'mining_history') {
        pendingCards.update(cards => [...cards.filter(c => c.event.note_id !== payload.noteId), { ...fallback, source: 'retry' }].slice(-10));
      }
      console.error('[enrich-queue] Error for note', payload.noteId, e);
      showErrorToast(e.message || 'Could not queue enhancement');
    }
  }
  _enrichDraining = false;
}
