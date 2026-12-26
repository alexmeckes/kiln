//! Mode 1 (`DirectLive`) dirty-scoped watched scene validators and Mode 2 (`SceneShell`) cache.
use super::live_validators::{DirectCodecKind, DirectLiveCodecEntry};
use super::{
    CachedDirectCodec, CachedDirectLive, CachedDirectNonLive, CachedLiveGuard, CachedSceneShell,
    CachedShellCodec, CachedWatchedValidator, DirectLiveArchRange, DirectLiveState,
    MAX_SAFE_VALIDATION_TICK_DELTA, ValidationCacheMode,
};
use crate::*;

impl EngineWorld {
    /// Visit every ECS entity that may have mutated since the cached validation point.
    /// Returns `false` if the visitor short-circuits on a failure or ineligible value.
    fn for_each_dirty_validation_entity(
        &self,
        last_closed_tick: bevy_ecs::change_detection::Tick,
        last_step_seq: u64,
        last_mutation_seq: u64,
        this_run: bevy_ecs::change_detection::Tick,
        mut check_entity_changed: impl FnMut(bevy_ecs::world::EntityRef<'_>) -> bool,
        mut visit: impl FnMut(EntityHandle, Entity, &str) -> bool,
    ) -> bool {
        let step_seq = self.tick_dirty.hash_step_seq();
        let curr_needs_scan = self.tick_dirty.curr_hash_needs_ecs_scan();
        let prev_needs_scan = self.tick_dirty.prev_hash_needs_ecs_scan();
        if !curr_needs_scan && step_seq == last_step_seq {
            if self.tick_dirty.mutation_seq() == last_mutation_seq {
                return true;
            }
            for &raw in self.tick_dirty.curr_hash_dirty_handles() {
                let handle = EntityHandle(raw);
                if let Some((id, meta)) = self.entities.get_by_handle(handle)
                    && !visit(handle, meta.entity, id)
                {
                    return false;
                }
            }
            return true;
        }
        if !curr_needs_scan && !prev_needs_scan && step_seq == last_step_seq.wrapping_add(1) {
            if last_mutation_seq != self.tick_dirty.prev_mutation_seq() {
                for &raw in self.tick_dirty.prev_hash_dirty_handles() {
                    let handle = EntityHandle(raw);
                    if let Some((id, meta)) = self.entities.get_by_handle(handle)
                        && !visit(handle, meta.entity, id)
                    {
                        return false;
                    }
                }
            }
            for &raw in self.tick_dirty.curr_hash_dirty_handles() {
                let handle = EntityHandle(raw);
                if let Some((id, meta)) = self.entities.get_by_handle(handle)
                    && !visit(handle, meta.entity, id)
                {
                    return false;
                }
            }
            return true;
        }
        // Fallback when world swapped or step sequence jumped: scan Bevy change ticks.
        let _ = (last_closed_tick, this_run);
        for (&handle, &ent) in self
            .entities
            .ordered_handles()
            .iter()
            .zip(self.entities.ordered_ecs())
        {
            let entity_ref = self.ecs.entity(ent);
            if check_entity_changed(entity_ref) {
                let (id, _) = self
                    .entities
                    .get_by_handle(handle)
                    .expect("live ordered handle");
                if !visit(handle, ent, id) {
                    return false;
                }
            }
        }
        true
    }

    /// O(dirty) Mode 1 steady-state direct-live validation (with optional dirty-scoped
    /// watched scene validators and per-dirty-entity live guards). Returns `true` iff every
    /// dirty entity and any triggered watched scene validator passed with zero diagnostics;
    /// returns `false` to trigger an exact full O(N) fallback preserving bit-identical
    /// diagnostic ordering.
    pub(super) fn validate_direct_live_dirty(
        &self,
        state: &mut DirectLiveState,
        resource_versions: &[u64],
        last_closed_tick: bevy_ecs::change_detection::Tick,
        last_step_seq: u64,
        last_mutation_seq: u64,
        this_run: bevy_ecs::change_detection::Tick,
    ) -> bool {
        state.dirty_codecs.fill(false);
        state.dirty_handles.clear();
        state.dirty_validator_indices.clear();

        let codecs = &state.codecs;
        let arch_ranges = &state.arch_ranges;
        let arch_codecs = &state.arch_codecs;
        let has_any_parent = state.has_any_parent;
        let transform_codec_idx = state.transform_codec_idx;
        let has_watched = !state.watched_validators.is_empty();
        let dirty_codecs = &mut state.dirty_codecs;
        let dirty_handles = &mut state.dirty_handles;

        let mut any_dirty_ancestor_transform = false;
        let mut last_valid_texture: Option<&str> = None;
        let mut last_valid_program: Option<&str> = None;
        let mut last_valid_mesh: Option<&str> = None;

        let step_seq = self.tick_dirty.hash_step_seq();
        let effective_since_tick = if step_seq == last_step_seq.wrapping_add(1)
            && last_mutation_seq == self.tick_dirty.prev_mutation_seq()
        {
            // No mutations occurred after the prior step's validation before
            // `finish_tick_dirty()` advanced the ECS change tick, so every write
            // stamped at `last_closed_tick + 1` was already validated on that step.
            bevy_ecs::change_detection::Tick::new(last_closed_tick.get().wrapping_add(1))
        } else {
            last_closed_tick
        };

        let components_ok = self.for_each_dirty_validation_entity(
            effective_since_tick,
            last_step_seq,
            last_mutation_seq,
            this_run,
            |entity_ref| {
                let Some((start, end, _, _)) = arch_ranges[entity_ref.archetype().id().index()]
                else {
                    return true;
                };
                arch_codecs[start..end].iter().any(|&codec_idx| {
                    entity_ref
                        .get_change_ticks_by_id(codecs[codec_idx].comp_id)
                        .is_some_and(|ticks| ticks.is_changed(effective_since_tick, this_run))
                })
            },
            |handle, ent, _id| {
                let entity = self.ecs.entity(ent);
                let Some((start, end, has_live_assets, has_multi_non_live_assets)) =
                    arch_ranges[entity.archetype().id().index()]
                else {
                    return false;
                };
                let mut entity_changed = false;
                let mut entity_dirty_assets = false;
                for &codec_idx in &arch_codecs[start..end] {
                    let codec = &codecs[codec_idx];
                    if !entity
                        .get_change_ticks_by_id(codec.comp_id)
                        .is_some_and(|ticks| ticks.is_changed(effective_since_tick, this_run))
                    {
                        continue;
                    }
                    entity_changed = true;
                    dirty_codecs[codec_idx] = true;
                    if Some(codec_idx) == transform_codec_idx
                        && has_any_parent
                        && self.entity_has_children(ent)
                    {
                        any_dirty_ancestor_transform = true;
                    }
                    if codec.has_any_assets {
                        entity_dirty_assets = true;
                    }
                    let Some(live) = codec.live.as_ref() else {
                        let Some(non_live) = codec.non_live.as_ref() else {
                            return false;
                        };
                        if non_live.can_validate_typed && !codec.has_any_assets {
                            match (non_live.validate_typed_streaming)(
                                &self.ecs,
                                ent,
                                &self.registry.model,
                                &non_live.name,
                            ) {
                                Ok(Some(diags)) if diags.is_empty() => continue,
                                _ => return false,
                            }
                        }
                        let Ok(Some(encoded)) =
                            (non_live.encode_checked)(&self.ecs, ent, &non_live.name)
                        else {
                            return false;
                        };
                        if !self
                            .registry
                            .model
                            .validate_component(&non_live.name, &encoded)
                            .is_empty()
                        {
                            return false;
                        }
                        continue;
                    };
                    match live.fast_kind {
                        FastLiveKind::BuiltinTransform => {
                            if let Some(t) = entity.get::<Transform>()
                                && is_valid_builtin_transform(t)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinShape => {
                            if let Some(s) = entity.get::<Shape>()
                                && is_valid_builtin_shape(s)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinSprite => {
                            if let Some(s) = entity.get::<Sprite>()
                                && is_valid_builtin_sprite(s, &mut last_valid_texture)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinSurface => {
                            if let Some(s) = entity.get::<Surface>()
                                && is_valid_builtin_surface(s, &mut last_valid_program)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinPresentation => {
                            if let Some(p) = entity.get::<Presentation>()
                                && p.role.len() <= 96
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinMaterial => {
                            if let Some(m) = entity.get::<Material>()
                                && is_valid_builtin_material(m, &mut last_valid_texture).is_some()
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinMesh => {
                            if let Some(m) = entity.get::<Mesh>()
                                && is_valid_builtin_mesh(m, &mut last_valid_mesh)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::Generic => {}
                    }
                    let Some(value) = (live.read_ref)(entity) else {
                        return false;
                    };
                    if !(live.eligible)(value) {
                        return false;
                    }
                    let Some(live_diags) = live.validator.validate_at(value, "") else {
                        return false;
                    };
                    if !live_diags.is_empty() {
                        return false;
                    }
                }
                if entity_dirty_assets {
                    if has_multi_non_live_assets {
                        return false;
                    }
                    if has_live_assets {
                        let mut visits = 0usize;
                        let mut references = 0usize;
                        for &codec_idx in &arch_codecs[start..end] {
                            let codec = &codecs[codec_idx];
                            let Some(live) = codec.live.as_ref() else {
                                if codec.has_any_assets {
                                    return false;
                                }
                                continue;
                            };
                            if !live.has_live_assets {
                                continue;
                            }
                            let Some(value) = (live.read_ref)(entity) else {
                                return false;
                            };
                            let Some(Ok(())) = live.validator.validate_asset_refs(
                                value,
                                &mut visits,
                                &mut references,
                            ) else {
                                return false;
                            };
                        }
                    }
                }
                if entity_changed && has_watched {
                    dirty_handles.push(handle);
                }
                true
            },
        );
        if !components_ok {
            return false;
        }
        if state.watched_validators.is_empty() {
            return true;
        }

        let any_resource_dirty = state.watched_validators.iter().any(|wv| wv.watch_resources)
            && (0..self.resources.len())
                .any(|slot| resource_versions[slot] != self.tick_dirty.resource_version(slot));

        for (wv_idx, wv) in state.watched_validators.iter().enumerate() {
            let mut triggered_uncovered = (wv.watch_resources && any_resource_dirty)
                || (wv.watch_ancestor_transforms && any_dirty_ancestor_transform);
            let mut triggered_covered = false;
            if !triggered_uncovered {
                for &c_idx in &wv.watched_codec_indices {
                    if state.dirty_codecs[c_idx] {
                        if wv
                            .live_guard
                            .as_ref()
                            .is_some_and(|g| g.covered_codec_indices.contains(&c_idx))
                        {
                            triggered_covered = true;
                        } else {
                            triggered_uncovered = true;
                            break;
                        }
                    }
                }
            }
            if triggered_uncovered {
                state.dirty_validator_indices.push(wv_idx);
            } else if triggered_covered {
                let guard = wv
                    .live_guard
                    .as_ref()
                    .expect("triggered_covered implies live_guard");
                let mut guard_ok = true;
                for &handle in &state.dirty_handles {
                    if !(guard.check_dirty_entity)(self, handle) {
                        guard_ok = false;
                        break;
                    }
                }
                if !guard_ok {
                    state.dirty_validator_indices.push(wv_idx);
                }
            }
        }

        if state.dirty_validator_indices.is_empty() {
            return true;
        }

        // Only a subset of watched scene validators need to execute: reuse the cached
        // scene shell if available so clean validators are skipped completely.
        let Some(shell) = state.shell.as_deref_mut() else {
            return false;
        };
        if !shell.arch_encoded_codecs.is_empty() {
            if this_run.get().wrapping_sub(shell.last_synced_tick.get())
                >= MAX_SAFE_VALIDATION_TICK_DELTA
            {
                return false;
            }
            let sync_since = shell.last_synced_tick;
            for (id, meta) in &self.entities {
                let entity = self.ecs.entity(meta.entity);
                let Some((_, _, es, ee)) = shell.arch_ranges[entity.archetype().id().index()]
                else {
                    return false;
                };
                if es >= ee {
                    continue;
                }
                let Some(entity_def) = shell.scene.entities.get_mut(id) else {
                    return false;
                };
                for &idx in &shell.arch_encoded_codecs[es..ee] {
                    let codec = &shell.codecs[idx];
                    if !entity
                        .get_change_ticks_by_id(codec.comp_id)
                        .is_some_and(|ticks| ticks.is_changed(sync_since, this_run))
                    {
                        continue;
                    }
                    match (codec.encode_checked)(&self.ecs, meta.entity, &codec.name) {
                        Ok(Some(val)) => {
                            if let Some(slot) = entity_def.components.get_mut(&codec.name) {
                                *slot = val;
                            } else {
                                return false;
                            }
                        }
                        _ => return false,
                    }
                }
            }
            shell.last_synced_tick =
                bevy_ecs::change_detection::Tick::new(this_run.get().wrapping_sub(1));
        }

        let mut live = engine_model::RuntimeValidationValues::with_capacity(shell.total_live_slots);
        for (id, meta) in &self.entities {
            let entity = self.ecs.entity(meta.entity);
            let Some((ls, le, _, _)) = shell.arch_ranges[entity.archetype().id().index()] else {
                return false;
            };
            for &idx in &shell.arch_live_codecs[ls..le] {
                let codec = &shell.codecs[idx];
                let Some(value) = (codec.read_ref)(entity) else {
                    return false;
                };
                live.insert_sync(id, &codec.name, value);
            }
        }
        let present_refs: Vec<&str> = shell.present_names.iter().map(String::as_str).collect();
        let selected_names: Vec<&str> = state
            .dirty_validator_indices
            .iter()
            .map(|&idx| state.watched_validators[idx].name.as_str())
            .collect();
        let errors = shell.scene.validate_selected_scene_validators(
            &self.registry.model,
            (!live.is_empty()).then_some(&live),
            present_refs,
            &selected_names,
        );
        // Any error falls back to full validation to guarantee 100% bit-identical
        // diagnostic ordering and formatting.
        errors.is_empty()
    }

    pub(super) fn build_direct_live_cache(
        &self,
        direct_codecs: &[DirectLiveCodecEntry<'_>],
    ) -> Option<ValidationCacheMode> {
        let mut codecs = Vec::with_capacity(direct_codecs.len());
        let mut transform_codec_idx = None;
        for (idx, &(comp_id, name, binding, ref kind)) in direct_codecs.iter().enumerate() {
            let has_any_assets = self.registry.model.component_has_asset_references(name);
            if name.as_str() == engine_model::TRANSFORM {
                transform_codec_idx = Some(idx);
            }
            match kind {
                DirectCodecKind::Live(adapter) => {
                    let validator = self.registry.model.live_component_validator(name)?.clone();
                    let has_live_assets = validator.has_live_asset_refs();
                    codecs.push(CachedDirectCodec {
                        comp_id,
                        live: Some(CachedDirectLive {
                            read_ref: binding.read_ref,
                            eligible: Arc::clone(&adapter.eligible),
                            fast_kind: adapter.fast_kind,
                            validator,
                            has_live_assets,
                        }),
                        non_live: None,
                        has_any_assets,
                    });
                }
                DirectCodecKind::NonLive => {
                    codecs.push(CachedDirectCodec {
                        comp_id,
                        live: None,
                        non_live: Some(CachedDirectNonLive {
                            name: name.clone(),
                            encode_checked: binding.encode_checked,
                            can_validate_typed: (binding.can_validate_typed)(
                                &self.registry.model,
                                name,
                            ),
                            validate_typed_streaming: binding.validate_typed_streaming,
                        }),
                        has_any_assets,
                    });
                }
            }
        }
        let (arch_ranges, arch_codecs) = self.build_direct_live_archetypes(&codecs);
        let dirty_codecs = vec![false; codecs.len()];
        Some(ValidationCacheMode::DirectLive(Box::new(DirectLiveState {
            codecs,
            arch_ranges,
            arch_codecs,
            has_any_parent: self.has_any_parent(),
            transform_codec_idx,
            watched_validators: Vec::new(),
            shell: None,
            dirty_codecs,
            dirty_handles: Vec::new(),
            dirty_validator_indices: Vec::new(),
        })))
    }

    fn build_direct_live_archetypes(
        &self,
        codecs: &[CachedDirectCodec],
    ) -> (Vec<DirectLiveArchRange>, Vec<usize>) {
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges = vec![None; archetype_count];
        let mut arch_codecs = Vec::new();
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() {
                continue;
            }
            let start = arch_codecs.len();
            let mut has_live_assets = false;
            let mut has_non_live_assets = false;
            let mut asset_components = 0usize;
            for (codec_idx, codec) in codecs.iter().enumerate() {
                if archetype.contains(codec.comp_id) {
                    if codec.has_any_assets {
                        asset_components += 1;
                    }
                    if let Some(live) = &codec.live {
                        has_live_assets |= live.has_live_assets;
                        if codec.has_any_assets && !live.has_live_assets {
                            has_non_live_assets = true;
                        }
                    } else if codec.has_any_assets {
                        has_non_live_assets = true;
                    }
                    arch_codecs.push(codec_idx);
                }
            }
            let has_multi_non_live_assets = has_non_live_assets && asset_components >= 2;
            arch_ranges[archetype.id().index()] = Some((
                start,
                arch_codecs.len(),
                has_live_assets,
                has_multi_non_live_assets,
            ));
        }
        (arch_ranges, arch_codecs)
    }

    pub(super) fn try_build_watched_direct_live(
        &self,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
        present: &BTreeSet<&str>,
        shell: &mut Option<Box<CachedSceneShell>>,
    ) -> Option<ValidationCacheMode> {
        if present_codecs.is_empty() {
            return None;
        }
        let active_watched = self
            .registry
            .model
            .active_watched_scene_validators(present)?;
        let mut codecs = Vec::with_capacity(present_codecs.len());
        let mut codec_index_by_name: FastMap<&str, usize> = FastMap::default();
        let mut transform_codec_idx = None;
        for (idx, &(comp_id, name, binding)) in present_codecs.iter().enumerate() {
            codec_index_by_name.insert(name.as_str(), idx);
            if name.as_str() == engine_model::TRANSFORM {
                transform_codec_idx = Some(idx);
            }
            let has_any_assets = self.registry.model.component_has_asset_references(name);
            let live = binding
                .runtime_eligible
                .as_ref()
                .filter(|adapter| {
                    (!has_any_assets || self.registry.model.component_has_live_asset_refs(name))
                        && self.registry.model.runtime_validation_type(name) == Some(binding.ty)
                        && self
                            .registry
                            .model
                            .runtime_component_registration_matches(name, &adapter.registration)
                })
                .and_then(|adapter| {
                    let validator = self.registry.model.live_component_validator(name)?.clone();
                    Some(CachedDirectLive {
                        read_ref: binding.read_ref,
                        eligible: Arc::clone(&adapter.eligible),
                        fast_kind: adapter.fast_kind,
                        has_live_assets: validator.has_live_asset_refs(),
                        validator,
                    })
                });
            let non_live = live.is_none().then(|| CachedDirectNonLive {
                name: name.clone(),
                encode_checked: binding.encode_checked,
                can_validate_typed: (binding.can_validate_typed)(&self.registry.model, name),
                validate_typed_streaming: binding.validate_typed_streaming,
            });
            codecs.push(CachedDirectCodec {
                comp_id,
                live,
                non_live,
                has_any_assets,
            });
        }
        let (arch_ranges, arch_codecs) = self.build_direct_live_archetypes(&codecs);
        let mut watched_validators = Vec::with_capacity(active_watched.len());
        for (name, identity, watch) in active_watched {
            let effective = watch.effective_watched_components(present);
            let mut watched_codec_indices = Vec::new();
            for comp_name in effective {
                if let Some(&idx) = codec_index_by_name.get(comp_name) {
                    watched_codec_indices.push(idx);
                }
            }
            let live_guard = self
                .registry
                .scene_validator_guards
                .get(&name)
                .filter(|guard| Arc::ptr_eq(&guard.identity, &identity))
                .map(|guard| {
                    let covered_codec_indices = guard
                        .covered_components
                        .iter()
                        .filter_map(|comp_name| {
                            codec_index_by_name.get(comp_name.as_str()).copied()
                        })
                        .collect();
                    CachedLiveGuard {
                        covered_codec_indices,
                        check_dirty_entity: Arc::clone(&guard.check_dirty_entity),
                    }
                });
            watched_validators.push(CachedWatchedValidator {
                name,
                watched_codec_indices,
                watch_ancestor_transforms: watch.watch_ancestor_transforms,
                watch_resources: watch.watch_resources,
                live_guard,
            });
        }
        let dirty_codecs = vec![false; codecs.len()];
        Some(ValidationCacheMode::DirectLive(Box::new(DirectLiveState {
            codecs,
            arch_ranges,
            arch_codecs,
            has_any_parent: self.has_any_parent(),
            transform_codec_idx,
            watched_validators,
            shell: shell.take(),
            dirty_codecs,
            dirty_handles: Vec::new(),
            dirty_validator_indices: Vec::new(),
        })))
    }

    pub(super) fn try_build_scene_shell_box(
        &self,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
        live_names: &BTreeSet<String>,
        scene: Scene,
        actual_live_slots: usize,
        closed_tick: bevy_ecs::change_detection::Tick,
    ) -> Option<Box<CachedSceneShell>> {
        if present_codecs.is_empty() {
            return None;
        }
        let mut codecs = Vec::with_capacity(present_codecs.len());
        let mut present_names = Vec::with_capacity(present_codecs.len());
        for &(comp_id, name, binding) in present_codecs {
            let eligible = if live_names.contains(name)
                && let Some(adapter) = binding.runtime_eligible.as_ref()
                && self.registry.model.runtime_validation_type(name) == Some(binding.ty)
                && self
                    .registry
                    .model
                    .runtime_component_registration_matches(name, &adapter.registration)
            {
                Some(Arc::clone(&adapter.eligible))
            } else {
                None
            };
            present_names.push(name.clone());
            codecs.push(CachedShellCodec {
                comp_id,
                name: name.clone(),
                read_ref: binding.read_ref,
                encode_checked: binding.encode_checked,
                eligible,
                asset_refs: self.registry.model.component_has_asset_references(name),
            });
        }
        present_names.sort();
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges = vec![None; archetype_count];
        let mut arch_live_codecs = Vec::new();
        let mut arch_encoded_codecs = Vec::new();
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() {
                continue;
            }
            let mut asset_components = 0usize;
            for codec in &codecs {
                if archetype.contains(codec.comp_id) && codec.asset_refs {
                    asset_components += 1;
                }
            }
            let mixed_assets = asset_components >= 2;
            let live_start = arch_live_codecs.len();
            let enc_start = arch_encoded_codecs.len();
            for (idx, codec) in codecs.iter().enumerate() {
                if archetype.contains(codec.comp_id) {
                    if codec.eligible.is_some() && (!codec.asset_refs || !mixed_assets) {
                        arch_live_codecs.push(idx);
                    } else {
                        arch_encoded_codecs.push(idx);
                    }
                }
            }
            arch_ranges[archetype.id().index()] = Some((
                live_start,
                arch_live_codecs.len(),
                enc_start,
                arch_encoded_codecs.len(),
            ));
        }
        let mut expected_live_slots = 0usize;
        for meta in self.entities.values() {
            let arch_idx = self.ecs.entity(meta.entity).archetype().id().index();
            let (ls, le, _, _) = arch_ranges[arch_idx]?;
            expected_live_slots += le - ls;
        }
        // Only cache the shell if every live slot was withheld on this full pass (all values eligible).
        if expected_live_slots != actual_live_slots {
            return None;
        }
        Some(Box::new(CachedSceneShell {
            scene,
            codecs,
            arch_ranges,
            arch_live_codecs,
            arch_encoded_codecs,
            total_live_slots: expected_live_slots,
            present_names,
            last_synced_tick: closed_tick,
        }))
    }

    /// Update any dirty encoded components in `shell.scene` and check eligibility of dirty
    /// live components. Returns `Ok(true)` if the shell is up-to-date and ready to validate,
    /// `Ok(false)` if any dirty live value became ineligible (requiring full fallback), or
    /// `Err(e)` if a dirty encoded component failed wire-checked encoding.
    pub(super) fn sync_scene_shell_dirty(
        &self,
        shell: &mut CachedSceneShell,
        last_closed_tick: bevy_ecs::change_detection::Tick,
        last_step_seq: u64,
        last_mutation_seq: u64,
        this_run: bevy_ecs::change_detection::Tick,
    ) -> Result<bool, String> {
        let mut encode_error: Option<String> = None;
        let ok = self.for_each_dirty_validation_entity(
            last_closed_tick,
            last_step_seq,
            last_mutation_seq,
            this_run,
            |entity_ref| {
                let Some((ls, le, es, ee)) = shell.arch_ranges[entity_ref.archetype().id().index()]
                else {
                    return true;
                };
                shell.arch_live_codecs[ls..le]
                    .iter()
                    .chain(&shell.arch_encoded_codecs[es..ee])
                    .any(|&idx| {
                        entity_ref
                            .get_change_ticks_by_id(shell.codecs[idx].comp_id)
                            .is_some_and(|ticks| ticks.is_changed(last_closed_tick, this_run))
                    })
            },
            |_handle, ent, id| {
                let entity = self.ecs.entity(ent);
                let Some((ls, le, es, ee)) = shell.arch_ranges[entity.archetype().id().index()]
                else {
                    return false;
                };
                for &idx in &shell.arch_live_codecs[ls..le] {
                    let codec = &shell.codecs[idx];
                    let Some(value) = (codec.read_ref)(entity) else {
                        return false;
                    };
                    if let Some(eligible) = codec.eligible.as_ref()
                        && !(eligible)(value)
                    {
                        return false;
                    }
                }
                if es < ee {
                    let Some(entity_def) = shell.scene.entities.get_mut(id) else {
                        return false;
                    };
                    for &idx in &shell.arch_encoded_codecs[es..ee] {
                        let codec = &shell.codecs[idx];
                        if !entity
                            .get_change_ticks_by_id(codec.comp_id)
                            .is_some_and(|ticks| ticks.is_changed(last_closed_tick, this_run))
                        {
                            continue;
                        }
                        match (codec.encode_checked)(&self.ecs, ent, &codec.name) {
                            Ok(Some(val)) => {
                                if let Some(slot) = entity_def.components.get_mut(&codec.name) {
                                    *slot = val;
                                } else {
                                    return false;
                                }
                            }
                            Ok(None) => return false,
                            Err(err) => {
                                encode_error = Some(err);
                                return false;
                            }
                        }
                    }
                }
                true
            },
        );
        if let Some(err) = encode_error {
            return Err(err);
        }
        if ok {
            shell.last_synced_tick =
                bevy_ecs::change_detection::Tick::new(this_run.get().wrapping_sub(1));
        }
        Ok(ok)
    }
}
