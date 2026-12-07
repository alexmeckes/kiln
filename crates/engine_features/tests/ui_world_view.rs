//! The live typed adapter must have the same observations and rejection scope
//! as the public Scene adapter, without retaining data between queries.
use engine_core::{Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const ROOT: &str = "82000000-0000-4000-8000-000000000001";
const STICK: &str = "82000000-0000-4000-8000-000000000002";
const HOLD: &str = "82000000-0000-4000-8000-000000000003";
const BUTTON: &str = "82000000-0000-4000-8000-000000000004";
const LEGACY: &str = "82000000-0000-4000-8000-000000000005";

fn fixture() -> Scene {
    serde_json::from_value(json!({
        "schema_version":1,"id":"82000000-0000-4000-8000-000000000000","label":"UI adapters",
        "entities":{
            ROOT:{"label":"Root","parent":null,"components":{
                UI:{"kind":"panel","rect":[12,62,176,255.59999084472656]},
                UI_STATE:{"text":"Bound root","visible":true},
                UI_LAYOUT:{"direction":"column","width":{"kind":"percent","value":55},"height":{"kind":"percent","value":45},"padding":[7.25,11,9,13],"gap":3.5,"align":"stretch","overflow":"scroll"}
            }},
            STICK:{"label":"Stick","parent":null,"components":{
                UI:{"kind":"panel","rect":[0,0,88,128]},
                UI_LAYOUT:{"parent":ROOT,"order":1},
                UI_CONTROL:{"kind":"stick","x_action":"move_x","y_action":"move_z","x_scale":0.75,"y_scale":-1,"deadzone":0.2}
            }},
            HOLD:{"label":"Hold","parent":null,"components":{
                UI:{"kind":"button","text":"Jump","rect":[0,0,88,48]},
                UI_LAYOUT:{"parent":ROOT,"order":2},
                UI_CONTROL:{"kind":"hold","action":"jump","value":0.8}
            }},
            BUTTON:{"label":"Button","parent":null,"components":{
                UI:{"kind":"button","text":"Menu","rect":[0,0,88,32],"action":"menu"},
                UI_LAYOUT:{"parent":ROOT,"order":3}
            }},
            LEGACY:{"label":"Legacy","parent":null,"components":{
                UI:{"kind":"text","rect":[7.5,5.25,320,24],"anchor":"bottom_right","fit_viewport":true}
            }}
        }
    })).unwrap()
}

fn sample(values: &[(&str, [f32; 2])]) -> UiInputSample {
    UiInputSample {
        controls: values
            .iter()
            .map(|(id, value)| UiControlSample {
                entity: (*id).into(),
                value: *value,
            })
            .collect(),
    }
}

fn request(viewport: [f32; 2], scroll: [f32; 2]) -> UiLayoutRequest {
    UiLayoutRequest {
        device: None,
        viewport,
        scroll: BTreeMap::from([(ROOT.into(), scroll)]),
    }
}

fn assert_equal_views(world: &EngineWorld) {
    let scene = ui_scene(world).unwrap();
    for viewport in [[1280., 800.], [320., 568.], [479.75, 221.125], [1., 1.]] {
        for scroll in [[0., 0.], [0., 31.25], [9000., 9000.]] {
            let request = request(viewport, scroll);
            let mut authored = resolve_ui_layout(&scene, &request);
            let typed = resolve_world_ui_layout(world, &request);
            if let (Ok(authored), Ok(typed)) = (&mut authored, &typed) {
                // A Scene has no incarnation history. Verify both provenance
                // contracts before comparing the complete reports with the
                // expected live generations (including UUID reuse/restore).
                let initial_lifetimes = scene
                    .entities
                    .iter()
                    .filter(|(_, entity)| entity.components.contains_key(UI))
                    .map(|(id, _)| (id.clone(), 0))
                    .collect::<BTreeMap<_, _>>();
                let live_lifetimes = world
                    .query::<UiElement>()
                    .into_iter()
                    .map(|id| {
                        let generation = world.entity_generation(&id).unwrap();
                        (id, generation)
                    })
                    .collect::<BTreeMap<_, _>>();
                assert_eq!(authored.routing.lifetimes, initial_lifetimes);
                assert_eq!(typed.routing.lifetimes, live_lifetimes);
                authored.routing.lifetimes = live_lifetimes;
            }
            assert_eq!(typed, authored);
            // This is also the native/Wasm wire's promoted-f32 representation.
            assert_eq!(
                serde_json::to_value(typed).unwrap(),
                serde_json::to_value(authored).unwrap()
            );
        }
    }
    for sample in [
        UiInputSample::default(),
        sample(&[(STICK, [0.37, 0.82]), (HOLD, [0.625, 0.])]),
        sample(&[(STICK, [0.1, 0.1])]),
        sample(&[(HOLD, [1., 0.]), (HOLD, [1., 0.])]),
        sample(&[(LEGACY, [1., 0.])]),
        sample(&[("missing", [1., 0.])]),
        sample(&[(HOLD, [f32::NAN, 0.])]),
        sample(&[(HOLD, [1., 0.]); 11]),
    ] {
        assert_eq!(
            map_world_ui_input(world, &sample),
            map_ui_input(&scene, &sample)
        );
    }
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder
}

fn assert_immutable_queries(engine: &Engine) {
    let before = engine.checkpoint().unwrap();
    assert_equal_views(engine.world());
    assert_eq!(engine.checkpoint().unwrap(), before);
}

fn edit_live_ui(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // Observe several edits within ONE tick; no timestamp can substitute for
    // the current immutable borrow, including when the same UUID is reused.
    world.get_mut::<UiState>(ROOT).unwrap().visible = false;
    assert_equal_views(world);
    world.get_mut::<UiState>(ROOT).unwrap().visible = true;
    world.get_mut::<UiLayout>(ROOT).unwrap().gap = 3.5 + context.tick as f32;
    world.get_mut::<UiLayout>(HOLD).unwrap().order = -1;
    world.get_mut::<UiElement>(HOLD).unwrap().text = format!("Tick {}", context.tick);
    *world.get_mut::<UiControl>(HOLD).unwrap() = UiControl::Hold {
        action: "jump_changed".into(),
        value: -0.75,
    };
    assert_equal_views(world);
    let previous_generation = world.entity_generation(LEGACY).unwrap();
    world.despawn(LEGACY)?;
    assert_equal_views(world);
    let replacement: EntityDef = serde_json::from_value(json!({
        "label":"Replacement","parent":null,"components":{
            UI:{"kind":"panel","rect":[4,8,64,42],"anchor":"center"},
            UI_LAYOUT:{"order":-5}
        }
    }))
    .unwrap();
    world.spawn(LEGACY, replacement)?;
    assert!(world.entity_generation(LEGACY).unwrap() > previous_generation);
    assert_equal_views(world);
    Ok(())
}

#[test]
fn typed_and_scene_queries_match_exactly_across_edits_uuid_reuse_and_restore() {
    let mut builder = builder();
    builder
        .add_system(SystemDescriptor::new("test.edit_ui"), edit_live_ui)
        .unwrap();
    let mut engine = builder.build(fixture(), 17).unwrap();
    assert_immutable_queries(&engine);
    engine.step(InputState::default()).unwrap();
    let saved = engine.checkpoint().unwrap();
    engine.step(InputState::default()).unwrap();
    let continued = engine.snapshot().unwrap();
    assert_immutable_queries(&engine);
    engine.restore(saved).unwrap();
    assert_immutable_queries(&engine);
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.snapshot().unwrap(), continued);
    assert_immutable_queries(&engine);

    // A second owner at the same tick has independent geometry and visibility.
    let mut scene = fixture();
    scene
        .entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .get_mut(UI_STATE)
        .unwrap()["visible"] = json!(false);
    let other = self::builder().build(scene, 17).unwrap();
    assert_immutable_queries(&other);
    assert_ne!(
        resolve_world_ui_layout(engine.world(), &request([320., 568.], [0., 0.])).unwrap(),
        resolve_world_ui_layout(other.world(), &request([320., 568.], [0., 0.])).unwrap(),
    );
}

fn inspect_invalid_intermediate_values(
    world: &mut EngineWorld,
    _: &TickContext,
) -> Result<(), String> {
    // Trusted callbacks can temporarily write invalid typed data. The previous
    // JSON path rejected nonfinite fields during decoding, even fields unused
    // by the particular query. Preserve those errors, without globalizing the
    // mapper's existing sampled-control/ancestor validation scope.
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let original = world.get::<UiElement>(ROOT).unwrap().font_size;
        world.get_mut::<UiElement>(ROOT).unwrap().font_size = invalid;
        assert_equal_views(world);
        world.get_mut::<UiElement>(ROOT).unwrap().font_size = original;

        let original = world.get::<UiLayout>(ROOT).unwrap().gap;
        world.get_mut::<UiLayout>(ROOT).unwrap().gap = invalid;
        assert_equal_views(world);
        world.get_mut::<UiLayout>(ROOT).unwrap().gap = original;

        let original = world.get::<UiControl>(HOLD).unwrap().clone();
        *world.get_mut::<UiControl>(HOLD).unwrap() = UiControl::Hold {
            action: "jump".into(),
            value: invalid,
        };
        assert_equal_views(world);
        *world.get_mut::<UiControl>(HOLD).unwrap() = original;
    }
    world.get_mut::<UiLayout>(ROOT).unwrap().min_size = [40000., 0.];
    assert_equal_views(world);
    world.get_mut::<UiLayout>(ROOT).unwrap().min_size = [0., 0.];
    world.get_mut::<UiState>(ROOT).unwrap().text = "x".repeat(8193);
    assert_equal_views(world);
    world.get_mut::<UiState>(ROOT).unwrap().text = "Restored".into();
    Ok(())
}

#[test]
fn invalid_intermediate_data_keeps_error_text_order_and_query_scope() {
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("test.invalid_ui"),
            inspect_invalid_intermediate_values,
        )
        .unwrap();
    let mut engine = builder.build(fixture(), 17).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_immutable_queries(&engine);
}

#[test]
fn authored_layout_checks_declarations_outside_the_ui_membership() {
    let mut scene = fixture();
    let entity = scene.entities.get_mut(LEGACY).unwrap();
    entity.components.remove(UI);
    entity.components.insert(UI_LAYOUT.into(), json!({}));
    assert_eq!(
        resolve_ui_layout(&scene, &request([320., 568.], [0., 0.])).unwrap_err(),
        format!("UI layout/control {LEGACY} requires {UI}")
    );
}

#[test]
fn authored_tree_limit_precedes_decoding_the_first_excess_element() {
    let mut scene = fixture();
    scene.entities.clear();
    for index in 0..=MAX_UI_ELEMENTS {
        let mut entity = fixture().entities.remove(LEGACY).unwrap();
        if index == MAX_UI_ELEMENTS {
            entity
                .components
                .insert(UI.into(), json!({"font_size":"invalid"}));
        }
        scene
            .entities
            .insert(format!("82000000-0000-4000-8000-{index:012x}"), entity);
    }
    assert_eq!(
        resolve_ui_layout(&scene, &request([320., 568.], [0., 0.])).unwrap_err(),
        "UI popup tree exceeds 1024 elements"
    );
}

#[test]
fn progress_layout_is_read_only_and_survives_checkpoint_restore() {
    let mut scene = fixture();
    scene.entities.get_mut(LEGACY).unwrap().components.insert(
        UI_PROGRESS.into(),
        json!({"value":30,"min":10,"max":50,"direction":"left","color":[0.2,0.8,0.3,1]}),
    );
    let mut engine = builder().build(scene, 17).unwrap();
    let saved = engine.checkpoint().unwrap();
    let req = request([640., 480.], [0., 0.]);
    let report = resolve_world_ui_layout(engine.world(), &req).unwrap();
    let fill = report.elements[LEGACY].progress.as_ref().unwrap();
    assert_eq!(fill.fraction, 0.5);
    assert_eq!(fill.rect, [160., 0., 160., 24.]);
    assert_eq!(engine.checkpoint().unwrap(), saved);
    engine.step(InputState::default()).unwrap();
    engine.restore(saved).unwrap();
    assert_eq!(
        resolve_world_ui_layout(engine.world(), &req).unwrap(),
        report
    );
    assert_eq!(
        resolve_ui_layout(&ui_scene(engine.world()).unwrap(), &req).unwrap(),
        report
    );
}

#[test]
fn progress_resource_binding_has_one_value_authority() {
    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    struct Stats {
        health: f32,
    }
    let mut scene = fixture();
    scene.entities.get_mut(LEGACY).unwrap().components.insert(
        UI_PROGRESS.into(),
        json!({"value":0.9,"binding":{"resource":"test.progress@1","pointer":"/health"}}),
    );
    let mut builder = builder();
    builder
        .register_resource("test.progress@1", Stats { health: 0.25 }, |_| Ok(()))
        .unwrap();
    let mut engine = builder.build(scene, 17).unwrap();
    let req = request([640., 480.], [0., 0.]);
    let before = engine.checkpoint().unwrap();
    assert_eq!(
        resolve_world_ui_layout(engine.world(), &req)
            .unwrap()
            .elements[LEGACY]
            .progress
            .as_ref()
            .unwrap()
            .fraction,
        0.25
    );
    assert_eq!(engine.checkpoint().unwrap(), before);
    engine.step(InputState::default()).unwrap();
    engine.restore(before.clone()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), before);
    assert_eq!(
        resolve_world_ui_layout(engine.world(), &req)
            .unwrap()
            .elements[LEGACY]
            .progress
            .as_ref()
            .unwrap()
            .fraction,
        0.25
    );
}

#[test]
fn projected_world_roots_move_and_clip_the_complete_subtree_without_save_authority() {
    let mut scene = fixture();
    let target = "82000000-0000-4000-8000-000000000007";
    scene.entities.insert(target.into(),serde_json::from_value(json!({"label":"Non-UI target","parent":null,"components":{"engine.transform3d@1":{"translation":[4,5,6],"rotation":[0,0,0,1],"scale":[1,1,1]}}})).unwrap());
    scene.entities.get_mut(LEGACY).unwrap().components.insert(
        UI_WORLD_ANCHOR.into(),
        json!({"target":target,"offset":[0,2,0]}),
    );
    let child = "82000000-0000-4000-8000-000000000006";
    scene.entities.insert(child.into(),serde_json::from_value(json!({"label":"World child","parent":null,"components":{
        UI:{"kind":"panel","rect":[0,0,40,8]},UI_LAYOUT:{"parent":LEGACY},UI_PROGRESS:{"value":0.5}
    }})).unwrap());
    let engine = builder().build(scene, 17).unwrap();
    let before = engine.checkpoint().unwrap();
    let projected_scene = ui_scene(engine.world()).unwrap();
    assert!(projected_scene.entities.contains_key(target));
    assert!(projected_scene.entities[target].components.is_empty());
    resolve_ui_layout(&projected_scene, &request([640., 480.], [0., 0.])).unwrap();
    assert_eq!(
        ui_world_anchor_points(engine.world(), None).unwrap()[LEGACY],
        Some([4., 7., 6.])
    );
    let req = request([640., 480.], [0., 0.]);
    assert!(
        !resolve_world_ui_layout(engine.world(), &req)
            .unwrap()
            .elements[LEGACY]
            .visible
    );
    let projections = BTreeMap::from([(LEGACY.into(), Some([0.25, 0.5]))]);
    let report = resolve_world_ui_layout_projected(engine.world(), &req, &projections).unwrap();
    assert_eq!(report.elements[LEGACY].rect, [7.5, 221.25, 320., 24.]);
    assert!(report.elements[LEGACY].visible);
    assert_eq!(report.elements[child].rect[..2], [7.5, 221.25]);
    assert!(report.elements[child].visible);
    let hidden = resolve_world_ui_layout_projected(
        engine.world(),
        &req,
        &BTreeMap::from([(LEGACY.into(), None)]),
    )
    .unwrap();
    assert!(!hidden.elements[LEGACY].visible);
    assert!(!hidden.elements[child].visible);
    let resized = resolve_world_ui_layout_projected(
        engine.world(),
        &request([1280., 720.], [0., 0.]),
        &projections,
    )
    .unwrap();
    assert_eq!(resized.elements[LEGACY].rect, [167.5, 341.25, 320., 24.]);
    assert_eq!(engine.checkpoint().unwrap(), before);
}

#[test]
fn world_anchor_live_references_require_explicit_target_cleanup() {
    let mut scene = fixture();
    scene
        .entities
        .get_mut(LEGACY)
        .unwrap()
        .components
        .insert(UI_WORLD_ANCHOR.into(), json!({"target":BUTTON}));
    let engine = builder().build(scene.clone(), 17).unwrap();
    assert!(
        engine
            .edited_candidate(|world| {
                world.despawn(BUTTON)?;
                Ok(())
            })
            .is_err()
    );
    let mut invalid_save = engine.checkpoint().unwrap();
    invalid_save.scene.entities.remove(BUTTON);
    invalid_save.checksum = engine_core::canonical_hash(&(
        invalid_save.format,
        &invalid_save.engine,
        &invalid_save.catalog_hash,
        &invalid_save.scene_revision,
        invalid_save.tick,
        invalid_save.seed,
        &invalid_save.scene,
        &invalid_save.resources,
        &invalid_save.events,
    ))
    .unwrap();
    let restore_error = engine
        .restored_candidate(invalid_save)
        .err()
        .expect("Dangling anchor checkpoint must reject");
    assert!(restore_error.contains("target"), "{restore_error}");
    let repaired = engine
        .edited_candidate(|world| {
            world.despawn(BUTTON)?;
            assert_eq!(ui_world_anchor_points(world, None)?[LEGACY], None);
            let report = resolve_world_ui_layout_projected(
                world,
                &request([640., 480.], [0., 0.]),
                &BTreeMap::from([(LEGACY.into(), None)]),
            )?;
            assert!(!report.elements[LEGACY].visible);
            world.remove_component::<UiWorldAnchor>(LEGACY)?;
            Ok(())
        })
        .unwrap();
    assert!(!repaired.world().contains(BUTTON));
    scene
        .entities
        .get_mut(LEGACY)
        .unwrap()
        .components
        .get_mut(UI_WORLD_ANCHOR)
        .unwrap()["target"] = json!("82000000-0000-4000-8000-000000000099");
    assert!(builder().build(scene, 17).is_err());
    assert!(
        validate_ui_world_anchor(&UiWorldAnchor {
            target: "wrong".into(),
            position: None,
            offset: [0.; 3],
            pivot: [0.5, 1.]
        })
        .is_err()
    );
    // Reject specifying neither target nor position, or specifying both.
    assert!(
        validate_ui_world_anchor(&UiWorldAnchor {
            target: String::new(),
            position: None,
            offset: [0.; 3],
            pivot: [0.5, 1.]
        })
        .is_err()
    );
    assert!(
        validate_ui_world_anchor(&UiWorldAnchor {
            target: BUTTON.into(),
            position: Some([1., 2., 3.]),
            offset: [0.; 3],
            pivot: [0.5, 1.]
        })
        .is_err()
    );
}

#[test]
fn world_anchor_direct_position_projects_floating_text_without_target_entity() {
    let mut scene = fixture();
    scene.entities.get_mut(LEGACY).unwrap().components.insert(
        UI_WORLD_ANCHOR.into(),
        json!({"position": [12.5, 3.0, -4.0], "offset": [0.0, 0.5, 0.0], "pivot": [0.5, 0.5]}),
    );
    let engine = builder().build(scene, 17).unwrap();
    let points = ui_world_anchor_points(engine.world(), None).unwrap();
    assert_eq!(points[LEGACY], Some([12.5, 3.5, -4.0]));
    let projected = resolve_world_ui_layout_projected(
        engine.world(),
        &request([400., 200.], [0., 0.]),
        &UiWorldProjections::from([(LEGACY.into(), Some([0.5, 0.25]))]),
    )
    .unwrap();
    assert!(projected.elements[LEGACY].visible);
    // Projected to [200, 50] with pivot [0.5, 0.5] and LEGACY fixture rect [7.5, 5.25, 320, 24]:
    // x = 200 - 320 * 0.5 + 7.5 = 47.5, y = 50 - 24 * 0.5 + 5.25 = 43.25.
    assert_eq!(projected.elements[LEGACY].rect, [47.5, 43.25, 320., 24.]);
    // Behind-camera (None) hides the floating label cleanly.
    let hidden = resolve_world_ui_layout_projected(
        engine.world(),
        &request([400., 200.], [0., 0.]),
        &UiWorldProjections::from([(LEGACY.into(), None)]),
    )
    .unwrap();
    assert!(!hidden.elements[LEGACY].visible);
}
