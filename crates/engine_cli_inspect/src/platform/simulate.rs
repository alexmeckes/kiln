//! `simulate`: the mock device's fault schedule (`DeviceLife`) against the installed
//! application, in memory. Nothing is written to the project; the scene is read once under the
//! observation guard and the run happens after it is released.
use super::{MAX_SCHEDULE, MAX_TICKS, ScheduleEvent, invalid, newest};
use crate::{CliError, scenario::platform::PlatformScenario};
use engine_core::EngineBuilder;
use engine_model::Scene;
use engine_platform_host::mock::{DeviceLife, LifeEvent, LifeReport, Restore};
use serde_json::{Value, json};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

pub(super) struct Request {
    pub scene: String,
    pub policy: Value,
    pub bindings: Option<Value>,
    pub channel: Option<String>,
    pub seed: Option<u64>,
    pub schedule: Option<Vec<ScheduleEvent>>,
    pub ticks: u64,
}

/// Every schedule wire event name except `app_update`, which is refused (one build).
pub(super) const EVENT_NAMES: [&str; 20] = [
    "press",
    "kill",
    "kill_before_journal_persist",
    "kill_after_persist_before_inject",
    "progress_save",
    "progress_save_killed_before_write",
    "progress_save_killed_before_commit",
    "pair_save_killed_before_commit",
    "rotate_pair_save",
    "exact_save",
    "rollback_current",
    "rollback_previous",
    "redeliver",
    "away",
    "reorder_callbacks",
    "retire_slot",
    "retire_slot_while_down",
    "reinstall",
    "start_new",
    "continue_older",
];

/// The device event of one wire row. The error is the offending field and its message.
pub(super) fn life_event(event: &ScheduleEvent) -> Result<LifeEvent, (&'static str, String)> {
    let slot = || match event.slot {
        Some(slot) if slot < 4 => Ok(slot),
        _ => Err(("slot", "slot is required and below 4".to_owned())),
    };
    Ok(match event.event.as_str() {
        "press" => LifeEvent::Press(
            event
                .action
                .clone()
                .ok_or(("action", "press needs an action".to_owned()))?,
        ),
        "kill" => LifeEvent::Kill,
        "kill_before_journal_persist" => LifeEvent::KillBeforeJournalPersist,
        "kill_after_persist_before_inject" => LifeEvent::KillAfterPersistBeforeInject,
        "progress_save" => LifeEvent::ProgressSave,
        "progress_save_killed_before_write" => LifeEvent::ProgressSaveKilledBeforeWrite,
        "progress_save_killed_before_commit" => LifeEvent::ProgressSaveKilledBeforeCommit,
        "pair_save_killed_before_commit" => LifeEvent::PairSaveKilledBeforeCommit,
        "rotate_pair_save" => LifeEvent::RotatePairSave,
        "exact_save" => LifeEvent::ExactSave,
        "rollback_current" => LifeEvent::RollbackCurrent,
        "rollback_previous" => LifeEvent::RollbackPrevious,
        "redeliver" => LifeEvent::Redeliver,
        "away" => LifeEvent::Away {
            ms: event.ms.ok_or(("ms", "away needs ms".to_owned()))?,
        },
        "reorder_callbacks" => LifeEvent::ReorderCallbacks,
        "retire_slot" => LifeEvent::RetireSlot(slot()?),
        "retire_slot_while_down" => LifeEvent::RetireSlotWhileDown(slot()?),
        "reinstall" => LifeEvent::Reinstall,
        "start_new" => LifeEvent::StartNew,
        "continue_older" => LifeEvent::ContinueOlder,
        "app_update" => {
            return Err((
                "event",
                "app_update is refused: a simulation runs one build".to_owned(),
            ));
        }
        other => {
            return Err((
                "event",
                format!(
                    "unknown event {other}; valid events: {}",
                    EVENT_NAMES.join(", ")
                ),
            ));
        }
    })
}

/// The wire row of a device event (the inverse of [`life_event`]).
pub(super) fn wire_of(at: u64, event: &LifeEvent) -> ScheduleEvent {
    let row = |name: &str| ScheduleEvent {
        at,
        event: name.to_owned(),
        action: None,
        ms: None,
        slot: None,
    };
    match event {
        LifeEvent::Press(action) => ScheduleEvent {
            action: Some(action.clone()),
            ..row("press")
        },
        LifeEvent::Kill => row("kill"),
        LifeEvent::KillBeforeJournalPersist => row("kill_before_journal_persist"),
        LifeEvent::KillAfterPersistBeforeInject => row("kill_after_persist_before_inject"),
        LifeEvent::ProgressSave => row("progress_save"),
        LifeEvent::ProgressSaveKilledBeforeWrite => row("progress_save_killed_before_write"),
        LifeEvent::ProgressSaveKilledBeforeCommit => row("progress_save_killed_before_commit"),
        LifeEvent::PairSaveKilledBeforeCommit => row("pair_save_killed_before_commit"),
        LifeEvent::RotatePairSave => row("rotate_pair_save"),
        LifeEvent::ExactSave => row("exact_save"),
        LifeEvent::RollbackCurrent => row("rollback_current"),
        LifeEvent::RollbackPrevious => row("rollback_previous"),
        LifeEvent::AppUpdate { .. } => row("app_update"),
        LifeEvent::Redeliver => row("redeliver"),
        LifeEvent::Away { ms } => ScheduleEvent {
            ms: Some(*ms),
            ..row("away")
        },
        LifeEvent::ReorderCallbacks => row("reorder_callbacks"),
        LifeEvent::RetireSlot(slot) => ScheduleEvent {
            slot: Some(*slot),
            ..row("retire_slot")
        },
        LifeEvent::RetireSlotWhileDown(slot) => ScheduleEvent {
            slot: Some(*slot),
            ..row("retire_slot_while_down")
        },
        LifeEvent::Reinstall => row("reinstall"),
        LifeEvent::StartNew => row("start_new"),
        LifeEvent::ContinueOlder => row("continue_older"),
    }
}

/// The bounds that need no application: ticks, schedule size, event names and fields.
pub(super) fn check_bounds(ticks: u64, schedule: Option<&[ScheduleEvent]>) -> Result<(), CliError> {
    if !(1..=MAX_TICKS).contains(&ticks) {
        return Err(invalid("ticks", format!("ticks must be 1 to {MAX_TICKS}")));
    }
    let Some(schedule) = schedule else {
        return Ok(());
    };
    if schedule.len() > MAX_SCHEDULE {
        return Err(invalid(
            "schedule",
            format!("a schedule holds at most {MAX_SCHEDULE} events"),
        ));
    }
    for (index, event) in schedule.iter().enumerate() {
        if event.at >= ticks {
            return Err(invalid(
                &format!("schedule[{index}].at"),
                "an event's at must be below ticks",
            ));
        }
        life_event(event)
            .map_err(|(field, message)| invalid(&format!("schedule[{index}].{field}"), message))?;
    }
    Ok(())
}

/// The installed factory's builder. A plain `fn`, so it runs on the request's thread.
fn installed_builder() -> EngineBuilder {
    let factory = engine_runtime::installed_application().expect("an application is installed");
    factory().expect("the installed application builds")
}

fn failed(message: impl Into<String>) -> CliError {
    CliError::new("platform_simulate_failed", message, json!({}))
}

fn restore_name(restore: &Restore) -> String {
    match restore {
        Restore::Exact => "exact".into(),
        Restore::Progress(slot) => format!("progress:{slot}"),
        Restore::Fresh => "fresh".into(),
    }
}

fn report(
    report: &LifeReport,
    dropped: usize,
    schedule: &[(u64, LifeEvent)],
    source: &str,
) -> Value {
    let mut totals = json!({});
    let violations = newest(
        "violations",
        report.violations.iter().map(|v| json!(v)).collect(),
        &mut totals,
    );
    let finishes = newest(
        "finishes",
        report.finishes.iter().map(|f| json!(f)).collect(),
        &mut totals,
    );
    let restores = newest(
        "restores",
        report
            .restores
            .iter()
            .map(|r| json!(restore_name(r)))
            .collect(),
        &mut totals,
    );
    let rows = newest(
        "schedule",
        schedule
            .iter()
            .map(|(at, event)| serde_json::to_value(wire_of(*at, event)).unwrap_or(Value::Null))
            .collect(),
        &mut totals,
    );
    let mut result = json!({
        "bindings_source":source,
        "grants_per_transaction":report.grants_per_transaction,
        "rewards_granted":report.rewards_granted,
        "duplicates_prevented":report.duplicates_prevented,
        "finishes":finishes,"violations":violations,"final_hash":report.final_hash,
        "launches":report.launches,"ticks":report.ticks,"restores":restores,
        "start_new":report.start_new,"continue_older":report.continue_older,
        "gap_floors":report.gap_floors,"dropped_presses":dropped,
        "schedule_events":schedule.len(),"schedule":rows,
    });
    if totals.as_object().is_some_and(|map| !map.is_empty()) {
        result["totals"] = totals;
    }
    result
}

pub(super) fn simulate(
    project_root: &Path,
    read_scene: &dyn Fn(&str) -> Result<Scene, CliError>,
    catalog: &Value,
    request: Request,
) -> Result<Value, CliError> {
    let declared: Vec<&str> = catalog["actions"]
        .as_object()
        .map(|actions| actions.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let mut explicit = Vec::new();
    for (index, row) in request.schedule.iter().flatten().enumerate() {
        let event = life_event(row)
            .map_err(|(field, message)| invalid(&format!("schedule[{index}].{field}"), message))?;
        if let LifeEvent::Press(action) = &event
            && !declared.contains(&action.as_str())
        {
            return Err(invalid(
                &format!("schedule[{index}].action"),
                format!("the installed application declares no action {action}"),
            ));
        }
        explicit.push((row.at, event));
    }

    // PS-5's admission: the shape, the 256 KiB bound, lab|panel, MockPolicy.
    let admitted = PlatformScenario {
        policy: request.policy,
        bindings: request.bindings.clone(),
        channel: request.channel.unwrap_or_else(|| "lab".into()),
    }
    .admit()?;
    let (bindings, source) = if request.bindings.is_some() {
        (admitted.bindings, "request")
    } else if let Some(loaded) = crate::export::platform::load(project_root)? {
        (loaded.bindings, "platform.toml")
    } else {
        (admitted.bindings, "default")
    };

    let mut dropped = 0;
    let schedule = if request.schedule.is_some() {
        explicit
    } else {
        DeviceLife::seeded_schedule(request.seed.unwrap_or(1), request.ticks)
            .into_iter()
            .filter(|(_, event)| match event {
                LifeEvent::Press(action) if !declared.contains(&action.as_str()) => {
                    dropped += 1;
                    false
                }
                _ => true,
            })
            .collect()
    };

    let scene = read_scene(&request.scene)?;
    let mut life = DeviceLife::new(vec![installed_builder], scene, admitted.policy)
        .map_err(|error| failed(error.to_string()))?
        .with_bindings(bindings, admitted.channel);
    let outcome = catch_unwind(AssertUnwindSafe(|| life.run(&schedule, request.ticks)));
    match outcome {
        Ok(Ok(life_report)) => Ok(report(&life_report, dropped, &schedule, source)),
        Ok(Err(error)) => Err(failed(error.to_string())),
        Err(panic) => Err(failed(
            panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
                .unwrap_or_else(|| "the device simulation panicked".into()),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_wire_round_trips_every_event() {
        let events = [
            LifeEvent::Press("watch_ad".into()),
            LifeEvent::Kill,
            LifeEvent::KillBeforeJournalPersist,
            LifeEvent::KillAfterPersistBeforeInject,
            LifeEvent::ProgressSave,
            LifeEvent::ProgressSaveKilledBeforeWrite,
            LifeEvent::ProgressSaveKilledBeforeCommit,
            LifeEvent::PairSaveKilledBeforeCommit,
            LifeEvent::RotatePairSave,
            LifeEvent::ExactSave,
            LifeEvent::RollbackCurrent,
            LifeEvent::RollbackPrevious,
            LifeEvent::Redeliver,
            LifeEvent::Away { ms: 5_000 },
            LifeEvent::ReorderCallbacks,
            LifeEvent::RetireSlot(3),
            LifeEvent::RetireSlotWhileDown(0),
            LifeEvent::Reinstall,
            LifeEvent::StartNew,
            LifeEvent::ContinueOlder,
        ];
        assert_eq!(events.len(), EVENT_NAMES.len());
        for (index, event) in events.iter().enumerate() {
            let wire = wire_of(index as u64, event);
            let json = serde_json::to_value(&wire).unwrap();
            let back: ScheduleEvent = serde_json::from_value(json).unwrap();
            assert_eq!(&life_event(&back).unwrap(), event);
            assert!(EVENT_NAMES.contains(&wire.event.as_str()));
        }
        let update = wire_of(0, &LifeEvent::AppUpdate { to_build: 1 });
        assert_eq!(life_event(&update).unwrap_err().0, "event");
        let bad_slot = ScheduleEvent {
            slot: Some(4),
            ..wire_of(0, &LifeEvent::RetireSlot(0))
        };
        assert_eq!(life_event(&bad_slot).unwrap_err().0, "slot");
    }
}
