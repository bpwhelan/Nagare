pub mod audiobookshelf;
pub mod filter;
pub mod mediabrowser;
pub mod plex;

use crate::config::MediaServerKind;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

pub use audiobookshelf::AudiobookshelfClient;
pub use mediabrowser::{EmbyClient, JellyfinClient};
pub use plex::PlexClient;

pub type ServerMap = BTreeMap<MediaServerKind, Arc<dyn MediaServer>>;

/// Abstraction over Emby/Jellyfin APIs for future portability.
#[async_trait]
pub trait MediaServer: Send + Sync {
    fn kind(&self) -> MediaServerKind;
    async fn get_sessions(&self) -> anyhow::Result<Vec<Session>>;
    /// List the users known to this server (for the per-server user allowlist).
    async fn get_users(&self) -> anyhow::Result<Vec<MediaUser>>;
    async fn get_libraries(&self) -> anyhow::Result<Vec<MediaLibrary>> {
        anyhow::bail!("Library discovery is unavailable for this server")
    }
    async fn get_item_info(&self, item_id: &str, user_id: Option<&str>)
    -> anyhow::Result<ItemInfo>;
    async fn get_subtitles(
        &self,
        item_id: &str,
        media_source_id: &str,
        stream_index: u32,
        format: SubtitleFormat,
    ) -> anyhow::Result<String>;
    fn get_stream_url(&self, item_id: &str, media_source_id: &str) -> String;
    async fn seek_session(&self, session_id: &str, position_ticks: i64) -> anyhow::Result<()>;
    async fn pause_session(&self, session_id: &str) -> anyhow::Result<()>;
    async fn unpause_session(&self, session_id: &str) -> anyhow::Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SubtitleFormat {
    Vtt,
    Srt,
}

impl SubtitleFormat {
    pub fn extension(&self) -> &str {
        match self {
            SubtitleFormat::Vtt => "vtt",
            SubtitleFormat::Srt => "srt",
        }
    }
}

/// A user account on a media server, used to populate the per-server allowlist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaUser {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaLibrary {
    pub id: String,
    pub name: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    /// Playback-instance identifier when the provider exposes one separately
    /// from the device/session ID used for remote control (for example Plex).
    #[serde(default)]
    pub playback_session_id: Option<String>,
    pub client: String,
    pub device_name: String,
    pub user_name: Option<String>,
    pub user_id: Option<String>,
    /// Best server-reported playback/activity timestamp, in Unix milliseconds.
    /// Servers without a reliable activity clock leave this unset.
    pub last_activity_at_ms: Option<i64>,
    pub now_playing: Option<NowPlaying>,
    pub play_state: PlayState,
    pub supports_remote_control: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NowPlaying {
    pub item_id: String,
    #[serde(default)]
    pub library_id: Option<String>,
    pub name: String,
    pub series_name: Option<String>,
    pub season_index: Option<u32>,
    pub episode_index: Option<u32>,
    pub media_type: String,
    pub run_time_ticks: Option<i64>,
    pub media_streams: Vec<MediaStream>,
    pub media_source_id: Option<String>,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayState {
    pub can_seek: bool,
    pub is_paused: bool,
    pub position_ticks: Option<i64>,
    pub audio_stream_index: Option<u32>,
    pub subtitle_stream_index: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaStream {
    pub index: u32,
    pub stream_type: StreamType,
    pub codec: Option<String>,
    pub language: Option<String>,
    pub display_title: Option<String>,
    pub is_default: bool,
    pub is_external: bool,
    pub is_text_subtitle_stream: bool,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum StreamType {
    Video,
    Audio,
    Subtitle,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemInfo {
    pub id: String,
    pub name: String,
    pub path: Option<String>,
    pub media_streams: Vec<MediaStream>,
    pub media_sources: Vec<MediaSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaSource {
    pub id: String,
    pub path: Option<String>,
    pub media_streams: Vec<MediaStream>,
}

impl NowPlaying {
    pub fn has_audio_language(&self, lang: &str) -> bool {
        self.media_streams.iter().any(|s| {
            s.stream_type == StreamType::Audio
                && crate::language::language_matches_target(s.language.as_deref(), lang)
        })
    }

    pub fn subtitle_streams_for_language(&self, lang: &str) -> Vec<&MediaStream> {
        self.media_streams
            .iter()
            .filter(|s| {
                s.stream_type == StreamType::Subtitle
                    && crate::language::language_matches(s.language.as_deref(), lang)
            })
            .collect()
    }

    pub fn display_title(&self) -> String {
        let is_episode = self.media_type.eq_ignore_ascii_case("episode")
            || self.season_index.is_some()
            || self.episode_index.is_some();
        if let Some(ref series) = self.series_name
            && is_episode
        {
            let s = self.season_index.unwrap_or(0);
            let mut e = self.episode_index.unwrap_or(0);
            // Jellyfin can report E00 for date-based shows whose season is the
            // broadcast year, while retaining the real ordinal in a generic
            // name such as "Episode 002".
            if e == 0 && (1900..=9999).contains(&s) {
                e = episode_number_from_name(&self.name)
                    .filter(|episode| *episode > 0)
                    .unwrap_or(e);
            }
            format!("{series} S{s:02}E{e:02} - {}", self.name)
        } else {
            self.name.clone()
        }
    }
}

pub(crate) fn episode_number_from_name(name: &str) -> Option<u32> {
    let mut parts = name.split_whitespace();
    let label = parts.next()?;
    let number = parts.next()?;
    if parts.next().is_some()
        || !label.eq_ignore_ascii_case("episode")
        || number.is_empty()
        || !number.chars().all(|character| character.is_ascii_digit())
    {
        return None;
    }
    number.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::NowPlaying;

    #[tokio::test]
    async fn discovers_library_ids_and_server_folders_for_every_provider() {
        use super::*;
        use axum::{Json, Router, extract::Query, http::HeaderMap, routing::get};
        use serde_json::json;
        use std::collections::HashMap;

        async fn virtual_folders(
            Query(params): Query<HashMap<String, String>>,
        ) -> Json<serde_json::Value> {
            assert_eq!(params.get("api_key").map(String::as_str), Some("test-key"));
            Json(
                json!([{ "ItemId": "jp", "Name": "Japanese", "Locations": ["/media/Japanese", "D:\\Anime"] }]),
            )
        }
        let app = Router::new()
            .route("/Library/VirtualFolders", get(virtual_folders))
            .route("/emby/Library/VirtualFolders", get(virtual_folders))
            .route("/library/sections", get(|headers: HeaderMap| async move {
                assert_eq!(headers.get("X-Plex-Token").unwrap(), "test-token");
                Json(json!({ "MediaContainer": { "Directory": [{
                    "key": "12", "title": "Japanese", "Location": [{ "path": "/media/Japanese" }]
                }] } }))
            }))
            .route("/api/libraries", get(|headers: HeaderMap| async move {
                assert_eq!(headers.get("Authorization").unwrap(), "Bearer test-token");
                Json(json!({ "libraries": [{ "id": "jp", "name": "Japanese", "folders": [{ "fullPath": "/media/Japanese" }] }] }))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let clients: Vec<Box<dyn MediaServer>> = vec![
            Box::new(EmbyClient::new(&url, "test-key")),
            Box::new(JellyfinClient::new_jellyfin(&url, "test-key")),
            Box::new(PlexClient::new(&url, "test-token")),
            Box::new(AudiobookshelfClient::new(&url, "test-token")),
        ];
        for client in clients {
            let libraries = client.get_libraries().await.unwrap();
            assert_eq!(libraries.len(), 1);
            let library = &libraries[0];
            assert_eq!(library.name, "Japanese");
            assert_eq!(library.paths[0], "/media/Japanese");
            let filter = crate::config::MediaFilterConfig {
                included_libraries: vec![library.id.clone()],
                ..Default::default()
            };
            assert!(filter.allows(None, Some("/media/Japanese/show.mkv"), &libraries));
            assert!(!filter.allows(None, Some("/media/English/show.mkv"), &libraries));
        }
        task.abort();
    }

    fn episode(name: &str, season: u32, index: u32) -> NowPlaying {
        NowPlaying {
            item_id: "episode-1".to_string(),
            library_id: None,
            name: name.to_string(),
            series_name: Some("Weekly Show".to_string()),
            season_index: Some(season),
            episode_index: Some(index),
            media_type: "Episode".to_string(),
            run_time_ticks: None,
            media_streams: Vec::new(),
            media_source_id: None,
            path: None,
        }
    }

    #[test]
    fn date_based_episode_uses_ordinal_from_generic_name_when_index_is_zero() {
        assert_eq!(
            episode("Episode 002", 2014, 0).display_title(),
            "Weekly Show S2014E02 - Episode 002"
        );
    }

    #[test]
    fn metadata_index_wins_and_non_year_seasons_keep_episode_zero() {
        assert_eq!(
            episode("Episode 002", 2014, 7).display_title(),
            "Weekly Show S2014E07 - Episode 002"
        );
        assert_eq!(
            episode("Episode 002", 0, 0).display_title(),
            "Weekly Show S00E00 - Episode 002"
        );
    }

    #[test]
    fn audiobook_series_metadata_does_not_add_tv_episode_numbers() {
        let mut book = episode("Japanese Audiobook 01", 0, 0);
        book.media_type = "book".to_string();
        book.season_index = None;
        book.episode_index = None;
        assert_eq!(book.display_title(), "Japanese Audiobook 01");
    }
}

impl Session {
    pub fn position_ms(&self) -> Option<i64> {
        self.play_state.position_ticks.map(|t| t / 10_000) // Emby uses 10,000 ticks per ms
    }
}
