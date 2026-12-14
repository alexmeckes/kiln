//! `inspect`: the platform tables of a world restored from a checkpoint, an `engine-save`
//! snapshot, a durable progress save or a mobile report's launch state.
use super::{MAX_ROWS, invalid};
use crate::{CliError, project::Project, store::SceneStore};
use engine_core::{Checkpoint, Engine};
use engine_model::Scene;
use engine_platform::state::PlatformState;
use engine_platform_host::durable_view_of_progress;
use engine_runtime::{SaveGame, Simulation, progress::ProgressSave};
use serde_json::{Value, json};

pub(super) struct Source {
    pub checkpoint: Option<Value>,
    pub snapshot: Option<Value>,
    pub progress_save: Option<Value>,
    pub mobile_report: Option<Value>,
}

/// The scene model of `path`, read under the observation guard and released before any
/// game callback runs.
pub(super) fn read_scene(project: &Project, path: &str) -> Result<Scene, CliError> {
    let file = project
        .scene_path(path)
        .map_err(|error| invalid("scene", format!("{}: {}", error.code, error.message)))?;
    let _guard = project.observation_guard()?;
    Ok(SceneStore::open_for_observation(&file)?
        .read_scene_model()?
        .model)
}

fn checkpoint_of(value: Value, field: &str) -> Result<Checkpoint, CliError> {
    serde_json::from_value(value).map_err(|error| invalid(field, error.to_string()))
}

fn restore(scene: Scene, checkpoint: Checkpoint, field: &str) -> Result<Simulation, CliError> {
    Simulation::from_checkpoint(scene, checkpoint).map_err(|error| invalid(field, error))
}

/// `saved_candidate`'s admission rules, applied in owned code.
fn snapshot_checkpoint(value: Value) -> Result<Checkpoint, CliError> {
    let save: SaveGame =
        serde_json::from_value(value).map_err(|error| invalid("snapshot", error.to_string()))?;
    let mismatch = || invalid("snapshot", "Savegame format, bounds or checksum mismatch");
    if save.format != "engine-save"
        || save.version != 1
        || save.label.len() > 128
        || save.label.chars().any(char::is_control)
    {
        return Err(mismatch());
    }
    let digest =
        engine_core::canonical_hash(&(&save.format, save.version, &save.label, &save.checkpoint))
            .map_err(crate::runtime_error)?;
    if digest != save.checksum {
        return Err(mismatch());
    }
    Ok(save.checkpoint)
}

/// A progress save given as an object or as its JSON text.
pub(super) fn progress_save_of(value: &Value, field: &str) -> Result<ProgressSave, CliError> {
    let text = match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).map_err(crate::serialization_error)?,
    };
    ProgressSave::from_json(&text)
        .map_err(|error| invalid(field, format!("{}: {}", error.code, error.message)))
}

fn restore_progress(scene: Scene, save: &ProgressSave) -> Result<Engine, CliError> {
    let factory = engine_runtime::installed_application()
        .ok_or_else(|| invalid("progress_save", "No application is installed"))?;
    let builder = factory().map_err(|error| invalid("progress_save", error))?;
    let prepared = builder.prepare_progress(save).map_err(|error| {
        invalid(
            "progress_save",
            format!("{}: {}", error.code, error.message),
        )
    })?;
    builder
        .build_with_resources(scene, u64::from(save.seed), prepared.resource_seeds)
        .map_err(|error| invalid("progress_save", error))
}

pub(super) fn inspect(project: &Project, scene: &str, source: Source) -> Result<Value, CliError> {
    let given = [
        ("checkpoint", &source.checkpoint),
        ("snapshot", &source.snapshot),
        ("progress_save", &source.progress_save),
        ("mobile_report", &source.mobile_report),
    ]
    .iter()
    .filter(|(_, value)| value.is_some())
    .count();
    if given != 1 {
        return Err(invalid(
            "/",
            "Give exactly one of checkpoint, snapshot, progress_save or mobile_report",
        ));
    }
    let scene = read_scene(project, scene)?;
    let mut extra = json!({});
    let mut result = if let Some(value) = source.checkpoint {
        view(restore(scene, checkpoint_of(value, "checkpoint")?, "checkpoint")?.engine())?
    } else if let Some(value) = source.snapshot {
        view(restore(scene, snapshot_checkpoint(value)?, "snapshot")?.engine())?
    } else if let Some(value) = source.progress_save {
        let save = progress_save_of(&value, "progress_save")?;
        extra["durable_view"] = serde_json::to_value(durable_view_of_progress(&save))
            .map_err(crate::serialization_error)?;
        view(&restore_progress(scene, &save)?)?
    } else {
        let mut report = source.mobile_report.expect("one source is set");
        let Some(initial) = report
            .as_object_mut()
            .and_then(|map| map.remove("initial_checkpoint"))
        else {
            return Err(invalid(
                "mobile_report",
                "The report has no initial_checkpoint; pass the checkpoint you want as checkpoint",
            ));
        };
        extra["world_at"] = json!("launch");
        extra["host"] = json!({
            "checkpoint_hash":report.get("checkpoint_hash"),
            "trace_truncated":report.get("trace_truncated"),
            "platform":report.get("platform"),
        });
        view(
            restore(
                scene,
                checkpoint_of(initial, "mobile_report.initial_checkpoint")?,
                "mobile_report",
            )?
            .engine(),
        )?
    };
    for (key, value) in extra.as_object().into_iter().flatten() {
        result[key] = value.clone();
    }
    Ok(result)
}

fn newest_values<'a, T: serde::Serialize + 'a>(
    name: &str,
    items: impl ExactSizeIterator<Item = &'a T>,
    totals: &mut Value,
) -> Result<Value, CliError> {
    let total = items.len();
    let skip = total.saturating_sub(MAX_ROWS);
    if skip > 0 {
        totals[name] = json!({"total": total, "truncated": true});
    }
    let rows = items
        .skip(skip)
        .map(to_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Array(rows))
}

/// The platform tables of one engine (PS-5's `world_tables`, whole): requests, ledger,
/// entitlements, inbox, desired config, clock, consent and the effect tail, each list cut to
/// its newest 256 rows.
fn view(engine: &Engine) -> Result<Value, CliError> {
    let Some(state) = engine.world().resource::<PlatformState>() else {
        return Err(CliError::new(
            "platform_unregistered",
            "The restored world holds no engine.platform@1 state",
            json!({}),
        ));
    };
    let mut totals = json!({});
    let requests = newest_values("requests", state.requests.records.values(), &mut totals)?;
    let effects = newest_values("effects", state.effects.entries.iter(), &mut totals)?;
    let inbox = newest_values("inbox", state.inbox.items.iter(), &mut totals)?;
    let mut result = json!({
        "boundary":state.boundary,"ready":state.ready,"tick":engine.world().tick(),
        "requests":{"serial":state.requests.serial,"records":requests},
        "ledger":{"admission_serial":state.ledger.admission_serial,
            "marks":to_value(&state.ledger.hwm)?,
            "transactions":to_value(&state.ledger.transactions)?,
            "finish_queue":state.ledger.finish_queue},
        "entitlements":to_value(&state.entitlements.items)?,
        "inbox":{"serial":state.inbox.serial,"items":inbox},
        "desired":to_value(&state.desired)?,
        "clock":to_value(&state.facts.clock)?,
        "consent":to_value(&state.facts.consent)?,
        "effects":{"serial":state.effects.serial,"tail":effects},
    });
    if totals.as_object().is_some_and(|map| !map.is_empty()) {
        result["totals"] = totals;
    }
    Ok(result)
}

fn to_value(value: &impl serde::Serialize) -> Result<Value, CliError> {
    serde_json::to_value(value).map_err(crate::serialization_error)
}
