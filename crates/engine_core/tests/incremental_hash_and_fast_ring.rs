use engine_core::{
    Body, Camera2d, Component, Engine, EngineBuilder, EngineWorld, EntityBatch, EntityHandle,
    FastSnapshotRing, InputState, Mesh, Presentation, PresentationMode, Shape, Sprite,
    SpriteBatch2d, SpriteBatches2d, SpriteInstance2d, Surface, SystemDescriptor, TickContext,
    Tilemap, Transform, ValidationPolicy,
    typed_queries::{OptionalWrite, Write},
};
use engine_model::{
    EntityDef, Scene, SpriteAlpha, SpriteBlend, SpriteDepth, SpriteOrientation, SurfaceDefinition,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const CUSTOM_BAG: &str = "test.custom_bag@1";
const FAILING_COMP: &str = "test.failing_comp@1";
const SCORE_RES: &str = "test.score@1";
const CONFIG_RES: &str = "test.config@1";

#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct CustomBag {
    note: String,
    weights: Vec<f32>,
    tags: BTreeMap<String, i32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ScoreRes {
    points: i32,
    streak: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ConfigRes {
    label: String,
    flags: BTreeMap<String, bool>,
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

fn uuid(n: u64) -> String {
    format!("20000000-0000-4000-8000-{n:012x}")
}

fn sha256_id(n: u64) -> String {
    format!("{n:064x}")
}

fn rich_entity_def(label: &str, parent: Option<String>, idx: usize) -> EntityDef {
    let mut components = BTreeMap::from([
        (
            engine_model::TRANSFORM.into(),
            json!({
                "translation": [idx as f32 * 0.5, (idx % 7) as f32, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            }),
        ),
        (
            "engine.presentation@1".into(),
            json!({"active": true, "role": format!("role_{}", idx % 5)}),
        ),
    ]);
    if idx.is_multiple_of(3) {
        components.insert(
            "engine.sprite@1".into(),
            serde_json::to_value(Sprite {
                texture: sha256_id((idx % 4 + 1) as u64),
                size: [1.0, 1.0],
                ..Default::default()
            })
            .unwrap(),
        );
    } else {
        components.insert(
            engine_model::SHAPE.into(),
            json!({"kind": "box", "color": [0.25, 0.5, 0.75]}),
        );
        components.insert(
            engine_model::BODY.into(),
            json!({"kind": "dynamic", "solid": true}),
        );
    }
    if idx.is_multiple_of(2) {
        components.insert(
            CUSTOM_BAG.into(),
            serde_json::to_value(CustomBag {
                note: format!("bag-{idx}"),
                weights: vec![0.5, idx as f32 * 0.25],
                tags: BTreeMap::from([("tier".into(), (idx % 4) as i32)]),
            })
            .unwrap(),
        );
    }
    EntityDef {
        label: label.to_owned(),
        parent,
        components,
    }
}

fn assert_hash_parity(engine: &Engine, context: &str) {
    let cached = engine.state_hash().unwrap();
    let uncached = engine.state_hash_uncached().unwrap();
    assert_eq!(
        cached, uncached,
        "cached vs uncached state_hash mismatch at {context}"
    );
    // Repeated call exercises whole-digest memoization and must stay bit-identical.
    let cached_again = engine.state_hash().unwrap();
    assert_eq!(
        cached_again, uncached,
        "memoized state_hash mismatch at {context}"
    );
    let fast = engine.fast_state_hash().unwrap();
    let fast_uncached = engine.fast_state_hash_uncached().unwrap();
    assert_eq!(
        fast, fast_uncached,
        "cached vs uncached fast_state_hash mismatch at {context}"
    );
    let fast_again = engine.fast_state_hash().unwrap();
    assert_eq!(
        fast_again, fast_uncached,
        "memoized fast_state_hash mismatch at {context}"
    );
    let fast_hex = engine.fast_state_hash_hex().unwrap();
    let expected_hex: String = fast.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        fast_hex, expected_hex,
        "fast_state_hash_hex mismatch at {context}"
    );
    let snap = engine.snapshot().unwrap();
    assert_eq!(
        cached, snap.state_hash,
        "cached vs snapshot.state_hash mismatch at {context}"
    );
}

#[test]
fn incremental_state_hash_matches_uncached_across_fuzz_mutations() {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<CustomBag>(
            CUSTOM_BAG,
            json!({"requires": [], "description": "Variable-size test component"}),
            |_| Ok(()),
        )
        .unwrap();
    builder
        .register_resource(SCORE_RES, ScoreRes::default(), |_| Ok(()))
        .unwrap();
    builder
        .register_resource(CONFIG_RES, ConfigRes::default(), |_| Ok(()))
        .unwrap();

    // Deterministic fuzz system exercising every mutation path across 140 ticks:
    // - 1% / 5% / 0% transform moves via handle & &str
    // - variable-length Sprite optional fields & CustomBag string/map/vec edits
    // - TypedQuery Write<Transform> & OptionalWrite<CustomBag> (Bevy change-tick scan fallback)
    // - spawn, spawn_batch, despawn (with slot recycling), set_parent, insert, remove_component,
    //   apply_entity_batch
    // - resource_mut and world.emit()
    builder
        .add_system(
            SystemDescriptor::new("fuzz_mutator"),
            |world: &mut EngineWorld, ctx: &TickContext| {
                let mut rng = SplitMix64(0x5eed_cafe_0000_0000 ^ ctx.tick.wrapping_mul(0x9e37));
                let handles: Vec<EntityHandle> = world.handles().to_vec();
                let count = handles.len();

                match ctx.tick % 14 {
                    0 => {
                        // Quiet tick: 0 entities mutated (only tick advances).
                    }
                    1..=3 => {
                        // Small percentage (1-4 entities) mutated via handle in place (fixed byte length).
                        let moves = (count / 25).max(1).min(count);
                        for _ in 0..moves {
                            let h = handles[rng.next_usize(count)];
                            if let Some(t) = world.get_mut_by_handle::<Transform>(h) {
                                t.translation[0] += 0.125;
                                t.translation[1] = if ctx.tick.is_multiple_of(2) { -0.0 } else { 0.0 };
                            }
                        }
                    }
                    4 => {
                        // Variable-length Sprite optional fields + CustomBag grow/shrink!
                        for &h in handles.iter().take(6) {
                            if let Some(s) = world.get_mut_by_handle::<Sprite>(h) {
                                s.alpha = if ctx.tick.is_multiple_of(8) {
                                    SpriteAlpha::Cutout
                                } else {
                                    SpriteAlpha::Blend
                                };
                                s.blend = if ctx.tick.is_multiple_of(4) {
                                    SpriteBlend::Additive
                                } else {
                                    SpriteBlend::Alpha
                                };
                                s.depth = SpriteDepth::Pivot;
                                s.orientation = SpriteOrientation::CameraPlane;
                                s.outline_ids = !s.outline_ids;
                                s.pixel_scale = !s.pixel_scale;
                                s.texture = sha256_id(ctx.tick.wrapping_add(u64::from(h.raw())) + 1);
                            }
                            if let Some(bag) = world.get_mut_by_handle::<CustomBag>(h) {
                                if ctx.tick % 28 == 4 {
                                    bag.note.push_str("_longer_note_payload");
                                    bag.weights.push(ctx.tick as f32);
                                    bag.tags.insert(format!("k{}", ctx.tick), ctx.tick as i32);
                                } else {
                                    bag.note = "s".into();
                                    bag.weights.truncate(1);
                                    bag.tags.clear();
                                }
                            }
                        }
                    }
                    5 => {
                        // TypedQuery Write<Transform> + OptionalWrite<CustomBag> (exercises ECS scan fallback).
                        world.for_each_cached_typed::<(Write<Transform>, OptionalWrite<CustomBag>), ()>(
                            |id, (t, bag)| {
                                if id.ends_with('1') || id.ends_with('3') {
                                    t.translation[2] -= 0.5;
                                    if let Some(b) = bag {
                                        b.note = format!("tq-{}", ctx.tick);
                                    }
                                }
                                Ok(())
                            },
                        )?;
                    }
                    6 => {
                        // Spawn + despawn + recycle slot!
                        let new_id = uuid(10_000 + ctx.tick);
                        world.spawn(&new_id, rich_entity_def("Spawned", None, ctx.tick as usize))?;
                        if count > 20 {
                            let victim_id = world.entity_id(handles[count / 2]).unwrap().to_owned();
                            let _ = world.despawn(&victim_id);
                        }
                    }
                    7 => {
                        // Reparent two unrelated root entities (no cycle).
                        if count >= 4 {
                            let a = world.entity_id(handles[0]).unwrap().to_owned();
                            let b = world.entity_id(handles[1]).unwrap().to_owned();
                            if world.parent(&b).is_some() {
                                world.set_parent(&b, None)?;
                            } else if world.parent(&a).is_none() {
                                world.set_parent(&b, Some(&a))?;
                            }
                        }
                    }
                    8 => {
                        // Insert new component + replace existing component + remove component.
                        if count >= 3 {
                            let id0 = world.entity_id(handles[0]).unwrap().to_owned();
                            let id2 = world.entity_id(handles[2]).unwrap().to_owned();
                            world.insert(
                                &id0,
                                Presentation {
                                    active: ctx.tick.is_multiple_of(16),
                                    role: format!("r{}", ctx.tick),
                                },
                            )?;
                            if world.get::<CustomBag>(&id2).is_some() {
                                world.remove_component::<CustomBag>(&id2)?;
                            } else {
                                world.insert(
                                    &id2,
                                    CustomBag {
                                        note: "inserted".into(),
                                        weights: vec![1.0, 2.0, 3.0],
                                        tags: BTreeMap::from([("new".into(), 9)]),
                                    },
                                )?;
                            }
                        }
                    }
                    9 => {
                        // Resource mutation + event emission.
                        let score = world.resource_mut::<ScoreRes>().unwrap();
                        score.points += 5;
                        score.streak += 1;
                        let cfg = world.resource_mut::<ConfigRes>().unwrap();
                        cfg.label = format!("phase-{}", ctx.tick);
                        cfg.flags.insert(format!("f{}", ctx.tick % 5), true);
                        let target = world.entity_id(handles[0]).unwrap().to_owned();
                        world.emit("fuzz_event", &target, None, &format!("tick-{}", ctx.tick));
                    }
                    10 => {
                        // EntityBatch combining spawn + replace + despawn (replaces EcsWorld!).
                        let batch_spawn = uuid(20_000 + ctx.tick);
                        let replace_id = world.entity_id(handles[0]).unwrap().to_owned();
                        let mut despawn = BTreeSet::new();
                        if count > 24 {
                            despawn.insert(world.entity_id(handles[count - 1]).unwrap().to_owned());
                        }
                        let mut replaced_def = rich_entity_def("BatchReplaced", None, 99);
                        replaced_def.parent = world.parent(&replace_id).map(str::to_owned);
                        world.apply_entity_batch(EntityBatch {
                            spawn: BTreeMap::from([(
                                batch_spawn,
                                rich_entity_def("BatchSpawn", None, ctx.tick as usize),
                            )]),
                            replace: BTreeMap::from([(replace_id, replaced_def)]),
                            despawn,
                        })?;
                    }
                    11 => {
                        // Mutate via &str get_mut across multiple chunks (> 64 entities).
                        for idx in (0..count).step_by(17) {
                            let id = world.entity_id(handles[idx]).unwrap().to_owned();
                            if let Some(shape) = world.get_mut::<Shape>(&id) {
                                shape.color[0] = ((ctx.tick + idx as u64) % 10) as f32 * 0.1;
                            }
                        }
                    }
                    12 | 13 => {
                        // Mutate last entity in chunks & boundaries (pos 63, 64, 127, 128).
                        for pos in [0, 63, 64, 65, 127, 128] {
                            if let Some(&h) = handles.get(pos)
                                && let Some(t) = world.get_mut_by_handle::<Transform>(h)
                            {
                                t.translation[0] += 0.25;
                            }
                        }
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();

    // 140 entities crosses 3 chunks (64 + 64 + 12) so every chunk boundary is tested!
    let mut entities = BTreeMap::new();
    for i in 1..=140usize {
        entities.insert(uuid(i as u64), rich_entity_def(&format!("E{i}"), None, i));
    }
    let scene = Scene {
        schema_version: 1,
        id: uuid(999_001),
        label: "FuzzHashScene".into(),
        entities,
    };

    let mut engine = builder.build(scene, 77).unwrap();
    engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 16 })
        .unwrap();
    assert_hash_parity(&engine, "initial tick 0");

    let mut ring = FastSnapshotRing::new(16);
    ring.capture(&engine).unwrap();

    let mut saved_checkpoints = Vec::new();
    let mut saved_hashes = Vec::new();
    let mut saved_fast_hashes = Vec::new();

    for tick in 0..84u64 {
        engine.step(InputState::default()).unwrap();
        // Periodically skip calling state_hash() for 3 ticks to test multi-tick Bevy scan fallback.
        if tick % 19 == 7 || tick % 19 == 8 {
            continue;
        }
        assert_hash_parity(&engine, &format!("after step tick {}", tick + 1));

        if tick.is_multiple_of(10) {
            ring.capture(&engine).unwrap();
            saved_checkpoints.push((engine.tick(), engine.checkpoint().unwrap()));
            saved_hashes.push((engine.tick(), engine.state_hash().unwrap()));
            saved_fast_hashes.push((engine.tick(), engine.fast_state_hash().unwrap()));
        }

        // Test replace_resources() invalidation (both valid and rejected).
        if tick == 25 {
            engine
                .replace_resources(BTreeMap::from([(
                    SCORE_RES.into(),
                    json!({"points": 999, "streak": 42}),
                )]))
                .unwrap();
            assert_hash_parity(&engine, "after replace_resources");
            assert!(
                engine
                    .replace_resources(BTreeMap::from([("test.unknown_res@1".into(), json!({}))]))
                    .is_err()
            );
            assert_hash_parity(&engine, "after failed replace_resources");
        }

        // Test edited_candidate() + direct mutations within the same open tick.
        if tick == 40 {
            let candidate = engine
                .edited_candidate(|w| {
                    let h = w.handles()[0];
                    w.get_mut_by_handle::<Transform>(h).unwrap().translation[1] += 3.5;
                    w.resource_mut::<ScoreRes>().unwrap().points += 1;
                    Ok(())
                })
                .unwrap();
            assert_hash_parity(&candidate, "edited_candidate");
            assert_hash_parity(&engine, "original after edited_candidate");
        }
    }

    // Exercise FastSnapshotRing restore across both same-topology and structural-change boundaries!
    for (&(tick, ref expected_hash), &(_, expected_fast)) in saved_hashes
        .iter()
        .rev()
        .zip(saved_fast_hashes.iter().rev())
    {
        if ring.get(tick).is_some() {
            ring.restore_tick(&mut engine, tick).unwrap();
            assert_hash_parity(&engine, &format!("after fast_restore tick {tick}"));
            assert_eq!(engine.state_hash().unwrap(), *expected_hash);
            assert_eq!(engine.fast_state_hash().unwrap(), expected_fast);
        }
    }

    // Exercise JSON restore() invalidation!
    for ((tick, cp), &(_, expected_fast)) in saved_checkpoints
        .into_iter()
        .zip(saved_fast_hashes.iter())
        .take(3)
    {
        engine.restore(cp).unwrap();
        assert_hash_parity(&engine, &format!("after JSON restore tick {tick}"));
        assert_eq!(engine.fast_state_hash().unwrap(), expected_fast);
        // Step once after JSON restore to confirm incremental cache warms cleanly.
        engine.step(InputState::default()).unwrap();
        assert_hash_parity(
            &engine,
            &format!("after step post-JSON-restore tick {tick}"),
        );
    }
}

#[test]
fn incremental_state_hash_preserves_wire_errors_and_recovers_cleanly() {
    #[derive(Component, Clone, Debug, Default, Deserialize, PartialEq)]
    struct CustomWire {
        wide: u64,
        fail: bool,
    }
    impl Serialize for CustomWire {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::{Error as _, SerializeStruct};
            if self.fail {
                return Err(S::Error::custom("intentional custom wire failure"));
            }
            let mut s = serializer.serialize_struct("CustomWire", 2)?;
            s.serialize_field("wide", &self.wide)?;
            s.serialize_field("fail", &self.fail)?;
            s.end()
        }
    }

    let mut builder = EngineBuilder::new();
    builder
        .register_component::<CustomWire>(
            FAILING_COMP,
            json!({"requires": [], "description": "Wire-error test component"}),
            |_| Ok(()),
        )
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("wire_step"),
            |world: &mut EngineWorld, ctx: &TickContext| {
                let h = world.handles()[0];
                if let Some(c) = world.get_mut_by_handle::<CustomWire>(h) {
                    match ctx.tick {
                        0 => c.wide = 42,
                        1 => c.wide = u64::MAX,
                        2 => {
                            c.wide = 42;
                            c.fail = true;
                        }
                        _ => {
                            c.wide = 7;
                            c.fail = false;
                        }
                    }
                }
                Ok(())
            },
        )
        .unwrap();

    let scene = Scene {
        schema_version: 1,
        id: uuid(999_002),
        label: "WireErrorScene".into(),
        entities: BTreeMap::from([(
            uuid(1),
            EntityDef {
                label: "Wire".into(),
                parent: None,
                components: BTreeMap::from([(
                    FAILING_COMP.into(),
                    json!({"wide": 0, "fail": false}),
                )]),
            },
        )]),
    };

    let mut engine = builder.build(scene, 1).unwrap();
    assert_hash_parity(&engine, "wire initial");

    // Tick 0 -> valid update.
    engine.step(InputState::default()).unwrap();
    assert_hash_parity(&engine, "wire valid");

    // Tick 1 -> step faults on validation because u64::MAX exceeds JS safe range;
    // state_hash() and fast_state_hash() must return the EXACT same Err as uncached!
    let _ = engine.step(InputState::default());
    let cached_err = engine.state_hash();
    let uncached_err = engine.state_hash_uncached();
    assert!(cached_err.is_err());
    assert_eq!(cached_err, uncached_err);
    let fast_err = engine.fast_state_hash();
    let fast_uncached_err = engine.fast_state_hash_uncached();
    assert!(fast_err.is_err());
    assert_eq!(fast_err, fast_uncached_err);
    assert_eq!(fast_err.unwrap_err(), uncached_err.unwrap_err());

    // Restoring a clean checkpoint recovers both engine and hash cache cleanly.
    let mut clean_engine = EngineBuilder::new()
        .build(
            Scene {
                schema_version: 1,
                id: uuid(999_003),
                label: "Clean".into(),
                entities: BTreeMap::from([(uuid(1), rich_entity_def("Clean", None, 1))]),
            },
            1,
        )
        .unwrap();
    assert_hash_parity(&clean_engine, "clean recovery");
    clean_engine.step(InputState::default()).unwrap();
    assert_hash_parity(&clean_engine, "clean recovery stepped");
}

#[test]
fn fast_snapshot_ring_timeline_scrubbing_eviction_and_branching() {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<CustomBag>(
            CUSTOM_BAG,
            json!({"requires": [], "description": "Ring test component"}),
            |_| Ok(()),
        )
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("ring_sim"),
            |world: &mut EngineWorld, ctx: &TickContext| {
                for h in world.handles().to_vec() {
                    if let Some(t) = world.get_mut_by_handle::<Transform>(h) {
                        t.translation[0] += 1.0;
                    }
                }
                if ctx.tick == 4 {
                    world.spawn(&uuid(500), rich_entity_def("MidSpawn", None, 500))?;
                }
                Ok(())
            },
        )
        .unwrap();

    let mut entities = BTreeMap::new();
    for i in 1..=16u64 {
        entities.insert(uuid(i), rich_entity_def(&format!("R{i}"), None, i as usize));
    }
    let scene = Scene {
        schema_version: 1,
        id: uuid(999_004),
        label: "RingScene".into(),
        entities,
    };

    let mut engine = builder.build(scene, 11).unwrap();
    let mut ring = FastSnapshotRing::new(5);
    assert!(ring.is_empty());
    assert_eq!(ring.capacity(), 5);

    let mut hashes = BTreeMap::new();
    let mut checkpoints = BTreeMap::new();
    for _ in 0..8 {
        let t = ring.capture(&engine).unwrap();
        hashes.insert(t, engine.state_hash().unwrap());
        checkpoints.insert(t, engine.checkpoint().unwrap());
        engine.step(InputState::default()).unwrap();
    }

    // Ring capacity 5 retains ticks 3, 4, 5, 6, 7 (evicted 0, 1, 2).
    assert_eq!(ring.len(), 5);
    assert_eq!(ring.oldest().unwrap().tick(), 3);
    assert_eq!(ring.latest().unwrap().tick(), 7);
    assert!(ring.get(2).is_none());
    assert_eq!(ring.latest_at_or_before(100).unwrap().tick(), 7);
    assert_eq!(ring.latest_at_or_before(5).unwrap().tick(), 5);
    assert!(ring.latest_at_or_before(2).is_none());

    // Scrub across structural boundary (tick 4 -> tick 5 spawned entity 500).
    for &t in &[3u64, 7, 4, 6, 5] {
        ring.restore_tick(&mut engine, t).unwrap();
        assert_eq!(engine.tick(), t);
        assert_eq!(engine.state_hash().unwrap(), hashes[&t]);
        assert_eq!(engine.state_hash_uncached().unwrap(), hashes[&t]);
        assert_eq!(engine.checkpoint().unwrap(), checkpoints[&t]);
    }

    // Rewind to tick 4 truncates 5, 6, 7 cleanly; pushing new timeline replaces cleanly.
    ring.rewind_to(&mut engine, 4).unwrap();
    assert_eq!(ring.len(), 2);
    assert_eq!(ring.latest().unwrap().tick(), 4);
    engine.step(InputState::default()).unwrap();
    ring.capture(&engine).unwrap();
    assert_eq!(ring.latest().unwrap().tick(), 5);
    assert_eq!(engine.state_hash().unwrap(), hashes[&5]);

    ring.retain_since(5);
    assert_eq!(ring.len(), 1);
    ring.clear();
    assert!(ring.is_empty());
}

#[test]
fn fast_state_hash_detects_every_single_field_mutation_and_matches_fresh_build() {
    #[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
    struct EdgeFloats {
        z_map: BTreeMap<String, f64>,
        a_val: f32,
        b_opt: Option<f32>,
    }

    let mut builder = EngineBuilder::new();
    builder.enable_action_edges().unwrap();
    builder.enable_sprite_batches().unwrap();
    builder
        .register_action("move_x", "horizontal", -1.0, 1.0)
        .unwrap();
    builder
        .register_component::<CustomBag>(CUSTOM_BAG, json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_component::<EdgeFloats>("test.edge_floats@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_resource(SCORE_RES, ScoreRes::default(), |_| Ok(()))
        .unwrap();
    builder
        .register_resource(CONFIG_RES, ConfigRes::default(), |_| Ok(()))
        .unwrap();

    let mut entities = BTreeMap::new();
    // Entity 1: Transform + Mesh + Surface + CustomBag + EdgeFloats
    entities.insert(
        uuid(1),
        EntityDef {
            label: "MeshSurface".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    serde_json::to_value(Transform::default()).unwrap(),
                ),
                (
                    "engine.mesh@1".into(),
                    serde_json::to_value(Mesh {
                        asset: sha256_id(10),
                        node_index: Some(2),
                    })
                    .unwrap(),
                ),
                (
                    "engine.surface@1".into(),
                    serde_json::to_value(Surface(SurfaceDefinition {
                        program: sha256_id(11),
                        parameters: BTreeMap::from([
                            ("gain".into(), json!(0.5)),
                            ("tint".into(), json!([1.0, 0.5, 0.25])),
                        ]),
                    }))
                    .unwrap(),
                ),
                (
                    CUSTOM_BAG.into(),
                    serde_json::to_value(CustomBag {
                        note: "alpha".into(),
                        weights: vec![1.0, -0.0],
                        tags: BTreeMap::from([("k".into(), 1)]),
                    })
                    .unwrap(),
                ),
                (
                    "test.edge_floats@1".into(),
                    serde_json::to_value(EdgeFloats {
                        z_map: BTreeMap::from([("b".into(), 2.0), ("a".into(), -0.0)]),
                        a_val: 0.0,
                        b_opt: Some(1.5),
                    })
                    .unwrap(),
                ),
            ]),
        },
    );
    // Entity 2: Transform + Camera2d + Tilemap
    entities.insert(
        uuid(2),
        EntityDef {
            label: "CamTile".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    serde_json::to_value(Transform::default()).unwrap(),
                ),
                (
                    "engine.camera2d@1".into(),
                    serde_json::to_value(Camera2d {
                        height: 10.0,
                        minimum_width: 12.0,
                        viewport_insets: [0.0; 4],
                        offset: [0.0, 0.0],
                    })
                    .unwrap(),
                ),
                (
                    "engine.tilemap@1".into(),
                    serde_json::to_value(Tilemap {
                        texture: sha256_id(12),
                        tile_size: [1.0, 1.0],
                        atlas_columns: 4,
                        atlas_rows: 4,
                        columns: 2,
                        tiles: vec![Some(0), None, Some(3), Some(1)],
                        tint: [1.0; 4],
                        layer: 0,
                        filter: "nearest".into(),
                    })
                    .unwrap(),
                ),
            ]),
        },
    );
    // Entity 3: Transform + Sprite + Presentation
    entities.insert(uuid(3), rich_entity_def("SpriteEnt", None, 3));
    // Entity 4: Transform + Shape + Body + Presentation
    entities.insert(uuid(4), rich_entity_def("ShapeBodyEnt", None, 4));
    // Populate >64 entities so we span multiple Merkle chunks!
    for i in 5..=70usize {
        entities.insert(
            uuid(i as u64),
            rich_entity_def(&format!("Extra{i}"), None, i),
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: uuid(888_001),
        label: "SingleFieldSensitivity".into(),
        entities,
    };

    let base_engine = builder.clone().build(scene.clone(), 101).unwrap();
    let base_fast = base_engine.fast_state_hash().unwrap();
    assert_hash_parity(&base_engine, "sensitivity base");

    // Independent fresh build with same scene & seed must match identically.
    let fresh_same = builder.clone().build(scene.clone(), 101).unwrap();
    assert_eq!(fresh_same.fast_state_hash().unwrap(), base_fast);

    // Different seed must produce a different fast_state_hash.
    let diff_seed = builder.clone().build(scene.clone(), 102).unwrap();
    assert_ne!(diff_seed.fast_state_hash().unwrap(), base_fast);
    assert_hash_parity(&diff_seed, "diff seed");

    // Different scene label / source_revision must produce a different fast_state_hash.
    let mut diff_scene = scene.clone();
    diff_scene.label = "SingleFieldSensitivityB".into();
    let diff_rev = builder.clone().build(diff_scene, 101).unwrap();
    assert_ne!(diff_rev.fast_state_hash().unwrap(), base_fast);
    assert_hash_parity(&diff_rev, "diff scene label");

    // Quiet tick (tick 0 -> 1, 0 entity/resource mutations) must change fast_state_hash.
    let mut stepped = builder.clone().build(scene.clone(), 101).unwrap();
    assert_eq!(stepped.fast_state_hash().unwrap(), base_fast);
    stepped.step(InputState::default()).unwrap();
    assert_ne!(stepped.fast_state_hash().unwrap(), base_fast);
    assert_hash_parity(&stepped, "quiet tick advance");

    // -0.0 vs +0.0 normalization must keep both state_hash() and fast_state_hash() equal!
    let neg_zero = base_engine
        .edited_candidate(|w| {
            w.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = -0.0;
            w.get_mut::<EdgeFloats>(&uuid(1)).unwrap().a_val = -0.0;
            Ok(())
        })
        .unwrap();
    assert_eq!(neg_zero.fast_state_hash().unwrap(), base_fast);
    assert_eq!(
        neg_zero.state_hash().unwrap(),
        base_engine.state_hash().unwrap()
    );

    // Every single-field mutation below MUST change fast_state_hash() and maintain full parity!
    type MutFn = (
        &'static str,
        Box<dyn Fn(&mut EngineWorld) -> Result<(), String>>,
    );
    let mutations: Vec<MutFn> = vec![
        (
            "transform.translation",
            Box::new(|w| {
                w.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = 0.001;
                Ok(())
            }),
        ),
        (
            "transform.last_chunk",
            Box::new(|w| {
                w.get_mut::<Transform>(&uuid(70)).unwrap().translation[2] = 0.5;
                Ok(())
            }),
        ),
        (
            "mesh.node_index",
            Box::new(|w| {
                w.get_mut::<Mesh>(&uuid(1)).unwrap().node_index = None;
                Ok(())
            }),
        ),
        (
            "surface.parameters",
            Box::new(|w| {
                w.get_mut::<Surface>(&uuid(1))
                    .unwrap()
                    .0
                    .parameters
                    .insert("gain".into(), json!(0.75));
                Ok(())
            }),
        ),
        (
            "camera2d.offset",
            Box::new(|w| {
                w.get_mut::<Camera2d>(&uuid(2)).unwrap().offset = [0.25, 0.0];
                Ok(())
            }),
        ),
        (
            "tilemap.tiles",
            Box::new(|w| {
                w.get_mut::<Tilemap>(&uuid(2)).unwrap().tiles[1] = Some(2);
                Ok(())
            }),
        ),
        (
            "sprite.flip_x",
            Box::new(|w| {
                w.get_mut::<Sprite>(&uuid(3)).unwrap().flip_x = true;
                Ok(())
            }),
        ),
        (
            "shape.color",
            Box::new(|w| {
                w.get_mut::<Shape>(&uuid(4)).unwrap().color[2] = 0.5;
                Ok(())
            }),
        ),
        (
            "body.solid",
            Box::new(|w| {
                w.get_mut::<Body>(&uuid(4)).unwrap().solid = false;
                Ok(())
            }),
        ),
        (
            "presentation.role",
            Box::new(|w| {
                w.get_mut::<Presentation>(&uuid(4)).unwrap().role = "boss".into();
                Ok(())
            }),
        ),
        (
            "custom_bag.note",
            Box::new(|w| {
                w.get_mut::<CustomBag>(&uuid(1)).unwrap().note = "beta".into();
                Ok(())
            }),
        ),
        (
            "entity.parent",
            Box::new(|w| w.set_parent(&uuid(2), Some(&uuid(1)))),
        ),
        (
            "entity.spawn",
            Box::new(|w| {
                w.spawn(&uuid(999), rich_entity_def("New", None, 999))
                    .map(|_| ())
            }),
        ),
        (
            "entity.despawn",
            Box::new(|w| {
                w.despawn(&uuid(70))?;
                Ok(())
            }),
        ),
        (
            "resource.custom_score",
            Box::new(|w| {
                w.resource_mut::<ScoreRes>().unwrap().points = 1;
                Ok(())
            }),
        ),
        (
            "resource.sprite_batches2d",
            Box::new(|w| {
                w.resource_mut::<SpriteBatches2d>()
                    .unwrap()
                    .batches
                    .push(SpriteBatch2d {
                        texture: sha256_id(99),
                        filter: "nearest".into(),
                        layer: 1,
                        blend: SpriteBlend::Additive,
                        instances: vec![SpriteInstance2d {
                            id: 1,
                            position: [1.0, 2.0, 0.0],
                            rotation: 0.5,
                            flip_x: true,
                            ..Default::default()
                        }],
                    });
                Ok(())
            }),
        ),
        (
            "world.emit_event",
            Box::new(|w| {
                w.emit("ping", &uuid(1), None, "detail");
                Ok(())
            }),
        ),
    ];

    let mut seen_hashes = BTreeSet::from([base_fast]);
    for (label, mutate) in mutations {
        let candidate = base_engine.edited_candidate(|w| mutate(w)).unwrap();
        assert_hash_parity(&candidate, label);
        let h = candidate.fast_state_hash().unwrap();
        assert_ne!(h, base_fast, "fast_state_hash missed mutation: {label}");
        assert!(
            seen_hashes.insert(h),
            "unexpected fast_state_hash collision on mutation: {label}"
        );
    }

    // Exercise PreviousActions resource via an input action on step.
    let mut action_engine = builder.build(scene, 101).unwrap();
    let mut input = InputState::default();
    input.actions.insert("move_x".into(), 0.75);
    action_engine.step(input).unwrap();
    assert_hash_parity(&action_engine, "previous_actions populated");
    assert_ne!(
        action_engine.fast_state_hash().unwrap(),
        stepped.fast_state_hash().unwrap(),
        "fast_state_hash must detect PreviousActions resource mutation"
    );
}

fn build_bench_scene(count: usize) -> Scene {
    let mut entities = BTreeMap::new();
    for i in 1..=count {
        entities.insert(uuid(i as u64), rich_entity_def(&format!("B{i}"), None, i));
    }
    Scene {
        schema_version: 1,
        id: uuid(999_999),
        label: "HashRollbackBench".into(),
        entities,
    }
}

#[test]
#[ignore = "paired release benchmark run explicitly via -- --ignored --nocapture"]
fn bench_incremental_state_hash_and_fast_snapshot_rollback() {
    use std::hint::black_box;
    use std::time::Instant;

    fn bench_move<const MOVE_PCT: usize, const SCATTERED: bool>(
        world: &mut EngineWorld,
        ctx: &TickContext,
    ) -> Result<(), String> {
        let handles = world.handles();
        let len = handles.len();
        let move_count = (len * MOVE_PCT / 100).max(1);
        let offset = (ctx.tick as usize * 7) % len;
        let stride = if SCATTERED { 97 } else { 1 };
        let mut to_move = Vec::with_capacity(move_count);
        for i in 0..move_count {
            to_move.push(handles[(offset + i * stride) % len]);
        }
        for h in to_move {
            if let Some(t) = world.get_mut_by_handle::<Transform>(h) {
                t.translation[0] += 0.125;
            }
        }
        Ok(())
    }

    for &(entity_count, move_pct, scattered) in &[
        (1_000usize, 1usize, false),
        (1_000, 5, false),
        (4_000, 1, false),
        (4_000, 5, false),
        (4_000, 1, true),
    ] {
        let mut builder = EngineBuilder::new();
        builder
            .register_component::<CustomBag>(
                CUSTOM_BAG,
                json!({"requires": [], "description": "Bench component"}),
                |_| Ok(()),
            )
            .unwrap();
        let move_fn: fn(&mut EngineWorld, &TickContext) -> Result<(), String> =
            match (move_pct, scattered) {
                (1, false) => bench_move::<1, false>,
                (5, false) => bench_move::<5, false>,
                (1, true) => bench_move::<1, true>,
                _ => unreachable!(),
            };
        builder
            .add_system(SystemDescriptor::new("bench_move"), move_fn)
            .unwrap();

        let scene = build_bench_scene(entity_count);
        let mut cached_engine = builder.clone().build(scene.clone(), 42).unwrap();
        cached_engine.set_presentation_mode(PresentationMode::Disabled);
        cached_engine
            .set_validation_policy(ValidationPolicy::Periodic { every: 600 })
            .unwrap();

        let mut fast_engine = builder.clone().build(scene.clone(), 42).unwrap();
        fast_engine.set_presentation_mode(PresentationMode::Disabled);
        fast_engine
            .set_validation_policy(ValidationPolicy::Periodic { every: 600 })
            .unwrap();

        let mut uncached_engine = builder.build(scene, 42).unwrap();
        uncached_engine.set_presentation_mode(PresentationMode::Disabled);
        uncached_engine
            .set_validation_policy(ValidationPolicy::Periodic { every: 600 })
            .unwrap();

        // Warm up caches.
        let _ = cached_engine.state_hash().unwrap();
        let _ = fast_engine.fast_state_hash().unwrap();
        let _ = uncached_engine.state_hash_uncached().unwrap();

        let ticks = 100usize;
        let mut cached_total_ns = 0u128;
        let mut fast_total_ns = 0u128;
        let mut uncached_total_ns = 0u128;

        for tick in 0..ticks {
            cached_engine.step(InputState::default()).unwrap();
            let t0 = Instant::now();
            let h_cached = cached_engine.state_hash().unwrap();
            cached_total_ns += t0.elapsed().as_nanos();

            fast_engine.step(InputState::default()).unwrap();
            let t_fast = Instant::now();
            let h_fast = fast_engine.fast_state_hash().unwrap();
            fast_total_ns += t_fast.elapsed().as_nanos();

            uncached_engine.step(InputState::default()).unwrap();
            let t1 = Instant::now();
            let h_uncached = uncached_engine.state_hash_uncached().unwrap();
            uncached_total_ns += t1.elapsed().as_nanos();

            assert_eq!(
                h_cached, h_uncached,
                "bit-identical SHA-256 parity violated for {entity_count} entities @ {move_pct}%"
            );
            if tick == ticks - 1 {
                assert_eq!(
                    h_fast,
                    fast_engine.fast_state_hash_uncached().unwrap(),
                    "Merkle fast_state_hash parity violated for {entity_count} entities @ {move_pct}%"
                );
            }
            black_box((h_cached, h_fast));
        }

        // Also time repeated no-mutation call (memoized path).
        let memo_iters = 500usize;
        let t_memo = Instant::now();
        for _ in 0..memo_iters {
            black_box(cached_engine.state_hash().unwrap());
        }
        let memo_us = t_memo.elapsed().as_secs_f64() * 1e6 / memo_iters as f64;

        let t_fast_memo = Instant::now();
        for _ in 0..memo_iters {
            black_box(fast_engine.fast_state_hash().unwrap());
        }
        let fast_memo_us = t_fast_memo.elapsed().as_secs_f64() * 1e6 / memo_iters as f64;

        let uncached_us = (uncached_total_ns as f64) / 1_000.0 / ticks as f64;
        let cached_us = (cached_total_ns as f64) / 1_000.0 / ticks as f64;
        let fast_us = (fast_total_ns as f64) / 1_000.0 / ticks as f64;
        let pattern = if scattered { "scattered" } else { "contiguous" };
        println!(
            "[BENCH HASH: {entity_count} entities ({move_pct}% {pattern})] Uncached: {uncached_us:.2} us/tick | Incremental state_hash: {cached_us:.2} us/tick ({:.2}x) | Merkle fast_state_hash: {fast_us:.2} us/tick ({:.2}x vs uncached, {:.2}x vs state_hash) | Memo: {memo_us:.3} / {fast_memo_us:.3} us",
            uncached_us / cached_us,
            uncached_us / fast_us,
            cached_us / fast_us,
        );
    }

    // Paired rollback loop benchmark: 1,000 entities, 60 ticks, rolling back 4 ticks every 6 ticks
    // (10 rollbacks = 40 resimulated ticks + 60 predicted ticks).
    let rollback_scene = build_bench_scene(1_000);
    let mut rb_builder = EngineBuilder::new();
    rb_builder
        .register_component::<CustomBag>(
            CUSTOM_BAG,
            json!({"requires": [], "description": "Bench component"}),
            |_| Ok(()),
        )
        .unwrap();
    rb_builder
        .add_system(
            SystemDescriptor::new("rb_move"),
            |world: &mut EngineWorld, ctx: &TickContext| {
                let handles: Vec<EntityHandle> = world.handles().iter().copied().take(50).collect();
                for h in handles {
                    if let Some(t) = world.get_mut_by_handle::<Transform>(h) {
                        t.translation[0] += 0.25 + (ctx.tick % 3) as f32 * 0.05;
                    }
                }
                Ok(())
            },
        )
        .unwrap();

    // 1. JSON checkpoint()/restore() rollback loop.
    let mut json_engine = rb_builder
        .clone()
        .build(rollback_scene.clone(), 99)
        .unwrap();
    json_engine.set_presentation_mode(PresentationMode::Disabled);
    json_engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 600 })
        .unwrap();
    let mut json_ring: BTreeMap<u64, engine_core::Checkpoint> = BTreeMap::new();
    let t_json = Instant::now();
    for tick in 0..60u64 {
        json_ring.insert(tick, json_engine.checkpoint().unwrap());
        json_engine.step(InputState::default()).unwrap();
        if tick >= 4 && tick % 6 == 4 {
            let rewind = tick - 3;
            let cp = json_ring.get(&rewind).unwrap().clone();
            json_engine.restore(cp).unwrap();
            for t in rewind..=tick {
                if t > rewind {
                    json_ring.insert(t, json_engine.checkpoint().unwrap());
                }
                json_engine.step(InputState::default()).unwrap();
            }
        }
    }
    let json_total_ms = t_json.elapsed().as_secs_f64() * 1e3;

    // 2. FastSnapshotRing rollback loop.
    let mut fast_engine = rb_builder.build(rollback_scene, 99).unwrap();
    fast_engine.set_presentation_mode(PresentationMode::Disabled);
    fast_engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 600 })
        .unwrap();
    let mut fast_ring = FastSnapshotRing::new(16);
    let t_fast = Instant::now();
    for tick in 0..60u64 {
        fast_ring.capture(&fast_engine).unwrap();
        fast_engine.step(InputState::default()).unwrap();
        if tick >= 4 && tick % 6 == 4 {
            let rewind = tick - 3;
            fast_ring.rewind_to(&mut fast_engine, rewind).unwrap();
            for t in rewind..=tick {
                if t > rewind {
                    fast_ring.capture(&fast_engine).unwrap();
                }
                fast_engine.step(InputState::default()).unwrap();
            }
        }
    }
    let fast_total_ms = t_fast.elapsed().as_secs_f64() * 1e3;

    assert_eq!(
        json_engine.state_hash().unwrap(),
        fast_engine.state_hash().unwrap(),
        "rollback loop final state_hash must be 100% bit-identical"
    );
    assert_eq!(
        json_engine.checkpoint().unwrap(),
        fast_engine.checkpoint().unwrap(),
        "rollback loop final canonical JSON checkpoint must be 100% bit-identical"
    );
    println!(
        "[BENCH ROLLBACK LOOP: 1,000 entities, 60 ticks, 10x 4-tick rollbacks] JSON checkpoint/restore: {json_total_ms:.2} ms | FastSnapshotRing: {fast_total_ms:.2} ms ({:.2}x)",
        json_total_ms / fast_total_ms
    );
}
