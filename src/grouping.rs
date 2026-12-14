//! Kiku context ordering and duplicate-note selection, shared by live mining and review.
pub(crate) mod markup;
mod merge;
#[cfg(test)]
mod tests;
use crate::{
    anki::{AnkiClient, NewCardEvent, NoteInfo},
    config::AnkiConfig,
};
use anyhow::{Context, ensure};
pub(crate) use merge::{Receipt, apply_merge, edit_context, merge_receipt};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub use crate::config::GroupOrder as Order;
pub(crate) use merge::active_profile;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub note_id: i64,
    sentence: String,
    tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prompt {
    #[serde(default)]
    pub resuming: bool,
    pub candidates: Vec<Candidate>,
    pub auto_merge: bool,
    pub watch_enabled: bool,
    order: Order,
    overwrite: bool,
    delete_duplicate: bool,
    error: Option<String>,
}
impl Prompt {
    pub fn resume(receipt: &Receipt) -> Self {
        Self {
            resuming: true,
            candidates: vec![Candidate {
                note_id: receipt.target,
                sentence: "Finish previous merge".into(),
                tags: vec![],
            }],
            auto_merge: false,
            watch_enabled: false,
            order: receipt.choice.order,
            overwrite: receipt.choice.overwrite,
            delete_duplicate: receipt.choice.delete_duplicate,
            error: None,
        }
    }
    pub fn requires_choice(&self) -> bool {
        !self.auto_merge && !self.candidates.is_empty()
    }
    pub fn default_choice(&self) -> Option<Choice> {
        self.auto_merge.then(|| Choice {
            target_note_id: self.candidates.first().map(|c| c.note_id),
            order: self.order,
            overwrite: self.overwrite,
            delete_duplicate: self.delete_duplicate,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Choice {
    pub target_note_id: Option<i64>,
    pub order: Order,
    pub overwrite: bool,
    pub delete_duplicate: bool,
}

pub fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub async fn prompt(
    client: &AnkiClient,
    config: &AnkiConfig,
    event: &NewCardEvent,
) -> Option<Prompt> {
    let settings = &config.grouping;
    if !settings.enabled && !settings.encounters.enabled {
        return None;
    }
    let mut result = Prompt {
        resuming: false,
        candidates: vec![],
        auto_merge: settings.auto_merge,
        order: settings.order,
        overwrite: settings.overwrite,
        delete_duplicate: settings.delete_duplicate,
        watch_enabled: settings.encounters.enabled,
        error: None,
    };
    if settings.enabled && event.grouped_into.is_none() {
        match candidates(client, config, event).await {
            Ok(found) => result.candidates = found,
            Err(error) => {
                tracing::warn!(note_id = event.note_id, %error, "Anki duplicate search failed");
                result.error = Some(format!(
                    "Duplicate search failed. You can keep this note separate. {error}"
                ));
            }
        }
    }
    Some(result)
}

async fn candidates(
    client: &AnkiClient,
    config: &AnkiConfig,
    source: &NewCardEvent,
) -> anyhow::Result<Vec<Candidate>> {
    let name = config.grouping.match_field.trim();
    let Some(field) = source.fields.get(name) else {
        return Ok(vec![]);
    };
    let key = markup::word(&field.value);
    if key.is_empty() || source.model_name.is_empty() {
        return Ok(vec![]);
    }
    let query = format!(
        "{} {}",
        quote(&format!("note:{}", source.model_name)),
        quote(&format!("{name}:{}", markup::plain(&field.value).trim()))
    );
    let mut ids = client.find_notes(&query).await?;
    ids.retain(|id| *id > 0 && *id < source.note_id);
    ids.sort_unstable();
    ids.dedup();
    let mut matches = Vec::new();
    for page in ids.chunks(if config.grouping.auto_merge { 16 } else { 250 }) {
        for note in client.notes_info(page).await? {
            if page.binary_search(&note.note_id).is_ok()
                && note.model_name == source.model_name
                && note
                    .fields
                    .get(name)
                    .is_some_and(|f| markup::word(&f.value) == key)
            {
                matches.push(Candidate {
                    note_id: note.note_id,
                    tags: note.tags,
                    sentence: note
                        .fields
                        .get(&config.fields.sentence)
                        .map(|f| markup::plain(&f.value))
                        .unwrap_or_default(),
                });
            }
        }
        if config.grouping.auto_merge && !matches.is_empty() {
            break;
        }
    }
    matches.sort_by_key(|n| n.note_id);
    if config.grouping.auto_merge {
        matches.truncate(1);
    }
    Ok(matches)
}

pub(crate) async fn fetch(client: &AnkiClient, id: i64) -> anyhow::Result<NoteInfo> {
    client
        .notes_info(&[id])
        .await?
        .into_iter()
        .find(|n| n.note_id == id)
        .with_context(|| format!("Anki note #{id} no longer exists"))
}

pub type Fields = HashMap<String, String>;

fn group(value: &str, id: u64, image: bool) -> String {
    let mut result = String::new();
    markup::append(&mut result, value, id, image);
    result
}

pub(crate) fn patch(
    config: &AnkiConfig,
    target: &NoteInfo,
    values: &Fields,
    source_id: i64,
    order: Order,
    overwrite: bool,
) -> anyhow::Result<Fields> {
    let names = &config.fields;
    let settings = &config.grouping;
    let mut seen = HashSet::from([settings.match_field.trim().to_lowercase()]);
    let mut min = u64::try_from(target.note_id)?;
    let mut max = min;
    ensure!(min > 0 && source_id > 0, "Invalid Anki context ID");
    let mut pairs = Vec::new();
    for name in [
        names.picture.as_str(),
        &names.sentence,
        &names.sentence_audio,
        settings.furigana_field.as_str(),
        names.sentence_translation.as_deref().unwrap_or(""),
        names.source_name.as_deref().unwrap_or(""),
    ]
    .into_iter()
    .chain(settings.additional_fields.iter().map(String::as_str))
    {
        let name = name.trim();
        if name.is_empty() || !seen.insert(name.to_lowercase()) {
            continue;
        }
        let Some(prior) = target.fields.get(name) else {
            continue;
        };
        let new = values.get(name).map(String::as_str).unwrap_or("");
        for html in [prior.value.as_str(), new] {
            markup::bounds(html, &mut min, &mut max).context("Unsupported Kiku group ID")?;
        }
        pairs.push((name, prior.value.as_str(), new));
    }
    ensure!(
        pairs.iter().any(|(_, _, new)| !new.trim().is_empty()),
        "No mapped context fields contain data to group"
    );
    let shift = order == Order::Back && min <= 1;
    let new_id = match order {
        Order::Front => {
            (source_id as u64).max(max.checked_add(1).context("Kiku group ID overflow")?)
        }
        Order::Back if shift => {
            ensure!(max < u64::MAX, "Kiku group ID overflow");
            1
        }
        Order::Back => min - 1,
    };
    let prior_id = if shift {
        (target.note_id as u64).max(2)
    } else {
        target.note_id as u64
    };
    let mut fields = Fields::new();
    for (name, old, new) in pairs {
        let old = if shift {
            markup::shift_ids(old)
        } else {
            old.into()
        };
        if new.trim().is_empty() {
            // A screenshot-only encounter must still attach the original audio to
            // its own sentence, even when the new context has no audio.
            let original = if !overwrite && !old.is_empty() {
                markup::group_prior(&old, prior_id, name == names.picture, target.note_id)
            } else {
                old.into_owned()
            };
            if original != target.fields[name].value {
                fields.insert(name.into(), original);
            }
            continue;
        }
        let new = if shift {
            markup::shift_ids(new)
        } else {
            new.into()
        };
        let image = name == names.picture;
        let fresh = if overwrite {
            new.into_owned()
        } else {
            group(&new, new_id, image)
        };
        let mut html = markup::mark(&fresh, source_id, image, None);
        if !overwrite && !old.is_empty() {
            let original = markup::group_prior(&old, prior_id, image, target.note_id);
            html = if order == Order::Back {
                original + &html
            } else {
                html + &original
            };
        }
        if name == names.sentence || name == settings.furigana_field {
            html = html.replace("\r\n", "<br>").replace(['\n', '\r'], "<br>");
        }
        fields.insert(name.into(), html);
    }
    Ok(fields)
}
