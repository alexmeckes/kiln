//! Direct typed live validators, hierarchy cycle checks, and archetype-level guards.
use super::{SURFACE_SUPPORTED_GEOMETRY, WorldValidationScratch, with_world_validation_scratch};
use crate::*;

pub(crate) enum DirectCodecKind<'a> {
    Live(&'a RuntimeComponentBinding),
    NonLive,
}

pub(crate) type DirectLiveCodecEntry<'a> = (
    bevy_ecs::component::ComponentId,
    &'a String,
    &'a ComponentBinding,
    DirectCodecKind<'a>,
);

#[derive(Default)]
struct FastLiveAssetCache<'a> {
    last_valid_texture: Option<&'a str>,
    last_valid_program: Option<&'a str>,
    last_valid_mesh: Option<&'a str>,
}

#[derive(Default)]
struct EntityValidationState<'w> {
    path: String,
    asset_cache: FastLiveAssetCache<'w>,
    diagnostics: Vec<engine_model::Diagnostic>,
    any_parent: bool,
}

#[inline]
fn ensure_entity_path(path: &mut String, id: &str, canonical_uuid: bool) {
    if path.is_empty() {
        path.push_str("/entities/");
        if canonical_uuid {
            path.push_str(id);
        } else {
            path.push_str(&engine_model::pointer_segment_escaped(id));
        }
    }
}

/// Fast-path validation for built-in typed components. Returns `Some((delta_visits, delta_refs))`
/// when the fast validator accepts the component, or `None` to fall back to the generic live
/// validator path.
#[inline]
fn try_fast_live_component<'w>(
    fast_kind: FastLiveKind,
    entity: bevy_ecs::world::EntityRef<'w>,
    has_live_assets: bool,
    has_asset_error: bool,
    visits: usize,
    references: usize,
    cache: &mut FastLiveAssetCache<'w>,
) -> Option<(usize, usize)> {
    match fast_kind {
        FastLiveKind::BuiltinTransform => entity
            .get::<Transform>()
            .filter(|t| is_valid_builtin_transform(t))
            .map(|_| (0, 0)),
        FastLiveKind::BuiltinShape => entity
            .get::<Shape>()
            .filter(|s| is_valid_builtin_shape(s))
            .map(|_| (0, 0)),
        FastLiveKind::BuiltinSprite => {
            let asset_budget_ok = !has_live_assets
                || has_asset_error
                || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                    && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
            if asset_budget_ok
                && let Some(s) = entity.get::<Sprite>()
                && is_valid_builtin_sprite(s, &mut cache.last_valid_texture)
            {
                Some((2, 1))
            } else {
                None
            }
        }
        FastLiveKind::BuiltinSurface => {
            let asset_budget_ok = !has_live_assets
                || has_asset_error
                || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                    && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
            if asset_budget_ok
                && let Some(s) = entity.get::<Surface>()
                && is_valid_builtin_surface(s, &mut cache.last_valid_program)
            {
                Some((2, 1))
            } else {
                None
            }
        }
        FastLiveKind::BuiltinPresentation => entity
            .get::<Presentation>()
            .filter(|p| p.role.len() <= 96)
            .map(|_| (0, 0)),
        FastLiveKind::BuiltinMaterial => {
            if let Some(m) = entity.get::<Material>()
                && let Some((m_visits, m_refs)) =
                    is_valid_builtin_material(m, &mut cache.last_valid_texture)
                && (!has_live_assets
                    || has_asset_error
                    || (visits + m_visits <= engine_model::MAX_ASSET_REFERENCE_VISITS
                        && references + m_refs <= engine_model::MAX_RESOLVED_ASSET_REFERENCES))
            {
                Some((m_visits, m_refs))
            } else {
                None
            }
        }
        FastLiveKind::BuiltinMesh => {
            let asset_budget_ok = !has_live_assets
                || has_asset_error
                || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                    && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
            if asset_budget_ok
                && let Some(m) = entity.get::<Mesh>()
                && is_valid_builtin_mesh(m, &mut cache.last_valid_mesh)
            {
                Some((2, 1))
            } else {
                None
            }
        }
        FastLiveKind::Generic => None,
    }
}

struct DirectLiveEntityContext<'a, 's, F, G> {
    ecs: &'a EcsWorld,
    entities: &'a entity_table::EntityTable,
    model: &'a engine_model::ComponentRegistry,
    scene_id: &'a str,
    codecs: &'a [DirectLiveCodecEntry<'a>],
    missing_reqs: &'s [(usize, usize)],
    reparent: Option<(&'a str, Option<&'a str>)>,
    bail_on_error: bool,
    skip: &'a F,
    get_validator: &'a G,
}

impl<'a, 's, F, G> DirectLiveEntityContext<'a, 's, F, G>
where
    F: Fn(&str) -> bool,
    G: Fn(usize) -> Option<&'a engine_model::LiveComponentValidation>,
{
    #[inline]
    fn push_missing_component_diags(
        &self,
        diagnostics: &mut Vec<engine_model::Diagnostic>,
        path: &mut String,
        id: &str,
        canonical_uuid: bool,
        missing: &std::ops::Range<usize>,
    ) {
        if !missing.is_empty() {
            ensure_entity_path(path, id, canonical_uuid);
            for &(c_idx, r_idx) in &self.missing_reqs[missing.clone()] {
                let req_name = &self.model.component_requires(self.codecs[c_idx].1)[r_idx];
                diagnostics.push(engine_model::Diagnostic::new(
                    "missing_component",
                    format!("{path}/components"),
                    format!("This entity requires component {req_name}."),
                ));
            }
        }
    }

    /// Validate entity metadata and all archetype member components in-place.
    /// Returns `false` if validation must bail to full scene projection fallback.
    #[inline]
    fn validate_entity<'w>(
        &self,
        id: &str,
        meta: &EntityMeta,
        entity: bevy_ecs::world::EntityRef<'w>,
        members: &[(usize, std::ops::Range<usize>)],
        has_live_assets: bool,
        state: &mut EntityValidationState<'w>,
    ) -> bool {
        let path = &mut state.path;
        let diagnostics = &mut state.diagnostics;
        path.clear();
        if !meta.canonical_uuid {
            ensure_entity_path(path, id, false);
            engine_model::validate_id(id, path, diagnostics);
        }
        if id == self.scene_id {
            ensure_entity_path(path, id, meta.canonical_uuid);
            diagnostics.push(engine_model::Diagnostic::new(
                "duplicate_id",
                path.as_str(),
                "The scene and an entity cannot share an ID.",
            ));
        }
        if !meta.label_valid {
            let before_label = diagnostics.len();
            engine_model::validate_label(&meta.label, "", diagnostics);
            if diagnostics.len() > before_label {
                ensure_entity_path(path, id, meta.canonical_uuid);
                for diag in &mut diagnostics[before_label..] {
                    diag.path = format!("{path}/label");
                }
            }
        }
        let effective_parent = if let Some((target, new_parent)) = self.reparent
            && id == target
        {
            new_parent
        } else {
            meta.parent.as_deref()
        };
        if let Some(parent) = effective_parent {
            state.any_parent = true;
            let before_parent = diagnostics.len();
            engine_model::validate_id(parent, "", diagnostics);
            let missing_parent = !self.entities.contains_key(parent) || (self.skip)(parent);
            if diagnostics.len() > before_parent || missing_parent {
                ensure_entity_path(path, id, meta.canonical_uuid);
                let parent_path = format!("{path}/parent");
                for diag in &mut diagnostics[before_parent..] {
                    diag.path = parent_path.clone();
                }
                if missing_parent {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "missing_parent",
                        parent_path,
                        format!("Parent entity {parent} does not exist."),
                    ));
                }
            }
        }
        if self.bail_on_error && !diagnostics.is_empty() {
            return false;
        }
        if members.len() > engine_model::MAX_COMPONENTS_PER_ENTITY {
            return false;
        }
        let mut visits = 0usize;
        let mut references = 0usize;
        let mut asset_error: Option<engine_model::Diagnostic> = None;
        for &(codec_idx, ref missing) in members {
            let (_, comp_name, binding, ref kind) = self.codecs[codec_idx];
            let adapter = match kind {
                DirectCodecKind::Live(adapter) => adapter,
                DirectCodecKind::NonLive => {
                    let Some(typed_diags) =
                        (binding.validate_typed_only)(self.ecs, entity.id(), self.model, comp_name)
                    else {
                        return false;
                    };
                    if !typed_diags.is_empty() {
                        ensure_entity_path(path, id, meta.canonical_uuid);
                        let segment = engine_model::pointer_segment_escaped(comp_name);
                        for mut diag in typed_diags {
                            diag.path = format!("{path}/components/{segment}{}", diag.path);
                            diagnostics.push(diag);
                        }
                    }
                    self.push_missing_component_diags(
                        diagnostics,
                        path,
                        id,
                        meta.canonical_uuid,
                        missing,
                    );
                    continue;
                }
            };
            if let Some((delta_visits, delta_refs)) = try_fast_live_component(
                adapter.fast_kind,
                entity,
                has_live_assets,
                asset_error.is_some(),
                visits,
                references,
                &mut state.asset_cache,
            ) {
                self.push_missing_component_diags(
                    diagnostics,
                    path,
                    id,
                    meta.canonical_uuid,
                    missing,
                );
                if has_live_assets && asset_error.is_none() {
                    visits += delta_visits;
                    references += delta_refs;
                }
                continue;
            }
            let Some(validator) = (self.get_validator)(codec_idx) else {
                return false;
            };
            let Some(value) = (binding.read_ref)(entity) else {
                return false;
            };
            if !(adapter.eligible)(value) {
                return false;
            }
            let Some(live_diags) = validator.validate_at(value, "") else {
                return false;
            };
            if !live_diags.is_empty() {
                ensure_entity_path(path, id, meta.canonical_uuid);
                let segment = engine_model::pointer_segment_escaped(comp_name);
                for mut diag in live_diags {
                    diag.path = format!("{path}/components/{segment}{}", diag.path);
                    diagnostics.push(diag);
                }
            }
            self.push_missing_component_diags(diagnostics, path, id, meta.canonical_uuid, missing);
            // Shared per-entity asset-reference budget matching `Scene::validate_registry_values`.
            // Deferred until after all component diagnostics on this entity so diagnostic order
            // and ineligible-value fallback remain identical.
            if has_live_assets && asset_error.is_none() && validator.has_live_asset_refs() {
                let Some(asset_result) =
                    validator.validate_asset_refs(value, &mut visits, &mut references)
                else {
                    return false;
                };
                if let Err(mut error) = asset_result {
                    ensure_entity_path(path, id, meta.canonical_uuid);
                    let segment = engine_model::pointer_segment_escaped(comp_name);
                    error.path = format!("{path}/components/{segment}{}", error.path);
                    asset_error = Some(error);
                }
            }
        }
        if let Some(error) = asset_error {
            diagnostics.push(error);
        }
        !(self.bail_on_error && !diagnostics.is_empty())
    }
}

impl EngineWorld {
    fn validate_world_hierarchy_filtered(
        &self,
        diagnostics: &mut Vec<engine_model::Diagnostic>,
        skip: &impl Fn(&str) -> bool,
        reparent: Option<(&str, Option<&str>)>,
        has_skip: bool,
        scratch: &mut WorldValidationScratch,
    ) {
        scratch.hierarchy_finished.clear();
        if reparent.is_none() && !has_skip {
            // Fast path: walk derived `Entity -> Option<Entity>` parent cache directly
            // with zero BTreeMap lookups or String comparisons. Resolve entity IDs lazily
            // from `RuntimeEntityId` only if a cycle diagnostic is emitted.
            let cache = self.hierarchy.lock().unwrap();
            for meta in self.entities.values() {
                let start_ent = meta.entity;
                if scratch.hierarchy_finished.contains(&start_ent) {
                    continue;
                }
                let Some(Some(_)) = cache.parents.get(&start_ent) else {
                    scratch.hierarchy_finished.insert(start_ent);
                    continue;
                };
                scratch.hierarchy_chain_vec.clear();
                scratch.hierarchy_chain_set.clear();
                let mut use_set = false;
                let mut current = Some(start_ent);
                while let Some(ent) = current {
                    if scratch.hierarchy_finished.contains(&ent) {
                        break;
                    }
                    let duplicate = if use_set {
                        !scratch.hierarchy_chain_set.insert(ent)
                    } else if scratch.hierarchy_chain_vec.contains(&ent) {
                        true
                    } else {
                        scratch.hierarchy_chain_vec.push(ent);
                        if scratch.hierarchy_chain_vec.len() == 16 {
                            use_set = true;
                            scratch
                                .hierarchy_chain_set
                                .extend(scratch.hierarchy_chain_vec.iter().copied());
                        }
                        false
                    };
                    if duplicate {
                        let id = self
                            .ecs
                            .get::<typed_queries::RuntimeEntityId>(ent)
                            .expect("Live entity has RuntimeEntityId")
                            .id
                            .as_ref();
                        diagnostics.push(engine_model::Diagnostic::new(
                            "hierarchy_cycle",
                            format!(
                                "/entities/{}/parent",
                                engine_model::pointer_segment_escaped(id)
                            ),
                            "Entity parenting forms a cycle.",
                        ));
                        break;
                    }
                    current = cache.parents.get(&ent).copied().flatten();
                }
                if use_set {
                    scratch
                        .hierarchy_finished
                        .extend(scratch.hierarchy_chain_set.drain());
                } else {
                    scratch
                        .hierarchy_finished
                        .extend(scratch.hierarchy_chain_vec.iter().copied());
                }
            }
            return;
        }
        let effective_parent_entry = |id: &str, meta: &EntityMeta| -> Option<(&str, &EntityMeta)> {
            let parent_id = if let Some((target, new_parent)) = reparent
                && id == target
            {
                new_parent
            } else {
                meta.parent.as_deref()
            }?;
            if skip(parent_id) {
                return None;
            }
            self.entities.get_key_value(parent_id)
        };
        for (start_id, start_meta) in &self.entities {
            if skip(start_id)
                || scratch.hierarchy_finished.contains(&start_meta.entity)
                || effective_parent_entry(start_id, start_meta).is_none()
            {
                continue;
            }
            scratch.hierarchy_chain_vec.clear();
            scratch.hierarchy_chain_set.clear();
            let mut use_set = false;
            let mut current = Some((start_id, start_meta));
            while let Some((id, meta)) = current {
                let ent = meta.entity;
                if scratch.hierarchy_finished.contains(&ent) {
                    break;
                }
                let duplicate = if use_set {
                    !scratch.hierarchy_chain_set.insert(ent)
                } else if scratch.hierarchy_chain_vec.contains(&ent) {
                    true
                } else {
                    scratch.hierarchy_chain_vec.push(ent);
                    if scratch.hierarchy_chain_vec.len() == 16 {
                        use_set = true;
                        scratch
                            .hierarchy_chain_set
                            .extend(scratch.hierarchy_chain_vec.iter().copied());
                    }
                    false
                };
                if duplicate {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "hierarchy_cycle",
                        format!(
                            "/entities/{}/parent",
                            engine_model::pointer_segment_escaped(id)
                        ),
                        "Entity parenting forms a cycle.",
                    ));
                    break;
                }
                current = effective_parent_entry(id, meta);
            }
            if use_set {
                scratch
                    .hierarchy_finished
                    .extend(scratch.hierarchy_chain_set.drain());
            } else {
                scratch
                    .hierarchy_finished
                    .extend(scratch.hierarchy_chain_vec.iter().copied());
            }
        }
    }

    /// Zero-Scene direct validation fast path when no scene validator is active
    /// and every present component type has an enabled, matching live validator.
    /// Runs eligibility and semantic validation in a single entity pass, bailing
    /// cleanly to `Ok(None)` on any ineligible value or structural limit violation
    /// so the caller falls back to `scene_projection` with bit-identical
    /// projection-first error ordering.
    pub(super) fn validate_direct_live(
        &self,
        codecs: &[DirectLiveCodecEntry<'_>],
    ) -> Result<Option<()>, String> {
        self.validate_direct_live_filtered_inner(codecs, |_| false, false, None, false)
    }

    pub(crate) fn validate_direct_live_filtered(
        &self,
        codecs: &[DirectLiveCodecEntry<'_>],
        skip: impl Fn(&str) -> bool + Sync,
        reparent: Option<(&str, Option<&str>)>,
        bail_on_error: bool,
    ) -> Result<Option<()>, String> {
        self.validate_direct_live_filtered_inner(codecs, skip, true, reparent, bail_on_error)
    }

    fn validate_direct_live_filtered_inner(
        &self,
        codecs: &[DirectLiveCodecEntry<'_>],
        skip: impl Fn(&str) -> bool + Sync,
        has_skip: bool,
        reparent: Option<(&str, Option<&str>)>,
        bail_on_error: bool,
    ) -> Result<Option<()>, String> {
        const PARALLEL_LIVE_VALIDATION_THRESHOLD: usize = 512;
        const PARALLEL_LIVE_VALIDATION_MIN_CHUNK: usize = 64;
        const STACK_VALIDATORS: usize = 64;

        if self.entities.len() > engine_model::MAX_ENTITIES {
            return Ok(None);
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::ModelValidation,
        );
        // Resolve live validators once per component type without allocating on <= 64 codecs.
        let mut stack_validators: [Option<&engine_model::LiveComponentValidation>;
            STACK_VALIDATORS] = [None; STACK_VALIDATORS];
        let mut heap_validators: Option<Vec<Option<&engine_model::LiveComponentValidation>>> = None;
        let mut has_non_live = false;
        if codecs.len() <= STACK_VALIDATORS {
            for (slot, (_, name, _, kind)) in
                stack_validators[..codecs.len()].iter_mut().zip(codecs)
            {
                match kind {
                    DirectCodecKind::Live(_) => {
                        let Some(validator) = self.registry.model.live_component_validator(name)
                        else {
                            return Ok(None);
                        };
                        *slot = Some(validator);
                    }
                    DirectCodecKind::NonLive => {
                        has_non_live = true;
                        *slot = None;
                    }
                }
            }
        } else {
            let mut vec = Vec::with_capacity(codecs.len());
            for (_, name, _, kind) in codecs {
                match kind {
                    DirectCodecKind::Live(_) => {
                        let Some(validator) = self.registry.model.live_component_validator(name)
                        else {
                            return Ok(None);
                        };
                        vec.push(Some(validator));
                    }
                    DirectCodecKind::NonLive => {
                        has_non_live = true;
                        vec.push(None);
                    }
                }
            }
            heap_validators = Some(vec);
        }
        let get_validator = |codec_idx: usize| -> Option<&engine_model::LiveComponentValidation> {
            match heap_validators.as_deref() {
                Some(vec) => vec[codec_idx],
                None => stack_validators[codec_idx],
            }
        };

        // For mixed worlds (live + non-live typed components), run projection-equivalent wire
        // checks BEFORE any semantic validation:
        // 1) Verify every live component is eligible (pure read-only) so we never speculatively
        //    serialize a non-live component and then fall back to `scene_projection`.
        // 2) Run zero-DOM streaming `check_wire_typed` on non-live components in exact canonical
        //    entity/component order, returning wire errors immediately without re-serializing.
        if has_non_live {
            let mut live_ids_by_arch: Vec<Option<Vec<usize>>> =
                vec![None; self.ecs.archetypes().len()];
            let mut non_live_ids_by_arch: Vec<Option<Vec<usize>>> =
                vec![None; self.ecs.archetypes().len()];
            for archetype in self.ecs.archetypes().iter() {
                if archetype.is_empty() {
                    continue;
                }
                let mut live_list = Vec::new();
                let mut non_live_list = Vec::new();
                for (codec_idx, &(comp_id, _, _, ref kind)) in codecs.iter().enumerate() {
                    if archetype.contains(comp_id) {
                        match kind {
                            DirectCodecKind::Live(_) => live_list.push(codec_idx),
                            DirectCodecKind::NonLive => non_live_list.push(codec_idx),
                        }
                    }
                }
                live_ids_by_arch[archetype.id().index()] = Some(live_list);
                non_live_ids_by_arch[archetype.id().index()] = Some(non_live_list);
            }
            for (id, meta) in &self.entities {
                if skip(id) {
                    continue;
                }
                let entity = self.ecs.entity(meta.entity);
                let arch_idx = entity.archetype().id().index();
                if let Some(live_list) = live_ids_by_arch[arch_idx].as_deref() {
                    for &codec_idx in live_list {
                        let (_, _, binding, ref kind) = codecs[codec_idx];
                        let DirectCodecKind::Live(adapter) = kind else {
                            continue;
                        };
                        let Some(value) = (binding.read_ref)(entity) else {
                            return Ok(None);
                        };
                        if !(adapter.eligible)(value) {
                            return Ok(None);
                        }
                    }
                }
            }
            for (id, meta) in &self.entities {
                if skip(id) {
                    continue;
                }
                let entity = self.ecs.entity(meta.entity);
                let arch_idx = entity.archetype().id().index();
                if let Some(non_live_list) = non_live_ids_by_arch[arch_idx].as_deref() {
                    for &codec_idx in non_live_list {
                        let (_, comp_name, binding, _) = codecs[codec_idx];
                        match (binding.check_wire_typed)(&self.ecs, meta.entity, comp_name) {
                            Ok(canonical_hash::InsertWireStatus::Clean) => {}
                            Ok(canonical_hash::InsertWireStatus::NeedsJsonFallback) => {
                                return Ok(None);
                            }
                            Err(err) => {
                                if bail_on_error {
                                    return Ok(None);
                                }
                                return Err(err);
                            }
                        }
                    }
                }
            }
        }

        with_world_validation_scratch(|scratch| {
            let archetype_count = self.ecs.archetypes().len();
            scratch.arch_ranges.clear();
            scratch.arch_ranges.resize(archetype_count, None);
            scratch.arch_codecs.clear();
            scratch.missing_req_indices.clear();
            scratch.codec_req_ranges.clear();
            scratch.codec_req_ids.clear();
            for (_, name, _, _) in codecs {
                let first = scratch.codec_req_ids.len();
                for (req_idx, req) in self
                    .registry
                    .model
                    .component_requires(name)
                    .iter()
                    .enumerate()
                {
                    let req_id = self
                        .registry
                        .components
                        .get(req)
                        .and_then(|b| self.ecs.components().get_id(b.ty));
                    scratch.codec_req_ids.push((req_idx, req_id));
                }
                scratch
                    .codec_req_ranges
                    .push(first..scratch.codec_req_ids.len());
            }

            let mut diagnostics = Vec::new();
            engine_model::validate_id(&self.scene_id, "/id", &mut diagnostics);
            engine_model::validate_label(&self.scene_label, "/label", &mut diagnostics);
            if bail_on_error && !diagnostics.is_empty() {
                return Ok(None);
            }

            let mut any_parent = false;
            if self.entities.len() >= PARALLEL_LIVE_VALIDATION_THRESHOLD
                && parallel::worker_count() > 1
            {
                let entries: Vec<(&str, &EntityMeta)> =
                    self.entities.iter().filter(|(id, _)| !skip(id)).collect();
                if entries.len() >= PARALLEL_LIVE_VALIDATION_THRESHOLD {
                    for archetype in self.ecs.archetypes().iter() {
                        if archetype.is_empty() {
                            continue;
                        }
                        let arch_idx = archetype.id().index();
                        let s = scratch.arch_codecs.len();
                        let mut has_live_assets = false;
                        for (codec_idx, &(comp_id, _, _, _)) in codecs.iter().enumerate() {
                            if archetype.contains(comp_id) {
                                if get_validator(codec_idx).is_some_and(|v| v.has_live_asset_refs())
                                {
                                    has_live_assets = true;
                                }
                                let first = scratch.missing_req_indices.len();
                                let req_range = scratch.codec_req_ranges[codec_idx].clone();
                                for &(req_idx, req_id) in &scratch.codec_req_ids[req_range] {
                                    if !req_id.is_some_and(|id| archetype.contains(id)) {
                                        scratch.missing_req_indices.push((codec_idx, req_idx));
                                    }
                                }
                                scratch
                                    .arch_codecs
                                    .push((codec_idx, first..scratch.missing_req_indices.len()));
                            }
                        }
                        scratch.arch_ranges[arch_idx] =
                            Some((s, scratch.arch_codecs.len(), has_live_assets));
                    }

                    let arch_ranges_ref = &scratch.arch_ranges;
                    let arch_codecs_ref = &scratch.arch_codecs;
                    let ctx = DirectLiveEntityContext {
                        ecs: &self.ecs,
                        entities: &self.entities,
                        model: &self.registry.model,
                        scene_id: &self.scene_id,
                        codecs,
                        missing_reqs: &scratch.missing_req_indices,
                        reparent,
                        bail_on_error,
                        skip: &skip,
                        get_validator: &get_validator,
                    };

                    let chunks = parallel::map_chunks(
                        entries.len(),
                        PARALLEL_LIVE_VALIDATION_MIN_CHUNK,
                        |range| -> Option<(Vec<engine_model::Diagnostic>, bool)> {
                            let mut state = EntityValidationState::default();
                            for &(id, meta) in &entries[range] {
                                let entity = ctx.ecs.entity(meta.entity);
                                let arch_idx = entity.archetype().id().index();
                                let (start, end, has_live_assets) = arch_ranges_ref[arch_idx]
                                    .expect("precomputed archetype covers live entity");
                                if !ctx.validate_entity(
                                    id,
                                    meta,
                                    entity,
                                    &arch_codecs_ref[start..end],
                                    has_live_assets,
                                    &mut state,
                                ) {
                                    return None;
                                }
                            }
                            Some((state.diagnostics, state.any_parent))
                        },
                    );

                    for chunk in chunks {
                        let Some((chunk_diags, chunk_any_parent)) = chunk else {
                            return Ok(None);
                        };
                        any_parent |= chunk_any_parent;
                        diagnostics.extend(chunk_diags);
                    }
                    if any_parent {
                        self.validate_world_hierarchy_filtered(
                            &mut diagnostics,
                            &skip,
                            reparent,
                            has_skip,
                            scratch,
                        );
                    }
                    if !diagnostics.is_empty() {
                        if bail_on_error {
                            return Ok(None);
                        }
                        return Err(serde_json::to_string(&diagnostics).unwrap());
                    }
                    return Ok(Some(()));
                }
            }

            // Format `/entities/<id>` lazily only when an entity emits a diagnostic, avoiding
            // per-entity and per-component string formatting on valid frames.
            let mut state = EntityValidationState {
                diagnostics,
                any_parent,
                ..Default::default()
            };
            for (id, meta) in &self.entities {
                if skip(id) {
                    continue;
                }
                let entity = self.ecs.entity(meta.entity);
                let archetype = entity.archetype();
                let arch_idx = archetype.id().index();
                let (start, end, has_live_assets) = *scratch.arch_ranges[arch_idx]
                    .get_or_insert_with(|| {
                        let s = scratch.arch_codecs.len();
                        let mut has_live_assets = false;
                        for (codec_idx, &(comp_id, _, _, _)) in codecs.iter().enumerate() {
                            if archetype.contains(comp_id) {
                                if get_validator(codec_idx).is_some_and(|v| v.has_live_asset_refs())
                                {
                                    has_live_assets = true;
                                }
                                // Record missing siblings per member so their diagnostics
                                // follow that member's own validation errors.
                                let first = scratch.missing_req_indices.len();
                                let req_range = scratch.codec_req_ranges[codec_idx].clone();
                                for &(req_idx, req_id) in &scratch.codec_req_ids[req_range] {
                                    if !req_id.is_some_and(|id| archetype.contains(id)) {
                                        scratch.missing_req_indices.push((codec_idx, req_idx));
                                    }
                                }
                                scratch
                                    .arch_codecs
                                    .push((codec_idx, first..scratch.missing_req_indices.len()));
                            }
                        }
                        (s, scratch.arch_codecs.len(), has_live_assets)
                    });
                let ctx = DirectLiveEntityContext {
                    ecs: &self.ecs,
                    entities: &self.entities,
                    model: &self.registry.model,
                    scene_id: &self.scene_id,
                    codecs,
                    missing_reqs: &scratch.missing_req_indices,
                    reparent,
                    bail_on_error,
                    skip: &skip,
                    get_validator: &get_validator,
                };
                if !ctx.validate_entity(
                    id,
                    meta,
                    entity,
                    &scratch.arch_codecs[start..end],
                    has_live_assets,
                    &mut state,
                ) {
                    return Ok(None);
                }
            }
            let EntityValidationState {
                mut diagnostics,
                any_parent,
                ..
            } = state;
            if any_parent {
                self.validate_world_hierarchy_filtered(
                    &mut diagnostics,
                    &skip,
                    reparent,
                    has_skip,
                    scratch,
                );
            }
            if !diagnostics.is_empty() {
                if bail_on_error {
                    return Ok(None);
                }
                return Err(serde_json::to_string(&diagnostics).unwrap());
            }
            Ok(Some(()))
        })
    }

    /// Verify in O(archetypes) that every non-empty ECS archetype carrying `engine.surface@1`
    /// also carries one of the supported geometry or trail-emitter components required by the
    /// built-in `engine.render_extensions.owners@1` scene validator.
    fn all_surface_archetypes_have_supported_geometry(
        &self,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
    ) -> bool {
        let Some(&(surface_id, _, _)) = present_codecs
            .iter()
            .find(|(_, name, _)| name.as_str() == "engine.surface@1")
        else {
            return true;
        };
        let mut geometry_ids = [None; SURFACE_SUPPORTED_GEOMETRY.len()];
        let mut geometry_len = 0usize;
        for &(id, name, _) in present_codecs {
            if SURFACE_SUPPORTED_GEOMETRY.contains(&name.as_str()) {
                geometry_ids[geometry_len] = Some(id);
                geometry_len += 1;
            }
        }
        if geometry_len == 0 {
            return false;
        }
        let geometry_ids = &geometry_ids[..geometry_len];
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() || !archetype.contains(surface_id) {
                continue;
            }
            if !geometry_ids
                .iter()
                .flatten()
                .any(|&geom_id| archetype.contains(geom_id))
            {
                return false;
            }
        }
        true
    }

    /// Verify in O(archetypes) that every non-empty ECS archetype carrying `engine.sprite@1`
    /// carries neither `engine.shape@1` nor `engine.mesh@1`, matching `engine.presentation2d@1`
    /// when `camera2d`, `tilemap`, and `light2d_receiver` are absent.
    fn all_sprite_archetypes_conflict_free(
        &self,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
    ) -> bool {
        if self.entities.len() > engine_model::MAX_ENTITIES {
            return false;
        }
        let Some(&(sprite_id, _, _)) = present_codecs
            .iter()
            .find(|(_, name, _)| name.as_str() == "engine.sprite@1")
        else {
            return true;
        };
        let shape_id = present_codecs
            .iter()
            .find(|(_, name, _)| name.as_str() == engine_model::SHAPE)
            .map(|&(id, _, _)| id);
        let mesh_id = present_codecs
            .iter()
            .find(|(_, name, _)| name.as_str() == "engine.mesh@1")
            .map(|&(id, _, _)| id);
        if shape_id.is_none() && mesh_id.is_none() {
            return true;
        }
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() || !archetype.contains(sprite_id) {
                continue;
            }
            if shape_id.is_some_and(|id| archetype.contains(id))
                || mesh_id.is_some_and(|id| archetype.contains(id))
            {
                return false;
            }
        }
        true
    }

    pub(crate) fn direct_live_codecs<'a>(
        &'a self,
        present_codecs: &[(
            bevy_ecs::component::ComponentId,
            &'a String,
            &'a ComponentBinding,
        )],
        present: &BTreeSet<&str>,
        live_names: &BTreeSet<String>,
    ) -> Option<Vec<DirectLiveCodecEntry<'a>>> {
        if self.registry.model.has_active_scene_validators(present) {
            let mut active_handled = false;
            if self
                .registry
                .model
                .active_scene_validators_only_builtin_surface_owners(present)
                && self.all_surface_archetypes_have_supported_geometry(present_codecs)
            {
                active_handled = true;
            } else if present.contains("engine.sprite@1")
                && !present.contains("engine.camera2d@1")
                && !present.contains("engine.tilemap@1")
                && !present.contains(engine_model::LIGHT2D_RECEIVER)
                && !self
                    .registry
                    .model
                    .has_active_scene_validators(&BTreeSet::from(["engine.sprite@1"]))
                && self.all_sprite_archetypes_conflict_free(present_codecs)
            {
                let mut without_sprite = present.clone();
                without_sprite.remove("engine.sprite@1");
                if !self
                    .registry
                    .model
                    .has_active_scene_validators(&without_sprite)
                    || (self
                        .registry
                        .model
                        .active_scene_validators_only_builtin_surface_owners(&without_sprite)
                        && self.all_surface_archetypes_have_supported_geometry(present_codecs))
                {
                    active_handled = true;
                }
            }
            if !active_handled {
                return None;
            }
        }
        let mut direct_codecs = Vec::with_capacity(present_codecs.len());
        for &(id, name, binding) in present_codecs {
            if live_names.contains(name)
                && let Some(adapter) = &binding.runtime_eligible
                && (!self.registry.model.component_has_asset_references(name)
                    || self.registry.model.component_has_live_asset_refs(name))
                && self.registry.model.runtime_validation_type(name) == Some(binding.ty)
                && self
                    .registry
                    .model
                    .runtime_component_registration_matches(name, &adapter.registration)
            {
                direct_codecs.push((id, name, binding, DirectCodecKind::Live(adapter)));
            } else if (binding.can_validate_typed)(&self.registry.model, name)
                && !self.registry.model.component_has_asset_references(name)
            {
                direct_codecs.push((id, name, binding, DirectCodecKind::NonLive));
            } else {
                return None;
            }
        }
        Some(direct_codecs)
    }
}
