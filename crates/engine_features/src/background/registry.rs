use super::{BACKGROUND_MODELS, value_valid};
use engine_core::EngineBuilder;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
type Validate = Arc<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;
type Advance = Arc<dyn Fn(&Value, u32) -> Result<Value, String> + Send + Sync>;
#[derive(Clone)]
struct Model {
    descriptor: Value,
    validate: Validate,
    advance: Advance,
}
#[derive(Clone)]
pub struct BackgroundModels {
    models: BTreeMap<String, Model>,
}
impl BackgroundModels {
    /// Register pure deterministic callbacks. They must not do I/O, use wall time,
    /// mutable captured state or gameplay RNG. Version callback semantics here.
    pub fn register<T: Serialize + DeserializeOwned + 'static>(
        &mut self,
        name: &str,
        descriptor: Value,
        validate: fn(&T) -> Result<(), String>,
        advance: fn(&T, u32) -> Result<T, String>,
    ) -> Result<(), String> {
        if self.models.len() >= 32
            || name.is_empty()
            || name.len() > 128
            || name.chars().any(char::is_control)
            || self.models.contains_key(name)
        {
            return Err(
                "Background model name duplicate/invalid or 32-model capacity exceeded".into(),
            );
        }
        let _ = engine_core::canonical_hash(&descriptor)?;
        let check = Arc::new(move |v: &Value| {
            let typed = <T as serde::Deserialize>::deserialize(v).map_err(|e| e.to_string())?;
            validate(&typed)
        });
        let run = Arc::new(move |v: &Value, ticks: u32| {
            let typed = <T as serde::Deserialize>::deserialize(v).map_err(|e| e.to_string())?;
            validate(&typed)?;
            let result = advance(&typed, ticks)?;
            validate(&result)?;
            serde_json::to_value(result).map_err(|e| e.to_string())
        });
        self.models.insert(
            name.into(),
            Model {
                descriptor,
                validate: check,
                advance: run,
            },
        );
        Ok(())
    }
    pub fn install(self, builder: &mut EngineBuilder) -> Result<(), String> {
        let descriptor = self
            .models
            .iter()
            .map(|(name, model)| (name.clone(), model.descriptor.clone()))
            .collect::<serde_json::Map<_, _>>();
        builder.register_extension(BACKGROUND_MODELS, json!({"models":descriptor}), self)?;
        Ok(())
    }
    pub fn validate(&self, name: &str, value: &Value) -> Result<(), String> {
        value_valid(value)?;
        (self
            .models
            .get(name)
            .ok_or_else(|| format!("Unregistered background model {name}"))?
            .validate)(value)
    }
    pub(super) fn advance(&self, name: &str, value: &Value, ticks: u32) -> Result<Value, String> {
        if !(1..=3600).contains(&ticks) {
            return Err("Background step requires 1..3600 ticks".into());
        }
        let result = (self
            .models
            .get(name)
            .ok_or("Unknown background model")?
            .advance)(value, ticks)?;
        value_valid(&result)?;
        Ok(result)
    }
}
/// Integer rate channels are portable and associative under clamping. They are
/// useful for coarse stock/cooldown simulation; units are chosen by game code.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RateModel {
    pub channels: BTreeMap<String, RateChannel>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RateChannel {
    pub value: i64,
    pub per_tick: i64,
    pub minimum: i64,
    pub maximum: i64,
}
fn valid(state: &RateModel) -> Result<(), String> {
    if state.channels.is_empty() || state.channels.len() > 64 {
        return Err("Rate model requires 1..64 channels".into());
    }
    for (name, c) in &state.channels {
        if name.is_empty()
            || name.len() > 64
            || name.chars().any(char::is_control)
            || c.minimum > c.maximum
            || !(c.minimum..=c.maximum).contains(&c.value)
            || [c.minimum, c.maximum, c.per_tick]
                .iter()
                .any(|n| n.unsigned_abs() > 1_000_000_000)
        {
            return Err("Rate channel requires bounded name, ordered bounds/value and integer quantities within ±1e9".into());
        }
    }
    Ok(())
}
fn step(state: &RateModel, ticks: u32) -> Result<RateModel, String> {
    let mut state = state.clone();
    for c in state.channels.values_mut() {
        c.value = (c.value + c.per_tick * i64::from(ticks)).clamp(c.minimum, c.maximum);
    }
    Ok(state)
}
impl Default for BackgroundModels {
    fn default() -> Self {
        let mut models = Self {
            models: BTreeMap::new(),
        };
        models.register("engine.rates@1", json!({"version":1,"description":"Up to64 integer rate channels; value += per_tick * elapsed_ticks, clamped to minimum/maximum. Quantities within±1e9."}),valid,step).expect("builtin rates");
        models
    }
}
