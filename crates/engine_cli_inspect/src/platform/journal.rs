//! `journal`: a host journal's retained state, optionally compared with a progress save.
use super::{inspect::progress_save_of, invalid, newest};
use crate::CliError;
use engine_platform_host::{durable_view_of_progress, host::journal::Journal};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn entry_row(entry: &engine_platform_host::host::journal::Entry) -> Value {
    json!({
        "seq":entry.seq,
        "kind":if entry.is_reward() { "ad_reward" } else { "purchase" },
        "tx_id":entry.tx_id(),"store_id":entry.store_id(),
        "committed":entry.committed,"finish_allowed":entry.finish_allowed,
        "finished":entry.finished,
        "finish_status":serde_json::to_value(entry.finish_status).unwrap_or(Value::Null),
        "ledger":serde_json::to_value(entry.ledger).unwrap_or(Value::Null),
    })
}

pub(super) fn journal(text: &str, save: Option<&Value>) -> Result<Value, CliError> {
    let Some(journal) = Journal::load(text.as_bytes()) else {
        return Err(CliError::new(
            "platform_journal_unreadable",
            "The text is not a readable engine.platform.journal@1 file",
            json!({"field":"journal"}),
        ));
    };
    let mut totals = json!({});
    let entries = newest(
        "entries",
        journal.entries.iter().map(entry_row).collect(),
        &mut totals,
    );
    let mut result = json!({
        "instance":journal.instance,"next_seq":journal.next_seq,
        "slots":journal.slots.iter().map(|(slot, mark)| (slot.to_string(), json!(mark))).collect::<serde_json::Map<_, _>>(),
        "entries":entries,
        "live_ops":serde_json::to_value(&journal.live_ops).unwrap_or(Value::Null),
    });
    if totals.as_object().is_some_and(|map| !map.is_empty()) {
        result["totals"] = totals;
    }
    if let Some(save) = save {
        let save = progress_save_of(save, "save")?;
        let Some(view) = durable_view_of_progress(&save) else {
            return Err(invalid(
                "save",
                "The save has no readable engine.platform@1 section",
            ));
        };
        let in_journal: BTreeSet<&str> = journal.entries.iter().filter_map(|e| e.tx_id()).collect();
        let missing_in_journal: Vec<&String> = view
            .transactions
            .keys()
            .filter(|id| !in_journal.contains(id.as_str()))
            .collect();
        let missing_in_save: Vec<&str> = journal
            .entries
            .iter()
            .filter(|entry| entry.committed)
            .filter_map(|entry| entry.tx_id())
            .filter(|id| !view.transactions.contains_key(*id))
            .collect();
        let save_mark = view.instance_marks.get(&journal.instance).copied();
        let differs = match save_mark {
            Some(mark) => !journal.slots.values().any(|slot| *slot == mark),
            None => !journal.slots.is_empty(),
        };
        let mark_differences: Vec<Value> = differs
            .then(|| {
                json!({"instance":journal.instance,"journal_slot_marks":journal.slots,
                    "save_mark":save_mark})
            })
            .into_iter()
            .collect();
        result["comparison"] = json!({
            "matches":missing_in_journal.is_empty() && missing_in_save.is_empty() && mark_differences.is_empty(),
            "missing_in_journal":missing_in_journal,
            "missing_in_save":missing_in_save,
            "mark_differences":mark_differences,
        });
    }
    Ok(result)
}
