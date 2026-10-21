//! Inherited simulation activation. Visibility remains a separate presentation
//! property. Built-in consumers and custom query_active users share this gate.
use super::*;
pub const ACTIVATION: &str = "engine.activation@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activation {
    pub enabled: bool,
}
pub struct ActivationPlugin;
impl Plugin for ActivationPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        b.register_component::<Activation>(
            ACTIVATION,
            json!({
                "type": "object", "required": ["enabled"],
                "properties": {"enabled": {"type": "boolean"}},
                "additionalProperties": false
            }),
            |_| Ok(()),
        )?;
        Ok(())
    }
}
impl EngineWorld {
    /// A disabled ancestor wins; enabling a child cannot override it.
    pub fn is_entity_active(&self, id: &str) -> bool {
        self.cached_entity_active(id)
    }
    pub fn set_entity_active(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        self.insert(id, Activation { enabled })
    }
    pub fn query_active<T: Component>(&self) -> Vec<String> {
        self.query::<T>()
            .into_iter()
            .filter(|id| self.is_entity_active(id))
            .collect()
    }
}
