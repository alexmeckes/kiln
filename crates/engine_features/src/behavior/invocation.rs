//! Explicit binding tables for recipe calls into the same typed capability registry.
use super::*;
use engine_core::{EngineWorld, TickContext};
use engine_model::Scene;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoundBehaviorCall {
    #[serde(default)]
    pub bindings: Vec<BehaviorBinding>,
    pub call: BehaviorCall,
}
impl BoundBehaviorCall {
    pub(super) fn source(&self) -> Result<Behavior, String> {
        // Reuse the existing binding/name/argument bounds, without installing a
        // behavior owner or executing entry commands. Recipes have no parameters.
        let source = Behavior {
            initial: "invoke".into(),
            parameters: BTreeMap::new(),
            bindings: self.bindings.clone(),
            states: vec![BehaviorNode {
                name: "invoke".into(),
                parent: None,
                initial: None,
                enter: vec![self.call.clone()],
                exit: vec![],
                transitions: vec![],
            }],
        };
        validate_behavior(&source)?;
        Ok(source)
    }
    pub fn validate(&self) -> Result<(), String> {
        self.source().map(|_| ())
    }
}
impl BehaviorRegistry {
    /// Validate typed arguments and entity capabilities without executing them.
    pub fn validate_bound_command(
        &self,
        scene: &Scene,
        owner: &str,
        call: &BoundBehaviorCall,
    ) -> Result<(), String> {
        self.validate_bound(scene, owner, call, false)
    }
    pub fn validate_bound_condition(
        &self,
        scene: &Scene,
        owner: &str,
        call: &BoundBehaviorCall,
    ) -> Result<(), String> {
        self.validate_bound(scene, owner, call, true)
    }
    fn validate_bound(
        &self,
        scene: &Scene,
        owner: &str,
        call: &BoundBehaviorCall,
        condition: bool,
    ) -> Result<(), String> {
        let source = call.source()?;
        if source
            .bindings
            .iter()
            .any(|b| !scene.entities.contains_key(&b.entity_id))
        {
            return Err("Missing bound capability entity".into());
        }
        self.validate_call(
            scene,
            owner,
            &source,
            &BTreeMap::new(),
            &call.call,
            condition,
        )
    }
    /// Trusted scheduled consumer only. Failure must propagate to engine quarantine.
    pub fn execute_bound_command(
        &self,
        world: &mut EngineWorld,
        owner: &str,
        call: &BoundBehaviorCall,
        context: &TickContext,
    ) -> Result<(), String> {
        self.execute_bound(world, owner, call, context)
    }
    pub fn evaluate_bound_condition(
        &self,
        world: &EngineWorld,
        owner: &str,
        call: &BoundBehaviorCall,
        context: &TickContext,
    ) -> Result<bool, String> {
        self.evaluate_bound(world, owner, call, context)
    }
}
