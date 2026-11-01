//! Shared native/Wasm proof and workload; no game, assets or device access.
#[path = "navigation_demo.rs"]
#[allow(dead_code)]
mod base;
#[path = "../../../engine_features/examples/support/navigation_job_fixture.rs"]
#[allow(dead_code)]
pub mod grid;
use engine_core::{
    Engine, EngineBuilder, InputState, Transform,
    jobs::{JobLimits, RUNTIME_JOBS, RuntimeJobsPlugin},
};
use engine_features::{FeaturesPlugin, NAVIGATION_MESH, NavigationMesh};
use engine_model::Scene;
use engine_physics::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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
pub fn builder(shared: bool, quota: u32, capacity: usize) -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(engine_core::activation::ActivationPlugin)?;
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(PhysicsPlugin)?;
    b.enable_player_controls("pause")?;
    if shared {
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
    if shared {
        b.add_plugin(PhysicsNavigationSharedPlugin)?;
    }
    Ok(b)
}
pub fn start(
    shared: bool,
    size: usize,
    count: usize,
    quota: u32,
    capacity: usize,
) -> Result<Engine, String> {
    let mut e = builder(shared, quota, capacity)?.build(scene(size, count), 71)?;
    e.advance(10, InputState::default())?;
    e.edited_candidate(|w| {
        for i in 0..count {
            move_navigation_to(w, &actor(i), [size as f32 - 0.5, 0., size as f32 - 0.5])?;
        }
        Ok(())
    })
}
pub fn observe(e: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}))
}
pub fn check(e: &Engine) -> Result<(), String> {
    let observed = inspect_navigation_shared(e.world()).unwrap();
    let work = &observed.work;
    if work.admissions > MAX_NAVIGATION_ADMISSIONS_PER_TICK
        || work.completions > 1
        || work.extractions > MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK
        || observed.running_fields + observed.completed_fields > MAX_NAVIGATION_SHARED_FIELDS
    {
        return Err("Planner exceeded shared boundary quotas".into());
    }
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
    }
    Ok(())
}
fn edit(e: Engine, boundary: usize, kind: &str) -> Result<Engine, String> {
    if kind == "inactive_follower" && [3, 8].contains(&boundary) {
        return e.edited_candidate(|w| w.set_entity_active(&actor(0), boundary == 8));
    }
    if kind == "inactive" && [3, 8].contains(&boundary) {
        return e.edited_candidate(|w| w.set_entity_active(MESH, boundary == 8));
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
            "cancel_all" => {
                return e.edited_candidate(|w| {
                    for id in w.query::<NavigationAgent>() {
                        cancel_navigation(w, &id)?;
                    }
                    Ok(())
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
pub const CASES: &[&str] = &[
    "burst",
    "geometry",
    "retarget",
    "cancel",
    "cancel_all",
    "destroy",
    "reuse",
    "pause",
    "inactive",
    "inactive_follower",
    "unrelated",
];
#[allow(dead_code)]
pub fn run() -> Result<Value, String> {
    run_cases(CASES)
}
#[allow(dead_code)]
pub fn run_case(kind: &str) -> Result<Value, String> {
    if !CASES.contains(&kind) {
        return Err(format!("Unknown shared navigation case: {kind}"));
    }
    run_cases(&[kind])
}
fn run_cases(cases: &[&str]) -> Result<Value, String> {
    let mut trials = Vec::new();
    for &kind in cases {
        let mut e = if kind == "unrelated" {
            start(true, 8, 12, 8, 8)?.edited_candidate(|world| {
                for i in 0..12 {
                    move_navigation_to(
                        world,
                        &actor(i),
                        [7.5 - (i % 4) as f32 * 0.5, 0., 7.5 - (i / 4) as f32 * 0.5],
                    )?;
                }
                Ok(())
            })?
        } else {
            start(true, 8, 5, 1, 2)?
        };
        let mut served = BTreeSet::new();
        let mut tape = Vec::new();
        let mut saved = Vec::new();
        let mut max_admissions = 0;
        let mut max_completions = 0;
        let mut max_extractions = 0;
        let mut inactive_job = None;
        for boundary in 0..45 {
            e = edit(e, boundary, kind)?;
            if kind == "inactive" && boundary == 3 {
                let jobs = e.world().resource_json(RUNTIME_JOBS)?;
                inactive_job = jobs["entries"]
                    .as_object()
                    .unwrap()
                    .values()
                    .find(|record| record["owner"]["entity_id"] == MESH)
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
            for id in e.world().query::<NavigationAgentState>() {
                if e.world()
                    .get::<NavigationAgentState>(&id)
                    .unwrap()
                    .route
                    .is_some()
                {
                    served.insert(id);
                }
            }
            if kind == "inactive" && (3..8).contains(&boundary) {
                let jobs = e.world().resource_json(RUNTIME_JOBS)?;
                let current = jobs["entries"]
                    .as_object()
                    .unwrap()
                    .values()
                    .find(|record| record["owner"]["entity_id"] == MESH);
                if current != inactive_job.as_ref() {
                    return Err("Inactive owner advanced its captured job".into());
                }
            }
            let work = inspect_navigation_shared(e.world()).unwrap().work;
            max_admissions = max_admissions.max(work.admissions);
            max_completions = max_completions.max(work.completions);
            max_extractions = max_extractions.max(work.extractions);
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
        let observed = inspect_navigation_shared(e.world()).unwrap();
        if kind == "unrelated" && served.len() != 12 {
            return Err("Field pressure starved an unrelated destination".into());
        }
        if matches!(
            kind,
            "burst"
                | "cancel"
                | "cancel_all"
                | "destroy"
                | "pause"
                | "inactive"
                | "inactive_follower"
        ) && observed.field_submissions != 1
        {
            return Err(format!(
                "{kind}: compatible subscribers duplicated their field"
            ));
        }
        if kind == "cancel_all"
            && (observed.running_fields != 0
                || observed.completed_fields != 0
                || observed.subscribers != 0)
        {
            return Err("Cancelling every subscriber retained field work".into());
        }
        trials.push(json!({"kind":kind,"tape":tape,"max_admissions":max_admissions,"max_completions":max_completions,"max_extractions":max_extractions,"final_observation":observed}));
    }
    Ok(json!({"passed":true,"trials":trials}))
}
