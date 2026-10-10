//! Typed authored lighting; sampled presentation owns no simulation side effects.
use crate::Component;
use serde::{Deserialize, Serialize};

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Light2d(pub engine_model::Light2dDefinition);
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Light2dEnvironment(pub engine_model::Light2dEnvironment);
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Light2dReceiver(pub engine_model::Light2dReceiver);
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Light2dOccluder(pub engine_model::Light2dOccluder);
