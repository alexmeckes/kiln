//! Game-owned effect triggers. Particle simulation and rendering stay in the SDK.
use engine_core::system_access::{ENTITIES, SystemWorld};
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{PARTICLE_EMITTER, PARTICLE_STATE, ParticleEmitter, emit_particles};
use engine_physics::{CHARACTER_MOTOR, CharacterMotor, PHYSICS_STATE, RIGID_BODY};

use crate::{PLAYER, Phase, SignalState};

pub const PULSE: &str = "30000000-0000-4000-8000-000000000990";
pub const DUST: &str = "30000000-0000-4000-8000-000000000991";
pub const RELAY: &str = "30000000-0000-4000-8000-000000000992";

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.add_checked_system(
        SystemDescriptor::new("signal.effects")
            .after("signal.mission")
            .after("physics.step")
            .before("features.particles")
            .reads(ENTITIES)
            .reads(crate::STATE)
            .reads(CHARACTER_MOTOR)
            .reads("engine.transform3d@1")
            .reads(RIGID_BODY)
            .reads(PHYSICS_STATE)
            .reads(PARTICLE_EMITTER)
            .writes(PARTICLE_STATE),
        movement_dust,
    )?;
    Ok(())
}

/// Optional emitters keep partial scenes useful. Their presence never determines
/// whether an attack damages a drone or a relay restores the player.
fn burst(world: &mut EngineWorld, emitter: &str, count: u32, at: [f32; 3]) -> Result<(), String> {
    if world.get::<ParticleEmitter>(emitter).is_some() {
        emit_particles(world, emitter, count, Some(at))?;
    }
    Ok(())
}

pub fn pulse_impact(world: &mut EngineWorld, at: [f32; 3]) -> Result<(), String> {
    burst(world, PULSE, 24, at)
}

pub fn relay_restored(world: &mut EngineWorld, at: [f32; 3]) -> Result<(), String> {
    burst(world, RELAY, 48, at)
}

fn movement_dust(world: &mut SystemWorld<'_>, context: &TickContext) -> Result<(), String> {
    // Use actual resolved movement, so held movement against a wall or in the
    // air cannot create footsteps. Fixed cadence is deterministic checkpoint state.
    let moving = world.get::<CharacterMotor>(PLAYER)?.is_some_and(|motor| {
        motor.grounded
            && motor.applied_velocity[0] * motor.applied_velocity[0]
                + motor.applied_velocity[2] * motor.applied_velocity[2]
                > 0.25
    });
    let active = world
        .resource::<SignalState>()?
        .is_some_and(|state| state.phase == Phase::Playing);
    if active && moving && context.tick.is_multiple_of(12) {
        let position = engine_physics::navigation_agent_foot(world, PLAYER)?;
        if world.get::<ParticleEmitter>(DUST)?.is_some() {
            emit_particles(world, DUST, 5, Some(position))?;
        }
    }
    Ok(())
}
