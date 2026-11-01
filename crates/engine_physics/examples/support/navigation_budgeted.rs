//! Shared native/Wasm proof and workload; no game, assets or device access.
#[path = "navigation_demo.rs"]
#[allow(dead_code)]
mod base;
#[path = "../../../engine_features/examples/support/navigation_job_fixture.rs"]
#[allow(dead_code)]
mod grid;
use engine_core::{
    Engine, EngineBuilder, InputState, Transform,
    jobs::{JobLimits, RUNTIME_JOBS, RuntimeJobsPlugin},
};
use engine_features::{FeaturesPlugin, NAVIGATION_MESH, NavigationMesh, PreparedNavigation};
use engine_model::Scene;
use engine_physics::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const MESH: &str = base::MESH;
pub fn actor(i: usize) -> String {
    format!("ee000000-0000-4000-8000-{i:012x}")
}
pub fn scene(size: usize, count: usize) -> Scene {
    let mut scene = base::scene(false, false, [size as f32 - 0.25, 0., size as f32 - 0.25]);
    scene.entities.remove(base::WALL);
    scene.entities.remove(base::BARRIER);
    let source = scene.entities.remove(base::ACTOR).unwrap();
    scene
        .entities
        .get_mut(MESH)
        .unwrap()
        .components
        .insert(NAVIGATION_MESH.into(), json!(grid::grid(size, size)));
    scene
        .entities
        .get_mut(base::FLOOR)
        .unwrap()
        .components
        .insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [size as f32 / 2., -0.5, size as f32 / 2.],
                scale: [size as f32 + 2., 1., size as f32 + 2.],
                ..Default::default()
            }),
        );
    for i in 0..count {
        let mut entity = source.clone();
        entity.components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [0.5 + (i % 4) as f32 * 1.5, 1., 0.5 + (i / 4) as f32 * 1.5],
                scale: [0.8, 1.8, 0.8],
                ..Default::default()
            }),
        );
        let mut agent: NavigationAgent =
            serde_json::from_value(entity.components[NAV_AGENT].clone()).unwrap();
        agent.destination = None;
        entity.components.insert(NAV_AGENT.into(), json!(agent));
        scene.entities.insert(actor(i), entity);
    }
    scene
}
pub fn builder(budgeted: bool, quota: u32, capacity: usize) -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(engine_core::activation::ActivationPlugin)?;
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(PhysicsPlugin)?;
    b.enable_player_controls("pause")?;
    if budgeted {
        b.add_plugin(RuntimeJobsPlugin {
            limits: JobLimits {
                max_jobs: capacity,
                work_units_per_tick: quota,
                max_job_bytes: 512 * 1024,
                max_total_bytes: 4 * 1024 * 1024,
            },
        })?;
    }
    b.add_plugin(PhysicsNavigationPlugin)?;
    if budgeted {
        b.add_plugin(PhysicsNavigationBudgetedPlugin)?;
    }
    Ok(b)
}
pub fn start(
    budgeted: bool,
    size: usize,
    count: usize,
    quota: u32,
    capacity: usize,
) -> Result<Engine, String> {
    let mut e = builder(budgeted, quota, capacity)?.build(scene(size, count), 71)?;
    e.advance(10, InputState::default())?;
    e.edited_candidate(|w| {
        for i in 0..count {
            move_navigation_to(
                w,
                &actor(i),
                [
                    size as f32 - 0.5,
                    0.,
                    size as f32 - 0.5 - (i % 4) as f32 * 0.5,
                ],
            )?;
        }
        Ok(())
    })
}
pub fn observe(e: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}))
}
pub fn check(e: &Engine) -> Result<(), String> {
    let work = navigation_planning_work(e.world()).unwrap();
    if work.admissions > MAX_NAVIGATION_ADMISSIONS_PER_TICK
        || work.completions > MAX_NAVIGATION_COMPLETIONS_PER_TICK
    {
        return Err("Planner exceeded shared boundary quotas".into());
    }
    let mesh = PreparedNavigation::from_mesh(e.world().get::<NavigationMesh>(MESH).unwrap())
        .map_err(|e| e.to_string())?;
    for id in e.world().query::<NavigationAgent>() {
        let state = e.world().get::<NavigationAgentState>(&id).unwrap();
        if state.status == NavigationStatus::Pending
            && (!inspect_navigation_request(e.world(), &id)?.pending
                || state.route.is_some()
                || state
                    .sample
                    .as_ref()
                    .is_none_or(|s| s.requested != [0.; 3] || s.target.is_some()))
        {
            return Err("Pending navigation retained movement or route".into());
        }
        if let Some(route) = &state.route
            && mesh.route(&route.request).map_err(|e| e.to_string())? != *route
        {
            return Err("Published route differs from canonical search".into());
        }
    }
    Ok(())
}
fn edit(e: Engine, boundary: usize, kind: &str) -> Result<Engine, String> {
    if kind == "inactive" && [3, 8].contains(&boundary) {
        return e.edited_candidate(|w| w.set_entity_active(&actor(0), boundary == 8));
    }
    if boundary == 2 && kind == "geometry" {
        return e.edited_candidate(|w| {
            let mesh = w.get_mut::<NavigationMesh>(MESH).unwrap();
            let first = mesh.portals.keys().next().unwrap().clone();
            mesh.portals.remove(&first);
            Ok(())
        });
    }
    if boundary == 3 {
        match kind {
            "retarget" => {
                return e.edited_candidate(|w| {
                    move_navigation_to(w, &actor(0), [0.5, 0., 7.5]).map(|_| ())
                });
            }
            "cancel" => return e.edited_candidate(|w| cancel_navigation(w, &actor(0)).map(|_| ())),
            "destroy" => return e.edited_candidate(|w| w.despawn(&actor(0)).map(|_| ())),
            "reuse" => {
                return e.edited_candidate(|w| {
                    let mut reset = scene(8, 1).entities.remove(&actor(0)).unwrap();
                    reset.components.get_mut(NAV_AGENT).unwrap()["destination"] =
                        json!([7.5, 0., 7.5]);
                    w.despawn(&actor(0))?;
                    w.spawn_batch(BTreeMap::from([(actor(0), reset)]))?;
                    Ok(())
                });
            }
            _ => {}
        }
    }
    Ok(e)
}
pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    for kind in [
        "burst", "geometry", "retarget", "cancel", "destroy", "reuse", "pause", "inactive",
    ] {
        let mut e = start(true, 8, 3, 1, 2)?;
        let mut tape = Vec::new();
        let mut saved = Vec::new();
        let mut max_admissions = 0;
        let mut max_completions = 0;
        let mut inactive_job = None;
        for boundary in 0..45 {
            e = edit(e, boundary, kind)?;
            if kind == "inactive" && boundary == 3 {
                let jobs = e.world().resource_json(RUNTIME_JOBS)?;
                inactive_job = jobs["entries"]
                    .as_object()
                    .unwrap()
                    .values()
                    .find(|record| record["owner"]["entity_id"] == actor(0))
                    .cloned();
                if inactive_job.is_none() {
                    return Err("Inactive trial did not suspend a pending job".into());
                }
            }
            if boundary == 3 && kind == "pause" {
                e.set_player_paused(true)?;
                let jobs = e.world().resource_json(RUNTIME_JOBS)?;
                let tick = e.tick();
                e.advance(3, InputState::default())?;
                if e.tick() != tick || e.world().resource_json(RUNTIME_JOBS)? != jobs {
                    return Err("Pause advanced planning".into());
                }
                let cp = serde_json::from_str(&serde_json::to_string(&e.checkpoint()?).unwrap())
                    .unwrap();
                e = e.restored_candidate(cp)?;
                e.set_player_paused(false)?;
            }
            e.step(InputState::default())?;
            check(&e)?;
            if kind == "inactive" && (3..8).contains(&boundary) {
                let jobs = e.world().resource_json(RUNTIME_JOBS)?;
                let current = jobs["entries"]
                    .as_object()
                    .unwrap()
                    .values()
                    .find(|record| record["owner"]["entity_id"] == actor(0));
                if current != inactive_job.as_ref() {
                    return Err("Inactive owner advanced its captured job".into());
                }
            }
            let work = navigation_planning_work(e.world()).unwrap();
            max_admissions = max_admissions.max(work.admissions);
            max_completions = max_completions.max(work.completions);
            if [0, 2, 5, 8, 20].contains(&boundary) {
                let cp = serde_json::from_str(&serde_json::to_string(&e.checkpoint()?).unwrap())
                    .unwrap();
                let restored = e.restored_candidate(cp)?;
                if observe(&e)? != observe(&restored)? {
                    return Err("Restore changed pending navigation state".into());
                }
                saved.push((boundary, restored));
            }
            tape.push(observe(&e)?);
        }
        for (boundary, mut restored) in saved {
            for (next, expected) in tape.iter().enumerate().skip(boundary + 1) {
                restored = edit(restored, next, kind)?;
                if next == 3 && kind == "pause" {
                    restored.set_player_paused(true)?;
                    restored.advance(3, InputState::default())?;
                    restored.set_player_paused(false)?;
                }
                restored.step(InputState::default())?;
                if observe(&restored)? != *expected {
                    return Err(format!(
                        "{kind}: saved continuation differs at boundary {next}"
                    ));
                }
            }
        }
        if kind == "burst"
            && e.world().query::<NavigationAgentState>().iter().any(|id| {
                e.world()
                    .get::<NavigationAgentState>(id)
                    .unwrap()
                    .route
                    .is_none()
            })
        {
            return Err("Burst starved a follower".into());
        }
        trials.push(json!({"kind":kind,"tape":tape,"max_admissions":max_admissions,"max_completions":max_completions}));
    }
    Ok(json!({"passed":true,"trials":trials}))
}
