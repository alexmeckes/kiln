//! Small physical producer-budget/freshness proof shared by XY/XYZ and Wasm.
#[allow(dead_code)]
#[path = "perception.rs"]
mod ordinary;

use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_features::{
    PERCEPTION, PERCEPTION_BUDGETED_SIGHT, PERCEPTION_TARGET, PerceptionState,
    emit_perception_sound, inspect_perception_budget, perception_sight_observation,
};
use engine_model::Scene;
use serde_json::{Value, json};

const SENSOR_COUNT: usize = 8;
const TARGET_COUNT: usize = 32;
const TICKS: u32 = 16;
const CASES: [&str; 8] = [
    "cursor",
    "moving_blocker",
    "moving_target",
    "hearing",
    "pause",
    "remove_sensor",
    "delete_target",
    "zero_delta",
];
fn sensor(index: usize) -> String {
    if index == 0 {
        ordinary::SENSOR.into()
    } else {
        format!("79210000-0000-4000-8000-{:012x}", index)
    }
}
fn target(index: usize) -> String {
    match index {
        0 => ordinary::TARGET.into(),
        1 => ordinary::OTHER.into(),
        _ => format!("79220000-0000-4000-8000-{:012x}", index),
    }
}
fn scene(xy: bool) -> Scene {
    let mut source = ordinary::physical_scene(xy);
    let sensor_template = source.entities[ordinary::SENSOR].clone();
    let target_template = source.entities[ordinary::TARGET].clone();
    source.entities.retain(|id, _| id == ordinary::WALL);
    for index in 0..SENSOR_COUNT {
        let mut entity = sensor_template.clone();
        entity.components.get_mut(engine_model::TRANSFORM).unwrap()["translation"] =
            json!([0., index as f32 * 0.025, 0.]);
        entity.components.get_mut(PERCEPTION).unwrap()["memory_ticks"] = json!(8);
        source.entities.insert(sensor(index), entity);
    }
    for index in 0..TARGET_COUNT {
        let mut entity = target_template.clone();
        entity.components.insert(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: [4. + index as f32 * 0.05, 0., 0.],
                ..Default::default()
            }),
        );
        // Disabled declarations still charge the conservative target-test quota.
        entity.components.get_mut(PERCEPTION_TARGET).unwrap()["enabled"] = json!(index == 0);
        source.entities.insert(target(index), entity);
    }
    source
}
fn observe(run: &Engine) -> Result<Value, String> {
    let mut freshness = Vec::new();
    for owner in run.world().query::<PerceptionState>() {
        let dated = perception_sight_observation(run.world(), &owner, 216000)?;
        let current = perception_sight_observation(run.world(), &owner, 0)?;
        if dated
            .as_ref()
            .is_some_and(|sample| current.is_some() != sample.current_frame_sampled)
        {
            return Err("Freshness age-zero query disagrees with sampled producer boundary".into());
        }
        freshness.push(json!({"owner":owner,"current":current,"dated":dated}));
    }
    Ok(
        json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,"budget":inspect_perception_budget(run.world()).ok_or("Missing perception budget observation")?,"freshness":freshness}),
    )
}
fn states(run: &Engine) -> Result<Vec<Value>, String> {
    run.world()
        .query::<PerceptionState>()
        .iter()
        .map(|owner| {
            serde_json::to_value(run.world().get::<PerceptionState>(owner).unwrap())
                .map_err(|error| error.to_string())
        })
        .collect()
}

pub fn run(builder: fn() -> Result<EngineBuilder, String>, xy: bool) -> Result<Value, String> {
    let mut trials = Vec::new();
    let mut metrics = Vec::new();
    for kind in CASES {
        let source = scene(xy);
        let mut run = builder()?.build(source.clone(), 23)?;
        run.step(InputState::default())?;
        let started = observe(&run)?;
        let stats = inspect_perception_budget(run.world()).unwrap();
        if stats.last_sensors_sampled != 4
            || stats.last_reserved_units != 128
            || started["freshness"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|sample| !sample["dated"].is_null())
                .count()
                != 4
        {
            return Err("Fixture did not retain a partially sampled round-robin sweep".into());
        }
        match kind {
            "moving_blocker" => {
                run = run.edited_candidate(|world| {
                    world
                        .get_mut::<Transform>(ordinary::WALL)
                        .unwrap()
                        .translation[1] = 10.;
                    Ok(())
                })?;
            }
            "moving_target" => {
                run = run.edited_candidate(|world| {
                    world
                        .get_mut::<Transform>(ordinary::TARGET)
                        .unwrap()
                        .translation[0] = -4.;
                    Ok(())
                })?;
            }
            "hearing" => {
                run = run.edited_candidate(|world| {
                    emit_perception_sound(world, ordinary::OTHER, [0.; 3], 10., 1., 1).map(|_| ())
                })?;
            }
            "pause" => {
                run.set_player_paused(true)?;
                let ledger = run.world().resource_json(PERCEPTION_BUDGETED_SIGHT)?;
                let memory = states(&run)?;
                for _ in 0..3 {
                    run.step(InputState::default())?;
                }
                if ledger != run.world().resource_json(PERCEPTION_BUDGETED_SIGHT)?
                    || memory != states(&run)?
                {
                    return Err("Pause advanced perception sweep, freshness or memory".into());
                }
            }
            "remove_sensor" => {
                run = run.edited_candidate(|world| world.despawn(ordinary::SENSOR).map(|_| ()))?;
            }
            "delete_target" => {
                run = run.edited_candidate(|world| world.despawn(ordinary::TARGET).map(|_| ()))?;
            }
            "zero_delta" => {
                let memory = states(&run)?;
                let ledger = run.world().resource_json(PERCEPTION_BUDGETED_SIGHT)?;
                run = run.edited_candidate(|world| {
                    world
                        .get_mut::<Transform>(ordinary::WALL)
                        .unwrap()
                        .translation[1] = 10.;
                    Ok(())
                })?;
                if memory != states(&run)?
                    || ledger != run.world().resource_json(PERCEPTION_BUDGETED_SIGHT)?
                {
                    return Err(
                        "Zero-time geometry edit resampled sight or changed freshness".into(),
                    );
                }
            }
            _ => {}
        }
        let midpoint = observe(&run)?;
        let reconciled = run.edited_candidate(|_| Ok(()))?;
        if reconciled.checkpoint()? != run.checkpoint()? {
            return Err("No-op budget reconciliation changed complete checkpoint".into());
        }
        let mut restored = builder()?.restore_checkpoint(source, run.checkpoint()?)?;
        if observe(&restored)? != midpoint {
            return Err("Budgeted perception midpoint/freshness changed on restore".into());
        }
        if kind == "pause" {
            run.set_player_paused(false)?;
            restored.set_player_paused(false)?;
        }
        let mut samples = Vec::new();
        let mut heard_without_sight = false;
        let mut peak_reserved = 0;
        for _ in 0..TICKS {
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            let sample = observe(&run)?;
            if sample != observe(&restored)? {
                return Err(format!(
                    "Budgeted perception {kind} complete restored continuation differs"
                ));
            }
            let stats = inspect_perception_budget(run.world()).unwrap();
            peak_reserved = peak_reserved.max(stats.last_reserved_units);
            if stats.last_reserved_units > 128 || stats.last_sensors_sampled != 4 {
                return Err("Perception sweep exceeded reserved quota or stalled fairness".into());
            }
            for owner in run.world().query::<PerceptionState>() {
                let state = run.world().get::<PerceptionState>(&owner).unwrap();
                if state
                    .frame
                    .as_ref()
                    .is_some_and(|frame| frame.sight.is_empty())
                    && state
                        .memories
                        .iter()
                        .any(|memory| memory.target == ordinary::OTHER && memory.heard)
                {
                    heard_without_sight = true;
                }
            }
            samples.push(sample);
        }
        if kind == "hearing" && !heard_without_sight {
            return Err("Unsampled sensors failed to hear a next-boundary sound".into());
        }
        let expected_visible = ["moving_blocker", "zero_delta"].contains(&kind);
        let mut maximum_age = 0;
        for owner in run.world().query::<PerceptionState>() {
            let sight = perception_sight_observation(run.world(), &owner, 1)?
                .ok_or("Fair sweep left a live sensor stale beyond one boundary")?;
            maximum_age = maximum_age.max(sight.age_ticks);
            if sight.any_visible != expected_visible {
                return Err(format!("Budgeted {kind} dated physical visibility differs"));
            }
            if !sight.frame.sounds.is_empty() {
                return Err("Dated sight frame incorrectly retained hearing events".into());
            }
            if kind == "delete_target" && !sight.frame.sight.is_empty() {
                return Err("Deleted target remained a live sight candidate".into());
            }
        }
        metrics.push(json!({"kind":kind,"peak_reserved_units":peak_reserved,"maximum_final_sight_age":maximum_age,"heard_without_sight":heard_without_sight,"restored_ticks":TICKS,"complete_restored_continuation":true}));
        trials.push(json!({"kind":kind,"started":started,"midpoint":midpoint,"samples":samples,"restored_ticks":TICKS}));
    }
    Ok(
        json!({"dimension":if xy{"xy"}else{"xyz"},"sensors":SENSOR_COUNT,"targets":TARGET_COUNT,"sight_budget":128,"assertions":["atomic_sensor_sweep","disabled_declarations_spend_quota","saved_partial_cursor","dated_epoch_zero_sight","freshness_age_zero_vs_held_frame","real_physical_occlusion","moving_blocker_and_target","hearing_on_unsampled_sensor","pause_freezes_sweep_and_freshness","remove_sensor","delete_target_provenance","zero_delta_no_sample","every_tick_complete_restored_continuation"],"metrics":metrics,"trials":trials}),
    )
}
