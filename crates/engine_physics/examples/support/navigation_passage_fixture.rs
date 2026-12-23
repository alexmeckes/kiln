//! Extends the existing physical doorway workload; no game, assets or devices.
#![allow(dead_code)]
#[path = "navigation_congestion.rs"]
mod crowd;
use engine_core::{
    Engine, EngineBuilder, InputState, Transform,
    reservations::{ReservationId, ReservationsPlugin},
    scopes::OwnershipScopesPlugin,
};
use engine_features::FeaturesPlugin;
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
pub const PASSAGE: &str = "ed000000-0000-4000-a000-000000000001";
pub const BLOCKER: &str = "ed000000-0000-4000-a000-000000000002";
pub fn actor(i: usize) -> String {
    crowd::actor(i)
}
pub fn scene(blocked: bool) -> Scene {
    let mut scene = crowd::scene("doorway", 32).unwrap();
    for i in 4..32 {
        scene.entities.remove(&actor(i));
    }
    let mesh = scene.entities[&actor(0)].components[NAV_AGENT]["mesh"]
        .as_str()
        .unwrap()
        .to_string();
    let ends = std::array::from_fn(|side| {
        let sign = if side == 0 { -1. } else { 1. };
        NavigationPassageEnd {
            entry: [sign * 1.65, 0., 0.],
            exit: [sign * 2.8, 0., -sign * 2.],
            waiting: vec![[sign * 3., 0., sign * 2.], [sign * 4.25, 0., sign * 2.]],
        }
    });
    for i in 0..4 {
        let side = i % 2;
        let slot = i / 2;
        let entity = scene.entities.get_mut(&actor(i)).unwrap();
        let point = ends[side].waiting[slot];
        entity.components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [point[0], 1., point[2]],
                scale: [0.8, 1.8, 0.8],
                ..Default::default()
            }),
        );
        let mut a: NavigationAgent =
            serde_json::from_value(entity.components[NAV_AGENT].clone()).unwrap();
        a.destination = None;
        a.blocked_ticks = 12;
        a.replan_interval = 12;
        a.max_replans = 1;
        entity.components.insert(NAV_AGENT.into(), json!(a));
    }
    scene.entities.insert(
        PASSAGE.into(),
        EntityDef {
            label: "Reserved doorway".into(),
            parent: None,
            components: BTreeMap::from([(
                NAVIGATION_PASSAGE.into(),
                json!(NavigationPassage {
                    mesh,
                    axis: 0,
                    min: [-1., 0., -0.58],
                    max: [1., 3., 0.58],
                    ends
                }),
            )]),
        },
    );
    if blocked {
        scene.entities.insert(
            BLOCKER.into(),
            EntityDef {
                label: "Blocked exit".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [1.35, 1., 0.],
                            scale: [0.2, 2., 1.8],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "fixed".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false
                        }),
                    ),
                ]),
            },
        );
    }
    scene
}
fn rotate_source(scene: &mut Scene) {
    for entity in scene.entities.values_mut() {
        if let Some(value) = entity.components.get_mut("engine.transform3d@1") {
            let mut t: Transform = serde_json::from_value(value.clone()).unwrap();
            t.translation.swap(0, 2);
            t.scale.swap(0, 2);
            *value = json!(t);
        }
        if let Some(value) = entity.components.get_mut(engine_features::NAVIGATION_MESH) {
            let mut mesh: engine_features::NavigationMesh =
                serde_json::from_value(value.clone()).unwrap();
            for region in mesh.regions.values_mut() {
                for p in &mut region.vertices {
                    p.swap(0, 2);
                }
                region.vertices.reverse();
            }
            for portal in mesh.portals.values_mut() {
                for p in &mut portal.endpoints {
                    p.swap(0, 2);
                }
            }
            *value = json!(mesh);
        }
        if let Some(value) = entity.components.get_mut(NAVIGATION_PASSAGE) {
            let mut p: NavigationPassage = serde_json::from_value(value.clone()).unwrap();
            p.axis = 2;
            p.min.swap(0, 2);
            p.max.swap(0, 2);
            for end in &mut p.ends {
                end.entry.swap(0, 2);
                end.exit.swap(0, 2);
                for p in &mut end.waiting {
                    p.swap(0, 2);
                }
            }
            *value = json!(p);
        }
    }
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin)?;
    b.add_plugin(ReservationsPlugin)?;
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(PhysicsPlugin)?;
    b.add_plugin(PhysicsNavigationPlugin)?;
    b.add_plugin(PhysicsNavigationPassagesPlugin)?;
    b.enable_player_controls("pause")?;
    Ok(b)
}
pub fn start(blocked: bool) -> Result<(Engine, Vec<ReservationId>), String> {
    start_source(scene(blocked), 0)
}
fn start_source(source: Scene, axis: usize) -> Result<(Engine, Vec<ReservationId>), String> {
    let e = builder()?.build(source, 19)?;
    let mut requests = Vec::new();
    let e = e.edited_candidate(|w| {
        for i in 0..4 {
            let sign = if i % 2 == 0 { 1. } else { -1. };
            let mut goal = [sign * (7. + i as f32), 0., -sign * 3.];
            if axis == 2 {
                goal.swap(0, 2);
            }
            requests.push(request_navigation_passage(
                w,
                &actor(i),
                PASSAGE,
                i % 2,
                Some(goal),
            )?);
        }
        Ok(())
    })?;
    Ok((e, requests))
}
pub const CASES: &[&str] = &[
    "fifo",
    "axis_z",
    "cancel_waiter",
    "cancel_inside",
    "destroy_inside",
    "actor_reuse",
    "scope_cancel",
    "blocked_exit",
    "pause",
    "pool_reuse",
];
pub fn run(kind: &str) -> Result<Value, String> {
    if !CASES.contains(&kind) {
        return Err("Unknown passage case".into());
    }
    let axis = if kind == "axis_z" { 2 } else { 0 };
    let mut source = scene(kind == "blocked_exit");
    if axis == 2 {
        rotate_source(&mut source);
    }
    let (mut engine, requests) = start_source(source.clone(), axis)?;
    let mut restored = engine.restored_candidate(engine.checkpoint()?)?;
    let mut triggered = false;
    let mut saw_clearing = false;
    let mut saw_blocked = false;
    let mut saved_inside = false;
    let mut order = Vec::new();
    let mut tape = Vec::new();
    let mut events = Vec::new();
    let mut saves = Vec::new();
    let mut cancelled_at = None;
    let mut cleared_cancelled = false;
    for tick in 0..1500 {
        let first = inspect_navigation_passage(engine.world(), &requests[0])?.unwrap();
        if matches!(kind, "cancel_inside" | "scope_cancel")
            && first.phase == NavigationPassagePhase::Cancelled
        {
            let boundary = *cancelled_at.get_or_insert(tick);
            if !cleared_cancelled && tick >= boundary + 20 {
                // Cancellation stops at the authored exit. Game policy must move
                // a parked body away before another same-direction actor can use it.
                let edit = |w: &mut engine_core::EngineWorld| {
                    move_navigation_to(w, &actor(0), [7., 0., -3.]).map(|_| ())
                };
                engine = engine.edited_candidate(edit)?;
                restored = restored.edited_candidate(edit)?;
                cleared_cancelled = true;
                events.push(json!({"tick":tick,"event":"clear_cancelled_exit"}));
            }
        }
        let foot = engine
            .world()
            .get::<NavigationAgent>(&actor(0))
            .map(|_| navigation_agent_foot(engine.world(), &actor(0)))
            .transpose()?;
        let inside = foot.is_some_and(|p| p[axis].abs() < 0.3 && p[2 - axis].abs() < 0.58);
        let blocked = engine
            .world()
            .get::<NavigationAgentState>(&actor(0))
            .is_some_and(|s| s.status == NavigationStatus::Blocked);
        let event = if !triggered
            && match kind {
                "cancel_waiter" => tick == 10,
                "cancel_inside" | "destroy_inside" | "actor_reuse" | "scope_cancel" | "pause"
                | "pool_reuse" => inside,
                "blocked_exit" => blocked,
                _ => false,
            } {
            Some(kind)
        } else {
            None
        };
        if let Some(event) = event {
            triggered = true;
            events.push(json!({"tick":tick,"event":event}));
            if event == "pause" {
                engine.set_player_paused(true)?;
                restored.set_player_paused(true)?;
                engine.advance(4, InputState::default())?;
                restored.advance(4, InputState::default())?;
                if engine.checkpoint()? != restored.checkpoint()? {
                    return Err("Paused continuations differ".into());
                }
                restored.restore(
                    serde_json::from_value(json!(engine.checkpoint()?))
                        .map_err(|e| e.to_string())?,
                )?;
                engine.set_player_paused(false)?;
                restored.set_player_paused(false)?;
            } else {
                let edit = |w: &mut engine_core::EngineWorld| -> Result<(), String> {
                    match event {
                        "cancel_waiter" => {
                            cancel_navigation_passage(w, &requests[1])?;
                        }
                        "cancel_inside" => {
                            cancel_navigation_passage(w, &requests[0])?;
                            if !w.reservation_is_held(&requests[0])? {
                                return Err("Cancellation freed an occupied passage".into());
                            }
                        }
                        "destroy_inside" => {
                            w.despawn(&actor(0))?;
                        }
                        "actor_reuse" => {
                            w.despawn(&actor(0))?;
                            w.spawn_batch(BTreeMap::from([(
                                actor(0),
                                scene(false).entities.remove(&actor(0)).unwrap(),
                            )]))?;
                        }
                        "scope_cancel" => {
                            let scope: engine_core::scopes::ScopeId = serde_json::from_value(
                                w.resource_json(NAVIGATION_PASSAGES)?["requests"][actor(0)]["scope"].clone()
                            ).map_err(|e| e.to_string())?;
                            w.cancel_scope(&scope)?;
                        }
                        "blocked_exit" => {
                            if !w.reservation_is_held(&requests[0])? {
                                return Err("Blocked exit lost its grant".into());
                            }
                            w.despawn(BLOCKER)?;
                            retry_navigation_passage(w, &requests[0])?;
                        }
                        "pool_reuse" => {
                            w.despawn(PASSAGE)?;
                            w.spawn_batch(BTreeMap::from([(
                                PASSAGE.into(),
                                scene(false).entities.remove(PASSAGE).unwrap(),
                            )]))?;
                        }
                        _ => unreachable!(),
                    }
                    Ok(())
                };
                engine = engine.edited_candidate(edit)?;
                restored = restored.edited_candidate(edit)?;
            }
        }
        engine.step(InputState::default())?;
        restored.step(InputState::default())?;
        let cp = engine.checkpoint()?;
        if cp != restored.checkpoint()? {
            return Err(format!("Cold continuation differs at {tick}"));
        }
        let observations: Vec<_> = requests
            .iter()
            .map(|r| inspect_navigation_passage(engine.world(), r).map(|v| v.unwrap()))
            .collect::<Result<_, _>>()?;
        saw_clearing |= observations
            .iter()
            .any(|o| o.phase == NavigationPassagePhase::Clearing);
        saw_blocked |= observations.iter().any(|o| o.blocked);
        let held = requests
            .iter()
            .map(|r| engine.world().reservation_is_held(r))
            .collect::<Result<Vec<_>, _>>()?;
        if kind == "actor_reuse"
            && triggered
            && engine
                .world()
                .get::<NavigationAgent>(&actor(0))
                .unwrap()
                .destination
                .is_some()
        {
            return Err("Replacement actor inherited passage movement".into());
        }
        if held.iter().filter(|v| **v).count() > 1 {
            return Err("More than one passage grant".into());
        }
        for (i, o) in observations.iter().enumerate() {
            if o.phase == NavigationPassagePhase::Completed && !order.contains(&i) {
                order.push(i);
            }
            if !held[i]
                && o.phase == NavigationPassagePhase::Waiting
                && let Some(t) = engine.world().get::<Transform>(&actor(i))
            {
                let sign = if i % 2 == 0 { 1. } else { -1. };
                if t.translation[axis] * sign > -1.39 {
                    return Err("Waiting actor entered the occupied strip".into());
                }
            }
        }
        let saving = tick == 0 || tick == 10 || (inside && !saved_inside) || event.is_some();
        if saving {
            saved_inside |= inside;
            saves.push(tick);
            restored = builder()?.build(source.clone(), 19)?;
            restored.restore(serde_json::from_value(json!(cp)).map_err(|e| e.to_string())?)?;
        }
        let terminal = observations.iter().all(|o| {
            matches!(
                o.phase,
                NavigationPassagePhase::Completed | NavigationPassagePhase::Cancelled
            )
        });
        tape.push(json!({"tick":tick,"checkpoint_sha256":format!("{:x}",Sha256::digest(serde_json::to_vec(&cp).unwrap())),"observations":observations,"state":if saving||terminal {Some(json!({"checkpoint":cp,"snapshot":engine.snapshot()?}))}else{None}}));
        if terminal {
            break;
        }
        if tick == 1499 {
            return Err(format!(
                "Passage did not drain: {observations:?}; first before step {first:?}; feet {:?}",
                (0..4)
                    .map(|i| navigation_agent_foot(engine.world(), &actor(i)))
                    .collect::<Vec<_>>()
            ));
        }
    }
    let expected = match kind {
        "cancel_waiter" => vec![0, 2, 3],
        "cancel_inside" | "destroy_inside" | "actor_reuse" | "scope_cancel" => vec![1, 2, 3],
        "pool_reuse" => vec![],
        _ => vec![0, 1, 2, 3],
    };
    if order != expected
        || (!matches!(kind, "fifo" | "axis_z") && !triggered)
        || !saved_inside
        || (matches!(kind, "cancel_inside" | "scope_cancel") && !saw_clearing)
        || (kind == "blocked_exit" && !saw_blocked)
    {
        return Err(format!(
            "Passage oracle failed: order={order:?}, triggered={triggered}, saved_inside={saved_inside}, clearing={saw_clearing}, blocked={saw_blocked}"
        ));
    }
    // Receipt acknowledgement must retire scope/request state without restarting motion.
    engine = engine.edited_candidate(|w| {
        for r in &requests {
            take_navigation_passage(w, r)?;
        }
        Ok(())
    })?;
    Ok(
        json!({"passed":true,"kind":kind,"order":order,"saved_ticks":saves,"events":events,"saw_clearing":saw_clearing,"saw_blocked":saw_blocked,"tape":tape,"retired_checkpoint":engine.checkpoint()?}),
    )
}

pub fn benchmark() -> Result<Value, String> {
    let mut trials = Vec::new();
    for trial in 0..4 {
        let coordinated = matches!(trial, 1 | 2);
        let (mut engine, requests) = if coordinated {
            start(false)?
        } else {
            let mut e = builder()?.build(scene(false), 19)?;
            e = e.edited_candidate(|w| {
                for i in 0..4 {
                    let sign = if i % 2 == 0 { 1. } else { -1. };
                    move_navigation_to(w, &actor(i), [sign * (7. + i as f32), 0., -sign * 3.])?;
                }
                Ok(())
            })?;
            (e, Vec::new())
        };
        let mut times = Vec::new();
        let mut arrivals = BTreeMap::new();
        let mut completed = BTreeMap::new();
        for tick in 0..1500 {
            let begin = std::time::Instant::now();
            engine.step(InputState::default())?;
            times.push(begin.elapsed().as_secs_f64() * 1000.);
            for i in 0..4 {
                let passage_complete = requests
                    .get(i)
                    .map(|ticket| {
                        inspect_navigation_passage(engine.world(), ticket).map(|o| {
                            o.is_some_and(|o| o.phase == NavigationPassagePhase::Completed)
                        })
                    })
                    .transpose()?
                    .unwrap_or(false);
                if passage_complete {
                    completed.entry(i).or_insert(tick + 1);
                }
                let state = engine
                    .world()
                    .get::<NavigationAgentState>(&actor(i))
                    .unwrap();
                // Exit arrival predates the newly submitted continuation goal.
                // Count only a completed sample of that latest request revision.
                if (!coordinated || passage_complete)
                    && state.status == NavigationStatus::Arrived
                    && state.request.sampled_revision == state.request.revision
                {
                    arrivals.entry(i).or_insert(tick + 1);
                }
            }
        }
        if coordinated && (completed.len() != 4 || arrivals.len() != 4) {
            return Err("Coordinated benchmark failed to reach all final goals".into());
        }
        let total: f64 = times.iter().sum();
        times.sort_by(f64::total_cmp);
        trials.push(json!({
            "coordinated": coordinated, "ticks": 1500, "arrivals": arrivals,
            "passage_completed": completed, "median_ms": times[750],
            "p95_ms": times[1425], "total_ms": total,
            "checkpoint_sha256": format!("{:x}", Sha256::digest(serde_json::to_vec(&engine.checkpoint()?).unwrap()))
        }));
    }
    Ok(json!({
        "passed": true,
        "scope": "Four-actor existing doorway, fixed 1500 complete CPU ticks, alternating uncoordinated/coordinated order; observations outside timed steps. Busy-host measurements, no GPU or FPS claim. No claim that every uncoordinated crowd jams.",
        "trials": trials
    }))
}
