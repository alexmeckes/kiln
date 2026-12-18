//! One immutable pass over registered components, shared by documents, validation
//! and replay digests. Cache archetype membership only for the duration of the pass.
use crate::{ComponentBinding, EngineWorld, Entity, RuntimeComponentBinding};
use bevy_ecs::component::ComponentId;
use std::{any::Any, collections::BTreeSet};

pub(super) const SCHEMA_VERSION: u32 = 1;

pub(super) enum Projection<'a> {
    Document,
    Validation(&'a BTreeSet<String>),
    Discard,
    Digest,
}

struct Registered<'w> {
    id: ComponentId,
    name: &'w String,
    binding: &'w ComponentBinding,
    adapter: Option<&'w RuntimeComponentBinding>,
    asset_refs: bool,
}

pub(super) struct Slot<'w> {
    pub name: &'w String,
    pub binding: &'w ComponentBinding,
    pub live: Option<(&'w RuntimeComponentBinding, &'w (dyn Any + Sync))>,
}

/// Reusable archetype-codec buffers shared across scene projection and validation passes
/// on the same [`EngineWorld`] (never serialized or part of checkpoints).
#[derive(Default)]
pub(crate) struct SceneCodecsScratch {
    ranges: Vec<Option<(usize, usize, bool)>>,
    indices: Vec<usize>,
}

impl SceneCodecsScratch {
    #[cfg(test)]
    pub(crate) fn metrics(&self) -> [(usize, usize); 2] {
        [
            (self.ranges.as_ptr() as usize, self.ranges.capacity()),
            (self.indices.as_ptr() as usize, self.indices.capacity()),
        ]
    }
}

pub(super) struct SceneCodecs<'w, 's> {
    ecs: &'w crate::EcsWorld,
    registered: Vec<Registered<'w>>,
    // Each archetype has a range of codec indices and a mixed-asset flag.
    scratch: &'s mut SceneCodecsScratch,
}

impl<'w, 's> SceneCodecs<'w, 's> {
    pub fn with_scratch(
        world: &'w EngineWorld,
        projection: Projection<'_>,
        scratch: &'s mut SceneCodecsScratch,
    ) -> Self {
        let registry = &world.registry;
        let components = world.ecs.components();
        let mut registered = Vec::with_capacity(registry.components.len().min(components.len()));
        // Keep registry order for checked codec errors, independent of ECS storage.
        for (name, binding) in &registry.components {
            let Some(id) = components.get_id(binding.ty) else {
                continue;
            };
            let adapter = binding.runtime_eligible.as_ref().filter(|adapter| {
                let requested = match projection {
                    Projection::Document => false,
                    Projection::Validation(names) => names.contains(name),
                    Projection::Discard => true,
                    Projection::Digest => adapter.hash.is_some(),
                };
                requested
                    && registry.model.runtime_validation_type(name) == Some(binding.ty)
                    && registry
                        .model
                        .runtime_component_registration_matches(name, &adapter.registration)
            });
            registered.push(Registered {
                id,
                name,
                binding,
                adapter,
                asset_refs: registry.model.component_has_asset_references(name),
            });
        }
        scratch.indices.clear();
        let min_indices = registered.len().saturating_mul(2);
        if scratch.indices.capacity() < min_indices {
            scratch.indices.reserve(min_indices);
        }
        let arch_len = world.ecs.archetypes().len();
        scratch.ranges.clear();
        scratch.ranges.resize(arch_len, None);
        Self {
            ecs: &world.ecs,
            registered,
            scratch,
        }
    }

    pub fn precompute_all_archetypes(&mut self) {
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() {
                continue;
            }
            let arch_idx = archetype.id().index();
            if self.scratch.ranges[arch_idx].is_some() {
                continue;
            }
            let start = self.scratch.indices.len();
            let mut asset_components = 0usize;
            for (index, codec) in self.registered.iter().enumerate() {
                if archetype.contains(codec.id) {
                    self.scratch.indices.push(index);
                    asset_components += usize::from(codec.asset_refs);
                }
            }
            self.scratch.ranges[arch_idx] =
                Some((start, self.scratch.indices.len(), asset_components >= 2));
        }
    }

    pub fn for_entity(&mut self, entity: Entity) -> impl ExactSizeIterator<Item = Slot<'w>> + '_ {
        let ecs = self.ecs;
        let entity_ref = ecs.entity(entity);
        let archetype = entity_ref.archetype();
        let range = &mut self.scratch.ranges[archetype.id().index()];
        let indices = &mut self.scratch.indices;
        let (start, end, mixed_assets) = *range.get_or_insert_with(|| {
            let start = indices.len();
            let mut asset_components = 0;
            for (index, codec) in self.registered.iter().enumerate() {
                if archetype.contains(codec.id) {
                    indices.push(index);
                    asset_components += usize::from(codec.asset_refs);
                }
            }
            (start, indices.len(), asset_components >= 2)
        });
        let registered = &self.registered;
        self.scratch.indices[start..end].iter().map(move |&index| {
            let codec = &registered[index];
            // One ResolutionBudget must cover all asset selectors on the entity.
            let live = codec
                .adapter
                .filter(|_| !codec.asset_refs || !mixed_assets)
                .and_then(|adapter| {
                    let value = (codec.binding.read)(ecs, entity)?;
                    (adapter.eligible)(value).then_some((adapter, value))
                });
            Slot {
                name: codec.name,
                binding: codec.binding,
                live,
            }
        })
    }

    /// Read-only concurrent entity codec lookup after [`Self::precompute_all_archetypes`].
    pub fn for_entity_precomputed(
        &self,
        entity: Entity,
    ) -> impl ExactSizeIterator<Item = Slot<'w>> + '_ {
        let ecs = self.ecs;
        let entity_ref = ecs.entity(entity);
        let archetype = entity_ref.archetype();
        let (start, end, mixed_assets) = self.scratch.ranges[archetype.id().index()]
            .expect("precompute_all_archetypes covers every live entity archetype");
        let registered = &self.registered;
        self.scratch.indices[start..end].iter().map(move |&index| {
            let codec = &registered[index];
            let live = codec
                .adapter
                .filter(|_| !codec.asset_refs || !mixed_assets)
                .and_then(|adapter| {
                    let value = (codec.binding.read)(ecs, entity)?;
                    (adapter.eligible)(value).then_some((adapter, value))
                });
            Slot {
                name: codec.name,
                binding: codec.binding,
                live,
            }
        })
    }
}
