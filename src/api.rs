pub(crate) mod encounters;
use crate::anki::{
    AnkiBeaconEvent, AnkiBeaconEventKind, AnkiClient, AnkiStatus, NewCardEvent,
    NewCardNotification, note_info_to_event,
};
use crate::config::{Config, MediaServerKind, TadokuConfig};
use crate::media;
use crate::media_server::{MediaLibrary, MediaServer, MediaUser, ServerMap};
use crate::mining::{
    AppDatabase, EnrichmentDialogState, EnrichmentSource, MiningHistoryEntry, MiningHistorySummary,
};
use crate::session::{
    HistoryEntry, SessionManager, SessionState, SubtitleCandidate, SubtitleSelectionMode,
    scoped_history_id,
};
use crate::subtitle::{SubtitleTrack, find_all_matching_lines, find_matching_line};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use futures_util::{FutureExt, SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{OnceCell, RwLock, Semaphore, broadcast, mpsc, watch};
use tracing::{Instrument, error, info, warn};

#[allow(unused_imports)]
use crate::anki::AnkiMedia;

/// Shared application state passed to handlers.
pub struct AppState {
    pub grouping_lock: tokio::sync::Mutex<()>,
    pub encounter_refresh: tokio::sync::Notify,
    pub companion_events: crate::companion::EventLog,
    pub config: Arc<RwLock<Config>>,
    pub db: Arc<AppDatabase>,
    pub kechimochi_sync: Arc<crate::kechimochi::SyncService>,
    pub session_manager: Arc<SessionManager>,
    pub servers: Arc<RwLock<ServerMap>>,
    pub anki_client: Arc<RwLock<Arc<AnkiClient>>>,
    pub anki_status: Arc<RwLock<AnkiStatus>>,
    pub anki_event_tx: mpsc::Sender<AnkiBeaconEvent>,
    pub enhancement_queue: Arc<RwLock<Vec<EnhancementQueueItem>>>,
    pub enhancement_tx: mpsc::Sender<EnhancementJob>,
    pub reusable_assets: Arc<RwLock<HashMap<i64, ReusableAssets>>>,
    pub audio_cache: Arc<media::audio_cache::AudioCache>,
    pub pending_review_saves: RwLock<HashMap<i64, Arc<PendingReviewSave>>>,
    pub session_rx: watch::Receiver<SessionState>,
    pub new_card_tx: broadcast::Sender<EnrichmentDialogState>,
    pub subtitles: Arc<RwLock<Option<SubtitleTrack>>>,
    pub native_subtitles: Arc<RwLock<Option<SubtitleTrack>>>,
    pub subtitle_candidates: Arc<RwLock<Vec<SubtitleCandidate>>>,
    pub subtitle_history: Arc<RwLock<HashMap<String, SubtitleTrack>>>,
    pub history: Arc<RwLock<HashMap<String, HistoryEntry>>>,
    /// A history item deliberately opened for mining. This is separate from
    /// persisted subtitle history so unrelated Anki cards are never matched by
    /// scanning every episode Nagare has previously seen.
    pub active_history_context: Arc<RwLock<Option<ActiveHistoryContext>>>,
    /// Card-id lookups are optional metadata. Keep a burst of new notes from
    /// spawning an unbounded number of AnkiConnect requests.
    pub card_lookup_semaphore: Arc<Semaphore>,
    /// Queue of pending enrichment requests from the frontend.
    pub pending_enrichments: Arc<RwLock<Vec<EnrichmentDialogState>>>,
    /// Broadcast channel for enhancement job results (success/failure).
    pub enhancement_result_tx: broadcast::Sender<EnhancementResult>,
    pub review_saved_tx: broadcast::Sender<(i64, bool)>,
    /// Broadcast channel for remote control results (seek/play/pause).
    pub remote_result_tx: broadcast::Sender<RemoteControlResult>,
    /// Audio tracks for the current media item.
    pub audio_tracks: Arc<RwLock<Vec<crate::session::AudioTrack>>>,
    /// The currently selected audio stream index (absolute).
    pub selected_audio_track: Arc<RwLock<Option<u32>>>,
    /// How the audio track was resolved.
    pub audio_track_resolution: Arc<RwLock<crate::session::AudioTrackResolution>>,
}

pub fn create_router(state: Arc<AppState>) -> Router {
    Router::new()
        .merge(crate::word_mining::router())
        .merge(crate::database_admin::router())
        .route("/api/companion", get(crate::companion::snapshot))
        .route("/api/state", get(get_state))
        .route("/api/sessions", get(get_sessions))
        .route("/api/sessions/select", post(select_session))
        .route("/api/subtitles", get(get_subtitles))
        .route("/api/subtitles/select", post(select_subtitle_track))
        .route("/api/subtitles/offset", post(set_subtitle_offset))
        .route("/api/history", get(get_history))
        .route(
            "/api/history/{item_id}/subtitles",
            get(get_history_subtitles),
        )
        .route(
            "/api/history/{item_id}/activate",
            post(activate_history_item),
        )
        .route("/api/mined", get(get_mined_history))
        .route("/api/review", get(get_review_sessions))
        .route("/api/review/unconfirmed", get(get_unconfirmed_cards))
        .route("/api/review/episodes/{history_id}", get(get_episode_cards))
        .route(
            "/api/review/notes/{note_id}/subtitles",
            get(get_review_subtitles),
        )
        .route("/api/review/{session_id}", get(get_review_session))
        .route("/api/review/notes/{note_id}", put(set_reviewed))
        .route("/api/review/notes/{note_id}/grouping", get(get_grouping))
        .route("/api/dialog/note/{note_id}", get(get_dialog_by_note_id))
        .route("/api/dialog/card/{card_id}", get(get_dialog_by_card_id))
        .route("/api/enrich", post(enrich_card))
        .route("/api/enrich/skip", post(skip_enrichment))
        .route("/api/enrich/pending", get(get_pending_enrichments))
        .route(
            "/api/enrich/client-event",
            post(log_enrichment_client_event),
        )
        .route("/api/config", get(get_config))
        .route("/api/config", put(update_config))
        .route("/api/tadoku/test", post(test_tadoku_connection))
        .route(
            "/api/tadoku/auth/refresh",
            post(refresh_tadoku_authentication),
        )
        .route("/api/tadoku/auth/clear", post(clear_tadoku_authentication))
        .route("/api/tadoku/candidates", get(get_tadoku_candidates))
        .route(
            "/api/tadoku/candidates/{history_id}",
            put(update_tadoku_candidate),
        )
        .route("/api/tadoku/sync", post(sync_tadoku_candidates))
        .route("/api/tadoku/decline", post(decline_tadoku_candidates))
        .route("/api/kechimochi/status", get(crate::kechimochi::get_status))
        .route(
            "/api/kechimochi/test",
            post(crate::kechimochi::test_connection),
        )
        .route("/api/kechimochi/sync", post(crate::kechimochi::sync_now))
        .route("/api/users", get(get_server_users))
        .route("/api/libraries", get(get_server_libraries))
        .route("/api/seek", post(seek_to_line))
        .route("/api/play-pause", post(play_pause))
        .route("/api/subtitle/matches", post(subtitle_matches))
        .route("/api/preview-audio", post(preview_audio_url))
        .route("/api/preview-screenshot", post(preview_screenshot))
        .route("/api/audio-tracks", get(get_audio_tracks))
        .route("/api/audio-tracks/select", post(select_audio_track))
        .route("/api/audio-tracks/preview", post(preview_audio_track))
        .route("/anki/events", post(post_anki_event))
        .route("/ws", get(ws_handler))
        .with_state(state)
}

// === REST Handlers ===

async fn post_anki_event(
    State(state): State<Arc<AppState>>,
    Json(mut event): Json<AnkiBeaconEvent>,
) -> StatusCode {
    event.received_at = Instant::now();
    let accepted_status = match event.event {
        AnkiBeaconEventKind::Heartbeat => StatusCode::NO_CONTENT,
        AnkiBeaconEventKind::NoteAdded => {
            info!(note_id = ?event.note_id, stage = "beacon_received", payload_mode = ?event.payload_mode,
                fields = event.fields.as_ref().map_or(0, HashMap::len), card_ids = event.card_ids.as_ref().map_or(0, Vec::len),
                created_at = ?event.created_at, "AnkiBeacon card received");
            if event.note_id.is_none() {
                return StatusCode::BAD_REQUEST;
            }
            if !mining_context_available(&state).await {
                info!(note_id = ?event.note_id, stage = "intake_ignored",
                    "Ignoring AnkiBeacon note_added event because no subtitle mining context is active"
                );
                return StatusCode::NO_CONTENT;
            }
            StatusCode::ACCEPTED
        }
    };

    match state.anki_event_tx.send(event).await {
        Ok(()) => accepted_status,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum ClientEnrichmentStage {
    Received,
    DialogShown,
    AutoConfirmed,
    Confirmed,
    Skipped,
    AudioReady,
    Failed,
}

#[derive(Deserialize)]
struct ClientEnrichmentEvent {
    note_id: i64,
    stage: ClientEnrichmentStage,
    elapsed_ms: Option<u64>,
    client: Option<EnrichmentClient>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum EnrichmentClient {
    Website,
    Companion,
}

async fn log_enrichment_client_event(
    Json(event): Json<ClientEnrichmentEvent>,
) -> Json<serde_json::Value> {
    info!(note_id = event.note_id, stage = ?event.stage, client = ?event.client, elapsed_ms = ?event.elapsed_ms,
        "Enhancement browser event (elapsed time measured in this browser)");
    Json(serde_json::json!({"ok": true}))
}

async fn get_state(State(state): State<Arc<AppState>>) -> Json<SessionState> {
    let session_state = state.session_rx.borrow().clone();
    Json(session_state)
}

async fn get_sessions(State(state): State<Arc<AppState>>) -> Json<SessionState> {
    let session_state = state.session_rx.borrow().clone();
    Json(session_state)
}

#[derive(Deserialize)]
struct SelectSession {
    session_id: Option<String>,
}

async fn select_session(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SelectSession>,
) -> Json<serde_json::Value> {
    // Explicitly selecting live playback ends any history-mining context. A
    // future card must match the selected session's currently loaded track.
    *state.active_history_context.write().await = None;
    state.session_manager.select_session(body.session_id).await;
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn active_subtitle_data(state: &Arc<AppState>) -> SubtitleData {
    let track = state.subtitles.read().await.clone();
    let candidates = state.subtitle_candidates.read().await.clone();
    let session_state = state.session_rx.borrow().clone();
    let selected_candidate_id = session_state
        .now_playing
        .as_ref()
        .and_then(|now_playing| now_playing.subtitle_candidate_id.clone());
    let selection_mode = session_state
        .now_playing
        .as_ref()
        .map(|now_playing| now_playing.subtitle_selection_mode)
        .unwrap_or(SubtitleSelectionMode::Auto);
    let loading = session_state
        .now_playing
        .as_ref()
        .map(|now_playing| now_playing.subtitle_loading)
        .unwrap_or(false);
    let subtitle_offset_ms = track.as_ref().map(|t| t.offset_ms).unwrap_or(0);
    let lines = track.map(|track| track.lines).unwrap_or_default();
    let count = lines.len();
    let native_lines = state
        .native_subtitles
        .read()
        .await
        .as_ref()
        .map(|t| t.lines.clone())
        .unwrap_or_default();
    let native_count = native_lines.len();

    SubtitleData {
        lines,
        count,
        native_lines,
        native_count,
        candidates,
        selected_candidate_id,
        selection_mode,
        subtitle_offset_ms,
        loading,
    }
}

fn history_subtitle_data(track: Option<SubtitleTrack>) -> SubtitleData {
    let subtitle_offset_ms = track.as_ref().map(|t| t.offset_ms).unwrap_or(0);
    let lines = track.map(|track| track.lines).unwrap_or_default();
    let count = lines.len();

    // Native subtitles are live-playback only for now (not persisted to history).
    SubtitleData {
        lines,
        count,
        native_lines: Vec::new(),
        native_count: 0,
        candidates: Vec::new(),
        selected_candidate_id: None,
        selection_mode: SubtitleSelectionMode::Auto,
        subtitle_offset_ms,
        loading: false,
    }
}

async fn get_subtitles(State(state): State<Arc<AppState>>) -> Json<SubtitleData> {
    Json(active_subtitle_data(&state).await)
}

#[derive(Deserialize)]
struct SelectSubtitleTrack {
    candidate_id: Option<String>,
}

async fn select_subtitle_track(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SelectSubtitleTrack>,
) -> Json<serde_json::Value> {
    match state
        .session_manager
        .select_subtitle_candidate(body.candidate_id)
        .await
    {
        Ok(()) => Json(serde_json::json!({
            "ok": true,
            "subtitles": active_subtitle_data(&state).await,
        })),
        Err(error) => Json(serde_json::json!({
            "ok": false,
            "error": error.to_string(),
        })),
    }
}

#[derive(Deserialize)]
struct SetSubtitleOffsetRequest {
    /// Absolute offset in ms. If `delta_ms` is also given, this is treated as the previous offset.
    #[serde(default)]
    offset_ms: Option<i64>,
    /// Optional delta to apply on top of the current offset.
    #[serde(default)]
    delta_ms: Option<i64>,
    /// Adjust the offset for a specific history item; defaults to the active item.
    #[serde(default)]
    history_id: Option<String>,
}

async fn set_subtitle_offset(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SetSubtitleOffsetRequest>,
) -> Json<serde_json::Value> {
    // Determine the absolute offset to apply.
    let target_id = body.history_id.clone();
    let current = current_subtitle_offset(&state, target_id.as_deref()).await;
    let absolute = match (body.offset_ms, body.delta_ms) {
        (_, Some(delta)) => current.saturating_add(delta),
        (Some(value), None) => value,
        (None, None) => current,
    };

    match state
        .session_manager
        .set_subtitle_offset(target_id.as_deref(), absolute)
        .await
    {
        Ok(new_offset) => {
            // For history-only adjustments include a history payload, otherwise the active one.
            let payload = if let Some(history_id) = target_id.as_deref() {
                let track = state.subtitle_history.read().await.get(history_id).cloned();
                history_subtitle_data(track)
            } else {
                active_subtitle_data(&state).await
            };
            Json(serde_json::json!({
                "ok": true,
                "offset_ms": new_offset,
                "subtitles": payload,
            }))
        }
        Err(error) => Json(serde_json::json!({
            "ok": false,
            "error": error.to_string(),
        })),
    }
}

async fn current_subtitle_offset(state: &Arc<AppState>, history_id: Option<&str>) -> i64 {
    if let Some(id) = history_id {
        if let Some(track) = state.subtitle_history.read().await.get(id) {
            return track.offset_ms;
        }
    }
    state
        .subtitles
        .read()
        .await
        .as_ref()
        .map(|t| t.offset_ms)
        .unwrap_or(0)
}

pub(crate) async fn get_pending_enrichments(
    State(state): State<Arc<AppState>>,
) -> Json<Vec<EnrichmentDialogState>> {
    let mut pending = state.pending_enrichments.write().await;
    prune_expired_pending_enrichments(&mut pending);
    Json(pending.clone())
}

// === History endpoints ===

async fn get_history(State(state): State<Arc<AppState>>) -> Json<Vec<HistoryEntry>> {
    let hist = state.history.read().await;
    let mut entries: Vec<HistoryEntry> = hist.values().cloned().collect();
    entries.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
    Json(entries)
}

async fn get_history_subtitles(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(history_id): axum::extract::Path<String>,
) -> Json<SubtitleData> {
    let sh = state.subtitle_history.read().await;
    Json(history_subtitle_data(sh.get(&history_id).cloned()))
}

/// Load a history item as the active item for mining (load its subtitles into the main view).
async fn activate_history_item(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(history_id): axum::extract::Path<String>,
) -> Json<serde_json::Value> {
    let hist = state.history.read().await;
    let entry = match hist.get(&history_id) {
        Some(e) => e.clone(),
        None => return Json(serde_json::json!({"ok": false, "error": "Item not in history"})),
    };
    drop(hist);

    // Load the history item's subtitles into the active subtitle track
    let sh = state.subtitle_history.read().await;
    if let Some(track) = sh.get(&history_id).filter(|track| !track.lines.is_empty()) {
        let mut subs = state.subtitles.write().await;
        *subs = Some(track.clone());
    } else {
        return Json(serde_json::json!({
            "ok": false,
            "error": "No subtitles are available for this history item"
        }));
    }
    drop(sh);

    *state.active_history_context.write().await = Some(ActiveHistoryContext {
        history_id: history_id.clone(),
        activated_at: std::time::Instant::now(),
    });

    info!("Activated history item: {} ({})", entry.title, history_id);
    Json(serde_json::json!({"ok": true, "title": entry.title}))
}

async fn get_mined_history(State(state): State<Arc<AppState>>) -> Json<Vec<MiningHistorySummary>> {
    match state.db.list_mined_notes().await {
        Ok(entries) => Json(entries),
        Err(error) => {
            error!("Failed to load mining history: {}", error);
            Json(Vec::new())
        }
    }
}

async fn get_review_sessions(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    match state.db.list_review_sessions().await {
        Ok(sessions) => Json(serde_json::json!({"ok": true, "sessions": sessions})),
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

async fn get_review_session(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
) -> Json<serde_json::Value> {
    match state.db.review_detail(session_id).await {
        Ok(Some(mut detail)) => {
            apply_review_queue(&state, &mut detail.cards).await;
            Json(serde_json::json!({"ok": true, "review": detail}))
        }
        Ok(None) => Json(serde_json::json!({"ok": false, "error": "Review session not found"})),
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

async fn apply_review_queue(state: &AppState, cards: &mut [crate::review::ReviewCard]) {
    let queue = state.enhancement_queue.read().await;
    for card in cards {
        if let Some(job) = queue
            .iter()
            .find(|j| j.note_id == card.dialog.event.note_id)
        {
            card.status = match job.state {
                EnhancementQueueState::Queued => "queued",
                EnhancementQueueState::Running => "running",
            }
            .into();
        }
    }
}

async fn review_card_list(
    state: &AppState,
    result: anyhow::Result<Vec<crate::review::ReviewCard>>,
) -> Json<serde_json::Value> {
    match result {
        Ok(mut cards) => {
            apply_review_queue(state, &mut cards).await;
            Json(serde_json::json!({"ok": true, "review": {"cards": cards}}))
        }
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

async fn get_unconfirmed_cards(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    review_card_list(&state, state.db.unconfirmed_cards().await).await
}

async fn get_episode_cards(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Json<serde_json::Value> {
    review_card_list(&state, state.db.review_cards_for_episode(id).await).await
}

async fn get_review_subtitles(
    State(state): State<Arc<AppState>>,
    Path(note_id): Path<i64>,
) -> Result<Json<SubtitleData>, StatusCode> {
    let captured = state
        .pending_review_saves
        .read()
        .await
        .get(&note_id)
        .cloned();
    let tracks = if let Some(snapshot) = captured {
        Some((snapshot.track.clone(), snapshot.native_track.clone()))
    } else {
        state
            .db
            .review_tracks(note_id)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    };
    let (mut track, native) = tracks.unzip();
    if track.as_ref().is_none_or(|t| t.lines.is_empty()) {
        // Older imported notes can have an empty snapshot even if episode history
        // has since recovered its subtitles. Only use the note's own history ID.
        if let Some(history_id) = lookup_dialog_state(&state, DialogLookup::NoteId(note_id))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or(StatusCode::NOT_FOUND)?
            .history_id
        {
            track = state
                .subtitle_history
                .read()
                .await
                .get(&history_id)
                .cloned();
        }
    }
    let mut data = history_subtitle_data(track);
    if let Some(track) = native.flatten() {
        data.native_lines = track.lines;
        data.native_count = data.native_lines.len();
    }
    Ok(Json(data))
}

#[derive(Deserialize)]
struct ReviewRequest {
    reviewed: bool,
    #[serde(default)]
    watch_encounters: bool,
}

async fn set_reviewed(
    State(state): State<Arc<AppState>>,
    Path(note_id): Path<i64>,
    Json(req): Json<ReviewRequest>,
) -> Json<serde_json::Value> {
    // Don't mark the old contents reviewed while a replacement is in flight.
    let queued = state
        .enhancement_queue
        .read()
        .await
        .iter()
        .any(|j| j.note_id == note_id);
    if queued {
        return Json(
            serde_json::json!({"ok": false, "error": "Wait for enhancement to finish before reviewing."}),
        );
    }
    if req.watch_encounters && state.config.read().await.anki.grouping.encounters.enabled {
        let _guard = state.grouping_lock.lock().await;
        let result = async {
            let dialog = state
                .db
                .review_dialog(note_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("Review note no longer exists"))?;
            let client = state.anki_client.read().await.clone();
            let id = dialog.event.grouped_into.unwrap_or(note_id);
            client.add_tags(&[id], "gsm_watch").await
        }
        .await;
        if let Err(e) = result {
            return Json(serde_json::json!({"ok":false,"error":e.to_string()}));
        }
    }
    match state.db.mark_reviewed(note_id, req.reviewed).await {
        Ok(true) => {
            if req.reviewed {
                remove_pending_enrichment(&state, note_id).await;
            }
            state.encounter_refresh.notify_one();
            let _ = state.review_saved_tx.send((note_id, req.reviewed));
            Json(serde_json::json!({"ok": true}))
        }
        Ok(false) => {
            Json(serde_json::json!({"ok": false, "error": "Card not found or still enhancing"}))
        }
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

async fn refresh_grouping(state: &Arc<AppState>, dialog: &mut EnrichmentDialogState) {
    if let Ok(Some(r)) = crate::grouping::merge_receipt(&state.db, dialog.event.note_id).await {
        if !r.complete {
            dialog.grouping = Some(crate::grouping::Prompt::resume(&r));
            return;
        }
        dialog.event.grouped_into = Some(r.target);
    }
    let mut config = state.config.read().await.anki.clone();
    if config.grouping.enabled {
        if let Ok(Some(fields)) =
            crate::word_mining::db::note_fields(state.db.db_path.clone(), dialog.event.note_id)
                .await
        {
            config.grouping.match_field = fields.word;
            config.fields.sentence = fields.sentence;
        }
    }
    let client = state.anki_client.read().await.clone();
    dialog.grouping = crate::grouping::prompt(&client, &config, &dialog.event).await;
}

async fn get_grouping(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Json<Option<crate::grouping::Prompt>> {
    let Ok(Some(mut dialog)) = lookup_dialog_state(&state, DialogLookup::NoteId(id)).await else {
        return Json(None);
    };
    refresh_grouping(&state, &mut dialog).await;
    Json(dialog.grouping)
}

async fn get_dialog_by_note_id(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(note_id): axum::extract::Path<i64>,
) -> Json<serde_json::Value> {
    match lookup_dialog_state(&state, DialogLookup::NoteId(note_id)).await {
        Ok(Some(mut dialog)) => {
            refresh_grouping(&state, &mut dialog).await;
            Json(serde_json::json!({ "ok": true, "dialog": dialog }))
        }
        Ok(None) => Json(serde_json::json!({
            "ok": false,
            "error": format!("No pending or mined note found for note {}", note_id),
        })),
        Err(error) => Json(serde_json::json!({ "ok": false, "error": error })),
    }
}

async fn get_dialog_by_card_id(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(card_id): axum::extract::Path<i64>,
) -> Json<serde_json::Value> {
    match lookup_dialog_state(&state, DialogLookup::CardId(card_id)).await {
        Ok(Some(mut dialog)) => {
            refresh_grouping(&state, &mut dialog).await;
            Json(serde_json::json!({ "ok": true, "dialog": dialog }))
        }
        Ok(None) => Json(serde_json::json!({
            "ok": false,
            "error": format!("No pending or mined note found for card {}", card_id),
        })),
        Err(error) => Json(serde_json::json!({ "ok": false, "error": error })),
    }
}

#[derive(Deserialize, Clone)]
pub(crate) struct EnrichRequest {
    #[serde(default)]
    grouping: Option<crate::grouping::Choice>,
    #[serde(default)]
    watch_encounters: bool,
    /// A successful explicit confirmation also completes post-session review.
    #[serde(default)]
    confirm_review: bool,
    #[serde(skip)]
    send_defaults: bool,
    note_id: i64,
    sentence: Option<String>,
    /// Optional native-language translation gathered from the native subtitle
    /// track, written to the configured Anki field when both are present.
    #[serde(default)]
    translation: Option<String>,
    start_ms: i64,
    end_ms: i64,
    generate_avif: bool,
    matched_line_index: Option<usize>,
    included_line_first: Option<usize>,
    included_line_last: Option<usize>,
    /// Optional: enrich from a history item instead of the live session.
    /// Despite the legacy field name, this is a scoped history id.
    item_id: Option<String>,
    /// Re-use the already-generated audio and picture from an earlier mine in
    /// this process. The cache is deliberately session-only.
    #[serde(default)]
    reuse_assets_from_note_id: Option<i64>,
}

#[derive(Clone)]
pub(crate) struct ReusableAssets {
    audio_html: String,
    picture_html: String,
    clear_picture: bool,
}

#[derive(Serialize)]
struct EnrichResponse {
    success: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum EnhancementQueueState {
    Queued,
    Running,
}

#[derive(Clone, Serialize, PartialEq, Eq)]
pub(crate) struct EnhancementQueueItem {
    note_id: i64,
    state: EnhancementQueueState,
    message: String,
}

#[derive(Clone, Serialize)]
pub(crate) struct EnhancementResult {
    pub defaults_applied: bool,
    pub note_id: i64,
    pub success: bool,
    pub message: String,
}

#[derive(Clone, Serialize)]
pub(crate) struct RemoteControlResult {
    pub action: String,
    pub success: bool,
    pub error: Option<String>,
}

#[derive(Clone)]
struct MediaContext {
    server_kind: MediaServerKind,
    item_id: String,
    media_source_id: String,
    file_path: Option<String>,
    title: String,
    /// Series name from the media server (None for movies / one-offs).
    series_name: Option<String>,
}

pub(crate) struct ActiveHistoryContext {
    history_id: String,
    activated_at: std::time::Instant,
}

const HISTORY_MINING_CONTEXT_TTL: Duration = Duration::from_secs(30 * 60);
const PENDING_ENRICHMENT_TTL: chrono::Duration = chrono::Duration::minutes(10);
const MAX_PENDING_ENRICHMENTS: usize = 10;
const MAX_ENHANCEMENT_JOBS: usize = 12;

pub(crate) struct PendingReviewSave {
    session_id: String,
    title: String,
    track: SubtitleTrack,
    native_track: Option<SubtitleTrack>,
    candidate: EnrichmentDialogState,
    audio_mapping: (Option<u32>, Option<usize>),
    saved: OnceCell<()>,
    created_at: Instant,
}

// Publication only needs the in-memory snapshot. Mutations share this save so
// a fast confirmation/skip cannot overtake the INSERT or change audio tracks.
async fn ensure_review_saved(state: &Arc<AppState>, note_id: i64) -> Result<(), String> {
    let snapshot = state
        .pending_review_saves
        .read()
        .await
        .get(&note_id)
        .cloned();
    if let Some(snapshot) = snapshot {
        snapshot
            .saved
            .get_or_try_init(|| async {
                let started = Instant::now();
                state
                    .db
                    .record_review_card(
                        snapshot.session_id.clone(),
                        snapshot.title.clone(),
                        snapshot.track.clone(),
                        snapshot.native_track.clone(),
                        snapshot.candidate.clone(),
                        snapshot.audio_mapping,
                    )
                    .await
                    .map_err(|error| format!("Could not save card for review: {error}"))?;
                info!(
                    note_id,
                    stage = "review_saved",
                    elapsed_ms = started.elapsed().as_millis(),
                    "Card snapshot saved"
                );
                let _ = state.review_saved_tx.send((note_id, false));
                Ok::<_, String>(())
            })
            .await?;
        state.pending_review_saves.write().await.remove(&note_id);
    }
    Ok(())
}

async fn note_audio_mapping(
    state: &Arc<AppState>,
    note_id: Option<i64>,
) -> (Option<u32>, Option<usize>) {
    if let Some(note_id) = note_id {
        if let Some(snapshot) = state.pending_review_saves.read().await.get(&note_id) {
            return snapshot.audio_mapping;
        }
        if let Ok(Some(mapping)) = state.db.review_audio_mapping(note_id).await {
            return mapping;
        }
    }
    resolve_audio_mapping(state, *state.selected_audio_track.read().await).await
}

async fn enrichment_stage<T, E: std::fmt::Display>(
    stage: &'static str,
    work: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let started = Instant::now();
    info!(stage, "Enhancement stage started");
    let result = work.await;
    match &result {
        Ok(_) => info!(
            stage,
            elapsed_ms = started.elapsed().as_millis(),
            "Enhancement stage finished"
        ),
        Err(error) => {
            warn!(stage, elapsed_ms = started.elapsed().as_millis(), %error, "Enhancement stage failed")
        }
    }
    result
}

async fn active_history_track(state: &Arc<AppState>) -> Option<(String, SubtitleTrack)> {
    let context = {
        let context = state.active_history_context.read().await;
        context.as_ref().and_then(|context| {
            (context.activated_at.elapsed() < HISTORY_MINING_CONTEXT_TTL)
                .then(|| context.history_id.clone())
        })
    };

    let Some(history_id) = context else {
        // Clear an expired context so it cannot become active again if a track
        // with the same id is later reloaded.
        let mut context = state.active_history_context.write().await;
        if context
            .as_ref()
            .is_some_and(|context| context.activated_at.elapsed() >= HISTORY_MINING_CONTEXT_TTL)
        {
            *context = None;
        }
        return None;
    };

    let track = state
        .subtitle_history
        .read()
        .await
        .get(&history_id)
        .cloned()?;
    (!track.lines.is_empty()).then_some((history_id, track))
}

async fn mining_context_available(state: &Arc<AppState>) -> bool {
    let history_id = state
        .active_history_context
        .read()
        .await
        .as_ref()
        .filter(|ctx| ctx.activated_at.elapsed() < HISTORY_MINING_CONTEXT_TTL)
        .map(|ctx| ctx.history_id.clone());
    if let Some(history_id) = history_id {
        if state
            .subtitle_history
            .read()
            .await
            .get(&history_id)
            .is_some_and(|track| !track.lines.is_empty())
        {
            return true;
        }
    }

    if state.session_rx.borrow().now_playing.is_some() {
        return state
            .subtitles
            .read()
            .await
            .as_ref()
            .is_some_and(|track| !track.lines.is_empty());
    }

    false
}

fn history_entry_to_media_context(entry: &HistoryEntry) -> MediaContext {
    MediaContext {
        server_kind: entry.server_kind,
        item_id: entry.item_id.clone(),
        media_source_id: entry.media_source_id.clone(),
        file_path: entry.file_path.clone(),
        title: entry.title.clone(),
        series_name: entry.series_name.clone(),
    }
}

async fn get_server(state: &Arc<AppState>, kind: MediaServerKind) -> Option<Arc<dyn MediaServer>> {
    state.servers.read().await.get(&kind).cloned()
}

async fn resolve_media_context(
    state: &Arc<AppState>,
    requested_history_id: Option<&str>,
) -> Result<MediaContext, String> {
    if let Some(history_id) = requested_history_id {
        info!("[media_ctx] Looking up history_id={}", history_id);
        let hist = state.history.read().await;
        let result = hist
            .get(history_id)
            .map(history_entry_to_media_context)
            .ok_or_else(|| format!("Item not found in history: {}", history_id));
        if result.is_err() {
            warn!(
                "[media_ctx] history_id={} NOT FOUND (history has {} entries)",
                history_id,
                hist.len()
            );
        }
        return result;
    }

    info!("[media_ctx] No history_id, checking now_playing...");
    let session_state = state.session_rx.borrow().clone();
    if let Some(np) = session_state.now_playing {
        info!(
            "[media_ctx] Using now_playing: {} ({})",
            np.title, np.item_id
        );
        return Ok(MediaContext {
            server_kind: np.server_kind,
            item_id: np.item_id,
            media_source_id: np.media_source_id,
            file_path: np.file_path,
            title: np.title,
            series_name: np.series_name,
        });
    }

    info!("[media_ctx] No now_playing, falling back to most recent history...");
    let hist = state.history.read().await;
    hist.values()
        .max_by_key(|entry| entry.last_seen)
        .map(|entry| {
            info!(
                "No active playback session; falling back to most recent history item: {} ({})",
                entry.title, entry.history_id
            );
            history_entry_to_media_context(entry)
        })
        .ok_or_else(|| "No active playback session or history item available".to_string())
}

#[derive(Clone, Copy)]
enum DialogLookup {
    NoteId(i64),
    CardId(i64),
}

async fn fetch_note_event(
    anki_client: Arc<AnkiClient>,
    config: &Config,
    note_id: i64,
) -> Option<NewCardEvent> {
    let notes = anki_client.notes_info(&[note_id]).await.ok()?;
    notes
        .into_iter()
        .next()
        .map(|note| note_info_to_event(note, &config.anki.fields.sentence))
}

async fn lookup_dialog_state(
    state: &Arc<AppState>,
    lookup: DialogLookup,
) -> Result<Option<EnrichmentDialogState>, String> {
    {
        let pending = state.pending_enrichments.read().await;
        let candidate = match lookup {
            DialogLookup::NoteId(note_id) => {
                pending.iter().find(|item| item.event.note_id == note_id)
            }
            DialogLookup::CardId(card_id) => pending
                .iter()
                .find(|item| item.card_ids.iter().any(|value| *value == card_id)),
        };
        if let Some(candidate) = candidate {
            return Ok(Some(candidate.clone()));
        }
    }

    let mining = match lookup {
        DialogLookup::NoteId(note_id) => state.db.get_mined_note_by_note_id(note_id).await,
        DialogLookup::CardId(card_id) => state.db.get_mined_note_by_card_id(card_id).await,
    }
    .map_err(|error| error.to_string())?;

    if let Some(entry) = mining {
        return Ok(Some(entry.dialog_state()));
    }
    match lookup {
        DialogLookup::NoteId(note_id) => state.db.review_dialog(note_id).await,
        DialogLookup::CardId(card_id) => state.db.review_dialog_by_card_id(card_id).await,
    }
    .map_err(|error| error.to_string())
}

async fn remove_pending_enrichment(state: &Arc<AppState>, note_id: i64) {
    let mut pending = state.pending_enrichments.write().await;
    pending.retain(|entry| entry.event.note_id != note_id);
}

async fn resolve_audio_mapping(
    state: &Arc<AppState>,
    stream_index: Option<u32>,
) -> (Option<u32>, Option<usize>) {
    let audio_ordinal = if let Some(index) = stream_index {
        let tracks = state.audio_tracks.read().await;
        tracks.iter().position(|track| track.index == index)
    } else {
        None
    };

    (stream_index, audio_ordinal)
}

pub async fn run_episode_audio_preparation(state: Arc<AppState>) {
    use media::episode_audio::{SEGMENT_MS, SourceKey};
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut signature = None;
    let mut job: Option<tokio::task::JoinHandle<()>> = None;
    let mut attempted_at = Instant::now();
    loop {
        interval.tick().await;
        let now_playing = state.session_rx.borrow().now_playing.clone();
        let Some(np) = now_playing else {
            if let Some(job) = job.take() {
                job.abort();
            }
            signature = None;
            continue;
        };
        if *state.audio_track_resolution.read().await
            == crate::session::AudioTrackResolution::NeedsSelection
        {
            if let Some(job) = job.take() {
                job.abort();
            }
            signature = None;
            continue;
        }
        let mapping = resolve_audio_mapping(&state, *state.selected_audio_track.read().await).await;
        let config = state.config.read().await.clone();
        // Check the window before resolving paths/URLs, which can touch a slow
        // network mount. Config identity stays private, never in the logs.
        let next = serde_json::json!([
            np.history_id,
            np.media_source_id,
            np.file_path,
            mapping,
            np.position_ms.max(0) / SEGMENT_MS,
            &config
        ])
        .to_string();
        if signature.as_ref() == Some(&next)
            && (attempted_at.elapsed() < Duration::from_secs(30)
                || job.as_ref().is_some_and(|j| !j.is_finished()))
        {
            continue;
        }
        if let Some(job) = job.take() {
            job.abort();
        }
        signature = Some(next);
        attempted_at = Instant::now();
        let server = get_server(&state, np.server_kind).await;
        let Ok(source) = media::resolve_media_source(
            &config,
            server.as_deref(),
            &np.item_id,
            &np.media_source_id,
            np.file_path.as_deref(),
        ) else {
            continue;
        };
        let source = SourceKey::new(&source, mapping.0, mapping.1);
        let cache = state.audio_cache.clone();
        let span = tracing::info_span!("episode_audio", history_id = %np.history_id);
        job = Some(tokio::spawn(
            async move {
                cache
                    .episode
                    .prepare_window(
                        source,
                        np.position_ms,
                        np.duration_ms.filter(|end| *end > 0),
                    )
                    .await;
            }
            .instrument(span),
        ));
    }
}

async fn prepare_enrichment_candidate(
    state: &Arc<AppState>,
    notification: NewCardNotification,
) -> Option<(EnrichmentDialogState, SubtitleTrack)> {
    let NewCardNotification {
        event,
        card_ids: provided_card_ids,
        needs_enhancement,
        ..
    } = notification;

    let session_state = state.session_rx.borrow().clone();
    let now_playing = session_state.now_playing.clone();

    // An explicitly activated history item is the user's chosen mining target,
    // even if a live session is still visible in the media server. Selecting a
    // live session through Nagare clears this context.
    let active_history = active_history_track(state).await;
    let live_track = if active_history.is_none() && now_playing.is_some() {
        state.subtitles.read().await.clone()
    } else {
        None
    };
    let (matched_line_index, history_id) = match_candidate_to_context(
        &event,
        now_playing.as_ref().and_then(|now_playing| {
            if active_history.is_some() {
                return None;
            }
            live_track.as_ref().map(|track| {
                (
                    now_playing.position_ms,
                    now_playing.history_id.as_str(),
                    track,
                )
            })
        }),
        active_history
            .as_ref()
            .map(|(id, track)| (id.as_str(), track)),
    )?;

    let config = state.config.read().await.clone();
    let track = active_history.map(|(_, track)| track).or(live_track)?;
    let line = track.lines.get(matched_line_index)?;
    let client = state.anki_client.read().await.clone();
    let grouping = crate::grouping::prompt(&client, &config.anki, &event).await;
    let needs_enhancement =
        needs_enhancement || grouping.as_ref().is_some_and(|p| !p.candidates.is_empty());
    let skip_confirmation = needs_enhancement
        && event
            .tags
            .iter()
            .any(|tag| config.anki.skip_confirmation_tags.contains(tag));
    // Don't block the dialog on an AnkiConnect `findCards` round-trip. The card
    // ids are only needed for open-by-card-id routing and as an enrich-time
    // fallback, so when
    // the beacon didn't include them we leave the list empty here and let
    // `run_new_card_processor` backfill it in the background. The subtitle
    // snapshot is captured in memory before publishing the card.
    let card_ids = provided_card_ids.unwrap_or_default();

    Some((
        EnrichmentDialogState {
            grouping,
            matched_text: Some(line.text.clone()),
            event,
            matched_line_index: Some(matched_line_index),
            history_id,
            start_ms: Some((line.start_ms - config.mining.audio_start_offset_ms).max(0)),
            end_ms: Some(line.end_ms + config.mining.audio_end_offset_ms),
            generate_avif: Some(config.mining.generate_avif),
            included_line_first: Some(matched_line_index),
            included_line_last: Some(matched_line_index),
            card_ids,
            source: if needs_enhancement {
                EnrichmentSource::Pending
            } else {
                EnrichmentSource::MiningHistory
            },
            skip_confirmation,
            updated_at: Some(Utc::now()),
        },
        track,
    ))
}

fn match_candidate_to_context(
    event: &NewCardEvent,
    live_context: Option<(i64, &str, &SubtitleTrack)>,
    active_history: Option<(&str, &SubtitleTrack)>,
) -> Option<(usize, Option<String>)> {
    if event.sentence.trim().is_empty() {
        return None;
    }

    if let Some((position_ms, history_id, track)) = live_context {
        if track.lines.is_empty() {
            return None;
        }
        return find_matching_line(track, &event.sentence, position_ms, 30_000)
            .map(|line_index| (line_index, Some(history_id.to_string())));
    }

    // History mining is opt-in and searches only the item the user explicitly
    // activated, never the entire persisted subtitle archive.
    let (history_id, track) = active_history?;
    find_all_matching_lines(track, &event.sentence)
        .first()
        .filter(|(_, score)| *score > 0.6)
        .map(|&(line_index, _)| (line_index, Some(history_id.to_string())))
}

fn prune_expired_pending_enrichments(pending: &mut Vec<EnrichmentDialogState>) {
    let cutoff = Utc::now() - PENDING_ENRICHMENT_TTL;
    pending.retain(|entry| {
        entry
            .updated_at
            .is_none_or(|updated_at| updated_at >= cutoff)
    });
}

fn upsert_pending_enrichment(
    pending: &mut Vec<EnrichmentDialogState>,
    candidate: EnrichmentDialogState,
) -> Option<i64> {
    prune_expired_pending_enrichments(pending);
    if let Some(existing) = pending
        .iter_mut()
        .find(|entry| entry.event.note_id == candidate.event.note_id)
    {
        *existing = candidate;
        return None;
    }

    let evicted_note_id = if pending.len() >= MAX_PENDING_ENRICHMENTS {
        Some(pending.remove(0).event.note_id)
    } else {
        None
    };
    pending.push(candidate);
    evicted_note_id
}

#[cfg(test)]
mod anki_intake_tests {
    use super::{
        MAX_PENDING_ENRICHMENTS, match_candidate_to_context, prune_expired_pending_enrichments,
        upsert_pending_enrichment,
    };
    use crate::anki::NewCardEvent;
    use crate::mining::EnrichmentDialogState;
    use crate::subtitle::{SubtitleLine, SubtitleTrack};
    use chrono::{Duration as ChronoDuration, Utc};
    use std::collections::HashMap;

    fn event(note_id: i64, sentence: &str) -> NewCardEvent {
        NewCardEvent {
            grouped_into: None,
            note_id,
            sentence: sentence.to_string(),
            fields: HashMap::new(),
            model_name: "Mining".to_string(),
            tags: Vec::new(),
        }
    }

    fn track(lines: &[(i64, i64, &str)]) -> SubtitleTrack {
        SubtitleTrack {
            lines: lines
                .iter()
                .enumerate()
                .map(|(index, (start_ms, end_ms, text))| SubtitleLine {
                    index,
                    start_ms: *start_ms,
                    end_ms: *end_ms,
                    text: (*text).to_string(),
                })
                .collect(),
            offset_ms: 0,
        }
    }

    fn pending(note_id: i64, updated_at: chrono::DateTime<Utc>) -> EnrichmentDialogState {
        EnrichmentDialogState {
            grouping: None,
            event: event(note_id, "対象の文"),
            matched_text: None,
            matched_line_index: Some(0),
            history_id: Some("history".to_string()),
            start_ms: None,
            end_ms: None,
            generate_avif: None,
            included_line_first: None,
            included_line_last: None,
            card_ids: Vec::new(),
            source: Default::default(),
            skip_confirmation: false,
            updated_at: Some(updated_at),
        }
    }

    #[test]
    fn card_without_active_subtitle_context_is_ignored() {
        assert!(match_candidate_to_context(&event(1, "対象の文"), None, None).is_none());
        assert!(match_candidate_to_context(&event(2, "   "), None, None).is_none());
    }

    #[test]
    fn defaults_use_matched_context_and_native_lines_without_confirming_the_note() {
        let mut card = pending(4321, Utc::now());
        card.event.sentence = "<b>今日</b>".into();
        card.matched_text = Some("実は今日は休み".into());
        card.start_ms = Some(900);
        card.end_ms = Some(2500);
        card.generate_avif = Some(false);
        let native = track(&[
            (0, 500, "Previous"),
            (1000, 2000, "Today is a holiday."),
            (3000, 4000, "Next"),
        ]);
        let req = super::default_enrichment(&card, Some(&native)).unwrap();
        assert_eq!(req.sentence.as_deref(), Some("実は<b>今日</b>は休み"));
        assert_eq!(req.translation.as_deref(), Some("Today is a holiday."));
        assert_eq!(req.item_id, card.history_id);
        assert_eq!(req.note_id, 4321);
        assert!(req.send_defaults && !req.confirm_review && !req.generate_avif);
    }

    #[test]
    fn short_live_card_does_not_fall_back_to_a_distant_episode_match() {
        let subtitles = track(&[(120_000, 122_000, "対象の文")]);

        assert!(
            match_candidate_to_context(
                &event(1, "対象の文"),
                Some((1_000, "live-history", &subtitles)),
                None,
            )
            .is_none()
        );
    }

    #[test]
    fn full_sentence_matches_the_episode_cue_even_when_playback_is_far_ahead() {
        let subtitles = crate::subtitle::parse_srt(
            "379\n00:19:36,800 --> 00:19:39,051\nまさか この映写機が\n使えるなんて！\n\n\
             500\n00:26:01,000 --> 00:26:03,000\nん？",
        );
        for sentence in [
            "まさか この<b>映写機</b>が使えるなんて！",
            "まさか この**映写機**が使えるなんて！ &#x20;",
        ] {
            // Check both an empty playback window and one with a matching fragment.
            for position in [1_450_000, 1_562_119] {
                assert_eq!(
                    match_candidate_to_context(
                        &event(1, sentence),
                        Some((position, "episode", &subtitles)),
                        None,
                    ),
                    Some((0, Some("episode".to_string())))
                );
            }
        }
    }

    #[test]
    fn repeated_full_sentence_needs_a_nearby_occurrence_for_live_mining() {
        let sentence = "まさか この映写機が使えるなんて！";
        let subtitles = track(&[(1_000, 2_000, sentence), (15_000, 17_000, sentence)]);
        let matched_at = |position| {
            match_candidate_to_context(
                &event(1, sentence),
                Some((position, "episode", &subtitles)),
                None,
            )
            .map(|(index, _)| index)
        };
        assert_eq!(matched_at(16_000), Some(1));
        assert_eq!(matched_at(120_000), None);
    }

    #[test]
    fn history_prefers_a_full_sentence_over_an_earlier_substring() {
        let subtitles = track(&[
            (1_000, 2_000, "ん…"),
            (1_176_800, 1_179_051, "まさか この映写機が\n使えるなんて！"),
        ]);
        assert_eq!(
            match_candidate_to_context(
                &event(1, "まさか この<b>映写機</b>が使えるなんて！"),
                None,
                Some(("episode", &subtitles)),
            ),
            Some((1, Some("episode".to_string())))
        );
    }

    #[test]
    fn explicitly_activated_history_track_can_match_without_live_playback() {
        let subtitles = track(&[(120_000, 122_000, "対象の文")]);

        assert_eq!(
            match_candidate_to_context(
                &event(1, "対象の文"),
                None,
                Some(("selected-history", &subtitles)),
            ),
            Some((0, Some("selected-history".to_string())))
        );
    }

    #[test]
    fn expired_pending_cards_are_pruned() {
        let now = Utc::now();
        let mut cards = vec![
            pending(1, now - ChronoDuration::minutes(11)),
            pending(2, now - ChronoDuration::minutes(1)),
        ];

        prune_expired_pending_enrichments(&mut cards);

        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].event.note_id, 2);
    }

    #[tokio::test]
    async fn publication_bypasses_locked_database_but_skip_waits_for_snapshot() {
        use super::*;
        let directory =
            std::env::temp_dir().join(format!("nagare-intake-{}", uuid::Uuid::new_v4()));
        let db = Arc::new(
            AppDatabase::new(directory.join("test.db"), None)
                .await
                .unwrap(),
        );
        let mut app_config = Config::default();
        app_config.anki.skip_confirmation_tags = vec!["quick".into()];
        let config = Arc::new(RwLock::new(app_config));
        let (session_tx, session_rx) = watch::channel(SessionState {
            sessions: vec![],
            active_session_id: None,
            now_playing: None,
        });
        let manager = Arc::new(
            SessionManager::new(
                Arc::new(RwLock::new(ServerMap::new())),
                config.clone(),
                session_tx,
                directory.clone(),
                db.clone(),
            )
            .await
            .unwrap(),
        );
        manager
            .subtitle_history()
            .write()
            .await
            .insert("plex|one".into(), track(&[(1_000, 2_000, "対象の文")]));
        let (new_card_tx, mut published) = broadcast::channel(4);
        let (enhancement_tx, mut enhancement_rx) = mpsc::channel(4);
        let state = Arc::new(AppState {
            grouping_lock: Default::default(),
            encounter_refresh: Default::default(),
            companion_events: Default::default(),
            kechimochi_sync: Arc::new(crate::kechimochi::SyncService::new(
                config.clone(),
                db.clone(),
            )),
            config,
            db: db.clone(),
            session_manager: manager.clone(),
            servers: manager.servers(),
            anki_client: Arc::new(RwLock::new(Arc::new(AnkiClient::new(
                "http://127.0.0.1:1",
                None,
            )))),
            anki_status: Arc::new(RwLock::new(AnkiStatus::default())),
            anki_event_tx: mpsc::channel(4).0,
            enhancement_queue: Arc::new(RwLock::new(vec![])),
            enhancement_tx,
            reusable_assets: Arc::new(RwLock::new(HashMap::new())),
            audio_cache: Arc::new(Default::default()),
            pending_review_saves: RwLock::new(HashMap::new()),
            session_rx,
            new_card_tx,
            subtitles: manager.subtitles(),
            native_subtitles: manager.native_subtitles(),
            subtitle_candidates: manager.subtitle_candidates(),
            subtitle_history: manager.subtitle_history(),
            history: manager.history(),
            active_history_context: Arc::new(RwLock::new(Some(ActiveHistoryContext {
                history_id: "plex|one".into(),
                activated_at: std::time::Instant::now(),
            }))),
            card_lookup_semaphore: Arc::new(Semaphore::new(1)),
            pending_enrichments: Arc::new(RwLock::new(vec![])),
            enhancement_result_tx: broadcast::channel(4).0,
            review_saved_tx: broadcast::channel(4).0,
            remote_result_tx: broadcast::channel(4).0,
            audio_tracks: manager.audio_tracks(),
            selected_audio_track: manager.selected_audio_track(),
            audio_track_resolution: manager.audio_track_resolution(),
        });
        // Hold a real SQLite writer to expose publication before persistence.
        let conn = crate::mining::open_connection(&directory.join("test.db")).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (tx, rx) = mpsc::channel(4);
        let processor = tokio::spawn(run_new_card_processor(state.clone(), rx));
        let mut tagged_event = event(1, "対象の文");
        tagged_event.tags.push("quick".into());
        tx.send(NewCardNotification {
            event: tagged_event,
            card_ids: Some(vec![10]),
            needs_enhancement: true,
            received_at: Instant::now(),
            source: "test",
        })
        .await
        .unwrap();
        let card = tokio::time::timeout(Duration::from_millis(500), published.recv())
            .await
            .expect("card display must not wait for SQLite")
            .unwrap();
        assert!(card.skip_confirmation);
        // A second card must not wait behind the first card's save either.
        tx.send(NewCardNotification {
            event: event(2, "対象の文"),
            card_ids: Some(vec![20]),
            needs_enhancement: true,
            received_at: Instant::now(),
            source: "test",
        })
        .await
        .unwrap();
        let second = tokio::time::timeout(Duration::from_millis(500), published.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second.event.note_id, 2);
        assert!(!second.skip_confirmation);
        let request: EnrichRequest = serde_json::from_value(serde_json::json!({
            "note_id": 2, "start_ms": 900, "end_ms": 2500, "generate_avif": false
        }))
        .unwrap();
        let response = tokio::time::timeout(
            Duration::from_millis(500),
            enrich_card(State(state.clone()), Json(request)),
        )
        .await
        .expect("confirmation acknowledgement must not wait for SQLite")
        .0;
        assert!(response.success);
        assert_eq!(enhancement_rx.recv().await.unwrap().req.note_id, 2);
        let skip_state = state.clone();
        let skip = tokio::spawn(async move {
            skip_enrichment(State(skip_state), Json(serde_json::json!({"note_id": 1}))).await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !skip.is_finished(),
            "skip must wait for the captured snapshot"
        );
        conn.execute_batch("COMMIT").unwrap();
        drop(conn);
        assert_eq!(skip.await.unwrap().0["ok"], true);
        ensure_review_saved(&state, 2).await.unwrap();
        let saved = db.review_dialog(card.event.note_id).await.unwrap().unwrap();
        assert_eq!(saved.card_ids, vec![10]);
        assert_eq!(saved.matched_text.as_deref(), Some("対象の文"));
        let sessions = db.list_review_sessions().await.unwrap();
        let detail = db
            .review_detail(sessions[0].id.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.cards[0].status, "skipped");
        // Send defaults from the processor with no live session or browser submitting an enhancement.
        state.config.write().await.mining.send_defaults_on_detection = true;
        tx.send(NewCardNotification {
            event: event(3, "対象の文"),
            card_ids: Some(vec![30]),
            needs_enhancement: true,
            received_at: Instant::now(),
            source: "test",
        })
        .await
        .unwrap();
        let default_job = tokio::time::timeout(Duration::from_secs(2), enhancement_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(default_job.req.note_id, 3);
        assert!(default_job.req.send_defaults && !default_job.req.confirm_review);
        assert!(
            !state
                .pending_enrichments
                .read()
                .await
                .iter()
                .any(|card| card.event.note_id == 3)
        );
        let subtitles = get_review_subtitles(State(state.clone()), Path(3))
            .await
            .unwrap()
            .0;
        assert_eq!(subtitles.lines[0].text, "対象の文");
        drop(tx);
        processor.await.unwrap();
        drop(state);
        drop(manager);
        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn pending_card_queue_evicts_oldest_entries_at_its_limit() {
        let mut cards = Vec::new();
        for note_id in 1..=(MAX_PENDING_ENRICHMENTS as i64 + 1) {
            upsert_pending_enrichment(&mut cards, pending(note_id, Utc::now()));
        }

        assert_eq!(cards.len(), MAX_PENDING_ENRICHMENTS);
        assert_eq!(cards.first().unwrap().event.note_id, 2);
        assert_eq!(
            cards.last().unwrap().event.note_id,
            MAX_PENDING_ENRICHMENTS as i64 + 1
        );
    }
}

async fn queue_pending_enrichment(state: &Arc<AppState>, mut candidate: EnrichmentDialogState) {
    candidate.updated_at = Some(Utc::now());
    {
        let mut pending = state.pending_enrichments.write().await;
        if let Some(evicted_note_id) = upsert_pending_enrichment(&mut pending, candidate.clone()) {
            warn!(
                "Dropping stale pending note {} to keep the Anki intake queue bounded at {} cards",
                evicted_note_id, MAX_PENDING_ENRICHMENTS
            );
        }
    }
    let _ = state.new_card_tx.send(candidate);
}

fn enhancement_queue_message(note_id: i64, queue_state: EnhancementQueueState) -> String {
    match queue_state {
        EnhancementQueueState::Queued => format!("Queued note #{}", note_id),
        EnhancementQueueState::Running => format!("Enhancing note #{}...", note_id),
    }
}

async fn update_enhancement_queue_item(
    state: &Arc<AppState>,
    note_id: i64,
    queue_state: EnhancementQueueState,
) {
    let mut queue = state.enhancement_queue.write().await;
    let message = enhancement_queue_message(note_id, queue_state);

    if let Some(item) = queue.iter_mut().find(|item| item.note_id == note_id) {
        item.state = queue_state;
        item.message = message;
        return;
    }

    queue.push(EnhancementQueueItem {
        note_id,
        state: queue_state,
        message,
    });
}

async fn remove_enhancement_queue_item(state: &Arc<AppState>, note_id: i64) {
    let mut queue = state.enhancement_queue.write().await;
    queue.retain(|item| item.note_id != note_id);
}

async fn requeue_failed_enrichment(
    state: &Arc<AppState>,
    candidate: Option<EnrichmentDialogState>,
) {
    if let Some(mut candidate) = candidate {
        refresh_grouping(state, &mut candidate).await;
        candidate.source = EnrichmentSource::Retry;
        queue_pending_enrichment(state, candidate).await;
    }
}

async fn enqueue_enhancement_job(
    state: &Arc<AppState>,
    mut req: EnrichRequest,
    fallback: Option<EnrichmentDialogState>,
) -> Result<(), String> {
    if req.start_ms < 0 || req.end_ms <= req.start_ms {
        return Err("Choose an audio end time after the start time".into());
    }
    let note_id = req.note_id;
    if let Some(prompt) = fallback.as_ref().and_then(|card| card.grouping.as_ref()) {
        if let Some(target) = req
            .grouping
            .as_ref()
            .and_then(|choice| choice.target_note_id)
        {
            if !prompt.candidates.iter().any(|c| c.note_id == target) {
                return Err("The selected original is no longer a candidate".into());
            }
        } else if req.grouping.is_none() {
            if prompt.requires_choice() {
                return Err("Choose an original note or keep this note separate".into());
            }
            req.grouping = prompt.default_choice();
        }
    }
    info!(
        "[enqueue] note {} — item_id={:?}, start={}ms, end={}ms, avif={}",
        note_id, req.item_id, req.start_ms, req.end_ms, req.generate_avif
    );

    {
        let mut queue = state.enhancement_queue.write().await;
        if queue.iter().any(|item| item.note_id == note_id) {
            warn!("[enqueue] note {} — REJECTED, already in queue", note_id);
            return Err(format!(
                "Note #{} is already queued for enhancement",
                note_id
            ));
        }

        if queue.len() >= MAX_ENHANCEMENT_JOBS {
            warn!(
                "[enqueue] note {} — REJECTED, enhancement queue is full ({})",
                note_id, MAX_ENHANCEMENT_JOBS
            );
            return Err(format!(
                "Enhancement queue is full (maximum {} cards)",
                MAX_ENHANCEMENT_JOBS
            ));
        }

        queue.push(EnhancementQueueItem {
            note_id,
            state: EnhancementQueueState::Queued,
            message: enhancement_queue_message(note_id, EnhancementQueueState::Queued),
        });
        info!(
            "[enqueue] note {} — added to queue (queue size: {})",
            note_id,
            queue.len()
        );
    }

    if state
        .enhancement_tx
        .send(EnhancementJob {
            req,
            fallback,
            queued_at: Instant::now(),
        })
        .await
        .is_err()
    {
        remove_enhancement_queue_item(state, note_id).await;
        let _ = state
            .db
            .update_review_card(
                note_id,
                "failed",
                None,
                Some("Enhancement worker is not running".into()),
            )
            .await;
        return Err("Enhancement worker is not running".to_string());
    }

    Ok(())
}

pub struct EnhancementJob {
    pub req: EnrichRequest,
    pub fallback: Option<EnrichmentDialogState>,
    queued_at: Instant,
}

const ENHANCEMENT_TIMEOUT: Duration = Duration::from_secs(120);
const ENHANCEMENT_WORKERS: usize = 3;

/// Spawns a pool of workers that process enhancement jobs concurrently.
/// Each worker pulls from the shared channel independently.
pub async fn run_enhancement_worker_pool(state: Arc<AppState>, rx: mpsc::Receiver<EnhancementJob>) {
    let shared_rx = Arc::new(tokio::sync::Mutex::new(rx));
    info!(
        "[pool] Starting {} enhancement workers",
        ENHANCEMENT_WORKERS
    );

    let mut handles = Vec::new();
    for worker_id in 0..ENHANCEMENT_WORKERS {
        let state = state.clone();
        let rx = shared_rx.clone();
        handles.push(tokio::spawn(async move {
            enhancement_worker_loop(worker_id, state, rx).await;
        }));
    }

    // If any worker exits, they all should (channel closed)
    for handle in handles {
        let _ = handle.await;
    }
    warn!("[pool] All enhancement workers stopped");
}

async fn enhancement_worker_loop(
    worker_id: usize,
    state: Arc<AppState>,
    rx: Arc<tokio::sync::Mutex<mpsc::Receiver<EnhancementJob>>>,
) {
    info!("[worker-{}] Started", worker_id);
    loop {
        // Hold the Mutex only long enough to pull the next job
        let job = {
            let mut rx = rx.lock().await;
            rx.recv().await
        };
        let Some(job) = job else {
            info!("[worker-{}] Channel closed, shutting down", worker_id);
            break;
        };

        let note_id = job.req.note_id;
        let started = Instant::now();
        info!(
            note_id,
            worker_id,
            stage = "worker_started",
            queue_wait_ms = job.queued_at.elapsed().as_millis(),
            "Enhancement worker accepted card"
        );
        info!("[worker-{}] Processing note {}", worker_id, note_id);
        update_enhancement_queue_item(&state, note_id, EnhancementQueueState::Running).await;
        info!("Starting enhancement for note {}", note_id);

        let fallback_event = job.fallback.as_ref().map(|entry| entry.event.clone());
        let fallback_card_ids = job
            .fallback
            .as_ref()
            .map(|entry| entry.card_ids.clone())
            .unwrap_or_default();

        let result = AssertUnwindSafe(tokio::time::timeout(ENHANCEMENT_TIMEOUT, async {
            ensure_review_saved(&state, note_id).await?;
            state
                .db
                .update_review_card(note_id, "running", None, None)
                .await
                .map_err(|error| format!("Could not save enhancement status: {error}"))?;
            perform_enrichment(&state, &job.req, fallback_event, fallback_card_ids).await
        }))
        .catch_unwind()
        .await;

        let (tags_to_add, tags_to_remove, tag_note_id) = match &result {
            Ok(Ok(Ok((add, remove, dialog)))) => (
                add.clone(),
                remove.clone(),
                dialog.event.grouped_into.unwrap_or(note_id),
            ),
            _ => (Vec::new(), Vec::new(), note_id),
        };

        let enhancement_result = match result {
            Ok(Ok(Ok((_, _, mut dialog)))) => {
                if job.req.send_defaults
                    && !job.fallback.as_ref().is_some_and(|c| c.skip_confirmation)
                {
                    dialog.source = EnrichmentSource::DefaultsApplied;
                    queue_pending_enrichment(&state, dialog.clone()).await;
                }
                info!("Successfully enriched note {}", note_id);
                EnhancementResult {
                    note_id,
                    success: true,
                    defaults_applied: job.req.send_defaults,
                    message: match dialog.event.grouped_into {
                        Some(id) => format!("Context saved to note #{id}"),
                        None => format!("Note #{note_id} enhanced successfully"),
                    },
                }
            }
            Ok(Ok(Err(error))) => {
                error!("Enrichment failed for note {}: {}", note_id, error);
                requeue_failed_enrichment(&state, job.fallback).await;
                EnhancementResult {
                    note_id,
                    success: false,
                    message: format!("Enhancement failed for note #{}: {}", note_id, error),
                    defaults_applied: false,
                }
            }
            Ok(Err(_)) => {
                error!(
                    "Enrichment timed out for note {} after {}s",
                    note_id,
                    ENHANCEMENT_TIMEOUT.as_secs()
                );
                requeue_failed_enrichment(&state, job.fallback).await;
                EnhancementResult {
                    note_id,
                    success: false,
                    message: format!("Enhancement timed out for note #{}", note_id),
                    defaults_applied: false,
                }
            }
            Err(_) => {
                error!("Enhancement task panicked for note {}", note_id);
                requeue_failed_enrichment(&state, job.fallback).await;
                EnhancementResult {
                    note_id,
                    success: false,
                    message: format!("Enhancement panicked for note #{}", note_id),
                    defaults_applied: false,
                }
            }
        };

        if !enhancement_result.success {
            let _ = state
                .db
                .update_review_card(
                    note_id,
                    "failed",
                    None,
                    Some(enhancement_result.message.clone()),
                )
                .await;
        }
        remove_enhancement_queue_item(&state, note_id).await;
        let _ = state.enhancement_result_tx.send(enhancement_result);
        info!(
            note_id,
            worker_id,
            stage = "result_published",
            elapsed_ms = started.elapsed().as_millis(),
            "Enhancement result sent to browsers"
        );
        // Optional tag bookkeeping follows the confirmed field update and its
        // UI notification; it cannot hold up the success checkmark.
        if !tags_to_add.is_empty() || !tags_to_remove.is_empty() {
            let client = state.anki_client.read().await.clone();
            if !tags_to_add.is_empty() {
                if let Err(error) = client
                    .add_tags(&[tag_note_id], &tags_to_add.join(" "))
                    .await
                {
                    warn!("Failed to add tags to note {}: {}", note_id, error);
                }
            }
            // Removal wins when a tag is configured in both lists.
            if !tags_to_remove.is_empty() {
                if let Err(error) = client
                    .remove_tags(&[tag_note_id], &tags_to_remove.join(" "))
                    .await
                {
                    warn!("Failed to remove tags from note {}: {}", note_id, error);
                }
            }
        }
        state.encounter_refresh.notify_one();
        info!(
            "[worker-{}] Finished note {}, ready for next job",
            worker_id, note_id
        );
    }
}

async fn save_mining_history_entry(
    state: &Arc<AppState>,
    req: &EnrichRequest,
    media_ctx: &MediaContext,
    fallback_event: Option<NewCardEvent>,
    fallback_card_ids: Vec<i64>,
) -> Result<EnrichmentDialogState, String> {
    let config = state.config.read().await.clone();
    let event = match fallback_event {
        Some(event) => event,
        None => {
            let anki_client = state.anki_client.read().await.clone();
            match fetch_note_event(anki_client, &config, req.note_id).await {
                Some(event) => event,
                None => {
                    warn!(
                        "Skipping mining history save for note {} because no note snapshot was available",
                        req.note_id
                    );
                    return Err("Could not save the enhanced note for review".into());
                }
            }
        }
    };

    // The successful write already tells us the new contents. Neither notesInfo
    // nor findCards belongs between Anki's confirmation and the success event.
    let card_ids = if fallback_card_ids.is_empty() {
        state
            .db
            .review_dialog(req.note_id)
            .await
            .ok()
            .flatten()
            .map(|d| d.card_ids)
            .unwrap_or_default()
    } else {
        fallback_card_ids
    };

    let now = Utc::now();
    let created_at = state
        .db
        .get_mined_note_by_note_id(req.note_id)
        .await
        .ok()
        .flatten()
        .map(|entry| entry.created_at)
        .unwrap_or(now);

    let entry = MiningHistoryEntry {
        note_id: req.note_id,
        card_ids,
        history_id: req
            .item_id
            .clone()
            .unwrap_or_else(|| scoped_history_id(media_ctx.server_kind, &media_ctx.item_id)),
        server_kind: media_ctx.server_kind,
        item_id: media_ctx.item_id.clone(),
        media_source_id: media_ctx.media_source_id.clone(),
        file_path: media_ctx.file_path.clone(),
        title: media_ctx.title.clone(),
        event,
        start_ms: req.start_ms,
        end_ms: req.end_ms,
        generate_avif: req.generate_avif,
        matched_line_index: req.matched_line_index,
        included_line_first: req.included_line_first,
        included_line_last: req.included_line_last,
        created_at,
        updated_at: now,
    };

    let dialog = entry.dialog_state();
    if let Err(error) = state.db.upsert_mined_note(entry).await {
        if dialog.event.grouped_into.is_some() {
            return Err(format!("Could not save grouped mining history: {error}"));
        }
        warn!(
            "Failed to persist mining history for note {}: {}",
            req.note_id, error
        );
    }
    state
        .db
        .finish_review_enhancement(dialog.clone(), req.confirm_review)
        .await
        .map_err(|e| format!("Anki was updated, but saving the card for review failed: {e}"))?;
    Ok(dialog)
}

async fn generate_and_store_screenshot(
    anki_client: &Arc<AnkiClient>,
    source: &str,
    media_name: &str,
    episode_code: Option<&str>,
    chapter_title: Option<&str>,
    capture_time_ms: i64,
    line_time_ms: i64,
    note_id: i64,
    static_format: crate::config::StaticScreenshotFormat,
) -> Option<String> {
    info!(
        "[enhance {}] Capturing screenshot fallback at {}ms...",
        note_id, capture_time_ms
    );
    match enrichment_stage(
        "static_image",
        media::generate_screenshot(source, capture_time_ms, static_format),
    )
    .await
    {
        Ok(image) => {
            let ss_filename = anki_media_filename(
                media_name,
                episode_code,
                chapter_title,
                line_time_ms,
                note_id,
                Some("ss"),
                image.format.extension(),
            );
            let ss_b64 = media::to_base64(&image.data);
            let picture_html = match enrichment_stage(
                "static_image_upload",
                anki_client.store_media_file(&ss_filename, &ss_b64),
            )
            .await
            {
                Ok(stored_filename) => {
                    info!("[enhance {}] Screenshot stored in Anki", note_id);
                    Some(format!("<img src=\"{}\">", stored_filename))
                }
                Err(error) => {
                    warn!(
                        "[enhance {}] Failed to store screenshot in Anki: {}",
                        note_id, error
                    );
                    None
                }
            };
            media::cleanup_temp_file(&image.path).await;
            picture_html
        }
        Err(error) => {
            warn!(
                "[enhance {}] Screenshot generation failed (continuing without): {}",
                note_id, error
            );
            None
        }
    }
}

async fn wait_for_reusable_assets(
    state: &Arc<AppState>,
    source_note_id: i64,
) -> Option<ReusableAssets> {
    loop {
        if let Some(assets) = state
            .reusable_assets
            .read()
            .await
            .get(&source_note_id)
            .cloned()
        {
            return Some(assets);
        }

        let source_still_processing = state
            .enhancement_queue
            .read()
            .await
            .iter()
            .any(|item| item.note_id == source_note_id);
        if !source_still_processing {
            return None;
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Sanitize a string into a single Anki tag component. Anki separates tags by
/// whitespace and nests them with `::`, so collapse whitespace to underscores
/// and neutralize stray colons that would otherwise create unintended nesting.
fn sanitize_tag_component(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_")
        .replace(':', "_")
}

fn media_filename_component(value: &str) -> String {
    const MAX_CHARS: usize = 64;

    let mut component = String::with_capacity(value.len().min(MAX_CHARS));
    let mut kept = 0;
    let mut separator_pending = false;
    for character in value.trim().chars() {
        let is_separator = character.is_whitespace()
            || character.is_control()
            || matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            );
        if is_separator {
            separator_pending = !component.is_empty();
            continue;
        }
        if kept >= MAX_CHARS {
            break;
        }
        if separator_pending && !component.ends_with('_') {
            component.push('_');
        }
        separator_pending = false;
        component.push(character);
        kept += 1;
    }

    component
        .trim_matches(|character| matches!(character, '.' | '_'))
        .to_string()
}

fn media_timestamp(time_ms: i64) -> String {
    let total_ms = time_ms.max(0);
    let milliseconds = total_ms % 1000;
    let total_seconds = total_ms / 1000;
    let seconds = total_seconds % 60;
    let total_minutes = total_seconds / 60;
    let minutes = total_minutes % 60;
    let hours = total_minutes / 60;
    format!("{hours:02}-{minutes:02}-{seconds:02}-{milliseconds:03}")
}

fn episode_code_from_title(title: &str) -> Option<String> {
    title.split_whitespace().find_map(|token| {
        let token = token.trim_matches(|character: char| !character.is_ascii_alphanumeric());
        let upper = token.to_ascii_uppercase();
        let body = upper.strip_prefix('S')?;
        let (season, episode) = body.split_once('E')?;
        if season.is_empty()
            || episode.is_empty()
            || !season.chars().all(|character| character.is_ascii_digit())
            || !episode.chars().all(|character| character.is_ascii_digit())
        {
            return None;
        }
        Some(format!(
            "S{:02}E{:02}",
            season.parse::<u32>().ok()?,
            episode.parse::<u32>().ok()?
        ))
    })
}

/// Build a readable, Windows-safe Anki media filename from the series/title,
/// episode or audiobook chapter, exact subtitle-line time, and unique note ID.
fn anki_media_filename(
    media_name: &str,
    episode_code: Option<&str>,
    chapter_title: Option<&str>,
    time_ms: i64,
    unique_id: i64,
    suffix: Option<&str>,
    extension: &str,
) -> String {
    let mut stem = media_filename_component(media_name);
    if stem.is_empty() {
        stem.push_str("media");
    }
    let episode_or_chapter = episode_code
        .map(media_filename_component)
        .filter(|component| !component.is_empty())
        .or_else(|| {
            chapter_title
                .map(media_filename_component)
                .filter(|component| !component.is_empty())
        });
    if let Some(component) = episode_or_chapter {
        stem.push('_');
        stem.push_str(&component);
    }
    stem.push('_');
    stem.push_str(&media_timestamp(time_ms));
    stem.push('_');
    stem.push_str(&unique_id.to_string());

    match suffix {
        Some(suffix) => format!("{stem}_{suffix}.{extension}"),
        None => format!("{stem}.{extension}"),
    }
}

#[cfg(test)]
mod media_filename_tests {
    use super::{anki_media_filename, episode_code_from_title};

    #[test]
    fn uses_series_episode_line_time_and_unique_note_id_for_video() {
        assert_eq!(
            episode_code_from_title("The Apothecary Diaries S01E21 - How to Buy Out a Contract")
                .as_deref(),
            Some("S01E21")
        );
        assert_eq!(
            anki_media_filename(
                "The Apothecary Diaries",
                Some("S01E21"),
                None,
                83_456,
                1_786_507_682_038,
                None,
                "opus"
            ),
            "The_Apothecary_Diaries_S01E21_00-01-23-456_1786507682038.opus"
        );
    }

    #[test]
    fn uses_readable_series_chapter_and_line_time_for_audiobooks() {
        assert_eq!(
            anki_media_filename(
                "陰の実力者になりたくて！",
                None,
                Some("チャプター 2"),
                83_456,
                1_786_507_682_038,
                None,
                "opus"
            ),
            "陰の実力者になりたくて！_チャプター_2_00-01-23-456_1786507682038.opus"
        );
    }

    #[test]
    fn replaces_windows_reserved_characters() {
        let filename = anki_media_filename(
            "Series:/\\*?\"<>| あ",
            None,
            None,
            500,
            123,
            Some("ss"),
            "webp",
        );
        assert_eq!(filename, "Series_あ_00-00-00-500_123_ss.webp");
        assert!(
            !filename
                .chars()
                .any(|character| "\\/:*?\"<>|".contains(character))
        );
    }
}

#[tracing::instrument(name = "anki_enhancement", skip_all, fields(note_id = req.note_id))]
async fn perform_enrichment(
    state: &Arc<AppState>,
    req: &EnrichRequest,
    fallback_event: Option<NewCardEvent>,
    fallback_card_ids: Vec<i64>,
) -> Result<(Vec<String>, Vec<String>, EnrichmentDialogState), String> {
    let note_id = req.note_id;
    let result = async {
        info!(
            "[enhance {}] Resolving media context (item_id={:?})...",
            note_id, req.item_id
        );
        let media_ctx = resolve_media_context(state, req.item_id.as_deref()).await?;
        info!(
            "[enhance {}] Media context resolved: {} (server={:?}, item={}, source={})",
            note_id,
            media_ctx.title,
            media_ctx.server_kind,
            media_ctx.item_id,
            media_ctx.media_source_id
        );

        let mut config = state.config.read().await.clone();
        if let Some(fields) = crate::word_mining::db::note_fields(state.db.db_path.clone(), note_id)
            .await
            .map_err(|e| e.to_string())?
        {
            config.anki.grouping.match_field = fields.word;
            config.anki.fields.sentence = fields.sentence;
            config.anki.fields.sentence_audio = fields.audio;
            config.anki.fields.picture = fields.picture;
            config.anki.fields.source_name = Some(fields.source);
            config.anki.fields.sentence_translation = None;
        }
        let server_opt = get_server(state, media_ctx.server_kind).await;
        let anki_client = state.anki_client.read().await.clone();

        let mut receipt = crate::grouping::merge_receipt(&state.db, note_id)
            .await
            .map_err(|e| e.to_string())?;
        let mut tags_to_add = config.anki.add_tags.clone();
        if req.watch_encounters && config.anki.grouping.encounters.enabled {
            tags_to_add.push("gsm_watch".into());
        }
        if config.anki.series_tag_enabled {
            // Prefer the series name reported by the media server; fall back to
            // the bare title for movies / one-offs that have no series.
            let series_source = media_ctx.series_name.as_deref().unwrap_or(&media_ctx.title);
            let series = sanitize_tag_component(series_source);
            if series.is_empty() {
                warn!(
                    "[enhance {}] Series tag enabled but no series/title available",
                    note_id
                );
            } else {
                let parent = config.anki.series_tag_parent.trim();
                if parent.is_empty() {
                    tags_to_add.push(series);
                } else {
                    tags_to_add.push(format!("{}::{}", parent, series));
                }
            }
        }

        if let Some(pending) = receipt.as_mut().filter(|r| !r.complete) {
            let _guard = state.grouping_lock.lock().await;
            let choice = req
                .grouping
                .as_ref()
                .ok_or_else(|| "Choose how to finish the previous merge".to_owned())?;
            if let Some(id) = choice.target_note_id {
                if id != pending.target {
                    return Err("Finish the previous merge before choosing another original".into());
                }
                pending.choice.delete_duplicate = choice.delete_duplicate;
                pending.save(&state.db).await.map_err(|e| e.to_string())?;
                let choice = pending.choice.clone();
                return finish_merge(
                    state,
                    &anki_client,
                    &config.anki,
                    req,
                    &media_ctx,
                    &choice,
                    receipt,
                    &tags_to_add,
                )
                .await;
            }
            pending
                .keep_duplicate(&state.db, &anki_client, &config.anki)
                .await
                .map_err(|e| e.to_string())?;
            receipt = None;
        }

        let reused_assets = if let Some(source_note_id) = req.reuse_assets_from_note_id {
            info!(
                "[enhance {}] Waiting to re-use assets from note {}...",
                note_id, source_note_id
            );
            wait_for_reusable_assets(state, source_note_id).await
        } else {
            None
        };

        let assets = if let Some(assets) = reused_assets {
            info!("[enhance {}] Re-using cached mining assets", note_id);
            assets
        } else {
            if req.reuse_assets_from_note_id.is_some() {
                warn!(
                    "[enhance {}] Requested assets were unavailable; generating new assets",
                    note_id
                );
            }

            info!("[enhance {}] Resolving media source...", note_id);
            let source = media::resolve_media_source(
                &config,
                server_opt.as_deref(),
                &media_ctx.item_id,
                &media_ctx.media_source_id,
                media_ctx.file_path.as_deref(),
            )
            .map_err(|error| format!("Failed to resolve media source: {}", error))?;
            info!("[enhance {}] Media source resolved", note_id);

            let media_probe =
                match enrichment_stage("media_probe", media::probe_media(&source, req.start_ms))
                    .await
                {
                    Ok(probe) => Some(probe),
                    Err(error) => {
                        warn!(
                            "[enhance {}] Could not inspect media streams/chapters: {}",
                            note_id, error
                        );
                        None
                    }
                };
            let fallback_audio_only = media_ctx
                .file_path
                .as_deref()
                .is_some_and(media::is_likely_audio_only)
                || media::is_likely_audio_only(&source);
            let audio_only = media_probe
                .as_ref()
                .map(|probe| !probe.has_visual_video)
                .unwrap_or(fallback_audio_only);
            let chapter_title = media_probe
                .as_ref()
                .and_then(|probe| probe.chapter_title.as_deref());
            let media_name = media_ctx.series_name.as_deref().unwrap_or(&media_ctx.title);
            let episode_code = (!audio_only)
                .then(|| episode_code_from_title(&media_ctx.title))
                .flatten();

            info!(
                "[enhance {}] Extracting audio ({}ms - {}ms)...",
                note_id, req.start_ms, req.end_ms
            );
            let (audio_track_index, audio_track_ordinal) =
                note_audio_mapping(state, Some(note_id)).await;
            let audio_codec = config.mining.audio_codec;
            let audio_data = enrichment_stage(
                "audio_extraction",
                state.audio_cache.extract(
                    &source,
                    req.start_ms,
                    req.end_ms,
                    audio_track_index,
                    audio_track_ordinal,
                    audio_codec,
                ),
            )
            .await
            .map_err(|error| format!("Audio extraction failed: {}", error))?;
            let audio_filename = anki_media_filename(
                media_name,
                episode_code.as_deref(),
                chapter_title,
                req.start_ms,
                note_id,
                None,
                audio_codec.extension(),
            );
            let audio_b64 = media::to_base64(&audio_data);
            info!(
                "[enhance {}] Audio extracted ({} bytes), storing in Anki as {}...",
                note_id,
                audio_data.len(),
                audio_filename
            );

            let audio_filename = enrichment_stage(
                "audio_upload",
                anki_client.store_media_file(&audio_filename, &audio_b64),
            )
            .await
            .map_err(|error| format!("Failed to store audio: {}", error))?;
            info!("[enhance {}] Audio stored in Anki", note_id);

            let mut picture_html = String::new();
            let mid_ms = (req.start_ms + req.end_ms) / 2;
            if req.generate_avif && !audio_only {
                let avif_encoder = config.mining.animated_screenshot_encoder;
                info!(
                    "[enhance {}] Generating AVIF with {} ({}ms - {}ms)...",
                    note_id,
                    avif_encoder.as_str(),
                    req.start_ms,
                    req.end_ms
                );
                match enrichment_stage(
                    "animated_image",
                    media::generate_avif(&source, req.start_ms, req.end_ms, &config.mining),
                )
                .await
                {
                    Ok((avif_path, avif_data)) => {
                        let avif_filename = anki_media_filename(
                            media_name,
                            episode_code.as_deref(),
                            chapter_title,
                            req.start_ms,
                            note_id,
                            None,
                            "avif",
                        );
                        let avif_b64 = media::to_base64(&avif_data);
                        match enrichment_stage(
                            "animated_image_upload",
                            anki_client.store_media_file(&avif_filename, &avif_b64),
                        )
                        .await
                        {
                            Ok(stored_filename) => {
                                picture_html = format!("<img src=\"{}\">", stored_filename);
                            }
                            Err(error) => warn!("Failed to store AVIF in Anki: {}", error),
                        }
                        media::cleanup_temp_file(&avif_path).await;
                    }
                    Err(error) => warn!(
                        "[enhance {}] AVIF generation failed (continuing without): {}",
                        note_id, error
                    ),
                }
            } else if req.generate_avif {
                info!("[enhance {}] Skipping AVIF for audio-only media", note_id);
            }

            if picture_html.is_empty() && !audio_only {
                if let Some(screenshot_html) = generate_and_store_screenshot(
                    &anki_client,
                    &source,
                    media_name,
                    episode_code.as_deref(),
                    chapter_title,
                    mid_ms,
                    req.start_ms,
                    note_id,
                    config.mining.static_screenshot_format,
                )
                .await
                {
                    picture_html = screenshot_html;
                }
            }

            ReusableAssets {
                audio_html: format!("[sound:{}]", audio_filename),
                picture_html,
                clear_picture: audio_only,
            }
        };

        let mut fields = HashMap::new();
        fields.insert(
            config.anki.fields.sentence_audio.clone(),
            assets.audio_html.clone(),
        );
        if !assets.picture_html.is_empty() {
            fields.insert(
                config.anki.fields.picture.clone(),
                assets.picture_html.clone(),
            );
        } else if assets.clear_picture {
            // Retrying a note that was previously given an attached-cover AVIF
            // should remove that broken image from the card.
            fields.insert(config.anki.fields.picture.clone(), String::new());
        }
        if let Some(sentence) = req.sentence.clone() {
            fields.insert(config.anki.fields.sentence.clone(), sentence);
        }
        if let Some(translation_field) = config.anki.fields.sentence_translation.as_ref() {
            if !translation_field.is_empty() {
                if let Some(translation) = req.translation.as_ref() {
                    fields.insert(translation_field.clone(), translation.clone());
                }
            }
        }
        if let Some(source_field) = config.anki.fields.source_name.as_ref() {
            if !source_field.is_empty() {
                fields.insert(source_field.clone(), media_ctx.title.clone());
            }
        }

        fields.retain(|name, _| !name.is_empty());
        let _guard = state.grouping_lock.lock().await;
        let write_id = receipt.as_ref().map_or(note_id, |r| r.target);
        if let Some(r) = &receipt {
            r.check_collection(&anki_client, &config.anki)
                .await
                .map_err(|e| e.to_string())?;
        }
        let protected = receipt.is_some()
            || config.anki.grouping.enabled
            || config.anki.grouping.encounters.enabled
            || state
                .db
                .is_group_target(note_id)
                .await
                .map_err(|e| e.to_string())?;
        let patch = if protected {
            let current = crate::grouping::fetch(&anki_client, write_id)
                .await
                .map_err(|e| e.to_string())?;
            if (config.anki.grouping.enabled || config.anki.grouping.encounters.enabled)
                && fields.contains_key(config.anki.grouping.match_field.trim())
            {
                return Err(
                    "The match field must be different from the mapped context fields".into(),
                );
            }
            crate::grouping::edit_context(&current, note_id, &config.anki, &fields)
                .map_err(|e| e.to_string())?
        } else {
            fields.clone()
        };
        if req
            .grouping
            .as_ref()
            .is_some_and(|c| c.target_note_id.is_some())
        {
            anki_client
                .deselect_for_merge(write_id)
                .await
                .map_err(|e| e.to_string())?;
        }
        enrichment_stage(
            "note_fields_update",
            anki_client.update_note_fields(write_id, patch.clone(), None, None),
        )
        .await
        .map_err(|e| format!("Failed to update note: {e}"))?;
        state.reusable_assets.write().await.insert(note_id, assets);
        if receipt.is_none() {
            if let Some(choice) = req.grouping.as_ref().filter(|c| c.target_note_id.is_some()) {
                let saved = crate::grouping::fetch(&anki_client, note_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if !patch
                    .iter()
                    .all(|(k, v)| saved.fields.get(k).is_some_and(|f| &f.value == v))
                {
                    return Err(
                        "Anki did not retain the new note fields. Close its editor and retry."
                            .into(),
                    );
                }
                return finish_merge(
                    state,
                    &anki_client,
                    &config.anki,
                    req,
                    &media_ctx,
                    choice,
                    None,
                    &tags_to_add,
                )
                .await;
            }
        }
        drop(_guard);
        let mut saved_event = fallback_event;
        if let Some(event) = saved_event.as_mut() {
            for (name, value) in &fields {
                let order = event.fields.get(name).map(|f| f.order).unwrap_or(0);
                event.fields.insert(
                    name.clone(),
                    crate::anki::NoteField {
                        value: value.clone(),
                        order,
                    },
                );
            }
            if let Some(sentence) = fields.get(&config.anki.fields.sentence) {
                event.sentence = sentence.clone();
            }
        }
        info!("[enhance {}] Saving mining history entry...", note_id);
        let history_started = Instant::now();
        let dialog =
            save_mining_history_entry(state, req, &media_ctx, saved_event, fallback_card_ids)
                .await?;
        info!(
            stage = "mining_history_saved",
            elapsed_ms = history_started.elapsed().as_millis(),
            "Mining history save finished"
        );
        info!("[enhance {}] Enhancement complete", note_id);
        Ok((tags_to_add, config.anki.remove_tags.clone(), dialog))
    }
    .await;

    result
}

async fn finish_merge(
    state: &Arc<AppState>,
    client: &AnkiClient,
    config: &crate::config::AnkiConfig,
    req: &EnrichRequest,
    media: &MediaContext,
    choice: &crate::grouping::Choice,
    receipt: Option<crate::grouping::Receipt>,
    tags: &[String],
) -> Result<(Vec<String>, Vec<String>, EnrichmentDialogState), String> {
    let (mut receipt, cards) = crate::grouping::apply_merge(
        client,
        &state.db,
        config,
        req.note_id,
        choice,
        receipt,
        tags,
        &config.remove_tags,
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut event = receipt.source.clone();
    event.grouped_into = Some(receipt.target);
    let dialog = save_mining_history_entry(state, req, media, Some(event), cards).await?;
    receipt.finish();
    receipt.save(&state.db).await.map_err(|e| e.to_string())?;
    state.encounter_refresh.notify_one();
    Ok((vec![], vec![], dialog))
}

fn default_enrichment(
    card: &EnrichmentDialogState,
    native: Option<&SubtitleTrack>,
) -> Option<EnrichRequest> {
    let (start_ms, end_ms) = (card.start_ms?, card.end_ms?);
    let translation = native
        .map(|track| {
            track
                .lines
                .iter()
                .filter(|line| {
                    (line.start_ms >= start_ms && line.end_ms <= end_ms)
                        || (line.start_ms.abs_diff(start_ms) <= 500
                            && line.end_ms.abs_diff(end_ms) <= 500)
                })
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_owned()
        })
        .filter(|text| !text.is_empty());
    Some(EnrichRequest {
        grouping: None,
        watch_encounters: false,
        note_id: card.event.note_id,
        sentence: Some(
            card.matched_text
                .as_deref()
                .map(|cue| crate::subtitle::matched_sentence(cue, &card.event.sentence))
                .unwrap_or_else(|| card.event.sentence.clone()),
        ),
        translation,
        start_ms,
        end_ms,
        generate_avif: card.generate_avif?,
        matched_line_index: card.matched_line_index,
        included_line_first: card.included_line_first,
        included_line_last: card.included_line_last,
        item_id: card.history_id.clone(),
        reuse_assets_from_note_id: None,
        confirm_review: false,
        send_defaults: true,
    })
}

pub async fn run_new_card_processor(
    state: Arc<AppState>,
    mut rx: mpsc::Receiver<NewCardNotification>,
) {
    use std::hash::{Hash, Hasher};
    // A bounded writer queue keeps slow disks away from subsequent cards too.
    let (save_tx, mut save_rx) = mpsc::channel::<i64>(128);
    let save_state = state.clone();
    let writer = tokio::spawn(async move {
        while let Some(note_id) = save_rx.recv().await {
            if let Err(error) = ensure_review_saved(&save_state, note_id).await {
                error!(note_id, stage = "review_save_failed", %error, "Snapshot remains in memory; confirmation will retry the save");
            }
        }
    });
    let mut seen = std::collections::HashSet::new();
    let mut last_session: Option<(String, String)> = None;
    let mut last_note_at = std::time::Instant::now();
    while let Some(notification) = rx.recv().await {
        let received_at = notification.received_at;
        let intake_source = notification.source;
        let note_id = notification.event.note_id;
        info!(
            note_id,
            stage = "matching",
            intake_source,
            queue_wait_ms = received_at.elapsed().as_millis(),
            "Matching received card to subtitle context"
        );
        let Some((candidate, track)) = prepare_enrichment_candidate(&state, notification).await
        else {
            info!(
                note_id,
                stage = "intake_ignored",
                "No subtitle match in the active mining context"
            );
            continue;
        };

        if !seen.insert(candidate.event.note_id) {
            info!(
                note_id,
                stage = "intake_duplicate",
                "Card already published"
            );
            continue;
        }
        let needs_card_ids = candidate.card_ids.is_empty();
        let note_id = candidate.event.note_id;
        let live_id = state
            .session_rx
            .borrow()
            .now_playing
            .as_ref()
            .map(|np| np.history_id.clone());
        let native_track = if candidate.history_id.is_some() && candidate.history_id == live_id {
            state.native_subtitles.read().await.clone()
        } else {
            None
        };
        let send_defaults = !candidate
            .grouping
            .as_ref()
            .is_some_and(|p| p.requires_choice())
            && candidate.source == EnrichmentSource::Pending
            && state.config.read().await.mining.send_defaults_on_detection;
        let defaults = if send_defaults {
            // A replayed notification after restart must not replace a user's edits.
            match state.db.review_dialog(note_id).await {
                Ok(Some(_)) => continue,
                Ok(None) => default_enrichment(&candidate, native_track.as_ref()),
                Err(error) => {
                    warn!(note_id, %error, "Could not check saved card; leaving defaults for manual review");
                    None
                }
            }
        } else {
            None
        };

        // Preserve the exact SRT and grouping before enhancement. Changing the
        // playback source/track or returning after a long break starts a session.
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        for line in &track.lines {
            (line.start_ms, line.end_ms, &line.text).hash(&mut hash);
        }
        if let Some(native) = &native_track {
            for line in &native.lines {
                (line.start_ms, line.end_ms, &line.text).hash(&mut hash);
            }
        }
        let audio_mapping =
            resolve_audio_mapping(&state, *state.selected_audio_track.read().await).await;
        audio_mapping.hash(&mut hash);
        let scope = format!(
            "{:?}:{:?}:{}",
            candidate.history_id,
            state.session_rx.borrow().active_session_id,
            hash.finish()
        );
        if last_session.as_ref().is_none_or(|(key, _)| key != &scope)
            || last_note_at.elapsed() > Duration::from_secs(30 * 60)
        {
            last_session = Some((scope, uuid::Uuid::new_v4().to_string()));
        }
        last_note_at = std::time::Instant::now();
        let title = resolve_media_context(&state, candidate.history_id.as_deref())
            .await
            .map(|ctx| ctx.title)
            .unwrap_or_else(|_| "Mining session".into());
        {
            let mut saves = state.pending_review_saves.write().await;
            saves.retain(|_, snapshot| snapshot.created_at.elapsed() < Duration::from_secs(600));
            saves.insert(
                note_id,
                Arc::new(PendingReviewSave {
                    session_id: last_session.as_ref().unwrap().1.clone(),
                    title,
                    track,
                    native_track,
                    candidate: candidate.clone(),
                    audio_mapping,
                    saved: OnceCell::new(),
                    created_at: Instant::now(),
                }),
            );
        }

        // The browser can immediately auto-enhance or skip a published card.
        // Its snapshot is registered above. Only actions which mutate the card
        // wait for persistence; showing it and preparing audio do not.
        if let Some(req) = defaults {
            if let Err(error) = enqueue_enhancement_job(&state, req, Some(candidate.clone())).await
            {
                if ensure_review_saved(&state, note_id).await.is_ok() {
                    let _ = state
                        .db
                        .update_review_card(note_id, "failed", None, Some(error))
                        .await;
                }
                requeue_failed_enrichment(&state, Some(candidate)).await;
            }
        } else if candidate.source == EnrichmentSource::Pending {
            queue_pending_enrichment(&state, candidate).await;
        } else {
            let _ = state.new_card_tx.send(candidate);
        }
        info!(
            note_id,
            stage = "card_published",
            intake_source,
            elapsed_ms = received_at.elapsed().as_millis(),
            listeners = state.new_card_tx.receiver_count(),
            "Card matched and published to browsers; disk save runs separately"
        );
        if save_tx.send(note_id).await.is_err() {
            break;
        }

        if needs_card_ids {
            match state.card_lookup_semaphore.clone().try_acquire_owned() {
                Ok(permit) => {
                    let state = state.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        backfill_pending_card_ids(&state, note_id).await;
                    });
                }
                Err(_) => tracing::debug!(
                    "Skipping optional card-id backfill for note {} because lookup capacity is full",
                    note_id
                ),
            }
        }
    }
    drop(save_tx);
    let _ = writer.await;
}

/// Resolve the Anki card ids for a freshly-detected note out of band and patch
/// them into the pending enrichment entry. Keeping this off the critical path
/// lets the dialog surface immediately; the only consumer of these ids before
/// enrichment is open-by-card-id routing, which falls back to the note-id path
/// if it races ahead of this backfill.
async fn backfill_pending_card_ids(state: &Arc<AppState>, note_id: i64) {
    let started = Instant::now();
    let client = state.anki_client.read().await.clone();
    let ids = match client.find_cards_for_note(note_id).await {
        Ok(ids) if !ids.is_empty() => ids,
        Ok(_) => return,
        Err(error) => {
            warn!(
                "Failed to backfill card ids for note {}: {}",
                note_id, error
            );
            return;
        }
    };

    {
        let mut pending = state.pending_enrichments.write().await;
        if let Some(entry) = pending
            .iter_mut()
            .find(|entry| entry.event.note_id == note_id)
        {
            entry.card_ids = ids.clone();
        }
    }
    if let Err(error) = ensure_review_saved(state, note_id).await {
        warn!(note_id, %error, "Could not persist optional card IDs");
        return;
    }
    let _ = state.db.backfill_review_card_ids(note_id, ids).await;
    info!(
        note_id,
        stage = "card_ids_backfilled",
        elapsed_ms = started.elapsed().as_millis(),
        "Optional card lookup finished"
    );
}

async fn enrich_card(
    State(state): State<Arc<AppState>>,
    Json(req): Json<EnrichRequest>,
) -> Json<EnrichResponse> {
    let note_id = req.note_id;
    info!(
        "[REST] enrich_card called: note={}, item_id={:?}, start={}ms, end={}ms",
        note_id, req.item_id, req.start_ms, req.end_ms
    );
    let mut fallback = {
        let pending = state.pending_enrichments.read().await;
        let found = pending
            .iter()
            .find(|entry| entry.event.note_id == note_id)
            .cloned();
        info!(
            "[REST] note {} — pending fallback: {}",
            note_id,
            found.is_some()
        );
        found
    };
    if fallback.is_none() {
        fallback = lookup_dialog_state(&state, DialogLookup::NoteId(note_id))
            .await
            .ok()
            .flatten();
    }

    if let Some(card) = fallback.as_mut() {
        // Review may have been opened after a settings change or a new duplicate.
        if req.grouping.is_some() || card.grouping.is_none() {
            refresh_grouping(&state, card).await;
        }
    }
    match enqueue_enhancement_job(&state, req, fallback).await {
        Ok(()) => {
            remove_pending_enrichment(&state, note_id).await;
            info!("Queued enhancement for note {}", note_id);
            Json(EnrichResponse {
                success: true,
                error: None,
            })
        }
        Err(error) => {
            error!(
                "Failed to queue enhancement for note {}: {}",
                note_id, error
            );
            Json(EnrichResponse {
                success: false,
                error: Some(error),
            })
        }
    }
}

// === Subtitle match search ===

#[derive(Deserialize)]
struct SubtitleMatchRequest {
    sentence: String,
    /// If set, search history track; otherwise use active subtitle track.
    item_id: Option<String>,
}

#[derive(Serialize)]
struct SubtitleMatchResult {
    line_index: usize,
    score: f64,
    start_ms: i64,
    end_ms: i64,
    text: String,
}

async fn subtitle_matches(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SubtitleMatchRequest>,
) -> Json<Vec<SubtitleMatchResult>> {
    let track_opt: Option<SubtitleTrack> = if let Some(ref item_id) = req.item_id {
        let sh = state.subtitle_history.read().await;
        sh.get(item_id).cloned()
    } else {
        let subs = state.subtitles.read().await;
        subs.clone()
    };

    let track = match track_opt {
        Some(t) => t,
        None => return Json(Vec::new()),
    };

    let candidates = find_all_matching_lines(&track, &req.sentence);
    let results = candidates
        .into_iter()
        .filter_map(|(idx, score)| {
            track
                .lines
                .iter()
                .find(|l| l.index == idx)
                .map(|line| SubtitleMatchResult {
                    line_index: idx,
                    score,
                    start_ms: line.start_ms,
                    end_ms: line.end_ms,
                    text: line.text.clone(),
                })
        })
        .collect();

    Json(results)
}

async fn skip_enrichment(
    State(state): State<Arc<AppState>>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    if let Some(note_id) = body.get("note_id").and_then(|v| v.as_i64()) {
        info!(
            note_id,
            stage = "skip_requested",
            "User skipped enhancement"
        );
        if let Err(error) = ensure_review_saved(&state, note_id).await {
            return Json(serde_json::json!({"ok": false, "error": error}));
        }
        remove_pending_enrichment(&state, note_id).await;
        if body.get("defer_review").and_then(|v| v.as_bool()) != Some(true) {
            if let Err(error) = state
                .db
                .update_review_card(note_id, "skipped", None, None)
                .await
            {
                return Json(serde_json::json!({"ok": false, "error": error.to_string()}));
            }
        }
        let _ = state.review_saved_tx.send((note_id, true));
    }
    Json(serde_json::json!({"ok": true}))
}

async fn get_config(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let config = state.config.read().await;
    Json(public_config_json(&config))
}

fn public_config_json(config: &Config) -> serde_json::Value {
    let password_configured = config.tadoku.has_credentials();
    let mut value = serde_json::to_value(config).expect("Config is serializable");
    if let Some(anki) = value["anki"].as_object_mut() {
        anki.remove("api_key");
        anki.insert(
            "api_key_configured".into(),
            serde_json::json!(config.anki.api_key.is_some()),
        );
    }
    if let Some(tadoku) = value
        .get_mut("tadoku")
        .and_then(|value| value.as_object_mut())
    {
        tadoku.remove("password");
        tadoku.remove("session_cookie");
        tadoku.insert(
            "password_configured".to_string(),
            serde_json::json!(password_configured),
        );
    }
    value
}

async fn test_tadoku_connection(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    match crate::tadoku::test_connection(state.config.clone(), state.db.clone()).await {
        Ok(info) => Json(serde_json::json!({"ok": true, "connection": info})),
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

async fn refresh_tadoku_authentication(
    State(state): State<Arc<AppState>>,
) -> (StatusCode, Json<serde_json::Value>) {
    if !state.config.read().await.tadoku.has_credentials() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "authenticated": false,
                "error": "Save a Tadoku email and password first"
            })),
        );
    }
    match crate::tadoku::refresh_authentication(state.config.clone(), state.db.clone()).await {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({"authenticated": true})),
        ),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"authenticated": false, "error": error.to_string()})),
        ),
    }
}

async fn clear_tadoku_authentication(
    State(state): State<Arc<AppState>>,
) -> (StatusCode, Json<serde_json::Value>) {
    let mut config = state.config.write().await;
    let previous = config.tadoku.clone();
    config.tadoku.username.clear();
    config.tadoku.password.clear();
    config.tadoku.session_cookie.clear();
    if let Err(error) = state.db.save_config(config.clone()).await {
        config.tadoku = previous;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(
                serde_json::json!({"ok": false, "error": format!("Failed to clear Tadoku login: {error}")}),
            ),
        );
    }
    (StatusCode::OK, Json(serde_json::json!({"ok": true})))
}

async fn get_tadoku_candidates(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let (language_code, target_audio_language) = {
        let config = state.config.read().await;
        (
            config.tadoku.language_code.trim().to_ascii_lowercase(),
            config.target_language.clone(),
        )
    };
    match state
        .db
        .list_tadoku_candidates(language_code, target_audio_language)
        .await
    {
        Ok(candidates) => Json(serde_json::json!({"ok": true, "candidates": candidates})),
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

#[derive(Deserialize)]
struct TadokuCandidateUpdateRequest {
    title: Option<String>,
}

async fn update_tadoku_candidate(
    State(state): State<Arc<AppState>>,
    Path(history_id): Path<String>,
    Json(request): Json<TadokuCandidateUpdateRequest>,
) -> Json<serde_json::Value> {
    match state
        .db
        .set_tadoku_candidate_title(history_id, request.title)
        .await
    {
        Ok(()) => Json(serde_json::json!({"ok": true})),
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

#[derive(Deserialize)]
struct TadokuSyncRequest {
    history_ids: Vec<String>,
}

async fn sync_tadoku_candidates(
    State(state): State<Arc<AppState>>,
    Json(request): Json<TadokuSyncRequest>,
) -> Json<serde_json::Value> {
    match crate::tadoku::export_selected(
        state.config.clone(),
        state.db.clone(),
        request.history_ids,
    )
    .await
    {
        Ok(count) => Json(serde_json::json!({"ok": true, "synced_logs": count})),
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

#[derive(Deserialize)]
struct TadokuDeclineRequest {
    history_ids: Vec<String>,
}

async fn decline_tadoku_candidates(
    State(state): State<Arc<AppState>>,
    Json(request): Json<TadokuDeclineRequest>,
) -> Json<serde_json::Value> {
    match state
        .db
        .decline_tadoku_candidates(request.history_ids)
        .await
    {
        Ok(count) => Json(serde_json::json!({"ok": true, "declined_episodes": count})),
        Err(error) => Json(serde_json::json!({"ok": false, "error": error.to_string()})),
    }
}

#[derive(Serialize)]
struct ServerUsers {
    server_kind: MediaServerKind,
    users: Vec<MediaUser>,
    /// Populated when the user list could not be fetched from the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// List the users available on each enabled media server, for the per-server
/// user allowlist UI. Connection settings must be saved first, as this reads
/// from the live server clients.
async fn get_server_users(State(state): State<Arc<AppState>>) -> Json<Vec<ServerUsers>> {
    let servers = state.servers.read().await.clone();
    let mut result = Vec::new();
    for (kind, server) in servers {
        match server.get_users().await {
            Ok(users) => result.push(ServerUsers {
                server_kind: kind,
                users,
                error: None,
            }),
            Err(e) => {
                warn!("Failed to fetch users for {kind}: {}", e);
                result.push(ServerUsers {
                    server_kind: kind,
                    users: Vec::new(),
                    error: Some(e.to_string()),
                });
            }
        }
    }
    Json(result)
}

#[derive(Serialize)]
struct ServerLibraries {
    server_kind: MediaServerKind,
    libraries: Vec<MediaLibrary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

async fn get_server_libraries(State(state): State<Arc<AppState>>) -> Json<Vec<ServerLibraries>> {
    let servers = state.servers.read().await.clone();
    let mut result = Vec::new();
    for (kind, server) in servers {
        match server.get_libraries().await {
            Ok(libraries) => result.push(ServerLibraries {
                server_kind: kind,
                libraries,
                error: None,
            }),
            Err(error) => result.push(ServerLibraries {
                server_kind: kind,
                libraries: Vec::new(),
                error: Some(error.to_string()),
            }),
        }
    }
    Json(result)
}

async fn update_config(
    State(state): State<Arc<AppState>>,
    Json(mut new_config): Json<Config>,
) -> Json<serde_json::Value> {
    let grouping = &mut new_config.anki.grouping;
    grouping.match_field = grouping.match_field.trim().to_owned();
    if grouping.enabled || grouping.encounters.enabled {
        let fields = &new_config.anki.fields;
        if grouping.match_field.is_empty()
            || [&fields.sentence, &fields.picture, &fields.sentence_audio]
                .into_iter()
                .any(|s| s.trim().eq_ignore_ascii_case(&grouping.match_field))
            || [
                fields.source_name.as_deref(),
                fields.sentence_translation.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|s| s.trim().eq_ignore_ascii_case(&grouping.match_field))
        {
            return Json(
                serde_json::json!({"ok":false,"error":"Choose a match field distinct from the sentence, audio, picture, source and translation fields."}),
            );
        }
    }
    new_config.tadoku.normalize();
    if let Err(error) = new_config.mining.validate_avif_settings() {
        return Json(serde_json::json!({"ok": false, "error": error.to_string()}));
    }
    if let Err(error) = new_config.kechimochi.normalize_and_validate() {
        return Json(serde_json::json!({"ok": false, "error": error.to_string()}));
    }
    let mut config = state.config.write().await;
    merge_tadoku_secrets(&config.tadoku, &mut new_config.tadoku);
    // An omitted key keeps the credential for the same endpoint. An empty string clears it.
    if new_config.anki.api_key.is_none() && new_config.anki.url == config.anki.url {
        new_config.anki.api_key.clone_from(&config.anki.api_key);
    }
    new_config.anki.api_key = new_config.anki.api_key.take().filter(|key| !key.is_empty());
    let server_changed = config.server_connection_changed(&new_config);
    let anki_connection_changed =
        config.anki.url != new_config.anki.url || config.anki.api_key != new_config.anki.api_key;

    if let Err(e) = state.db.save_config(new_config.clone()).await {
        error!("Failed to save config: {}", e);
        return Json(serde_json::json!({"ok": false, "error": format!("Failed to save: {}", e)}));
    }

    if anki_connection_changed {
        *state.anki_client.write().await = Arc::new(AnkiClient::new(
            &new_config.anki.url,
            new_config.anki.api_key.as_deref(),
        ));
        info!("AnkiConnect connection settings updated");
    }
    *config = new_config.clone();
    drop(config);
    if anki_connection_changed {
        *state.anki_status.write().await = AnkiStatus::default();
    }

    // Recreate media server client if server config changed
    if server_changed {
        let new_servers = crate::build_media_servers(&new_config);
        if new_servers.is_empty() {
            warn!("All media server configurations are disabled");
        } else {
            info!(
                "Media server configuration updated — {} service(s) enabled",
                new_servers.len()
            );
        }
        let mut servers = state.servers.write().await;
        *servers = new_servers;
    }

    info!("Configuration updated via web UI");
    state.kechimochi_sync.wake();
    Json(
        serde_json::json!({"ok": true, "anki_api_key_configured": new_config.anki.api_key.is_some()}),
    )
}

fn merge_tadoku_secrets(old: &TadokuConfig, new: &mut TadokuConfig) {
    if new.username.is_empty() {
        new.password.clear();
        new.session_cookie.clear();
        return;
    }

    let username_changed = new.username != old.username;
    let password_changed = !new.password.is_empty() && new.password != old.password;
    if new.password.is_empty() {
        new.password.clone_from(&old.password);
    }
    if username_changed || password_changed {
        new.session_cookie.clear();
    } else {
        new.session_cookie.clone_from(&old.session_cookie);
    }
}

#[cfg(test)]
mod tadoku_settings_tests {
    use super::{merge_tadoku_secrets, public_config_json};
    use crate::config::{Config, TadokuConfig, TadokuSyncMode};

    fn saved_tadoku() -> TadokuConfig {
        TadokuConfig {
            username: "reader".to_string(),
            password: "saved-password".to_string(),
            session_cookie: "saved-cookie".to_string(),
            ..TadokuConfig::default()
        }
    }

    #[test]
    fn settings_response_contains_username_but_no_secrets() {
        let mut config = Config::default();
        config.tadoku = saved_tadoku();
        let value = public_config_json(&config);
        assert_eq!(value["tadoku"]["username"], "reader");
        assert_eq!(value["tadoku"]["password_configured"], true);
        assert!(value["tadoku"].get("password").is_none());
        assert!(value["tadoku"].get("session_cookie").is_none());
    }

    #[test]
    fn legacy_tadoku_settings_default_to_daily_sync() {
        let config: TadokuConfig =
            serde_json::from_value(serde_json::json!({"enabled": true})).unwrap();

        assert_eq!(config.sync_mode, TadokuSyncMode::Daily);
        assert!(!config.automatic_sync_enabled());
    }

    #[test]
    fn automatic_tadoku_mode_requires_automatic_exports_to_be_enabled() {
        let mut config: TadokuConfig = serde_json::from_value(serde_json::json!({
            "enabled": true,
            "sync_mode": "automatic"
        }))
        .unwrap();

        assert!(config.automatic_sync_enabled());
        config.enabled = false;
        assert!(!config.automatic_sync_enabled());
    }

    #[test]
    fn blank_password_preserves_saved_password_and_cookie() {
        let old = saved_tadoku();
        let mut new = TadokuConfig {
            username: old.username.clone(),
            password: String::new(),
            session_cookie: "untrusted-browser-value".to_string(),
            ..TadokuConfig::default()
        };
        merge_tadoku_secrets(&old, &mut new);
        assert_eq!(new.password, "saved-password");
        assert_eq!(new.session_cookie, "saved-cookie");
    }

    #[test]
    fn changing_or_clearing_credentials_invalidates_session() {
        let old = saved_tadoku();
        let mut changed = TadokuConfig {
            username: old.username.clone(),
            password: "replacement-password".to_string(),
            session_cookie: old.session_cookie.clone(),
            ..TadokuConfig::default()
        };
        merge_tadoku_secrets(&old, &mut changed);
        assert!(changed.session_cookie.is_empty());

        let mut cleared = TadokuConfig::default();
        cleared.password = "should-not-survive".to_string();
        cleared.session_cookie = "should-not-survive".to_string();
        merge_tadoku_secrets(&old, &mut cleared);
        assert!(cleared.username.is_empty());
        assert!(cleared.password.is_empty());
        assert!(cleared.session_cookie.is_empty());
    }
}

#[derive(Deserialize)]
struct SeekRequest {
    position_ms: i64,
}

fn remote_control_error(session_state: &SessionState, server_kind: MediaServerKind) -> String {
    if server_kind == MediaServerKind::Plex
        && session_state
            .now_playing
            .as_ref()
            .map(|np| !np.supports_remote_control)
            .unwrap_or(false)
    {
        "Plex Web is not exposing companion control through Plex Media Server, so pause/play/seek cannot be driven from here."
            .to_string()
    } else {
        "Remote control is unavailable for the active session".to_string()
    }
}

async fn seek_to_line(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SeekRequest>,
) -> Json<serde_json::Value> {
    let session_state = state.session_rx.borrow().clone();
    let scoped_session_id = match session_state.active_session_id.as_ref() {
        Some(id) => id.clone(),
        None => return Json(serde_json::json!({"ok": false, "error": "No active session"})),
    };
    let now_playing = match session_state.now_playing.as_ref() {
        Some(np) => np,
        None => return Json(serde_json::json!({"ok": false, "error": "No active playback item"})),
    };

    let server_kind = now_playing.server_kind;

    if !now_playing.supports_remote_control {
        return Json(serde_json::json!({
            "ok": false,
            "error": remote_control_error(&session_state, server_kind),
        }));
    }

    let session_id = match session_state.active_remote_session_id() {
        Some(id) => id,
        None => {
            return Json(serde_json::json!({"ok": false, "error": "Malformed session identifier"}));
        }
    };

    let Some(server) = get_server(&state, server_kind).await else {
        return Json(
            serde_json::json!({"ok": false, "error": format!("{} is not enabled", server_kind.display_name())}),
        );
    };

    let ticks = req.position_ms * 10_000;
    let paused = now_playing.is_paused;
    let session_id_owned = session_id.to_string();
    let scoped_session_id_owned = scoped_session_id.clone();
    let session_manager = state.session_manager.clone();
    let remote_tx = state.remote_result_tx.clone();
    let position_ms = req.position_ms;

    // Fire-and-forget: spawn the actual seek command so the handler returns immediately
    tokio::spawn(async move {
        if let Err(e) = server.seek_session(&session_id_owned, ticks).await {
            let synced = session_manager
                .force_refresh_after_remote_command(
                    scoped_session_id_owned.clone(),
                    Some(position_ms),
                    Some(paused),
                )
                .await;
            if synced {
                warn!(
                    "Seek returned an error for session {}, but playback reached the target state: {}",
                    session_id_owned, e
                );
            } else {
                warn!("Seek failed for session {}: {}", session_id_owned, e);
                let _ = remote_tx.send(RemoteControlResult {
                    action: "seek".to_string(),
                    success: false,
                    error: Some(e.to_string()),
                });
            }
            return;
        }
        let _ = session_manager
            .force_refresh_after_remote_command(
                scoped_session_id_owned,
                Some(position_ms),
                Some(paused),
            )
            .await;
    });

    Json(serde_json::json!({"ok": true}))
}

#[derive(Deserialize)]
struct PlayPauseRequest {
    /// If set, force this state; if omitted, toggle.
    paused: Option<bool>,
}

async fn play_pause(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PlayPauseRequest>,
) -> Json<serde_json::Value> {
    let session_state = state.session_rx.borrow().clone();
    let scoped_session_id = match session_state.active_session_id.as_ref() {
        Some(id) => id.clone(),
        None => return Json(serde_json::json!({"ok": false, "error": "No active session"})),
    };
    let currently_paused = session_state
        .now_playing
        .as_ref()
        .map(|np| np.is_paused)
        .unwrap_or(false);

    let should_pause = req.paused.unwrap_or(!currently_paused);
    let server_kind = session_state
        .now_playing
        .as_ref()
        .map(|np| np.server_kind)
        .unwrap_or(MediaServerKind::Emby);

    if session_state
        .now_playing
        .as_ref()
        .map(|np| !np.supports_remote_control)
        .unwrap_or(false)
    {
        return Json(serde_json::json!({
            "ok": false,
            "error": remote_control_error(&session_state, server_kind),
        }));
    }

    let session_id = match session_state.active_remote_session_id() {
        Some(id) => id,
        None => {
            return Json(serde_json::json!({"ok": false, "error": "Malformed session identifier"}));
        }
    };
    let Some(srv) = get_server(&state, server_kind).await else {
        return Json(
            serde_json::json!({"ok": false, "error": format!("{} is not enabled", server_kind.display_name())}),
        );
    };

    let session_id_owned = session_id.to_string();
    let scoped_session_id_owned = scoped_session_id.clone();
    let session_manager = state.session_manager.clone();
    let remote_tx = state.remote_result_tx.clone();

    // Fire-and-forget: spawn the actual play/pause command
    tokio::spawn(async move {
        let result = if should_pause {
            srv.pause_session(&session_id_owned).await
        } else {
            srv.unpause_session(&session_id_owned).await
        };

        match result {
            Ok(_) => {
                let _ = session_manager
                    .force_refresh_after_remote_command(
                        scoped_session_id_owned,
                        None,
                        Some(should_pause),
                    )
                    .await;
            }
            Err(e) => {
                let synced = session_manager
                    .force_refresh_after_remote_command(
                        scoped_session_id_owned.clone(),
                        None,
                        Some(should_pause),
                    )
                    .await;
                if synced {
                    warn!(
                        "Play/pause returned an error for session {}, but playback reached the target state: {}",
                        session_id_owned, e
                    );
                } else {
                    warn!("Play/pause failed for session {}: {}", session_id_owned, e);
                    let _ = remote_tx.send(RemoteControlResult {
                        action: "play_pause".to_string(),
                        success: false,
                        error: Some(e.to_string()),
                    });
                }
            }
        }
    });

    Json(serde_json::json!({"ok": true, "paused": should_pause}))
}

#[derive(Deserialize)]
struct PreviewAudioRequest {
    #[serde(default)]
    note_id: Option<i64>,
    start_ms: i64,
    end_ms: i64,
    item_id: Option<String>,
}

#[tracing::instrument(name = "audio_preview", skip_all, fields(note_id = ?req.note_id, start_ms = req.start_ms, end_ms = req.end_ms))]
async fn preview_audio_url(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PreviewAudioRequest>,
) -> Json<serde_json::Value> {
    info!(stage = "preview_requested", "Audio preview requested");
    let media_ctx = match resolve_media_context(&state, req.item_id.as_deref()).await {
        Ok(ctx) => ctx,
        Err(error) => return Json(serde_json::json!({"error": error})),
    };
    let config = state.config.read().await.clone();
    let server_opt = get_server(&state, media_ctx.server_kind).await;

    let source = match media::resolve_media_source(
        &config,
        server_opt.as_deref(),
        &media_ctx.item_id,
        &media_ctx.media_source_id,
        media_ctx.file_path.as_deref(),
    ) {
        Ok(source) => source,
        Err(e) => {
            return Json(serde_json::json!({
                "error": format!("Failed to resolve media source: {}", e)
            }));
        }
    };

    let (audio_track_index, audio_track_ordinal) = note_audio_mapping(&state, req.note_id).await;
    let audio_codec = config.mining.audio_codec;
    match state
        .audio_cache
        .extract(
            &source,
            req.start_ms,
            req.end_ms,
            audio_track_index,
            audio_track_ordinal,
            audio_codec,
        )
        .await
    {
        Ok(data) => {
            let b64 = media::to_base64(&data);
            Json(serde_json::json!({
                "audio_base64": b64,
                "format": audio_codec.as_str(),
                "mime_type": audio_codec.mime_type(),
            }))
        }
        Err(e) => Json(serde_json::json!({"error": e.to_string()})),
    }
}

// === Screenshot preview ===

#[derive(Deserialize)]
struct PreviewScreenshotRequest {
    time_ms: i64,
    item_id: Option<String>,
}

async fn preview_screenshot(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PreviewScreenshotRequest>,
) -> Json<serde_json::Value> {
    let media_ctx = match resolve_media_context(&state, req.item_id.as_deref()).await {
        Ok(ctx) => ctx,
        Err(error) => return Json(serde_json::json!({"error": error})),
    };
    let config = state.config.read().await.clone();
    let server_opt = get_server(&state, media_ctx.server_kind).await;

    let source = match media::resolve_media_source(
        &config,
        server_opt.as_deref(),
        &media_ctx.item_id,
        &media_ctx.media_source_id,
        media_ctx.file_path.as_deref(),
    ) {
        Ok(source) => source,
        Err(e) => {
            return Json(serde_json::json!({
                "error": format!("Failed to resolve media source: {}", e)
            }));
        }
    };

    match media::generate_screenshot(&source, req.time_ms, config.mining.static_screenshot_format)
        .await
    {
        Ok(image) => {
            let b64 = media::to_base64(&image.data);
            media::cleanup_temp_file(&image.path).await;
            Json(serde_json::json!({
                "image_base64": b64,
                "format": image.format.as_str(),
                "mime_type": image.format.mime_type(),
            }))
        }
        Err(e) => Json(serde_json::json!({"error": e.to_string()})),
    }
}

// === Audio Track Management ===

async fn get_audio_tracks(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let data = audio_tracks_data(&state).await;
    Json(serde_json::json!(data))
}

#[derive(Deserialize)]
struct SelectAudioTrackRequest {
    stream_index: u32,
}

async fn select_audio_track(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SelectAudioTrackRequest>,
) -> Json<serde_json::Value> {
    state
        .session_manager
        .select_audio_track(req.stream_index)
        .await;
    let data = audio_tracks_data(&state).await;
    Json(serde_json::json!({"ok": true, "audio_tracks": data}))
}

/// Extract a short audio snippet (~5 s) from a specific track for preview purposes.
/// The snippet is taken from approximately 15 minutes (900 000 ms) into the media,
/// or from the mid-point of the duration if the media is shorter than 15 minutes.
#[derive(Deserialize)]
struct PreviewAudioTrackRequest {
    stream_index: u32,
    item_id: Option<String>,
}

async fn preview_audio_track(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PreviewAudioTrackRequest>,
) -> Json<serde_json::Value> {
    let media_ctx = match resolve_media_context(&state, req.item_id.as_deref()).await {
        Ok(ctx) => ctx,
        Err(error) => return Json(serde_json::json!({"error": error})),
    };
    let config = state.config.read().await.clone();
    let server_opt = get_server(&state, media_ctx.server_kind).await;

    let source = match media::resolve_media_source(
        &config,
        server_opt.as_deref(),
        &media_ctx.item_id,
        &media_ctx.media_source_id,
        media_ctx.file_path.as_deref(),
    ) {
        Ok(source) => source,
        Err(e) => {
            return Json(serde_json::json!({
                "error": format!("Failed to resolve media source: {}", e)
            }));
        }
    };

    // Pick a sample point: prefer ~15 min in, else mid-point of known duration, else 60 s.
    let session_state = state.session_rx.borrow().clone();
    let duration_ms = session_state
        .now_playing
        .as_ref()
        .and_then(|np| np.duration_ms)
        .unwrap_or(0);
    let sample_start_ms = if duration_ms > 900_000 {
        900_000i64
    } else if duration_ms > 10_000 {
        duration_ms / 2
    } else {
        0
    };
    let snippet_duration_ms = 5_000i64;
    let end_ms = (sample_start_ms + snippet_duration_ms).min(duration_ms.max(snippet_duration_ms));

    let (audio_track_index, audio_track_ordinal) =
        resolve_audio_mapping(&state, Some(req.stream_index)).await;
    let audio_codec = config.mining.audio_codec;
    match media::extract_audio(
        &source,
        sample_start_ms,
        end_ms,
        audio_track_index,
        audio_track_ordinal,
        audio_codec,
    )
    .await
    {
        Ok((path, data)) => {
            let b64 = media::to_base64(&data);
            media::cleanup_temp_file(&path).await;
            Json(serde_json::json!({
                "audio_base64": b64,
                "format": audio_codec.as_str(),
                "mime_type": audio_codec.mime_type(),
            }))
        }
        Err(e) => Json(serde_json::json!({"error": e.to_string()})),
    }
}

// === WebSocket Handler ===

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    ws.on_upgrade(|socket| handle_ws(socket, state))
}

#[derive(Serialize)]
struct WsMessage {
    #[serde(rename = "type")]
    msg_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<SessionState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtitles: Option<SubtitleData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_line_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_card: Option<EnrichmentDialogState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_cards: Option<Vec<EnrichmentDialogState>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anki_status: Option<AnkiStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enhancement_queue: Option<Vec<EnhancementQueueItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enhancement_result: Option<EnhancementResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_result: Option<RemoteControlResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_tracks: Option<AudioTracksData>,
}

#[derive(Serialize, Clone, PartialEq)]
pub(crate) struct AudioTracksData {
    tracks: Vec<crate::session::AudioTrack>,
    selected_index: Option<u32>,
    resolution: crate::session::AudioTrackResolution,
}

#[derive(Serialize)]
pub(crate) struct SubtitleData {
    lines: Vec<crate::subtitle::SubtitleLine>,
    count: usize,
    /// Secondary native-language lines shown alongside the target subtitles.
    native_lines: Vec<crate::subtitle::SubtitleLine>,
    native_count: usize,
    candidates: Vec<SubtitleCandidate>,
    selected_candidate_id: Option<String>,
    selection_mode: SubtitleSelectionMode,
    /// Accumulated user timing offset already baked into `lines` (ms).
    subtitle_offset_ms: i64,
    /// Whether the active track is still being fetched and parsed.
    loading: bool,
}

pub(crate) async fn audio_tracks_data(state: &Arc<AppState>) -> AudioTracksData {
    let tracks = state.audio_tracks.read().await.clone();
    let selected_index = *state.selected_audio_track.read().await;
    let resolution = *state.audio_track_resolution.read().await;
    AudioTracksData {
        tracks,
        selected_index,
        resolution,
    }
}

async fn handle_ws(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();

    let mut session_rx = state.session_rx.clone();
    let mut card_rx = state.new_card_tx.subscribe();
    let mut result_rx = state.enhancement_result_tx.subscribe();
    let mut review_rx = state.review_saved_tx.subscribe();
    let mut remote_rx = state.remote_result_tx.subscribe();
    let subtitles = state.subtitles.clone();
    let native_subtitles = state.native_subtitles.clone();
    let subtitle_candidates = state.subtitle_candidates.clone();
    let anki_status = state.anki_status.clone();
    let enhancement_queue = state.enhancement_queue.clone();

    // Send initial state
    {
        let session_state = session_rx.borrow().clone();
        let current_anki_status = anki_status.read().await.clone();
        let current_enhancement_queue = enhancement_queue.read().await.clone();
        let subtitle_data = active_subtitle_data(&state).await;
        let subs = subtitles.read().await;
        let active_line =
            if let (Some(track), Some(np)) = (subs.as_ref(), &session_state.now_playing) {
                track
                    .line_at_time(np.position_ms)
                    .or_else(|| track.nearest_line(np.position_ms))
            } else {
                None
            };

        drop(subs);
        let init_msg = WsMessage {
            msg_type: "init".to_string(),
            state: Some(session_state),
            subtitles: Some(subtitle_data),
            active_line_index: active_line,
            new_card: None,
            pending_cards: Some(state.pending_enrichments.read().await.clone()),
            anki_status: Some(current_anki_status),
            enhancement_queue: Some(current_enhancement_queue),
            enhancement_result: None,
            remote_result: None,
            audio_tracks: Some(audio_tracks_data(&state).await),
        };

        if let Ok(json) = serde_json::to_string(&init_msg) {
            let _ = sender.send(Message::Text(json.into())).await;
        }
    }

    let send_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(50));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_item_id: Option<String> = None;
        let mut last_subtitle_signature: Option<(
            Option<String>,
            Option<String>,
            SubtitleSelectionMode,
            usize,
            Vec<SubtitleCandidate>,
            i64,
            usize,
            bool,
        )> = None;
        let mut last_anki_status: Option<AnkiStatus> = None;
        let mut last_enhancement_queue: Vec<EnhancementQueueItem> = Vec::new();
        let mut last_audio_tracks: Option<AudioTracksData> = None;
        let audio_tracks_arc = state.audio_tracks.clone();
        let selected_audio_arc = state.selected_audio_track.clone();
        let audio_resolution_arc = state.audio_track_resolution.clone();

        loop {
            tokio::select! {
                biased;
                review = review_rx.recv() => {
                    if let Ok((note_id, dismiss)) = review {
                        if sender.send(Message::Text(serde_json::json!({"type": "review_saved", "note_id": note_id, "dismiss": dismiss}).to_string().into())).await.is_err() { break; }
                    }
                }
                card_result = card_rx.recv() => {
                    let candidate = match card_result {
                        Ok(e) => e,
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            warn!("WS new_card receiver lagged, {} message(s) lost", n);
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    };

                    let note_id = candidate.event.note_id;
                    let started = Instant::now();

                    let msg = WsMessage {
                        msg_type: "new_card".to_string(),
                        state: None,
                        subtitles: None,
                        active_line_index: None,
                        new_card: Some(candidate),
                        pending_cards: None,
                        anki_status: None,
                        enhancement_queue: None,
                        enhancement_result: None,
                        remote_result: None,
                        audio_tracks: None,
                    };

                    if let Ok(json) = serde_json::to_string(&msg) {
                        if sender.send(Message::Text(json.into())).await.is_err() {
                            break;
                        }
                        info!(note_id, stage = "websocket_sent", elapsed_ms = started.elapsed().as_millis(), "Card delivered to WebSocket connection");
                    }
                }
                result = result_rx.recv() => {
                    let enhancement_result = match result {
                        Ok(r) => r,
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            warn!("WS enhancement_result receiver lagged, {} message(s) lost", n);
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    };

                    let msg = WsMessage {
                        msg_type: "enhancement_result".to_string(),
                        state: None,
                        subtitles: None,
                        active_line_index: None,
                        new_card: None,
                        pending_cards: None,
                        anki_status: None,
                        enhancement_queue: None,
                        enhancement_result: Some(enhancement_result),
                        remote_result: None,
                        audio_tracks: None,
                    };

                    if let Ok(json) = serde_json::to_string(&msg) {
                        if sender.send(Message::Text(json.into())).await.is_err() {
                            break;
                        }
                    }
                }
                remote = remote_rx.recv() => {
                    let remote_result = match remote {
                        Ok(r) => r,
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            warn!("WS remote_result receiver lagged, {} message(s) lost", n);
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    };

                    let msg = WsMessage {
                        msg_type: "remote_result".to_string(),
                        state: None,
                        subtitles: None,
                        active_line_index: None,
                        new_card: None,
                        pending_cards: None,
                        anki_status: None,
                        enhancement_queue: None,
                        enhancement_result: None,
                        remote_result: Some(remote_result),
                        audio_tracks: None,
                    };

                    if let Ok(json) = serde_json::to_string(&msg) {
                        if sender.send(Message::Text(json.into())).await.is_err() {
                            break;
                        }
                    }
                }
                _ = interval.tick() => {
                    let session_state = session_rx.borrow_and_update().clone();
                    let subs = subtitles.read().await;
                    let current_candidates = subtitle_candidates.read().await.clone();

                    let current_item_id = session_state
                        .now_playing
                        .as_ref()
                        .map(|np| np.history_id.clone());
                    let current_anki_status = anki_status.read().await.clone();
                    let current_enhancement_queue = enhancement_queue.read().await.clone();
                    let selected_candidate_id = session_state
                        .now_playing
                        .as_ref()
                        .and_then(|np| np.subtitle_candidate_id.clone());
                    let selection_mode = session_state
                        .now_playing
                        .as_ref()
                        .map(|np| np.subtitle_selection_mode)
                        .unwrap_or(SubtitleSelectionMode::Auto);
                    let subtitle_count = subs.as_ref().map(|track| track.lines.len()).unwrap_or(0);
                    let subtitle_offset_ms = subs.as_ref().map(|track| track.offset_ms).unwrap_or(0);
                    let native = native_subtitles.read().await;
                    let native_count = native.as_ref().map(|track| track.lines.len()).unwrap_or(0);
                    let subtitle_loading = session_state
                        .now_playing
                        .as_ref()
                        .map(|now_playing| now_playing.subtitle_loading)
                        .unwrap_or(false);
                    let current_subtitle_signature = (
                        current_item_id.clone(), selected_candidate_id.clone(), selection_mode,
                        subtitle_count, current_candidates.clone(), subtitle_offset_ms,
                        native_count, subtitle_loading,
                    );

                    let send_subs = current_item_id != last_item_id
                        || last_subtitle_signature.as_ref() != Some(&current_subtitle_signature);
                    last_item_id = current_item_id;
                    if send_subs {
                        last_subtitle_signature = Some(current_subtitle_signature);
                    }
                    let send_anki_status = last_anki_status.as_ref() != Some(&current_anki_status);
                    if send_anki_status {
                        last_anki_status = Some(current_anki_status.clone());
                    }
                    let send_enhancement_queue = last_enhancement_queue != current_enhancement_queue;
                    if send_enhancement_queue {
                        last_enhancement_queue = current_enhancement_queue.clone();
                    }

                    // Audio tracks change detection
                    let current_audio_data = AudioTracksData {
                        tracks: audio_tracks_arc.read().await.clone(),
                        selected_index: *selected_audio_arc.read().await,
                        resolution: *audio_resolution_arc.read().await,
                    };
                    let send_audio = last_audio_tracks.as_ref() != Some(&current_audio_data);
                    if send_audio {
                        last_audio_tracks = Some(current_audio_data.clone());
                    }

                    let active_line = if let (Some(track), Some(np)) = (subs.as_ref(), &session_state.now_playing) {
                        track.line_at_time(np.position_ms).or_else(|| track.nearest_line(np.position_ms))
                    } else {
                        None
                    };

                    let subtitle_data = if send_subs {
                        Some(SubtitleData {
                            count: subtitle_count,
                            lines: subs.as_ref().map(|t| t.lines.clone()).unwrap_or_default(),
                            native_count,
                            native_lines: native.as_ref().map(|t| t.lines.clone()).unwrap_or_default(),
                            candidates: current_candidates, selected_candidate_id, selection_mode,
                            subtitle_offset_ms, loading: subtitle_loading,
                        })
                    } else { None };
                    // No subtitle lock may be held across socket I/O (or a
                    // nested read that can queue behind a waiting writer).
                    drop(subs);
                    drop(native);
                    let is_full_update = send_subs || send_audio;

                    let msg = WsMessage {
                        msg_type: if is_full_update { "full_update".to_string() } else { "position".to_string() },
                        state: Some(session_state),
                        subtitles: subtitle_data,
                        active_line_index: active_line,
                        new_card: None,
                        pending_cards: None,
                        anki_status: if send_anki_status {
                            Some(current_anki_status)
                        } else {
                            None
                        },
                        enhancement_queue: if send_enhancement_queue {
                            Some(current_enhancement_queue)
                        } else {
                            None
                        },
                        enhancement_result: None,
                        remote_result: None,
                        audio_tracks: if send_audio {
                            Some(current_audio_data)
                        } else {
                            None
                        },
                    };

                    if let Ok(json) = serde_json::to_string(&msg) {
                        if sender.send(Message::Text(json.into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });

    // Handle incoming messages (e.g., client commands)
    let recv_task = tokio::spawn(async move {
        while let Some(Ok(_msg)) = receiver.next().await {
            // Currently no client-to-server messages needed
            // Could add seek commands, etc.
        }
    });

    tokio::select! {
        _ = send_task => {},
        _ = recv_task => {},
    }
}
