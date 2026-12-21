//! Read-only samples around actual serial callbacks, never write interception.
//! Only selected registered codecs run. Their trusted implementations may allocate
//! internally; these limits bound retained diagnostics, not arbitrary plugin code.
use super::*;
use std::io::{self, Write};

pub const MAX_SYSTEM_WATCH_SELECTORS: usize = 32;
pub const MAX_SYSTEM_WATCH_POINTER_BYTES: usize = 512;
pub const MAX_SYSTEM_WATCH_VALUE_BYTES: usize = 16 * 1024;
pub const MAX_SYSTEM_WATCH_TRACE_BYTES: usize = 256 * 1024;
fn default_value_bytes() -> usize {
    4096
}
fn default_trace_bytes() -> usize {
    64 * 1024
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SystemWatchConfig {
    pub selectors: Vec<SystemWatchSelector>,
    #[serde(default = "default_value_bytes")]
    pub max_value_bytes: usize,
    #[serde(default = "default_trace_bytes")]
    pub max_trace_bytes: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SystemWatchSelector {
    Component {
        entity: String,
        component: String,
        #[serde(default)]
        pointer: String,
    },
    Resource {
        resource: String,
        #[serde(default)]
        pointer: String,
    },
}

impl SystemWatchConfig {
    /// Structural admission is available to coordinators before dispatch/receipts.
    pub fn validate(&self) -> Result<(), String> {
        if self.selectors.is_empty() || self.selectors.len() > MAX_SYSTEM_WATCH_SELECTORS {
            return Err("System watches require 1..=32 selectors".into());
        }
        if !(1..=MAX_SYSTEM_WATCH_VALUE_BYTES).contains(&self.max_value_bytes)
            || !(1024..=MAX_SYSTEM_WATCH_TRACE_BYTES).contains(&self.max_trace_bytes)
        {
            return Err(
                "System watch budgets require value bytes 1..=16384 and trace bytes 1024..=262144"
                    .into(),
            );
        }
        let mut unique = BTreeSet::new();
        for selector in &self.selectors {
            let (kind, entity, name, pointer) = match selector {
                SystemWatchSelector::Component {
                    entity,
                    component,
                    pointer,
                } => {
                    if uuid::Uuid::parse_str(entity)
                        .ok()
                        .is_none_or(|id| id.to_string() != *entity)
                    {
                        return Err("System watch entity must be a canonical UUID".into());
                    }
                    (
                        "component",
                        entity.as_str(),
                        component.as_str(),
                        pointer.as_str(),
                    )
                }
                SystemWatchSelector::Resource { resource, pointer } => {
                    ("resource", "", resource.as_str(), pointer.as_str())
                }
            };
            if name.is_empty()
                || name.len() > 128
                || pointer.len() > MAX_SYSTEM_WATCH_POINTER_BYTES
                || (!pointer.is_empty() && !pointer.starts_with('/'))
            {
                return Err("System watch requires a registered name (1..=128 bytes) and JSON pointer (0..=512 bytes)".into());
            }
            let mut chars = pointer.chars();
            while let Some(c) = chars.next() {
                if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
                    return Err("System watch JSON pointer has an invalid escape".into());
                }
            }
            if !unique.insert((kind, entity, name, pointer)) {
                return Err("Duplicate system watch selector".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SystemWatchObservation {
    Present { value: Value },
    Missing { reason: String },
    Truncated { reason: String },
    Error { message: String },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SystemWatchChange {
    pub selector_index: usize,
    pub before: SystemWatchObservation,
    pub after: SystemWatchObservation,
    /// Component owner incarnation, including when its selected field is absent.
    pub before_generation: Option<u64>,
    pub after_generation: Option<u64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SystemWatchTrace {
    pub changes: Vec<SystemWatchChange>,
    pub observations_dropped: usize,
    pub systems_dropped: usize,
    pub truncated: bool,
}

/// Watchable runtime codecs, which can be narrower than authored model schemas.
#[derive(Clone, Debug)]
pub struct SystemWatchRegistrations {
    pub components: Vec<String>,
    pub resources: Vec<String>,
}

impl Engine {
    /// Read the actual typed bindings without running codecs or game callbacks.
    /// Coordinators can pin these names for pre-admission selector validation.
    pub fn system_watch_registrations(&self) -> SystemWatchRegistrations {
        SystemWatchRegistrations {
            components: self.registry.components.keys().cloned().collect(),
            resources: self.registry.resources.keys().cloned().collect(),
        }
    }

    /// Validate all selectors before input, clocks, messages or callbacks change.
    pub fn validate_system_watch(&self, config: &SystemWatchConfig) -> Result<(), String> {
        config.validate()?;
        for selector in &config.selectors {
            match selector {
                SystemWatchSelector::Component { component, .. }
                    if !self.registry.components.contains_key(component) =>
                {
                    return Err(format!("Unknown watched component {component}"));
                }
                SystemWatchSelector::Resource { resource, .. }
                    if !self.registry.resources.contains_key(resource) =>
                {
                    return Err(format!("Unknown watched resource {resource}"));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

type Sample = (SystemWatchObservation, Option<u64>);
pub(crate) fn sample(world: &EngineWorld, config: &SystemWatchConfig) -> Vec<Sample> {
    config
        .selectors
        .iter()
        .map(|selector| {
            let (encoded, pointer, generation) = match selector {
                SystemWatchSelector::Component {
                    entity,
                    component,
                    pointer,
                } => {
                    let Some(meta) = world.entities.get(entity) else {
                        return (missing("entity"), None);
                    };
                    (
                        (world.registry.components[component].encode)(&world.ecs, meta.entity),
                        pointer,
                        world.entity_generation(entity),
                    )
                }
                SystemWatchSelector::Resource { resource, pointer } => {
                    let encoded = world
                        .resources
                        .get(resource)
                        .map(|value| (world.registry.resources[resource].encode)(value.as_ref()))
                        .transpose();
                    (encoded, pointer, None)
                }
            };
            let observation = match encoded {
                Ok(Some(value)) => match value.pointer(pointer) {
                    None => missing("field"),
                    Some(selected) if encoded_len(selected, config.max_value_bytes).is_none() => {
                        SystemWatchObservation::Truncated {
                            reason: "value_byte_limit".into(),
                        }
                    }
                    Some(selected) => SystemWatchObservation::Present {
                        value: selected.clone(),
                    },
                },
                Ok(None) => missing(match selector {
                    SystemWatchSelector::Component { .. } => "component",
                    _ => "resource",
                }),
                Err(error) => SystemWatchObservation::Error {
                    message: bounded_text(&error, 512),
                },
            };
            (observation, generation)
        })
        .collect()
}
fn missing(reason: &str) -> SystemWatchObservation {
    SystemWatchObservation::Missing {
        reason: reason.into(),
    }
}
pub(crate) fn equal_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            if a.is_f64() || b.is_f64() {
                // Mixed numeric spelling is equivalent only within JSON's exact
                // integer range. Large integer neighbors must remain distinct.
                let safe = |n: &serde_json::Number| {
                    n.as_f64()
                        .is_some_and(|v| v.abs() <= 9_007_199_254_740_991.)
                };
                a == b || (safe(a) && safe(b) && a.as_f64() == b.as_f64())
            } else {
                a == b
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal_value(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| equal_value(a, b)))
        }
        _ => left == right,
    }
}
pub(crate) fn differences(before: Vec<Sample>, after: Vec<Sample>) -> SystemWatchTrace {
    let mut report = SystemWatchTrace::default();
    for (selector_index, ((before, before_generation), (after, after_generation))) in
        before.into_iter().zip(after).enumerate()
    {
        // Errors and truncation are always reported, even when both sides fail.
        let equal = match (&before, &after) {
            (
                SystemWatchObservation::Present { value: a },
                SystemWatchObservation::Present { value: b },
            ) => equal_value(a, b),
            (SystemWatchObservation::Missing { .. }, SystemWatchObservation::Missing { .. }) => {
                before == after
            }
            _ => false,
        };
        if !equal || before_generation != after_generation {
            report.truncated |= matches!(before, SystemWatchObservation::Truncated { .. })
                || matches!(after, SystemWatchObservation::Truncated { .. });
            report.changes.push(SystemWatchChange {
                selector_index,
                before,
                after,
                before_generation,
                after_generation,
            });
        }
    }
    report
}

pub(crate) fn bounded_text(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.into();
    }
    let mut end = if bytes < 3 { bytes } else { bytes - 3 };
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if bytes < 3 {
        text[..end].into()
    } else {
        format!("{}...", &text[..end])
    }
}
/// Count without building a second unbounded JSON buffer. Selected codecs have
/// already produced their Value; only the selected subtree is retained.
pub(crate) fn encoded_len(value: &impl Serialize, limit: usize) -> Option<usize> {
    struct Counter {
        bytes: usize,
        limit: usize,
    }
    impl Write for Counter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > self.limit.saturating_sub(self.bytes) {
                return Err(io::Error::other("diagnostic byte limit"));
            }
            self.bytes += data.len();
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { bytes: 0, limit };
    serde_json::to_writer(&mut counter, value).ok()?;
    Some(counter.bytes)
}

/// Account complete SystemTrace records (events and metadata included), reserving
/// room for updated drop counters. On exhaustion no further codecs are sampled.
pub(crate) struct TraceBudget {
    remaining: usize,
    exhausted: bool,
}
impl TraceBudget {
    pub(crate) fn new(config: &SystemWatchConfig) -> Self {
        Self {
            remaining: config.max_trace_bytes - 128,
            exhausted: false,
        }
    }
    pub(crate) fn sampling(&self) -> bool {
        !self.exhausted
    }
    pub(crate) fn push(&mut self, trace: &mut Vec<SystemTrace>, mut record: SystemTrace) {
        let bytes = (!self.exhausted)
            .then(|| encoded_len(&record, self.remaining.saturating_sub(1)))
            .flatten();
        if let Some(bytes) = bytes {
            self.remaining -= bytes + 1;
            trace.push(record);
            return;
        }
        self.exhausted = true;
        if trace.is_empty() {
            // A first oversized callback still has a bounded identity and an
            // explicit truncation record; its original fault is returned separately.
            record.system = bounded_text(&record.system, 128);
            record.fault = record
                .fault
                .as_deref()
                .map(|fault| bounded_text(fault, 128));
            record.events_dropped = record.events_dropped.saturating_add(record.events.len());
            record.events.clear();
            record.declared_reads.clear();
            record.declared_writes.clear();
            let watched = record.watched.as_mut().unwrap();
            watched.observations_dropped = watched.changes.len();
            watched.changes.clear();
            watched.truncated = true;
            // Escaped control characters can occupy six wire bytes per UTF-8
            // byte. Recount the fallback, preserving the complete fault in the
            // step result while reducing only diagnostic metadata if needed.
            while encoded_len(&record, self.remaining.saturating_sub(1)).is_none() {
                if record.fault.is_some() {
                    record.fault = None;
                } else {
                    record.system = bounded_text(&record.system, record.system.len() / 2);
                }
            }
            trace.push(record);
        } else {
            let watched = trace.last_mut().unwrap().watched.as_mut().unwrap();
            watched.systems_dropped += 1;
            watched.truncated = true;
        }
    }
}
