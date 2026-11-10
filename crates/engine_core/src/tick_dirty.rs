//! The per-step dirty set (PX-18b, `docs/validation-policy.md` "Dirty set"; CONT-5 reuses it).
//!
//! Component values: bevy_ecs change ticks. Every mutable path in this crate goes through
//! `Mut<T>` (`EngineWorld::get_mut`, typed `Write<T>` queries) or a bevy insert (insert,
//! spawn, pool reuse, batch staging), all of which stamp the world's current change tick,
//! even when the stored value is equal. Nothing else in the engine advances that tick, so
//! the boundary calls `World::increment_change_tick` itself: at every step boundary and on
//! every world it creates. A value is dirty when its change tick is newer than the boundary.
//!
//! A step during which the ECS world was replaced (entity-batch commit, a pause toggle or a
//! restore, which build a new world) treats every entity and resource as dirty: a boundary
//! tick of the old world means nothing in the new one.
//!
//! Structural changes are the ids passed to the presentation structure marks (spawn,
//! despawn, insert, remove, reparent, pools, batches). Resources: a per-step touched set
//! filled by `EngineWorld::resource_mut` (and so `SystemWorld::resource_mut`), the change
//! journal's internal borrow and every internal resource replacement.
//!
//! The set never enters state, a checkpoint or a hash. The step sequence is serial and
//! deterministic, so the set for the same tape is the same on native and Wasm.
use crate::*;
use bevy_ecs::{change_detection::Tick, component::ComponentId};

pub(crate) struct TickDirty {
    boundary: Tick,
    world_swapped: bool,
    structural: BTreeSet<String>,
    touched: Vec<TypeId>,
}

impl TickDirty {
    /// A world just created: everything is dirty until its first boundary.
    pub(crate) fn new(ecs: &mut EcsWorld) -> Self {
        Self {
            boundary: ecs.increment_change_tick(),
            world_swapped: true,
            structural: BTreeSet::new(),
            touched: Vec::new(),
        }
    }
    pub(crate) fn mark_world_swapped(&mut self) {
        self.world_swapped = true;
    }
    pub(crate) fn mark_structural(&mut self, ids: impl IntoIterator<Item = String>) {
        self.structural.extend(ids);
    }
    pub(crate) fn touch_resource(&mut self, ty: TypeId) {
        if !self.touched.contains(&ty) {
            self.touched.push(ty);
        }
    }
}

/// What the latest step's component-local pass checked (O1 measurements). Diagnostics only.
#[doc(hidden)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComponentCheck {
    /// Changed (entity, component) values checked.
    pub components: usize,
    /// Registered component values present in the world.
    pub component_values: usize,
    /// Resource validators run, in registry name order.
    pub resources: Vec<String>,
    /// The ECS world was replaced during the step: every value was checked.
    pub world_swapped: bool,
}

/// One registered component value of the dirty set.
struct DirtyValue<'w> {
    id: &'w str,
    name: &'w str,
    binding: &'w ComponentBinding,
    entity: Entity,
}

impl EngineWorld {
    /// Close the step: later writes are newer than this boundary; the sets start empty.
    pub(crate) fn finish_tick_dirty(&mut self) {
        let dirty = &mut self.tick_dirty;
        dirty.boundary = self.ecs.increment_change_tick();
        dirty.world_swapped = false;
        dirty.structural.clear();
        dirty.touched.clear();
    }

    /// Every registered component value written, inserted or (after a world swap) present
    /// since the previous boundary, in entity id then registry name order. Also returns
    /// the number of registered values present, for diagnostics.
    fn dirty_values(&self) -> (Vec<DirtyValue<'_>>, usize) {
        let all = self.tick_dirty.world_swapped;
        let boundary = self.tick_dirty.boundary;
        let this_run = self.ecs.read_change_tick();
        let codecs: Vec<(ComponentId, &str, &ComponentBinding)> = self
            .registry
            .components
            .iter()
            .filter_map(|(name, binding)| {
                self.ecs
                    .components()
                    .get_id(binding.ty)
                    .map(|id| (id, name.as_str(), binding))
            })
            .collect();
        let mut by_archetype = BTreeMap::new();
        let mut dirty = Vec::new();
        let mut present = 0;
        for (id, meta) in &self.entities {
            let entity = self.ecs.entity(meta.entity);
            let archetype = entity.archetype();
            let members = by_archetype.entry(archetype.id()).or_insert_with(|| {
                codecs
                    .iter()
                    .filter(|(component, _, _)| archetype.contains(*component))
                    .copied()
                    .collect::<Vec<_>>()
            });
            present += members.len();
            for &(component, name, binding) in members.iter() {
                let changed = all
                    || entity
                        .get_change_ticks_by_id(component)
                        .is_some_and(|ticks| ticks.is_changed(boundary, this_run));
                if changed {
                    dirty.push(DirtyValue {
                        id,
                        name,
                        binding,
                        entity: meta.entity,
                    });
                }
            }
        }
        (dirty, present)
    }

    /// (entity id, component name) for every changed registered value since the previous
    /// step boundary; every value after a world swap.
    #[cfg_attr(not(test), allow(dead_code))] // CONT-5's dirty rows read the set.
    pub(crate) fn changed_components(&self) -> impl Iterator<Item = (&str, &str)> {
        self.dirty_values()
            .0
            .into_iter()
            .map(|value| (value.id, value.name))
    }

    /// Entities with a changed registered value or a structural mark since the previous
    /// boundary that still exist, in id order; every entity after a world swap.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn changed_entities(&self) -> impl Iterator<Item = &str> {
        let mut ids: BTreeSet<&str> = self.changed_components().map(|(id, _)| id).collect();
        if self.tick_dirty.world_swapped {
            ids.extend(self.entities.keys().map(String::as_str));
        }
        ids.extend(
            self.tick_dirty
                .structural
                .iter()
                .map(String::as_str)
                .filter(|id| self.contains(id)),
        );
        ids.into_iter()
    }

    /// Ids marked by a structural change since the previous boundary, including despawned ids.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn structural_changes(&self) -> impl Iterator<Item = &str> {
        self.tick_dirty.structural.iter().map(String::as_str)
    }

    /// Registered resources mutably borrowed or replaced since the previous boundary (all of
    /// them after a world swap), in registry name order.
    pub(crate) fn touched_resources(&self) -> impl Iterator<Item = &str> {
        let all = self.tick_dirty.world_swapped;
        self.registry
            .resources
            .iter()
            .filter(move |(_, binding)| all || self.tick_dirty.touched.contains(&binding.ty))
            .map(|(name, _)| name.as_str())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn world_swapped(&self) -> bool {
        self.tick_dirty.world_swapped
    }

    /// Component-local validation (decision 2.3): for each changed value exactly Full's
    /// per-value path, `encode` -> `validate_wire_numbers` -> `validate_component`, with no
    /// decode and no other check; then each touched resource's registered validator. Every
    /// check here is one `EngineWorld::validate` also runs on the same value, so a failure
    /// here implies a Full failure at the same step.
    pub(crate) fn validate_changed(&self, report: &mut ComponentCheck) -> Result<(), String> {
        let (dirty, present) = self.dirty_values();
        report.components = dirty.len();
        report.component_values = present;
        report.world_swapped = self.tick_dirty.world_swapped;
        report.resources.clear();
        for value in dirty {
            if let Some(encoded) = (value.binding.encode)(&self.ecs, value.entity)? {
                validate_wire_numbers(&encoded)
                    .map_err(|e| format!("Component {}: {e}", value.name))?;
                let errors = self.registry.model.validate_component(value.name, &encoded);
                if !errors.is_empty() {
                    return Err(format!(
                        "Entity {} component {}: {}",
                        value.id,
                        value.name,
                        serde_json::to_string(&errors).unwrap()
                    ));
                }
            }
        }
        for name in self.touched_resources() {
            report.resources.push(name.to_owned());
            let binding = &self.registry.resources[name];
            (binding.validate)(self.resources[name].as_ref())
                .map_err(|e| format!("Resource {name}: {e}"))?;
        }
        Ok(())
    }
}
