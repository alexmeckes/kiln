//! Input maps are declarations consumed by hosts, not a per-tick device system.
use super::schema::descriptor;
use crate::{
    INPUT_MAP, InputMap, InputPlugin, InputTypesPlugin, input, runtime_validation,
    validate_input_map,
};
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use engine_model::Diagnostic;
use serde_json::json;
use std::collections::BTreeSet;

pub(super) struct InputSelection;
pub(super) const MAX_MAPS: usize = 256;
impl Plugin for InputTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.model_registry().contains(INPUT_MAP) {
            return Err("InputTypesPlugin/InputPlugin already provided by this composition; install either the full FeaturesPlugin bundle or focused input once".into());
        }
        let before = builder
            .model_registry()
            .capture_scene_validator_registrations();
        register_types(builder)?;
        builder.model_registry_mut().register_scene_validator(
            "engine.input.capacity@1",
            |scene| {
                if scene
                    .entities
                    .values()
                    .filter(|e| e.components.contains_key(INPUT_MAP))
                    .count()
                    > MAX_MAPS
                {
                    vec![Diagnostic::new(
                        "input_capacity",
                        "/entities",
                        "At most 256 input maps",
                    )]
                } else {
                    Vec::new()
                }
            },
        )?;
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(
                &before,
                &runtime_validation::scene_reads(),
                &BTreeSet::new(),
            )?;
        builder.register_extension("engine.input.composition@1", json!({
            "provides":"Authored physical input maps and logical action validation",
            "requires":["engine_core"],
            "runtime_plugin":"InputPlugin",
            "optional":"InputContextsPlugin and controller feedback are explicitly selected by the application",
        }), InputSelection)?;
        Ok(())
    }
}
impl Plugin for InputPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.add_plugin(InputTypesPlugin)?;
        builder.add_startup_system(SystemDescriptor::new("input.validate"), validate)?;
        builder.add_reconcile_system(SystemDescriptor::new("input.reconcile"), validate)?;
        builder.add_named_restore_validator("features.input", input::validate_actions)?;
        Ok(())
    }
}
pub(super) fn register_types(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<InputMap>(INPUT_MAP, descriptor(INPUT_MAP), validate_input_map)?;
    Ok(())
}
fn validate(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    input::validate_actions(world)
}
