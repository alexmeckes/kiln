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
        let mut scratch = UiLayoutScratch::new();
        let tree = Tree::read(UiSource::Scene(&scene), &mut scratch).unwrap();
        let root = &tree.nodes[id(0).as_str()];
        assert_eq!(
            height_at_width(&tree, root, 240., 100., false, &mut scratch).unwrap(),
            0.
        );
        assert_eq!(scratch.heights.len(), MAX_UI_DEPTH);
        assert_eq!(
            height_at_width(&tree, root, 500., 100., false, &mut scratch).unwrap(),
            0.
        );
        assert_eq!(scratch.heights.len(), MAX_UI_DEPTH);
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
        let mut scratch = UiLayoutScratch::new();
        let tree = Tree::read(UiSource::Scene(&scene), &mut scratch).unwrap();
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

#[cfg(test)]
mod wave43_scratch_tests {
    use super::*;
    use engine_model::EntityDef;

    #[test]
    fn wave43_ui_layout_nested_row_column_grid_wrap_scroll_clip_parity_and_scratch_stability() {
        let id = |n: u32| format!("82430000-0000-4000-8000-{n:012x}");
        let make_entity = |label: &str, ui: UiElement, layout: UiLayout| EntityDef {
            label: label.into(),
            parent: None,
            components: BTreeMap::from([
                (UI.into(), serde_json::to_value(ui).unwrap()),
                (UI_LAYOUT.into(), serde_json::to_value(layout).unwrap()),
            ]),
        };

        let mut entities = BTreeMap::new();
        // Root column filling 640x480 viewport with padding & gap.
        entities.insert(
            id(1),
            make_entity(
                "RootColumn",
                UiElement {
                    kind: UiKind::Panel,
                    ..Default::default()
                },
                UiLayout {
                    direction: UiDirection::Column,
                    width: Some(UiLength {
                        kind: UiLengthKind::Px,
                        value: 640.,
                    }),
                    height: Some(UiLength {
                        kind: UiLengthKind::Px,
                        value: 480.,
                    }),
                    padding: [8., 8., 8., 8.],
                    gap: 6.,
                    align: UiAlign::Stretch,
                    ..Default::default()
                },
            ),
        );

        // Child 1: Row with Fill + min/max constraint freezing + SpaceBetween.
        entities.insert(
            id(2),
            make_entity(
                "HeaderRow",
                UiElement::default(),
                UiLayout {
                    parent: Some(id(1)),
                    order: 1,
                    direction: UiDirection::Row,
                    height: Some(UiLength {
                        kind: UiLengthKind::Px,
                        value: 48.,
                    }),
                    gap: 8.,
                    align: UiAlign::Center,
                    justify: UiJustify::SpaceBetween,
                    ..Default::default()
                },
            ),
        );
        for (slot, (min_w, max_w, weight)) in [(120., 220., 1.0), (40., 80., 2.0), (60., 300., 3.0)]
            .into_iter()
            .enumerate()
        {
            entities.insert(
                id(10 + slot as u32),
                make_entity(
                    &format!("HeaderItem{slot}"),
                    UiElement::default(),
                    UiLayout {
                        parent: Some(id(2)),
                        order: (2 - slot) as i32,
                        width: Some(UiLength {
                            kind: UiLengthKind::Fill,
                            value: weight,
                        }),
                        height: Some(UiLength {
                            kind: UiLengthKind::Px,
                            value: 32.,
                        }),
                        min_size: [min_w, 0.],
                        max_size: [max_w, MAX_SIZE],
                        ..Default::default()
                    },
                ),
            );
        }

        // Child 2: Wrapped Row with auto height & stretch alignment across multiple lines.
        entities.insert(
            id(3),
            make_entity(
                "WrapRow",
                UiElement::default(),
                UiLayout {
                    parent: Some(id(1)),
                    order: 2,
                    direction: UiDirection::Row,
                    height: Some(UiLength {
                        kind: UiLengthKind::Auto,
                        value: 0.,
                    }),
                    gap: 10.,
                    wrap: true,
                    align: UiAlign::Stretch,
                    ..Default::default()
                },
            ),
        );
        for i in 0..7_u32 {
            entities.insert(
                id(20 + i),
                make_entity(
                    &format!("WrapChip{i}"),
                    UiElement {
                        rect: [0., 0., 160., 28. + (i % 3) as f32 * 8.],
                        ..Default::default()
                    },
                    UiLayout {
                        parent: Some(id(3)),
                        order: i as i32,
                        width: Some(UiLength {
                            kind: UiLengthKind::Px,
                            value: 160.,
                        }),
                        ..Default::default()
                    },
                ),
            );
        }

        // Child 3: 3-column weighted Grid inside a Scroll container.
        entities.insert(
            id(4),
            make_entity(
                "ScrollBox",
                UiElement::default(),
                UiLayout {
                    parent: Some(id(1)),
                    order: 3,
                    direction: UiDirection::Column,
                    height: Some(UiLength {
                        kind: UiLengthKind::Px,
                        value: 110.,
                    }),
                    padding: [4., 4., 4., 4.],
                    overflow: UiOverflow::Scroll,
                    align: UiAlign::Stretch,
                    ..Default::default()
                },
            ),
        );
        entities.insert(
            id(5),
            make_entity(
                "GridPanel",
                UiElement::default(),
                UiLayout {
                    parent: Some(id(4)),
                    order: 0,
                    direction: UiDirection::Grid,
                    height: Some(UiLength {
                        kind: UiLengthKind::Auto,
                        value: 0.,
                    }),
                    gap: 6.,
                    align: UiAlign::Stretch,
                    columns: vec![1.0, 2.0, 1.0],
                    ..Default::default()
                },
            ),
        );
        for i in 0..9_u32 {
            entities.insert(
                id(40 + i),
                make_entity(
                    &format!("GridCell{i}"),
                    UiElement::default(),
                    UiLayout {
                        parent: Some(id(5)),
                        order: i as i32,
                        height: Some(UiLength {
                            kind: UiLengthKind::Px,
                            value: 44. + (i % 2) as f32 * 10.,
                        }),
                        ..Default::default()
                    },
                ),
            );
        }

        // Child 4: Clip container with overflowing child to exercise clip & overflow diagnostics.
        entities.insert(
            id(6),
            make_entity(
                "ClipBox",
                UiElement::default(),
                UiLayout {
                    parent: Some(id(1)),
                    order: 4,
                    direction: UiDirection::Overlay,
                    height: Some(UiLength {
                        kind: UiLengthKind::Px,
                        value: 40.,
                    }),
                    overflow: UiOverflow::Clip,
                    ..Default::default()
                },
            ),
        );
        entities.insert(
            id(60),
            make_entity(
                "ClippedChild",
                UiElement {
                    rect: [10., 10., 120., 80.],
                    ..Default::default()
                },
                UiLayout {
                    parent: Some(id(6)),
                    order: 0,
                    ..Default::default()
                },
            ),
        );

        let scene = Scene {
            schema_version: 1,
            id: id(0),
            label: "Wave 43 UI Layout Scratch Parity".into(),
            entities,
        };
        let request = UiLayoutRequest {
            device: None,
            viewport: [640., 480.],
            scroll: BTreeMap::from([(id(4), [0., 24.])]),
        };

        // Compare default thread-pooled path against explicit caller-owned scratch.
        let baseline = resolve_ui_layout(&scene, &request).unwrap();
        assert!(baseline.elements[&id(4)].scrollable);
        assert!(baseline.elements[&id(4)].scroll_max[1] > 0.);
        assert_eq!(baseline.elements[&id(4)].scroll[1], 24.);
        assert!(
            baseline
                .diagnostics
                .iter()
                .any(|d| d.code == "ui_clipped" && d.entity == id(60)),
            "clipped child must emit ui_clipped diagnostic"
        );

        let mut scratch = UiLayoutScratch::new();
        let first = resolve_ui_layout_with_scratch(&scene, &request, &mut scratch).unwrap();
        assert_eq!(first, baseline);

        // Verify scratch capacities stabilize after pass 1 with zero growth across 20 passes.
        let warmed_caps = scratch.buffer_capacities();
        assert!(warmed_caps.iter().all(|&c| c > 0));
        for pass in 0..20 {
            let report = resolve_ui_layout_with_scratch(&scene, &request, &mut scratch).unwrap();
            assert_eq!(report, baseline, "layout parity mismatch on pass {pass}");
            assert_eq!(
                scratch.buffer_capacities(),
                warmed_caps,
                "scratch capacities must not grow after warm-up on pass {pass}"
            );
        }

        // Verify shrink_to_cap enforces bounded memory caps cleanly.
        scratch.floats.reserve(MAX_SCRATCH_CAP * 2);
        scratch.shrink_to_cap();
        assert!(scratch.floats.capacity() <= MAX_SCRATCH_CAP);
    }
}
