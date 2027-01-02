//! Generic fixed-tick engine kernel. Game behavior enters exclusively through plugins.
// Production kernel code is strictly safe Rust; native unit-test-only staging_bench uses
// a GlobalAlloc counting allocator under `#[cfg(all(test, not(target_arch = "wasm32")))]`.
#![cfg_attr(not(test), forbid(unsafe_code))]
pub use bevy_ecs::prelude::Component;
pub(crate) use bevy_ecs::{
    component::Mutable,
    prelude::{Entity, World as EcsWorld},
};
pub use engine_model::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, MAX_SPRITE_BATCHES2D,
    MAX_SPRITE_TINT_RGB, ResolvedAssetReference, SPRITE_BATCHES2D, SpriteBatch2d, SpriteBatches2d,
    SpriteBlend, SpriteInstance2d, asset_reference_limits, interpolate_sprite_batches,
    interpolate_sprite_batches_validated_into, parallel,
};
pub(crate) use engine_model::{ComponentRegistry, EntityDef, Scene};
pub use engine_model::{DebugCircle, DebugLine};
pub(crate) use glam::{Mat4, Quat, Vec3};
pub(crate) use scene_projection::{Projection, SceneCodecs};
pub(crate) use serde::{Deserialize, Serialize, de::DeserializeOwned};
pub(crate) use serde_json::{Value, json};
pub(crate) use sha2::{Digest, Sha256};
pub(crate) use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const TICK_HZ: u32 = 60;
pub const MAX_TICK: u64 = 9_007_199_254_704_991;
pub const MAX_ADVANCE_TICKS: u32 = 100_000;
pub const CORE_VERSION: &str = "generic-kernel-v3";

pub mod activation;
mod archetype_index;
pub mod atomic_commands;
pub mod body_controls;
pub mod body_influences;
pub mod body_mass_properties;
pub mod body_motion_settings;
mod builder;
mod canonical_hash;
pub mod causal_trace;
pub mod change_tracking;
pub mod collision_exceptions;
pub mod contact_observations;
#[doc(hidden)]
pub mod contact_separation;
pub mod contracts;
pub mod damping;
pub mod deferred_commands;
pub mod dormancy;
pub mod effects;
mod engine;
mod entity_lifecycle;
pub mod entity_pools;
mod entity_table;
mod extensions;
mod fast_snapshot;
pub mod gpu_particles;
mod hierarchy;
pub mod host_channels;
pub mod input_contexts;
pub mod instances;
pub mod jobs;
pub mod kinematic_batches;
pub mod kinematic_commands;
mod lighting2d;
mod live_checkpoint;
mod material;
pub mod messages;
mod morph;
pub mod motion_test;
pub mod numeric;
mod on_demand_presentation;
pub mod physics_joints;
pub mod physics_material;
pub mod physics_queries;
mod player_controls;
mod presentation2d;
pub mod procedural_geometry;
pub mod processing;
pub mod profiling;
pub mod progress;
pub mod queries;
pub mod random;
pub mod recovery_test;
mod registry;
pub mod relationships;
pub mod relative_motion;
mod render_extensions;
pub mod reparent;
pub mod reservations;
pub mod rotation_move;
pub mod rotation_sweep;
mod scene_projection;
pub mod scopes;
mod skin;
pub mod slide_test;
pub mod spatial;
pub mod spatial_overlaps;
pub mod spatial_volumes;
mod sprite_skin2d;
pub(crate) mod swept_geometry;
pub mod swept_triggers;
pub mod system_access;
mod system_watch;
mod tick_dirty;
pub mod time;
pub mod typed_queries;
mod types;
pub mod validation_policy;
pub mod value_modifiers;
pub mod vat_crowd;
mod wire_codecs;
mod world;
mod world_mutations;
mod world_presentation;
mod world_validation;

pub use builder::{CompiledApplicationIdentities, EngineBuilder, PreparedScene};
pub(crate) use builder::{catalog, ordered};
pub use causal_trace::{
    CausalBoundaryRecord, CausalComponentRef, CausalDeferredCommand, CausalInputFrame,
    CausalMessageActivity, CausalScriptExecution, CausalScriptMutation, CausalStateChange,
    CausalTickTrace, PointerDiff,
};
pub use dormancy::ClockFields;
pub(crate) use engine::LastStepRecord;
pub use engine::{Checkpoint, Engine, Snapshot, StepDelta};
pub use entity_lifecycle::{ENTITY_LIFECYCLE, EntityBatch};
pub use entity_table::EntityHandle;
pub use fast_snapshot::{FastSnapshot, FastSnapshotRing};
pub use gpu_particles::{GpuParticleEmitter, GpuParticleState};
pub use hierarchy::HierarchyStats;
pub use lighting2d::{Light2d, Light2dEnvironment, Light2dOccluder, Light2dReceiver};
pub use live_checkpoint::LiveCheckpoint;
pub use material::{AlphaMode, Light, LightKind, Material, RenderLight, RenderMaterialFeatures};
pub use morph::{MAX_MORPH_TARGETS, MORPH_WEIGHTS, MorphWeights};
pub use on_demand_presentation::{
    FullPresentationReason, HotTrs, PresentationMode, PresentationModifierScope,
    PresentationReceipt,
};
pub use player_controls::{PlayerControlsState, PlayerPause};
pub use presentation2d::{Camera2d, Sprite, Tilemap};
pub use procedural_geometry::{PROCEDURAL_MESH, ProceduralMesh, ProceduralVertex};
pub use profiling::{
    ProfileOptions, ProfileSample, TICK_TIMING_RING_CAPACITY, TickDirtyStats, TickProfile,
    TickTimingRing, TickTimingSample, TickTimingSummary,
};
pub use registry::ResourceScope;
pub(crate) use registry::{
    ComponentBinding, EntityMeta, FastLiveKind, FastMap, FastSet, FastStrBuildHasher,
    RegisteredSystem, Registry, ResourceBinding, RuntimeComponentBinding,
    RuntimeComponentEligibility, RuntimeResourceHash, SceneValidatorDirtyCheck,
    SceneValidatorLiveGuard, is_valid_builtin_material, is_valid_builtin_mesh,
    is_valid_builtin_shape, is_valid_builtin_sprite, is_valid_builtin_surface,
    is_valid_builtin_transform, is_valid_label,
};
pub use render_extensions::{RenderPipeline, Surface, ViewTexture};
pub use skin::{RenderSkin, Skin};
pub use sprite_skin2d::{
    MAX_SPRITE_SKIN_TRIANGLES, MAX_SPRITE_SKIN_VERTICES, RenderSpriteSkin2d, SPRITE_SKIN2D,
    SpriteBone2d, SpriteSkin2d, SpriteVertex2d, deform_sprite_skin, prepare_sprite_skin2d,
    sprite_planar_matrix,
};
pub use system_access::{
    HelperWorld, HelperWorldMut, ParallelCommandBuffer, ParallelSystemFn, ParallelWave,
    ParallelWaveStats, ParallelWriteBuffer, ParallelWriteSystemFn, ReadWorld, StagePlan,
    StagePlanSummary, SystemConflict, SystemMode,
};
pub use system_watch::{
    MAX_SYSTEM_WATCH_POINTER_BYTES, MAX_SYSTEM_WATCH_SELECTORS, MAX_SYSTEM_WATCH_TRACE_BYTES,
    MAX_SYSTEM_WATCH_VALUE_BYTES, SystemWatchChange, SystemWatchConfig, SystemWatchObservation,
    SystemWatchRegistrations, SystemWatchSelector, SystemWatchTrace,
};
pub use tick_dirty::{ComponentCheck, WorldMutationStamp};
pub use types::{
    ActionDescriptor, Body, CheckedComponentEncoder, DebugDraw, Decal, DitherFade, EntityState,
    EnvironmentLighting, GameEvent, InputMessage, InputState, Lightmap, Lod, Mesh, MeshLod,
    PREVIOUS_ACTIONS, PixelSnap, Plugin, Presentation, PresentationModifier, PreviousActions,
    ReflectionProbe, RenderEntity, Shape, SystemDescriptor, SystemFn, SystemTrace, Terrain,
    TickContext, Transform, WorldValidator,
};
pub(crate) use types::{MessageBoundary, ResourceValidator, validate_previous_actions};
pub use validation_policy::{
    ForcedValidation, ValidationPolicy, ValidationReceipt, ValidationWatermark,
};
pub use vat_crowd::VatCrowd;
pub(crate) use wire_codecs::{
    body_runtime_eligible, camera2d_runtime_eligible, dither_fade_runtime_eligible,
    encode_body_checked, encode_camera2d_checked, encode_entity_lifecycle_checked,
    encode_mesh_checked, encode_presentation_checked, encode_previous_actions_checked,
    encode_shape_checked, encode_sprite_batches_checked, encode_sprite_checked,
    encode_tilemap_checked, encode_transform_checked, hash, light_runtime_eligible,
    light2d_env_runtime_eligible, light2d_occluder_runtime_eligible,
    light2d_receiver_runtime_eligible, light2d_runtime_eligible, lod_runtime_eligible,
    material_runtime_eligible, mesh_runtime_eligible, pixel_snap_runtime_eligible,
    previous_actions_hash_eligible, shape_runtime_eligible, sprite_batches_hash_eligible,
    sprite_runtime_eligible, surface_runtime_eligible, tilemap_runtime_eligible,
    transform_runtime_eligible, validate_live_body, validate_live_camera2d,
    validate_live_dither_fade, validate_live_light, validate_live_light2d,
    validate_live_light2d_env, validate_live_light2d_occluder, validate_live_light2d_receiver,
    validate_live_light2d_receiver_assets, validate_live_lod, validate_live_material,
    validate_live_material_assets, validate_live_mesh, validate_live_mesh_assets,
    validate_live_pixel_snap, validate_live_shape, validate_live_sprite,
    validate_live_sprite_assets, validate_live_surface, validate_live_surface_assets,
    validate_live_tilemap, validate_live_tilemap_assets, validate_live_transform,
    validate_wire_numbers,
};
pub use wire_codecs::{canonical_hash, f32_to_json_checked, u64_to_json_checked};
pub use world::{ComponentValuesStamp, ComponentWriteAccessor, EngineWorld, EntityView};
pub(crate) use world_validation::ValidationOutput;

#[cfg(test)]
mod wire_numbers_tests;

#[cfg(test)]
mod runtime_validation_tests;

#[cfg(test)]
#[path = "validation_policy_tests.rs"]
mod validation_policy_tests;

#[cfg(test)]
#[path = "on_demand_presentation_tests.rs"]
mod on_demand_presentation_tests;

#[cfg(test)]
mod sprite_live_validation_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod zero_alloc_step_tests;
