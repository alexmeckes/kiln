//! Durable progress slot records shared by the desktop player and the mobile hosts.
//!
//! Both hosts keep one game's record in `auto` and the record before it in `previous`, under
//! the same store ids, so the slot identity, the launch read and the record shape live here
//! once. When to save, and what a failed restore does, stays with each host.
use crate::{SaveStore, StorageRequest};
use engine_runtime::progress::ProgressSave;
use serde_json::{Value, json};

pub(crate) const AUTO: &str = "auto";
pub(crate) const PREVIOUS: &str = "previous";

/// The store id of a durable progress slot (`auto` or `previous`); the store requires the
/// `progress:{game_id}:{slot}` namespace for progress envelopes.
pub(crate) fn progress_slot_id(app_id: &str, game_id: &str, slot: &str) -> String {
    format!("desktop:{app_id}:progress:{game_id}:{slot}")
}

/// The observed revision of a progress slot; `Unknown` after a failed read or write.
#[derive(Clone, Debug)]
pub(crate) enum Revision {
    Known(Option<String>),
    Unknown,
}

/// One progress slot read at launch.
#[derive(Default)]
pub(crate) struct SlotRead {
    pub revision: Option<Revision>,
    pub save: Option<(String, ProgressSave)>,
    pub error: Option<String>,
}

pub(crate) fn read_progress(store: &SaveStore, id: &str) -> SlotRead {
    let item = match store.execute(StorageRequest::Get { id: id.to_owned() }) {
        Ok(item) => item,
        Err(error) => {
            return SlotRead {
                revision: Some(Revision::Unknown),
                error: Some(error),
                ..SlotRead::default()
            };
        }
    };
    let revision = Some(Revision::Known(
        item["revision"].as_str().map(str::to_owned),
    ));
    let Some(json) = item["json"].as_str() else {
        return SlotRead {
            revision,
            ..SlotRead::default()
        };
    };
    match ProgressSave::from_json(json) {
        Ok(save) => SlotRead {
            revision,
            save: Some((json.to_owned(), save)),
            error: None,
        },
        Err(error) => SlotRead {
            revision,
            save: None,
            error: Some(error.to_string()),
        },
    }
}

/// The store record of `save`, whose exact envelope text is `json`.
pub(crate) fn progress_item(
    app_id: &str,
    slot: &str,
    save: &ProgressSave,
    json: &str,
    updated_at: String,
) -> Value {
    json!({
        "id": progress_slot_id(app_id, &save.game_id, slot),
        "slot": slot,
        "label": save.label,
        "format": save.format,
        "game_id": save.game_id,
        "schema_version": save.schema_version,
        "revision": crate::digest(json.as_bytes()),
        "updated_at": updated_at,
        "json": json,
    })
}
