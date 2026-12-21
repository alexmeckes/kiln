//! Existing doorway extended to a corridor with two explicit passage bindings.
#![allow(dead_code)]
#[path = "navigation_passage_fixture.rs"]
mod base;
pub use base::{BLOCKER, PASSAGE, actor};
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_features::*;
use engine_model::Scene;
use engine_physics::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
pub const SECOND: &str = "ed000000-0000-4000-a000-000000000003";
fn region(i: usize) -> String {
    format!("ed000000-0000-4000-9000-{i:012x}")
}
fn rectangle(a: f32, b: f32, z: f32) -> NavigationRegion {
    NavigationRegion {
        vertices: vec![[a, 0., -z], [a, 0., z], [b, 0., z], [b, 0., -z]],
        clearance: NavigationClearance {
            radius: 0.5,
            height: 2.,
        },
    }
}
pub fn scene(blocked: bool) -> Scene {
    let mut s = base::scene(blocked);
    for i in 2..4 {
        s.entities.remove(&actor(i));
    }
    for (i, point) in [[-4., 1., -2.], [10., 1., 2.]].into_iter().enumerate() {
        let e = s.entities.get_mut(&actor(i)).unwrap();
        let mut t: Transform =
            serde_json::from_value(e.components["engine.transform3d@1"].clone()).unwrap();
        t.translation = point;
        e.components.insert("engine.transform3d@1".into(), json!(t));
    }
    let mut p: NavigationPassage =
        serde_json::from_value(s.entities[PASSAGE].components[NAVIGATION_PASSAGE].clone()).unwrap();
    let mesh_id = p.mesh.clone();
    let mesh = s
        .entities
        .get_mut(&mesh_id)
        .unwrap()
        .components
        .get_mut(NAVIGATION_MESH)
        .unwrap();
    let mut m: NavigationMesh = serde_json::from_value(mesh.clone()).unwrap();
    m.regions.insert(region(2), rectangle(1., 5., 35.));
    m.regions.insert(region(3), rectangle(5., 7., 0.55));
    m.regions.insert(region(4), rectangle(7., 35., 35.));
    for (i, x) in [5., 7.].into_iter().enumerate() {
        m.portals.insert(
            region(12 + i),
            NavigationPortal {
                from: region(2 + i),
                to: region(3 + i),
                endpoints: [[x, 0., -0.55], [x, 0., 0.55]],
                bidirectional: true,
            },
        );
    }
    *mesh = json!(m);
    let binding = |a, b| {
        json!(NavigationPassageRoute {
            portals: [region(a), region(b)]
        })
    };
    s.entities
        .get_mut(PASSAGE)
        .unwrap()
        .components
        .insert(NAVIGATION_PASSAGE_ROUTE.into(), binding(10, 11));
    p.min[0] += 6.;
    p.max[0] += 6.;
    for end in &mut p.ends {
        end.entry[0] += 6.;
        end.exit[0] += 6.;
        for w in &mut end.waiting {
            w[0] += 6.;
        }
    }
    let mut second = s.entities[PASSAGE].clone();
    second
        .components
        .insert(NAVIGATION_PASSAGE.into(), json!(p));
    second
        .components
        .insert(NAVIGATION_PASSAGE_ROUTE.into(), binding(12, 13));
    s.entities.insert(SECOND.into(), second);
    for i in 0..2 {
        let mut wall = s.entities[&region(20 + i)].clone();
        let mut t: Transform =
            serde_json::from_value(wall.components["engine.transform3d@1"].clone()).unwrap();
        t.translation[0] += 6.;
        wall.components
            .insert("engine.transform3d@1".into(), json!(t));
        s.entities.insert(region(22 + i), wall);
    }
    s
}
pub fn builder(planner: &str) -> Result<EngineBuilder, String> {
    let mut b = base::builder()?;
    if planner == "budgeted" || planner == "shared" {
        b.add_plugin(engine_core::jobs::RuntimeJobsPlugin {
            limits: engine_core::jobs::JobLimits {
                max_jobs: 32,
                work_units_per_tick: 16,
                max_job_bytes: 512 * 1024,
                max_total_bytes: 4 * 1024 * 1024,
            },
        })?;
        if planner == "budgeted" {
            b.add_plugin(PhysicsNavigationBudgetedPlugin)?;
        } else {
            b.add_plugin(PhysicsNavigationSharedPlugin)?;
        }
    }
    Ok(b)
}
pub fn goal(i: usize) -> [f32; 3] {
    if i == 0 {
        [12., 0., -3.]
    } else {
        [-6., 0., 3.]
    }
}
fn selected_goal(kind: &str, i: usize) -> [f32; 3] {
    if kind == "queue" {
        [12. + i as f32 * 2., 0., -3.]
    } else {
        goal(i)
    }
}
pub fn start(kind: &str) -> Result<Engine, String> {
    let mut s = scene(kind == "blocked");
    if kind == "queue" {
        s.entities
            .get_mut(&actor(1))
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([-5.25, 1., -2.]);
    }
    if kind == "smoothing" {
        for i in 0..2 {
            s.entities
                .get_mut(&actor(i))
                .unwrap()
                .components
                .get_mut(NAV_AGENT)
                .unwrap()["smoothing"] = json!(NavigationPathSmoothing::default());
        }
    }
    let e = builder(kind)?.build(s, 23)?;
    e.edited_candidate(|w| {
        for i in 0..2 {
            if move_navigation_to(w, &actor(i), selected_goal(kind, i))? != 1 {
                return Err("First logical revision is not one".into());
            }
        }
        Ok(())
    })
}
pub const CASES: &[&str] = &[
    "normal",
    "queue",
    "budgeted",
    "shared",
    "smoothing",
    "redirect",
    "cancel",
    "blocked",
    "pause",
];
pub fn run(kind: &str) -> Result<Value, String> {
    if kind == "legacy" {
        let mut r = base::run("fifo")?;
        r["kind"] = json!("legacy");
        return Ok(r);
    }
    if !CASES.contains(&kind) {
        return Err("Unknown route passage case".into());
    }
    let mut e = start(kind)?;
    let mut cold = e.restored_candidate(e.checkpoint()?)?;
    let mut tape = Vec::new();
    let mut saves = Vec::new();
    let mut saved_inside = false;
    let mut saved_event = false;
    let mut saved_second = false;
    let mut event = false;
    let mut saw_second = false;
    let mut saw_clearing = false;
    let mut revisions = [1, 1];
    let mut plan_changes = [0, 0];
    let mut last_plans = [None, None];
    let mut waiting_samples = 0;
    let mut waiting_plan = [None, None];
    for step in 0..2400 {
        let o = inspect_navigation_passage_route(e.world(), &actor(0))?.unwrap();
        let foot = navigation_agent_foot(e.world(), &actor(0))?;
        let inside = foot[0].abs() < 0.3 && foot[2].abs() < 0.55;
        let blocked = e
            .world()
            .get::<NavigationAgentState>(&actor(0))
            .is_some_and(|s| s.status == NavigationStatus::Blocked);
        if !event
            && match kind {
                "redirect" | "cancel" | "pause" => inside,
                "blocked" => blocked,
                _ => false,
            }
        {
            event = true;
            if kind == "pause" {
                for engine in [&mut e, &mut cold] {
                    engine.set_player_paused(true)?;
                    let before = engine.checkpoint()?;
                    engine.advance(3, InputState::default())?;
                    if before != engine.checkpoint()? {
                        return Err("Paused passage changed".into());
                    }
                    engine.set_player_paused(false)?;
                }
            } else {
                let edit = |w: &mut engine_core::EngineWorld| -> Result<(), String> {
                    let revision = match kind {
                        "redirect" => move_navigation_to(w, &actor(0), [-6., 0., -3.])?,
                        "cancel" => cancel_navigation(w, &actor(0))?,
                        "blocked" => {
                            w.despawn(BLOCKER)?;
                            let r = move_navigation_to(w, &actor(0), goal(0))?;
                            if inspect_navigation_passage_route(w, &actor(0))?
                                .unwrap()
                                .ticket
                                != o.ticket
                            {
                                return Err("Retry lost its ticket".into());
                            }
                            r
                        }
                        _ => unreachable!(),
                    };
                    if revision != 2 {
                        return Err("Logical revision leaked internal staging requests".into());
                    }
                    Ok(())
                };
                e = e.edited_candidate(edit)?;
                cold = cold.edited_candidate(edit)?;
                revisions[0] = 2;
            }
        }
        e.step(InputState::default())?;
        cold.step(InputState::default())?;
        let cp = e.checkpoint()?;
        if cp != cold.checkpoint()? {
            return Err(format!("Cold continuation differs at {step}"));
        }
        let mut finished = true;
        for i in 0..2 {
            let nav = e.world().get::<NavigationAgentState>(&actor(i)).unwrap();
            let logical = inspect_navigation_request(e.world(), &actor(i))?;
            let auto = inspect_navigation_passage_route(e.world(), &actor(i))?.unwrap();
            if logical.revision != revisions[i] {
                return Err("Internal staging replaced logical request identity".into());
            }
            let expected = if i == 0 && event && kind == "redirect" {
                Some([-6., 0., -3.])
            } else if i == 0 && event && kind == "cancel" {
                None
            } else {
                Some(selected_goal(kind, i))
            };
            if logical.destination != expected {
                return Err("Staging replaced logical goal".into());
            }
            saw_second |= auto.passage.as_ref().is_some_and(|p| p.entity_id == SECOND);
            saw_clearing |= auto.phase == Some(NavigationPassagePhase::Clearing);
            if last_plans[i] != Some(nav.planned_tick) {
                plan_changes[i] += 1;
                last_plans[i] = Some(nav.planned_tick);
            }
            if auto.phase == Some(NavigationPassagePhase::Waiting)
                && nav.status == NavigationStatus::Arrived
            {
                waiting_samples += 1;
                let stamp = (nav.planned_tick, nav.request.revision);
                if waiting_plan[i].is_some_and(|previous| previous != stamp) {
                    return Err("Stationary queue waiter restarted its plan".into());
                }
                waiting_plan[i] = Some(stamp);
            }
            if auto.phase != Some(NavigationPassagePhase::Waiting)
                || nav.status != NavigationStatus::Arrived
            {
                waiting_plan[i] = None;
            }
            finished &= !logical.pending
                && if expected.is_none() {
                    logical.status == NavigationStatus::Idle
                } else {
                    logical.status == NavigationStatus::Arrived
                };
        }
        // Save early pending admission, while owned, and after the event/second door.
        let saving = step == 0
            || step == 20
            || inside && !saved_inside
            || event && !saved_event
            || saw_second && !saved_second;
        if saving {
            saves.push(step);
            saved_inside |= inside;
            saved_event |= event;
            saved_second |= saw_second;
            cold = start(kind)?;
            cold.restore(serde_json::from_value(json!(cp)).map_err(|e| e.to_string())?)?;
        }
        tape.push(json!({
            "step":step,
            "checkpoint_sha256":format!("{:x}",Sha256::digest(serde_json::to_vec(&cp).unwrap())),
            "state":if saving || finished {
                Some(json!({"checkpoint":cp,"snapshot":e.snapshot()?}))
            } else {None}
        }));
        if finished {
            break;
        }
        if step == 2399 {
            return Err(format!(
                "Route did not finish: {:?} {:?}; {:?}",
                inspect_navigation_request(e.world(), &actor(0))?,
                inspect_navigation_passage_route(e.world(), &actor(0))?,
                inspect_navigation_passage_route(e.world(), &actor(1))?
            ));
        }
    }
    if matches!(kind, "redirect" | "cancel" | "blocked" | "pause") && !event {
        return Err("Requested event not reached".into());
    }
    if matches!(kind, "redirect" | "cancel") && !saw_clearing {
        return Err("Occupied cancellation skipped clearing".into());
    }
    if kind == "queue" && waiting_samples < 50 {
        return Err("Queue fixture did not exercise sustained waiting".into());
    }
    if !saw_second || plan_changes.iter().any(|n| *n > 32) {
        return Err(format!("Unexpected planning work {plan_changes:?}"));
    }
    Ok(json!({
        "passed":true,"kind":kind,"plans":plan_changes,"waiting_samples":waiting_samples,
        "saves":saves,"event":event,"tape":tape,
        "actors":[
            inspect_navigation_passage_route(e.world(),&actor(0))?,
            inspect_navigation_passage_route(e.world(),&actor(1))?
        ]
    }))
}
