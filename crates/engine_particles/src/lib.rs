//! Bounded deterministic CPU particles, GPU compute-particle clocks, and ribbon trails.
#![forbid(unsafe_code)]

use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};

pub mod gpu_particles;
pub mod particles;
pub mod trails;

pub use particles::*;
pub use trails::*;

/// Shared planar/3D query dimension used by particle collision and perception sensors.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PerceptionDimension {
    Xy,
    #[default]
    Xyz,
}

pub(crate) mod parallel {
    pub use engine_model::parallel::{for_each_chunk_mut, try_for_each_chunk_mut, worker_count};
}

pub(crate) fn asset_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

type SourceHashEntry<K> = (Box<K>, String);

pub(crate) struct SourceHashCache<K> {
    entries: std::sync::OnceLock<std::sync::Mutex<Vec<SourceHashEntry<K>>>>,
}

impl<K> SourceHashCache<K> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn get_or_compute<Q: ?Sized>(
        &self,
        key: &Q,
        matches: impl Fn(&K, &Q) -> bool,
        to_owned: impl FnOnce(&Q) -> K,
        compute: impl FnOnce(&Q) -> Result<String, String>,
    ) -> Result<String, String> {
        const CAPACITY: usize = 64;
        let cache = self
            .entries
            .get_or_init(|| std::sync::Mutex::new(Vec::new()));
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
                let last = entries.len() - 1;
                if pos != last {
                    let entry = entries.remove(pos);
                    entries.push(entry);
                }
                return Ok(entries[last].1.clone());
            }
        }
        let hash = compute(key)?;
        let owned = Box::new(to_owned(key));
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
            let last = entries.len() - 1;
            if pos != last {
                let entry = entries.remove(pos);
                entries.push(entry);
            }
            return Ok(entries[last].1.clone());
        }
        if entries.len() == CAPACITY {
            entries.remove(0);
        }
        entries.push((owned, hash.clone()));
        Ok(hash)
    }

    pub(crate) fn matches_hash<Q: ?Sized>(
        &self,
        key: &Q,
        expected: &str,
        matches: impl Fn(&K, &Q) -> bool,
        to_owned: impl FnOnce(&Q) -> K,
        compute: impl FnOnce(&Q) -> Result<String, String>,
    ) -> Result<bool, String> {
        const CAPACITY: usize = 64;
        let cache = self
            .entries
            .get_or_init(|| std::sync::Mutex::new(Vec::new()));
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
                let last = entries.len() - 1;
                if pos != last {
                    let entry = entries.remove(pos);
                    entries.push(entry);
                }
                return Ok(entries[last].1 == expected);
            }
        }
        let hash = compute(key)?;
        let eq = hash == expected;
        let owned = Box::new(to_owned(key));
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
            let last = entries.len() - 1;
            if pos != last {
                let entry = entries.remove(pos);
                entries.push(entry);
            }
            return Ok(entries[last].1 == expected);
        }
        if entries.len() == CAPACITY {
            entries.remove(0);
        }
        entries.push((owned, hash));
        Ok(eq)
    }
}

/// Authored particle, GPU-particle, and trail declarations/validators without ticking systems.
pub struct ParticlesTypesPlugin;

impl Plugin for ParticlesTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        particles::register(builder)?;
        gpu_particles::register(builder)?;
        trails::register(builder)?;
        let registry = builder.model_registry_mut();
        registry.declare_builtin_scene_validator_reads(
            "engine.particles.scene@1",
            &[],
            &[(&[PARTICLE_EMITTER, PARTICLE_STATE], &[PARTICLE_EMITTER])],
            Some(&[PARTICLE_EMITTER, PARTICLE_STATE]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.trails.scene@1",
            &[],
            &[
                (&[PARTICLE_EMITTER], &[PARTICLE_EMITTER]),
                (&[TRAIL_EMITTER, TRAIL_STATE], &[TRAIL_EMITTER, TRAIL_STATE]),
            ],
            Some(&[TRAIL_EMITTER, TRAIL_STATE, PARTICLE_EMITTER]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.gpu_particles.scene@1",
            &[
                gpu_particles::GPU_PARTICLE_EMITTER,
                gpu_particles::GPU_PARTICLE_STATE,
            ],
            &[],
            None,
        )?;
        Ok(())
    }
}

/// Standalone particle, GPU-particle, and trail runtime plugin used by isolated previews and tests.
pub struct ParticlesPlugin;

impl Plugin for ParticlesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.add_plugin(ParticlesTypesPlugin)?;
        builder.add_startup_system(
            SystemDescriptor::new("particles.init")
                .writes(PARTICLE_STATE)
                .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE)
                .writes(TRAIL_STATE),
            initialize_all,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.particles")
                .reads(PARTICLE_EMITTER)
                .reads(engine_model::TRANSFORM)
                .writes(PARTICLE_STATE),
            particles::update,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.gpu_particles")
                .after("features.particles")
                .reads(engine_core::system_access::ENTITIES)
                .reads(engine_model::gpu_particles::GPU_PARTICLE_EMITTER)
                .reads(engine_model::TRANSFORM)
                .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE),
            |w, _| {
                w.has_component_type::<gpu_particles::GpuParticleEmitter>()
                    || w.has_component_type::<gpu_particles::GpuParticleState>()
            },
            gpu_particles::update_parallel,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.trails")
                .reads(engine_core::system_access::ENTITIES)
                .reads(TRAIL_EMITTER)
                .reads(engine_model::TRANSFORM)
                .reads(PARTICLE_EMITTER)
                .writes(TRAIL_STATE),
            |w, _| w.has_component_type::<TrailEmitter>() || w.has_component_type::<TrailState>(),
            trails::update_parallel,
        )?;
        builder.add_reconcile_system(
            SystemDescriptor::new("particles.reconcile")
                .writes(PARTICLE_STATE)
                .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE)
                .writes(TRAIL_STATE),
            initialize_all,
        )?;
        builder.add_named_restore_validator("particles.combined", validate_all)?;
        Ok(())
    }
}

fn initialize_all(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    particles::initialize(world, context)?;
    gpu_particles::initialize(world, context)?;
    trails::initialize(world, context)?;
    Ok(())
}

fn validate_all(world: &EngineWorld) -> Result<(), String> {
    particles::validate_world(world)?;
    gpu_particles::validate_world(world)?;
    trails::validate_world(world)?;
    Ok(())
}

#[doc(hidden)]
pub mod __particles_internal {
    use engine_core::{EngineBuilder, EngineWorld, ParallelWriteBuffer, ReadWorld, TickContext};

    pub fn particles_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::particles::register(builder)
    }

    pub fn particles_initialize(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::particles::initialize(world, ctx)
    }

    pub fn particles_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::particles::update(world, ctx)
    }

    pub fn particles_is_active(world: &EngineWorld, ctx: &TickContext) -> bool {
        crate::particles::is_active(world, ctx)
    }

    pub fn particles_update_parallel(
        world: &ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::particles::update_parallel(world, ctx, out)
    }

    pub fn particles_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::particles::validate_world(world)
    }

    pub fn particles_emit_on_state(
        world_matrix: glam::Mat4,
        source: &crate::ParticleEmitter,
        existing: Option<&crate::ParticleState>,
        count: u32,
        world_position: Option<[f32; 3]>,
    ) -> Result<crate::ParticleState, String> {
        crate::particles::emit_particles_on_state(
            world_matrix,
            source,
            existing,
            count,
            world_position,
        )
    }

    pub fn trails_apply_sequence_control_on_state(
        owner_matrix: glam::Mat4,
        target_matrix: glam::Mat4,
        tick: u64,
        source: &crate::TrailEmitter,
        existing: Option<&crate::TrailState>,
        action: &str,
    ) -> Result<crate::TrailState, String> {
        crate::trails::apply_sequence_control_on_state(
            owner_matrix,
            target_matrix,
            tick,
            source,
            existing,
            action,
        )
    }

    pub fn trails_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::trails::register(builder)
    }

    pub fn trails_initialize(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::trails::initialize(world, ctx)
    }

    pub fn trails_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::trails::update(world, ctx)
    }

    pub fn trails_update_parallel(
        world: &ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::trails::update_parallel(world, ctx, out)
    }

    pub fn trails_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::trails::validate_world(world)
    }

    pub fn gpu_particles_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::gpu_particles::register(builder)
    }

    pub fn gpu_particles_initialize(
        world: &mut EngineWorld,
        ctx: &TickContext,
    ) -> Result<(), String> {
        crate::gpu_particles::initialize(world, ctx)
    }

    pub fn gpu_particles_update_parallel(
        world: &ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::gpu_particles::update_parallel(world, ctx, out)
    }

    pub fn gpu_particles_update_owner(world: &mut EngineWorld, id: &str) -> Result<(), String> {
        crate::gpu_particles::update_owner(world, id)
    }

    pub fn gpu_particles_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::gpu_particles::validate_world(world)
    }

    pub fn gpu_particles_initial_state(
        source: &engine_model::gpu_particles::GpuParticleEmitter,
    ) -> Result<engine_model::gpu_particles::GpuParticleState, String> {
        crate::gpu_particles::initial_state(source)
    }

    pub fn gpu_particles_apply_control(
        source: &engine_model::gpu_particles::GpuParticleEmitter,
        state: &mut engine_model::gpu_particles::GpuParticleState,
        control: crate::gpu_particles::GpuParticleControl,
    ) -> Result<(), String> {
        crate::gpu_particles::apply_control(source, state, control)
    }
}
