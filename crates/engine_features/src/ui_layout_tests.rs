use super::*;

#[cfg(test)]
mod intrinsic_tests {
    use super::*;
    use engine_model::EntityDef;

    #[test]
    fn deepest_auto_columns_measure_each_width_once() {
        let mut scene = Scene {
            schema_version: 1,
            id: "82000000-0000-4000-8000-000000000100".into(),
            label: "bounded intrinsic measurement".into(),
            entities: BTreeMap::new(),
        };
        let id = |i| format!("82000000-0000-4000-8000-{i:012x}");
        for i in 0..MAX_UI_DEPTH {
            let layout = UiLayout {
                parent: (i > 0).then(|| id(i - 1)),
                direction: UiDirection::Column,
                width: Some(UiLength {
                    kind: UiLengthKind::Px,
                    value: 100.,
                }),
                height: Some(UiLength {
                    kind: UiLengthKind::Auto,
                    value: 0.,
                }),
                ..Default::default()
            };
            scene.entities.insert(
                id(i),
                EntityDef {
                    label: format!("level {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            serde_json::to_value(UiElement::default()).unwrap(),
                        ),
                        (UI_LAYOUT.into(), serde_json::to_value(layout).unwrap()),
                    ]),
                },
            );
        }
        let tree = Tree::read(UiSource::Scene(&scene)).unwrap();
        let root = &tree.nodes[id(0).as_str()];
        assert_eq!(height_at_width(&tree, root, 240., 100., false).unwrap(), 0.);
        assert_eq!(tree.heights.borrow().len(), MAX_UI_DEPTH);
        assert_eq!(height_at_width(&tree, root, 500., 100., false).unwrap(), 0.);
        assert_eq!(tree.heights.borrow().len(), MAX_UI_DEPTH);
    }

    #[test]
    fn shared_bitmap_font_is_read_once_per_tree() {
        let id = |i| format!("82000000-0000-4000-8000-{i:012x}");
        let font = json!({"name":"Fixture","texture":"a".repeat(64),"size":[8,8],"line_height":8,"baseline":7,"glyphs":[{"char":" ","source":[0,0,0,0],"offset":[0,0],"advance":2},{"char":"?","source":[0,0,2,3],"offset":[0,-3],"advance":3},{"char":"A","source":[2,0,3,4],"offset":[0,-4],"advance":4}],"fallback":"?","license":"Fixture authored for engine tests"});
        let mut scene = Scene {
            schema_version: 1,
            id: id(0),
            label: "shared bitmap font".into(),
            entities: BTreeMap::new(),
        };
        let entity = |label: &str, components: Vec<(&str, serde_json::Value)>| EntityDef {
            label: label.into(),
            parent: None,
            components: components
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        };
        scene.entities.insert(
            id(1),
            entity("font one", vec![(crate::UI_BITMAP_FONT, font.clone())]),
        );
        scene.entities.insert(
            id(2),
            entity("font two", vec![(crate::UI_BITMAP_FONT, font)]),
        );
        for (node, font) in [(10, 1), (11, 1), (12, 2)] {
            scene.entities.insert(
                id(node),
                entity(
                    "text",
                    vec![
                        (UI, json!({"kind":"text","text":"AA"})),
                        (UI_TEXT, json!({"bitmap":{"font":id(font)},"wrap":"none"})),
                    ],
                ),
            );
        }
        let tree = Tree::read(UiSource::Scene(&scene)).unwrap();
        let font_of = |i| tree.nodes[id(i).as_str()].bitmap_font.as_ref().unwrap();
        assert!(Rc::ptr_eq(font_of(10), font_of(11)));
        assert!(!Rc::ptr_eq(font_of(10), font_of(12)));
        assert!(
            [10, 11, 12]
                .iter()
                .all(|i| font_of(*i).hash.get().is_none())
        );
    }
}

#[cfg(test)]
mod wire_eligibility_tests {
    use super::*;

    #[test]
    fn bounded_layout_keeps_wire_values_and_semantic_errors() {
        let layout = UiLayout {
            parent: Some("82000000-0000-4000-8000-000000000120".into()),
            order: i32::MIN,
            width: Some(UiLength {
                kind: UiLengthKind::Px,
                value: 14.25,
            }),
            height: Some(UiLength {
                kind: UiLengthKind::Auto,
                value: -0.0,
            }),
            min_size: [-0.0, f32::from_bits(1)],
            columns: vec![2.5, 1.0],
            ..Default::default()
        };
        assert!(layout_wire_eligible(&layout));
        let decoded: UiLayout =
            serde_json::from_value(serde_json::to_value(&layout).unwrap()).unwrap();
        assert_eq!(decoded, layout);
        assert_eq!(decoded.min_size[0].to_bits(), (-0.0f32).to_bits());
        assert_eq!(decoded.height.unwrap().value.to_bits(), (-0.0f32).to_bits());
        let invalid = UiLayout {
            gap: -1.0,
            ..layout
        };
        assert!(layout_wire_eligible(&invalid));
        assert!(validate_ui_layout(&invalid).is_err());
    }

    #[test]
    fn outlying_and_nonfinite_values_fall_back_for_every_numeric_field() {
        for value in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            MAX_SIZE * 2.0,
        ] {
            let length = Some(UiLength {
                kind: UiLengthKind::Fill,
                value,
            });
            for layout in [
                UiLayout {
                    width: length,
                    ..Default::default()
                },
                UiLayout {
                    height: length,
                    ..Default::default()
                },
                UiLayout {
                    min_size: [0.0, value],
                    ..Default::default()
                },
                UiLayout {
                    max_size: [value, MAX_SIZE],
                    ..Default::default()
                },
                UiLayout {
                    padding: [0.0, 0.0, value, 0.0],
                    ..Default::default()
                },
                UiLayout {
                    gap: value,
                    ..Default::default()
                },
                UiLayout {
                    columns: vec![1.0, value],
                    ..Default::default()
                },
            ] {
                assert!(!layout_wire_eligible(&layout));
            }
        }
        let large_fill = UiLayout {
            width: Some(UiLength {
                kind: UiLengthKind::Fill,
                value: MAX_SIZE * 2.0,
            }),
            ..Default::default()
        };
        assert!(validate_ui_layout(&large_fill).is_ok());
        assert!(!layout_wire_eligible(&large_fill));
    }
}
