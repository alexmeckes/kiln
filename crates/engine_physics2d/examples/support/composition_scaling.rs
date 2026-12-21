//! Engine-only composition workload, shared by correctness proofs and CPU measurements.
#![allow(dead_code)]
use engine_core::{
    Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Sprite, SystemDescriptor,
    TickContext, Transform,
    deferred_commands::{DeferredCommandsPlugin, DeferredOutcome},
    time::{PausePolicy, TimeDomain, TimePlugin, TimerId, TimerOutcome},
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const COUNTS: [usize; 3] = [8, 32, 64];
pub const TICKS: usize = 72;
const GRID: &str = "c05c0000-0000-4000-8000-000000000000";
const STATE: &str = "fixture.composition_scaling@1";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Actor {
    id: String,
    pulse: TimerId,
    lifetime: TimerId,
    queued: bool,
    dead: bool,
    moved: bool,
    arrived: bool,
    animated: bool,
    requests: u64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct State {
    count: usize,
    actors: Vec<Actor>,
    pulse_firings: u64,
    destroyed: usize,
    arrived_samples: u64,
    moved_samples: u64,
    animation_samples: u64,
}
fn actor_id(index: usize) -> String {
    format!("c05c0000-0000-4000-8000-{:012x}", index + 1)
}
fn animation() -> Value {
    json!({"frames":{
        "idle":{"uv_rect":[0.,0.,0.5,1.],"pivot":[0.5,0.5]},
        "stride":{"uv_rect":[0.5,0.,1.,1.],"pivot":[0.5,0.5]}
    },"clips":{"walk":{"looped":true,"frames":[
        {"frame":"idle","duration_ticks":2,"marker":"left"},
        {"frame":"stride","duration_ticks":3,"marker":"right"}
    ]}},"initial_clip":"walk","autoplay":true})
}
fn actor(index: usize) -> EntityDef {
    let y = 1.5 + index as f32;
    EntityDef {
        label: format!("Composition actor {index}"),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [1.5, y, 0.],
                    scale: [0.4; 3],
                    ..Default::default()
                }),
            ),
            (
                "engine.sprite@1".into(),
                json!(Sprite {
                    texture: "a".repeat(64),
                    ..Default::default()
                }),
            ),
            (SPRITE_ANIMATION.into(), animation()),
            (
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind: BodyKind2d::Kinematic,
                    lock_rotation: true,
                    ..Default::default()
                }),
            ),
            (
                COLLIDER2D.into(),
                json!(Collider2d {
                    shape: ColliderShape2d::Circle,
                    memberships: 1,
                    filter: 2,
                    ..Default::default()
                }),
            ),
            (
                TOP_DOWN_CONTROLLER2D.into(),
                json!(TopDownController2d::default()),
            ),
            (TOP_DOWN_MOTOR2D.into(), json!(TopDownMotor2d::default())),
            (
                NAVIGATION_AGENT2D.into(),
                json!(NavigationAgent2d {
                    grid: GRID.into(),
                    destination: Some([2.5, y]),
                    speed: 12.,
                    arrival_radius: 0.025,
                    blocked_timeout_ticks: 120,
                    replan_interval_ticks: 120,
                    max_replans: 0,
                    ..Default::default()
                }),
            ),
        ]),
    }
}
pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "c05c0001-0000-4000-8000-000000000000".into(),
        label: "Engine-only composition scaling fixture".into(),
        entities: BTreeMap::from([(
            GRID.into(),
            EntityDef {
                label: "Explicit non-colliding XY lanes".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        GRID_MAP.into(),
                        json!(GridMap {
                            width: 8,
                            height: 66,
                            costs: vec![1; 8 * 66]
                        }),
                    ),
                    (
                        NAVIGATION_GRID2D.into(),
                        json!(NavigationGrid2d {
                            origin: [0.; 2],
                            cell_size: [1.; 2]
                        }),
                    ),
                ]),
            },
        )]),
    }
}
fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let mut state = world
        .resource::<State>()
        .ok_or("Missing composition state")?
        .clone();
    let count = state.count;
    if state.actors.is_empty() {
        world.spawn_batch((0..count).map(|i| (actor_id(i), actor(i))).collect())?;
        for i in 0..count {
            let id = actor_id(i);
            let owner = world.entity_lifetime(&id).ok_or("Missing actor lifetime")?;
            state.actors.push(Actor {
                id,
                pulse: world.start_timer("actors", 12, Some(12), Some(&owner))?,
                lifetime: world.start_timer(
                    "actors",
                    if i % 2 == 0 { 32 } else { 200 },
                    None,
                    Some(&owner),
                )?,
                queued: false,
                dead: false,
                moved: false,
                arrived: false,
                animated: false,
                requests: 0,
            });
        }
    }
    let mut despawn = Vec::new();
    for record in &mut state.actors {
        if record.dead {
            continue;
        }
        if world.get::<Transform>(&record.id).is_none() {
            let pulse = world
                .take_timer_observation(record.pulse)
                .ok_or("Missing cancelled pulse")?;
            if !matches!(pulse.outcome, TimerOutcome::Cancelled { .. }) {
                return Err("Destroyed owner pulse remained active".into());
            }
            state.pulse_firings += pulse.pending_firings;
            record.dead = true;
            state.destroyed += 1;
            continue;
        }
        let nav = world.get::<NavigationAgentState2d>(&record.id);
        if nav.is_some_and(|nav| nav.status == NavigationStatus2d::Arrived) {
            state.arrived_samples += 1;
            record.arrived = true;
        }
        if nav
            .and_then(|nav| nav.last_motion.as_ref())
            .is_some_and(|motion| motion.applied_translation != [0.; 2])
        {
            state.moved_samples += 1;
            record.moved = true;
        }
        if world
            .get::<SpriteAnimationState>(&record.id)
            .is_some_and(|s| s.position_ticks > 0 || s.cycles > 0)
        {
            state.animation_samples += 1;
            record.animated = true;
        }
        if record.queued {
            continue;
        }
        let pulse = world
            .take_timer_observation(record.pulse)
            .ok_or("Missing live pulse")?;
        state.pulse_firings += pulse.pending_firings;
        if pulse.pending_firings > 0 {
            record.requests += pulse.pending_firings;
            let position = world.get::<Transform>(&record.id).unwrap().translation;
            move_navigation2d_to(
                world,
                &record.id,
                [if position[0] > 2. { 1.5 } else { 3.5 }, position[1]],
            )?;
        }
        // Ordinary locomotion policy may repeat an already-selected clip.
        sprite_set_clip(world, &record.id, "walk", false)?;
        let lifetime = world
            .timer(record.lifetime)
            .ok_or("Missing actor deadline")?;
        if lifetime.outcome == TimerOutcome::Completed {
            if world
                .take_timer_observation(record.lifetime)
                .unwrap()
                .pending_firings
                != 1
            {
                return Err("Lifetime did not fire exactly once".into());
            }
            record.queued = true;
            despawn.push(record.id.clone());
        }
    }
    if !despawn.is_empty() {
        let owner = world.entity_lifetime(GRID).unwrap();
        world.defer_entity_batch(
            &owner,
            EntityBatch {
                despawn: despawn.into_iter().collect(),
                ..Default::default()
            },
        )?;
    }
    let receipts: Vec<_> = world.deferred_receipts().cloned().collect();
    for receipt in receipts {
        if receipt.outcome != DeferredOutcome::Applied {
            return Err("Composition destruction failed".into());
        }
        world.take_deferred_receipt(receipt.id);
    }
    *world
        .resource_mut::<State>()
        .ok_or("Missing composition state")? = state;
    Ok(())
}
pub fn builder(count: usize) -> Result<EngineBuilder, String> {
    if !COUNTS.contains(&count) {
        return Err("Require 8, 32 or 64 actors".into());
    }
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(PhysicsNavigation2dPlugin)?;
    builder.add_plugin(DeferredCommandsPlugin)?;
    builder.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "actors".into(),
            pause_policy: PausePolicy::FollowPlayer,
            scale: 1024,
        }],
    })?;
    builder.register_resource(
        STATE,
        State {
            count,
            ..Default::default()
        },
        |_| Ok(()),
    )?;
    builder.add_system(
        SystemDescriptor::new("fixture.composition")
            .before("navigation2d.follow")
            .before("features.sprite_animation")
            .before("physics2d.step"),
        update,
    )?;
    Ok(builder)
}
pub fn engine(count: usize) -> Result<Engine, String> {
    builder(count)?.build(scene(), 19)
}
pub fn observe(run: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}))
}
pub fn validate(run: &Engine, count: usize) -> Result<Value, String> {
    let state = run
        .world()
        .resource::<State>()
        .ok_or("Missing composition state")?;
    if run.tick() != TICKS as u64
        || state.actors.len() != count
        || state.destroyed != count / 2
        || state.pulse_firings != count as u64 / 2 * 7
        || state.arrived_samples == 0
        || state.moved_samples == 0
        || state.animation_samples == 0
        || !run.world().pending_deferred_commands().is_empty()
    {
        return Err(format!(
            "Composition semantic failure at tick {}: {state:?}",
            run.tick()
        ));
    }
    for (index, record) in state.actors.iter().enumerate() {
        let dead = index % 2 == 0;
        if record.dead != dead
            || !record.moved
            || !record.arrived
            || !record.animated
            || record.requests != if dead { 2 } else { 5 }
        {
            return Err(format!(
                "Actor {index} missed composed behavior: {record:?}"
            ));
        }
        if dead {
            if run.world().get::<Transform>(&record.id).is_some()
                || run
                    .world()
                    .get::<NavigationAgentState2d>(&record.id)
                    .is_some()
                || run
                    .world()
                    .get::<SpriteAnimationState>(&record.id)
                    .is_some()
                || run.world().timer(record.pulse).is_some()
                || run.world().timer(record.lifetime).is_some()
            {
                return Err(format!("Destroyed actor {index} retained live state"));
            }
        } else {
            let transform = run
                .world()
                .get::<Transform>(&record.id)
                .ok_or("Missing surviving actor")?;
            let sprite = run
                .world()
                .get::<SpriteAnimationState>(&record.id)
                .ok_or("Missing surviving animation")?;
            let nav = run
                .world()
                .get::<NavigationAgentState2d>(&record.id)
                .ok_or("Missing surviving navigation")?;
            if transform.translation[1] != 1.5 + index as f32
                || !(1.4..=3.6).contains(&transform.translation[0])
                || sprite.position_ticks != TICKS as u32 % 5
                || sprite.cycles != TICKS as u64 / 5
                || !sprite.playing
                || !matches!(
                    nav.status,
                    NavigationStatus2d::Following | NavigationStatus2d::Arrived
                )
                || run
                    .world()
                    .timer(record.pulse)
                    .ok_or("Missing survivor pulse")?
                    .pending_firings
                    != 0
                || run
                    .world()
                    .timer(record.lifetime)
                    .ok_or("Missing survivor lifetime")?
                    .outcome
                    != TimerOutcome::Active
            {
                return Err(format!("Surviving actor {index} has invalid final state"));
            }
        }
    }
    Ok(
        json!({"spawned":count,"destroyed":state.destroyed,"pulse_firings":state.pulse_firings,
        "arrived_samples":state.arrived_samples,"moved_samples":state.moved_samples,"animation_samples":state.animation_samples}),
    )
}
pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    for count in COUNTS {
        let mut run = engine(count)?;
        let mut samples = Vec::new();
        let mut restore_points = Vec::new();
        for index in 0..TICKS {
            run.step(InputState::default())?;
            samples.push(observe(&run)?);
            if [1, 12, 33, 34, 60].contains(&(index + 1)) {
                let saved =
                    serde_json::from_value(json!(run.checkpoint()?)).map_err(|e| e.to_string())?;
                let restored = builder(count)?.restore_checkpoint(scene(), saved)?;
                if observe(&restored)? != observe(&run)? {
                    return Err("Composition restore changed complete state".into());
                }
                restore_points.push(index + 1);
            }
        }
        for &point in &restore_points {
            let saved = serde_json::from_value(samples[point - 1]["checkpoint"].clone())
                .map_err(|e| e.to_string())?;
            let mut restored = builder(count)?.restore_checkpoint(scene(), saved)?;
            for expected in &samples[point..] {
                restored.step(InputState::default())?;
                if &observe(&restored)? != expected {
                    return Err(format!(
                        "Composition continuation differs after restore tick {point}"
                    ));
                }
            }
        }
        trials.push(json!({"actors":count,"assertions":validate(&run,count)?,"restore_points":restore_points,"samples":samples}));
    }
    Ok(json!({"passed":true,"ticks":TICKS,"trials":trials}))
}
