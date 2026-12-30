//! Engine registration, plugin composition, and startup builder.
use crate::*;

/// Source identities explicitly bound by the selected application factory.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct CompiledApplicationIdentities {
    pub simulation: Option<String>,
    pub authoring: Option<String>,
}

#[derive(Clone)]
pub struct EngineBuilder {
    pub(crate) registry: Registry,
    // Authoring admission can change without changing executable simulation.
    // Keep this outside Registry: it must never enter checkpoint identity.
    pub(crate) authoring_identity: Option<String>,
    pub(crate) systems: Vec<RegisteredSystem>,
    pub(crate) startup: Vec<RegisteredSystem>,
    pub(crate) reconcile: Vec<RegisteredSystem>,
    pub(crate) restore_validators: Vec<WorldValidator>,
    pub(crate) restore_validator_gates: Vec<Option<registry::RestoreValidatorGate>>,
    pub(crate) restore_validator_names: BTreeMap<usize, &'static str>,
    // Host configuration like the validation policy: never catalog identity (EI-004).
    pub(crate) validation_watermarks: Vec<(String, ValidationWatermark)>,
    pub(crate) parallel_systems: bool,
    pub(crate) presentation_mode: PresentationMode,
    pub(crate) pending_optional_access: Vec<(String, String, bool)>,
}
impl Default for EngineBuilder {
    fn default() -> Self {
        Self::new()
    }
}
impl EngineBuilder {
    pub fn new() -> Self {
        let mut out = Self {
            registry: Registry {
                atomic_commands: None,
                runtime_jobs: None,
                value_modifiers: None,
                message_boundaries: vec![],
                scope_message_cancellations: vec![],
                scope_message_references: vec![],
                application_identity: None,
                model: engine_model::builtin_registry(),
                scene_validator_guards: BTreeMap::new(),
                components: BTreeMap::new(),
                resources: BTreeMap::new(),
                component_names_by_type: BTreeMap::new(),
                resource_names_by_type: BTreeMap::new(),
                resource_indices_by_type: FastMap::default(),
                resource_indices_by_name: FastMap::default(),
                component_epoch_flags_by_type: FastMap::default(),
                resource_epoch_flags_by_slot: Vec::new(),
                actions: BTreeMap::new(),
                presentation_modifiers: BTreeMap::new(),
                progress: None,
                durable_sections: vec![],
                component_clocks: BTreeMap::new(),
                resource_clocks: BTreeMap::new(),
                extensions: BTreeMap::new(),
                internal_hooks: BTreeMap::new(),
                big_numbers: false,
                host_channels: Default::default(),
                reuse_restore_projection: false,
            },
            authoring_identity: None,
            systems: vec![],
            startup: vec![],
            reconcile: vec![],
            restore_validators: vec![],
            restore_validator_gates: vec![],
            restore_validator_names: BTreeMap::new(),
            validation_watermarks: vec![],
            parallel_systems: true,
            presentation_mode: PresentationMode::DirtyRows,
            pending_optional_access: vec![],
        };
        out.register_resource(
            ENTITY_LIFECYCLE,
            entity_lifecycle::EntityLifecycle::default(),
            entity_lifecycle::EntityLifecycle::validate,
        )
        .expect("builtin lifecycle state");
        out.registry
            .resources
            .get_mut(ENTITY_LIFECYCLE)
            .unwrap()
            .encode_checked = Some(encode_entity_lifecycle_checked);
        out.enable_runtime_resource_hash::<entity_lifecycle::EntityLifecycle>(
            ENTITY_LIFECYCLE,
            |v| v.validate().is_ok(),
        )
        .expect("builtin lifecycle digest");
        if let Some(binding) = out.registry.resources.get_mut(ENTITY_LIFECYCLE) {
            let direct = canonical_hash::state::ResourceWriter::for_entity_lifecycle();
            binding.stream_hash_matches_checked = direct.is_some();
            binding.stream_hash = direct.clone();
            if let (Some(fast), Some(writer)) = (&mut binding.hash, direct) {
                fast.writer = writer;
            }
        }
        out.bind_component::<Transform>("engine.transform3d@1")
            .unwrap();
        out.bind_component::<Shape>("engine.shape@1").unwrap();
        out.bind_component::<Body>("engine.body@1").unwrap();
        out.bind_component::<Mesh>("engine.mesh@1").unwrap();
        out.registry
            .components
            .get_mut(engine_model::TRANSFORM)
            .unwrap()
            .encode_checked = encode_transform_checked;
        out.registry
            .components
            .get_mut(engine_model::SHAPE)
            .unwrap()
            .encode_checked = encode_shape_checked;
        out.registry
            .components
            .get_mut(engine_model::BODY)
            .unwrap()
            .encode_checked = encode_body_checked;
        out.registry
            .components
            .get_mut("engine.mesh@1")
            .unwrap()
            .encode_checked = encode_mesh_checked;
        out.registry
            .model
            .attach_live_component_validator::<Transform>(
                engine_model::TRANSFORM,
                validate_live_transform,
            )
            .expect("builtin live transform validator");
        out.registry
            .model
            .attach_live_component_validator::<Shape>(engine_model::SHAPE, validate_live_shape)
            .expect("builtin live shape validator");
        out.registry
            .model
            .attach_live_component_validator::<Body>(engine_model::BODY, validate_live_body)
            .expect("builtin live body validator");
        out.enable_runtime_component_validation::<Transform>(
            engine_model::TRANSFORM,
            transform_runtime_eligible,
        )
        .expect("builtin runtime transform");
        out.enable_runtime_component_validation::<Shape>(
            engine_model::SHAPE,
            shape_runtime_eligible,
        )
        .expect("builtin runtime shape");
        out.enable_runtime_component_validation::<Body>(engine_model::BODY, body_runtime_eligible)
            .expect("builtin runtime body");
        // Their checked encoders mirror derived serde for every value admitted
        // by the corresponding live adapter. Other values keep the wire checks.
        out.enable_runtime_component_hash::<Transform>(engine_model::TRANSFORM)
            .expect("builtin transform digest");
        if let Some(binding) = out.registry.components.get_mut(engine_model::TRANSFORM) {
            let direct = canonical_hash::state::ComponentWriter::for_transform();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
                adapter.fast_kind = FastLiveKind::BuiltinTransform;
            }
        }
        out.enable_runtime_component_hash::<Shape>(engine_model::SHAPE)
            .expect("builtin shape digest");
        if let Some(binding) = out.registry.components.get_mut(engine_model::SHAPE) {
            let direct = canonical_hash::state::ComponentWriter::for_shape();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
                adapter.fast_kind = FastLiveKind::BuiltinShape;
            }
        }
        out.enable_runtime_component_hash::<Body>(engine_model::BODY)
            .expect("builtin body digest");
        if let Some(binding) = out.registry.components.get_mut(engine_model::BODY) {
            let direct = canonical_hash::state::ComponentWriter::for_body();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
            }
        }
        out.registry
            .model
            .attach_live_component_validator_with_assets::<Mesh>(
                "engine.mesh@1",
                validate_live_mesh,
                validate_live_mesh_assets,
            )
            .expect("builtin live mesh validator");
        out.enable_runtime_component_validation::<Mesh>("engine.mesh@1", mesh_runtime_eligible)
            .expect("builtin runtime mesh");
        out.enable_runtime_component_hash::<Mesh>("engine.mesh@1")
            .expect("builtin mesh digest");
        if let Some(binding) = out.registry.components.get_mut("engine.mesh@1") {
            let direct = canonical_hash::state::ComponentWriter::for_mesh();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
                adapter.fast_kind = FastLiveKind::BuiltinMesh;
            }
        }
        out.bind_component::<Decal>(engine_model::DECAL)
            .expect("builtin decal codec");
        out.bind_component::<Terrain>(engine_model::TERRAIN)
            .unwrap();
        out.bind_component::<EnvironmentLighting>(engine_model::ENVIRONMENT_LIGHTING)
            .unwrap();
        out.bind_component::<ReflectionProbe>(engine_model::REFLECTION_PROBE)
            .unwrap();
        out.bind_component::<Lightmap>(engine_model::LIGHTMAP)
            .unwrap();
        out.bind_component::<DebugDraw>(engine_model::DEBUG_DRAW)
            .unwrap();
        skin::register(&mut out).expect("builtin skin registration");
        sprite_skin2d::register(&mut out).expect("builtin sprite skin registration");
        procedural_geometry::register(&mut out).expect("builtin procedural geometry registration");
        morph::register(&mut out).expect("builtin morph registration");
        out.bind_component::<Material>("engine.material@1").unwrap();
        out.registry
            .model
            .attach_live_component_validator_with_assets::<Material>(
                "engine.material@1",
                validate_live_material,
                validate_live_material_assets,
            )
            .expect("builtin live material validator");
        out.enable_runtime_component_validation::<Material>(
            "engine.material@1",
            material_runtime_eligible,
        )
        .expect("builtin runtime material");
        out.enable_runtime_component_hash::<Material>("engine.material@1")
            .expect("builtin material digest");
        if let Some(binding) = out.registry.components.get_mut("engine.material@1") {
            let direct = canonical_hash::state::ComponentWriter::for_material();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
                adapter.fast_kind = FastLiveKind::BuiltinMaterial;
            }
        }
        out.bind_component::<Light>("engine.light@1").unwrap();
        out.registry
            .model
            .replace_live_component_validator::<Light>(
                "engine.light@1",
                validate_live_light,
                None::<fn(&Light, &mut usize, &mut usize) -> Result<(), engine_model::Diagnostic>>,
            )
            .expect("builtin live light validator");
        out.enable_runtime_component_validation::<Light>("engine.light@1", light_runtime_eligible)
            .expect("builtin runtime light");
        out.enable_runtime_component_hash::<Light>("engine.light@1")
            .expect("builtin light digest");
        out.bind_component::<Light2d>(engine_model::LIGHT2D)
            .unwrap();
        out.registry
            .model
            .replace_live_component_validator::<Light2d>(
                engine_model::LIGHT2D,
                validate_live_light2d,
                None::<fn(&Light2d, &mut usize, &mut usize) -> Result<(), engine_model::Diagnostic>>,
            )
            .expect("builtin live light2d validator");
        out.enable_runtime_component_validation::<Light2d>(
            engine_model::LIGHT2D,
            light2d_runtime_eligible,
        )
        .expect("builtin runtime light2d");
        out.enable_runtime_component_hash::<Light2d>(engine_model::LIGHT2D)
            .expect("builtin light2d digest");
        out.bind_component::<Light2dEnvironment>(engine_model::LIGHT2D_ENVIRONMENT)
            .unwrap();
        out.registry
            .model
            .replace_live_component_validator::<Light2dEnvironment>(
                engine_model::LIGHT2D_ENVIRONMENT,
                validate_live_light2d_env,
                None::<
                    fn(
                        &Light2dEnvironment,
                        &mut usize,
                        &mut usize,
                    ) -> Result<(), engine_model::Diagnostic>,
                >,
            )
            .expect("builtin live light2d_env validator");
        out.enable_runtime_component_validation::<Light2dEnvironment>(
            engine_model::LIGHT2D_ENVIRONMENT,
            light2d_env_runtime_eligible,
        )
        .expect("builtin runtime light2d_env");
        out.enable_runtime_component_hash::<Light2dEnvironment>(engine_model::LIGHT2D_ENVIRONMENT)
            .expect("builtin light2d_env digest");
        out.bind_component::<Light2dReceiver>(engine_model::LIGHT2D_RECEIVER)
            .unwrap();
        out.registry
            .model
            .replace_live_component_validator::<Light2dReceiver>(
                engine_model::LIGHT2D_RECEIVER,
                validate_live_light2d_receiver,
                Some(validate_live_light2d_receiver_assets),
            )
            .expect("builtin live light2d_receiver validator");
        out.enable_runtime_component_validation::<Light2dReceiver>(
            engine_model::LIGHT2D_RECEIVER,
            light2d_receiver_runtime_eligible,
        )
        .expect("builtin runtime light2d_receiver");
        out.enable_runtime_component_hash::<Light2dReceiver>(engine_model::LIGHT2D_RECEIVER)
            .expect("builtin light2d_receiver digest");
        out.bind_component::<Light2dOccluder>(engine_model::LIGHT2D_OCCLUDER)
            .unwrap();
        out.registry
            .model
            .replace_live_component_validator::<Light2dOccluder>(
                engine_model::LIGHT2D_OCCLUDER,
                validate_live_light2d_occluder,
                None::<
                    fn(
                        &Light2dOccluder,
                        &mut usize,
                        &mut usize,
                    ) -> Result<(), engine_model::Diagnostic>,
                >,
            )
            .expect("builtin live light2d_occluder validator");
        out.enable_runtime_component_validation::<Light2dOccluder>(
            engine_model::LIGHT2D_OCCLUDER,
            light2d_occluder_runtime_eligible,
        )
        .expect("builtin runtime light2d_occluder");
        out.enable_runtime_component_hash::<Light2dOccluder>(engine_model::LIGHT2D_OCCLUDER)
            .expect("builtin light2d_occluder digest");
        out.bind_component::<Surface>("engine.surface@1").unwrap();
        out.registry
            .model
            .attach_live_component_validator_with_assets::<Surface>(
                "engine.surface@1",
                validate_live_surface,
                validate_live_surface_assets,
            )
            .expect("builtin live surface validator");
        out.enable_runtime_component_validation::<Surface>(
            "engine.surface@1",
            surface_runtime_eligible,
        )
        .expect("builtin runtime surface");
        out.enable_runtime_component_hash::<Surface>("engine.surface@1")
            .expect("builtin surface digest");
        if let Some(binding) = out.registry.components.get_mut("engine.surface@1") {
            let direct = canonical_hash::state::ComponentWriter::for_surface();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
                adapter.fast_kind = FastLiveKind::BuiltinSurface;
            }
        }
        out.bind_component::<ViewTexture>(engine_model::VIEW_TEXTURE)
            .unwrap();
        out.bind_component::<RenderPipeline>("engine.render_pipeline@1")
            .unwrap();
        out.bind_component::<Lod>("engine.lod@1").unwrap();
        out.registry
            .model
            .replace_live_component_validator::<Lod>(
                "engine.lod@1",
                validate_live_lod,
                None::<fn(&Lod, &mut usize, &mut usize) -> Result<(), engine_model::Diagnostic>>,
            )
            .expect("builtin live lod validator");
        out.enable_runtime_component_validation::<Lod>("engine.lod@1", lod_runtime_eligible)
            .expect("builtin runtime lod");
        out.enable_runtime_component_hash::<Lod>("engine.lod@1")
            .expect("builtin lod digest");
        out.bind_component::<MeshLod>("engine.mesh_lod@1").unwrap();
        out.bind_component::<PixelSnap>(engine_model::PIXEL_SNAP)
            .unwrap();
        out.registry
            .model
            .replace_live_component_validator::<PixelSnap>(
                engine_model::PIXEL_SNAP,
                validate_live_pixel_snap,
                None::<
                    fn(&PixelSnap, &mut usize, &mut usize) -> Result<(), engine_model::Diagnostic>,
                >,
            )
            .expect("builtin live pixel_snap validator");
        out.enable_runtime_component_validation::<PixelSnap>(
            engine_model::PIXEL_SNAP,
            pixel_snap_runtime_eligible,
        )
        .expect("builtin runtime pixel_snap");
        out.enable_runtime_component_hash::<PixelSnap>(engine_model::PIXEL_SNAP)
            .expect("builtin pixel_snap digest");
        out.bind_component::<DitherFade>(engine_model::DITHER_FADE)
            .unwrap();
        out.registry
            .model
            .replace_live_component_validator::<DitherFade>(
                engine_model::DITHER_FADE,
                validate_live_dither_fade,
                None::<
                    fn(&DitherFade, &mut usize, &mut usize) -> Result<(), engine_model::Diagnostic>,
                >,
            )
            .expect("builtin live dither_fade validator");
        out.enable_runtime_component_validation::<DitherFade>(
            engine_model::DITHER_FADE,
            dither_fade_runtime_eligible,
        )
        .expect("builtin runtime dither_fade");
        out.enable_runtime_component_hash::<DitherFade>(engine_model::DITHER_FADE)
            .expect("builtin dither_fade digest");
        out.bind_component::<instances::InstanceSet>(engine_model::instances::INSTANCE_SET)
            .unwrap();
        out.bind_component::<instances::InstanceBurst>(engine_model::instances::INSTANCE_BURST)
            .unwrap();
        out.bind_component::<vat_crowd::VatCrowd>(engine_model::vat_crowd::VAT_CROWD)
            .unwrap();
        out.bind_component::<Sprite>("engine.sprite@1").unwrap();
        out.registry
            .components
            .get_mut("engine.sprite@1")
            .unwrap()
            .encode_checked = encode_sprite_checked;
        out.registry
            .model
            .attach_live_component_validator_with_assets::<Sprite>(
                "engine.sprite@1",
                validate_live_sprite,
                validate_live_sprite_assets,
            )
            .expect("builtin live sprite validator");
        out.enable_runtime_component_validation::<Sprite>(
            "engine.sprite@1",
            sprite_runtime_eligible,
        )
        .expect("builtin runtime sprite");
        out.enable_runtime_component_hash::<Sprite>("engine.sprite@1")
            .expect("builtin sprite digest");
        if let Some(binding) = out.registry.components.get_mut("engine.sprite@1") {
            let direct = canonical_hash::state::ComponentWriter::for_sprite();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
                adapter.fast_kind = FastLiveKind::BuiltinSprite;
            }
        }
        out.bind_component::<Tilemap>("engine.tilemap@1").unwrap();
        out.registry
            .components
            .get_mut("engine.tilemap@1")
            .unwrap()
            .encode_checked = encode_tilemap_checked;
        out.registry
            .model
            .replace_live_component_validator::<Tilemap>(
                "engine.tilemap@1",
                validate_live_tilemap,
                Some(validate_live_tilemap_assets),
            )
            .expect("builtin live tilemap validator");
        out.enable_runtime_component_validation::<Tilemap>(
            "engine.tilemap@1",
            tilemap_runtime_eligible,
        )
        .expect("builtin runtime tilemap");
        out.enable_runtime_component_hash::<Tilemap>("engine.tilemap@1")
            .expect("builtin tilemap digest");
        if let Some(binding) = out.registry.components.get_mut("engine.tilemap@1") {
            let direct = canonical_hash::state::ComponentWriter::for_tilemap();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
            }
        }
        out.bind_component::<Camera2d>("engine.camera2d@1").unwrap();
        out.registry
            .components
            .get_mut("engine.camera2d@1")
            .unwrap()
            .encode_checked = encode_camera2d_checked;
        out.registry
            .model
            .replace_live_component_validator::<Camera2d>(
                "engine.camera2d@1",
                validate_live_camera2d,
                None::<fn(&Camera2d, &mut usize, &mut usize) -> Result<(), engine_model::Diagnostic>>,
            )
            .expect("builtin live camera2d validator");
        out.enable_runtime_component_validation::<Camera2d>(
            "engine.camera2d@1",
            camera2d_runtime_eligible,
        )
        .expect("builtin runtime camera2d");
        out.enable_runtime_component_hash::<Camera2d>("engine.camera2d@1")
            .expect("builtin camera2d digest");
        if let Some(binding) = out.registry.components.get_mut("engine.camera2d@1") {
            let direct = canonical_hash::state::ComponentWriter::for_camera2d();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
            }
        }
        out.register_component::<Presentation>("engine.presentation@1",json!({"fields":{"active":{"type":"boolean"},"role":{"type":"string","max_length":96}}}),|v|if v.role.len()<=96{Ok(())}else{Err("Presentation role too long".into())}).unwrap();
        out.registry
            .components
            .get_mut("engine.presentation@1")
            .unwrap()
            .encode_checked = encode_presentation_checked;
        out.enable_runtime_component_validation::<Presentation>("engine.presentation@1", |_| true)
            .expect("builtin runtime presentation");
        out.enable_runtime_component_hash::<Presentation>("engine.presentation@1")
            .expect("builtin presentation digest");
        if let Some(binding) = out.registry.components.get_mut("engine.presentation@1") {
            let direct = canonical_hash::state::ComponentWriter::for_presentation();
            binding.stream_hash = direct;
            if let Some(adapter) = binding.runtime_eligible.as_mut() {
                adapter.hash = direct;
                adapter.fast_kind = FastLiveKind::BuiltinPresentation;
            }
        }
        out.registry
            .model
            .declare_builtin_scene_validator_reads(
                morph::MORPH_WEIGHTS,
                &[],
                &[(&[morph::MORPH_WEIGHTS], &["engine.mesh@1"])],
                Some(&[morph::MORPH_WEIGHTS]),
            )
            .expect("morph scene reads");
        out.registry
            .model
            .declare_builtin_scene_validator_reads(
                procedural_geometry::PROCEDURAL_MESH,
                &[],
                &[(
                    &[procedural_geometry::PROCEDURAL_MESH],
                    &[procedural_geometry::PROCEDURAL_MESH],
                )],
                Some(&[procedural_geometry::PROCEDURAL_MESH]),
            )
            .expect("procedural mesh scene reads");
        out.registry
            .model
            .declare_builtin_scene_validator_reads(
                skin::SKIN,
                &[],
                &[(&[skin::SKIN], &[skin::SKIN, "engine.mesh@1"])],
                Some(&[skin::SKIN]),
            )
            .expect("skin scene reads");
        out.registry
            .model
            .declare_builtin_scene_validator_reads(
                sprite_skin2d::SPRITE_SKIN2D,
                &[],
                &[
                    (&["engine.tilemap@1"], &["engine.tilemap@1"]),
                    (
                        &[sprite_skin2d::SPRITE_SKIN2D],
                        &[sprite_skin2d::SPRITE_SKIN2D, engine_model::TRANSFORM],
                    ),
                ],
                Some(&["engine.tilemap@1", sprite_skin2d::SPRITE_SKIN2D]),
            )
            .expect("sprite skin scene reads");
        for binding in out.registry.components.values_mut() {
            binding.trusted_decode = true;
        }
        out
    }
    fn bind_component<T: Component<Mutability = Mutable> + Clone + Serialize + DeserializeOwned>(
        &mut self,
        name: &str,
    ) -> Result<(), String> {
        if self.registry.components.contains_key(name)
            || self
                .registry
                .components
                .values()
                .any(|b| b.ty == TypeId::of::<T>())
        {
            return Err(format!("Duplicate component name or Rust type: {name}"));
        }
        // Never extend the application's codec promise to a later plugin.
        self.registry.reuse_restore_projection = false;
        self.registry.components.insert(
            name.into(),
            ComponentBinding {
                ty: TypeId::of::<T>(),
                read: |world, entity| {
                    world
                        .get::<T>(entity)
                        .map(|value| value as &(dyn Any + Sync))
                },
                read_ref: |entity| entity.get::<T>().map(|value| value as &(dyn Any + Sync)),
                runtime_eligible: None,
                stream_hash: canonical_hash::state::ComponentWriter::for_type::<T>(),
                copy: |source, from, destination, to| {
                    destination
                        .entity_mut(to)
                        .insert(source.get::<T>(from).expect("Prepared component").clone());
                },
                snapshot_column_into: fast_snapshot::snapshot_column_into_typed::<T>,
                snapshot_column_delta: fast_snapshot::snapshot_column_delta_typed::<T>,
                restore_column_in_place_delta: fast_snapshot::restore_column_in_place_delta_typed::<
                    T,
                >,
                restore_column_insert: fast_snapshot::restore_column_insert_typed::<T>,
                normalize: |value| {
                    let value: T = serde_json::from_value(value).map_err(|e| e.to_string())?;
                    serde_json::to_value(value).map_err(|e| e.to_string())
                },
                insert: |world, entity, value| {
                    let v: T = serde_json::from_value(value).map_err(|e| e.to_string())?;
                    world.entity_mut(entity).insert(v);
                    Ok(())
                },
                encode: |world, entity| {
                    world
                        .get::<T>(entity)
                        .map(serde_json::to_value)
                        .transpose()
                        .map_err(|e| e.to_string())
                },
                encode_checked: |world, entity, name| {
                    let Some(value) = world.get::<T>(entity) else {
                        return Ok(None);
                    };
                    let encoded = serde_json::to_value(value).map_err(|e| e.to_string())?;
                    validate_wire_numbers(&encoded)
                        .map_err(|e| format!("Component {name}: {e}"))?;
                    Ok(Some(encoded))
                },
                check_wire: |world, entity, name| {
                    if let Some(value) = world.get::<T>(entity) {
                        canonical_hash::check_projection_wire(value, name)?;
                    }
                    Ok(())
                },
                check_wire_typed: |world, entity, name| {
                    let Some(value) = world.get::<T>(entity) else {
                        return Ok(canonical_hash::InsertWireStatus::Clean);
                    };
                    canonical_hash::check_component_wire(value, name)
                },
                can_validate_typed: |model, name| model.can_validate_typed_component::<T>(name),
                validate_typed_only: |world, entity, model, name| {
                    let Some(value) = world.get::<T>(entity) else {
                        return Some(Vec::new());
                    };
                    model.validate_typed_component(name, value)
                },
                validate_typed_streaming: |world, entity, model, name| {
                    let Some(value) = world.get::<T>(entity) else {
                        return Ok(Some(Vec::new()));
                    };
                    match canonical_hash::check_component_wire(value, name)? {
                        canonical_hash::InsertWireStatus::Clean => {
                            Ok(model.validate_typed_component(name, value))
                        }
                        canonical_hash::InsertWireStatus::NeedsJsonFallback => Ok(None),
                    }
                },
                trusted_decode: false,
            },
        );
        self.registry
            .component_names_by_type
            .insert(TypeId::of::<T>(), name.into());
        Ok(())
    }
    pub fn register_component<
        T: Component<Mutability = Mutable> + Clone + Serialize + DeserializeOwned,
    >(
        &mut self,
        name: &str,
        descriptor: Value,
        validator: fn(&T) -> Result<(), String>,
    ) -> Result<&mut Self, String> {
        if self.registry.components.contains_key(name)
            || self
                .registry
                .components
                .values()
                .any(|b| b.ty == TypeId::of::<T>())
        {
            return Err(format!("Duplicate component registration: {name}"));
        }
        self.registry.model.remove(name);
        self.registry
            .model
            .register::<T>(name, descriptor, validator)?;
        self.bind_component::<T>(name)?;
        self.promote_optional_access(name);
        Ok(self)
    }

    /// Register a trusted O(dirty) per-entity live guard for an already-registered
    /// watched scene validator.
    ///
    /// When topology is unchanged and ONLY components listed in `covered_components`
    /// mutated on dirty entities, `WorldValidationCache` invokes `check_dirty_entity`
    /// for each dirty entity. Returning `true` proves that entity still satisfies all
    /// invariants of the named scene validator; returning `false` triggers fallback to
    /// the scene validator / full validation so diagnostics remain bit-identical.
    #[doc(hidden)]
    pub fn register_scene_validator_live_guard(
        &mut self,
        name: &str,
        covered_components: &[&str],
        check_dirty_entity: impl Fn(&EngineWorld, EntityHandle) -> bool + Send + Sync + 'static,
    ) -> Result<(), String> {
        let identity = self
            .registry
            .model
            .scene_validator_identity(name)
            .ok_or_else(|| format!("Scene validator {name} is not registered."))?;
        self.registry.scene_validator_guards.insert(
            name.to_owned(),
            SceneValidatorLiveGuard {
                identity,
                covered_components: covered_components.iter().map(|s| (*s).to_owned()).collect(),
                check_dirty_entity: Arc::new(check_dirty_entity),
            },
        );
        Ok(())
    }

    /// Trusted experimental live-validation adapter for a built-in component.
    /// `eligible` must be pure and prove that JSON serialization/deserialization
    /// preserves the typed value and that every encoded number is wire-safe.
    /// The codecs must be deterministic and have no observable effects; this
    /// opt-in explicitly permits skipping them during validation.
    /// Ineligible values use their original codec at the original ordered slot.
    /// Public scene/snapshot/checkpoint projection remains complete. Removing or
    /// replacing the model registration or adding asset selectors disables
    /// payload omission. An unpaired scene callback also disables omission when
    /// a validation projection is supplied to scene consumers.
    #[doc(hidden)]
    pub fn enable_runtime_component_validation<T: Component>(
        &mut self,
        name: &str,
        eligible: fn(&T) -> bool,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Unknown component {name}"))?;
        if binding.ty != TypeId::of::<T>() {
            return Err(format!("Component {name} has a different Rust type"));
        }
        self.registry
            .model
            .enable_runtime_component_validation::<T>(name)?;
        binding.runtime_eligible = Some(RuntimeComponentBinding {
            hash: None,
            fast_kind: FastLiveKind::Generic,
            registration: self
                .registry
                .model
                .capture_runtime_component_registration(name)
                .expect("Enabled runtime registration"),
            eligible: Arc::new(move |value| {
                eligible(
                    value
                        .downcast_ref::<T>()
                        .expect("Registered component type"),
                )
            }),
        });
        Ok(self)
    }

    /// Let a pure built-in component write directly into the snapshot digest.
    /// For every eligible value, hashing T directly must succeed and match
    /// hashing the checked encoder's JSON value. This is stricter than a serde
    /// roundtrip. For example, use string map keys and supported number types.
    /// The checked encoder may be skipped. The value and serde output must stay
    /// stable during all component and resource codecs in this immutable read.
    /// Replacing the checked encoder or the validation adapter revokes this.
    #[doc(hidden)]
    pub fn enable_runtime_component_hash<T: Component + Serialize>(
        &mut self,
        name: &str,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Unknown component {name}"))?;
        let adapter = binding
            .runtime_eligible
            .as_mut()
            .filter(|adapter| {
                binding.ty == TypeId::of::<T>()
                    && self
                        .registry
                        .model
                        .runtime_component_registration_matches(name, &adapter.registration)
            })
            .ok_or_else(|| {
                format!("Component {name} requires a matching live validation adapter")
            })?;
        adapter.hash = canonical_hash::state::ComponentWriter::for_type::<T>();
        Ok(self)
    }

    /// Register a trusted single-pass checked JSON encoder for an already-registered
    /// built-in component type. Output and wire-number errors must match
    /// `serde_json::to_value` followed by `validate_wire_numbers` identically.
    #[doc(hidden)]
    pub fn set_component_encode_checked<T: CheckedComponentEncoder>(
        &mut self,
        name: &str,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Unknown component {name}"))?;
        if binding.ty != TypeId::of::<T>() {
            return Err(format!("Component {name} has a different Rust type"));
        }
        if !T::matches_serde_hash() {
            binding.trusted_decode = false;
            binding.stream_hash = None;
            if let Some(adapter) = &mut binding.runtime_eligible {
                adapter.hash = None;
            }
        }
        binding.encode_checked = |world, entity, comp_name| {
            world
                .get::<T>(entity)
                .map(|value| value.encode_checked(comp_name))
                .transpose()
        };
        Ok(self)
    }

    /// Let a pure registered resource stream directly into `Engine::state_hash()` without
    /// allocating an intermediate JSON DOM or running a roundtrip decode.
    /// `eligible` must be pure and prove that derived `Serialize` output equals the resource's
    /// checked JSON roundtrip (all floats finite, all integers within JS safe range).
    /// Ineligible values fall back to `ResourceBinding::encode_checked`.
    #[doc(hidden)]
    pub fn enable_runtime_resource_hash<T: Serialize + 'static>(
        &mut self,
        name: &str,
        eligible: fn(&T) -> bool,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .resources
            .get_mut(name)
            .ok_or_else(|| format!("Unknown resource {name}"))?;
        if binding.ty != TypeId::of::<T>() {
            return Err(format!("Resource {name} has a different Rust type"));
        }
        binding.hash = canonical_hash::state::ResourceWriter::for_type::<T>().map(|writer| {
            RuntimeResourceHash {
                eligible: Arc::new(move |value| {
                    eligible(value.downcast_ref::<T>().expect("Registered resource type"))
                }),
                writer,
            }
        });
        Ok(self)
    }
    pub fn register_resource<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static>(
        &mut self,
        name: &str,
        initial: T,
        validator: fn(&T) -> Result<(), String>,
    ) -> Result<&mut Self, String> {
        self.register_scoped_resource(name, initial, validator, ResourceScope::Scene)
    }

    /// Declare authored component asset fields for shared validation, inspection,
    /// reimport and export. Register the component first; no asset I/O runs here.
    pub fn register_component_asset_references(
        &mut self,
        name: &str,
        declarations: Vec<AssetReferenceDeclaration>,
    ) -> Result<&mut Self, String> {
        self.registry
            .model
            .register_component_asset_references(name, declarations)?;
        Ok(self)
    }

    /// Register portable progression or other domain state for explicit session
    /// transfer. The same typed validator runs on defaults and injected values.
    pub fn register_session_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &mut self,
        name: &str,
        initial: T,
        validator: fn(&T) -> Result<(), String>,
    ) -> Result<&mut Self, String> {
        self.register_scoped_resource(name, initial, validator, ResourceScope::Session)
    }

    pub fn resource_scope(&self, name: &str) -> Option<ResourceScope> {
        self.registry
            .resources
            .get(name)
            .map(|binding| binding.scope)
    }

    fn register_scoped_resource<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static>(
        &mut self,
        name: &str,
        initial: T,
        validator: fn(&T) -> Result<(), String>,
        scope: ResourceScope,
    ) -> Result<&mut Self, String> {
        validator(&initial)?;
        let initial_wire = serde_json::to_value(&initial).map_err(|e| e.to_string())?;
        validate_wire_numbers(&initial_wire)?;
        // A checkpoint must be readable before this resource can enter a world.
        let _: T = T::deserialize(&initial_wire).map_err(|e| e.to_string())?;
        if self.registry.resources.contains_key(name)
            || self
                .registry
                .resources
                .values()
                .any(|b| b.ty == TypeId::of::<T>())
        {
            return Err(format!("Duplicate resource name or type: {name}"));
        }
        let descriptor = json!({"rust_type":std::any::type_name::<T>(),"initial":initial_wire,"checkpointed":true,"scope":scope});
        self.registry.resources.insert(
            name.into(),
            ResourceBinding {
                ty: TypeId::of::<T>(),
                scope,
                descriptor,
                initial: Arc::new(move || Box::new(initial.clone())),
                clone: |v| {
                    Box::new(
                        v.downcast_ref::<T>()
                            .expect("Resource type mismatch")
                            .clone(),
                    )
                },
                clone_arc: |v| {
                    Arc::new(
                        v.downcast_ref::<T>()
                            .expect("Resource type mismatch")
                            .clone(),
                    )
                },
                clone_into: |src, dst| {
                    dst.downcast_mut::<T>()
                        .expect("Resource type mismatch")
                        .clone_from(src.downcast_ref::<T>().expect("Resource type mismatch"));
                },
                decode: |v| Ok(Box::new(T::deserialize(v).map_err(|e| e.to_string())?)),
                encode: |v| {
                    serde_json::to_value(v.downcast_ref::<T>().ok_or("Resource type mismatch")?)
                        .map_err(|e| e.to_string())
                },
                encode_checked: None,
                read_pointers: |v, pointers| {
                    let typed = v.downcast_ref::<T>().ok_or("Resource type mismatch")?;
                    canonical_hash::pointer_extract::read_pointers_streaming(typed, pointers)
                },
                validate: Arc::new(move |v| {
                    validator(v.downcast_ref::<T>().ok_or("Resource type mismatch")?)
                }),
                hash: None,
                stream_hash: canonical_hash::state::ResourceWriter::for_type::<T>(),
                stream_hash_matches_checked: true,
            },
        );
        self.registry
            .resource_names_by_type
            .insert(TypeId::of::<T>(), name.into());
        self.promote_optional_access(name);
        Ok(self)
    }
    /// Register an optional zero-JSON, zero-base64 binary Merkle digest feeder for
    /// [`Engine::fast_state_hash`] on an already-registered resource.
    ///
    /// Canonical [`Engine::state_hash`], snapshots, and checkpoints keep using the
    /// resource's standard `Serialize` wire format unchanged. The feeder MUST feed
    /// every authoritative serialized field deterministically so restored/cloned
    /// worlds match bit-identically and every field mutation changes the digest.
    #[allow(clippy::type_complexity)]
    pub fn register_resource_fast_merkle_hash<T: 'static>(
        &mut self,
        name: &str,
        hash: fn(&T, &mut dyn FnMut(&[u8])) -> Result<(), String>,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .resources
            .get_mut(name)
            .ok_or_else(|| format!("Unknown resource {name}"))?;
        if binding.ty != TypeId::of::<T>() {
            return Err(format!("Resource type mismatch for {name}"));
        }
        let fast: canonical_hash::state::FastMerkleResourceFn =
            Arc::new(move |res_name, borrowed, sink| {
                let value = borrowed
                    .downcast_ref::<T>()
                    .ok_or_else(|| format!("Digest type mismatch for {res_name}"))?;
                hash(value, sink)
            });
        if let Some(writer) = binding.stream_hash.as_mut() {
            writer.fast_merkle = Some(fast);
        } else {
            binding.stream_hash = Some(canonical_hash::state::ResourceWriter::fast_merkle_only(
                fast,
            ));
        }
        Ok(self)
    }
    /// Registered logical action names in the same order as the action catalog.
    pub fn action_names(&self) -> impl Iterator<Item = &str> {
        self.registry.actions.keys().map(String::as_str)
    }
    /// Register a logical input action with an explicit finite `[minimum, maximum]`
    /// range. Missing actions read as zero.
    pub fn register_action(
        &mut self,
        name: &str,
        description: &str,
        minimum: f32,
        maximum: f32,
    ) -> Result<&mut Self, String> {
        const SAFE: f64 = 9_007_199_254_740_991.0;
        if name.is_empty()
            || name.len() > 96
            || self.registry.actions.contains_key(name)
            || !minimum.is_finite()
            || !maximum.is_finite()
            || f64::from(minimum).abs() > SAFE
            || f64::from(maximum).abs() > SAFE
            || minimum > maximum
        {
            return Err(
                "Action must have a unique bounded name and a finite range with minimum <= maximum"
                    .into(),
            );
        }
        let default = if minimum <= 0. && maximum >= 0. {
            0.
        } else {
            minimum
        };
        self.registry.actions.insert(
            name.into(),
            ActionDescriptor {
                description: description.into(),
                minimum,
                maximum,
                default,
            },
        );
        Ok(self)
    }
    /// Opt into checkpointing previous-tick action values (`engine.previous_actions@1`)
    /// so `EngineWorld::previous_action`, `action_pressed`, and `action_released` continue
    /// identically across save/restore boundaries. Multiple plugins can opt in.
    pub fn enable_action_edges(&mut self) -> Result<&mut Self, String> {
        // Only reuse this built-in binding. A game resource with the same
        // name or type must still trip register_resource's duplicate check.
        if self
            .registry
            .resources
            .get(PREVIOUS_ACTIONS)
            .is_some_and(|binding| {
                binding.ty == TypeId::of::<PreviousActions>() && binding.encode_checked.is_some()
            })
        {
            return Ok(self);
        }
        self.register_resource(
            PREVIOUS_ACTIONS,
            PreviousActions::default(),
            validate_previous_actions,
        )?;
        self.registry
            .resources
            .get_mut(PREVIOUS_ACTIONS)
            .unwrap()
            .encode_checked = Some(encode_previous_actions_checked);
        self.enable_runtime_resource_hash::<PreviousActions>(
            PREVIOUS_ACTIONS,
            previous_actions_hash_eligible,
        )?;
        if let Some(binding) = self.registry.resources.get_mut(PREVIOUS_ACTIONS) {
            let direct = canonical_hash::state::ResourceWriter::for_previous_actions();
            binding.stream_hash_matches_checked = direct.is_some();
            binding.stream_hash = direct.clone();
            if let (Some(fast), Some(writer)) = (&mut binding.hash, direct) {
                fast.writer = writer;
            }
        }
        Ok(self)
    }
    /// Opt into the game-owned 2D sprite batch resource (`engine.sprite_batches@1`),
    /// allowing up to `MAX_2D_QUADS` (65,536) batched 2D sprites outside the 4,096-entity cap.
    pub fn enable_sprite_batches(&mut self) -> Result<&mut Self, String> {
        self.register_resource(
            SPRITE_BATCHES2D,
            SpriteBatches2d::default(),
            SpriteBatches2d::validate,
        )?;
        self.registry
            .resources
            .get_mut(SPRITE_BATCHES2D)
            .unwrap()
            .encode_checked = Some(encode_sprite_batches_checked);
        self.enable_runtime_resource_hash::<SpriteBatches2d>(
            SPRITE_BATCHES2D,
            sprite_batches_hash_eligible,
        )?;
        if let Some(binding) = self.registry.resources.get_mut(SPRITE_BATCHES2D) {
            let direct = canonical_hash::state::ResourceWriter::for_sprite_batches2d();
            binding.stream_hash_matches_checked = direct.is_some();
            binding.stream_hash = direct.clone();
            if let (Some(fast), Some(writer)) = (&mut binding.hash, direct) {
                fast.writer = writer;
            }
        }
        Ok(self)
    }
    pub fn add_plugin(&mut self, plugin: impl Plugin) -> Result<&mut Self, String> {
        let before = self.clone();
        if let Err(error) = plugin.build(self) {
            *self = before;
            return Err(error);
        }
        Ok(self)
    }
    /// Whether a startup system has been registered by an earlier plugin.
    pub fn has_startup_system(&self, name: &str) -> bool {
        self.startup
            .iter()
            .any(|system| system.descriptor.name == name)
    }

    /// Whether a tick system has been registered so far, including checked systems.
    /// Plugins can use this to order themselves relative to an optional plugin.
    pub fn has_tick_system(&self, name: &str) -> bool {
        self.systems
            .iter()
            .any(|system| system.descriptor.name == name)
    }

    pub fn add_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: SystemFn,
    ) -> Result<&mut Self, String> {
        if self.has_tick_system(&descriptor.name) {
            return Err(format!("Duplicate system {}", descriptor.name));
        }
        self.systems.push(RegisteredSystem {
            descriptor,
            run: system_access::SystemRunner::Trusted(run),
            access: None,
        });
        Ok(self)
    }
    pub fn add_startup_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: SystemFn,
    ) -> Result<&mut Self, String> {
        if self
            .startup
            .iter()
            .any(|s| s.descriptor.name == descriptor.name)
        {
            return Err(format!("Duplicate startup system {}", descriptor.name));
        }
        self.startup.push(RegisteredSystem {
            descriptor,
            run: system_access::SystemRunner::Trusted(run),
            access: None,
        });
        Ok(self)
    }
    /// Reconcile entity membership after an isolated candidate edit. These
    /// callbacks must preserve retained simulation clocks and never perform a
    /// physics step or gameplay startup. Like systems, they are trusted Rust.
    pub fn add_reconcile_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: SystemFn,
    ) -> Result<&mut Self, String> {
        if self
            .reconcile
            .iter()
            .any(|s| s.descriptor.name == descriptor.name)
        {
            return Err(format!("Duplicate reconcile system {}", descriptor.name));
        }
        self.reconcile.push(RegisteredSystem {
            descriptor,
            run: system_access::SystemRunner::Trusted(run),
            access: None,
        });
        Ok(self)
    }
    /// Register a named, versioned read-only presentation projection. Modifiers run
    /// in name order, including authoring previews and restored candidates. Errors
    /// fail admission or quarantine a stepping engine through its normal path.
    /// Version the name whenever behavior changes in a legacy direct builder.
    ///
    /// This is `add_scoped_presentation_modifier` with
    /// `PresentationModifierScope::World { when_present: None }`: the modifier may read
    /// anything, so every step that runs it re-derives every published row from its
    /// cached base row. Declare a narrower scope where the code allows.
    pub fn add_presentation_modifier(
        &mut self,
        name: &str,
        modifier: PresentationModifier,
    ) -> Result<&mut Self, String> {
        self.add_scoped_presentation_modifier(
            name,
            PresentationModifierScope::World { when_present: None },
            modifier,
        )
    }
    /// Add a complete-world invariant checker. Despite the historical name,
    /// this also runs after startup, each fully validated step (see
    /// `ValidationPolicy`) and candidate edits.
    /// It must be pure, bounded and safe to repeat; never perform I/O or gameplay
    /// effects here. Expensive derived data should be prepared before validation.
    pub fn add_restore_validator(&mut self, validator: WorldValidator) -> &mut Self {
        self.restore_validators.push(validator);
        self.restore_validator_gates.push(None);
        self
    }
    /// Add a pure complete-world invariant checker gated by an O(1) monotonic world-epoch
    /// reader. During steady-state full validation steps, if `(world_instance_id,
    /// world_swap_epoch, epoch_fn(world))` matches the last successful check on this
    /// `Engine`, the validator is skipped in O(1). Forced full checks (`validate_full`,
    /// `Periodic` forced ticks, `restore`, `fast_restore`, `replace_resources`, `build`,
    /// and `validate_restore_validator`) always run the validator unconditionally.
    pub fn add_epoch_gated_restore_validator(
        &mut self,
        epoch_fn: impl Fn(&EngineWorld) -> u64 + Send + Sync + 'static,
        validator: WorldValidator,
    ) -> &mut Self {
        self.restore_validators.push(validator);
        self.restore_validator_gates.push(Some(Arc::new(epoch_fn)));
        self
    }
    /// Convenience wrapper around [`Self::add_epoch_gated_restore_validator`] for pure
    /// restore validators whose checks depend ONLY on world topology, lifecycle/scopes,
    /// and resource `T`.
    pub fn add_resource_gated_restore_validator<T: 'static>(
        &mut self,
        validator: WorldValidator,
    ) -> &mut Self {
        self.add_epoch_gated_restore_validator(
            |world| {
                let topo = world.topology_epoch();
                let res = world.resource_mutation_version::<T>();
                let life = world.resource_mutation_version::<entity_lifecycle::EntityLifecycle>();
                let scopes = world.resource_mutation_version::<scopes::Scopes>();
                topo.wrapping_mul(0x9e37_79b9_7f4a_7c15)
                    ^ res.rotate_left(17)
                    ^ life.rotate_left(33)
                    ^ scopes.rotate_left(49)
            },
            validator,
        )
    }
    /// Register an epoch-gated complete-world invariant checker with a stable diagnostic name.
    pub fn add_named_epoch_gated_restore_validator(
        &mut self,
        name: &'static str,
        epoch_fn: impl Fn(&EngineWorld) -> u64 + Send + Sync + 'static,
        validator: WorldValidator,
    ) -> Result<&mut Self, String> {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err("Invalid restore validator name".into());
        }
        if self
            .restore_validator_names
            .values()
            .any(|registered| *registered == name)
        {
            return Err(format!("Duplicate restore validator name: {name}"));
        }
        self.restore_validator_names
            .insert(self.restore_validators.len(), name);
        Ok(self.add_epoch_gated_restore_validator(epoch_fn, validator))
    }
    /// Register the same invariant with a stable name for opt-in diagnostic timings.
    /// Labels are unique within the application and never enter the catalog or a save.
    pub fn add_named_restore_validator(
        &mut self,
        name: &'static str,
        validator: WorldValidator,
    ) -> Result<&mut Self, String> {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err("Invalid restore validator name".into());
        }
        if self
            .restore_validator_names
            .values()
            .any(|registered| *registered == name)
        {
            return Err(format!("Duplicate restore validator name: {name}"));
        }
        self.restore_validator_names
            .insert(self.restore_validators.len(), name);
        Ok(self.add_restore_validator(validator))
    }
    /// Register an outbound-state watermark (at most 4, unique names). Under
    /// `ValidationPolicy::Periodic`, a step on which any watermark differs from its
    /// value at the end of the previous step runs complete-world validation before it
    /// returns, so nothing it made dispatchable leaves an unvalidated world. The read
    /// must be O(1) and must not serialize. Host configuration, not catalog identity.
    pub fn register_validation_watermark(
        &mut self,
        name: &str,
        watermark: ValidationWatermark,
    ) -> Result<&mut Self, String> {
        validation_policy::check_watermark(&self.validation_watermarks, name)?;
        self.validation_watermarks.push((name.into(), watermark));
        Ok(self)
    }
    /// Bind saves and inspection to the source identity compiled into an application.
    pub fn set_application_identity(&mut self, identity: &str) -> Result<&mut Self, String> {
        if identity.len() != 64
            || !identity
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("Application identity must be a lowercase SHA256 digest".into());
        }
        self.registry.application_identity = Some(identity.to_owned());
        Ok(self)
    }
    /// Bind authoring guards to the compiled validation and authoring behavior.
    ///
    /// This is deliberately separate from `set_application_identity`: changing
    /// authoring tools must invalidate reviewed edits without invalidating an
    /// otherwise identical simulation checkpoint. Build tools must still include
    /// every simulation-affecting dependency in the application identity.
    pub fn set_authoring_identity(&mut self, identity: &str) -> Result<&mut Self, String> {
        if identity.len() != 64
            || !identity
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("Authoring identity must be a lowercase SHA256 digest".into());
        }
        self.authoring_identity = Some(identity.to_owned());
        Ok(self)
    }
    /// Read both bound identities from this factory invocation without exporting its catalogs.
    pub fn into_compiled_identities(self) -> CompiledApplicationIdentities {
        CompiledApplicationIdentities {
            simulation: self.registry.application_identity,
            authoring: self.authoring_identity,
        }
    }
    /// Registered authored schemas and the optional compiled authoring identity.
    /// Direct legacy builders retain their original catalog when no identity is set.
    pub fn authoring_catalog(&self) -> Value {
        let mut catalog = self.registry.model.catalog();
        extensions::include_catalog(&self.registry, &mut catalog);
        jobs::include_catalog(&self.registry, &mut catalog);
        if let Some(identity) = &self.authoring_identity {
            catalog["authoring_identity"] = json!(identity);
        }
        catalog
    }
    /// Keep the registered data contract but execute no gameplay in an authoring world.
    pub fn for_preview(mut self) -> Self {
        jobs::disable_execution(&mut self.registry);
        self.systems.clear();
        self.startup.clear();
        self.reconcile.clear();
        self.restore_validators.clear();
        self.restore_validator_gates.clear();
        self.restore_validator_names.clear();
        self
    }

    /// Host execution toggle for deterministic parallel system wave execution (defaults to `true`).
    /// Host policy only: never enters catalog identity, checkpoints, or state hashes.
    pub fn with_parallel_systems(mut self, enabled: bool) -> Self {
        self.parallel_systems = enabled;
        self
    }

    /// Mutable host toggle for deterministic parallel system wave execution (defaults to `true`).
    /// Host policy only: never enters catalog identity, checkpoints, or state hashes.
    pub fn set_parallel_systems(&mut self, enabled: bool) -> &mut Self {
        self.parallel_systems = enabled;
        self
    }

    /// Host execution toggle for presentation maintenance mode (defaults to `DirtyRows`).
    /// Setting `PresentationMode::Disabled` skips startup and per-step presentation work
    /// for headless batch runs. Host policy only: never enters catalog identity or state.
    pub fn with_presentation_mode(mut self, mode: PresentationMode) -> Self {
        self.presentation_mode = mode;
        self
    }

    /// Mutable host toggle for presentation maintenance mode (defaults to `DirtyRows`).
    pub fn set_presentation_mode(&mut self, mode: PresentationMode) -> &mut Self {
        self.presentation_mode = mode;
        self
    }
    pub fn model_registry(&self) -> &ComponentRegistry {
        &self.registry.model
    }
    pub fn model_registry_mut(&mut self) -> &mut ComponentRegistry {
        &mut self.registry.model
    }
    pub fn catalog(&self) -> Value {
        catalog(
            &self.registry,
            &self.systems,
            &self.startup,
            &self.reconcile,
        )
    }
    /// Validate and decode one immutable scene before any seed-specific startup.
    /// Use this for batches whose registrations and component values are fixed.
    pub fn prepare_scene(self, scene: Scene) -> Result<PreparedScene, String> {
        let (template, startup) = self.prepare_engine(scene, 0)?;
        Ok(PreparedScene { template, startup })
    }

    pub fn build(self, scene: Scene, seed: u64) -> Result<Engine, String> {
        self.build_with_resources(scene, seed, BTreeMap::new())
    }

    /// Construct a world with validated registered resource values before any
    /// startup system executes. Omitted resources use their registered defaults.
    /// Callers decide which resource scopes to transfer; this API also supports
    /// scene-local construction context without changing checkpoint restore rules.
    pub fn build_with_resources(
        self,
        scene: Scene,
        seed: u64,
        initial: BTreeMap<String, Value>,
    ) -> Result<Engine, String> {
        let (engine, startup) = self.prepare_engine(scene, seed)?;
        start_engine(engine, &startup, initial)
    }

    /// Admit complete entity state and an initial clock before startup while
    /// retaining the authored base scene's checkpoint identity. The caller owns
    /// transfer policy; every entity and resource is validated before callbacks.
    pub fn build_composed(
        self,
        scene: Scene,
        seed: u64,
        initial_tick: u64,
        initial: BTreeMap<String, Value>,
        entities: BTreeMap<String, EntityDef>,
    ) -> Result<Engine, String> {
        let (mut engine, startup) = self.prepare_engine(scene, seed)?;
        if initial_tick > MAX_TICK {
            return Err("Initial clock exceeds tick limits".into());
        }
        // The base codecs must pass before composing the new world. Its entities
        // come from the caller, so serializing a second entity map is unnecessary.
        engine.world.check_component_projection()?;
        let composed = Scene {
            schema_version: 1,
            id: engine.world.scene_id.clone(),
            label: engine.world.scene_label.clone(),
            entities,
        };
        engine.world = EngineWorld::from_scene(composed, seed, engine.registry.clone())?;
        engine.world.tick = initial_tick;
        start_engine(engine, &startup, initial)
    }

    /// Admit a checkpoint against its original authored scene and full ordered
    /// catalog without executing startup callbacks. Restored backend resources
    /// must exist before whole-world validators inspect them. Normal restore
    /// enforces all format, checksum, source, catalog and resource checks.
    pub fn restore_checkpoint(
        self,
        scene: Scene,
        checkpoint: Checkpoint,
    ) -> Result<Engine, String> {
        let (mut engine, _) = self.prepare_engine(scene, checkpoint.seed)?;
        engine.restore(checkpoint)?;
        Ok(engine)
    }

    // Construct the private shell shared by fresh build and restoration. It is
    // never returned to callers until the corresponding admission has completed.
    fn prepare_engine(
        mut self,
        scene: Scene,
        seed: u64,
    ) -> Result<(Engine, Vec<RegisteredSystem>), String> {
        check_seed(seed)?;
        let systems = ordered(self.systems)?;
        let startup = ordered(self.startup)?;
        let reconcile = ordered(self.reconcile)?;
        for stage in [&systems, &startup, &reconcile] {
            system_access::validate(&self.registry, stage)?;
        }
        let catalog = catalog(&self.registry, &systems, &startup, &reconcile);
        let fingerprint = hash(&catalog)?;
        let resource_count = self.registry.resources.len();
        self.registry.resource_indices_by_type =
            FastMap::with_capacity_and_hasher(resource_count, FastStrBuildHasher);
        self.registry.resource_indices_by_name =
            FastMap::with_capacity_and_hasher(resource_count, FastStrBuildHasher);
        self.registry.resource_epoch_flags_by_slot = Vec::with_capacity(resource_count);
        let has_presentation_modifiers = !self.registry.presentation_modifiers.is_empty();
        for (slot, (name, binding)) in self.registry.resources.iter().enumerate() {
            self.registry
                .resource_indices_by_type
                .insert(binding.ty, slot);
            self.registry
                .resource_indices_by_name
                .insert(name.clone(), slot);
            let mut flags = 0u8;
            if name == engine_model::SPRITE_BATCHES2D
                || name.starts_with("engine.audio")
                || name.starts_with("audio.")
                || has_presentation_modifiers
            {
                flags |= registry::epoch_flags::ASSET_REF;
            }
            if !name.starts_with("engine.") || name.starts_with("engine.ui") {
                flags |= registry::epoch_flags::UI;
            }
            if name.starts_with("engine.audio") || name.starts_with("audio.") {
                flags |= registry::epoch_flags::AUDIO;
            }
            if name == "engine.scene_layer_state@1" || name == "engine.scene_layer_request@1" {
                flags |= registry::epoch_flags::PERSISTENT;
            }
            if name.starts_with("engine.physics.")
                || name.contains("body_controls3d")
                || name.contains("body_influences3d")
                || name.contains("collision_exceptions3d")
                || name.contains("kinematic_commands3d")
                || name.contains("kinematic_batches3d")
            {
                flags |= registry::epoch_flags::PHYSICS3D;
            }
            if name.starts_with("engine.physics2d.")
                || name.contains("body_controls2d")
                || name.contains("body_influences2d")
                || name.contains("collision_exceptions2d")
                || name.contains("kinematic_commands2d")
                || name.contains("kinematic_batches2d")
            {
                flags |= registry::epoch_flags::PHYSICS2D;
            }
            self.registry.resource_epoch_flags_by_slot.push(flags);
        }
        let component_count = self.registry.components.len();
        self.registry.component_epoch_flags_by_type =
            FastMap::with_capacity_and_hasher(component_count, FastStrBuildHasher);
        for (name, binding) in &self.registry.components {
            let mut flags = 0u8;
            if self.registry.model.component_has_asset_references(name)
                || name == "engine.presentation@1"
                || name == "engine.activation@1"
                || name.starts_with("engine.particle")
                || name.starts_with("engine.trail")
                || name.starts_with("engine.ui")
                || name.starts_with("engine.audio")
                || has_presentation_modifiers
            {
                flags |= registry::epoch_flags::ASSET_REF;
            }
            if name.starts_with("engine.ui") || name == "engine.activation@1" {
                flags |= registry::epoch_flags::UI;
            }
            if name.starts_with("engine.audio")
                || name == "engine.activation@1"
                || name == "engine.persistent_entity@1"
            {
                flags |= registry::epoch_flags::AUDIO;
            }
            if name == "engine.input_map@1" {
                flags |= registry::epoch_flags::INPUT_MAP;
            }
            if name == "engine.persistent_entity@1"
                || name == "engine.scene_origin@1"
                || name == "engine.scene_layers@1"
                || name == "engine.world@1"
                || name == "engine.world_background@1"
                || self.registry.model.component_has_entity_references(name)
            {
                flags |= registry::epoch_flags::PERSISTENT;
            }
            if name.starts_with("engine.particle")
                || name.starts_with("engine.trail")
                || name == engine_model::TRANSFORM
                || name == "engine.activation@1"
            {
                flags |= registry::epoch_flags::PARTICLE_TRAIL;
            }
            if name == engine_model::TRANSFORM
                || name == "engine.activation@1"
                || name == "engine.mesh@1"
                || name == engine_model::TERRAIN
                || name.starts_with("engine.physics.")
                || matches!(
                    name.as_str(),
                    "engine.rigid_body@1"
                        | "engine.collider@1"
                        | "engine.convex_collider@1"
                        | "engine.compound_collider@1"
                        | "engine.trimesh_collider@1"
                        | "engine.collision_groups@1"
                        | "engine.physics_joint@1"
                        | "engine.physics_joint_state@1"
                        | "engine.physics_material3d@1"
                        | "engine.body_mass3d@1"
                        | "engine.body_motion3d@1"
                        | "engine.character_controller@1"
                        | "engine.character_motor@1"
                        | "engine.character_motion@1"
                        | "engine.character_platform@1"
                        | "engine.character_frame@1"
                        | "engine.character_ride@1"
                        | "engine.character_push@1"
                        | "engine.character_push_state@1"
                        | "engine.character_balance@1"
                        | "engine.character_root_motion@1"
                        | "engine.ground_probe@1"
                        | "engine.vehicle@1"
                        | "engine.vehicle_control@1"
                        | "engine.vehicle_state@1"
                        | "engine.ragdoll@1"
                        | "engine.ragdoll_balance@1"
                        | "engine.ragdoll_recovery@1"
                )
            {
                flags |= registry::epoch_flags::PHYSICS3D;
            }
            if name == engine_model::TRANSFORM
                || name == "engine.activation@1"
                || name == "engine.tilemap@1"
                || name == "engine.tile_collider2d@1"
                || name.starts_with("engine.physics2d.")
                || matches!(
                    name.as_str(),
                    "engine.rigid_body2d@1"
                        | "engine.collider2d@1"
                        | "engine.compound_collider2d@1"
                        | "engine.collision_groups2d@1"
                        | "engine.physics_joint2d@1"
                        | "engine.physics_joint_state2d@1"
                        | "engine.physics_material2d@1"
                        | "engine.body_mass2d@1"
                        | "engine.body_motion2d@1"
                        | "engine.character_controller2d@1"
                        | "engine.character_motor2d@1"
                        | "engine.character_platform2d@1"
                        | "engine.platform2d@1"
                        | "engine.top_down_controller2d@1"
                        | "engine.top_down_motor2d@1"
                )
            {
                flags |= registry::epoch_flags::PHYSICS2D;
            }
            self.registry
                .component_epoch_flags_by_type
                .insert(binding.ty, flags);
        }
        let step_flags = engine::StepFeatureFlags::from_registry(&self.registry);
        let registry = Arc::new(self.registry);
        let source_revision = scene.revision();
        let source_id = scene.id.clone();
        let source_label = scene.label.clone();
        let world = EngineWorld::from_scene(scene, seed, registry.clone())?;
        for system in &systems {
            processing::validate_system(&world, &system.descriptor)?;
        }
        let tick_schedule = Arc::new(engine::TickWaveSchedule::from_registered(&systems));
        let last_change_tick_check = world.ecs.read_change_tick().get();
        let restore_validator_stamps = vec![None; self.restore_validators.len()];
        let engine = Engine {
            world,
            registry,
            systems,
            tick_schedule,
            reconcile,
            restore_validators: self.restore_validators,
            restore_validator_gates: Arc::new(self.restore_validator_gates),
            restore_validator_stamps,
            restore_validator_names: Arc::new(self.restore_validator_names),
            last_change_tick_check,
            catalog: Arc::new(catalog),
            fingerprint,
            source_revision,
            source_id,
            source_label,
            presentation: on_demand_presentation::OnDemandPresentation::with_mode(
                self.presentation_mode,
            ),
            fault: None,
            validation: validation_policy::ValidationSchedule::new(self.validation_watermarks),
            component_check: ComponentCheck::default(),
            last_step: LastStepRecord::default(),
            last_tick_dirty: profiling::TickDirtyStats::default(),
            tick_timing_ring: profiling::TickTimingRing::new(),
            parallel_systems: self.parallel_systems,
            last_wave_stats: system_access::ParallelWaveStats::default(),
            wave_scratch: engine::ParallelWaveScratch::default(),
            domain_before_scratch: Vec::new(),
            step_flags,
        };
        Ok((engine, startup))
    }
}

fn check_seed(seed: u64) -> Result<(), String> {
    if seed > u32::MAX as u64 {
        return Err("Seeds must fit u32 for browser interoperability".into());
    }
    Ok(())
}

/// A validated, decoded scene with an immutable schedule and no startup effects.
/// Each call to [`Self::build`] copies typed components and resources, installs
/// the requested seed and runs the normal startup and validation pipeline.
/// Keep this scoped to a single observed source and application registration.
pub struct PreparedScene {
    template: Engine,
    startup: Vec<RegisteredSystem>,
}

impl PreparedScene {
    /// Restore into an independent world using the same validated registration.
    /// This checks the entire checkpoint and skips startup, just like
    /// [`EngineBuilder::restore_checkpoint`].
    pub fn restore_checkpoint(&self, checkpoint: Checkpoint) -> Result<Engine, String> {
        self.template.restored_candidate(checkpoint)
    }

    pub fn build(&self, seed: u64) -> Result<Engine, String> {
        check_seed(seed)?;
        let mut world = self.template.world.clone_live();
        world.seed = seed;
        // A new game starts at its original presentation epochs. clone_live
        // normally signals discontinuity for an edit of a running engine.
        world.presentation_epoch = self.template.world.presentation_epoch;
        world.presentation_reset_epoch = self.template.world.presentation_reset_epoch;
        let engine = self.template.with_world(
            world,
            on_demand_presentation::OnDemandPresentation::with_mode(
                self.template.presentation_mode(),
            ),
            self.template.validation.clone(),
        );
        start_engine(engine, &self.startup, BTreeMap::new())
    }
}

fn start_engine(
    mut engine: Engine,
    startup: &[RegisteredSystem],
    initial: BTreeMap<String, Value>,
) -> Result<Engine, String> {
    // Decode all initial resources before exposing the world to startup.
    for (name, value) in initial {
        let binding = engine
            .registry
            .resources
            .get(&name)
            .ok_or_else(|| format!("Unknown initial resource {name}"))?;
        validate_wire_numbers(&value).map_err(|error| format!("Resource {name}: {error}"))?;
        let resource =
            (binding.decode)(&value).map_err(|error| format!("Resource {name}: {error}"))?;
        (binding.validate)(resource.as_ref())
            .map_err(|error| format!("Resource {name}: {error}"))?;
        engine.world.replace_resource_by_name(&name, resource);
    }
    let context = TickContext {
        tick: engine.world.tick,
        dt: 1. / TICK_HZ as f32,
        input: InputState::default(),
    };
    for system in startup {
        system
            .invoke(&mut engine.world, &context)
            .map_err(|e| format!("Startup {}: {e}", system.descriptor.name))?;
    }
    engine.world.validate()?;
    for validate in &engine.restore_validators {
        validate(&engine.world)?;
    }
    engine.presentation = engine
        .presentation
        .rebuilt(&engine.world, FullPresentationReason::Build)?;
    engine
        .validation
        .reset(&engine.world, ForcedValidation::Startup);
    Ok(engine)
}

pub(crate) fn catalog(
    registry: &Registry,
    systems: &[RegisteredSystem],
    startup: &[RegisteredSystem],
    reconcile: &[RegisteredSystem],
) -> Value {
    let mut value = json!({
        "engine": CORE_VERSION,
        "application_identity": registry.application_identity,
        "tick_hz": TICK_HZ,
        "execution": "serial",
        "access_declarations": "advisory",
        "actions": registry.actions,
        "presentation_modifiers": registry.presentation_modifiers.keys().collect::<Vec<_>>(),
        "integer_transport": "Integers outside JavaScript safe range must use decimal string serde adapters",
        "asset_reference_limits": asset_reference_limits(),
        "resources": registry.resources.iter()
            .map(|(n, b)| (n.clone(), b.descriptor.clone()))
            .collect::<BTreeMap<_, _>>(),
        "systems": systems.iter().map(system_access::descriptor).collect::<Vec<_>>(),
        "startup": startup.iter().map(system_access::descriptor).collect::<Vec<_>>(),
        "reconcile": reconcile.iter().map(system_access::descriptor).collect::<Vec<_>>()
    });
    let mut model = registry.model.catalog();
    value["components"] = model["components"].take();
    value["scene_validators"] = model["scene_validators"].take();
    if registry
        .resources
        .contains_key(deferred_commands::DEFERRED_COMMANDS)
    {
        value["deferred_commands"] = json!({"version":1,"boundary":"after_pause_admission_before_systems","order":"ticket_ascending","ownership":"entity_generation","scope":"scene"});
    }
    if !registry.component_clocks.is_empty() || !registry.resource_clocks.is_empty() {
        value["dormancy_clocks"] =
            json!({"components":registry.component_clocks,"resources":registry.resource_clocks});
    }

    if let Some(progress) = &registry.progress {
        value["progress"] = progress.descriptor();
    }
    progress::include_sections_catalog(registry, &mut value);
    extensions::include_catalog(registry, &mut value);
    numeric::include_catalog(registry, &mut value);
    host_channels::include_catalog(registry, &mut value);
    jobs::include_catalog(registry, &mut value);
    value_modifiers::include_catalog(registry, &mut value);
    atomic_commands::include_catalog(registry, &mut value);
    system_access::include_catalog(&mut value, systems, startup, reconcile);
    value
}
pub(crate) fn ordered(systems: Vec<RegisteredSystem>) -> Result<Vec<RegisteredSystem>, String> {
    let names: BTreeSet<_> = systems.iter().map(|s| s.descriptor.name.clone()).collect();
    let mut deps: BTreeMap<String, BTreeSet<String>> =
        names.iter().map(|n| (n.clone(), BTreeSet::new())).collect();
    for system in &systems {
        for name in &system.descriptor.after {
            if !names.contains(name) {
                return Err(format!(
                    "{} depends on unknown system {name}",
                    system.descriptor.name
                ));
            }
            deps.get_mut(&system.descriptor.name)
                .unwrap()
                .insert(name.clone());
        }
        for name in &system.descriptor.before {
            if !names.contains(name) {
                return Err(format!(
                    "{} orders before unknown system {name}",
                    system.descriptor.name
                ));
            }
            deps.get_mut(name)
                .unwrap()
                .insert(system.descriptor.name.clone());
        }
    }
    let mut remaining: BTreeMap<_, _> = systems
        .into_iter()
        .map(|s| (s.descriptor.name.clone(), s))
        .collect();
    let mut out = vec![];
    while !remaining.is_empty() {
        let next = remaining
            .keys()
            .find(|name| deps[*name].is_empty())
            .cloned()
            .ok_or("System ordering contains a cycle")?;
        out.push(remaining.remove(&next).unwrap());
        for set in deps.values_mut() {
            set.remove(&next);
        }
    }
    Ok(out)
}
