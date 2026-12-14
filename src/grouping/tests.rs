use super::*;
use crate::{
    anki::{NoteField, note_info_to_event},
    mining::AppDatabase,
};
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn note(id: i64, word: &str, sentence: &str) -> NoteInfo {
    let fields = [
        ("Expression", word),
        ("Sentence", sentence),
        ("SentenceAudio", "[sound:old.opus]"),
        ("Picture", "<img src='old.jpg'>"),
        ("Tag", ""),
    ];
    NoteInfo {
        note_id: id,
        model_name: "Kiku".into(),
        tags: vec!["study".into()],
        fields: fields
            .into_iter()
            .enumerate()
            .map(|(i, (k, v))| {
                (
                    k.into(),
                    NoteField {
                        value: v.into(),
                        order: i as i32,
                    },
                )
            })
            .collect(),
    }
}

fn config() -> AnkiConfig {
    let mut c = AnkiConfig::default();
    c.grouping.enabled = true;
    c.fields.sentence = "Sentence".into();
    c.fields.sentence_audio = "SentenceAudio".into();
    c.fields.picture = "Picture".into();
    c
}

#[test]
fn back_shift_and_followup_edits_keep_contexts_aligned() {
    let mut target = note(10, "猫", "first");
    target.fields.get_mut("Tag").unwrap().value = "<span data-group-id='1'>oldest</span>".into();
    let c = config();
    let values = Fields::from([
        ("Expression".into(), "猫".into()),
        ("Sentence".into(), "new\nline".into()),
        ("Picture".into(), r#"<img alt="a>b" src="new.jpg">"#.into()),
    ]);
    let fields = patch(&c, &target, &values, 20, Order::Back, false).unwrap();
    assert!(!fields.contains_key("Expression"));
    assert_eq!(
        fields["Sentence"],
        concat!(
            r#"<span data-group-id="10" data-nagare-context="10">first</span>"#,
            r#"<span data-group-id="1" data-nagare-context="20">new<br>line</span>"#
        )
    );
    assert_eq!(
        fields["SentenceAudio"],
        r#"<span data-group-id="10" data-nagare-context="10">[sound:old.opus]</span>"#
    );
    assert!(fields["Picture"].contains(r#"<img data-group-id="1" alt="a>b""#));
    assert!(fields["Tag"].contains("data-group-id='2'"));
    for (k, v) in fields {
        target.fields.get_mut(&k).unwrap().value = v;
    }
    let changed = edit_context(
        &target,
        20,
        &c,
        &Fields::from([("Sentence".into(), "corrected".into())]),
    )
    .unwrap();
    assert!(changed["Sentence"].contains("first</span>"));
    assert!(
        changed["Sentence"]
            .contains(r#"<span data-group-id="1" data-nagare-context="20">corrected</span>"#)
    );
    let original = edit_context(
        &target,
        10,
        &c,
        &Fields::from([("Sentence".into(), "changed original".into())]),
    )
    .unwrap();
    assert!(original["Sentence"].contains("new<br>line"));
    assert!(!original["Sentence"].contains("first"));
}

#[test]
fn overwrite_leaves_missing_fields_and_preexisting_groups_intact() {
    let c = config();
    let mut target = note(2, "猫", "old");
    let values = Fields::from([
        ("Sentence".into(), "replaced".into()),
        ("Picture".into(), " ".into()),
        ("Other".into(), "skip".into()),
    ]);
    let result = patch(&c, &target, &values, 5, Order::Front, true).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(markup::plain(&result["Sentence"]), "replaced");
    target.fields.get_mut("Sentence").unwrap().value = result["Sentence"].clone();
    let values = Fields::from([(
        "Sentence".into(),
        "<b data-group-id='22'>already grouped</b>tail".into(),
    )]);
    let result = patch(&c, &target, &values, 7, Order::Front, false).unwrap();
    assert!(result["Sentence"].contains(
        r#"<b data-group-id='22' data-nagare-context="7">already grouped</b><span data-group-id="23" data-nagare-context="7">tail</span>"#
    ));
    target.fields.get_mut("Sentence").unwrap().value = result["Sentence"].clone();
    let edit = edit_context(
        &target,
        5,
        &c,
        &Fields::from([("Sentence".into(), "edited overwrite".into())]),
    )
    .unwrap();
    assert!(edit["Sentence"].contains("already grouped</b>"));
    assert!(edit["Sentence"].contains("edited overwrite</span>"));
}

struct Collection {
    notes: HashMap<i64, NoteInfo>,
    calls: Vec<String>,
    fail_tag: bool,
}
impl Collection {
    fn reply(&mut self, request: Value) -> Value {
        let action = request["action"].as_str().unwrap();
        self.calls.push(action.into());
        let p = &request["params"];
        let result = match action {
            "findNotes" => json!([50, 7, 5, 12, 6, 11, 200]),
            "notesInfo" => {
                let mut rows = Vec::new();
                for id in p["notes"].as_array().unwrap() {
                    if let Some(n) = self.notes.get(&id.as_i64().unwrap()) {
                        rows.push(json!({"noteId": n.note_id, "modelName": n.model_name, "tags": n.tags, "fields": n.fields}));
                    }
                }
                Value::Array(rows)
            }
            "getActiveProfile" => json!("Test"),
            "guiSelectedNotes" => json!([]),
            "findCards" => json!([1234]),
            "updateNoteFields" => {
                let note = self
                    .notes
                    .get_mut(&p["note"]["id"].as_i64().unwrap())
                    .unwrap();
                for (key, value) in p["note"]["fields"].as_object().unwrap() {
                    note.fields.get_mut(key).unwrap().value = value.as_str().unwrap().into();
                }
                Value::Null
            }
            "addTags" if self.fail_tag => {
                self.fail_tag = false;
                return json!({"error": "simulated tag failure", "result": null});
            }
            "addTags" => {
                assert_eq!(p["tags"].as_str(), Some("study watched"));
                Value::Null
            }
            "deleteNotes" => {
                self.notes.remove(&p["notes"][0].as_i64().unwrap());
                Value::Null
            }
            _ => panic!("Unexpected Anki action {action}"),
        };
        json!({"result":result,"error":null})
    }
}

#[tokio::test]
async fn discovers_exact_older_notes_and_resumes_after_a_target_write() {
    let mut model = note(5, "Straße", "different model");
    model.model_name = "Another model".into();
    let mut source = note(50, "<b>Straße</b>", "new");
    source
        .tags
        .extend(["LEECH", "Study", "Marked", "potential_leech"].map(String::from));
    let event = note_info_to_event(source.clone(), "Sentence");
    let notes = [
        source,
        model,
        note(6, "Straßen", "different word"),
        note(7, "STRASSE", "oldest"),
        note(12, "STRASSE", "another"),
    ]
    .into_iter()
    .map(|n| (n.note_id, n))
    .collect();
    let store = Arc::new(Mutex::new(Collection {
        notes,
        calls: vec![],
        fail_tag: true,
    }));
    let app = Router::new().route(
        "/",
        post({
            let store = store.clone();
            move |Json(body): Json<Value>| {
                let reply = store.lock().unwrap().reply(body);
                async move { Json(reply) }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut config = config();
    config.url = url.clone();
    let client = AnkiClient::new(&url, None);
    assert!(
        prompt(&client, &AnkiConfig::default(), &event)
            .await
            .is_none()
    );
    assert!(store.lock().unwrap().calls.is_empty());
    assert_eq!(
        candidates(&client, &config, &event)
            .await
            .unwrap()
            .iter()
            .map(|n| n.note_id)
            .collect::<Vec<_>>(),
        [7, 12]
    );
    config.grouping.auto_merge = true;
    assert_eq!(
        candidates(&client, &config, &event).await.unwrap()[0].note_id,
        7
    );
    let path =
        std::env::temp_dir().join(format!("nagare-grouping-{}.sqlite", uuid::Uuid::new_v4()));
    let db = AppDatabase::new(path.clone(), None).await.unwrap();
    let choice = Choice {
        target_note_id: Some(7),
        order: Order::Back,
        overwrite: false,
        delete_duplicate: true,
    };
    let tags = vec!["watched".into()];
    assert!(
        apply_merge(&client, &db, &config, 50, &choice, None, &tags, &[])
            .await
            .is_err()
    );
    assert!(store.lock().unwrap().notes.contains_key(&50));
    let receipt = merge_receipt(&db, 50).await.unwrap().unwrap();
    let (_, cards) = apply_merge(
        &client,
        &db,
        &config,
        50,
        &choice,
        Some(receipt),
        &tags,
        &[],
    )
    .await
    .unwrap();
    assert_eq!(cards, [1234]);
    let state = store.lock().unwrap();
    assert!(!state.notes.contains_key(&50));
    assert_eq!(
        state
            .calls
            .iter()
            .filter(|s| s.as_str() == "updateNoteFields")
            .count(),
        1
    );
    assert_eq!(state.calls.last().unwrap(), "deleteNotes");
    assert_eq!(
        state.notes[&7].fields["Sentence"]
            .value
            .matches("new</span>")
            .count(),
        1
    );
    drop(state);
    task.abort();
    std::fs::remove_file(path).unwrap();
}
