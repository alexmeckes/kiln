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
        b.enable_runtime_component_validation::<Activation>(ACTIVATION, |_| true)?;
        b.enable_runtime_component_hash::<Activation>(ACTIVATION)?;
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
        self.iter::<T>()
            .filter(|(id, _)| self.is_entity_active(id))
            .map(|(id, _)| id.to_owned())
            .collect()
    }
    /// Reusable-buffer variant of [`Self::query_active`], preserving `out`'s outer
    /// and inner `String` capacities across steady-state calls in ascending UUID order.
    pub fn query_active_into<T: Component>(&self, out: &mut Vec<String>) {
        let mut written = 0usize;
        for (id, _) in self.iter::<T>() {
            if !self.is_entity_active(id) {
                continue;
            }
            if written < out.len() {
                let slot = &mut out[written];
                slot.clear();
                slot.push_str(id);
            } else {
                out.push(id.to_owned());
            }
            written += 1;
        }
        out.truncate(written);
    }
}
