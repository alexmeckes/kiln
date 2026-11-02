use engine_core::EngineBuilder;
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
const NODE: &str = "81000000-0000-4000-8000-000000000001";
const THEME: &str = "81000000-0000-4000-8000-000000000002";
fn fixture() -> Scene {
    Scene {
        schema_version: 1,
        id: "81000000-0000-4000-8000-000000000000".into(),
        label: "UI visuals".into(),
        entities: BTreeMap::from([
            (
                NODE.into(),
                EntityDef {
                    label: "Button".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            serde_json::to_value(UiElement {
                                kind: UiKind::Button,
                                action: Some("confirm".into()),
                                rect: [10., 20., 100., 40.],
                                ..Default::default()
                            })
                            .unwrap(),
                        ),
                        (UI_TEXT.into(), json!({})),
                        (
                            UI_STYLE.into(),
                            json!({"theme":THEME,"name":"primary","overrides":{"normal":{"background":[0.1,0.2,0.3,1.]}}}),
                        ),
                        (
                            UI_IMAGE.into(),
                            json!({"texture":"a".repeat(64),"size":[32,32],"source":[0,0,32,32],"insets":[4,4,4,4]}),
                        ),
                    ]),
                },
            ),
            (
                THEME.into(),
                EntityDef {
                    label: "Theme".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        UI_THEME.into(),
                        json!({"styles":{"primary":{"font_size":24,"padding":[4,6,4,6],"normal":{"color":[1,0,0,1]},"hover":{"background":[0,1,0,1]},"pressed":{"background":[0,0,1,1]},"disabled":{"color":[0.5,0.5,0.5,1]}}}}),
                    )]),
                },
            ),
        ]),
    }
}
fn resolve(scene: &Scene) -> Result<UiLayoutReport, String> {
    resolve_ui_layout(
        scene,
        &UiLayoutRequest {
            device: None,
            viewport: [320., 180.],
            scroll: BTreeMap::new(),
        },
    )
}
#[test]
fn named_styles_resolve_overrides_and_states_without_changing_geometry() {
    let scene = fixture();
    let original = scene.clone();
    let report = resolve(&scene).unwrap();
    let element = &report.elements[NODE];
    let style = element.visual.as_ref().unwrap();
    assert_eq!(style.font_size, 24.);
    assert_eq!(style.normal.background, Some([0.1, 0.2, 0.3, 1.]));
    assert_eq!(
        style.paint(true, true, true).background,
        Some([0., 0., 1., 1.])
    );
    assert_eq!(
        style.paint(true, false, false).background,
        Some([0., 1., 0., 1.])
    );
    assert_eq!(element.rect, [10., 20., 100., 40.]);
    assert_eq!(scene, original);
    let mut disabled = scene.clone();
    disabled
        .entities
        .get_mut(NODE)
        .unwrap()
        .components
        .get_mut(UI_STYLE)
        .unwrap()["disabled"] = json!(true);
    let other = resolve(&disabled).unwrap();
    assert_eq!(other.elements[NODE].rect, element.rect);
    assert!(!other.elements[NODE].interactive);
    assert!(other.focus_order.is_empty());
    assert_eq!(
        other.elements[NODE]
            .visual
            .as_ref()
            .unwrap()
            .paint(true, true, true)
            .color,
        Some([0.5, 0.5, 0.5, 1.])
    );
}
#[test]
fn nine_slice_corners_and_small_destinations_are_bounded() {
    let scene = fixture();
    let report = resolve(&scene).unwrap();
    let image = report.elements[NODE].image.as_ref().unwrap();
    assert_eq!(image.quads.len(), 9);
    assert_eq!(image.quads[0].rect, [0., 0., 4., 4.]);
    assert_eq!(image.quads[4].rect, [4., 4., 92., 32.]);
    let source: UiImage =
        serde_json::from_value(scene.entities[NODE].components[UI_IMAGE].clone()).unwrap();
    for quad in source.resolve([3., 2.]).quads {
        assert!(quad.rect[0] >= 0. && quad.rect[1] >= 0.);
        assert!(quad.rect[0] + quad.rect[2] <= 3.);
        assert!(quad.rect[1] + quad.rect[3] <= 2.);
    }
    let mut invalid = source;
    invalid.insets = [u32::MAX; 4];
    assert!(validate_ui_image(&invalid).is_err());
}
#[test]
fn missing_theme_style_and_image_geometry_fail_explicitly() {
    let mut scene = fixture();
    scene.entities.remove(THEME);
    assert!(resolve(&scene).unwrap_err().contains("theme"));
    let mut scene = fixture();
    scene
        .entities
        .get_mut(NODE)
        .unwrap()
        .components
        .get_mut(UI_STYLE)
        .unwrap()["name"] = json!("absent");
    assert!(resolve(&scene).unwrap_err().contains("style"));
    let mut scene = fixture();
    scene
        .entities
        .get_mut(NODE)
        .unwrap()
        .components
        .get_mut(UI_IMAGE)
        .unwrap()["source"] = json!([31, 0, 2, 32]);
    assert!(resolve(&scene).unwrap_err().contains("image"));
}
#[test]
fn images_remain_typed_dependencies_and_theme_references_are_discoverable() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    let references = builder
        .model_registry_mut()
        .entity_asset_references(&fixture().entities[NODE])
        .unwrap();
    assert!(
        references
            .iter()
            .any(|r| r.kind == engine_model::AssetKind::Texture && r.asset_id == "a".repeat(64))
    );
}

#[test]
fn style_disabled_blocks_direct_controls_and_guarded_widget_edits() {
    let mut scene = fixture();
    let components = &mut scene.entities.get_mut(NODE).unwrap().components;
    components.get_mut(UI).unwrap()["action"] = json!(null);
    components.get_mut(UI_STYLE).unwrap()["disabled"] = json!(true);
    components.insert(
        UI_CONTROL.into(),
        json!({"kind":"hold","action":"confirm","value":1}),
    );
    let input = map_ui_input(
        &scene,
        &UiInputSample {
            controls: vec![UiControlSample {
                entity: NODE.into(),
                value: [1., 0.],
            }],
        },
    )
    .unwrap();
    assert_eq!(input.actions.get("confirm").copied().unwrap_or(0.), 0.);
    let components = &mut scene.entities.get_mut(NODE).unwrap().components;
    components.remove(UI_CONTROL);
    components.remove(UI_IMAGE);
    components.insert(
        UI_WIDGET.into(),
        json!({"control":{"kind":"toggle","initial":false}}),
    );
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let mut engine = builder.build(scene, 1).unwrap();
    engine
        .step(engine_core::InputState {
            messages: vec![engine_core::InputMessage {
                entity: NODE.into(),
                channel: UI_EDIT_CHANNEL.into(),
                payload: json!({"expected_revision":0,"value":{"kind":"toggle","value":true}}),
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        engine.world().get::<UiWidgetState>(NODE).unwrap().value,
        UiValue::Toggle(false)
    );
}

#[test]
fn form_widget_images_require_a_separate_background_element() {
    let mut scene = fixture();
    let components = &mut scene.entities.get_mut(NODE).unwrap().components;
    components.get_mut(UI).unwrap()["action"] = json!(null);
    components.insert(
        UI_WIDGET.into(),
        json!({"control":{"kind":"toggle","initial":false}}),
    );
    assert!(resolve(&scene).unwrap_err().contains("separate element"));
}

#[test]
fn image_tint_defaults_to_white_and_rejects_invalid_channels() {
    let mut image: UiImage =
        serde_json::from_value(fixture().entities[NODE].components[UI_IMAGE].clone()).unwrap();
    assert_eq!(image.resolve([100., 40.]).tint, [1.; 4]);
    image.tint = [0.25, 0.5, 1., 0.3];
    validate_ui_image(&image).unwrap();
    assert_eq!(image.resolve([100., 40.]).tint, image.tint);
    for invalid in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
        for channel in 0..4 {
            let mut candidate = image.clone();
            candidate.tint[channel] = invalid;
            assert!(validate_ui_image(&candidate).unwrap_err().contains("tint"));
        }
    }
}
