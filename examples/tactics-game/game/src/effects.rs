//! Presentation responses to existing combat and between-mission restoration.
use engine_core::EngineWorld;
use engine_features::{GridCell, ParticleEmitter, emit_particles};

pub const IMPACT: &str = "20000000-0000-4000-8000-000000000990";
pub const RESTORATION: &str = "20000000-0000-4000-8000-000000000991";

fn burst(world: &mut EngineWorld, emitter: &str, count: u32, cell: GridCell) -> Result<(), String> {
    if world.get::<ParticleEmitter>(emitter).is_some() {
        let [x, y] = crate::world_point(cell);
        emit_particles(world, emitter, count, Some([x, y, 0.4]))?;
    }
    Ok(())
}

pub fn attack(world: &mut EngineWorld, cell: GridCell) -> Result<(), String> {
    burst(world, IMPACT, 18, cell)
}

pub fn restored(world: &mut EngineWorld, cell: GridCell) -> Result<(), String> {
    burst(world, RESTORATION, 32, cell)
}
