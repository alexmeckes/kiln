//! Typed presentation inputs for bounded repeated geometry and analytic bursts.
use crate::Component;
use serde::{Deserialize, Serialize};
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InstanceSet(pub engine_model::instances::InstanceSet);
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InstanceBurst(pub engine_model::instances::InstanceBurst);
