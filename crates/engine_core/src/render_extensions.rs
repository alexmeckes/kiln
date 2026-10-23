//! Authored rendering contracts are ordinary checkpointed data. GPU programs,
//! target allocations and device capability decisions belong to the renderer.
use crate::Component;
use serde::{Deserialize, Serialize};

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Surface(pub engine_model::SurfaceDefinition);

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct RenderPipeline(pub engine_model::RenderPipeline);

/// A named secondary camera output sampled as base color.
#[derive(crate::Component, Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(transparent)]
pub struct ViewTexture(pub engine_model::ViewTexture);
