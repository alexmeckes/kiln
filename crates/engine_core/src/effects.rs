//! Normalized, inspectable effects for gameplay systems and scripts.
//! These describe engine access, not a sandbox for arbitrary native code.
use crate::system_access::SystemRunner;
use crate::typed_queries::{QueryExclusions, QueryTuple, TypedQuery};
use crate::{EngineBuilder, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A conservative set of possible effects. A write also grants read access.
/// An opaque source must never be used to rule out a dependency.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Effects {
    pub reads: BTreeSet<String>,
    pub writes: BTreeSet<String>,
    pub emits: BTreeSet<String>,
    pub opaque: bool,
}

impl Effects {
    pub fn read(&mut self, target: impl Into<String>) {
        let target = target.into();
        if !self.writes.contains(&target) {
            self.reads.insert(target);
        }
    }

    pub fn write(&mut self, target: impl Into<String>) {
        let target = target.into();
        self.reads.remove(&target);
        self.writes.insert(target);
    }

    pub fn emit(&mut self, target: impl Into<String>) {
        self.emits.insert(target.into());
    }

    pub fn include(&mut self, other: &Self) {
        for target in &other.reads {
            self.read(target);
        }
        for target in &other.writes {
            self.write(target);
        }
        self.emits.extend(other.emits.iter().cloned());
        self.opaque |= other.opaque;
    }

    /// Return every access outside an exact allowlist. An unresolved call
    /// always fails closed, even if the policy itself came from a report.
    pub fn violations(&self, allowed: &Self) -> Self {
        Self {
            reads: self
                .reads
                .difference(&allowed.reads)
                .filter(|target| !allowed.writes.contains(*target))
                .cloned()
                .collect(),
            writes: self.writes.difference(&allowed.writes).cloned().collect(),
            emits: self.emits.difference(&allowed.emits).cloned().collect(),
            opaque: self.opaque,
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.opaque && self.reads.is_empty() && self.writes.is_empty() && self.emits.is_empty()
    }
}

impl SystemDescriptor {
    /// Project declared permissions. Use the builder's report to also account
    /// for trusted callbacks whose declarations are advisory.
    pub fn declared_effects(&self) -> Effects {
        let mut effects = Effects::default();
        for target in &self.reads {
            effects.read(target);
        }
        for target in &self.writes {
            effects.write(target);
        }
        effects
    }
}

/// A checked, row-local system. The only engine data it receives is the
/// selected row, its stable UUID and the fixed-tick context.
pub trait TypedSystem {
    type Data: QueryTuple + 'static;
    type Filter: QueryExclusions + 'static;

    fn run(
        tick: &TickContext,
        id: &str,
        row: <Self::Data as QueryTuple>::Item<'_>,
    ) -> Result<(), String>;
}

fn registered(systems: &[crate::RegisteredSystem]) -> BTreeMap<String, Effects> {
    systems
        .iter()
        .map(|system| {
            let mut effects = system.descriptor.declared_effects();
            match system.run {
                SystemRunner::Trusted(_) => effects.opaque = true,
                SystemRunner::Checked(_) => {
                    if effects.writes.contains(crate::system_access::EVENTS) {
                        effects.emit("event");
                    }
                }
                SystemRunner::Parallel(_, check) | SystemRunner::ParallelWrite(_, check) => {
                    // Both buffers allow commands and events irrespective of direct
                    // writes. A dormancy predicate receives the full immutable world.
                    effects.write(crate::system_access::COMMANDS);
                    effects.emit("event");
                    effects.opaque = check.is_some();
                }
            }
            (system.descriptor.name.clone(), effects)
        })
        .collect()
}

impl crate::Engine {
    /// Inspect the fixed-tick schedule without serializing diagnostics into saves.
    pub fn tick_effects(&self) -> BTreeMap<String, Effects> {
        registered(&self.systems)
    }
}

impl EngineBuilder {
    /// The same component names used by checked callbacks, scheduling,
    /// discovery, and causal tracing. Does not run game startup.
    pub fn tick_effects(&self) -> Result<BTreeMap<String, Effects>, String> {
        crate::system_access::validate(&self.registry, &self.systems)?;
        Ok(registered(&self.systems))
    }

    /// Register component types first. Scheduling hints such as before/after
    /// are preserved. Permissions come exclusively from the row type.
    pub fn add_typed_system<S: TypedSystem>(
        &mut self,
        mut descriptor: SystemDescriptor,
    ) -> Result<&mut Self, String> {
        if !descriptor.reads.is_empty() || !descriptor.writes.is_empty() {
            return Err("Typed systems derive all reads and writes from their query".into());
        }
        let effects = TypedQuery::<S::Data, S::Filter>::new().effects(self)?;
        descriptor.reads = effects.reads.into_iter().collect();
        descriptor.writes = effects.writes.into_iter().collect();
        self.add_checked_system(descriptor, |world, tick| {
            world.for_each_cached_typed::<S::Data, S::Filter>(|id, row| S::run(tick, id, row))?;
            Ok(())
        })
    }
}

/// Register a noncapturing row callback without a separate trait implementation.
/// The descriptor may specify ordering but no manual component permissions.
#[macro_export]
macro_rules! typed_system {
    ($builder:expr, $descriptor:expr, $data:ty, $filter:ty, $run:expr $(,)?) => {{
        struct RowSystem;
        impl $crate::effects::TypedSystem for RowSystem {
            type Data = $data;
            type Filter = $filter;
            fn run(
                tick: &$crate::TickContext,
                id: &str,
                row: <Self::Data as $crate::typed_queries::QueryTuple>::Item<'_>,
            ) -> Result<(), String> {
                let handler: fn(
                    &$crate::TickContext,
                    &str,
                    <Self::Data as $crate::typed_queries::QueryTuple>::Item<'_>,
                ) -> Result<(), String> = $run;
                handler(tick, id, row)
            }
        }
        ($builder).add_typed_system::<RowSystem>($descriptor)
    }};
}
