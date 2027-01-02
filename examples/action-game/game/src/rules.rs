//! Input, combat and mission progression. Every decision runs at the fixed tick.
use crate::{CAMERA, Drone, PLAYER, Phase, Relay, SignalState};
use engine_core::{EngineWorld, TickContext, Transform};
use engine_physics::CharacterMotor;
use glam::{Mat4, Quat, Vec3};

const RELAY_RANGE: f32 = 2.2;
const EXTRACTION_RANGE: f32 = 2.5;
const PULSE_COST: u32 = 15;
const FALL_MESSAGE: &str = "Lost footing. Returned to the last relay.";
const HIT_MESSAGE: &str = "Drone strike. Pulse with F or sprint away.";

pub fn position(world: &EngineWorld, id: &str) -> Result<Vec3, String> {
    Ok(origin(world.world_matrix(id)?))
}

/// The same position for checked systems, which read the matrix themselves.
pub(crate) fn origin(matrix: Mat4) -> Vec3 {
    matrix.transform_point3(Vec3::ZERO)
}

/// Positions in mission state are world coordinates; entity transforms are local.
pub(crate) fn set_world_position(
    world: &mut EngineWorld,
    id: &str,
    position: Vec3,
) -> Result<(), String> {
    let local = if let Some(parent) = world.parent(id) {
        world
            .world_matrix(parent)?
            .inverse()
            .transform_point3(position)
    } else {
        position
    };
    if !local.is_finite() {
        return Err("Mission world position cannot be represented under this parent".into());
    }
    world
        .get_mut::<Transform>(id)
        .ok_or("Missing mission transform")?
        .translation = local.to_array();
    Ok(())
}

fn home_position(world: &EngineWorld, id: &str, local: [f32; 3]) -> Result<Vec3, String> {
    let local = Vec3::from_array(local);
    Ok(if let Some(parent) = world.parent(id) {
        world.world_matrix(parent)?.transform_point3(local)
    } else {
        local
    })
}

fn reset(world: &mut EngineWorld) -> Result<(), String> {
    let initial = world
        .resource::<SignalState>()
        .ok_or("Missing mission state")?;
    let spawn = initial.spawn;
    let initial_relays = initial.initial_relays.clone();
    let relay_count = initial_relays.len() as u32;
    *world
        .resource_mut::<SignalState>()
        .ok_or("Missing mission state")? = SignalState {
        restart_held: true,
        spawn,
        respawn: spawn,
        relays: relay_count,
        initial_relays: initial_relays.clone(),
        objective: format!("RELAYS {relay_count} / 3   ·   DRONES 0 / 4"),
        ..Default::default()
    };
    set_world_position(world, PLAYER, Vec3::from_array(spawn))?;
    world.mark_presentation_discontinuity();
    world.insert(PLAYER, CharacterMotor::default())?;
    crate::animation::reset(world)?;
    for id in world.query::<Relay>() {
        world.get_mut::<Relay>(&id).unwrap().activated = initial_relays.contains(&id);
    }
    let roster = world
        .resource::<crate::DroneRoster>()
        .ok_or("Missing drone roster")?
        .clone();
    for id in roster.roots() {
        if world.contains(&id) {
            world.despawn(&id)?;
        }
    }
    // A saved child might have been reparented during play. Remove its old ID before
    // inserting the complete group, including mutually referencing rigs and joints.
    for id in roster.entities.keys() {
        if world.contains(id) {
            world.despawn(id)?;
        }
    }
    world.spawn_batch(roster.entities)?;
    world.emit("signal.restarted", PLAYER, None, "Mission restarted");
    Ok(())
}

fn camera_yaw(world: &EngineWorld) -> Result<f32, String> {
    Ok(engine_features::follow_camera_view(world)?
        .map(|camera| camera.yaw)
        .unwrap_or_else(|| {
            world
                .get::<engine_features::FollowCamera>(CAMERA)
                .map(|camera| camera.yaw)
                .unwrap_or(0.)
        }))
}

/// Movement is camera-relative; controller input remains a world-space planar velocity.
pub fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if world.get::<CharacterMotor>(PLAYER).is_none() {
        return Ok(());
    }
    let restart = context.input.action("restart") > 0.5;
    if restart && !world.resource::<SignalState>().unwrap().restart_held {
        reset(world)?;
        return Ok(());
    }
    let mut state = world.resource::<SignalState>().unwrap().clone();
    // Teleports are admitted before physics, so a completed tick's transforms,
    // cached body poses and checkpoints always describe the same physical world.
    if state.respawn_pending {
        set_world_position(world, PLAYER, Vec3::from_array(state.respawn))?;
        world.mark_presentation_discontinuity();
        world.insert(PLAYER, CharacterMotor::default())?;
        state.respawn_pending = false;
    }
    state.restart_held = restart;
    state.pulse_ticks = state.pulse_ticks.saturating_sub(1);
    state.pulse_cooldown = state.pulse_cooldown.saturating_sub(1);
    state.invulnerable_ticks = state.invulnerable_ticks.saturating_sub(1);
    let mut motor = world.get::<CharacterMotor>(PLAYER).unwrap().clone();
    let active = state.phase == Phase::Playing;
    let mut direction = Vec3::new(
        context.input.action("move_x"),
        0.,
        context.input.action("move_z"),
    );
    if direction.length_squared() > 1. {
        direction = direction.normalize();
    }
    direction = Quat::from_rotation_y(camera_yaw(world)?) * direction;
    let moving = active && direction.length_squared() > 0.0001;
    let sprint = moving && context.input.action("sprint") > 0.5 && state.stamina > 0;
    if sprint {
        state.stamina -= 1;
    } else if context.tick.is_multiple_of(2) {
        state.stamina = (state.stamina + 1).min(100);
    }
    if !active {
        direction = Vec3::ZERO;
    }
    let speed = if sprint { 9. } else { 5. };
    motor.desired_velocity = [direction.x * speed, direction.z * speed];
    let jump = context.input.action("jump") > 0.5;
    motor.jump = active && jump && !state.jump_held;
    if motor.jump && motor.grounded {
        state.jumps = state.jumps.saturating_add(1);
        world.emit("signal.jumped", PLAYER, None, "Grounded jump");
    }
    if moving {
        state.facing = libm::atan2f(direction.x, direction.z);
    }
    state.jump_held = jump;
    let attack = context.input.action("attack") > 0.5;
    if active
        && attack
        && !state.attack_held
        && state.pulse_cooldown == 0
        && state.stamina >= PULSE_COST
    {
        state.stamina -= PULSE_COST;
        state.pulse_cooldown = 45;
        state.pulse_ticks = 12;
        state.attacks = state.attacks.saturating_add(1);
        let center = position(world, PLAYER)?;
        for id in world.query::<Drone>() {
            let impact = position(world, &id)?;
            let distance = impact.distance(center);
            let mut drone = world.get::<Drone>(&id).unwrap().clone();
            if drone.health > 0 && distance < 3.2 {
                drone.health -= 1;
                drone.cooldown = 60;
                crate::effects::pulse_impact(world, impact.to_array())?;
                if drone.health == 0 {
                    state.kills += 1;
                    world.despawn(&id)?;
                } else {
                    world.insert(&id, drone)?;
                }
                world.emit("signal.pulse_hit", PLAYER, Some(&id), "Pulse damaged drone");
            }
        }
    }
    state.attack_held = attack;
    world.insert(PLAYER, motor)?;
    let player_position = position(world, PLAYER)?;
    for id in world.query::<Drone>() {
        // Opted-in sentinels have exactly one movement writer: the engine
        // navigation follower. Legacy partial scenes retain their old behavior.
        if world
            .get::<crate::navigation::DroneNavigation>(&id)
            .is_some()
        {
            continue;
        }
        let drone = world.get::<Drone>(&id).unwrap();
        let current = position(world, &id)?;
        let difference = player_position - current;
        let pursuing = active && drone.health > 0 && difference.length() < 9.;
        let destination = if pursuing {
            player_position
        } else {
            home_position(world, &id, drone.home)?
        };
        let planar = Vec3::new(destination.x - current.x, 0., destination.z - current.z);
        let velocity = if drone.health == 0 || !active || planar.length() < 0.75 {
            Vec3::ZERO
        } else {
            planar.normalize() * if pursuing { 2.5 } else { 1.5 }
        };
        let mut motor = world
            .get::<CharacterMotor>(&id)
            .ok_or("Drone missing motor")?
            .clone();
        motor.desired_velocity = [velocity.x, velocity.z];
        motor.jump = false;
        world.insert(&id, motor)?;
    }
    *world.resource_mut::<SignalState>().unwrap() = state;
    Ok(())
}

fn damage(world: &mut EngineWorld, state: &mut SignalState, amount: u32, reason: &str) {
    state.health = state.health.saturating_sub(amount);
    state.damage_taken = state.damage_taken.saturating_add(amount);
    state.invulnerable_ticks = 90;
    state.status = reason.into();
    world.emit("signal.damaged", PLAYER, None, reason);
    if state.health == 0 {
        state.phase = Phase::Defeat;
        state.status = "SIGNAL LOST. Press R to try again.".into();
    }
}

/// Derived from the same post-physics positions and gates used by interaction.
/// A bearing points to a target, without promising an unobstructed route.
pub(crate) enum Guidance {
    NoMission,
    Approach {
        target: &'static str,
        relative: Vec3,
    },
    Restore,
    Clear(u32),
    Extract,
}

impl Guidance {
    fn actionable(&self) -> bool {
        matches!(self, Self::Restore | Self::Extract)
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::NoMission => String::new(),
            Self::Restore => "[C / Y] Restore relay + set checkpoint".into(),
            Self::Extract => "[C / Y] Extract and secure sector".into(),
            Self::Clear(1) => "Relays online. Clear the last sentinel.".into(),
            Self::Clear(count) => format!("Relays online. Clear {count} remaining sentinels."),
            Self::Approach { target, relative } => {
                let direction = if relative.y.abs() > relative.x.abs().max(relative.z.abs()) {
                    if relative.y > 0. { "above" } else { "below" }
                } else if relative.x.abs() > relative.z.abs() {
                    if relative.x > 0. { "right" } else { "left" }
                } else if relative.z > 0. {
                    "behind"
                } else {
                    "ahead"
                };
                format!("{target}  ·  {direction}  ·  {:.0} m", relative.length())
            }
        }
    }
}

pub(crate) fn guidance(
    world: &EngineWorld,
    state: &SignalState,
    player: Vec3,
) -> Result<Guidance, String> {
    let (target, offset) = if state.relays < 3 {
        let mut nearest: Option<Vec3> = None;
        for (id, relay) in world.iter::<Relay>() {
            if !relay.activated {
                let delta = position(world, id)? - player;
                if delta.length() < RELAY_RANGE {
                    return Ok(Guidance::Restore);
                }
                if nearest.is_none_or(|best| delta.length_squared() < best.length_squared()) {
                    nearest = Some(delta);
                }
            }
        }
        let Some(delta) = nearest else {
            return Ok(Guidance::NoMission);
        };
        ("Amber relay", delta)
    } else {
        let remaining = crate::campaign::required_kills(world).saturating_sub(state.kills);
        if remaining > 0 {
            return Ok(Guidance::Clear(remaining));
        }
        let delta = Vec3::from(crate::campaign::extraction(world)) - player;
        if delta.length() < EXTRACTION_RANGE {
            return Ok(Guidance::Extract);
        }
        ("Extraction", delta)
    };
    Ok(Guidance::Approach {
        target,
        relative: Quat::from_rotation_y(-camera_yaw(world)?) * offset,
    })
}

/// Relay checkpoints retain progress after falls; defeat and restart are explicit states.
pub fn mission(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if world.get::<CharacterMotor>(PLAYER).is_none() {
        return Ok(());
    }
    let mut state = world.resource::<SignalState>().unwrap().clone();
    if state.phase != Phase::Playing {
        return Ok(());
    }
    state.elapsed_ticks = state
        .elapsed_ticks
        .saturating_add(1)
        .min(engine_core::MAX_TICK);
    let player_position = position(world, PLAYER)?;
    if player_position.y < -5. {
        damage(world, &mut state, 25, FALL_MESSAGE);
        state.respawn_pending = state.phase == Phase::Playing;
    }
    for id in world.query::<Drone>() {
        let mut drone = world.get::<Drone>(&id).unwrap().clone();
        drone.cooldown = drone.cooldown.saturating_sub(1);
        if drone.health > 0
            && state.invulnerable_ticks == 0
            && drone.cooldown == 0
            && position(world, &id)?.distance(player_position) < 1.45
        {
            damage(world, &mut state, 15, HIT_MESSAGE);
            drone.cooldown = 90;
        }
        world.insert(&id, drone)?;
    }
    let interacting = context.input.action("interact") > 0.5;
    if state.phase == Phase::Playing && interacting {
        for id in world.query::<Relay>() {
            let mut relay = world.get::<Relay>(&id).unwrap().clone();
            if !relay.activated && position(world, &id)?.distance(player_position) < RELAY_RANGE {
                relay.activated = true;
                state.relays += 1;
                state.health = (state.health + 25).min(100);
                state.respawn = player_position.to_array();
                world.insert(&id, relay)?;
                crate::effects::relay_restored(world, position(world, &id)?.to_array())?;
                world.emit(
                    "signal.relay_restored",
                    &id,
                    Some(PLAYER),
                    "Checkpoint activated",
                );
                if world
                    .get::<engine_features::AudioMixer>(crate::audio::MIXER)
                    .is_none()
                {
                    engine_features::play_audio(world, crate::SOUND)?;
                }
            }
        }
    }
    if state.phase == Phase::Playing {
        let guidance = guidance(world, &state, player_position)?;
        if interacting && matches!(guidance, Guidance::Extract) {
            state.phase = Phase::Complete;
            state.status = "SIGNAL RESTORED. Sector secured. Press R to run again.".into();
            world.emit(
                "signal.completed",
                PLAYER,
                None,
                "Mission extraction complete",
            );
        } else {
            // Keep damage feedback for half a second, but never retain an
            // interaction prompt once the player leaves its range.
            let showing_damage = state.invulnerable_ticks > 60
                && matches!(state.status.as_str(), HIT_MESSAGE | FALL_MESSAGE);
            if !showing_damage || guidance.actionable() {
                state.status = guidance.message();
            }
        }
    }
    let pulse = match state.pulse_cooldown {
        1.. => "CHARGING",
        _ if state.stamina < PULSE_COST => "LOW ENERGY",
        _ if state.attack_held => "RELEASE",
        _ => "READY",
    };
    state.vitals = format!(
        "HP {:03}   EN {:03}   PULSE {pulse}",
        state.health, state.stamina
    );
    state.objective = format!(
        "RELAYS {} / 3   ·   DRONES {} / 4",
        state.relays, state.kills
    );
    *world.resource_mut::<SignalState>().unwrap() = state;
    Ok(())
}
