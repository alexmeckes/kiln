//! Kernel tests: dirty-row presentation against the full per-tick build.
//! A unit-test module (`engine_core` has no `tests/it.rs`), run with `--lib`. Every step of
//! a `DirtyRows` engine here also runs the debug divergence check under `debug_assertions`.
use super::*;
use std::cell::RefCell;

const ROOT: &str = "c5000000-0000-4000-8000-000000000001";
const CHILD: &str = "c5000000-0000-4000-8000-000000000002";
const GRAND: &str = "c5000000-0000-4000-8000-000000000003";
const LONE: &str = "c5000000-0000-4000-8000-000000000004";
const MESH: &str = "c5000000-0000-4000-8000-000000000005";
const JOINT: &str = "c5000000-0000-4000-8000-000000000006";
const SPRITE: &str = "c5000000-0000-4000-8000-000000000007";
const BONE: &str = "c5000000-0000-4000-8000-000000000008";
const TILES: &str = "c5000000-0000-4000-8000-000000000009";
const NEW: &str = "c5000000-0000-4000-8000-00000000000a";
/// A 14-deep chain: scales within the [0.001, 1000] bound whose product overflows f32.
const CHAIN: [&str; 14] = [
    "c5000000-0000-4000-8000-000000000100",
    "c5000000-0000-4000-8000-000000000101",
    "c5000000-0000-4000-8000-000000000102",
    "c5000000-0000-4000-8000-000000000103",
    "c5000000-0000-4000-8000-000000000104",
    "c5000000-0000-4000-8000-000000000105",
    "c5000000-0000-4000-8000-000000000106",
    "c5000000-0000-4000-8000-000000000107",
    "c5000000-0000-4000-8000-000000000108",
    "c5000000-0000-4000-8000-000000000109",
    "c5000000-0000-4000-8000-00000000010a",
    "c5000000-0000-4000-8000-00000000010b",
    "c5000000-0000-4000-8000-00000000010c",
    "c5000000-0000-4000-8000-00000000010d",
];
const NUM: &str = "test.cont5_num@1";
const MARKER: &str = "test.cont5_marker@1";
const CLOCK: &str = "test.cont5_clock@1";
const FLIP: &str = "test.flip@1";
const REMAP: &str = "test.remap@1";
const GATED: &str = "test.gated@1";
const RECORD: &str = "test.record@1";

#[derive(Component, Clone, Serialize, Deserialize)]
struct Num {
    x: f32,
}
#[derive(Component, Clone, Serialize, Deserialize)]
struct Marker(u32);
#[derive(Clone, Default, Serialize, Deserialize)]
struct Clock {
    n: u32,
}

/// One scripted world edit, applied by the driver at a pre-increment tick.
#[derive(Clone, Debug)]
enum Op {
    Move(&'static str),
    Scale(&'static str, f32),
    SetNum(&'static str, f32),
    Clock(u32),
    Spawn(&'static str, Option<&'static str>),
    Despawn(&'static str),
    Reparent(&'static str, Option<&'static str>),
    InsertMarker(&'static str, u32),
    RemoveMarker(&'static str),
    InsertNum(&'static str),
    RemoveNum(&'static str),
    RemoveTransform(&'static str),
    InsertMesh(&'static str),
    Discontinuity,
}
thread_local! {
    static PLAN: RefCell<BTreeMap<u64, Vec<Op>>> = const { RefCell::new(BTreeMap::new()) };
    /// (modifier, row ids) for each recorded modifier call.
    static SEEN: RefCell<Vec<(&'static str, Vec<String>)>> = const { RefCell::new(Vec::new()) };
}
fn set_plan(plan: impl IntoIterator<Item = (u64, Vec<Op>)>) {
    PLAN.with(|slot| *slot.borrow_mut() = plan.into_iter().collect());
}
fn seen() -> Vec<(&'static str, Vec<String>)> {
    SEEN.with(|slot| std::mem::take(&mut *slot.borrow_mut()))
}

fn driver(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    let ops = PLAN.with(|slot| slot.borrow().get(&ctx.tick).cloned().unwrap_or_default());
    for op in ops {
        match op {
            Op::Move(id) => world.get_mut::<Transform>(id).unwrap().translation[0] += 0.25,
            Op::Scale(id, s) => world.get_mut::<Transform>(id).unwrap().scale = [s; 3],
            Op::SetNum(id, x) => world.get_mut::<Num>(id).unwrap().x = x,
            Op::Clock(n) => world.resource_mut::<Clock>().unwrap().n = n,
            Op::Spawn(id, parent) => {
                let mut def = entity(&[]);
                def.parent = parent.map(str::to_owned);
                world.spawn(id, def)?;
            }
            Op::Despawn(id) => {
                world.despawn(id)?;
            }
            Op::Reparent(id, parent) => world.set_parent(id, parent)?,
            Op::InsertMarker(id, value) => world.insert(id, Marker(value))?,
            Op::RemoveMarker(id) => {
                world.remove_component::<Marker>(id)?;
            }
            Op::InsertNum(id) => world.insert(id, Num { x: 2. })?,
            Op::RemoveNum(id) => {
                world.remove_component::<Num>(id)?;
            }
            Op::RemoveTransform(id) => {
                world.remove_component::<Transform>(id)?;
            }
            Op::InsertMesh(id) => world.insert(
                id,
                Mesh {
                    asset: "0".repeat(64),
                    node_index: Some(0),
                },
            )?,
            Op::Discontinuity => world.mark_presentation_discontinuity(),
        }
    }
    Ok(())
}

/// RowLocal: XOR-flips sprites of rows with an odd `Num` (not idempotent).
fn flip(world: &EngineWorld, rows: &mut [RenderEntity]) -> Result<(), String> {
    for row in rows {
        let Some(num) = world.get::<Num>(&row.id) else {
            continue;
        };
        if num.x == 13. {
            return Err(format!("flip 13 at {}", row.id));
        }
        if let Some(sprite) = row.sprite.as_mut() {
            sprite.flip_x ^= num.x as i32 % 2 == 1;
        }
    }
    Ok(())
}
/// Rows { reads: [CLOCK] }: remaps tile frames in place by the clock (not idempotent).
fn remap(world: &EngineWorld, rows: &mut [RenderEntity]) -> Result<(), String> {
    let n = world.resource::<Clock>().unwrap().n;
    if n == 13 {
        return Err("remap 13".into());
    }
    for row in rows {
        if let Some(tilemap) = row.tilemap.as_mut() {
            for frame in tilemap.tiles.iter_mut().flatten() {
                *frame = (*frame + n) % 4;
            }
        }
    }
    Ok(())
}
/// World { when_present: Some(MARKER) }: appends to every role while a marker exists.
fn gated(world: &EngineWorld, rows: &mut [RenderEntity]) -> Result<(), String> {
    let markers: Vec<u32> = world.iter::<Marker>().map(|(_, m)| m.0).collect();
    if markers.is_empty() {
        return Ok(());
    }
    if markers.contains(&13) {
        return Err("gated 13".into());
    }
    for row in rows {
        row.role = format!("{}+{}", row.role, markers.len());
    }
    Ok(())
}
fn record(_: &EngineWorld, rows: &mut [RenderEntity]) -> Result<(), String> {
    let ids = rows.iter().map(|row| row.id.clone()).collect();
    SEEN.with(|slot| slot.borrow_mut().push((RECORD, ids)));
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Modifiers {
    flip: bool,
    remap: bool,
    gated: bool,
    record: Option<fn() -> PresentationModifierScope>,
}
fn all() -> Modifiers {
    Modifiers {
        flip: true,
        remap: true,
        gated: true,
        record: None,
    }
}
fn builder(modifiers: Modifiers) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.register_component::<Num>(NUM, json!({}), |n| {
        if n.x.is_finite() {
            Ok(())
        } else {
            Err("Num must be finite".into())
        }
    })
    .unwrap();
    b.register_component::<Marker>(MARKER, json!({}), |_| Ok(()))
        .unwrap();
    b.register_resource(CLOCK, Clock::default(), |_| Ok(()))
        .unwrap();
    b.add_system(SystemDescriptor::new("test.cont5_driver"), driver)
        .unwrap();
    if modifiers.flip {
        b.add_scoped_presentation_modifier(FLIP, PresentationModifierScope::RowLocal, flip)
            .unwrap();
    }
    if modifiers.remap {
        let reads = vec![CLOCK.to_owned()];
        b.add_scoped_presentation_modifier(REMAP, PresentationModifierScope::Rows { reads }, remap)
            .unwrap();
    }
    if modifiers.gated {
        let when_present = Some(MARKER.to_owned());
        b.add_scoped_presentation_modifier(
            GATED,
            PresentationModifierScope::World { when_present },
            gated,
        )
        .unwrap();
    }
    if let Some(scope) = modifiers.record {
        b.add_scoped_presentation_modifier(RECORD, scope(), record)
            .unwrap();
    }
    b
}
fn entity(components: &[(&str, Value)]) -> EntityDef {
    let mut map = BTreeMap::from([(
        "engine.transform3d@1".to_owned(),
        json!(Transform::default()),
    )]);
    map.extend(components.iter().map(|(n, v)| ((*n).to_owned(), v.clone())));
    EntityDef {
        label: "Dirty-row fixture".into(),
        parent: None,
        components: map,
    }
}
fn child(parent: &str) -> EntityDef {
    EntityDef {
        parent: Some(parent.into()),
        ..entity(&[])
    }
}
fn sprite() -> Value {
    json!(Sprite {
        texture: "a".repeat(64),
        ..Default::default()
    })
}
fn scene() -> Scene {
    let mut scene = Scene {
        schema_version: 1,
        id: "c5000000-0000-4000-8000-000000000000".into(),
        label: "Dirty rows".into(),
        entities: BTreeMap::from([
            (ROOT.into(), entity(&[])),
            (CHILD.into(), child(ROOT)),
            (GRAND.into(), child(CHILD)),
            (
                LONE.into(),
                entity(&[(NUM, json!({"x": 1.0})), ("engine.sprite@1", sprite())]),
            ),
            (
                MESH.into(),
                entity(&[
                    (
                        "engine.mesh@1",
                        json!({"asset": "0".repeat(64), "node_index": 0}),
                    ),
                    ("engine.skin@1", json!({"skin_index": 0, "joints": [JOINT]})),
                ]),
            ),
            (JOINT.into(), entity(&[])),
            (SPRITE.into(), entity(&[("engine.sprite@1", sprite())])),
            (BONE.into(), entity(&[])),
            (
                TILES.into(),
                entity(&[(
                    "engine.tilemap@1",
                    json!(Tilemap {
                        texture: "a".repeat(64),
                        atlas_columns: 4,
                        columns: 2,
                        tiles: vec![Some(0), Some(1), None, Some(3)],
                        ..Default::default()
                    }),
                )]),
            ),
        ]),
    };
    let vertices = [[0., 0.], [1., 0.], [0., 1.]]
        .map(|position| SpriteVertex2d {
            position,
            uv: position,
            joints: [0; 4],
            weights: [1., 0., 0., 0.],
        })
        .to_vec();
    let skin = prepare_sprite_skin2d(&scene, SPRITE, vec![BONE.into()], vertices, vec![[0, 1, 2]])
        .unwrap();
    scene
        .entities
        .get_mut(SPRITE)
        .unwrap()
        .components
        .insert(SPRITE_SKIN2D.into(), json!(skin));
    scene
}
fn build(modifiers: Modifiers, mode: PresentationMode, policy: ValidationPolicy) -> Engine {
    let mut engine = builder(modifiers).build(scene(), 5).unwrap();
    engine.set_presentation_mode(mode);
    engine.set_validation_policy(policy).unwrap();
    engine
}
/// (DirtyRows, PerTick) engines on the same scene, plan and policy.
fn pair(modifiers: Modifiers, policy: ValidationPolicy) -> (Engine, Engine) {
    (
        build(modifiers, PresentationMode::DirtyRows, policy),
        build(modifiers, PresentationMode::PerTick, policy),
    )
}
fn periodic() -> ValidationPolicy {
    ValidationPolicy::Periodic { every: 600 }
}
fn bytes(rows: &[RenderEntity]) -> String {
    canonical_hash(&rows).unwrap()
}
/// Step both engines once; their results and published bytes must match.
fn step_both(dirty: &mut Engine, reference: &mut Engine) -> Result<(), String> {
    let left = dirty.step(InputState::default());
    let right = reference.step(InputState::default());
    assert_eq!(left, right, "same result at tick {}", reference.tick());
    assert_eq!(dirty.tick(), reference.tick());
    assert_eq!(
        bytes(dirty.presentation_ref()),
        bytes(reference.presentation_ref()),
        "presentation bytes at tick {}",
        reference.tick()
    );
    left
}
fn run_both(dirty: &mut Engine, reference: &mut Engine, steps: u32) -> Result<(), String> {
    for _ in 0..steps {
        step_both(dirty, reference)?;
    }
    Ok(())
}
fn row<'a>(engine: &'a Engine, id: &str) -> &'a RenderEntity {
    engine
        .presentation_ref()
        .iter()
        .find(|row| row.id == id)
        .unwrap()
}

#[test]
fn clean_rows_are_reused_bit_identical() {
    set_plan((1..20).map(|tick| (tick, vec![Op::Move(LONE)])));
    let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
    run_both(&mut dirty, &mut reference, 2).unwrap();
    let before: Vec<String> = dirty
        .presentation_ref()
        .iter()
        .map(|row| serde_json::to_string(row).unwrap())
        .collect();
    let full_passes = dirty.presentation_receipt().full_passes;
    run_both(&mut dirty, &mut reference, 10).unwrap();
    let receipt = dirty.presentation_receipt();
    assert_eq!(receipt.dirty_rows_last_step, 1, "only the moved row");
    assert_eq!(receipt.full_passes, full_passes, "no full pass");
    assert_eq!(receipt.rows, scene().entities.len());
    for (row, before) in dirty.presentation_ref().iter().zip(&before) {
        if row.id != LONE {
            assert_eq!(&serde_json::to_string(row).unwrap(), before, "{}", row.id);
        }
    }
    assert_ne!(
        row(&dirty, LONE).translation,
        row(&reference, ROOT).translation
    );
}

#[test]
fn transform_change_dirties_the_subtree() {
    set_plan([(2, vec![Op::Move(ROOT)]), (4, vec![Op::Move(CHILD)])]);
    let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
    run_both(&mut dirty, &mut reference, 3).unwrap();
    assert_eq!(dirty.presentation_receipt().dirty_rows_last_step, 3);
    run_both(&mut dirty, &mut reference, 1).unwrap();
    assert_eq!(dirty.presentation_receipt().dirty_rows_last_step, 0);
    run_both(&mut dirty, &mut reference, 1).unwrap();
    assert_eq!(dirty.presentation_receipt().dirty_rows_last_step, 2);
    assert_eq!(row(&dirty, GRAND).translation[0], 0.5);
}

#[test]
fn joint_change_dirties_the_skinned_owner() {
    set_plan([(2, vec![Op::Move(JOINT)])]);
    let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
    let before = row(&dirty, MESH).skin.clone().unwrap();
    run_both(&mut dirty, &mut reference, 3).unwrap();
    assert_eq!(dirty.presentation_receipt().dirty_rows_last_step, 2);
    assert_ne!(row(&dirty, MESH).skin.clone().unwrap(), before);
}

#[test]
fn sprite_bone_change_dirties_the_sprite_skin_owner() {
    set_plan([(2, vec![Op::Move(BONE)])]);
    let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
    let before = row(&dirty, SPRITE).sprite_skin.clone().unwrap();
    run_both(&mut dirty, &mut reference, 3).unwrap();
    assert_eq!(dirty.presentation_receipt().dirty_rows_last_step, 2);
    assert_ne!(row(&dirty, SPRITE).sprite_skin.clone().unwrap(), before);
}

#[test]
fn structural_changes_reindex_in_id_order() {
    set_plan([
        (2, vec![Op::Spawn(NEW, Some(LONE))]),
        (4, vec![Op::Reparent(NEW, Some(CHILD))]),
        (5, vec![Op::Move(ROOT)]),
        (6, vec![Op::InsertNum(NEW), Op::SetNum(LONE, 3.)]),
        (8, vec![Op::RemoveNum(NEW)]),
        // Recycle: the same id despawned and spawned again in one step.
        (10, vec![Op::Despawn(NEW), Op::Spawn(NEW, None)]),
        (12, vec![Op::Despawn(CHILD)]),
        (14, vec![Op::Spawn(CHILD, Some(ROOT)), Op::Move(ROOT)]),
    ]);
    let modifiers = Modifiers {
        remap: false,
        gated: false,
        ..all()
    };
    let (mut dirty, mut reference) = pair(modifiers, ValidationPolicy::Full);
    for _ in 0..16 {
        step_both(&mut dirty, &mut reference).unwrap();
        let ids: Vec<&str> = dirty
            .presentation_ref()
            .iter()
            .map(|row| row.id.as_str())
            .collect();
        assert!(ids.is_sorted(), "id order at tick {}", dirty.tick());
        assert_eq!(ids, dirty.world().ids());
    }
    assert!(
        !dirty.world().contains(GRAND),
        "despawn removed the subtree"
    );
    assert_eq!(row(&dirty, CHILD).translation[0], 0.5);
}

#[test]
fn nonfinite_world_transform_faults_same_tick_same_message() {
    // Every scale is a valid value (at most 1000); the composed matrix overflows f32.
    let spawn = (0..CHAIN.len())
        .map(|i| Op::Spawn(CHAIN[i], Some(if i == 0 { ROOT } else { CHAIN[i - 1] })))
        .collect();
    let scale = CHAIN.iter().map(|&id| Op::Scale(id, 1000.)).collect();
    set_plan([(1, spawn), (3, scale)]);
    for policy in [ValidationPolicy::Full, periodic()] {
        let (mut dirty, mut reference) = pair(all(), policy);
        run_both(&mut dirty, &mut reference, 3).unwrap();
        let error = step_both(&mut dirty, &mut reference).unwrap_err();
        assert!(error.contains("non-finite world"), "{error}");
        // Presentation runs after the tick increment: the step of tick 3 faults at 4.
        assert_eq!(dirty.tick(), 4);
    }
}

#[test]
fn missing_joint_and_exclusive_geometry_fault_same_tick() {
    for (op, expected) in [
        (Op::RemoveTransform(JOINT), "references missing joint"),
        (Op::Despawn(JOINT), "references missing joint"),
        (
            Op::RemoveTransform(BONE),
            "Sprite bone is missing Transform",
        ),
        (Op::InsertMesh(SPRITE), "exclusive Sprite geometry"),
    ] {
        set_plan([(2, vec![op.clone()])]);
        let (mut dirty, mut reference) = pair(all(), periodic());
        run_both(&mut dirty, &mut reference, 2).unwrap();
        let error = step_both(&mut dirty, &mut reference).unwrap_err();
        assert!(error.contains(expected), "{op:?}: {error}");
        assert_eq!(dirty.tick(), 3, "{op:?}");
    }
}

#[test]
fn modifier_error_faults_same_tick_for_each_scope() {
    for (op, expected) in [
        (Op::SetNum(LONE, 13.), "Presentation test.flip@1: flip 13"),
        (Op::Clock(13), "Presentation test.remap@1: remap 13"),
        (
            Op::InsertMarker(TILES, 13),
            "Presentation test.gated@1: gated 13",
        ),
    ] {
        set_plan([(2, vec![Op::Move(ROOT)]), (4, vec![op.clone()])]);
        let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
        run_both(&mut dirty, &mut reference, 4).unwrap();
        let error = step_both(&mut dirty, &mut reference).unwrap_err();
        assert!(error.starts_with(expected), "{op:?}: {error}");
        assert_eq!(dirty.tick(), 5, "{op:?}");
    }
}

#[test]
fn faulting_step_keeps_the_last_good_list() {
    set_plan([
        (1, vec![Op::Move(LONE), Op::SetNum(LONE, 3.)]),
        (2, vec![Op::Move(ROOT), Op::SetNum(LONE, 13.)]),
    ]);
    let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
    run_both(&mut dirty, &mut reference, 2).unwrap();
    let good = bytes(dirty.presentation_ref());
    step_both(&mut dirty, &mut reference).unwrap_err();
    assert_eq!(bytes(dirty.presentation_ref()), good);
    assert_eq!(
        dirty.presentation_ref(),
        reference.presentation_ref(),
        "the PerTick engine also kept its last good list"
    );
    assert_eq!(dirty.snapshot().unwrap().entities, dirty.presentation());
}

#[test]
fn periodic_invalid_world_faults_same_tick_as_per_tick() {
    for tape in [
        vec![Op::Despawn(ROOT)],
        vec![Op::Despawn(JOINT)],
        vec![Op::Despawn(BONE)],
        vec![Op::RemoveTransform(JOINT)],
        vec![Op::RemoveTransform(CHILD), Op::Move(ROOT)],
    ] {
        set_plan([(1, vec![Op::Move(ROOT)]), (3, tape.clone())]);
        let (mut dirty, mut reference) = pair(all(), periodic());
        let mut outcome = Ok(());
        for _ in 0..6 {
            outcome = step_both(&mut dirty, &mut reference);
            if outcome.is_err() {
                break;
            }
        }
        assert_eq!(dirty.tick(), reference.tick(), "{tape:?}");
        if let Err(error) = outcome {
            assert_eq!(dirty.tick(), 4, "{tape:?}: {error}");
        }
    }
}

#[test]
fn rows_scope_pass_rebuilds_base_rows() {
    // The flip (RowLocal, XOR) and the remap (Rows, in place) are not idempotent: a
    // patched published row would flip back or remap twice.
    set_plan([
        (1, vec![Op::SetNum(LONE, 3.)]),
        (2, vec![Op::Clock(1)]),
        (3, vec![Op::Clock(2), Op::Move(LONE)]),
        (4, vec![Op::Move(TILES)]),
        (5, vec![Op::Move(LONE)]),
        (6, vec![Op::Clock(3)]),
        (7, vec![Op::SetNum(LONE, 5.), Op::Move(TILES)]),
    ]);
    let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
    for tick in 0..9 {
        step_both(&mut dirty, &mut reference).unwrap();
        let receipt = dirty.presentation_receipt();
        if [3, 4, 7].contains(&tick) {
            assert_eq!(
                receipt.last_full_reason,
                Some(FullPresentationReason::Modifier(REMAP.into())),
                "clock change at {tick}"
            );
        }
    }
    assert!(row(&dirty, LONE).sprite.as_ref().unwrap().flip_x);
    assert_eq!(
        row(&dirty, TILES).tilemap.as_ref().unwrap().tiles,
        vec![Some(3), Some(0), None, Some(2)]
    );
}

#[test]
fn row_local_modifier_sees_only_dirty_rows() {
    set_plan([(2, vec![Op::SetNum(LONE, 3.)]), (3, vec![Op::Move(CHILD)])]);
    let mut engine = build(
        Modifiers {
            record: Some(|| PresentationModifierScope::RowLocal),
            ..Modifiers::default()
        },
        PresentationMode::DirtyRows,
        ValidationPolicy::Full,
    );
    // The first steps rebuild every row (new world), then nothing changes.
    engine.advance(2, InputState::default()).unwrap();
    seen();
    engine.step(InputState::default()).unwrap();
    assert_eq!(seen()[0], (RECORD, vec![LONE.to_owned()]));
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        seen()[0],
        (RECORD, vec![CHILD.to_owned(), GRAND.to_owned()])
    );
    engine.step(InputState::default()).unwrap();
    // No dirty row: the modifier does not run (debug's full check still runs every one).
    assert_eq!(seen().len(), usize::from(cfg!(debug_assertions)));
}

#[test]
fn rows_scope_reruns_on_a_declared_change_only() {
    set_plan([(2, vec![Op::Move(LONE)]), (3, vec![Op::Clock(1)])]);
    let mut engine = build(
        Modifiers {
            record: Some(|| PresentationModifierScope::Rows {
                reads: vec![CLOCK.to_owned()],
            }),
            ..Modifiers::default()
        },
        PresentationMode::DirtyRows,
        ValidationPolicy::Full,
    );
    let rows = scene().entities.len();
    engine.advance(2, InputState::default()).unwrap();
    seen();
    let passes = engine.presentation_receipt().full_passes;
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        seen()[0],
        (RECORD, vec![LONE.to_owned()]),
        "dirty rows only"
    );
    assert_eq!(engine.presentation_receipt().full_passes, passes);
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        seen()[0].1.len(),
        rows,
        "a declared change reruns every row"
    );
    let receipt = engine.presentation_receipt();
    assert_eq!(receipt.full_passes, passes + 1);
    assert_eq!(
        receipt.last_full_reason,
        Some(FullPresentationReason::Modifier(RECORD.into()))
    );
    engine.step(InputState::default()).unwrap();
    assert_eq!(seen().len(), usize::from(cfg!(debug_assertions)));
    assert_eq!(engine.presentation_receipt().full_passes, passes + 1);
}

#[test]
fn world_scope_when_present_gate() {
    set_plan([
        (2, vec![Op::Move(LONE)]),
        (3, vec![Op::InsertMarker(TILES, 1)]),
        (4, vec![Op::Move(LONE)]),
        (5, vec![Op::RemoveMarker(TILES)]),
        (7, vec![Op::Move(LONE)]),
    ]);
    let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
    run_both(&mut dirty, &mut reference, 3).unwrap();
    let passes = dirty.presentation_receipt().full_passes;
    run_both(&mut dirty, &mut reference, 1).unwrap();
    assert_eq!(dirty.presentation_receipt().full_passes, passes + 1);
    assert!(row(&dirty, ROOT).role.ends_with("+1"));
    run_both(&mut dirty, &mut reference, 1).unwrap();
    let receipt = dirty.presentation_receipt();
    assert_eq!(receipt.full_passes, passes + 2, "every step while present");
    assert_eq!(
        receipt.last_full_reason,
        Some(FullPresentationReason::Modifier(GATED.into()))
    );
    // The removal step re-derives every row once so the gated output disappears.
    run_both(&mut dirty, &mut reference, 1).unwrap();
    assert_eq!(dirty.presentation_receipt().full_passes, passes + 3);
    assert_eq!(row(&dirty, ROOT).role, "object");
    run_both(&mut dirty, &mut reference, 3).unwrap();
    assert_eq!(dirty.presentation_receipt().full_passes, passes + 3);
}

#[test]
fn restore_replace_edit_and_discontinuity_rebuild_all_rows() {
    set_plan((1..40).map(|tick| (tick, vec![Op::Move(ROOT), Op::SetNum(LONE, tick as f32)])));
    let (mut dirty, mut reference) = pair(all(), ValidationPolicy::Full);
    run_both(&mut dirty, &mut reference, 3).unwrap();
    let reason = |engine: &Engine| engine.presentation_receipt().last_full_reason;

    let checkpoint = dirty.checkpoint().unwrap();
    dirty.restore(checkpoint.clone()).unwrap();
    reference.restore(checkpoint).unwrap();
    assert_eq!(reason(&dirty), Some(FullPresentationReason::Restore));
    assert_eq!(dirty.presentation_mode(), PresentationMode::DirtyRows);
    assert_eq!(reference.presentation_mode(), PresentationMode::PerTick);
    step_both(&mut dirty, &mut reference).unwrap();
    assert_eq!(reason(&dirty), Some(FullPresentationReason::WorldSwapped));
    run_both(&mut dirty, &mut reference, 2).unwrap();

    let clock = BTreeMap::from([(CLOCK.to_owned(), json!({"n": 2}))]);
    dirty.replace_resources(clock.clone()).unwrap();
    reference.replace_resources(clock).unwrap();
    assert_eq!(
        reason(&dirty),
        Some(FullPresentationReason::ReplaceResources)
    );
    assert_eq!(
        bytes(dirty.presentation_ref()),
        bytes(reference.presentation_ref())
    );
    run_both(&mut dirty, &mut reference, 2).unwrap();

    let edit = |world: &mut EngineWorld| world.insert(CHILD, Marker(1));
    dirty = dirty.edited_candidate(edit).unwrap();
    reference = reference.edited_candidate(edit).unwrap();
    assert_eq!(reason(&dirty), Some(FullPresentationReason::Edit));
    assert_eq!(
        bytes(dirty.presentation_ref()),
        bytes(reference.presentation_ref())
    );
    run_both(&mut dirty, &mut reference, 2).unwrap();

    let at = dirty.tick();
    PLAN.with(|slot| slot.borrow_mut().insert(at, vec![Op::Discontinuity]));
    PLAN.with(|slot| slot.borrow_mut().insert(at + 1, vec![Op::Move(ROOT)]));
    step_both(&mut dirty, &mut reference).unwrap();
    assert_eq!(reason(&dirty), Some(FullPresentationReason::Discontinuity));
    step_both(&mut dirty, &mut reference).unwrap();
    // A gated World modifier is active (the edit's marker): every step is a full pass.
    assert_eq!(
        reason(&dirty),
        Some(FullPresentationReason::Modifier(GATED.into()))
    );
}

#[test]
fn pacing_patterns_are_hash_identical() {
    // A busy tape: hierarchy, joints, bones, modifiers, gates and structural changes.
    let mut plan: BTreeMap<u64, Vec<Op>> = BTreeMap::new();
    for tick in 0..240u64 {
        let ops = plan.entry(tick).or_default();
        ops.push(Op::Move(if tick % 2 == 0 { ROOT } else { JOINT }));
        if tick % 3 == 0 {
            ops.push(Op::Move(BONE));
        }
        if tick % 5 == 0 {
            ops.push(Op::SetNum(LONE, (tick % 7) as f32));
        }
        if tick % 11 == 0 {
            ops.push(Op::Clock((tick % 4) as u32));
        }
        match tick % 60 {
            10 => ops.push(Op::InsertMarker(TILES, 2)),
            25 => ops.push(Op::RemoveMarker(TILES)),
            30 => ops.push(Op::Spawn(NEW, Some(GRAND))),
            40 => ops.push(Op::Reparent(NEW, Some(LONE))),
            50 => ops.push(Op::Despawn(NEW)),
            _ => {}
        }
    }
    let mut seed = 0x5eed_u64;
    let mut random = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % 9
    };
    let patterns: Vec<(&str, Vec<u64>)> = vec![
        ("1", vec![1; 40]),
        ("2", vec![2; 20]),
        ("3", vec![3; 14]),
        ("4", vec![4; 10]),
        ("0,1,0,2", [0, 1, 0, 2].repeat(10)),
        ("random 0..=8", (0..40).map(|_| random()).collect()),
    ];
    for (name, frames) in patterns {
        set_plan(plan.clone());
        let (mut dirty, mut reference) = pair(all(), periodic());
        for ticks in frames {
            for _ in 0..ticks {
                dirty.step(InputState::default()).unwrap();
                reference.step(InputState::default()).unwrap();
            }
            // The frame reads after its ticks (none on a zero-tick frame).
            assert_eq!(
                canonical_hash(&dirty.presentation_ref()).unwrap(),
                canonical_hash(&reference.presentation_ref()).unwrap(),
                "pattern {name} at tick {}",
                reference.tick()
            );
        }
    }
}

#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "the divergence check exists only with debug assertions"
)]
fn debug_divergence_check_catches_a_missed_dependency() {
    set_plan([(2, vec![Op::Move(ROOT)])]);
    let mut engine = build(all(), PresentationMode::DirtyRows, ValidationPolicy::Full);
    engine.presentation.suppress_dirty = Some(GRAND.into());
    engine.advance(2, InputState::default()).unwrap();
    let good = bytes(engine.presentation_ref());
    let error = engine.step(InputState::default()).unwrap_err();
    assert_eq!(error, format!("presentation cache divergence: {GRAND}"));
    assert_eq!(bytes(engine.presentation_ref()), good);
    assert!(engine.step(InputState::default()).is_err(), "quarantined");
}

#[test]
fn scopes_change_no_catalog_hash_or_identity() {
    let mut legacy = builder(Modifiers::default());
    legacy.add_presentation_modifier(FLIP, flip).unwrap();
    legacy.add_presentation_modifier(REMAP, remap).unwrap();
    let scoped = builder(Modifiers {
        flip: true,
        remap: true,
        ..Modifiers::default()
    });
    let legacy = legacy.build(scene(), 5).unwrap();
    let mut scoped = scoped.build(scene(), 5).unwrap();
    assert_eq!(legacy.catalog_hash(), scoped.catalog_hash());
    assert_eq!(legacy.catalog(), scoped.catalog());
    scoped.set_presentation_mode(PresentationMode::PerTick);
    assert_eq!(legacy.catalog_hash(), scoped.catalog_hash());
    assert_eq!(legacy.checkpoint().unwrap(), scoped.checkpoint().unwrap());
    assert_eq!(
        legacy.snapshot().unwrap().state_hash,
        scoped.snapshot().unwrap().state_hash
    );
    let mut builder = builder(Modifiers::default());
    assert!(
        builder
            .add_scoped_presentation_modifier(
                GATED,
                PresentationModifierScope::World {
                    when_present: Some("test.unregistered@1".into())
                },
                gated,
            )
            .is_err()
    );
    assert!(
        builder
            .add_scoped_presentation_modifier(
                REMAP,
                PresentationModifierScope::Rows {
                    reads: vec!["test.unregistered@1".into()]
                },
                remap,
            )
            .is_err()
    );
}

fn assert_render_entities_bit_exact(actual: &[RenderEntity], expected: &[RenderEntity]) {
    assert_eq!(actual.len(), expected.len());
    for (idx, (a, b)) in actual.iter().zip(expected.iter()).enumerate() {
        assert_eq!(a.id, b.id, "id mismatch at {idx}");
        assert_eq!(
            a.translation.map(f32::to_bits),
            b.translation.map(f32::to_bits),
            "translation bits mismatch at {idx}"
        );
        assert_eq!(
            a.rotation.map(f32::to_bits),
            b.rotation.map(f32::to_bits),
            "rotation bits mismatch at {idx}"
        );
        assert_eq!(
            a.scale.map(f32::to_bits),
            b.scale.map(f32::to_bits),
            "scale bits mismatch at {idx}"
        );
        assert_eq!(
            a.color.map(f32::to_bits),
            b.color.map(f32::to_bits),
            "color bits mismatch at {idx}"
        );
        assert_eq!(
            a.world_matrix.map(|m| m.map(|c| c.map(f32::to_bits))),
            b.world_matrix.map(|m| m.map(|c| c.map(f32::to_bits))),
            "world_matrix bits mismatch at {idx}"
        );
        assert_eq!(a, b, "RenderEntity mismatch at {idx}");
    }
}

#[test]
fn parallel_dirty_row_extraction_matches_per_tick_bit_for_bit_at_scale() {
    // 1. Flat 1,024-entity world exercising parallel `try_compute_direct_flat`
    //    (mixed transform-only patches + full Shape rebuilds) and `base_presentation_rows`.
    let flat_scene = Scene {
        schema_version: 1,
        id: "e1000000-0000-4000-8000-ffffffffffff".into(),
        label: "Parallel flat presentation".into(),
        entities: (0..1_024usize)
            .map(|i| {
                (
                    format!("e1000000-0000-4000-8000-{i:012}"),
                    EntityDef {
                        label: format!("Flat {i}"),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                engine_model::TRANSFORM.into(),
                                json!(Transform {
                                    translation: [i as f32 * 0.5, -(i as f32) * 0.25, 0.0],
                                    rotation: [0.0, 0.0, 0.0, 1.0],
                                    scale: [1.0, 1.0, 1.0],
                                }),
                            ),
                            (
                                engine_model::SHAPE.into(),
                                json!({"kind": "box", "color": [0.25, 0.5, 0.75]}),
                            ),
                        ]),
                    },
                )
            })
            .collect(),
    };

    let mut flat_builder = EngineBuilder::new();
    flat_builder
        .add_system(SystemDescriptor::new("move_horde"), |world, tick| {
            let step = (tick.tick + 1) as f32;
            let ids = world.ids();
            for (idx, id) in ids.iter().enumerate() {
                if let Some(t) = world.get_mut::<Transform>(id) {
                    t.translation[0] += 0.125 * step;
                    t.translation[1] -= 0.0625;
                    if idx % 3 == 0 {
                        let q = Quat::from_rotation_z(0.1 * step);
                        t.rotation = q.to_array();
                        t.scale = [1.25, 0.75, 1.0];
                    }
                }
                if idx % 16 == 0
                    && let Some(shape) = world.get_mut::<Shape>(id)
                {
                    shape.color[0] = ((step * 0.1) % 1.0).min(1.0);
                }
            }
            Ok(())
        })
        .unwrap();

    let mut dirty = flat_builder.clone().build(flat_scene.clone(), 9).unwrap();
    let mut reference = flat_builder.build(flat_scene, 9).unwrap();
    dirty.set_presentation_mode(PresentationMode::DirtyRows);
    reference.set_presentation_mode(PresentationMode::PerTick);

    for step_idx in 0..4 {
        dirty.step(InputState::default()).unwrap();
        reference.step(InputState::default()).unwrap();
        assert_render_entities_bit_exact(dirty.presentation_ref(), reference.presentation_ref());
        let receipt = dirty.presentation_receipt();
        assert_eq!(receipt.dirty_rows_last_step, 1_024);
        if step_idx == 0 {
            assert_eq!(receipt.full_rebuilt_last_step, 1_024);
            assert_eq!(receipt.transform_patched_last_step, 0);
        } else {
            assert_eq!(receipt.full_rebuilt_last_step, 64);
            assert_eq!(receipt.transform_patched_last_step, 960);
        }
    }

    // 2. Hierarchical 1,024-entity world (512 parents + 512 children) exercising
    //    parallel `compute` zero-clone fast path.
    let mut hier_entities = BTreeMap::new();
    for i in 0..512usize {
        let parent_id = format!("e2000000-0000-4000-8000-{i:012}");
        let child_id = format!("e2000000-0000-4000-8000-{:012}", i + 512);
        hier_entities.insert(
            parent_id.clone(),
            EntityDef {
                label: format!("Parent {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [i as f32, 0.0, 0.0],
                            ..Transform::default()
                        }),
                    ),
                    (
                        engine_model::SHAPE.into(),
                        json!({"kind": "sphere", "color": [0.3, 0.6, 0.9]}),
                    ),
                ]),
            },
        );
        hier_entities.insert(
            child_id,
            EntityDef {
                label: format!("Child {i}"),
                parent: Some(parent_id),
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 2.0, 0.0],
                            ..Transform::default()
                        }),
                    ),
                    (
                        engine_model::SHAPE.into(),
                        json!({"kind": "box", "color": [0.8, 0.4, 0.2]}),
                    ),
                ]),
            },
        );
    }
    let hier_scene = Scene {
        schema_version: 1,
        id: "e2000000-0000-4000-8000-ffffffffffff".into(),
        label: "Parallel hierarchical presentation".into(),
        entities: hier_entities,
    };
    let mut hier_builder = EngineBuilder::new();
    hier_builder
        .add_system(SystemDescriptor::new("move_parents"), |world, tick| {
            let step = (tick.tick + 1) as f32;
            for i in 0..512usize {
                let id = format!("e2000000-0000-4000-8000-{i:012}");
                if let Some(t) = world.get_mut::<Transform>(&id) {
                    t.translation[0] += 0.25;
                    t.rotation = Quat::from_rotation_y(0.05 * step).to_array();
                }
            }
            Ok(())
        })
        .unwrap();
    let mut hier_dirty = hier_builder.clone().build(hier_scene.clone(), 13).unwrap();
    let mut hier_ref = hier_builder.build(hier_scene, 13).unwrap();
    hier_dirty.set_presentation_mode(PresentationMode::DirtyRows);
    hier_ref.set_presentation_mode(PresentationMode::PerTick);

    for _ in 0..3 {
        hier_dirty.step(InputState::default()).unwrap();
        hier_ref.step(InputState::default()).unwrap();
        assert_render_entities_bit_exact(
            hier_dirty.presentation_ref(),
            hier_ref.presentation_ref(),
        );
        assert_eq!(
            hier_dirty.presentation_receipt().dirty_rows_last_step,
            1_024
        );
    }
}

#[test]
fn wave40_deep_hierarchy_invalidation_walk_reparent_and_children_into_zero_realloc() {
    // 24-level chain (> 16 stack threshold) + 4 branching children off the root so both
    // deep-walk scratch (`walk_chain`, `walk_seen`) and subtree invalidation scratch
    // (`invalidate_pending`, `invalidate_seen`) are exercised on every tick.
    const DEPTH: usize = 24;
    let chain_ids: Vec<String> = (0..DEPTH)
        .map(|i| format!("f4000000-0000-4000-8000-{i:012}"))
        .collect();
    let branch_ids: Vec<String> = (0..4)
        .map(|i| format!("f4000000-0000-4000-8000-00000001{i:04}"))
        .collect();
    let alt_parent = "f4000000-0000-4000-8000-000000090001".to_owned();

    let mut entities = BTreeMap::new();
    for (idx, id) in chain_ids.iter().enumerate() {
        entities.insert(
            id.clone(),
            EntityDef {
                label: format!("Chain {idx}"),
                parent: (idx > 0).then(|| chain_ids[idx - 1].clone()),
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [1.0, 0.5, -0.25],
                            rotation: Quat::from_rotation_y(0.05).to_array(),
                            scale: [1.0, 1.0, 1.0],
                        }),
                    ),
                    (
                        engine_model::SHAPE.into(),
                        json!({"kind": "box", "color": [0.3, 0.6, 0.9]}),
                    ),
                ]),
            },
        );
    }
    for (idx, id) in branch_ids.iter().enumerate() {
        entities.insert(
            id.clone(),
            EntityDef {
                label: format!("Branch {idx}"),
                parent: Some(chain_ids[0].clone()),
                components: BTreeMap::from([(
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0.0, (idx + 1) as f32, 0.0],
                        ..Transform::default()
                    }),
                )]),
            },
        );
    }
    entities.insert(
        alt_parent.clone(),
        EntityDef {
            label: "AltParent".into(),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [10.0, -5.0, 2.0],
                    ..Transform::default()
                }),
            )]),
        },
    );

    let scene = Scene {
        schema_version: 1,
        id: "f4000000-0000-4000-8000-ffffffffffff".into(),
        label: "Wave 40 Deep Hierarchy".into(),
        entities,
    };

    const ROOT_ID: &str = "f4000000-0000-4000-8000-000000000000";
    const LEAF_ID: &str = "f4000000-0000-4000-8000-000000000023";
    const REPARENT_TARGET: &str = "f4000000-0000-4000-8000-000000010000";
    const ALT_PARENT: &str = "f4000000-0000-4000-8000-000000090001";
    const SPAWNED_ID: &str = "f4000000-0000-4000-8000-000000099999";

    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("move_deep_root"), |world, tick| {
            if let Some(t) = world.get_mut::<Transform>(ROOT_ID) {
                t.translation[0] = 1.0 + (tick.tick + 1) as f32 * 0.25;
            }
            Ok(())
        })
        .unwrap();

    let mut dirty = builder.clone().build(scene.clone(), 40).unwrap();
    let mut reference = builder.build(scene, 40).unwrap();
    dirty.set_presentation_mode(PresentationMode::DirtyRows);
    reference.set_presentation_mode(PresentationMode::PerTick);

    // Warm hierarchy scratch buffers once (invalidation + 24-deep walk + children_into).
    dirty.step(InputState::default()).unwrap();
    reference.step(InputState::default()).unwrap();
    assert_render_entities_bit_exact(dirty.presentation_ref(), reference.presentation_ref());
    let _ = dirty.world().world_matrix(LEAF_ID).unwrap();

    let mut kids_buf = Vec::new();
    dirty.world().children_into(ROOT_ID, &mut kids_buf);
    assert_eq!(kids_buf, dirty.world().children(ROOT_ID));
    assert_eq!(kids_buf.len(), 5);

    let scratch_before = dirty.world().hierarchy_scratch_metrics();
    let kids_ptr = kids_buf.as_ptr();
    let kids_cap = kids_buf.capacity();
    let kid0_ptr = kids_buf[0].as_ptr();
    let kid0_cap = kids_buf[0].capacity();

    // Steady-state ticks: zero reallocations across invalidation, 24-deep walks, and children_into.
    for _ in 0..8 {
        dirty.step(InputState::default()).unwrap();
        reference.step(InputState::default()).unwrap();
        assert_render_entities_bit_exact(dirty.presentation_ref(), reference.presentation_ref());

        let m_dirty = dirty.world().world_matrix(LEAF_ID).unwrap();
        let m_ref = reference.world().world_matrix(LEAF_ID).unwrap();
        assert_eq!(
            m_dirty.to_cols_array().map(f32::to_bits),
            m_ref.to_cols_array().map(f32::to_bits)
        );

        dirty.world().children_into(ROOT_ID, &mut kids_buf);
        assert_eq!(kids_buf, dirty.world().children(ROOT_ID));
        assert_eq!(kids_buf.as_ptr(), kids_ptr);
        assert_eq!(kids_buf.capacity(), kids_cap);
        assert_eq!(kids_buf[0].as_ptr(), kid0_ptr);
        assert_eq!(kids_buf[0].capacity(), kid0_cap);
        assert_eq!(dirty.world().hierarchy_scratch_metrics(), scratch_before);
    }

    // Reparenting + spawn/despawn keep DirtyRows and PerTick bit-exact and invalidate cleanly.
    let mut reparent_builder = EngineBuilder::new();
    reparent_builder
        .add_system(
            SystemDescriptor::new("reparent_and_spawn"),
            |world, tick| {
                match tick.tick {
                    0 => {
                        world.set_parent(REPARENT_TARGET, Some(ALT_PARENT))?;
                    }
                    1 => {
                        if let Some(t) = world.get_mut::<Transform>(ALT_PARENT) {
                            t.translation[1] += 3.0;
                        }
                        world.spawn(
                            SPAWNED_ID,
                            EntityDef {
                                label: "SpawnedChild".into(),
                                parent: Some(ALT_PARENT.into()),
                                components: BTreeMap::from([(
                                    engine_model::TRANSFORM.into(),
                                    json!(Transform {
                                        translation: [0.0, 1.0, 0.0],
                                        ..Transform::default()
                                    }),
                                )]),
                            },
                        )?;
                    }
                    2 => {
                        world.despawn(SPAWNED_ID)?;
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();
    let reparent_scene = dirty.world().scene().unwrap();
    let mut rp_dirty = reparent_builder
        .clone()
        .build(reparent_scene.clone(), 41)
        .unwrap();
    let mut rp_ref = reparent_builder.build(reparent_scene, 41).unwrap();
    rp_dirty.set_presentation_mode(PresentationMode::DirtyRows);
    rp_ref.set_presentation_mode(PresentationMode::PerTick);
    for _ in 0..4 {
        rp_dirty.step(InputState::default()).unwrap();
        rp_ref.step(InputState::default()).unwrap();
        assert_render_entities_bit_exact(rp_dirty.presentation_ref(), rp_ref.presentation_ref());
        assert_eq!(
            rp_dirty
                .world()
                .world_matrix(REPARENT_TARGET)
                .unwrap()
                .to_cols_array()
                .map(f32::to_bits),
            rp_ref
                .world()
                .world_matrix(REPARENT_TARGET)
                .unwrap()
                .to_cols_array()
                .map(f32::to_bits)
        );
    }
}

#[test]
fn wave40_hierarchical_dirty_row_presentation_and_scene_codecs_zero_realloc() {
    let mut entities = BTreeMap::new();
    const BRANCHES: usize = 24;
    for i in 0..BRANCHES {
        let parent_id = format!("f4010000-0000-4000-8000-00000001{i:04}");
        let child_id = format!("f4010000-0000-4000-8000-00000002{i:04}");
        let grand_id = format!("f4010000-0000-4000-8000-00000003{i:04}");
        entities.insert(
            parent_id.clone(),
            EntityDef {
                label: format!("P{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [i as f32, 0.0, 0.0],
                            ..Transform::default()
                        }),
                    ),
                    (
                        engine_model::SHAPE.into(),
                        json!({"kind": "box", "color": [0.2, 0.5, 0.8]}),
                    ),
                ]),
            },
        );
        entities.insert(
            child_id.clone(),
            EntityDef {
                label: format!("C{i}"),
                parent: Some(parent_id),
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 1.5, 0.0],
                            ..Transform::default()
                        }),
                    ),
                    (
                        engine_model::SHAPE.into(),
                        json!({"kind": "sphere", "color": [0.8, 0.4, 0.2]}),
                    ),
                ]),
            },
        );
        entities.insert(
            grand_id,
            EntityDef {
                label: format!("G{i}"),
                parent: Some(child_id),
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 0.0, 2.0],
                            ..Transform::default()
                        }),
                    ),
                    (
                        engine_model::SHAPE.into(),
                        json!({"kind": "box", "color": [0.4, 0.8, 0.3]}),
                    ),
                ]),
            },
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: "f4010000-0000-4000-8000-ffffffffffff".into(),
        label: "Wave 40 Steady Hierarchical Presentation".into(),
        entities,
    };
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("animate_branches"), |world, tick| {
            let step = (tick.tick + 1) as f32;
            for i in 0..BRANCHES {
                let parent_id = format!("f4010000-0000-4000-8000-00000001{i:04}");
                if let Some(t) = world.get_mut::<Transform>(&parent_id) {
                    t.translation[1] = step * 0.1 + i as f32 * 0.01;
                    t.rotation = Quat::from_rotation_y(step * 0.05).to_array();
                }
            }
            Ok(())
        })
        .unwrap();

    let mut dirty = builder.clone().build(scene.clone(), 42).unwrap();
    let mut reference = builder.build(scene, 42).unwrap();
    dirty.set_presentation_mode(PresentationMode::DirtyRows);
    reference.set_presentation_mode(PresentationMode::PerTick);

    // Step 0 settles build-time structural marks; step 1 warms PresentationScratch on the
    // steady-state hierarchical CSR path.
    for _ in 0..2 {
        dirty.step(InputState::default()).unwrap();
        reference.step(InputState::default()).unwrap();
        assert_render_entities_bit_exact(dirty.presentation_ref(), reference.presentation_ref());
    }
    assert_eq!(
        dirty.presentation_receipt().dirty_rows_last_step,
        BRANCHES * 3
    );
    assert_eq!(
        dirty.presentation_receipt().transform_patched_last_step,
        BRANCHES * 3
    );
    assert_eq!(dirty.presentation_receipt().full_rebuilt_last_step, 0);

    dirty.world().check_component_projection().unwrap();
    let warm_scene = dirty.world().scene().unwrap();
    assert_eq!(warm_scene.entities.len(), BRANCHES * 3);

    let pres_metrics = dirty.presentation.scratch_metrics();
    let codecs_metrics = dirty.world().scene_codecs_scratch_metrics();

    for _ in 0..6 {
        dirty.step(InputState::default()).unwrap();
        reference.step(InputState::default()).unwrap();
        assert_render_entities_bit_exact(dirty.presentation_ref(), reference.presentation_ref());
        assert_eq!(
            dirty.presentation_receipt().transform_patched_last_step,
            BRANCHES * 3
        );
        assert_eq!(dirty.presentation_receipt().full_rebuilt_last_step, 0);
        assert_eq!(
            dirty.presentation.scratch_metrics(),
            pres_metrics,
            "PresentationScratch reallocated during steady-state hierarchical tick"
        );

        dirty.world().check_component_projection().unwrap();
        let projected = dirty.world().scene().unwrap();
        assert_eq!(projected.entities.len(), BRANCHES * 3);
        assert_eq!(
            dirty.world().scene_codecs_scratch_metrics(),
            codecs_metrics,
            "SceneCodecsScratch reallocated during steady-state projection"
        );
    }
}

fn assert_hot_soa_matches_materialized(engine: &Engine) {
    let mats = engine.presentation_hot_world_matrices();
    let trs = engine.presentation_hot_trs();
    let active = engine.presentation_hot_active();
    let published = engine.presentation_ref();
    assert_eq!(mats.len(), published.len());
    assert_eq!(trs.len(), published.len());
    assert_eq!(active.len(), published.len());
    for (i, row) in published.iter().enumerate() {
        assert_eq!(trs[i].translation, row.translation, "trs.translation[{i}]");
        assert_eq!(trs[i].rotation, row.rotation, "trs.rotation[{i}]");
        assert_eq!(trs[i].scale, row.scale, "trs.scale[{i}]");
        assert_eq!(active[i], row.active, "active[{i}]");
        if let Some(m) = row.world_matrix {
            let expected = [
                m[0][0], m[0][1], m[0][2], m[0][3], m[1][0], m[1][1], m[1][2], m[1][3], m[2][0],
                m[2][1], m[2][2], m[2][3], m[3][0], m[3][1], m[3][2], m[3][3],
            ];
            assert_eq!(mats[i], expected, "world_matrix[{i}]");
        }
    }
}

#[test]
fn hot_soa_updates_lazily_and_matches_materialized_across_ticks_hierarchy_structural_and_restore() {
    const ROOT: &str = "f1000000-0000-4000-8000-000000000001";
    const CHILD: &str = "f1000000-0000-4000-8000-000000000002";
    const FREE_A: &str = "f1000000-0000-4000-8000-000000000003";
    const SPAWNED: &str = "f1000000-0000-4000-8000-000000000004";

    let scene = Scene {
        schema_version: 1,
        id: "f1000000-0000-4000-8000-000000000000".into(),
        label: "Hot/Cold SoA lazy materialization parity".into(),
        entities: BTreeMap::from([
            (
                ROOT.into(),
                EntityDef {
                    label: "root".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        (
                            "engine.shape@1".into(),
                            json!({"kind":"box","color":[0.2,0.5,0.9]}),
                        ),
                    ]),
                },
            ),
            (
                CHILD.into(),
                EntityDef {
                    label: "child".into(),
                    parent: Some(ROOT.into()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [1.0, 2.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.presentation@1".into(),
                            json!({"role":"object","active":false}),
                        ),
                    ]),
                },
            ),
            (
                FREE_A.into(),
                EntityDef {
                    label: "free_a".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform::default()),
                    )]),
                },
            ),
        ]),
    };

    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("drive"), |world, ctx| {
            let t = ctx.tick as f32 * 0.25;
            if let Some(root) = world.get_mut::<Transform>(ROOT) {
                root.translation[0] = t;
            }
            if let Some(free) = world.get_mut::<Transform>(FREE_A) {
                free.translation[1] = t * 2.0;
            }
            if ctx.tick == 6 {
                world.spawn(
                    SPAWNED,
                    EntityDef {
                        label: "spawned".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                json!(Transform {
                                    translation: [9.0, 8.0, 7.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                "engine.presentation@1".into(),
                                json!({"role":"object","active":true}),
                            ),
                        ]),
                    },
                )?;
            } else if ctx.tick == 8 {
                world.despawn(FREE_A)?;
            }
            Ok(())
        })
        .unwrap();

    let mut dirty = builder.clone().build(scene.clone(), 9).unwrap();
    let mut reference = builder.build(scene, 9).unwrap();
    dirty.set_presentation_mode(PresentationMode::DirtyRows);
    reference.set_presentation_mode(PresentationMode::PerTick);

    // Step 5 ticks WITHOUT calling `presentation_ref()` on `dirty`:
    // cold `RenderEntity` buffer must remain unmaterialized while hot SoA stays live.
    let mut ring = FastSnapshotRing::new(8);
    for _ in 0..5 {
        dirty.step(InputState::default()).unwrap();
        reference.step(InputState::default()).unwrap();
        ring.capture(&dirty).unwrap();
    }
    assert!(
        !dirty.presentation.is_materialized(),
        "DirtyRows must stay lazily unmaterialized until presentation_ref() is requested"
    );
    assert!(
        dirty.presentation.pending_hot_sync_len() >= 2,
        "Expected pending hot transform sync entries across unmaterialized ticks"
    );
    // Hot SoA getters already reflect tick 5 before materializing &[RenderEntity].
    assert_eq!(dirty.presentation_hot_active(), &[true, false, true]);
    assert_eq!(dirty.presentation_hot_trs()[0].translation[0], 1.0);
    assert_eq!(dirty.presentation_hot_trs()[1].translation[0], 2.0);
    assert_eq!(dirty.presentation_hot_world_matrices()[1][12], 2.0);

    // First `presentation_ref()` materializes lazily and matches `PerTick` bit-for-bit.
    assert_render_entities_bit_exact(dirty.presentation_ref(), reference.presentation_ref());
    assert!(dirty.presentation.is_materialized());
    assert_hot_soa_matches_materialized(&dirty);
    assert_hot_soa_matches_materialized(&reference);

    // Structural spawn (tick 6) and despawn (tick 8) keep hot SoA locked with StructuralPatch.
    for _ in 5..10 {
        dirty.step(InputState::default()).unwrap();
        reference.step(InputState::default()).unwrap();
        assert_render_entities_bit_exact(dirty.presentation_ref(), reference.presentation_ref());
        assert_hot_soa_matches_materialized(&dirty);
    }

    // FastSnapshot restore preserves exact hot/cold parity.
    let rewind_tick = ring.latest().unwrap().tick() - 2;
    ring.restore_tick(&mut dirty, rewind_tick).unwrap();
    assert_hot_soa_matches_materialized(&dirty);

    // Disabled mode clears hot SoA arrays cleanly.
    dirty.set_presentation_mode(PresentationMode::Disabled);
    assert!(dirty.presentation_hot_world_matrices().is_empty());
    assert!(dirty.presentation_hot_trs().is_empty());
    assert!(dirty.presentation_hot_active().is_empty());
    assert!(dirty.presentation_ref().is_empty());
}
