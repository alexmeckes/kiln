//! No game or devices: capsule crowds with frozen steering and physical walls.
#![allow(dead_code)]
#[path = "navigation_demo.rs"]
mod base;
use engine_core::{Engine, InputState, Transform};
use engine_features::{
    NAVIGATION_MESH, NavigationClearance, NavigationMesh, NavigationPortal, NavigationRegion,
};
use engine_model::Scene;
use engine_physics::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub fn actor(i: usize) -> String {
    format!("ed000000-0000-4000-8000-{i:012x}")
}
fn region(i: usize) -> String {
    format!("ed000000-0000-4000-9000-{i:012x}")
}
fn rectangle(x0: f32, x1: f32, z0: f32, z1: f32) -> NavigationRegion {
    NavigationRegion {
        vertices: vec![[x0, 0., z0], [x0, 0., z1], [x1, 0., z1], [x1, 0., z0]],
        clearance: NavigationClearance {
            radius: 0.5,
            height: 2.,
        },
    }
}
pub fn scene(kind: &str, count: usize) -> Result<Scene, String> {
    if !["head_on", "crossing", "doorway"].contains(&kind) || ![32, 64, 128].contains(&count) {
        return Err("Expected head_on/crossing/doorway and 32/64/128 actors".into());
    }
    let mut scene = base::scene(false, false, [0.; 3]);
    let template = scene.entities.remove(base::ACTOR).unwrap();
    let wall = scene.entities.remove(base::WALL).unwrap();
    scene.entities.remove(base::BARRIER);
    scene
        .entities
        .get_mut(base::FLOOR)
        .unwrap()
        .components
        .insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [0., -0.5, 0.],
                scale: [80., 1., 80.],
                ..Default::default()
            }),
        );
    let mut mesh = NavigationMesh {
        regions: BTreeMap::from([(region(0), rectangle(-35., 35., -35., 35.))]),
        portals: BTreeMap::new(),
        links: BTreeMap::new(),
    };
    if kind == "doorway" {
        // Physical opening is 2 m wide. Authored corridors are capsule-center safe.
        mesh.regions = BTreeMap::from([
            (region(0), rectangle(-35., -1., -35., 35.)),
            (region(1), rectangle(-1., 1., -0.55, 0.55)),
            (region(2), rectangle(1., 35., -35., 35.)),
        ]);
        for (i, x) in [-1., 1.].into_iter().enumerate() {
            mesh.portals.insert(
                region(10 + i),
                NavigationPortal {
                    from: region(i),
                    to: region(i + 1),
                    endpoints: [[x, 0., -0.55], [x, 0., 0.55]],
                    bidirectional: true,
                },
            );
        }
        for (i, z) in [-18., 18.].into_iter().enumerate() {
            let mut entity = wall.clone();
            entity.components.insert(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [0., 1., z],
                    scale: [1., 2., 34.],
                    ..Default::default()
                }),
            );
            scene.entities.insert(region(20 + i), entity);
        }
    }
    scene
        .entities
        .get_mut(base::MESH)
        .unwrap()
        .components
        .insert(NAVIGATION_MESH.into(), json!(mesh));
    let groups = if kind == "crossing" { 4 } else { 2 };
    for i in 0..count {
        let group = i % groups;
        let lane = (i / groups) % 8;
        let row = (i / groups) / 8;
        let x = if kind == "crossing" { -6. } else { -4. } - row as f32 * 1.25;
        let z = (lane as f32 - 3.5) * 1.25;
        let (start, goal) = match group {
            0 => ([x, 1., z], [-x, 0., z]),
            1 => ([-x, 1., z], [x, 0., z]),
            2 => ([z, 1., x], [z, 0., -x]),
            _ => ([z, 1., -x], [z, 0., x]),
        };
        let mut entity = template.clone();
        entity.components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: start,
                scale: [0.8, 1.8, 0.8],
                ..Default::default()
            }),
        );
        entity.components.insert(
            NAV_AGENT.into(),
            json!(NavigationAgent {
                mesh: base::MESH.into(),
                destination: Some(goal),
                speed: 2.,
                avoidance: Some(NavigationAvoidance {
                    neighbor_distance: 3.,
                    horizon_seconds: 1.,
                    margin: 0.1
                }),
                ..Default::default()
            }),
        );
        scene.entities.insert(actor(i), entity);
    }
    // Keep congestion distinct from initial penetration, especially at the four
    // corners where orthogonal packs approach one another.
    for i in 0..count {
        let a: Transform = serde_json::from_value(
            scene.entities[&actor(i)].components["engine.transform3d@1"].clone(),
        )
        .unwrap();
        for j in i + 1..count {
            let b: Transform = serde_json::from_value(
                scene.entities[&actor(j)].components["engine.transform3d@1"].clone(),
            )
            .unwrap();
            let separation = glam::Vec2::new(
                a.translation[0] - b.translation[0],
                a.translation[2] - b.translation[2],
            )
            .length();
            if separation < 0.9 {
                return Err(format!("Initial capsules overlap: {i}/{j}"));
            }
        }
    }
    Ok(scene)
}
fn start(kind: &str, count: usize) -> Result<Engine, String> {
    base::builder()?.build(scene(kind, count)?, 1)
}
fn edit(engine: Engine, tick: usize) -> Result<Engine, String> {
    match tick {
        40 => engine.edited_candidate(|w| cancel_navigation(w, &actor(0)).map(|_| ())),
        45 => engine.edited_candidate(|w| w.despawn(&actor(1)).map(|_| ())),
        _ => Ok(engine),
    }
}
fn state_hash(engine: &Engine) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&engine.checkpoint()?).map_err(|e| e.to_string())?)
    ))
}
pub fn conformance(kind: &str) -> Result<Value, String> {
    let mut engine = start(kind, 32)?;
    let mut restored = start(kind, 32)?;
    let mut tape = Vec::new();
    for tick in 0..120 {
        engine = edit(engine, tick)?;
        restored = edit(restored, tick)?;
        engine.step(InputState::default())?;
        restored.step(InputState::default())?;
        let checkpoint = engine.checkpoint()?;
        if checkpoint != restored.checkpoint()? {
            return Err(format!("Continuation diverged at {tick}"));
        }
        if [0, 35, 40, 45, 75].contains(&tick) {
            // Cross the same JSON boundary as a portable save, then continue cold.
            restored = start(kind, 32)?;
            restored
                .restore(serde_json::from_value(json!(checkpoint)).map_err(|e| e.to_string())?)?;
        }
        if tick >= 40
            && engine
                .world()
                .get::<NavigationAgentState>(&actor(0))
                .unwrap()
                .status
                != NavigationStatus::Idle
        {
            return Err("Cancelled agent resumed".into());
        }
        if tick >= 45 && engine.world().get::<Transform>(&actor(1)).is_some() {
            return Err("Destroyed actor returned".into());
        }
        if tick >= 46 {
            for id in engine.world().query::<NavigationAgentState>() {
                if engine
                    .world()
                    .get::<NavigationAgentState>(&id)
                    .unwrap()
                    .sample
                    .as_ref()
                    .and_then(|s| s.steering.as_ref())
                    .is_some_and(|s| s.neighbors.iter().any(|n| n.entity == actor(1)))
                {
                    return Err("Destroyed neighbor retained after resampling".into());
                }
            }
        }
        // Complete hashes compare every boundary; selected full states diagnose failures.
        tape.push(json!({"tick":tick,"sha256":state_hash(&engine)?,"state":if [0,35,40,45,46,75,119].contains(&tick){Some(json!({"checkpoint":checkpoint,"snapshot":engine.snapshot()?}))}else{None}}));
    }
    Ok(
        json!({"passed":true,"kind":kind,"actors":32,"tape":tape,"saved_boundaries":[0,35,40,45,75]}),
    )
}
pub fn benchmark() -> Result<Value, String> {
    let mut cases = Vec::new();
    for kind in ["head_on", "crossing", "doorway"] {
        for count in [32, 64, 128] {
            let mut engine = start(kind, count)?;
            let mut times = Vec::new();
            let mut stalled = 0usize;
            let mut retained = 0usize;
            let mut arrival_ticks = BTreeMap::new();
            for tick in 0..600 {
                let now = std::time::Instant::now();
                engine.step(InputState::default())?;
                times.push(now.elapsed().as_secs_f64() * 1000.);
                for id in engine.world().query::<NavigationAgentState>() {
                    let state = engine.world().get::<NavigationAgentState>(&id).unwrap();
                    if state.status == NavigationStatus::Arrived {
                        arrival_ticks.entry(id).or_insert(tick + 1);
                    }
                    if state.status == NavigationStatus::Following && state.blocked_ticks > 0 {
                        stalled += 1;
                    }
                    retained += state
                        .sample
                        .as_ref()
                        .and_then(|s| s.steering.as_ref())
                        .map_or(0, |s| s.neighbors.len());
                }
            }
            let blocked = engine
                .world()
                .query::<NavigationAgentState>()
                .iter()
                .filter(|id| {
                    engine
                        .world()
                        .get::<NavigationAgentState>(id)
                        .unwrap()
                        .status
                        == NavigationStatus::Blocked
                })
                .count();
            let total: f64 = times.iter().sum();
            times.sort_by(f64::total_cmp);
            cases.push(json!({"kind":kind,"actors":count,"ticks":600,"arrivals":arrival_ticks.len(),"arrival_ticks":arrival_ticks,"blocked":blocked,"stalled_actor_ticks":stalled,"retained_neighbor_observations":retained,"candidate_neighbor_tests_upper_bound":retained*17,"median_ms":times[300],"p95_ms":times[570],"total_ms":total,"checkpoint_sha256":state_hash(&engine)?}));
        }
    }
    Ok(
        json!({"scope":"600 complete release CPU ticks, including physics and validation; no devices or frame-rate promise. Stalled means a following agent with blocked_ticks > 0; candidate tests are an upper bound, not instrumentation.","cases":cases}),
    )
}

pub fn profile() -> Result<Value, String> {
    let mut engine = start("crossing", 128)?;
    engine.advance(180, InputState::default())?;
    let origin = std::time::Instant::now();
    let mut clock = || origin.elapsed().as_secs_f64() * 1000.;
    let mut totals = BTreeMap::<String, f64>::new();
    for _ in 0..120 {
        let (result, report) = engine.step_profiled(InputState::default(), &mut clock);
        result?;
        if !report.clock_valid {
            return Err("Invalid profiling clock".into());
        }
        for item in report.phases.into_iter().chain(report.systems) {
            *totals.entry(item.name).or_default() += item.duration_ms;
        }
    }
    Ok(
        json!({"scope":"128 crossing actors, 120 profiled ticks after 180 warmup ticks; elapsed CPU observations include host preemption", "total_ms_by_phase_or_system":totals,"checkpoint_sha256":state_hash(&engine)?}),
    )
}
