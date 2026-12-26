use super::*;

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

#[cfg(test)]
mod wave48_core_perf_tests {
    use super::*;
    use crate::system_access::ENTITIES;
    use std::collections::BTreeMap;

    #[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wave48Pulse {
        phase: f32,
    }

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wave48Tint {
        boost: f32,
    }

    fn uuid(n: u32) -> String {
        format!("92000000-0000-4000-8000-{n:012}")
    }

    fn wave48_scene() -> Scene {
        let mut entities = BTreeMap::new();
        // 0: flat root, 1..4: 4-deep hierarchy, 5: disabled parent, 6: child of disabled parent,
        // 7..11: flat pulsing shapes.
        for i in 0..12u32 {
            let parent = match i {
                2 => Some(uuid(1)),
                3 => Some(uuid(2)),
                4 => Some(uuid(3)),
                6 => Some(uuid(5)),
                _ => None,
            };
            let mut components = BTreeMap::from([
                (
                    "engine.transform3d@1".to_owned(),
                    json!(Transform {
                        translation: [i as f32 * 0.5, 0.0, 0.0],
                        ..Default::default()
                    }),
                ),
                (
                    "engine.shape@1".to_owned(),
                    json!(Shape {
                        kind: "box".into(),
                        color: [0.25, 0.5, 0.75],
                    }),
                ),
            ]);
            if i == 5 {
                components.insert(
                    activation::ACTIVATION.to_owned(),
                    json!(activation::Activation { enabled: false }),
                );
            }
            if i.is_multiple_of(2) {
                components.insert(
                    "test.wave48_pulse@1".to_owned(),
                    json!(Wave48Pulse {
                        phase: i as f32 * 0.1
                    }),
                );
            }
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("W48_{i}"),
                    parent,
                    components,
                },
            );
        }
        Scene {
            schema_version: 1,
            id: "92000000-0000-4000-8000-ffffffffffff".into(),
            label: "Wave48Perf".into(),
            entities,
        }
    }

    fn wave48_builder() -> EngineBuilder {
        let mut b = EngineBuilder::new();
        b.add_plugin(activation::ActivationPlugin).unwrap();
        b.register_component::<Wave48Pulse>(
            "test.wave48_pulse@1",
            json!({
                "type": "object",
                "required": ["phase"],
                "properties": { "phase": { "type": "number" } },
                "additionalProperties": false
            }),
            |_| Ok(()),
        )
        .unwrap();
        b.register_resource::<Wave48Tint>("test.wave48_tint@1", Wave48Tint::default(), |_| Ok(()))
            .unwrap();
        b.add_system(SystemDescriptor::new("w48_step"), |world, tick| {
            let mut ids = Vec::new();
            world.query_active_into::<Wave48Pulse>(&mut ids);
            for id in &ids {
                if let Some(t) = world.get_mut::<Transform>(id) {
                    t.translation[1] = (tick.tick as f32) * 0.0625;
                }
                if let Some(p) = world.get_mut::<Wave48Pulse>(id) {
                    p.phase += 0.125;
                }
            }
            if tick.tick.is_multiple_of(4)
                && let Some(tint) = world.resource_mut::<Wave48Tint>()
            {
                tint.boost = (tick.tick as f32) * 0.01;
            }
            Ok(())
        })
        .unwrap();
        b.add_scoped_presentation_modifier(
            "w48_rows_tint",
            PresentationModifierScope::Rows {
                reads: vec!["test.wave48_pulse@1".into(), "test.wave48_tint@1".into()],
            },
            |world, rows| {
                let boost = world
                    .resource::<Wave48Tint>()
                    .map(|r| r.boost)
                    .unwrap_or(0.0);
                for row in rows {
                    if let Some(pulse) = world.get::<Wave48Pulse>(&row.id) {
                        row.color[0] = (0.25 + boost + pulse.phase * 0.01).min(1.0);
                    }
                }
                Ok(())
            },
        )
        .unwrap();
        b
    }

    #[test]
    fn query_into_ids_into_and_query_active_into_parity_and_buffer_reuse() {
        let engine = wave48_builder().build(wave48_scene(), 48).unwrap();

        let expected_ids = engine.world.ids();
        let expected_shapes = engine.world.query::<Shape>();
        let expected_pulses = engine.world.query::<Wave48Pulse>();
        let expected_active_shapes = engine.world.query_active::<Shape>();
        let expected_active_pulses = engine.world.query_active::<Wave48Pulse>();

        // Disabled parent (5) and its child (6) must both be excluded from active queries.
        assert!(!expected_active_shapes.contains(&uuid(5)));
        assert!(!expected_active_shapes.contains(&uuid(6)));
        assert!(!expected_active_pulses.contains(&uuid(6)));
        assert_eq!(expected_ids.len(), 12);
        assert_eq!(expected_active_shapes.len(), 10);

        let mut buf = Vec::new();
        engine.world.ids_into(&mut buf);
        assert_eq!(buf, expected_ids);
        let ptr = buf.as_ptr();
        let cap = buf.capacity();
        let slot0_ptr = buf[0].as_ptr();
        let slot0_cap = buf[0].capacity();

        // Repeated calls across ids_into, query_into, and query_active_into reuse both
        // outer Vec storage and inner String capacities without reallocating.
        for _ in 0..8 {
            engine.world.query_into::<Shape>(&mut buf);
            assert_eq!(buf, expected_shapes);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);
            assert_eq!(buf[0].as_ptr(), slot0_ptr);
            assert_eq!(buf[0].capacity(), slot0_cap);

            engine.world.query_active_into::<Shape>(&mut buf);
            assert_eq!(buf, expected_active_shapes);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);

            engine.world.query_into::<Wave48Pulse>(&mut buf);
            assert_eq!(buf, expected_pulses);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);

            engine.world.query_active_into::<Wave48Pulse>(&mut buf);
            assert_eq!(buf, expected_active_pulses);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);

            engine.world.ids_into(&mut buf);
            assert_eq!(buf, expected_ids);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);
        }

        // Verify ReadWorld and SystemWorld access-checked *_into helpers.
        let mut checked_builder = EngineBuilder::new();
        checked_builder
            .add_plugin(activation::ActivationPlugin)
            .unwrap();
        checked_builder
            .register_component::<Wave48Pulse>(
                "test.wave48_pulse@1",
                json!({
                    "type": "object",
                    "required": ["phase"],
                    "properties": { "phase": { "type": "number" } },
                    "additionalProperties": false
                }),
                |_| Ok(()),
            )
            .unwrap();
        checked_builder
            .add_checked_system(
                SystemDescriptor::new("checked_into")
                    .reads(ENTITIES)
                    .reads("test.wave48_pulse@1"),
                |world, _| {
                    let mut ids = Vec::new();
                    world.ids_into(&mut ids)?;
                    assert_eq!(ids, world.ids()?);
                    let mut pulses = Vec::new();
                    world.query_into::<Wave48Pulse>(&mut pulses)?;
                    assert_eq!(pulses, world.query::<Wave48Pulse>()?);
                    Ok(())
                },
            )
            .unwrap();
        checked_builder
            .add_parallel_system(
                SystemDescriptor::new("parallel_into")
                    .reads(ENTITIES)
                    .reads("engine.shape@1"),
                |world, _, _| {
                    let mut ids = Vec::new();
                    world.ids_into(&mut ids)?;
                    assert_eq!(ids, world.ids()?);
                    let mut shapes = Vec::new();
                    world.query_into::<Shape>(&mut shapes)?;
                    assert_eq!(shapes, world.query::<Shape>()?);
                    Ok(())
                },
            )
            .unwrap();
        let mut checked_engine = checked_builder.build(wave48_scene(), 48).unwrap();
        checked_engine.step(InputState::default()).unwrap();

        // Undeclared component/entity access must still fail cleanly on *_into.
        let mut denied_builder = EngineBuilder::new();
        denied_builder
            .add_plugin(activation::ActivationPlugin)
            .unwrap();
        denied_builder
            .register_component::<Wave48Pulse>(
                "test.wave48_pulse@1",
                json!({
                    "type": "object",
                    "required": ["phase"],
                    "properties": { "phase": { "type": "number" } },
                    "additionalProperties": false
                }),
                |_| Ok(()),
            )
            .unwrap();
        denied_builder
            .add_checked_system(SystemDescriptor::new("denied_into"), |world, _| {
                let mut ids = Vec::new();
                world.ids_into(&mut ids)
            })
            .unwrap();
        let mut denied = denied_builder.build(wave48_scene(), 48).unwrap();
        assert!(denied.step(InputState::default()).is_err());
    }

    #[test]
    fn wave48_validation_and_presentation_parity_and_bounded_scratch() {
        let mut dirty = wave48_builder().build(wave48_scene(), 48).unwrap();
        let mut per_tick = wave48_builder().build(wave48_scene(), 48).unwrap();
        let mut periodic = wave48_builder().build(wave48_scene(), 48).unwrap();

        dirty.set_presentation_mode(PresentationMode::DirtyRows);
        per_tick.set_presentation_mode(PresentationMode::PerTick);
        periodic.set_presentation_mode(PresentationMode::DirtyRows);
        periodic
            .set_validation_policy(ValidationPolicy::Periodic { every: 5 })
            .unwrap();

        let mut saved_checkpoint = None;
        let mut warmed_val_caps = None;
        let mut warmed_pres_metrics = None;

        for step in 1..=24 {
            dirty.step(InputState::default()).unwrap();
            per_tick.step(InputState::default()).unwrap();
            periodic.step(InputState::default()).unwrap();

            let h_dirty = dirty.state_hash().unwrap();
            let h_per_tick = per_tick.state_hash().unwrap();
            let h_periodic = periodic.state_hash().unwrap();
            assert_eq!(h_dirty, h_per_tick, "state_hash mismatch at step {step}");
            assert_eq!(
                h_dirty, h_periodic,
                "periodic state_hash mismatch at step {step}"
            );

            let p_dirty = dirty.presentation();
            let p_per_tick = per_tick.presentation();
            let p_periodic = periodic.presentation();
            assert_eq!(
                serde_json::to_vec(&p_dirty).unwrap(),
                serde_json::to_vec(&p_per_tick).unwrap(),
                "presentation mismatch at step {step}"
            );
            assert_eq!(
                serde_json::to_vec(&p_dirty).unwrap(),
                serde_json::to_vec(&p_periodic).unwrap(),
                "periodic presentation mismatch at step {step}"
            );

            // After warmup (tick 2), thread-local validation scratch and presentation scratch
            // must remain strictly stable with zero capacity growth across steady-state ticks.
            if step == 2 {
                warmed_val_caps = Some(world_validation_scratch_caps());
                warmed_pres_metrics = Some(dirty.presentation.scratch_metrics());
            } else if step > 2 {
                assert_eq!(
                    Some(world_validation_scratch_caps()),
                    warmed_val_caps,
                    "validation scratch grew at step {step}"
                );
                assert_eq!(
                    Some(dirty.presentation.scratch_metrics()),
                    warmed_pres_metrics,
                    "presentation scratch reallocated at step {step}"
                );
            }

            if step == 12 {
                saved_checkpoint = Some(dirty.checkpoint().unwrap());
            }
        }

        // Checkpoint/restore parity from tick 12 to tick 24.
        let mut restored = wave48_builder().build(wave48_scene(), 48).unwrap();
        restored.restore(saved_checkpoint.unwrap()).unwrap();
        for _ in 13..=24 {
            restored.step(InputState::default()).unwrap();
        }
        assert_eq!(
            restored.state_hash().unwrap(),
            dirty.state_hash().unwrap(),
            "restored state_hash parity"
        );
        assert_eq!(
            serde_json::to_vec(&restored.presentation()).unwrap(),
            serde_json::to_vec(&dirty.presentation()).unwrap(),
            "restored presentation parity"
        );

        // Verify WorldValidationScratch::reset_and_cap shrinks oversized spikes cleanly.
        let mut scratch = WorldValidationScratch {
            arch_ranges: Vec::with_capacity(MAX_VAL_ARCH_CAP + 512),
            arch_codecs: Vec::with_capacity(MAX_VAL_ARCH_CODECS_CAP + 512),
            missing_req_indices: Vec::with_capacity(MAX_VAL_MISSING_REQS_CAP + 512),
            codec_req_ranges: Vec::with_capacity(MAX_VAL_CODEC_REQ_RANGES_CAP + 128),
            codec_req_ids: Vec::with_capacity(MAX_VAL_CODEC_REQ_IDS_CAP + 128),
            hierarchy_finished: FastSet::with_capacity_and_hasher(
                MAX_VAL_HIERARCHY_CAP + 512,
                FastStrBuildHasher,
            ),
            hierarchy_chain_vec: Vec::with_capacity(MAX_VAL_HIERARCHY_CAP + 512),
            hierarchy_chain_set: FastSet::with_capacity_and_hasher(
                MAX_VAL_HIERARCHY_CAP + 512,
                FastStrBuildHasher,
            ),
        };
        scratch.reset_and_cap();
        assert!(scratch.arch_ranges.capacity() <= MAX_VAL_ARCH_CAP);
        assert!(scratch.arch_codecs.capacity() <= MAX_VAL_ARCH_CODECS_CAP);
        assert!(scratch.missing_req_indices.capacity() <= MAX_VAL_MISSING_REQS_CAP);
        assert!(scratch.codec_req_ranges.capacity() <= MAX_VAL_CODEC_REQ_RANGES_CAP);
        assert!(scratch.codec_req_ids.capacity() <= MAX_VAL_CODEC_REQ_IDS_CAP);
        assert!(scratch.hierarchy_finished.capacity() <= MAX_VAL_HIERARCHY_CAP);
        assert!(scratch.hierarchy_chain_vec.capacity() <= MAX_VAL_HIERARCHY_CAP);
        assert!(scratch.hierarchy_chain_set.capacity() <= MAX_VAL_HIERARCHY_CAP);
    }

    #[test]
    fn wave48_direct_live_validation_scratch_warms_and_stays_stable() {
        // Pure built-in components + hierarchy so direct-live validation and hierarchy cycle
        // checks run on every step and warm WorldValidationScratch.
        let mut entities = BTreeMap::new();
        for i in 0..10u32 {
            let parent = if i > 0 && i < 6 {
                Some(uuid(i - 1))
            } else {
                None
            };
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("Live_{i}"),
                    parent,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".to_owned(),
                            json!(Transform {
                                translation: [i as f32, 0.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.shape@1".to_owned(),
                            json!(Shape {
                                kind: "box".into(),
                                color: [0.5, 0.5, 0.5],
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "92000000-0000-4000-8000-eeeeeeeeeeee".into(),
            label: "Wave48DirectLive".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder
            .add_system(SystemDescriptor::new("move_root"), |world, tick| {
                if let Some(t) = world.get_mut::<Transform>(&uuid(0)) {
                    t.translation[1] = (tick.tick as f32) * 0.125;
                }
                Ok(())
            })
            .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        let warmed = world_validation_scratch_caps();
        assert!(warmed.arch_ranges_cap > 0);
        assert!(warmed.arch_codecs_cap > 0);
        assert!(warmed.hierarchy_finished_cap > 0);
        assert!(warmed.hierarchy_chain_vec_cap > 0);
        for step in 3..=20 {
            engine.step(InputState::default()).unwrap();
            assert_eq!(
                world_validation_scratch_caps(),
                warmed,
                "direct-live validation scratch grew at step {step}"
            );
        }
    }
}

#[cfg(test)]
mod wave49_o1_lookup_and_inplace_presentation_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn uuid(n: u32) -> String {
        format!("93000000-0000-4000-8000-{n:012}")
    }

    fn box_entity(x: f32, parent: Option<String>) -> EntityDef {
        EntityDef {
            label: format!("W49_{x:.1}"),
            parent,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".to_owned(),
                    json!(Transform {
                        translation: [x, 0.0, 0.0],
                        ..Default::default()
                    }),
                ),
                (
                    "engine.shape@1".to_owned(),
                    json!(Shape {
                        kind: "box".into(),
                        color: [0.3, 0.6, 0.9],
                    }),
                ),
            ]),
        }
    }

    #[test]
    fn wave49_entity_index_stays_in_sync_across_spawn_despawn_respawn_batch_and_restore() {
        let mut entities = BTreeMap::new();
        entities.insert(uuid(0), box_entity(0.0, None));
        entities.insert(uuid(1), box_entity(1.0, Some(uuid(0))));
        entities.insert(uuid(2), box_entity(2.0, Some(uuid(1))));
        entities.insert(uuid(3), box_entity(3.0, None));
        let scene = Scene {
            schema_version: 1,
            id: "93000000-0000-4000-8000-ffffffffffff".into(),
            label: "Wave49IndexSync".into(),
            entities,
        };
        let mut engine = EngineBuilder::new().build(scene.clone(), 49).unwrap();
        engine.world.assert_entity_index_in_sync();

        // Spawn single + verify O(1) lookup and sync.
        engine.world.spawn(&uuid(4), box_entity(4.0, None)).unwrap();
        engine.world.assert_entity_index_in_sync();
        assert!(engine.world.contains(&uuid(4)));
        assert_eq!(
            engine.world.get::<Transform>(&uuid(4)).unwrap().translation[0],
            4.0
        );

        // Failed duplicate spawn must leave entity_index intact.
        assert!(engine.world.spawn(&uuid(4), box_entity(9.0, None)).is_err());
        engine.world.assert_entity_index_in_sync();

        // Despawn leaf entity, then re-spawn the exact same ID with new transform.
        let removed_leaf = engine.world.despawn(&uuid(4)).unwrap();
        assert_eq!(removed_leaf, vec![uuid(4)]);
        engine.world.assert_entity_index_in_sync();
        assert!(!engine.world.contains(&uuid(4)));
        assert!(engine.world.get::<Transform>(&uuid(4)).is_none());

        engine
            .world
            .spawn(&uuid(4), box_entity(14.0, Some(uuid(3))))
            .unwrap();
        engine.world.assert_entity_index_in_sync();
        assert_eq!(
            engine.world.get::<Transform>(&uuid(4)).unwrap().translation[0],
            14.0
        );
        assert_eq!(engine.world.world_matrix(&uuid(4)).unwrap().w_axis.x, 17.0);

        // Despawn multi-entity subtree (0 -> 1 -> 2).
        let removed_tree = engine.world.despawn(&uuid(0)).unwrap();
        assert_eq!(removed_tree, vec![uuid(0), uuid(1), uuid(2)]);
        engine.world.assert_entity_index_in_sync();
        assert!(!engine.world.contains(&uuid(0)));
        assert!(!engine.world.contains(&uuid(1)));
        assert!(!engine.world.contains(&uuid(2)));

        // Atomic EntityBatch: simultaneous spawn + replace + despawn.
        engine
            .world
            .apply_entity_batch(EntityBatch {
                spawn: BTreeMap::from([(uuid(10), box_entity(10.0, None))]),
                replace: BTreeMap::from([(uuid(3), box_entity(30.0, None))]),
                despawn: BTreeSet::from([uuid(4)]),
            })
            .unwrap();
        engine.world.assert_entity_index_in_sync();
        assert!(!engine.world.contains(&uuid(4)));
        assert_eq!(
            engine.world.get::<Transform>(&uuid(3)).unwrap().translation[0],
            30.0
        );
        assert_eq!(
            engine
                .world
                .get::<Transform>(&uuid(10))
                .unwrap()
                .translation[0],
            10.0
        );

        // Step, checkpoint, restore into a fresh engine, and assert exact sync + hash parity.
        engine.step(InputState::default()).unwrap();
        engine.world.assert_entity_index_in_sync();
        let cp = engine.checkpoint().unwrap();
        let expected_hash = engine.state_hash().unwrap();
        let expected_pres = serde_json::to_vec(&engine.presentation()).unwrap();

        let mut restored = EngineBuilder::new().build(scene, 49).unwrap();
        restored.restore(cp).unwrap();
        restored.world.assert_entity_index_in_sync();
        assert_eq!(restored.state_hash().unwrap(), expected_hash);
        assert_eq!(
            serde_json::to_vec(&restored.presentation()).unwrap(),
            expected_pres
        );
    }

    #[test]
    fn wave49_base_mirrors_published_and_inplace_dirty_row_reuse_parity() {
        // 600 entities (> PARALLEL_PRESENTATION_THRESHOLD = 512 and
        // PARALLEL_COMPONENT_VALIDATION_THRESHOLD = 512) mixing sprites and shapes.
        let count = 600u32;
        let tex = "b".repeat(64);
        let mut entities = BTreeMap::new();
        for i in 0..count {
            let mut components = BTreeMap::from([(
                "engine.transform3d@1".to_owned(),
                json!(Transform {
                    translation: [i as f32 * 0.25, 0.0, 0.0],
                    ..Default::default()
                }),
            )]);
            if i.is_multiple_of(2) {
                components.insert(
                    "engine.sprite@1".to_owned(),
                    json!(Sprite {
                        texture: tex.clone(),
                        size: [1.0, 1.0],
                        ..Sprite::default()
                    }),
                );
            } else {
                components.insert(
                    "engine.shape@1".to_owned(),
                    json!(Shape {
                        kind: "box".into(),
                        color: [0.2, 0.4, 0.6],
                    }),
                );
            }
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("Horde_{i}"),
                    parent: None,
                    components,
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "93000000-0000-4000-8000-eeeeeeeeeeee".into(),
            label: "Wave49HordeParity".into(),
            entities,
        };

        let make_builder = || {
            let mut b = EngineBuilder::new();
            b.add_system(SystemDescriptor::new("horde_tick"), |world, tick| {
                // Move every entity every tick via O(1) get_mut.
                for i in 0..600u32 {
                    let id = uuid(i);
                    if let Some(t) = world.get_mut::<Transform>(&id) {
                        t.translation[1] = (tick.tick as f32) * 0.0625 + (i as f32) * 0.001;
                    }
                }
                // On ticks 4, 8, 12 dirty a non-transform component (`Shape.color`) on 5 rows
                // to exercise `full_patches` + `reuse_pool` + `update_presentation_row_in_place`.
                if tick.tick.is_multiple_of(4) {
                    for i in [1u32, 3, 5, 7, 9] {
                        let id = uuid(i);
                        if let Some(s) = world.get_mut::<Shape>(&id) {
                            s.color[0] = ((tick.tick as f32) * 0.05).min(1.0);
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
            b
        };

        let mut dirty_full = make_builder().build(scene.clone(), 49).unwrap();
        let mut dirty_periodic = make_builder().build(scene.clone(), 49).unwrap();
        let mut per_tick = make_builder().build(scene.clone(), 49).unwrap();
        dirty_full.set_presentation_mode(PresentationMode::DirtyRows);
        dirty_periodic.set_presentation_mode(PresentationMode::DirtyRows);
        dirty_periodic
            .set_validation_policy(ValidationPolicy::Periodic { every: 5 })
            .unwrap();
        per_tick.set_presentation_mode(PresentationMode::PerTick);

        assert!(dirty_full.presentation.base_mirrors_published());
        assert!(dirty_periodic.presentation.base_mirrors_published());

        let mut warmed_metrics = None;
        for step in 1u32..=12 {
            dirty_full.step(InputState::default()).unwrap();
            dirty_periodic.step(InputState::default()).unwrap();
            per_tick.step(InputState::default()).unwrap();

            assert!(dirty_full.presentation.base_mirrors_published());
            assert!(dirty_periodic.presentation.base_mirrors_published());

            let h_full = dirty_full.state_hash().unwrap();
            assert_eq!(h_full, dirty_periodic.state_hash().unwrap(), "step {step}");
            assert_eq!(h_full, per_tick.state_hash().unwrap(), "step {step}");

            let p_full = serde_json::to_vec(&dirty_full.presentation()).unwrap();
            assert_eq!(
                p_full,
                serde_json::to_vec(&dirty_periodic.presentation()).unwrap(),
                "periodic presentation mismatch at step {step}"
            );
            assert_eq!(
                p_full,
                serde_json::to_vec(&per_tick.presentation()).unwrap(),
                "per_tick presentation mismatch at step {step}"
            );

            if step == 2 {
                warmed_metrics = Some(dirty_full.presentation.scratch_metrics());
            } else if step > 2 && !step.is_multiple_of(4) {
                assert_eq!(
                    Some(dirty_full.presentation.scratch_metrics()),
                    warmed_metrics,
                    "presentation scratch reallocated at step {step}"
                );
            }
        }
        // Full-row rebuilds recycled slots into `reuse_pool` and stayed strictly bounded.
        assert!(dirty_full.presentation.reuse_pool_len() > 0);
        assert!(dirty_full.presentation.reuse_pool_len() <= 600);

        // Checkpoint parity across DirtyRows/Full, DirtyRows/Periodic, and PerTick.
        assert_eq!(
            dirty_full.checkpoint().unwrap().checksum,
            dirty_periodic.checkpoint().unwrap().checksum
        );
        assert_eq!(
            dirty_full.checkpoint().unwrap().checksum,
            per_tick.checkpoint().unwrap().checksum
        );

        // Verify lazy materialization of `rows.base` when a gated modifier later activates.
        let mut gated_builder = make_builder();
        gated_builder
            .add_scoped_presentation_modifier_when_present(
                "w49_gated_tint",
                PresentationModifierScope::RowLocal,
                "engine.presentation@1",
                |world, rows| {
                    for row in rows {
                        if world.get::<Presentation>(&row.id).is_some() {
                            row.color[2] = 0.95;
                        }
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut gated_dirty = gated_builder.clone().build(scene.clone(), 49).unwrap();
        let mut gated_ref = gated_builder.build(scene, 49).unwrap();
        gated_dirty.set_presentation_mode(PresentationMode::DirtyRows);
        gated_ref.set_presentation_mode(PresentationMode::PerTick);

        // Initially no entity has `engine.presentation@1` -> base mirrors published.
        assert!(gated_dirty.presentation.base_mirrors_published());
        gated_dirty.step(InputState::default()).unwrap();
        gated_ref.step(InputState::default()).unwrap();
        assert!(gated_dirty.presentation.base_mirrors_published());
        assert_eq!(
            serde_json::to_vec(&gated_dirty.presentation()).unwrap(),
            serde_json::to_vec(&gated_ref.presentation()).unwrap()
        );

        // Insert `Presentation` on entity 1: gate activates, lazily materializing `rows.base`.
        let pres = Presentation {
            active: true,
            role: "hero".into(),
        };
        gated_dirty.world.insert(&uuid(1), pres.clone()).unwrap();
        gated_ref.world.insert(&uuid(1), pres).unwrap();
        gated_dirty.step(InputState::default()).unwrap();
        gated_ref.step(InputState::default()).unwrap();
        assert!(!gated_dirty.presentation.base_mirrors_published());
        assert_eq!(
            serde_json::to_vec(&gated_dirty.presentation()).unwrap(),
            serde_json::to_vec(&gated_ref.presentation()).unwrap()
        );
    }
}

#[cfg(test)]
mod pr60_dirty_validation_and_material_tests {
    use super::*;
    use crate::typed_queries::{TypedQuery, Write};

    fn uuid(n: u32) -> String {
        format!("a6000000-0000-4000-8000-{n:012}")
    }

    fn legacy_validate(world: &EngineWorld) -> Result<(), String> {
        let errors = world.scene()?.validate_with_registry(&world.registry.model);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(serde_json::to_string(&errors).unwrap())
        }
    }

    #[test]
    fn material_and_mesh_use_direct_live_validation_and_match_legacy_and_hash_exactly() {
        let mesh_id = "a".repeat(64);
        let tex_id = "b".repeat(64);
        let scene = Scene {
            schema_version: 1,
            id: "a6000000-0000-4000-8000-000000000000".into(),
            label: "Material Mesh Live".into(),
            entities: BTreeMap::from([(
                uuid(1),
                EntityDef {
                    label: "MeshMat".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        ("engine.mesh@1".into(), json!({"asset": mesh_id})),
                        (
                            "engine.material@1".into(),
                            json!({
                                "color": [0.25, 0.5, 0.75],
                                "roughness": 0.4,
                                "metallic": 0.2,
                                "emissive": [0.1, 0.2, 0.3],
                                "color_texture": tex_id,
                                "clearcoat": 0.5,
                                "sheen": 0.25,
                                "rim": 1.5,
                                "uv_scroll": [0.5, -0.25]
                            }),
                        ),
                    ]),
                },
            )]),
        };
        let mut engine = EngineBuilder::new().build(scene, 60).unwrap();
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
            "Transform + Mesh + Material must use zero-Scene direct-live validation"
        );
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.snapshot().unwrap().state_hash
        );

        // Verify direct material streaming writer parity across toon, outline, and texture_transforms.
        {
            let m = engine.world.get_mut::<Material>(&uuid(1)).unwrap();
            m.shading = engine_model::MaterialShading::Toon;
            m.toon = Some(engine_model::ToonShading {
                thresholds: vec![0.0, 0.5],
                bands: Some(vec![[0.2, 0.2, 0.2], [0.8, 0.8, 0.8]]),
                palette: None,
                row: 0,
                row_offset: 0,
                light_scale: 1.0,
                ambient_scale: 1.0,
                texture_mode: engine_model::ToonTextureMode::None,
                parts: BTreeMap::new(),
                glint: None,
                dither: 0.0,
            });
            m.outline = Some(engine_model::MaterialOutline {
                color: [0.1, 0.2, 0.3],
                width: 2,
                strength: Some(0.5),
                crease: 0.25,
            });
            m.texture_transforms.color.offset = [0.25, -0.5];
        }
        engine.world.validate().unwrap();
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.snapshot().unwrap().state_hash
        );

        // Verify exact diagnostic parity for invalid Material variants.
        let baseline = engine.world.get::<Material>(&uuid(1)).unwrap().clone();
        let invalid_cases: &[fn(&mut Material)] = &[
            |m| m.color = [-0.1, 0.5, 1.5],
            |m| m.emissive = [0.0, 101.0, 0.0],
            |m| m.roughness = 1.5,
            |m| m.metallic = -0.1,
            |m| m.opacity = 1.2,
            |m| m.alpha_cutoff = -0.01,
            |m| m.normal_scale = 17.0,
            |m| m.occlusion_strength = 2.0,
            |m| m.clearcoat = 1.5,
            |m| m.clearcoat_roughness = -0.5,
            |m| m.sheen = 1.1,
            |m| m.sheen_roughness = -0.1,
            |m| m.rim = 5.0,
            |m| m.uv_scroll = [101.0, 0.0],
            |m| m.color_texture = Some("not-a-sha".into()),
            |m| m.normal_texture = Some("BAD".into()),
            |m| {
                m.shading = engine_model::MaterialShading::Toon;
                m.toon = None;
            },
            |m| {
                m.toon = Some(engine_model::ToonShading {
                    thresholds: vec![0.1, 0.5],
                    bands: Some(vec![[0.2, 0.2, 0.2], [0.8, 0.8, 0.8]]),
                    palette: None,
                    row: 0,
                    row_offset: 0,
                    light_scale: 1.0,
                    ambient_scale: 1.0,
                    texture_mode: engine_model::ToonTextureMode::None,
                    parts: BTreeMap::new(),
                    glint: None,
                    dither: 0.0,
                });
            },
            |m| {
                m.outline = Some(engine_model::MaterialOutline {
                    color: [0.0; 3],
                    width: 0,
                    strength: None,
                    crease: 0.0,
                });
            },
            |m| {
                m.texture_transforms.color.offset = [20_000.0, 0.0];
            },
            |m| m.color[0] = f32::NAN,
            |m| m.roughness = f32::INFINITY,
            |m| m.emissive[0] = f32::MAX,
        ];
        for (idx, mutate) in invalid_cases.iter().enumerate() {
            *engine.world.get_mut::<Material>(&uuid(1)).unwrap() = baseline.clone();
            mutate(engine.world.get_mut::<Material>(&uuid(1)).unwrap());
            let live_res = engine.world.validate();
            let legacy_res = legacy_validate(&engine.world);
            assert!(live_res.is_err(), "case {idx} must fail validation");
            assert_eq!(live_res, legacy_res, "case {idx} diagnostic mismatch");
        }
        *engine.world.get_mut::<Material>(&uuid(1)).unwrap() = baseline;
        engine.world.validate().unwrap();

        // Verify exact diagnostic parity for invalid Mesh variants.
        engine.world.get_mut::<Mesh>(&uuid(1)).unwrap().asset = "bad-mesh".into();
        assert_eq!(engine.world.validate(), legacy_validate(&engine.world));
        engine.world.get_mut::<Mesh>(&uuid(1)).unwrap().asset = mesh_id;
        engine.world.get_mut::<Mesh>(&uuid(1)).unwrap().node_index = Some(2048);
        assert_eq!(engine.world.validate(), legacy_validate(&engine.world));
    }

    #[test]
    fn dirty_validation_catches_invalid_mutations_immediately_under_full_policy() {
        let mesh_id = "c".repeat(64);
        let mut entities = BTreeMap::new();
        for i in 0..32u32 {
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("E_{i}"),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        ("engine.mesh@1".into(), json!({"asset": mesh_id})),
                        (
                            "engine.material@1".into(),
                            json!({
                                "color": [0.5, 0.5, 0.5],
                                "roughness": 0.5,
                                "metallic": 0.0
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "a6000000-0000-4000-8000-ffffffffffff".into(),
            label: "DirtyValidationImmediate".into(),
            entities,
        };

        // 1. Invalid Material mutated on tick 5 is caught immediately on tick 5.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("bad_mat_t5"), |world, ctx| {
            if let Some(t) = world.get_mut::<Transform>(&uuid(0)) {
                t.translation[0] = ctx.tick as f32 * 0.25;
            }
            if ctx.tick == 5 {
                world.get_mut::<Material>(&uuid(17)).unwrap().roughness = 2.5;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 1).unwrap();
        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 2. NaN Transform written via TypedQuery<Write<Transform>> on tick 4 is caught immediately.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("bad_tf_query_t4"), |world, ctx| {
            if ctx.tick == 4 {
                let mut q = TypedQuery::<Write<Transform>>::new();
                q.for_each(world, |id, t| {
                    if id == uuid(23) {
                        t.translation[2] = f32::NAN;
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 2).unwrap();
        for _ in 0..4 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 3. Removing required Transform component is caught immediately on tick 3.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("remove_req_t3"), |world, ctx| {
            if ctx.tick == 3 {
                world.remove_component::<Transform>(&uuid(10))?;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 3).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 4. Parent cycle is rejected immediately and leaves world valid.
        let mut engine = EngineBuilder::new().build(scene.clone(), 4).unwrap();
        engine.step(InputState::default()).unwrap();
        engine.world.set_parent(&uuid(1), Some(&uuid(0))).unwrap();
        assert!(engine.world.set_parent(&uuid(0), Some(&uuid(1))).is_err());
        engine.step(InputState::default()).unwrap();

        // 5. Custom scene validator runs on every tick and catches violations immediately.
        let mut b = EngineBuilder::new();
        b.model_registry_mut()
            .register_scene_validator("test.max_x_pos@1", |s| {
                let mut diags = Vec::new();
                for (id, e) in &s.entities {
                    if let Some(x) = e.components["engine.transform3d@1"]["translation"][0].as_f64()
                        && x > 10.0
                    {
                        diags.push(engine_model::Diagnostic::new(
                            "custom_x_bound",
                            format!("/entities/{id}/components/engine.transform3d@1/translation"),
                            "X exceeds 10",
                        ));
                    }
                }
                diags
            })
            .unwrap();
        b.add_system(SystemDescriptor::new("cross_x_t3"), |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Transform>(&uuid(5)).unwrap().translation[0] = 15.0;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 5).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("custom_x_bound"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(&engine.world));
    }

    #[test]
    fn cached_scene_shell_catches_invalid_mixed_asset_material_and_sprite_immediately() {
        // World containing both Mesh+Material AND Sprite triggers `engine.presentation2d@1`,
        // exercising Mode 2 (`CachedSceneShell`) with mixed-asset entities.
        let mesh_id = "d".repeat(64);
        let tex_id = "e".repeat(64);
        let scene = Scene {
            schema_version: 1,
            id: "a6000000-0000-4000-8000-eeeeeeeeeeee".into(),
            label: "CachedSceneShellParity".into(),
            entities: BTreeMap::from([
                (
                    uuid(1),
                    EntityDef {
                        label: "MeshOwner".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            ("engine.mesh@1".into(), json!({"asset": mesh_id})),
                            (
                                "engine.material@1".into(),
                                json!({"color": [0.5, 0.5, 0.5], "roughness": 0.5, "metallic": 0.1}),
                            ),
                        ]),
                    },
                ),
                (
                    uuid(2),
                    EntityDef {
                        label: "SpriteOwner".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                "engine.sprite@1".into(),
                                json!({"texture": tex_id, "size": [1.0, 1.0]}),
                            ),
                        ]),
                    },
                ),
            ]),
        };

        // 1. Mutating Material on tick 3 (encoded mixed-asset slot in CachedSceneShell) faults immediately.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("bad_mat"), |world, ctx| {
            world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = ctx.tick as f32 * 0.1;
            if ctx.tick == 3 {
                world.get_mut::<Material>(&uuid(1)).unwrap().metallic = 3.0;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 10).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 2. Mutating Sprite to NaN on tick 3 (ineligible live slot in CachedSceneShell) faults identically.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("bad_sprite"), |world, ctx| {
            world.get_mut::<Transform>(&uuid(2)).unwrap().translation[1] = ctx.tick as f32 * 0.1;
            if ctx.tick == 3 {
                world.get_mut::<Sprite>(&uuid(2)).unwrap().size[0] = f32::NAN;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 11).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 3. Spawning or inserting a conflicting Sprite + Mesh entity is rejected with `conflicting_presentation`.
        let mut engine = EngineBuilder::new().build(scene.clone(), 12).unwrap();
        let bad_spawn = EntityDef {
            label: "Conflict".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                ("engine.mesh@1".into(), json!({"asset": mesh_id})),
                (
                    "engine.sprite@1".into(),
                    json!({"texture": tex_id, "size": [1.0, 1.0]}),
                ),
            ]),
        };
        let err = engine.world.spawn(&uuid(99), bad_spawn).unwrap_err();
        assert!(
            err.contains("conflicting_presentation"),
            "unexpected spawn conflict error: {err}"
        );
        engine
            .world
            .insert(
                &uuid(1),
                Sprite {
                    texture: tex_id,
                    size: [1.0, 1.0],
                    ..Sprite::default()
                },
            )
            .unwrap();
        let err = engine.world.validate().unwrap_err();
        assert!(
            err.contains("conflicting_presentation"),
            "unexpected validate conflict error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 4. Explicit Mode 2 (`CachedSceneShell`) coverage via a context scene validator
        //    with declared empty reads (mirrors physics scene validators): verify mixed-asset
        //    dirty Material mutation AND live Transform limit violation are caught identically.
        let shell_validator = |ctx: &engine_model::ValidationContext<'_>| {
            let mut diags = Vec::new();
            for id in ctx.scene().entities.keys() {
                let x = ctx
                    .runtime_component::<Transform>(id, "engine.transform3d@1")
                    .map(|t| t.translation[0])
                    .or_else(|| {
                        ctx.decode::<Transform>(id, "engine.transform3d@1")
                            .ok()
                            .flatten()
                            .map(|t| t.translation[0])
                    });
                if let Some(x) = x
                    && x > 50.0
                {
                    diags.push(engine_model::Diagnostic::new(
                        "shell_x_limit",
                        format!("/entities/{id}/components/engine.transform3d@1/translation"),
                        "X exceeds 50",
                    ));
                }
            }
            diags
        };
        let mut b = EngineBuilder::new();
        b.model_registry_mut()
            .register_context_scene_validator("test.live_shell_guard@1", shell_validator)
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads("test.live_shell_guard@1", &[], &[], None)
            .unwrap();
        b.add_system(SystemDescriptor::new("shell_mat_fault"), |world, ctx| {
            world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = ctx.tick as f32 * 0.1;
            if ctx.tick == 3 {
                world.get_mut::<Material>(&uuid(1)).unwrap().roughness = -1.0;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 13).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        let mut b = EngineBuilder::new();
        b.model_registry_mut()
            .register_context_scene_validator("test.live_shell_guard@1", shell_validator)
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads("test.live_shell_guard@1", &[], &[], None)
            .unwrap();
        b.add_system(SystemDescriptor::new("shell_x_fault"), |world, ctx| {
            if ctx.tick == 2 {
                world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = 99.0;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene, 14).unwrap();
        for _ in 0..2 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("shell_x_limit"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(&engine.world));
    }
}

#[cfg(test)]
mod watched_scene_validator_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WatchTagA {
        limit: f32,
    }

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WatchTagB {
        code: u32,
    }

    fn uuid(n: u32) -> String {
        format!("c1000000-0000-4000-8000-{n:012}")
    }

    fn legacy_validate(world: &EngineWorld) -> Result<(), String> {
        let scene = world.scene()?;
        let diags = scene.validate_with_registry(&world.registry.model);
        if diags.is_empty() {
            Ok(())
        } else {
            Err(serde_json::to_string(&diags).unwrap())
        }
    }

    fn two_tag_scene(parented: bool) -> Scene {
        Scene {
            schema_version: 1,
            id: "c1000000-0000-4000-8000-ffffffffffff".into(),
            label: "WatchedValidatorsTest".into(),
            entities: BTreeMap::from([
                (
                    uuid(1),
                    EntityDef {
                        label: "RootAnchor".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            ("test.watch_a@1".into(), json!(WatchTagA { limit: 10.0 })),
                        ]),
                    },
                ),
                (
                    uuid(2),
                    EntityDef {
                        label: "LeafEntity".into(),
                        parent: parented.then(|| uuid(1)),
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            ("test.watch_b@1".into(), json!(WatchTagB { code: 1 })),
                        ]),
                    },
                ),
            ]),
        }
    }

    #[test]
    fn watched_scene_validators_skip_clean_ticks_run_dirty_subset_and_catch_errors_identically() {
        let calls_a = Arc::new(AtomicUsize::new(0));
        let calls_b = Arc::new(AtomicUsize::new(0));
        let ca = Arc::clone(&calls_a);
        let cb = Arc::clone(&calls_b);

        let mut b = EngineBuilder::new();
        b.register_component::<WatchTagA>(
            "test.watch_a@1",
            json!({"fields": {"limit": {"type": "number"}}}),
            |_| Ok(()),
        )
        .unwrap();
        b.enable_runtime_component_validation::<WatchTagA>("test.watch_a@1", |v| {
            v.limit.is_finite() && f64::from(v.limit).abs() <= 9_007_199_254_740_991.0
        })
        .unwrap();
        b.register_component::<WatchTagB>(
            "test.watch_b@1",
            json!({"fields": {"code": {"type": "integer"}}}),
            |_| Ok(()),
        )
        .unwrap();
        b.enable_runtime_component_validation::<WatchTagB>("test.watch_b@1", |_| true)
            .unwrap();
        b.model_registry_mut()
            .register_watched_context_scene_validator(
                "test.validator_a@1",
                engine_model::SceneValidatorWatch::new(&["test.watch_a@1"]),
                move |ctx| {
                    ca.fetch_add(1, Ordering::Relaxed);
                    let mut diags = Vec::new();
                    for (id, e) in &ctx.scene().entities {
                        if !e.components.contains_key("test.watch_a@1") {
                            continue;
                        }
                        let limit = ctx
                            .runtime_component::<WatchTagA>(id, "test.watch_a@1")
                            .map(|v| v.limit)
                            .or_else(|| {
                                ctx.decode::<WatchTagA>(id, "test.watch_a@1")
                                    .ok()
                                    .flatten()
                                    .map(|v| v.limit)
                            });
                        if let Some(limit) = limit
                            && limit > 50.0
                        {
                            diags.push(engine_model::Diagnostic::new(
                                "watch_a_limit",
                                format!("/entities/{id}/components/test.watch_a@1"),
                                "limit exceeds 50",
                            ));
                        }
                    }
                    diags
                },
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "test.validator_a@1",
                &[],
                &[],
                Some(&["test.watch_a@1"]),
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_borrow::<WatchTagA>(
                "test.validator_a@1",
                "test.watch_a@1",
            )
            .unwrap();
        b.model_registry_mut()
            .register_watched_context_scene_validator(
                "test.validator_b@1",
                engine_model::SceneValidatorWatch::new(&["test.watch_b@1"]),
                move |ctx| {
                    cb.fetch_add(1, Ordering::Relaxed);
                    let mut diags = Vec::new();
                    for (id, e) in &ctx.scene().entities {
                        if !e.components.contains_key("test.watch_b@1") {
                            continue;
                        }
                        let code = ctx
                            .runtime_component::<WatchTagB>(id, "test.watch_b@1")
                            .map(|v| v.code)
                            .or_else(|| {
                                ctx.decode::<WatchTagB>(id, "test.watch_b@1")
                                    .ok()
                                    .flatten()
                                    .map(|v| v.code)
                            });
                        if let Some(code) = code
                            && code == 999
                        {
                            diags.push(engine_model::Diagnostic::new(
                                "watch_b_forbidden",
                                format!("/entities/{id}/components/test.watch_b@1"),
                                "forbidden code 999",
                            ));
                        }
                    }
                    diags
                },
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "test.validator_b@1",
                &[],
                &[],
                Some(&["test.watch_b@1"]),
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_borrow::<WatchTagB>(
                "test.validator_b@1",
                "test.watch_b@1",
            )
            .unwrap();
        b.add_system(SystemDescriptor::new("watched_driver"), |world, ctx| {
            // Every tick moves Transform (unwatched by both validators).
            world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = ctx.tick as f32 * 0.25;
            if ctx.tick == 3 {
                // Tick 3: mutate ONLY WatchTagA to a valid value -> only validator_a should run!
                world.get_mut::<WatchTagA>(&uuid(1)).unwrap().limit = 20.0;
            }
            if ctx.tick == 5 {
                // Tick 5: mutate WatchTagB to an invalid value -> caught immediately on tick 5!
                world.get_mut::<WatchTagB>(&uuid(2)).unwrap().code = 999;
            }
            Ok(())
        })
        .unwrap();

        let mut engine = b.build(two_tag_scene(false), 77).unwrap();
        // Step 1 (ctx.tick == 0): full pass warms cache (runs both A and B).
        engine.step(InputState::default()).unwrap();
        let a_after_t0 = calls_a.load(Ordering::Relaxed);
        let b_after_t0 = calls_b.load(Ordering::Relaxed);

        // Steps 2 & 3 (ctx.tick == 1, 2): only Transform mutates -> NEITHER validator runs!
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(calls_a.load(Ordering::Relaxed), a_after_t0);
        assert_eq!(calls_b.load(Ordering::Relaxed), b_after_t0);

        // Step 4 (ctx.tick == 3): WatchTagA mutates validly -> ONLY validator A runs!
        engine.step(InputState::default()).unwrap();
        assert_eq!(calls_a.load(Ordering::Relaxed), a_after_t0 + 1);
        assert_eq!(calls_b.load(Ordering::Relaxed), b_after_t0);

        // Step 5 (ctx.tick == 4): only Transform mutates -> NEITHER runs; fast_restore tested.
        let fast = engine.fast_snapshot().unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(calls_a.load(Ordering::Relaxed), a_after_t0 + 1);
        assert_eq!(calls_b.load(Ordering::Relaxed), b_after_t0);

        // Step 6 (ctx.tick == 5): WatchTagB mutates to 999 -> caught immediately!
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("watch_b_forbidden"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // fast_restore + validate_full must re-run all watched scene validators.
        engine.fast_restore(&fast).unwrap();
        let a_before_full = calls_a.load(Ordering::Relaxed);
        let b_before_full = calls_b.load(Ordering::Relaxed);
        engine.validate_full().unwrap();
        assert!(calls_a.load(Ordering::Relaxed) > a_before_full);
        assert!(calls_b.load(Ordering::Relaxed) > b_before_full);
    }

    #[test]
    fn ancestor_transform_watch_triggers_only_when_parent_transform_mutates() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);

        let mut b = EngineBuilder::new();
        b.register_component::<WatchTagA>(
            "test.watch_a@1",
            json!({"fields": {"limit": {"type": "number"}}}),
            |_| Ok(()),
        )
        .unwrap();
        b.enable_runtime_component_validation::<WatchTagA>("test.watch_a@1", |_| true)
            .unwrap();
        b.register_component::<WatchTagB>(
            "test.watch_b@1",
            json!({"fields": {"code": {"type": "integer"}}}),
            |_| Ok(()),
        )
        .unwrap();
        b.enable_runtime_component_validation::<WatchTagB>("test.watch_b@1", |_| true)
            .unwrap();
        b.model_registry_mut()
            .register_watched_context_scene_validator(
                "test.ancestor_guard@1",
                engine_model::SceneValidatorWatch::new(&[])
                    .with_ancestor_transforms(true)
                    .with_hierarchy(true),
                move |ctx| {
                    calls_ref.fetch_add(1, Ordering::Relaxed);
                    let mut diags = Vec::new();
                    for (id, e) in &ctx.scene().entities {
                        if let Some(parent_id) = e.parent.as_deref()
                            && let Some(t) = ctx
                                .runtime_component::<Transform>(parent_id, engine_model::TRANSFORM)
                                .cloned()
                                .or_else(|| {
                                    ctx.decode::<Transform>(parent_id, engine_model::TRANSFORM)
                                        .ok()
                                        .flatten()
                                        .map(|rc| (*rc).clone())
                                })
                            && (t.scale[0] - t.scale[1]).abs() > 1e-4
                        {
                            diags.push(engine_model::Diagnostic::new(
                                "non_uniform_ancestor",
                                format!("/entities/{id}/parent"),
                                "Ancestor scale must be uniform",
                            ));
                        }
                    }
                    diags
                },
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "test.ancestor_guard@1",
                &[],
                &[],
                Some(&["test.watch_b@1"]),
            )
            .unwrap();
        b.add_system(
            SystemDescriptor::new("move_leaf_then_parent"),
            |world, ctx| {
                if ctx.tick <= 2 {
                    // Moving child leaf only must NOT trigger ancestor_transform validator.
                    world.get_mut::<Transform>(&uuid(2)).unwrap().translation[0] = ctx.tick as f32;
                } else if ctx.tick == 3 {
                    // Mutating parent anchor to non-uniform scale MUST trigger immediately!
                    world.get_mut::<Transform>(&uuid(1)).unwrap().scale = [1.0, 2.0, 1.0];
                }
                Ok(())
            },
        )
        .unwrap();

        let mut engine = b.build(two_tag_scene(true), 88).unwrap();
        // Step 1 (ctx.tick == 0): warms cache.
        engine.step(InputState::default()).unwrap();
        let after_t0 = calls.load(Ordering::Relaxed);

        // Steps 2 & 3 (ctx.tick == 1, 2): child moves, ancestor does not -> validator skipped!
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), after_t0);

        // Step 4 (ctx.tick == 3): parent anchor gets non-uniform scale -> caught immediately!
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("non_uniform_ancestor"),
            "unexpected error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(&engine.world));
    }

    #[derive(Component, Clone, Debug, Serialize, Deserialize)]
    struct MixedNonLiveTag {
        label: String,
        value: f32,
    }

    fn validate_mixed_non_live(v: &MixedNonLiveTag) -> Result<(), String> {
        if !v.value.is_finite() || v.value < 0.0 || v.label.len() > 32 {
            Err("Invalid mixed non-live component".into())
        } else {
            Ok(())
        }
    }

    #[test]
    fn mixed_world_direct_live_caches_and_catches_invalid_edits_identically() {
        let watched_calls = Arc::new(AtomicUsize::new(0));
        let watched_calls_ref = Arc::clone(&watched_calls);

        let mut b = EngineBuilder::new();
        // Deliberately DO NOT call enable_runtime_component_validation on MixedNonLiveTag!
        b.register_component::<MixedNonLiveTag>(
            "test.mixed_non_live@1",
            json!({"fields": {"label": {"type": "string"}, "value": {"type": "number"}}}),
            validate_mixed_non_live,
        )
        .unwrap();
        b.model_registry_mut()
            .register_watched_context_scene_validator(
                "test.mixed_watched@1",
                engine_model::SceneValidatorWatch::new(&["test.mixed_non_live@1"]),
                move |ctx| {
                    watched_calls_ref.fetch_add(1, Ordering::Relaxed);
                    let mut diags = Vec::new();
                    for (id, e) in &ctx.scene().entities {
                        if let Some(v) = e.components.get("test.mixed_non_live@1")
                            && v.get("value")
                                .and_then(Value::as_f64)
                                .is_some_and(|n| n > 500.0)
                        {
                            diags.push(engine_model::Diagnostic::new(
                                "mixed_value_cap",
                                format!("/entities/{id}/components/test.mixed_non_live@1"),
                                "mixed value exceeds 500",
                            ));
                        }
                    }
                    diags
                },
            )
            .unwrap();
        b.add_system(SystemDescriptor::new("mixed_driver"), |world, ctx| {
            // Every tick mutates live Transform.
            world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = ctx.tick as f32;
            match ctx.tick {
                3 => {
                    // Valid non-live mutation -> triggers watched validator, succeeds!
                    world.get_mut::<MixedNonLiveTag>(&uuid(1)).unwrap().value = 42.0;
                }
                5 => {
                    // Invalid non-live semantic mutation -> caught identically!
                    world.get_mut::<MixedNonLiveTag>(&uuid(1)).unwrap().value = -5.0;
                }
                _ => {}
            }
            Ok(())
        })
        .unwrap();

        let scene = Scene {
            schema_version: 1,
            id: "c1000000-0000-4000-8000-ffffffffffff".into(),
            label: "MixedDirectLive".into(),
            entities: BTreeMap::from([(
                uuid(1),
                EntityDef {
                    label: "Mixed".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        (
                            "test.mixed_non_live@1".into(),
                            json!(MixedNonLiveTag {
                                label: "ok".into(),
                                value: 10.0,
                            }),
                        ),
                    ]),
                },
            )]),
        };

        let mut engine = b.build(scene.clone(), 91).unwrap();
        engine
            .set_validation_policy(ValidationPolicy::Full)
            .unwrap();
        // Tick 0 warms DirectLive mixed cache.
        engine.step(InputState::default()).unwrap();
        let after_t0 = watched_calls.load(Ordering::Relaxed);
        {
            let cache = engine.world.validation_cache.lock().unwrap();
            assert!(
                matches!(cache.mode, ValidationCacheMode::DirectLive(_)),
                "mixed world with watched validator must cache DirectLive instead of bailing out"
            );
        }

        // Ticks 1 & 2: only live Transform mutates -> watched validator skipped in O(dirty)!
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(watched_calls.load(Ordering::Relaxed), after_t0);

        // Tick 3: valid non-live edit -> watched validator runs once and passes.
        engine.step(InputState::default()).unwrap();
        assert_eq!(watched_calls.load(Ordering::Relaxed), after_t0 + 1);

        // Tick 4: only Transform mutates -> watched validator skipped again!
        let snap = engine.fast_snapshot().unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(watched_calls.load(Ordering::Relaxed), after_t0 + 1);

        // Tick 5: invalid non-live semantic edit -> caught with bit-identical diagnostics!
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // Restore and test watched scene validator error (> 500) + NaN wire error!
        engine.fast_restore(&snap).unwrap();
        engine
            .world
            .get_mut::<MixedNonLiveTag>(&uuid(1))
            .unwrap()
            .value = 999.0;
        let err_watched = engine.world.validate().unwrap_err();
        assert!(err_watched.contains("mixed_value_cap"));
        assert_eq!(Err(err_watched), legacy_validate(&engine.world));

        engine.fast_restore(&snap).unwrap();
        engine
            .world
            .get_mut::<MixedNonLiveTag>(&uuid(1))
            .unwrap()
            .value = f32::NAN;
        let err_nan = engine.world.validate().unwrap_err();
        assert_eq!(Err(err_nan), legacy_validate(&engine.world));

        // Also test mixed world WITHOUT any watched scene validators (pure mixed DirectLive).
        let mut b_plain = EngineBuilder::new();
        b_plain
            .register_component::<MixedNonLiveTag>(
                "test.mixed_non_live@1",
                json!({}),
                validate_mixed_non_live,
            )
            .unwrap();
        let mut eng_plain = b_plain.build(scene, 92).unwrap();
        eng_plain
            .set_validation_policy(ValidationPolicy::Full)
            .unwrap();
        eng_plain.step(InputState::default()).unwrap();
        assert!(matches!(
            eng_plain.world.validation_cache.lock().unwrap().mode,
            ValidationCacheMode::DirectLive(_)
        ));
        eng_plain.step(InputState::default()).unwrap();
        eng_plain
            .world
            .get_mut::<MixedNonLiveTag>(&uuid(1))
            .unwrap()
            .label = "x".repeat(40);
        let err_plain = eng_plain.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err_plain), legacy_validate(&eng_plain.world));
    }

    #[derive(Clone, Default, Serialize, Deserialize)]
    struct GatedTestRes {
        counter: u32,
    }

    #[test]
    fn epoch_gated_restore_validators_skip_clean_ticks_and_rerun_on_change_or_forced_check() {
        static GATED_CALLS: AtomicUsize = AtomicUsize::new(0);
        static UNGATED_CALLS: AtomicUsize = AtomicUsize::new(0);
        GATED_CALLS.store(0, Ordering::Relaxed);
        UNGATED_CALLS.store(0, Ordering::Relaxed);

        let mut b = EngineBuilder::new();
        b.register_resource("test.gated_res@1", GatedTestRes::default(), |_| Ok(()))
            .unwrap();
        b.add_resource_gated_restore_validator::<GatedTestRes>(|w| {
            GATED_CALLS.fetch_add(1, Ordering::Relaxed);
            if w.resource::<GatedTestRes>().unwrap().counter == 99 {
                Err("gated failure 99".into())
            } else {
                Ok(())
            }
        });
        b.add_restore_validator(|_| {
            UNGATED_CALLS.fetch_add(1, Ordering::Relaxed);
            Ok(())
        });
        b.add_system(SystemDescriptor::new("gated_driver"), |world, ctx| {
            if ctx.tick == 3 {
                world.resource_mut::<GatedTestRes>().unwrap().counter = 5;
            } else if ctx.tick == 5 {
                world.resource_mut::<GatedTestRes>().unwrap().counter = 99;
            }
            Ok(())
        })
        .unwrap();

        let scene = Scene {
            schema_version: 1,
            id: "c1000000-0000-4000-8000-ffffffffffff".into(),
            label: "EpochGatedRestore".into(),
            entities: BTreeMap::from([(
                uuid(1),
                EntityDef {
                    label: "A".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform::default()),
                    )]),
                },
            )]),
        };
        let mut engine = b.build(scene, 5).unwrap();
        engine
            .set_validation_policy(ValidationPolicy::Full)
            .unwrap();
        // Tick 0 establishes stamps.
        engine.step(InputState::default()).unwrap();
        let gated_t0 = GATED_CALLS.load(Ordering::Relaxed);
        let ungated_t0 = UNGATED_CALLS.load(Ordering::Relaxed);

        // Ticks 1 & 2: resource & topology unchanged -> gated skipped, ungated runs!
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(GATED_CALLS.load(Ordering::Relaxed), gated_t0);
        assert_eq!(UNGATED_CALLS.load(Ordering::Relaxed), ungated_t0 + 2);

        // Tick 3: watched resource mutates -> gated runs once!
        engine.step(InputState::default()).unwrap();
        assert_eq!(GATED_CALLS.load(Ordering::Relaxed), gated_t0 + 1);

        // Tick 4: clean again -> gated skipped; explicit validate_full ALWAYS runs it.
        engine.step(InputState::default()).unwrap();
        assert_eq!(GATED_CALLS.load(Ordering::Relaxed), gated_t0 + 1);
        engine.validate_full().unwrap();
        assert_eq!(GATED_CALLS.load(Ordering::Relaxed), gated_t0 + 2);

        // Tick 5: invalid watched resource -> caught immediately!
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(err, "gated failure 99");
    }

    #[derive(Component, Clone, Debug, Default, Serialize, Deserialize)]
    struct MockRigidBody3d {
        mass: f32,
    }

    #[derive(Component, Clone, Debug, Default, Serialize, Deserialize)]
    struct MockRigidBody2d {
        mass: f32,
    }

    #[derive(Component, Clone, Debug, Default, Serialize, Deserialize)]
    struct MockUnrelated {
        v: u32,
    }

    #[test]
    fn physics_epoch_flags_and_bounded_dirty_handle_log_track_writes_and_overflow() {
        let mut b = EngineBuilder::new();
        b.register_component::<MockRigidBody3d>("engine.rigid_body@1", json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<MockRigidBody2d>("engine.rigid_body2d@1", json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<MockUnrelated>("test.unrelated@1", json!({}), |_| Ok(()))
            .unwrap();

        let mut entities = BTreeMap::new();
        for i in 1..=600 {
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("E{i}"),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        (
                            "engine.rigid_body@1".into(),
                            json!(MockRigidBody3d { mass: 1.0 }),
                        ),
                        (
                            "engine.rigid_body2d@1".into(),
                            json!(MockRigidBody2d { mass: 1.0 }),
                        ),
                        ("test.unrelated@1".into(), json!(MockUnrelated { v: 0 })),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "c1000000-0000-4000-8000-ffffffffffff".into(),
            label: "PhysicsEpochs".into(),
            entities,
        };
        let mut engine = b.build(scene, 11).unwrap();
        engine.step(InputState::default()).unwrap();

        let e3_0 = engine.world.physics3d_mutation_epoch();
        let e2_0 = engine.world.physics2d_mutation_epoch();

        // Unrelated mutation does NOT bump physics3d or physics2d epochs.
        engine.world.get_mut::<MockUnrelated>(&uuid(1)).unwrap().v = 7;
        assert_eq!(engine.world.physics3d_mutation_epoch(), e3_0);
        assert_eq!(engine.world.physics2d_mutation_epoch(), e2_0);
        assert_eq!(
            engine.world.physics3d_dirty_handles_since(e3_0),
            Some(&[][..])
        );

        // Mutating RigidBody3d bumps ONLY physics3d epoch and logs exact handle.
        let h1 = engine.world.entity_handle(&uuid(1)).unwrap();
        let h2 = engine.world.entity_handle(&uuid(2)).unwrap();
        engine
            .world
            .get_mut_by_handle::<MockRigidBody3d>(h1)
            .unwrap()
            .mass = 2.0;
        let e3_1 = engine.world.physics3d_mutation_epoch();
        assert!(e3_1 > e3_0);
        assert_eq!(engine.world.physics2d_mutation_epoch(), e2_0);
        let log3 = engine.world.physics3d_dirty_handles_since(e3_0).unwrap();
        assert_eq!(log3.len(), 1);
        assert_eq!(log3[0].1, h1);

        // Mutating Transform bumps BOTH physics3d and physics2d and logs handle to both.
        engine
            .world
            .get_mut::<Transform>(&uuid(2))
            .unwrap()
            .translation[0] = 3.0;
        let log3 = engine.world.physics3d_dirty_handles_since(e3_0).unwrap();
        let log2 = engine.world.physics2d_dirty_handles_since(e2_0).unwrap();
        assert_eq!(log3.len(), 2);
        assert_eq!(log3[1].1, h2);
        assert_eq!(log2.len(), 1);
        assert_eq!(log2[0].1, h2);

        // Overflowing > 512 distinct handles sets overflow flag and returns None cleanly.
        let before_overflow = engine.world.physics3d_mutation_epoch();
        for i in 1..=520 {
            let h = engine.world.entity_handle(&uuid(i)).unwrap();
            engine
                .world
                .get_mut_by_handle::<MockRigidBody3d>(h)
                .unwrap()
                .mass += 1.0;
        }
        assert_eq!(
            engine.world.physics3d_dirty_handles_since(before_overflow),
            None
        );
        // After the overflow epoch, new writes still track cleanly!
        let after_overflow = engine.world.physics3d_mutation_epoch();
        engine
            .world
            .get_mut_by_handle::<MockRigidBody3d>(h1)
            .unwrap()
            .mass += 1.0;
        let recent = engine
            .world
            .physics3d_dirty_handles_since(after_overflow)
            .unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].1, h1);
    }
}
