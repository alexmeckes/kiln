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
        viewport,
        scroll: BTreeMap::from([(ROOT.into(), scroll)]),
    }
}

fn assert_equal_views(world: &EngineWorld) {
    let scene = ui_scene(world).unwrap();
    for viewport in [[1280., 800.], [320., 568.], [479.75, 221.125], [1., 1.]] {
        for scroll in [[0., 0.], [0., 31.25], [9000., 9000.]] {
            let request = request(viewport, scroll);
            let authored = resolve_ui_layout(&scene, &request);
            let typed = resolve_world_ui_layout(world, &request);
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
        "UI tree exceeds256 elements"
    );
}
