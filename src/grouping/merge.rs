use super::*;
use crate::{anki::note_info_to_event, mining::AppDatabase};
use anyhow::bail;
use caseless::Caseless;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    pub source: NewCardEvent,
    pub target: i64,
    pub choice: Choice,
    pub profile: String,
    pub url: String,
    pub match_field: String,
    pub complete: bool,
    /// Retain the intended target write until history and optional deletion finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<PendingPatch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingPatch {
    fields: Fields,
    before: Fields,
}

impl PendingPatch {
    fn build(
        config: &AnkiConfig,
        target: &NoteInfo,
        source: &NewCardEvent,
        choice: &Choice,
    ) -> anyhow::Result<Self> {
        let values = source
            .fields
            .iter()
            .map(|(k, f)| (k.clone(), f.value.clone()))
            .collect();
        let fields = patch(
            config,
            target,
            &values,
            source.note_id,
            choice.order,
            choice.overwrite,
        )?;
        let before = fields
            .keys()
            .map(|k| (k.clone(), target.fields[k].value.clone()))
            .collect();
        Ok(Self { fields, before })
    }

    fn saved(&self, target: &NoteInfo, owner: i64) -> bool {
        // Another successful merge may have added more contexts to the same fields.
        self.fields.iter().all(|(name, expected)| {
            let Some(current) = target.fields.get(name) else {
                return false;
            };
            if &current.value == expected {
                return true;
            }
            let ranges = markup::owned_ranges(expected, owner);
            !ranges.is_empty()
                && ranges
                    .into_iter()
                    .all(|r| current.value.contains(&expected[r]))
        })
    }
}

pub async fn merge_receipt(db: &AppDatabase, id: i64) -> anyhow::Result<Option<Receipt>> {
    db.review_query(move |conn| {
        let raw: Option<String> = conn
            .query_row(
                "SELECT receipt FROM anki_merges WHERE source=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
    })
    .await
}

impl Receipt {
    pub async fn save(&self, db: &AppDatabase) -> anyhow::Result<()> {
        let (source, target, raw) = (
            self.source.note_id,
            self.target,
            serde_json::to_string(self)?,
        );
        db.review_query(move |conn| {
            let saved = conn.execute("INSERT INTO anki_merges(source,target,receipt) VALUES (?1,?2,?3)
                ON CONFLICT(source) DO UPDATE SET receipt=excluded.receipt WHERE target=excluded.target", params![source,target,raw])?;
            ensure!(saved == 1, "This note already has a different merge target");
            Ok(())
        }).await
    }
    pub fn finish(&mut self) {
        self.complete = true;
        self.pending = None;
    }
    pub async fn keep_duplicate(
        &self,
        db: &AppDatabase,
        client: &AnkiClient,
        config: &AnkiConfig,
    ) -> anyhow::Result<()> {
        self.check_collection(client, config).await?;
        fetch(client, self.source.note_id).await.context(
            "The duplicate was already deleted. Finish the previous merge to recover its history",
        )?;
        let (source, target) = (self.source.note_id, self.target);
        db.review_query(move |mut conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO anki_group_targets VALUES (?1)",
                [target],
            )?;
            tx.execute(
                "DELETE FROM anki_merges WHERE source=?1 AND target=?2",
                params![source, target],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }
    pub async fn check_collection(
        &self,
        client: &AnkiClient,
        config: &AnkiConfig,
    ) -> anyhow::Result<()> {
        ensure!(
            self.url == config.url && self.profile == active_profile(client).await?,
            "Switch to the original Anki profile to update this grouped note"
        );
        Ok(())
    }
}

pub(crate) async fn active_profile(client: &AnkiClient) -> anyhow::Result<String> {
    let profile = client.invoke("getActiveProfile", json!({})).await?;
    Ok(profile
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Anki has no active profile")?
        .to_owned())
}

fn verify_match(source: &NewCardEvent, target: &NoteInfo, name: &str) -> anyhow::Result<()> {
    let key = source
        .fields
        .get(name)
        .map(|f| markup::word(&f.value))
        .unwrap_or_default();
    ensure!(
        target.note_id > 0
            && target.note_id < source.note_id
            && !key.is_empty()
            && source.model_name == target.model_name
            && target
                .fields
                .get(name)
                .is_some_and(|f| markup::word(&f.value) == key),
        "The selected note is no longer an older exact match"
    );
    Ok(())
}

pub fn safe_tags(tags: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    tags.iter()
        .map(|t| t.trim())
        .filter(|t| {
            let key: String = t.chars().default_case_fold().collect();
            !matches!(key.as_str(), "" | "leech" | "marked" | "potential_leech") && seen.insert(key)
        })
        .map(str::to_owned)
        .collect()
}

/// Called under the shared Anki write lock. A receipt is durable before the first
/// target mutation. Provenance in the submitted fields resolves lost write replies.
pub async fn apply_merge(
    client: &AnkiClient,
    db: &AppDatabase,
    config: &AnkiConfig,
    id: i64,
    choice: &Choice,
    receipt: Option<Receipt>,
    add: &[String],
    remove: &[String],
) -> anyhow::Result<(Receipt, Vec<i64>)> {
    let target_id = choice.target_note_id.context("Select an original note")?;
    let receipt = match receipt {
        Some(r) => {
            r.check_collection(client, config).await?;
            r
        }
        None => {
            ensure!(config.grouping.enabled, "Field grouping is disabled");
            let original = fetch(client, id).await?;
            let source = note_info_to_event(original, &config.fields.sentence);
            let profile = active_profile(client).await?;
            let target = fetch(client, target_id).await?;
            verify_match(&source, &target, config.grouping.match_field.trim())?;
            let pending = PendingPatch::build(config, &target, &source, choice)?;
            let r = Receipt {
                source,
                target: target_id,
                choice: choice.clone(),
                complete: false,
                profile,
                pending: Some(pending),
                url: config.url.clone(),
                match_field: config.grouping.match_field.trim().into(),
            };
            r.save(db).await?;
            r
        }
    };
    let target = fetch(client, target_id).await?;
    verify_match(&receipt.source, &target, &receipt.match_field)?;
    let plan = receipt
        .pending
        .as_ref()
        .context("Missing saved merge fields")?;
    if !plan.saved(&target, id) {
        ensure!(
            plan.before
                .iter()
                .all(|(k, v)| target.fields.get(k).is_some_and(|f| &f.value == v)),
            "The original changed during the merge. Both notes were kept. Inspect the original before retrying."
        );
        client.deselect_for_merge(target_id).await?;
        client
            .update_note_fields(target_id, plan.fields.clone(), None, None)
            .await?;
        let saved = fetch(client, target_id).await?;
        ensure!(
            plan.saved(&saved, id),
            "Anki did not retain the grouped fields. Close the note editor and retry."
        );
    }
    let tags = safe_tags(&[receipt.source.tags.as_slice(), add].concat());
    if !tags.is_empty() {
        client.add_tags(&[target_id], &tags.join(" ")).await?;
    }
    if !remove.is_empty() {
        client.remove_tags(&[target_id], &remove.join(" ")).await?;
    }
    let cards = client.find_cards_for_note(target_id).await?;
    if choice.delete_duplicate {
        receipt.check_collection(client, config).await?;
        ensure!(
            plan.saved(&fetch(client, target_id).await?, id),
            "The original changed before cleanup. Both notes were kept."
        );
        if let Some(source) = client
            .notes_info(&[id])
            .await?
            .into_iter()
            .find(|n| n.note_id == id)
        {
            ensure!(
                source.model_name == receipt.source.model_name
                    && source.fields.len() == receipt.source.fields.len()
                    && source.fields.iter().all(|(k, v)| receipt
                        .source
                        .fields
                        .get(k)
                        .is_some_and(|f| f.value == v.value))
                    && source.tags.iter().all(|t| receipt.source.tags.contains(t)),
                "The duplicate changed during the merge. Both notes were kept."
            );
            client.invoke("deleteNotes", json!({"notes":[id]})).await?;
        }
    }
    Ok((receipt, cards))
}

/// Replace only this review item's context inside a freshly read original note.
pub fn edit_context(
    note: &NoteInfo,
    owner: i64,
    config: &AnkiConfig,
    fields: &Fields,
) -> anyhow::Result<Fields> {
    let group_id = note.fields.values().find_map(|f| {
        let range = markup::owned_ranges(&f.value, owner).into_iter().next()?;
        markup::first_id(&f.value[range])
    });
    let has_context = note
        .fields
        .values()
        .any(|f| !markup::owned_ranges(&f.value, owner).is_empty());
    ensure!(
        owner == note.note_id || has_context,
        "This context was removed from the original Anki note"
    );
    let mut patch = Fields::new();
    for (name, new) in fields {
        let Some(f) = note.fields.get(name) else {
            continue;
        };
        let html = &f.value;
        let image = name == &config.fields.picture;
        let ranges = markup::owned_ranges(html, owner);
        if let Some(first) = ranges.first() {
            let replacement = match markup::first_id(&html[first.clone()]).or(group_id) {
                Some(id) => group(new, id, image),
                None => new.clone(),
            };
            let mut value = html.clone();
            for range in ranges.iter().skip(1).rev() {
                value.replace_range(range.clone(), "");
            }
            value.replace_range(
                first.clone(),
                &markup::mark(&replacement, owner, image, None),
            );
            patch.insert(name.clone(), value);
        } else if !html.contains("data-nagare-context=")
            && markup::first_id(html).is_none()
            && owner == note.note_id
        {
            patch.insert(name.clone(), new.clone());
        } else if new.is_empty() {
            continue;
        } else if let Some(id) = group_id {
            // A previously empty translation or picture can join the existing group.
            patch.insert(
                name.clone(),
                format!(
                    "{html}{}",
                    markup::mark(&group(new, id, image), owner, image, None)
                ),
            );
        } else {
            bail!("Could not identify this context in field {name}. Edit that field in Anki.");
        }
    }
    Ok(patch)
}
