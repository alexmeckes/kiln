//! Typed bridge for compute-only presentation inputs, updated by FeaturesPlugin.
use crate::Component;
use serde::{Deserialize, Serialize};
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GpuParticleEmitter(pub engine_model::gpu_particles::GpuParticleEmitter);
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GpuParticleState(pub engine_model::gpu_particles::GpuParticleState);
