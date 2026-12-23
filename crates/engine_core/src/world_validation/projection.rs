//! Scene projection passes (document, validation, and discard modes).
use crate::*;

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

    pub(super) fn scene_projection<const MATERIALIZE: bool>(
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
            let entries: Vec<(&str, &EntityMeta)> =
                self.entities.iter().filter(|(id, _)| !skip(id)).collect();
            if entries.len() >= PARALLEL_PROJECTION_THRESHOLD {
                codecs.precompute_all_archetypes();
                let ecs = &self.ecs;
                let codecs_ref = &codecs;
                if MATERIALIZE {
                    type ProjectedRow<'w> =
                        (&'w str, EntityDef, Vec<(&'w String, &'w (dyn Any + Sync))>);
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
                            entities.insert(id.to_owned(), entity_def);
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
                    id.to_owned(),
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
}
