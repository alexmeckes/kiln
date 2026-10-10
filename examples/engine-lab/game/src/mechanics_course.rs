//! Course-specific attack rules. Reusable collision geometry and queries live in
//! engine_physics2d; hits never depend on renderer picking or device callbacks.
use crate::platform_course::{PlatformRider, RIDER};
use engine_core::{
    Component, EngineBuilder, EngineWorld, Sprite, SystemDescriptor, TickContext, Transform,
};
use engine_model::{Diagnostic, Scene};
use engine_physics2d::{
    BodyKind2d, Collider2d, ConvexShape2d, MAX_OVERLAP_RESULTS2D, OverlapQuery2d, QueryFilter2d,
    RigidBody2d, ShapeCastQuery2d, ShapeQuery2d, overlap, shape_cast,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const TARGET: &str = "lab.mechanics_target@1";
pub const BOLT: &str = "lab.mechanics_bolt@1";
pub const STATE: &str = "lab.mechanics_course@1";

pub const WORLD_GROUP: u32 = 1;
pub const PROJECTILE_TARGET_GROUP: u32 = 2;
pub const MELEE_TARGET_GROUP: u32 = 4;
pub const ATTACK_QUERY_GROUP: u32 = 8;
const MAX_HITS: u32 = 1_000_000;
const MAX_TARGETS: usize = 16;
const BOLT_LIFETIME: u32 = 120;
const BOLT_SPEED: f32 = 60.;
const BOLT_DIAMETER: f32 = 0.14;
const BOLT_POSITION_BOUND: f32 = 1000.;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Projectile,
    Melee,
}
impl TargetKind {
    fn collision_group(self) -> u32 {
        match self {
            Self::Projectile => PROJECTILE_TARGET_GROUP,
            Self::Melee => MELEE_TARGET_GROUP,
        }
    }
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MechanicsTarget {
    pub kind: TargetKind,
    #[serde(default)]
    pub hits: u32,
}

/// One visual follows the game-owned swept bolt. It has no physical authority.
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MechanicsBolt {}

/// Held inputs, active projectile motion and counters survive exact checkpoint
/// restore. A new fire edge replaces the one active bolt; holding does not repeat.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MechanicsState {
    pub fire_held: bool,
    pub melee_held: bool,
    pub restart_held: bool,
    pub direction: f32,
    pub bolt_position: [f32; 2],
    pub bolt_direction: f32,
    pub bolt_ticks: u32,
    pub shots: u32,
    pub projectile_hits: u32,
    pub melee_hits: u32,
    pub readout: String,
}
impl Default for MechanicsState {
    fn default() -> Self {
        Self {
            fire_held: false,
            melee_held: false,
            restart_held: false,
            direction: 1.,
            bolt_position: [0.; 2],
            bolt_direction: 1.,
            bolt_ticks: 0,
            shots: 0,
            projectile_hits: 0,
            melee_hits: 0,
            readout: String::new(),
        }
    }
}

fn validate_state(state: &MechanicsState) -> Result<(), String> {
    if state.bolt_ticks <= BOLT_LIFETIME
        && [state.shots, state.projectile_hits, state.melee_hits]
            .iter()
            .all(|count| *count <= MAX_HITS)
        && state.readout.len() <= 512
        && [state.direction, state.bolt_direction]
            .iter()
            .all(|value| *value == 1. || *value == -1.)
        && state
            .bolt_position
            .iter()
            .all(|value| value.is_finite() && value.abs() <= BOLT_POSITION_BOUND)
    {
        Ok(())
    } else {
        Err("Mechanics course state exceeds its counters or finite projectile bounds".into())
    }
}

fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut targets = 0;
    let mut bolts = 0;
    let mut riders = 0;
    for (id, entity) in &scene.entities {
        riders += usize::from(entity.components.contains_key(RIDER));
        if let Some(value) = entity.components.get(TARGET) {
            targets += 1;
            let target = serde_json::from_value::<MechanicsTarget>(value.clone());
            let collider = entity
                .components
                .get(engine_physics2d::COLLIDER2D)
                .and_then(|value| serde_json::from_value::<Collider2d>(value.clone()).ok());
            let body = entity
                .components
                .get(engine_physics2d::RIGID_BODY2D)
                .and_then(|value| serde_json::from_value::<RigidBody2d>(value.clone()).ok());
            if let Ok(target) = target
                && (!collider.is_some_and(|collider| {
                    collider.sensor
                        && collider.memberships == target.kind.collision_group()
                        && collider.filter & ATTACK_QUERY_GROUP != 0
                }) || !body.is_some_and(|body| body.kind == BodyKind2d::Fixed))
            {
                diagnostics.push(Diagnostic::new("mechanics_target_collision",
                    format!("/entities/{id}/components/{TARGET}"),
                    "Course targets require a fixed sensor, membership 2 for projectile or 4 for melee, and a filter admitting attack group 8"));
            }
        }
        if entity.components.contains_key(BOLT) {
            bolts += 1;
            if entity.parent.is_some()
                || [
                    engine_physics2d::RIGID_BODY2D,
                    engine_physics2d::COLLIDER2D,
                    "engine.rigid_body@1",
                    "engine.body@1",
                    "engine.animation@1",
                    "engine.joint@1",
                    TARGET,
                    RIDER,
                ]
                .iter()
                .any(|name| entity.components.contains_key(*name))
            {
                diagnostics.push(Diagnostic::new("mechanics_bolt_authority",
                    format!("/entities/{id}/components/{BOLT}"),
                    "Bolt visuals require a root-space pose without physics, animation, rig, target or rider authority"));
            }
        }
    }
    if targets > MAX_TARGETS
        || bolts > 1
        || (targets > 0 && (riders != 1 || bolts != 1))
        || (bolts > 0 && (targets == 0 || riders != 1))
    {
        diagnostics.push(Diagnostic::new(
            "mechanics_course_capacity",
            "/entities",
            "Mechanics courses require one rider, one bolt visual and 1..16 targets",
        ));
    }
    diagnostics
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<MechanicsTarget>(TARGET, json!({
        "description":"Fixed sensor target; projectile membership 2 or melee membership 4, filter admits attack group 8. Hits reset with the restart edge.",
        "requires":["engine.collider2d@1","engine.rigid_body2d@1","engine.transform3d@1"],
        "fields":{"kind":{"enum":["projectile","melee"]},"hits":{"type":"integer","minimum":0,"maximum":MAX_HITS,"default":0}}
    }), |target| if target.hits <= MAX_HITS { Ok(()) } else { Err("Target hit count exceeds course bound".into()) })?;
    builder.register_component::<MechanicsBolt>(BOLT, json!({
        "description":"Single nonphysical root-space visual for the course's active swept bolt.",
        "requires":["engine.sprite@1","engine.transform3d@1"],"fields":{}
    }), |_| Ok(()))?;
    builder.register_resource(STATE, MechanicsState::default(), validate_state)?;
    builder
        .model_registry_mut()
        .register_scene_validator("lab.mechanics.scene@1", validate_scene)?;
    builder.register_action(
        "lab.mechanics_fire",
        "Fire a swept projectile on a button press",
        0.,
        1.,
    )?;
    builder.register_action(
        "lab.mechanics_melee",
        "Check a short melee volume on a button press",
        0.,
        1.,
    )?;
    builder.add_system(
        SystemDescriptor::new("lab.mechanics")
            .after("physics2d.step")
            .after("lab.platform_readout")
            .before("features.ui")
            .reads(RIDER)
            .reads(BOLT)
            .reads("engine.physics2d.state@1")
            .writes(TARGET)
            .writes(STATE)
            .writes("engine.transform3d@1")
            .writes("engine.sprite@1"),
        update,
    )?;
    Ok(())
}

fn attack_filter(rider: &str, targets: u32) -> QueryFilter2d {
    QueryFilter2d {
        include_sensors: true,
        memberships: ATTACK_QUERY_GROUP,
        filter: targets,
        excluded_entities: vec![rider.into()],
    }
}

fn record_hit(world: &mut EngineWorld, id: &str, kind: TargetKind) -> Result<bool, String> {
    let Some(target) = world.get::<MechanicsTarget>(id) else {
        return Ok(false);
    };
    if target.kind != kind {
        return Ok(false);
    }
    let mut target = target.clone();
    target.hits = target.hits.saturating_add(1).min(MAX_HITS);
    world.insert(id, target)?;
    let message = match kind {
        TargetKind::Projectile => "Swept projectile hit",
        TargetKind::Melee => "Melee overlap hit",
    };
    world.emit("lab.mechanics.hit", id, None, message);
    Ok(true)
}

fn advance_bolt(
    world: &mut EngineWorld,
    rider: &str,
    state: &mut MechanicsState,
    dt: f32,
) -> Result<(), String> {
    if state.bolt_ticks == 0 {
        return Ok(());
    }
    let distance = BOLT_SPEED * dt;
    let contact = shape_cast(
        world,
        &ShapeCastQuery2d {
            query: ShapeQuery2d {
                shape: ConvexShape2d::Circle {
                    diameter: BOLT_DIAMETER,
                },
                position: state.bolt_position,
                filter: attack_filter(rider, WORLD_GROUP | PROJECTILE_TARGET_GROUP),
                ..Default::default()
            },
            direction: [state.bolt_direction, 0.],
            max_distance: distance,
        },
    )?;
    // Sweep the complete tick displacement: a thin target between the start and
    // end positions must stop the bolt even when neither endpoint overlaps it.
    let travel = contact.as_ref().map_or(distance, |hit| hit.distance);
    state.bolt_position[0] += state.bolt_direction * travel;
    if let Some(contact) = contact {
        state.bolt_ticks = 0;
        if record_hit(world, &contact.entity_id, TargetKind::Projectile)? {
            state.projectile_hits = state.projectile_hits.saturating_add(1).min(MAX_HITS);
        }
    } else {
        state.bolt_ticks -= 1;
    }
    if state.bolt_position[0].abs() > BOLT_POSITION_BOUND {
        state.bolt_position[0] =
            state.bolt_position[0].clamp(-BOLT_POSITION_BOUND, BOLT_POSITION_BOUND);
        state.bolt_ticks = 0;
    }
    Ok(())
}

fn melee_attack(
    world: &mut EngineWorld,
    rider: &str,
    position: [f32; 3],
    state: &mut MechanicsState,
) -> Result<(), String> {
    let contacts = overlap(
        world,
        &OverlapQuery2d {
            query: ShapeQuery2d {
                shape: ConvexShape2d::Box { size: [1.6, 1.4] },
                position: [position[0] + state.direction * 0.9, position[1]],
                filter: attack_filter(rider, MELEE_TARGET_GROUP),
                ..Default::default()
            },
            limit: MAX_OVERLAP_RESULTS2D,
        },
    )?;
    if contacts.truncated {
        return Err("Mechanics melee query exceeds its complete-result budget".into());
    }
    for id in contacts.entity_ids {
        if record_hit(world, &id, TargetKind::Melee)? {
            state.melee_hits = state.melee_hits.saturating_add(1).min(MAX_HITS);
        }
    }
    Ok(())
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let targets = world.query::<MechanicsTarget>();
    if targets.is_empty() {
        return Ok(());
    }
    let rider = world
        .query::<PlatformRider>()
        .into_iter()
        .next()
        .ok_or("Mechanics course needs a rider")?;
    let position = world
        .get::<Transform>(&rider)
        .ok_or("Mechanics rider needs a pose")?
        .translation;
    let fire = context.input.action("lab.mechanics_fire") > 0.;
    let melee = context.input.action("lab.mechanics_melee") > 0.;
    let restart = context.input.action("lab.platform_restart") > 0.;
    let mut state = world
        .resource::<MechanicsState>()
        .ok_or("Missing mechanics course state")?
        .clone();
    let restart_pressed = restart && !state.restart_held;
    if restart_pressed {
        state = MechanicsState::default();
        for id in targets {
            world.get_mut::<MechanicsTarget>(&id).unwrap().hits = 0;
        }
    }
    let movement = context.input.action("lab.platform_move");
    if movement != 0. {
        state.direction = movement.signum();
    }
    // A restart cancels the active bolt and consumes held attack samples. It must
    // not invent a new attack edge, including when restored while keys are held.
    if !restart_pressed {
        if fire && !state.fire_held {
            state.bolt_position = [position[0], position[1]];
            state.bolt_direction = state.direction;
            state.bolt_ticks = BOLT_LIFETIME;
            state.shots = state.shots.saturating_add(1).min(MAX_HITS);
        }
        advance_bolt(world, &rider, &mut state, context.dt)?;
        if melee && !state.melee_held {
            melee_attack(world, &rider, position, &mut state)?;
        }
    }
    state.fire_held = fire;
    state.melee_held = melee;
    state.restart_held = restart;
    state.readout = format!(
        "Swept bolts: {} hits / {} shots  ·  Melee: {} hits  ·  Walk, jump and drop through the course",
        state.projectile_hits, state.shots, state.melee_hits
    );
    for id in world.query::<MechanicsBolt>() {
        let pose = world
            .get_mut::<Transform>(&id)
            .ok_or("Bolt visual needs a transform")?;
        pose.translation[0] = state.bolt_position[0];
        pose.translation[1] = state.bolt_position[1];
        world
            .get_mut::<Sprite>(&id)
            .ok_or("Bolt visual needs a sprite")?
            .tint[3] = if state.bolt_ticks > 0 { 1. } else { 0. };
    }
    *world.resource_mut::<MechanicsState>().unwrap() = state;
    Ok(())
}
