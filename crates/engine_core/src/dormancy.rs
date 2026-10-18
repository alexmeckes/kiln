//! Explicit simulation-clock rebasing for a checkpoint that slept outside the
//! active world. Local animation/audio timers are deliberately not inferred.
use super::*;

/// Registered serialized fields that store absolute simulation ticks. A `*`
/// segment visits every array element or object value. Missing/null optional
/// fields remain absent; every present leaf must be a bounded integer tick.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ClockFields {
    pub version: u32,
    pub paths: Vec<String>,
}

impl ClockFields {
    pub fn new(paths: &[&str]) -> Self {
        Self {
            version: 1,
            paths: paths.iter().map(|path| (*path).into()).collect(),
        }
    }
    fn validate(&self) -> Result<(), String> {
        if self.version == 0 || self.paths.is_empty() || self.paths.len() > 64 {
            return Err("Clock declarations require a version and 1–64 paths".into());
        }
        for path in &self.paths {
            if !path.starts_with('/')
                || path.len() > 512
                || path.split('/').count() > 17
                || path[1..]
                    .split('/')
                    .any(|part| part.is_empty() || part.contains('~'))
            {
                return Err("Clock paths require 1–16 nonempty slash-separated fields; escapes are unsupported".into());
            }
        }
        for (index, path) in self.paths.iter().enumerate() {
            let left: Vec<_> = path.split('/').collect();
            for other in self.paths.iter().skip(index + 1) {
                let right: Vec<_> = other.split('/').collect();
                if left
                    .iter()
                    .zip(&right)
                    .all(|(a, b)| a == b || *a == "*" || *b == "*")
                {
                    return Err("Clock paths must not overlap".into());
                }
            }
        }
        Ok(())
    }
    fn shift(&self, value: &mut Value, delta: u64) -> Result<(), String> {
        for path in &self.paths {
            shift_path(value, &path[1..].split('/').collect::<Vec<_>>(), delta)?;
        }
        Ok(())
    }
}

fn shifted(value: u64, delta: u64) -> Result<u64, String> {
    value
        .checked_add(delta)
        .filter(|n| *n <= MAX_TICK)
        .ok_or_else(|| "Dormant clock exceeds the simulation tick bound".into())
}
fn shift_path(value: &mut Value, path: &[&str], delta: u64) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    if path.is_empty() {
        *value = json!(shifted(
            value.as_u64().ok_or("Clock field is not an integer tick")?,
            delta
        )?);
    } else if path[0] == "*" {
        match value {
            Value::Array(items) => {
                for item in items {
                    shift_path(item, &path[1..], delta)?;
                }
            }
            Value::Object(items) => {
                for item in items.values_mut() {
                    shift_path(item, &path[1..], delta)?;
                }
            }
            _ => return Err("Clock wildcard must address an array or object".into()),
        }
    } else if let Value::Object(items) = value {
        if let Some(item) = items.get_mut(path[0]) {
            shift_path(item, &path[1..], delta)?;
        }
    } else {
        return Err("Clock field must address an object".into());
    }
    Ok(())
}

impl EngineBuilder {
    pub fn register_component_clock_fields<T: Component + 'static>(
        &mut self,
        name: &str,
        fields: ClockFields,
    ) -> Result<(), String> {
        if self
            .registry
            .components
            .get(name)
            .is_none_or(|binding| binding.ty != TypeId::of::<T>())
        {
            return Err("Register clock fields after the matching typed component".into());
        }
        fields.validate()?;
        if self.registry.component_clocks.contains_key(name) {
            return Err("Component clock fields already registered".into());
        }
        self.registry.component_clocks.insert(name.into(), fields);
        Ok(())
    }
    pub fn register_resource_clock_fields<T: 'static>(
        &mut self,
        name: &str,
        fields: ClockFields,
    ) -> Result<(), String> {
        if self
            .registry
            .resources
            .get(name)
            .is_none_or(|binding| binding.ty != TypeId::of::<T>())
        {
            return Err("Register clock fields after the matching typed resource".into());
        }
        fields.validate()?;
        if self.registry.resource_clocks.contains_key(name) {
            return Err("Resource clock fields already registered".into());
        }
        self.registry.resource_clocks.insert(name.into(), fields);
        Ok(())
    }
}

impl Engine {
    /// Resume a validated sleeping checkpoint at a later world clock. Registered
    /// absolute clocks shift by the same delta; local timers, counters, RNG and
    /// solver bytes do not step. Startup never runs. Failed admission is isolated.
    pub fn dormant_candidate(&self, tick: u64) -> Result<Self, String> {
        let delta = tick
            .checked_sub(self.tick())
            .ok_or("Dormant resume cannot rewind the clock")?;
        if tick > MAX_TICK {
            return Err("Dormant resume exceeds the tick bound".into());
        }
        let mut checkpoint = self.checkpoint()?;
        if delta != 0 {
            for entity in checkpoint.scene.entities.values_mut() {
                for (name, fields) in &self.registry.component_clocks {
                    if let Some(value) = entity.components.get_mut(name) {
                        fields
                            .shift(value, delta)
                            .map_err(|error| format!("Component {name}: {error}"))?;
                    }
                }
            }
            for (name, fields) in &self.registry.resource_clocks {
                fields
                    .shift(
                        checkpoint
                            .resources
                            .get_mut(name)
                            .ok_or("Missing clock resource")?,
                        delta,
                    )
                    .map_err(|error| format!("Resource {name}: {error}"))?;
            }
            for event in &mut checkpoint.events {
                event.tick = shifted(event.tick, delta)?;
            }
            checkpoint.tick = tick;
            checkpoint.checksum = checkpoint.digest()?;
        }
        self.restored_candidate(checkpoint)
    }
}
