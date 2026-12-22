//! Cached built-in component registries (`engine_model` + runtime/features + opt-in
//! `engine.script@1` and `engine.rules@1`) shared by zero-compile scene validation
//! and schema lookup.

use crate::{CliError, runtime_error};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

pub struct BuiltinRegistries {
    primary: engine_model::ComponentRegistry,
    opt_in: engine_model::ComponentRegistry,
}

impl BuiltinRegistries {
    pub fn contains(&self, kind: &str) -> bool {
        self.primary.contains(kind) || self.opt_in.contains(kind)
    }

    pub fn validate_component(&self, kind: &str, payload: &Value) -> Vec<engine_model::Diagnostic> {
        if self.primary.contains(kind) {
            self.primary.validate_component(kind, payload)
        } else if self.opt_in.contains(kind) {
            self.opt_in.validate_component(kind, payload)
        } else {
            Vec::new()
        }
    }

    pub fn component_schemas(&self) -> BTreeMap<String, Value> {
        let mut components = BTreeMap::new();
        let catalog = self.primary.catalog();
        if let Some(map) = catalog.get("components").and_then(Value::as_object) {
            for (kind, schema) in map {
                components.insert(kind.clone(), schema.clone());
            }
        }
        let opt_in_catalog = self.opt_in.catalog();
        if let Some(map) = opt_in_catalog.get("components").and_then(Value::as_object) {
            for (kind, schema) in map {
                components
                    .entry(kind.clone())
                    .or_insert_with(|| schema.clone());
            }
        }
        components
    }
}

fn build_builtin_registries() -> Result<BuiltinRegistries, CliError> {
    let primary = engine_runtime::application_registry().map_err(runtime_error)?;
    // Include opt-in deterministic feature types (`engine.script@1`, `engine.rules@1`,
    // `engine.activation@1`) without altering `FeaturesPlugin`'s default catalog hash.
    let mut opt_in_builder = engine_core::EngineBuilder::new();
    opt_in_builder
        .add_plugin(engine_features::ScriptTypesPlugin)
        .map_err(runtime_error)?;
    opt_in_builder
        .add_plugin(engine_features::RulesTypesPlugin)
        .map_err(runtime_error)?;
    let opt_in = opt_in_builder.model_registry().clone();
    Ok(BuiltinRegistries { primary, opt_in })
}

pub fn builtin_registries() -> Result<Arc<BuiltinRegistries>, CliError> {
    if !engine_runtime::has_application() {
        static BUILTIN: OnceLock<Arc<BuiltinRegistries>> = OnceLock::new();
        if let Some(cached) = BUILTIN.get() {
            return Ok(Arc::clone(cached));
        }
        let built = Arc::new(build_builtin_registries()?);
        return Ok(Arc::clone(BUILTIN.get_or_init(|| built)));
    }
    Ok(Arc::new(build_builtin_registries()?))
}
