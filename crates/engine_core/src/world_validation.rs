//! Scene projection, direct-live validation, and whole-world validation passes.
use crate::*;

pub(crate) const SURFACE_SUPPORTED_GEOMETRY: [&str; 8] = [
    "engine.mesh@1",
    "engine.procedural_mesh@1",
    "engine.shape@1",
    "engine.sprite@1",
    "engine.tilemap@1",
    "engine.instance_set@1",
    "engine.instance_burst@1",
    "engine.trail_emitter@1",
];

pub(crate) enum ValidationOutput<'a> {
    Discard,
    Complete,
    Restore(&'a mut Option<entity_lifecycle::ProjectedScene>),
}

impl EngineWorld {
    pub fn scene(&self) -> Result<Scene, String> {
        self.scene_projection::<true>(None)
            .map(|(scene, _)| scene.expect("Materialized scene projection"))
    }

    /// Admit the component serialization that a scene projection would perform,
    /// without constructing a document that no caller will consume. Ordinary
    /// codecs still run exactly once in entity/component order, with their wire
    /// checks at the same positions. Only exact-registration, side-effect-free
    /// live adapters may omit an eligible payload. No scene callbacks consume
    /// this pass, so their payload-read declarations do not constrain omission.
    /// This checks neither semantic validators, assets, resources nor the world.
    #[doc(hidden)]
    pub fn check_component_projection(&self) -> Result<(), String> {
        self.scene_projection::<false>(None).map(|_| ())
    }

    fn scene_projection<const MATERIALIZE: bool>(
        &self,
        live_components: Option<&BTreeSet<String>>,
    ) -> Result<(Option<Scene>, engine_model::RuntimeValidationValues<'_>), String> {
        self.scene_projection_inner::<MATERIALIZE>(live_components, |_| false)
    }

    pub(crate) fn project_untouched_entities(
        &self,
        removed: &BTreeSet<String>,
        replaced: &BTreeMap<String, EntityDef>,
        live_components: Option<&BTreeSet<String>>,
    ) -> Result<(Scene, engine_model::RuntimeValidationValues<'_>), String> {
        let (scene, live) = self.scene_projection_inner::<true>(live_components, |id| {
            removed.contains(id) || replaced.contains_key(id)
        })?;
        Ok((scene.expect("Materialized untouched projection"), live))
    }

    fn scene_projection_inner<const MATERIALIZE: bool>(
        &self,
        live_components: Option<&BTreeSet<String>>,
        skip: impl Fn(&str) -> bool,
    ) -> Result<(Option<Scene>, engine_model::RuntimeValidationValues<'_>), String> {
        const PARALLEL_PROJECTION_THRESHOLD: usize = 512;
        const PARALLEL_PROJECTION_MIN_CHUNK: usize = 64;

        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::SceneEncoding,
        );
        let mut entities = BTreeMap::new();
        let mut live = if MATERIALIZE && live_components.is_some() {
            engine_model::RuntimeValidationValues::with_capacity(
                self.entities.len().saturating_mul(2),
            )
        } else {
            engine_model::RuntimeValidationValues::default()
        };
        let projection = if MATERIALIZE {
            live_components.map_or(Projection::Document, Projection::Validation)
        } else {
            Projection::Discard
        };
        let mut scratch_guard = self.scene_codecs_scratch.try_lock().ok();
        let mut fallback_scratch = scene_projection::SceneCodecsScratch::default();
        let codecs_scratch = match scratch_guard.as_deref_mut() {
            Some(scratch) => scratch,
            None => &mut fallback_scratch,
        };
        let mut codecs = SceneCodecs::with_scratch(self, projection, codecs_scratch);
        if self.entities.len() >= PARALLEL_PROJECTION_THRESHOLD && parallel::worker_count() > 1 {
            let entries: Vec<(&String, &EntityMeta)> =
                self.entities.iter().filter(|(id, _)| !skip(id)).collect();
            if entries.len() >= PARALLEL_PROJECTION_THRESHOLD {
                codecs.precompute_all_archetypes();
                let ecs = &self.ecs;
                let codecs_ref = &codecs;
                if MATERIALIZE {
                    type ProjectedRow<'w> = (
                        &'w String,
                        EntityDef,
                        Vec<(&'w String, &'w (dyn Any + Sync))>,
                    );
                    let chunks: Vec<Result<Vec<ProjectedRow<'_>>, String>> = parallel::map_chunks(
                        entries.len(),
                        PARALLEL_PROJECTION_MIN_CHUNK,
                        |range| {
                            let mut rows = Vec::with_capacity(range.len());
                            for &(id, meta) in &entries[range] {
                                let mut components = BTreeMap::new();
                                let mut live_slots = Vec::new();
                                for slot in codecs_ref.for_entity_precomputed(meta.entity) {
                                    let name = slot.name;
                                    let binding = slot.binding;
                                    if let Some((_, value)) = slot.live {
                                        components.insert(name.clone(), Value::Null);
                                        live_slots.push((name, value));
                                        continue;
                                    }
                                    if let Some(value) =
                                        (binding.encode_checked)(ecs, meta.entity, name)?
                                    {
                                        components.insert(name.clone(), value);
                                    }
                                }
                                rows.push((
                                    id,
                                    EntityDef {
                                        label: meta.label.clone(),
                                        parent: meta.parent.clone(),
                                        components,
                                    },
                                    live_slots,
                                ));
                            }
                            Ok(rows)
                        },
                    );
                    for chunk in chunks {
                        for (id, entity_def, live_slots) in chunk? {
                            entities.insert(id.clone(), entity_def);
                            for (name, value) in live_slots {
                                live.insert_sync(id, name, value);
                            }
                        }
                    }
                } else {
                    parallel::try_for_each_chunk(
                        entries.len(),
                        PARALLEL_PROJECTION_MIN_CHUNK,
                        |range| -> Result<(), String> {
                            for &(_, meta) in &entries[range] {
                                for slot in codecs_ref.for_entity_precomputed(meta.entity) {
                                    if slot.live.is_some() {
                                        continue;
                                    }
                                    (slot.binding.check_wire)(ecs, meta.entity, slot.name)?;
                                }
                            }
                            Ok(())
                        },
                    )?;
                }
                return Ok((
                    MATERIALIZE.then(|| Scene {
                        schema_version: scene_projection::SCHEMA_VERSION,
                        id: self.scene_id.clone(),
                        label: self.scene_label.clone(),
                        entities,
                    }),
                    live,
                ));
            }
        }
        for (id, meta) in &self.entities {
            if skip(id) {
                continue;
            }
            let mut components = BTreeMap::new();
            for slot in codecs.for_entity(meta.entity) {
                let name = slot.name;
                let binding = slot.binding;
                if let Some((_, value)) = slot.live {
                    if MATERIALIZE {
                        // Membership remains complete. The private projection
                        // records exactly which nulls stand for borrowed values.
                        components.insert(name.clone(), Value::Null);
                        live.insert_sync(id, name, value);
                    }
                    continue;
                }
                if MATERIALIZE {
                    if let Some(value) = (binding.encode_checked)(&self.ecs, meta.entity, name)? {
                        components.insert(name.clone(), value);
                    }
                } else {
                    (binding.check_wire)(&self.ecs, meta.entity, name)?;
                }
            }
            if MATERIALIZE {
                entities.insert(
                    id.clone(),
                    EntityDef {
                        label: meta.label.clone(),
                        parent: meta.parent.clone(),
                        components,
                    },
                );
            }
        }
        Ok((
            MATERIALIZE.then(|| Scene {
                schema_version: scene_projection::SCHEMA_VERSION,
                id: self.scene_id.clone(),
                label: self.scene_label.clone(),
                entities,
            }),
            live,
        ))
    }
    fn validate_world_hierarchy_filtered(
        &self,
        diagnostics: &mut Vec<engine_model::Diagnostic>,
        skip: &impl Fn(&str) -> bool,
        reparent: Option<(&str, Option<&str>)>,
    ) {
        let effective_parent = |id: &str| -> Option<&str> {
            if let Some((target, new_parent)) = reparent
                && id == target
            {
                return new_parent.filter(|parent| !skip(parent));
            }
            self.entities
                .get(id)
                .and_then(|entity| entity.parent.as_deref())
                .filter(|parent| !skip(parent))
        };
        let mut finished = std::collections::HashSet::<&str>::new();
        let mut chain_vec = Vec::<&str>::new();
        let mut chain_set = std::collections::HashSet::<&str>::new();
        for start in self.entities.keys() {
            if skip(start) || effective_parent(start).is_none() {
                continue;
            }
            chain_vec.clear();
            chain_set.clear();
            let mut use_set = false;
            let mut current = Some(start.as_str());
            while let Some(id) = current {
                if finished.contains(id) {
                    break;
                }
                let duplicate = if use_set {
                    !chain_set.insert(id)
                } else if chain_vec.contains(&id) {
                    true
                } else {
                    chain_vec.push(id);
                    if chain_vec.len() == 16 {
                        use_set = true;
                        chain_set.extend(chain_vec.iter().copied());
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
                current = effective_parent(id);
            }
            if use_set {
                finished.extend(chain_set.drain());
            } else {
                finished.extend(chain_vec.iter().copied());
            }
        }
    }
    /// Zero-Scene direct validation fast path when no scene validator is active
    /// and every present component type has an enabled, matching live validator.
    /// Runs eligibility and semantic validation in a single entity pass, bailing
    /// cleanly to `Ok(None)` on any ineligible value or structural limit violation
    /// so the caller falls back to `scene_projection` with bit-identical
    /// projection-first error ordering.
    fn validate_direct_live(
        &self,
        codecs: &[(
            bevy_ecs::component::ComponentId,
            &String,
            &ComponentBinding,
            &RuntimeComponentBinding,
        )],
    ) -> Result<Option<()>, String> {
        self.validate_direct_live_filtered(codecs, |_| false, None, false)
    }
    pub(crate) fn validate_direct_live_filtered(
        &self,
        codecs: &[(
            bevy_ecs::component::ComponentId,
            &String,
            &ComponentBinding,
            &RuntimeComponentBinding,
        )],
        skip: impl Fn(&str) -> bool + Sync,
        reparent: Option<(&str, Option<&str>)>,
        bail_on_error: bool,
    ) -> Result<Option<()>, String> {
        const PARALLEL_LIVE_VALIDATION_THRESHOLD: usize = 512;
        const PARALLEL_LIVE_VALIDATION_MIN_CHUNK: usize = 64;

        if self.entities.len() > engine_model::MAX_ENTITIES {
            return Ok(None);
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::ModelValidation,
        );
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges: Vec<Option<(usize, usize, bool)>> = vec![None; archetype_count];
        let mut arch_codecs = Vec::with_capacity(codecs.len().saturating_mul(2));
        let mut missing_requirements = Vec::new();
        // Resolve paths and validators once per component type.
        let mut validators = Vec::with_capacity(codecs.len());
        for (_, name, _, _) in codecs {
            let Some(validator) = self.registry.model.live_component_validator(name) else {
                return Ok(None);
            };
            validators.push((engine_model::pointer_segment_escaped(name), validator));
        }
        let codec_requires: Vec<Vec<(&str, Option<bevy_ecs::component::ComponentId>)>> = codecs
            .iter()
            .map(|(_, name, _, _)| {
                self.registry
                    .model
                    .component_requires(name)
                    .iter()
                    .map(|req| {
                        let req_id = self
                            .registry
                            .components
                            .get(req)
                            .and_then(|b| self.ecs.components().get_id(b.ty));
                        (req.as_str(), req_id)
                    })
                    .collect()
            })
            .collect();

        let mut diagnostics = Vec::new();
        engine_model::validate_id(&self.scene_id, "/id", &mut diagnostics);
        engine_model::validate_label(&self.scene_label, "/label", &mut diagnostics);
        if bail_on_error && !diagnostics.is_empty() {
            return Ok(None);
        }
        let ensure_entity_path = |path: &mut String, id: &str, canonical_uuid: bool| {
            if path.is_empty() {
                path.push_str("/entities/");
                if canonical_uuid {
                    path.push_str(id);
                } else {
                    path.push_str(&engine_model::pointer_segment_escaped(id));
                }
            }
        };

        let mut any_parent = false;
        if self.entities.len() >= PARALLEL_LIVE_VALIDATION_THRESHOLD && parallel::worker_count() > 1
        {
            let entries: Vec<(&String, &EntityMeta)> =
                self.entities.iter().filter(|(id, _)| !skip(id)).collect();
            if entries.len() >= PARALLEL_LIVE_VALIDATION_THRESHOLD {
                for archetype in self.ecs.archetypes().iter() {
                    if archetype.is_empty() {
                        continue;
                    }
                    let arch_idx = archetype.id().index();
                    let s = arch_codecs.len();
                    let mut has_live_assets = false;
                    for (codec_idx, &(comp_id, _, _, _)) in codecs.iter().enumerate() {
                        if archetype.contains(comp_id) {
                            if validators[codec_idx].1.has_live_asset_refs() {
                                has_live_assets = true;
                            }
                            let first = missing_requirements.len();
                            for &(name, id) in &codec_requires[codec_idx] {
                                if !id.is_some_and(|id| archetype.contains(id)) {
                                    missing_requirements.push(name);
                                }
                            }
                            arch_codecs.push((codec_idx, first..missing_requirements.len()));
                        }
                    }
                    arch_ranges[arch_idx] = Some((s, arch_codecs.len(), has_live_assets));
                }

                let ecs = &self.ecs;
                let entities_map = &self.entities;
                let scene_id = &self.scene_id;
                let arch_ranges_ref = &arch_ranges;
                let arch_codecs_ref = &arch_codecs;
                let missing_requirements_ref = &missing_requirements;
                let validators_ref = &validators;
                let skip_ref = &skip;

                let chunks = parallel::map_chunks(
                    entries.len(),
                    PARALLEL_LIVE_VALIDATION_MIN_CHUNK,
                    |range| -> Option<(Vec<engine_model::Diagnostic>, bool)> {
                        let mut chunk_diags = Vec::new();
                        let mut chunk_any_parent = false;
                        let mut path = String::new();
                        let mut last_valid_texture: Option<&str> = None;
                        let mut last_valid_program: Option<&str> = None;
                        for &(id, meta) in &entries[range] {
                            path.clear();
                            if !meta.canonical_uuid {
                                ensure_entity_path(&mut path, id, false);
                                engine_model::validate_id(id, &path, &mut chunk_diags);
                            }
                            if id == scene_id {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                chunk_diags.push(engine_model::Diagnostic::new(
                                    "duplicate_id",
                                    &path,
                                    "The scene and an entity cannot share an ID.",
                                ));
                            }
                            if !meta.label_valid {
                                let before_label = chunk_diags.len();
                                engine_model::validate_label(&meta.label, "", &mut chunk_diags);
                                if chunk_diags.len() > before_label {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for diag in &mut chunk_diags[before_label..] {
                                        diag.path = format!("{path}/label");
                                    }
                                }
                            }
                            let effective_parent = if let Some((target, new_parent)) = reparent
                                && id == target
                            {
                                new_parent
                            } else {
                                meta.parent.as_deref()
                            };
                            if let Some(parent) = effective_parent {
                                chunk_any_parent = true;
                                let before_parent = chunk_diags.len();
                                engine_model::validate_id(parent, "", &mut chunk_diags);
                                let missing_parent =
                                    !entities_map.contains_key(parent) || skip_ref(parent);
                                if chunk_diags.len() > before_parent || missing_parent {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    let parent_path = format!("{path}/parent");
                                    for diag in &mut chunk_diags[before_parent..] {
                                        diag.path = parent_path.clone();
                                    }
                                    if missing_parent {
                                        chunk_diags.push(engine_model::Diagnostic::new(
                                            "missing_parent",
                                            parent_path,
                                            format!("Parent entity {parent} does not exist."),
                                        ));
                                    }
                                }
                            }
                            if bail_on_error && !chunk_diags.is_empty() {
                                return None;
                            }
                            let entity = ecs.entity(meta.entity);
                            let arch_idx = entity.archetype().id().index();
                            let (start, end, has_live_assets) = arch_ranges_ref[arch_idx]
                                .expect("precomputed archetype covers live entity");
                            let members = &arch_codecs_ref[start..end];
                            if members.len() > engine_model::MAX_COMPONENTS_PER_ENTITY {
                                return None;
                            }
                            let mut visits = 0usize;
                            let mut references = 0usize;
                            let mut asset_error: Option<engine_model::Diagnostic> = None;
                            for &(codec_idx, ref missing) in members {
                                let (_, _, binding, adapter) = codecs[codec_idx];
                                match adapter.fast_kind {
                                    FastLiveKind::BuiltinTransform => {
                                        if let Some(t) = entity.get::<Transform>()
                                            && is_valid_builtin_transform(t)
                                        {
                                            if !missing.is_empty() {
                                                ensure_entity_path(
                                                    &mut path,
                                                    id,
                                                    meta.canonical_uuid,
                                                );
                                                for req_name in
                                                    &missing_requirements_ref[missing.clone()]
                                                {
                                                    chunk_diags.push(engine_model::Diagnostic::new(
                                                        "missing_component",
                                                        format!("{path}/components"),
                                                        format!(
                                                            "This entity requires component {req_name}."
                                                        ),
                                                    ));
                                                }
                                            }
                                            continue;
                                        }
                                    }
                                    FastLiveKind::BuiltinShape => {
                                        if let Some(s) = entity.get::<Shape>()
                                            && is_valid_builtin_shape(s)
                                        {
                                            if !missing.is_empty() {
                                                ensure_entity_path(
                                                    &mut path,
                                                    id,
                                                    meta.canonical_uuid,
                                                );
                                                for req_name in
                                                    &missing_requirements_ref[missing.clone()]
                                                {
                                                    chunk_diags.push(engine_model::Diagnostic::new(
                                                        "missing_component",
                                                        format!("{path}/components"),
                                                        format!(
                                                            "This entity requires component {req_name}."
                                                        ),
                                                    ));
                                                }
                                            }
                                            continue;
                                        }
                                    }
                                    FastLiveKind::BuiltinSprite => {
                                        let asset_budget_ok = !has_live_assets
                                            || asset_error.is_some()
                                            || (visits + 2
                                                <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                                && references
                                                    < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                                        if asset_budget_ok
                                            && let Some(s) = entity.get::<Sprite>()
                                            && is_valid_builtin_sprite(s, &mut last_valid_texture)
                                        {
                                            if !missing.is_empty() {
                                                ensure_entity_path(
                                                    &mut path,
                                                    id,
                                                    meta.canonical_uuid,
                                                );
                                                for req_name in
                                                    &missing_requirements_ref[missing.clone()]
                                                {
                                                    chunk_diags.push(engine_model::Diagnostic::new(
                                                        "missing_component",
                                                        format!("{path}/components"),
                                                        format!(
                                                            "This entity requires component {req_name}."
                                                        ),
                                                    ));
                                                }
                                            }
                                            if has_live_assets && asset_error.is_none() {
                                                visits += 2;
                                                references += 1;
                                            }
                                            continue;
                                        }
                                    }
                                    FastLiveKind::BuiltinSurface => {
                                        let asset_budget_ok = !has_live_assets
                                            || asset_error.is_some()
                                            || (visits + 2
                                                <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                                && references
                                                    < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                                        if asset_budget_ok
                                            && let Some(s) = entity.get::<Surface>()
                                            && is_valid_builtin_surface(s, &mut last_valid_program)
                                        {
                                            if !missing.is_empty() {
                                                ensure_entity_path(
                                                    &mut path,
                                                    id,
                                                    meta.canonical_uuid,
                                                );
                                                for req_name in
                                                    &missing_requirements_ref[missing.clone()]
                                                {
                                                    chunk_diags.push(engine_model::Diagnostic::new(
                                                        "missing_component",
                                                        format!("{path}/components"),
                                                        format!(
                                                            "This entity requires component {req_name}."
                                                        ),
                                                    ));
                                                }
                                            }
                                            if has_live_assets && asset_error.is_none() {
                                                visits += 2;
                                                references += 1;
                                            }
                                            continue;
                                        }
                                    }
                                    FastLiveKind::BuiltinPresentation => {
                                        if let Some(p) = entity.get::<Presentation>()
                                            && p.role.len() <= 96
                                        {
                                            if !missing.is_empty() {
                                                ensure_entity_path(
                                                    &mut path,
                                                    id,
                                                    meta.canonical_uuid,
                                                );
                                                for req_name in
                                                    &missing_requirements_ref[missing.clone()]
                                                {
                                                    chunk_diags.push(engine_model::Diagnostic::new(
                                                        "missing_component",
                                                        format!("{path}/components"),
                                                        format!(
                                                            "This entity requires component {req_name}."
                                                        ),
                                                    ));
                                                }
                                            }
                                            continue;
                                        }
                                    }
                                    FastLiveKind::Generic => {}
                                }
                                let (segment, validator) = &validators_ref[codec_idx];
                                let value = (binding.read_ref)(entity)?;
                                if !(adapter.eligible)(value) {
                                    return None;
                                }
                                let live_diags = validator.validate_at(value, "")?;
                                if !live_diags.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for mut diag in live_diags {
                                        diag.path =
                                            format!("{path}/components/{segment}{}", diag.path);
                                        chunk_diags.push(diag);
                                    }
                                }
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for req_name in &missing_requirements_ref[missing.clone()] {
                                        chunk_diags.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                if has_live_assets
                                    && asset_error.is_none()
                                    && validator.has_live_asset_refs()
                                {
                                    let asset_result = validator.validate_asset_refs(
                                        value,
                                        &mut visits,
                                        &mut references,
                                    )?;
                                    if let Err(mut error) = asset_result {
                                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                        error.path =
                                            format!("{path}/components/{segment}{}", error.path);
                                        asset_error = Some(error);
                                    }
                                }
                            }
                            if let Some(error) = asset_error {
                                chunk_diags.push(error);
                            }
                            if bail_on_error && !chunk_diags.is_empty() {
                                return None;
                            }
                        }
                        Some((chunk_diags, chunk_any_parent))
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
                    self.validate_world_hierarchy_filtered(&mut diagnostics, &skip, reparent);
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
        let mut path = String::new();
        let mut last_valid_texture: Option<&str> = None;
        let mut last_valid_program: Option<&str> = None;
        for (id, meta) in &self.entities {
            if skip(id) {
                continue;
            }
            path.clear();
            if !meta.canonical_uuid {
                ensure_entity_path(&mut path, id, false);
                engine_model::validate_id(id, &path, &mut diagnostics);
            }
            if id == &self.scene_id {
                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                diagnostics.push(engine_model::Diagnostic::new(
                    "duplicate_id",
                    &path,
                    "The scene and an entity cannot share an ID.",
                ));
            }
            if !meta.label_valid {
                let before_label = diagnostics.len();
                engine_model::validate_label(&meta.label, "", &mut diagnostics);
                if diagnostics.len() > before_label {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                    for diag in &mut diagnostics[before_label..] {
                        diag.path = format!("{path}/label");
                    }
                }
            }
            let effective_parent = if let Some((target, new_parent)) = reparent
                && id == target
            {
                new_parent
            } else {
                meta.parent.as_deref()
            };
            if let Some(parent) = effective_parent {
                any_parent = true;
                let before_parent = diagnostics.len();
                engine_model::validate_id(parent, "", &mut diagnostics);
                let missing_parent = !self.entities.contains_key(parent) || skip(parent);
                if diagnostics.len() > before_parent || missing_parent {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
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
            if bail_on_error && !diagnostics.is_empty() {
                return Ok(None);
            }
            let entity = self.ecs.entity(meta.entity);
            let archetype = entity.archetype();
            let arch_idx = archetype.id().index();
            let (start, end, has_live_assets) = *arch_ranges[arch_idx].get_or_insert_with(|| {
                let s = arch_codecs.len();
                let mut has_live_assets = false;
                for (codec_idx, &(comp_id, _, _, _)) in codecs.iter().enumerate() {
                    if archetype.contains(comp_id) {
                        if validators[codec_idx].1.has_live_asset_refs() {
                            has_live_assets = true;
                        }
                        // Record missing siblings per member so their diagnostics
                        // follow that member's own validation errors.
                        let first = missing_requirements.len();
                        for &(name, id) in &codec_requires[codec_idx] {
                            if !id.is_some_and(|id| archetype.contains(id)) {
                                missing_requirements.push(name);
                            }
                        }
                        arch_codecs.push((codec_idx, first..missing_requirements.len()));
                    }
                }
                (s, arch_codecs.len(), has_live_assets)
            });
            let members = &arch_codecs[start..end];
            if members.len() > engine_model::MAX_COMPONENTS_PER_ENTITY {
                return Ok(None);
            }
            let mut visits = 0usize;
            let mut references = 0usize;
            let mut asset_error: Option<engine_model::Diagnostic> = None;
            for &(codec_idx, ref missing) in members {
                let (_, _, binding, adapter) = codecs[codec_idx];
                match adapter.fast_kind {
                    FastLiveKind::BuiltinTransform => {
                        if let Some(t) = entity.get::<Transform>()
                            && is_valid_builtin_transform(t)
                        {
                            if !missing.is_empty() {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                for req_name in &missing_requirements[missing.clone()] {
                                    diagnostics.push(engine_model::Diagnostic::new(
                                        "missing_component",
                                        format!("{path}/components"),
                                        format!("This entity requires component {req_name}."),
                                    ));
                                }
                            }
                            continue;
                        }
                    }
                    FastLiveKind::BuiltinShape => {
                        if let Some(s) = entity.get::<Shape>()
                            && is_valid_builtin_shape(s)
                        {
                            if !missing.is_empty() {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                for req_name in &missing_requirements[missing.clone()] {
                                    diagnostics.push(engine_model::Diagnostic::new(
                                        "missing_component",
                                        format!("{path}/components"),
                                        format!("This entity requires component {req_name}."),
                                    ));
                                }
                            }
                            continue;
                        }
                    }
                    FastLiveKind::BuiltinSprite => {
                        let asset_budget_ok = !has_live_assets
                            || asset_error.is_some()
                            || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                        if asset_budget_ok
                            && let Some(s) = entity.get::<Sprite>()
                            && is_valid_builtin_sprite(s, &mut last_valid_texture)
                        {
                            if !missing.is_empty() {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                for req_name in &missing_requirements[missing.clone()] {
                                    diagnostics.push(engine_model::Diagnostic::new(
                                        "missing_component",
                                        format!("{path}/components"),
                                        format!("This entity requires component {req_name}."),
                                    ));
                                }
                            }
                            if has_live_assets && asset_error.is_none() {
                                visits += 2;
                                references += 1;
                            }
                            continue;
                        }
                    }
                    FastLiveKind::BuiltinSurface => {
                        let asset_budget_ok = !has_live_assets
                            || asset_error.is_some()
                            || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                        if asset_budget_ok
                            && let Some(s) = entity.get::<Surface>()
                            && is_valid_builtin_surface(s, &mut last_valid_program)
                        {
                            if !missing.is_empty() {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                for req_name in &missing_requirements[missing.clone()] {
                                    diagnostics.push(engine_model::Diagnostic::new(
                                        "missing_component",
                                        format!("{path}/components"),
                                        format!("This entity requires component {req_name}."),
                                    ));
                                }
                            }
                            if has_live_assets && asset_error.is_none() {
                                visits += 2;
                                references += 1;
                            }
                            continue;
                        }
                    }
                    FastLiveKind::BuiltinPresentation => {
                        if let Some(p) = entity.get::<Presentation>()
                            && p.role.len() <= 96
                        {
                            if !missing.is_empty() {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                for req_name in &missing_requirements[missing.clone()] {
                                    diagnostics.push(engine_model::Diagnostic::new(
                                        "missing_component",
                                        format!("{path}/components"),
                                        format!("This entity requires component {req_name}."),
                                    ));
                                }
                            }
                            continue;
                        }
                    }
                    FastLiveKind::Generic => {}
                }
                let (segment, validator) = &validators[codec_idx];
                let Some(value) = (binding.read_ref)(entity) else {
                    return Ok(None);
                };
                if !(adapter.eligible)(value) {
                    return Ok(None);
                }
                let Some(live_diags) = validator.validate_at(value, "") else {
                    return Ok(None);
                };
                if !live_diags.is_empty() {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                    for mut diag in live_diags {
                        diag.path = format!("{path}/components/{segment}{}", diag.path);
                        diagnostics.push(diag);
                    }
                }
                if !missing.is_empty() {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                    for req_name in &missing_requirements[missing.clone()] {
                        diagnostics.push(engine_model::Diagnostic::new(
                            "missing_component",
                            format!("{path}/components"),
                            format!("This entity requires component {req_name}."),
                        ));
                    }
                }
                // Shared per-entity asset-reference budget matching `Scene::validate_registry_values`.
                // Deferred until after all component diagnostics on this entity so diagnostic order
                // and ineligible-value fallback remain identical.
                if has_live_assets && asset_error.is_none() && validator.has_live_asset_refs() {
                    let Some(asset_result) =
                        validator.validate_asset_refs(value, &mut visits, &mut references)
                    else {
                        return Ok(None);
                    };
                    if let Err(mut error) = asset_result {
                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                        error.path = format!("{path}/components/{segment}{}", error.path);
                        asset_error = Some(error);
                    }
                }
            }
            if let Some(error) = asset_error {
                diagnostics.push(error);
            }
            if bail_on_error && !diagnostics.is_empty() {
                return Ok(None);
            }
        }
        if any_parent {
            self.validate_world_hierarchy_filtered(&mut diagnostics, &skip, reparent);
        }
        if !diagnostics.is_empty() {
            if bail_on_error {
                return Ok(None);
            }
            return Err(serde_json::to_string(&diagnostics).unwrap());
        }
        Ok(Some(()))
    }
    pub(crate) fn present_codecs_and_names(
        &self,
    ) -> (
        Vec<(bevy_ecs::component::ComponentId, &String, &ComponentBinding)>,
        BTreeSet<&str>,
    ) {
        let non_empty: Vec<_> = self
            .ecs
            .archetypes()
            .iter()
            .filter(|archetype| !archetype.is_empty())
            .collect();
        if non_empty.is_empty() {
            return (Vec::new(), BTreeSet::new());
        }
        let components = self.ecs.components();
        let mut present_codecs = Vec::new();
        let mut present = BTreeSet::new();
        for (name, binding) in &self.registry.components {
            let Some(id) = components.get_id(binding.ty) else {
                continue;
            };
            if non_empty.iter().any(|archetype| archetype.contains(id)) {
                present.insert(name.as_str());
                present_codecs.push((id, name, binding));
            }
        }
        (present_codecs, present)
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
    pub(crate) fn direct_live_codecs<'a>(
        &'a self,
        present_codecs: &[(
            bevy_ecs::component::ComponentId,
            &'a String,
            &'a ComponentBinding,
        )],
        present: &BTreeSet<&str>,
        live_names: &BTreeSet<String>,
    ) -> Option<
        Vec<(
            bevy_ecs::component::ComponentId,
            &'a String,
            &'a ComponentBinding,
            &'a RuntimeComponentBinding,
        )>,
    > {
        if self.registry.model.has_active_scene_validators(present)
            && (!self
                .registry
                .model
                .active_scene_validators_only_builtin_surface_owners(present)
                || !self.all_surface_archetypes_have_supported_geometry(present_codecs))
        {
            return None;
        }
        if live_names.len() < present_codecs.len() {
            return None;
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
                direct_codecs.push((id, name, binding, adapter));
            } else {
                return None;
            }
        }
        Some(direct_codecs)
    }
    pub(crate) fn validate_world_invariants(&self) -> Result<(), String> {
        self.validate_lifecycle()?;
        jobs::validate_world(self)?;
        spatial_overlaps::validate_world(self)?;
        swept_triggers::validate_world(self)?;
        self.validate_relationships()?;
        self.validate_change_tracking()
    }
    pub(crate) fn all_present_components_trusted_decode(&self) -> bool {
        let (present_codecs, _) = self.present_codecs_and_names();
        present_codecs
            .iter()
            .all(|(_, _, binding)| binding.trusted_decode)
    }
    /// Visit resources in canonical key order. Digest readers can release each
    /// encoded value before allocating the next one.
    pub(crate) fn checked_resources(
        &self,
    ) -> impl ExactSizeIterator<Item = Result<(&str, Value), String>> {
        self.registry.resources.iter().map(|(name, binding)| {
            let value = binding.encode_checked(name, self.resources[name].as_ref())?;
            Ok((name.as_str(), value))
        })
    }
    pub(crate) fn resource_values(&self) -> Result<BTreeMap<String, Value>, String> {
        self.checked_resources()
            .map(|row| row.map(|(name, value)| (name.to_owned(), value)))
            .collect()
    }
    pub fn validate(&self) -> Result<(), String> {
        self.validate_world_inner(None, ValidationOutput::Discard)
            .map(|_| ())
    }

    pub(crate) fn validate_and_scene(&self) -> Result<Scene, String> {
        self.validate_world_inner(None, ValidationOutput::Complete)
            .map(|scene| scene.expect("Materialized validated scene"))
    }

    pub(crate) fn validate_world_inner(
        &self,
        mut profiler: Option<&mut profiling::TickProfiler<'_>>,
        output: ValidationOutput<'_>,
    ) -> Result<Option<Scene>, String> {
        use profiling::observe_world_stage;
        let need_scene = matches!(output, ValidationOutput::Complete);
        observe_world_stage(&mut profiler, "invariants", || {
            self.validate_world_invariants()
        })?;
        let (present_codecs, present) = self.present_codecs_and_names();
        let live_names = self.registry.model.runtime_validation_components(&present);
        let direct_codecs_opt = self.direct_live_codecs(&present_codecs, &present, &live_names);
        let live_components = (!live_names.is_empty()).then_some(&live_names);
        let projected = observe_world_stage(&mut profiler, "projection", || {
            if direct_codecs_opt.is_some() {
                Ok(None)
            } else {
                let (scene, live) = self.scene_projection::<true>(live_components)?;
                Ok(Some((
                    scene.expect("Materialized validation projection"),
                    live,
                )))
            }
        })?;
        let validated_scene = observe_world_stage(&mut profiler, "model", || {
            if let Some(direct_codecs) = direct_codecs_opt.as_deref()
                && self.validate_direct_live(direct_codecs)?.is_some()
            {
                return Ok(None);
            }
            let (scene, live) = match projected {
                Some(pair) => pair,
                None => {
                    let (scene, live) = self.scene_projection::<true>(live_components)?;
                    (scene.expect("Materialized validation projection"), live)
                }
            };
            #[cfg(all(test, not(target_arch = "wasm32")))]
            let _staging_phase = entity_lifecycle::staging_bench::enter(
                entity_lifecycle::staging_bench::Phase::ModelValidation,
            );
            let errors = if live.is_empty() {
                scene.validate_with_registry(&self.registry.model)
            } else {
                scene.validate_runtime_projection(&self.registry.model, &live)
            };
            let had_live = !live.is_empty();
            if errors.is_empty() {
                if let ValidationOutput::Restore(slot) = output {
                    *slot = Some(entity_lifecycle::ProjectedScene::new(scene, &live));
                    return Ok(None);
                }
                Ok(need_scene.then_some((scene, had_live)))
            } else {
                Err(serde_json::to_string(&errors).unwrap())
            }
        })?;
        observe_world_stage(&mut profiler, "resources", || {
            for (name, binding) in &self.registry.resources {
                (binding.validate)(self.resources[name].as_ref())
                    .map_err(|e| format!("Resource {name}: {e}"))?;
            }
            Ok(())
        })?;
        if !need_scene {
            return Ok(None);
        }
        match validated_scene {
            Some((mut scene, had_live)) => {
                if had_live {
                    let live_codecs: Vec<_> = present_codecs
                        .iter()
                        .copied()
                        .filter(|(_, name, _)| live_names.contains(*name))
                        .collect();
                    for (id, entity_def) in &mut scene.entities {
                        let entity = self.entities[id].entity;
                        for &(_, name, binding) in &live_codecs {
                            if let Some(slot) = entity_def.components.get_mut(name)
                                && slot.is_null()
                                && let Some(value) =
                                    (binding.encode_checked)(&self.ecs, entity, name)?
                            {
                                *slot = value;
                            }
                        }
                    }
                }
                Ok(Some(scene))
            }
            None => Ok(Some(self.scene()?)),
        }
    }
}

#[cfg(test)]
mod surface_live_validation_tests {
    use super::*;

    fn surface_scene(with_geometry: bool, program: &str, boost: Value) -> Scene {
        let mut components = BTreeMap::from([
            ("engine.transform3d@1".into(), json!(Transform::default())),
            (
                "engine.surface@1".into(),
                json!({
                    "program": program,
                    "parameters": { "boost": boost, "tint": [0.25, 0.5, 0.75] }
                }),
            ),
        ]);
        if with_geometry {
            components.insert(
                "engine.shape@1".into(),
                json!({"kind": "box", "color": [0.5, 0.5, 0.5]}),
            );
        }
        Scene {
            schema_version: 1,
            id: "92000000-0000-4000-8000-000000000000".into(),
            label: "Surface live validation test".into(),
            entities: BTreeMap::from([(
                "91000000-0000-4000-8000-000000000001".into(),
                EntityDef {
                    label: "Target".into(),
                    parent: None,
                    components,
                },
            )]),
        }
    }

    #[test]
    fn surface_with_geometry_uses_direct_live_and_matches_scene_hash() {
        let program = "a".repeat(64);
        let scene = surface_scene(true, &program, json!(2.0));
        let mut engine = EngineBuilder::new().build(scene.clone(), 1).unwrap();
        let (present_codecs, present) = engine.world.present_codecs_and_names();
        let live_names = engine
            .world
            .registry
            .model
            .runtime_validation_components(&present);
        assert!(
            engine
                .world
                .direct_live_codecs(&present_codecs, &present, &live_names)
                .is_some(),
            "Valid surface + shape world must use direct-live validation"
        );
        let checkpoint_before = engine.checkpoint().unwrap().checksum;
        engine.step(InputState::default()).unwrap();
        let checkpoint_after = engine.checkpoint().unwrap().checksum;
        assert_ne!(checkpoint_before, checkpoint_after);
        // Streaming state hash must match materialized snapshot state_hash identically.
        let state_hash = engine.state_hash().unwrap();
        let snapshot_hash = engine.snapshot().unwrap().state_hash;
        assert_eq!(state_hash, snapshot_hash);
    }

    #[test]
    fn surface_errors_and_spawn_without_geometry_fall_back_identically() {
        let program = "a".repeat(64);
        // 1. Building without geometry rejects with surface_geometry.
        let missing_geom = surface_scene(false, &program, json!(1.0));
        let err = EngineBuilder::new()
            .build(missing_geom, 1)
            .err()
            .expect("surface without geometry must fail");
        assert!(err.contains("surface_geometry"), "unexpected error: {err}");

        // 2. Spawning a surface entity without geometry into a valid surface world rejects.
        let valid = surface_scene(true, &program, json!(1.0));
        let mut engine = EngineBuilder::new().build(valid, 1).unwrap();
        let bad_spawn = EntityDef {
            label: "OrphanSurface".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    "engine.surface@1".into(),
                    json!({"program": program, "parameters": {}}),
                ),
            ]),
        };
        let err = engine
            .world
            .spawn("91000000-0000-4000-8000-000000000002", bad_spawn)
            .unwrap_err();
        assert!(err.contains("surface_geometry"), "unexpected error: {err}");

        // 3. Mutating surface program to an invalid ID fails validation with exact diagnostics.
        engine
            .world
            .get_mut::<Surface>("91000000-0000-4000-8000-000000000001")
            .unwrap()
            .0
            .program = "not-a-sha".into();
        let live_err = engine.world.validate().unwrap_err();
        let scene_err = serde_json::to_string(
            &engine
                .world
                .scene()
                .unwrap()
                .validate_with_registry(engine.model_registry()),
        )
        .unwrap();
        assert_eq!(live_err, scene_err);
    }
}
