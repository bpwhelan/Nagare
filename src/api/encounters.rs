//! Match watched Anki notes against subtitles the active session actually plays.
use super::{
    AppState, anki_media_filename, generate_and_store_screenshot, get_server, resolve_audio_mapping,
};
use crate::{
    anki::{AnkiClient, NoteInfo},
    config::{AnkiConfig, Config},
    grouping::{self, Fields, markup, quote},
    media,
    session::NowPlayingState,
    subtitle::SubtitleLine,
};
use anyhow::ensure;
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use unicode_segmentation::UnicodeSegmentation;

struct Cue {
    media: NowPlayingState,
    line: SubtitleLine,
    translation: String,
    audio_track: (Option<u32>, Option<usize>),
    audio_resolved: bool,
    captured: i64,
}

pub async fn run(state: Arc<AppState>) {
    let (tx, mut rx) = mpsc::channel(128);
    tokio::spawn(capture(state.clone(), tx));
    let mut index = Index::default();
    let mut retry = Instant::now();
    while let Some(cue) = rx.recv().await {
        // Multiple local edits coalesce into a refresh on the next cue.
        tokio::select! {
            biased;
            _ = state.encounter_refresh.notified() => index.loaded = None,
            _ = std::future::ready(()) => {}
        }
        if Instant::now() < retry {
            continue;
        }
        if let Err(error) = collect(&state, &cue, &mut index).await {
            tracing::warn!(%error, "Repeat encounter collection paused for 30 seconds");
            index.loaded = None;
            retry = Instant::now() + Duration::from_secs(30);
        }
    }
}

async fn capture(state: Arc<AppState>, tx: mpsc::Sender<Cue>) {
    let mut sessions = state.session_rx.clone();
    let mut previous: Option<(String, Option<String>, i64, Instant)> = None;
    while sessions.changed().await.is_ok() {
        let np = sessions.borrow_and_update().now_playing.clone();
        let enabled = state.config.read().await.anki.grouping.encounters.enabled;
        let Some(np) = np.filter(|np| enabled && !np.is_paused && !np.subtitle_loading) else {
            previous = None;
            continue;
        };
        let unresolved = *state.audio_track_resolution.read().await
            == crate::session::AudioTrackResolution::NeedsSelection;
        let audio_track =
            resolve_audio_mapping(&state, *state.selected_audio_track.read().await).await;
        let start = match &previous {
            Some((id, track, pos, at))
                if id == &np.history_id
                    && track == &np.subtitle_candidate_id
                    && np.position_ms >= *pos
                    && np.position_ms - pos
                        <= (at.elapsed().as_millis() as i64 + 2500).min(15000) =>
            {
                if *pos == np.position_ms {
                    continue;
                }
                Some(*pos)
            }
            _ => None,
        };
        previous = Some((
            np.history_id.clone(),
            np.subtitle_candidate_id.clone(),
            np.position_ms,
            Instant::now(),
        ));
        let lines = state.subtitles.read().await;
        let Some(track) = lines.as_ref() else {
            continue;
        };
        let native = state.native_subtitles.read().await;
        // Server polling can cross several short lines between two position updates.
        for line in track
            .lines
            .iter()
            .take_while(|l| l.start_ms <= np.position_ms)
            .filter(|l| start.map_or(l.end_ms >= np.position_ms, |from| l.start_ms > from))
        {
            if line.end_ms <= line.start_ms || line.end_ms - line.start_ms > 120_000 {
                continue;
            }
            let translation = native
                .as_ref()
                .into_iter()
                .flat_map(|t| t.lines.iter())
                .filter(|l| l.start_ms < line.end_ms && l.end_ms > line.start_ms)
                .map(|l| html_escape::encode_text(&l.text).into_owned())
                .collect::<Vec<_>>()
                .join("<br>");
            let cue = Cue {
                media: np.clone(),
                line: line.clone(),
                translation,
                audio_track,
                audio_resolved: !unresolved,
                captured: chrono::Utc::now().timestamp_millis(),
            };
            if tx.try_send(cue).is_err() {
                tracing::debug!("Repeat encounter queue is full");
                break;
            }
        }
    }
}

fn normalized(value: &str) -> String {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<br\b[^>]*>").unwrap());
    markup::plain(&BREAK.replace_all(value, " "))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn previous_sentences(value: &str) -> Vec<String> {
    static GROUP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<[^>]*\sdata-group-id\s*=[^>]*>").unwrap());
    GROUP
        .split(value)
        .map(normalized)
        .filter(|s| !s.is_empty())
        .collect()
}

fn query(config: &AnkiConfig) -> String {
    let e = &config.grouping.encounters;
    let mut terms = vec!["tag:gsm_watch".to_owned()];
    for tag in e.tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        terms.push(format!(
            r#""tag:re:^{}$""#,
            regex::escape(tag).replace('"', r"\x22")
        ));
    }
    if e.leeches {
        terms.push("tag:leech".into());
    }
    if e.young {
        terms.extend(["is:new".into(), "is:learn".into()]);
    }
    if e.unvoiced && !config.fields.sentence_audio.is_empty() {
        terms.push("tag:unvoiced".into());
        terms.push(quote(&format!("{}:", config.fields.sentence_audio)));
    }
    let mut result = format!("({})", terms.join(" OR "));
    if !config.note_types.is_empty() {
        result.push_str(&format!(
            " ({})",
            config
                .note_types
                .iter()
                .map(|m| quote(&format!("note:{m}")))
                .collect::<Vec<_>>()
                .join(" OR ")
        ));
    }
    result
}

#[derive(Clone, Copy, Default)]
struct Budget {
    audio: bool,
    picture: bool,
    paired: bool,
}
fn budget(c: &AnkiConfig, n: &NoteInfo, young: bool) -> Budget {
    static SOUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[sound:[^\]]+\]").unwrap());
    static IMG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<img\b").unwrap());
    let e = &c.grouping.encounters;
    let tagged = |name: &str| {
        n.tags
            .iter()
            .any(|t| t.to_lowercase() == name.trim().to_lowercase())
    };
    let ordinary = tagged("gsm_watch")
        || e.tags.iter().any(|t| tagged(t))
        || e.leeches && tagged("leech")
        || e.young && young;
    let mapped = |name: &str| {
        n.fields.get(name).filter(|_| {
            !name.is_empty() && name != c.grouping.match_field && name != c.fields.sentence
        })
    };
    let audio = mapped(&c.fields.sentence_audio).is_some_and(|f| {
        let count = SOUND.find_iter(&f.value).count();
        count < e.audio && (ordinary || e.unvoiced && (count == 0 || tagged("unvoiced")))
    });
    let image = mapped(&c.fields.picture);
    let paired = e.screenshots > 0 && image.is_some();
    let picture =
        ordinary && paired && IMG.find_iter(&image.unwrap().value).count() < e.screenshots;
    Budget {
        audio,
        picture,
        paired,
    }
}

struct Target {
    id: i64,
    model: String,
    seen: Vec<String>,
    budget: Budget,
}
#[derive(Default)]
struct Index {
    words: HashMap<String, Vec<Target>>,
    longest: usize,
    loaded: Option<Instant>,
    signature: String,
    profile: String,
}

async fn young(client: &AnkiClient, c: &AnkiConfig, page: &[i64]) -> anyhow::Result<HashSet<i64>> {
    if !c.grouping.encounters.young {
        return Ok(HashSet::new());
    }
    let ids = page
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    Ok(client
        .find_notes(&format!("(is:new OR is:learn) nid:{ids}"))
        .await?
        .into_iter()
        .collect())
}

async fn pending(state: &AppState) -> anyhow::Result<HashSet<i64>> {
    let mut ids=state.db.review_query(|conn|{
        let mut q=conn.prepare("SELECT COALESCE(json_extract(dialog_json,'$.event.grouped_into'),note_id) FROM review_cards WHERE reviewed_at IS NULL")?;
        Ok(q.query_map([],|r|r.get(0))?.collect::<Result<HashSet<i64>,_>>()?)
    }).await?;
    ids.extend(
        state
            .pending_enrichments
            .read()
            .await
            .iter()
            .map(|c| c.event.note_id),
    );
    Ok(ids)
}

impl Index {
    async fn refresh(
        &mut self,
        state: &AppState,
        client: &AnkiClient,
        c: &AnkiConfig,
    ) -> anyhow::Result<()> {
        let ids = client.find_notes(&query(c)).await?;
        let pending = pending(state).await?;
        let mut words: HashMap<String, Vec<Target>> = HashMap::new();
        for page in ids.chunks(250) {
            let young = young(client, c, page).await?;
            for n in client.notes_info(page).await? {
                if pending.contains(&n.note_id)
                    || (!c.note_types.is_empty() && !c.note_types.contains(&n.model_name))
                {
                    continue;
                }
                let (Some(term), Some(sentence)) = (
                    n.fields.get(c.grouping.match_field.trim()),
                    n.fields.get(&c.fields.sentence),
                ) else {
                    continue;
                };
                let word = normalized(&term.value);
                let budget = budget(c, &n, young.contains(&n.note_id));
                if word.is_empty() || !(budget.audio || budget.picture) {
                    continue;
                }
                words.entry(word).or_default().push(Target {
                    id: n.note_id,
                    model: n.model_name,
                    seen: previous_sentences(&sentence.value),
                    budget,
                });
            }
        }
        self.longest = words.keys().map(String::len).max().unwrap_or(0);
        self.words = words;
        self.loaded = Some(Instant::now());
        Ok(())
    }
}

#[derive(Default)]
struct LineTokens {
    lemmas: HashSet<String>,
    spans: Vec<std::ops::Range<usize>>,
    furigana: String,
}

fn append_reading(out: &mut String, surface: &str, reading: &str) {
    let kanji = |c: char| matches!(c,'㐀'..='䶿' | '一'..='鿿' | '豈'..='﫿' | '𠀀'..='𪛟' | '々');
    if reading.is_empty() || !surface.chars().any(kanji) {
        out.push_str(surface);
        return;
    }
    if out
        .chars()
        .last()
        .is_some_and(|last| !last.is_whitespace() && !"「『（([【、。・".contains(last))
    {
        out.push(' ');
    }
    let reading = crate::word_mining::hiragana(reading);
    // Leave matching kana on either side of the kanji outside Anki's reading.
    let prefix = surface
        .chars()
        .zip(reading.chars())
        .take_while(|(a, b)| a == b && !kanji(*a))
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    let suffix = surface[prefix..]
        .chars()
        .rev()
        .zip(reading[prefix..].chars().rev())
        .take_while(|(a, b)| a == b && !kanji(*a))
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    let end = surface.len() - suffix;
    out.push_str(&surface[..end]);
    let ruby = &reading[prefix..reading.len() - suffix];
    if !ruby.is_empty() {
        out.push('[');
        out.push_str(ruby);
        out.push(']');
    }
    out.push_str(&surface[end..]);
}

async fn tokens(state: &AppState, text: &str, japanese: bool) -> anyhow::Result<LineTokens> {
    if !japanese {
        return Ok(LineTokens {
            spans: text
                .unicode_word_indices()
                .map(|(s, w)| s..s + w.len())
                .collect(),
            ..Default::default()
        });
    }
    let dict = crate::word_mining::tokenizer::load(state.db.db_path.clone()).await?;
    let text = text.to_owned();
    tokio::task::spawn_blocking(move || {
        use sudachi::{
            analysis::{Mode, stateful_tokenizer::StatefulTokenizer},
            prelude::MorphemeList,
        };
        let mut tokenizer = StatefulTokenizer::create(dict.clone(), false, Mode::C);
        tokenizer.reset().push_str(&text);
        tokenizer.do_tokenize()?;
        let mut list = MorphemeList::empty(dict);
        list.collect_results(&mut tokenizer)?;
        let mut result = LineTokens::default();
        for t in list.iter() {
            result.lemmas.insert(t.dictionary_form().to_lowercase());
            result.spans.push(t.begin()..t.end());
            append_reading(
                &mut result.furigana,
                &text[t.begin()..t.end()],
                t.reading_form(),
            );
        }
        Ok(result)
    })
    .await?
}

async fn collect(state: &Arc<AppState>, cue: &Cue, index: &mut Index) -> anyhow::Result<()> {
    let config = state.config.read().await.clone();
    let c = &config.anki;
    if !c.grouping.encounters.enabled
        || c.grouping.match_field.trim().is_empty()
        || c.fields.sentence == c.grouping.match_field
    {
        return Ok(());
    }
    let client = state.anki_client.read().await.clone();
    let signature = serde_json::to_string(&(
        &c.url,
        &c.grouping,
        &c.fields,
        &c.note_types,
        &config.target_language,
    ))?;
    if signature != index.signature
        || index
            .loaded
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(300))
    {
        index.profile = grouping::active_profile(&client).await?;
        index.refresh(state, &client, c).await?;
        index.signature = signature.clone();
    }
    if index.words.is_empty() {
        return Ok(());
    }
    let sentence_html = html_escape::encode_text(&cue.line.text);
    let sentence = normalized(&sentence_html);
    let LineTokens {
        lemmas: mut keys,
        spans,
        furigana,
    } = tokens(
        state,
        &cue.line.text,
        crate::language::language_matches(Some("ja"), &config.target_language),
    )
    .await?;
    for (i, start) in spans.iter().enumerate() {
        for end in &spans[i..] {
            if end.end - start.start > index.longest {
                break;
            }
            if let Some(surface) = cue.line.text.get(start.start..end.end) {
                let word = surface
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase();
                if index.words.contains_key(&word) {
                    keys.insert(word);
                }
            }
        }
    }
    let mut targets = Vec::new();
    for word in &keys {
        for t in index
            .words
            .get(word)
            .into_iter()
            .flatten()
            .filter(|t| t.id < cue.captured && !t.seen.contains(&sentence))
        {
            targets.push((word, t));
        }
    }
    if targets.is_empty() {
        return Ok(());
    }
    let audio = cue.audio_resolved && targets.iter().any(|(_, t)| t.budget.audio);
    let image = targets.iter().any(|(_, t)| t.budget.picture);
    let paired = targets
        .iter()
        .any(|(_, t)| t.budget.audio && t.budget.paired);
    let (sound, picture) = assets(state, &client, &config, cue, audio, image, paired).await?;
    if sound.is_none() && picture.is_none() {
        return Ok(());
    }
    let _guard = state.grouping_lock.lock().await;
    let current = state.config.read().await;
    if current.anki.grouping != c.grouping
        || current.anki.url != c.url
        || serde_json::to_value(&current.anki.fields)? != serde_json::to_value(&c.fields)?
        || current.anki.note_types != c.note_types
        || current.target_language != config.target_language
    {
        index.loaded = None;
        return Ok(());
    }
    drop(current);
    ensure!(
        grouping::active_profile(&client).await? == index.profile,
        "Anki profile changed during capture"
    );
    let waiting = pending(state).await?;
    for (word, t) in targets {
        if waiting.contains(&t.id) {
            continue;
        }
        let n = grouping::fetch(&client, t.id).await?;
        if n.model_name != t.model
            || !n
                .fields
                .get(c.grouping.match_field.trim())
                .is_some_and(|f| normalized(&f.value) == *word)
            || !n
                .fields
                .get(&c.fields.sentence)
                .is_some_and(|f| !previous_sentences(&f.value).contains(&sentence))
        {
            continue;
        }
        let b = budget(c, &n, young(&client, c, &[t.id]).await?.contains(&t.id));
        let sound = sound.as_ref().filter(|_| b.audio);
        let image = picture
            .as_ref()
            .filter(|_| b.picture || sound.is_some() && b.paired);
        if sound.is_none() && image.is_none() {
            continue;
        }
        let mut fields = Fields::from([(c.fields.sentence.clone(), sentence_html.to_string())]);
        if !furigana.is_empty() && !c.grouping.furigana_field.is_empty() {
            fields
                .entry(c.grouping.furigana_field.clone())
                .or_insert_with(|| html_escape::encode_text(&furigana).into_owned());
        }
        if let Some(v) = sound {
            fields.insert(c.fields.sentence_audio.clone(), v.clone());
        }
        if let Some(v) = image {
            fields.insert(c.fields.picture.clone(), v.clone());
        }
        if let Some(name) = &c.fields.source_name {
            fields.insert(
                name.clone(),
                html_escape::encode_text(&cue.media.title).into_owned(),
            );
        }
        if let Some(name) = &c.fields.sentence_translation {
            fields.insert(name.clone(), cue.translation.clone());
        }
        let patch = grouping::patch(c, &n, &fields, cue.captured, c.grouping.order, false)?;
        let id = t.id;
        state
            .db
            .review_query(move |conn| {
                conn.execute("INSERT OR IGNORE INTO anki_group_targets VALUES (?1)", [id])?;
                Ok(())
            })
            .await?;
        client
            .update_note_fields(id, patch.clone(), None, None)
            .await?;
        let saved = grouping::fetch(&client, id).await?;
        ensure!(
            patch
                .iter()
                .all(|(k, v)| saved.fields.get(k).is_some_and(|f| &f.value == v)),
            "Anki did not retain the repeat encounter. Close the note editor."
        );
        if sound.is_some()
            && saved
                .tags
                .iter()
                .any(|t| t.eq_ignore_ascii_case("unvoiced"))
        {
            client.remove_tags(&[id], "unvoiced").await?;
        }
        tracing::info!(note_id = id, "Saved repeat encounter");
        state.encounter_refresh.notify_one();
    }
    Ok(())
}

fn voiced(pcm: &[u8]) -> bool {
    use webrtc_vad::{SampleRate, Vad, VadMode};
    let mut detector = Vad::new_with_rate_and_mode(SampleRate::Rate48kHz, VadMode::Aggressive);
    // Require three 20 ms speech frames to exclude isolated transitions.
    pcm.chunks_exact(960 * 2)
        .filter(|frame| {
            let samples: Vec<_> = frame
                .chunks_exact(2)
                .map(|s| i16::from_le_bytes([s[0], s[1]]))
                .collect();
            detector.is_voice_segment(&samples) == Ok(true)
        })
        .take(3)
        .count()
        == 3
}

async fn assets(
    state: &Arc<AppState>,
    client: &Arc<AnkiClient>,
    config: &Config,
    cue: &Cue,
    audio: bool,
    image: bool,
    paired: bool,
) -> anyhow::Result<(Option<String>, Option<String>)> {
    let np = &cue.media;
    let server = get_server(state, np.server_kind).await;
    let source = media::resolve_media_source(
        config,
        server.as_deref(),
        &np.item_id,
        &np.media_source_id,
        np.file_path.as_deref(),
    )?;
    let title = np.series_name.as_deref().unwrap_or(&np.title);
    let start = (cue.line.start_ms - config.mining.audio_start_offset_ms).max(0);
    let end = cue.line.end_ms + config.mining.audio_end_offset_ms;
    let mut sound = None;
    if audio {
        let clip = async {
            let (index, ordinal) = cue.audio_track;
            let key = media::episode_audio::SourceKey::new(&source, index, ordinal);
            let pcm = match state.audio_cache.episode.clip(&key, start, end).await {
                Some(pcm) => pcm,
                None => media::extract_pcm(&source, start, end, index, ordinal).await?,
            };
            if !voiced(&pcm) {
                return Ok(None);
            }
            let codec = config.mining.audio_codec;
            let bytes = media::encode_pcm(&pcm, codec).await?;
            let name = anki_media_filename(
                title,
                None,
                None,
                start,
                cue.captured,
                None,
                codec.extension(),
            );
            let name = client
                .store_media_file(&name, &media::to_base64(&bytes))
                .await?;
            anyhow::Ok(Some(format!("[sound:{name}]")))
        }
        .await;
        match clip {
            Ok(s) => sound = s,
            Err(e) => tracing::warn!(%e,"Repeat encounter audio unavailable"),
        }
    }
    let mut picture = None;
    if (image || paired && sound.is_some())
        && media::probe_media(&source, start)
            .await
            .is_ok_and(|p| p.has_visual_video)
    {
        picture = generate_and_store_screenshot(
            client,
            &source,
            title,
            None,
            None,
            (cue.line.start_ms + cue.line.end_ms) / 2,
            start,
            cue.captured,
            config.mining.static_screenshot_format,
        )
        .await;
    }
    Ok((sound, picture))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anki::NoteField;
    #[test]
    fn budgets_count_existing_media_and_require_exact_eligibility() {
        let mut c = AnkiConfig::default();
        c.grouping.encounters.tags = vec!["Study::Extra".into()];
        c.grouping.encounters.screenshots = 1;
        let mut n = NoteInfo {
            note_id: 1,
            model_name: "Kiku".into(),
            tags: vec!["Study::Extra::Other".into()],
            fields: HashMap::from([
                (
                    c.fields.sentence_audio.clone(),
                    NoteField {
                        value: String::new(),
                        order: 0,
                    },
                ),
                (
                    c.fields.picture.clone(),
                    NoteField {
                        value: "<IMG src='x'>".into(),
                        order: 1,
                    },
                ),
            ]),
        };
        assert!(!budget(&c, &n, false).audio);
        n.tags = vec!["STUDY::EXTRA".into()];
        let b = budget(&c, &n, false);
        assert!(b.audio && b.paired && !b.picture);
        c.grouping.encounters.screenshots = 0;
        assert!(!budget(&c, &n, false).paired);
        n.tags.clear();
        c.grouping.encounters.unvoiced = true;
        assert!(budget(&c, &n, false).audio);
        n.fields.get_mut(&c.fields.sentence_audio).unwrap().value = "[sound:old.opus]".into();
        assert!(!budget(&c, &n, false).audio);
        c.grouping.encounters.young = true;
        assert!(budget(&c, &n, true).audio);
        assert!(query(&c).contains("is:new OR is:learn"));
        assert!(!voiced(&vec![0; 48000]));
    }

    #[test]
    fn uses_anki_readings_with_okurigana() {
        let mut text = String::new();
        append_reading(&mut text, "今日", "キョウ");
        append_reading(&mut text, "は", "ハ");
        append_reading(&mut text, "食べる", "タベル");
        assert_eq!(text, "今日[きょう]は 食[た]べる");
    }
    #[test]
    fn repeat_matching_skips_each_prior_sentence() {
        let html = "<span data-group-id='4' data-nagare-context='1'>古い文</span><span data-group-id=3>A<br>B</span>";
        assert_eq!(previous_sentences(html), ["古い文", "a b"]);
    }
}
