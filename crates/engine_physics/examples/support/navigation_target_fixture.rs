//! Moving target in the existing two-door fixture; no separate game or device host.
#[path = "navigation_route_passage_fixture.rs"]
#[allow(dead_code)]
mod doors;
pub use doors::actor;
use engine_core::{Engine, EngineWorld, InputMessage, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JourneyStage {
    Outward,
    Holding,
    Returning,
    Replaced,
}

pub const TARGET: &str = "ed000000-0000-4000-b000-000000000001";
pub fn target_entity(position: [f32; 3]) -> EntityDef {
    EntityDef {
        label: "Moving navigation target".into(),
        parent: None,
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: position,
                ..Default::default()
            }),
        )]),
    }
}
pub fn scene() -> Scene {
    let mut s = doors::scene(false);
    s.entities.remove(&actor(1));
    s.entities
        .insert(TARGET.into(), target_entity([-2., 0., 0.]));
    s.entities.get_mut(&actor(0)).unwrap().components.insert(
        NAVIGATION_TARGET_SETTINGS.into(),
        json!(NavigationTargetSettings {
            update_interval: 20,
            movement_threshold: 0.4,
            ..Default::default()
        }),
    );
    s
}
pub fn build(scene: Scene, kind: &str) -> Result<Engine, String> {
    let mut b = doors::builder(kind)?;
    b.add_plugin(PhysicsNavigationTargetsPlugin)?;
    b.add_system(
        SystemDescriptor::new("fixture.target_input").before("navigation.targets.prepare"),
        |world, context| {
            for message in &context.input.messages {
                if message.channel == "fixture.target" {
                    let point: [f32; 3] = serde_json::from_value(message.payload.clone())
                        .map_err(|e| e.to_string())?;
                    move_target(world, point)?;
                }
            }
            Ok(())
        },
    )?;
    b.build(scene, 23)
}
pub fn start(kind: &str) -> Result<Engine, String> {
    let mut s = scene();
    if kind == "smoothing" {
        s.entities
            .get_mut(&actor(0))
            .unwrap()
            .components
            .get_mut(NAV_AGENT)
            .unwrap()["smoothing"] = json!(engine_features::NavigationPathSmoothing::default());
    }
    build(s, kind)?.edited_candidate(|w| follow_navigation_target(w, &actor(0), TARGET).map(|_| ()))
}
pub fn move_target(w: &mut EngineWorld, point: [f32; 3]) -> Result<(), String> {
    let mut transform = w.get::<Transform>(TARGET).ok_or("Target missing")?.clone();
    transform.translation = point;
    w.insert(TARGET, transform)
}
pub const CASES: &[&str] = &[
    "moving",
    "budgeted",
    "shared",
    "smoothing",
    "cancel",
    "pause",
];
pub fn run(kind: &str) -> Result<Value, String> {
    if !CASES.contains(&kind) {
        return Err("Unknown target fixture case".into());
    }
    let mut engine = start(kind)?;
    let mut cold = start(kind)?;
    cold.restore(engine.checkpoint()?)?;
    let mut stage = JourneyStage::Outward;
    let mut held = 0;
    let mut x = -2_f32;
    let mut tape = Vec::new();
    let mut saves = Vec::new();
    let mut plans = 0;
    let mut last_plan = None;
    let mut held_updates = 0;
    let mut hold_samples = 0;
    let mut ticket_samples = 0;
    let mut cancelled = false;
    let mut paused = false;
    let mut saved_crossing = false;
    let mut previous_ticket = None;
    let mut ticket_updates = 0;
    let mut last_update = None;
    let mut saw_second = false;
    for step in 0..3200 {
        let passage = inspect_navigation_passage_route(engine.world(), &actor(0))?;
        let crossing = passage
            .as_ref()
            .is_some_and(|p| p.phase == Some(NavigationPassagePhase::Crossing));
        let crossing = crossing && navigation_agent_foot(engine.world(), &actor(0))?[0].abs() < 0.3;
        let mut save = step == 2 || step == 30;
        if crossing && !saved_crossing {
            save = true;
            saved_crossing = true;
        }
        if crossing && !paused && kind == "pause" {
            paused = true;
            for e in [&mut engine, &mut cold] {
                e.set_player_paused(true)?;
                let before = e.checkpoint()?;
                e.advance(30, InputState::default())?;
                if before != e.checkpoint()? {
                    return Err("Pause advanced target state".into());
                }
                e.set_player_paused(false)?;
            }
            save = true;
        }
        if crossing && !cancelled && kind == "cancel" {
            cancelled = true;
            let cancel = |w: &mut EngineWorld| cancel_navigation(w, &actor(0)).map(|_| ());
            engine = engine.edited_candidate(cancel)?;
            cold = cold.edited_candidate(cancel)?;
            save = true;
        }
        if stage == JourneyStage::Outward {
            x = (x + 0.025).min(12.);
        }
        if stage == JourneyStage::Returning {
            x = (x - 0.035).max(-6.);
        }
        let point = [
            x + if stage == JourneyStage::Holding {
                if held % 2 == 0 { 0.03 } else { -0.03 }
            } else {
                0.
            },
            0.,
            0.,
        ];
        let mut input = InputState::default();
        if stage != JourneyStage::Replaced {
            input.messages.push(InputMessage {
                channel: "fixture.target".into(),
                entity: TARGET.into(),
                payload: json!(point),
            });
        }
        engine.step(input.clone())?;
        cold.step(input)?;
        let checkpoint = engine.checkpoint()?;
        if checkpoint != cold.checkpoint()? {
            return Err(format!("Cold target continuation differs at {step}"));
        }
        let observation = inspect_navigation_target(engine.world(), &actor(0))?.unwrap();
        if observation.request != 1 {
            return Err("Target updates replaced the target request identity".into());
        }
        if observation.last_update_tick != last_update {
            if let (Some(previous), Some(next)) = (last_update, observation.last_update_tick)
                && next - previous < 20
            {
                return Err("Target updates exceeded interval bound".into());
            }
            last_update = observation.last_update_tick;
        }
        let nav = engine
            .world()
            .get::<NavigationAgentState>(&actor(0))
            .unwrap();
        if last_plan != Some(nav.planned_tick) {
            plans += 1;
            last_plan = Some(nav.planned_tick);
        }
        let passage = inspect_navigation_passage_route(engine.world(), &actor(0))?.unwrap();
        saw_second |= passage
            .passage
            .as_ref()
            .is_some_and(|p| p.entity_id == doors::SECOND);
        if let Some(ticket) = &passage.ticket {
            if previous_ticket.as_ref() == Some(ticket) {
                if !cancelled && observation.updates != ticket_updates {
                    return Err("Owned passage churned target updates".into());
                }
                ticket_samples += 1;
            }
            ticket_updates = observation.updates;
        }
        previous_ticket = passage.ticket.clone();
        let mut done = false;
        if cancelled {
            done = passage.ticket.is_none()
                && !inspect_navigation_request(engine.world(), &actor(0))?.pending;
            if observation.phase != NavigationTargetPhase::Cancelled {
                return Err("Cancel did not release target mode".into());
            }
        } else if stage == JourneyStage::Outward
            && x == 12.
            && observation.phase == NavigationTargetPhase::Holding
        {
            stage = JourneyStage::Holding;
            held_updates = observation.updates;
            save = true;
        } else if stage == JourneyStage::Holding {
            held += 1;
            hold_samples += 1;
            if observation.phase != NavigationTargetPhase::Holding
                || observation.updates != held_updates
            {
                return Err("Sub-resume jitter restarted navigation".into());
            }
            if held == 40 {
                stage = JourneyStage::Returning;
                save = true;
            }
        } else if stage == JourneyStage::Returning
            && x == -6.
            && observation.phase == NavigationTargetPhase::Holding
        {
            stage = JourneyStage::Replaced;
            let replace = |w: &mut EngineWorld| {
                w.despawn(TARGET)?;
                w.spawn(TARGET, target_entity([-6., 0., 0.]))
            };
            engine = engine.edited_candidate(replace)?;
            cold = cold.edited_candidate(replace)?;
            save = true;
        } else if stage == JourneyStage::Replaced {
            done = observation.phase == NavigationTargetPhase::Lost;
        }
        let cp = engine.checkpoint()?;
        if save || done {
            saves.push(step);
            cold = start(kind)?;
            cold.restore(serde_json::from_value(json!(cp)).map_err(|e| e.to_string())?)?;
        }
        tape.push(json!({
            "step":step,
            "checkpoint_sha256":format!("{:x}",Sha256::digest(serde_json::to_vec(&cp).unwrap())),
            "state":if save || done { Some(json!({"checkpoint":cp,"snapshot":engine.snapshot()?})) } else { None }
        }));
        if done {
            if !cancelled && (!saw_second || passage.completed != 4 || hold_samples != 40) {
                return Err(format!(
                    "Missing two-door return proof: {}",
                    passage.completed
                ));
            }
            if kind == "pause" && !paused {
                return Err("Pause not reached".into());
            }
            if observation.updates > 100 || ticket_samples < 10 {
                return Err("Unexpected target work or missing held ticket".into());
            }
            return Ok(json!({
                "passed":true,"kind":kind,"plans":plans,
                "target_updates":observation.updates,"holding_samples":hold_samples,
                "ticket_samples":ticket_samples,"completed_passages":passage.completed,
                "observation":observation,"saves":saves,"tape":tape
            }));
        }
    }
    Err(format!(
        "Target fixture did not finish: stage={stage:?}, target={:?}, nav={:?}",
        inspect_navigation_target(engine.world(), &actor(0))?,
        inspect_navigation_request(engine.world(), &actor(0))?
    ))
}
