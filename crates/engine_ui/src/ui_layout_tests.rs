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
        let root = tree.node_by_id(id(0).as_str());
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
        let font_of = |i| {
            tree.node_by_id(id(i).as_str())
                .bitmap_font
                .as_ref()
                .unwrap()
        };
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

#[cfg(test)]
mod cached_layout_and_typed_binding_tests {
    use super::*;
    use crate::ui::UiBoundValue;
    use engine_model::EntityDef;
    use std::borrow::Cow;

    #[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
    struct HudTelemetryResource {
        score: u64,
        health: f32,
        ammo: u32,
        zone: String,
    }

    const HUD_RES: &str = "test.hud_telemetry@1";

    fn build_multi_panel_hud_engine(list_rows: u32) -> engine_core::Engine {
        let id = |n: u32| format!("82540000-0000-4000-8000-{n:012x}");
        let mut entities = BTreeMap::new();

        // Root HUD overlay
        entities.insert(
            id(1),
            EntityDef {
                label: "HudRoot".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        UI.into(),
                        serde_json::to_value(UiElement {
                            kind: UiKind::Panel,
                            background: [0.05, 0.08, 0.12, 0.6],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        UI_LAYOUT.into(),
                        serde_json::to_value(UiLayout {
                            direction: UiDirection::Column,
                            width: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 1280.,
                            }),
                            height: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 720.,
                            }),
                            padding: [16., 16., 16., 16.],
                            gap: 12.,
                            align: UiAlign::Stretch,
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );

        // Top bar row: zone + score + ammo (span-bound) + health progress bar (resource-bound)
        entities.insert(
            id(2),
            EntityDef {
                label: "TopBar".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        UI.into(),
                        serde_json::to_value(UiElement {
                            kind: UiKind::Panel,
                            background: [0.08, 0.12, 0.18, 0.85],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        UI_LAYOUT.into(),
                        serde_json::to_value(UiLayout {
                            parent: Some(id(1)),
                            order: 0,
                            direction: UiDirection::Row,
                            height: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 52.,
                            }),
                            padding: [8., 12., 8., 12.],
                            gap: 16.,
                            align: UiAlign::Center,
                            justify: UiJustify::SpaceBetween,
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );

        entities.insert(
            id(3),
            EntityDef {
                label: "ScoreText".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        UI.into(),
                        serde_json::to_value(UiElement {
                            kind: UiKind::Text,
                            font_size: 18.,
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        UI_LAYOUT.into(),
                        serde_json::to_value(UiLayout {
                            parent: Some(id(2)),
                            order: 0,
                            width: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 260.,
                            }),
                            height: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 32.,
                            }),
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        UI_TEXT.into(),
                        serde_json::to_value(UiText {
                            spans: vec![
                                crate::UiTextSpan {
                                    text: "SCORE: ".into(),
                                    ..Default::default()
                                },
                                crate::UiTextSpan {
                                    binding: Some(crate::UiBinding {
                                        resource: HUD_RES.into(),
                                        pointer: "/score".into(),
                                        format: "{value}".into(),
                                    }),
                                    bold: true,
                                    ..Default::default()
                                },
                                crate::UiTextSpan {
                                    text: "  AMMO: ".into(),
                                    ..Default::default()
                                },
                                crate::UiTextSpan {
                                    binding: Some(crate::UiBinding {
                                        resource: HUD_RES.into(),
                                        pointer: "/ammo".into(),
                                        format: "{value}".into(),
                                    }),
                                    ..Default::default()
                                },
                            ],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );

        entities.insert(
            id(4),
            EntityDef {
                label: "ZoneText".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        UI.into(),
                        serde_json::to_value(UiElement {
                            kind: UiKind::Text,
                            font_size: 16.,
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        UI_LAYOUT.into(),
                        serde_json::to_value(UiLayout {
                            parent: Some(id(2)),
                            order: 1,
                            width: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 240.,
                            }),
                            height: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 28.,
                            }),
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        UI_TEXT.into(),
                        serde_json::to_value(UiText {
                            spans: vec![crate::UiTextSpan {
                                binding: Some(crate::UiBinding {
                                    resource: HUD_RES.into(),
                                    pointer: "/zone".into(),
                                    format: "SECTOR: {value}".into(),
                                }),
                                ..Default::default()
                            }],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );

        entities.insert(
            id(5),
            EntityDef {
                label: "HealthBar".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        UI.into(),
                        serde_json::to_value(UiElement {
                            kind: UiKind::Panel,
                            background: [0.15, 0.06, 0.08, 0.9],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        UI_LAYOUT.into(),
                        serde_json::to_value(UiLayout {
                            parent: Some(id(2)),
                            order: 2,
                            width: Some(UiLength {
                                kind: UiLengthKind::Fill,
                                value: 1.,
                            }),
                            height: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 24.,
                            }),
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        crate::UI_PROGRESS.into(),
                        serde_json::to_value(crate::UiProgress {
                            value: 50.,
                            min: 0.,
                            max: 100.,
                            color: [0.2, 0.85, 0.35, 1.0],
                            direction: crate::UiProgressDirection::Right,
                            binding: Some(crate::UiProgressBinding {
                                resource: HUD_RES.into(),
                                pointer: "/health".into(),
                            }),
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );

        // Scrollable inventory/quest feed panel
        entities.insert(
            id(6),
            EntityDef {
                label: "ScrollPanel".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        UI.into(),
                        serde_json::to_value(UiElement {
                            kind: UiKind::Panel,
                            background: [0.06, 0.09, 0.14, 0.85],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        UI_LAYOUT.into(),
                        serde_json::to_value(UiLayout {
                            parent: Some(id(1)),
                            order: 1,
                            direction: UiDirection::Column,
                            height: Some(UiLength {
                                kind: UiLengthKind::Px,
                                value: 360.,
                            }),
                            padding: [8., 8., 8., 8.],
                            gap: 6.,
                            overflow: UiOverflow::Scroll,
                            align: UiAlign::Stretch,
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );

        for row in 0..list_rows {
            entities.insert(
                id(100 + row),
                EntityDef {
                    label: format!("FeedRow{row}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            serde_json::to_value(UiElement {
                                kind: UiKind::Panel,
                                text: format!("Objective #{row:02}: Secure relay node {row}"),
                                background: [0.1, 0.14, 0.2, 0.9],
                                font_size: 14.,
                                ..Default::default()
                            })
                            .unwrap(),
                        ),
                        (
                            UI_LAYOUT.into(),
                            serde_json::to_value(UiLayout {
                                parent: Some(id(6)),
                                order: row as i32,
                                height: Some(UiLength {
                                    kind: UiLengthKind::Px,
                                    value: 32.,
                                }),
                                padding: [6., 10., 6., 10.],
                                ..Default::default()
                            })
                            .unwrap(),
                        ),
                        (
                            UI_TEXT.into(),
                            serde_json::to_value(UiText::default()).unwrap(),
                        ),
                    ]),
                },
            );
        }

        let scene = Scene {
            schema_version: 1,
            id: id(0),
            label: "Multi-Panel HUD Cache Fixture".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder
            .register_component::<UiElement>(UI, json!({"type":"object"}), crate::validate_ui)
            .unwrap();
        builder
            .register_component::<UiState>(
                UI_STATE,
                json!({"type":"object"}),
                crate::validate_ui_state,
            )
            .unwrap();
        crate::ui_layout::register(&mut builder).unwrap();
        crate::ui_text::register(&mut builder).unwrap();
        crate::ui_progress::register(&mut builder).unwrap();
        crate::ui_motion::register(&mut builder).unwrap();
        builder
            .register_resource::<HudTelemetryResource>(
                HUD_RES,
                HudTelemetryResource {
                    score: 1250,
                    health: 82.5,
                    ammo: 24,
                    zone: "ALPHA-7".into(),
                },
                |_| Ok(()),
            )
            .unwrap();
        builder.build(scene, 7).unwrap()
    }

    #[test]
    fn cached_layout_tree_and_zero_dom_typed_bindings_match_uncached_bit_exact() {
        let mut engine = build_multi_panel_hud_engine(32);
        let scroll_id = format!("82540000-0000-4000-8000-{:012x}", 6u32);
        let score_id = format!("82540000-0000-4000-8000-{:012x}", 3u32);
        let health_id = format!("82540000-0000-4000-8000-{:012x}", 5u32);
        let row0_id = format!("82540000-0000-4000-8000-{:012x}", 100u32);

        let hash_before = engine.state_hash().unwrap();

        let mut cache = UiLayoutCache::new();
        cache.register_typed_resource::<HudTelemetryResource, _>(HUD_RES, |hud, ptr| match ptr {
            "/score" => Some(UiBoundValue::U64(hud.score)),
            "/health" => Some(UiBoundValue::F32(hud.health)),
            "/ammo" => Some(UiBoundValue::U64(u64::from(hud.ammo))),
            "/zone" => Some(UiBoundValue::Str(Cow::Owned(hud.zone.clone()))),
            _ => None,
        });

        let mut request = UiLayoutRequest {
            device: None,
            viewport: [1280., 720.],
            scroll: BTreeMap::from([(scroll_id.clone(), [0., 0.])]),
        };

        // 1) Initial miss computes identical layout to uncached solver using zero-DOM typed bindings.
        let uncached = resolve_world_ui_layout(engine.world(), &request).unwrap();
        let cached = resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap();
        assert_eq!(cached, &uncached);
        assert_eq!(
            cached.elements[&score_id].text.as_ref().unwrap().plain_text,
            "SCORE: 1250  AMMO: 24"
        );
        assert!(
            (cached.elements[&health_id]
                .progress
                .as_ref()
                .unwrap()
                .fraction
                - 0.825)
                .abs()
                < 1e-6
        );
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().hits, 0);
        assert!(cache.stats().typed_binding_hits >= 4);
        assert_eq!(cache.stats().json_binding_fallbacks, 0);

        // 2) Steady-state re-evaluation hits cache without recomputing layout.
        for _ in 0..10 {
            let hit = resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap();
            assert_eq!(hit, &uncached);
        }
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().hits, 10);

        // 3) Mutating bound resource invalidates cache and stays bit-exact with uncached.
        engine = engine
            .edited_candidate(|world| {
                let res = world.resource_mut::<HudTelemetryResource>().unwrap();
                res.score = 9999;
                res.health = 45.0;
                Ok(())
            })
            .unwrap();
        let uncached_2 = resolve_world_ui_layout(engine.world(), &request).unwrap();
        let cached_2 =
            resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap();
        assert_eq!(cached_2, &uncached_2);
        assert_eq!(
            cached_2.elements[&score_id]
                .text
                .as_ref()
                .unwrap()
                .plain_text,
            "SCORE: 9999  AMMO: 24"
        );
        assert!(
            (cached_2.elements[&health_id]
                .progress
                .as_ref()
                .unwrap()
                .fraction
                - 0.45)
                .abs()
                < 1e-6
        );
        assert_eq!(cache.stats().misses, 2);

        // 4) Mutating scroll offset hits the O(N) scroll fast-path without re-measuring text
        //    and remains bit-exact with the uncached solver.
        request.scroll.insert(scroll_id.clone(), [0., 96.]);
        let uncached_3 = resolve_world_ui_layout(engine.world(), &request).unwrap();
        let cached_3 =
            resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap();
        assert_eq!(cached_3, &uncached_3);
        assert_eq!(cache.stats().misses, 2);
        assert_eq!(cache.stats().scroll_fast_hits, 1);

        // 5) Mutating UiState text invalidates cache and matches uncached.
        engine = engine
            .edited_candidate(|world| {
                world.insert(
                    &row0_id,
                    UiState {
                        text: "Objective #00: COMPLETED".into(),
                        visible: true,
                    },
                )
            })
            .unwrap();
        let uncached_4 = resolve_world_ui_layout(engine.world(), &request).unwrap();
        let cached_4 =
            resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap();
        assert_eq!(cached_4, &uncached_4);
        assert_eq!(cache.stats().misses, 3);

        // 6) Verify layout caching never alters simulation state_hash().
        let hash_after_check = engine.state_hash().unwrap();
        let _ = resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_after_check);
        assert_ne!(hash_before, hash_after_check); // confirms our test mutations took effect
    }

    #[test]
    fn a_respawned_element_invalidates_the_cached_focus_lifetimes() {
        let new_id = "82540000-0000-4000-8000-000000000900";
        let definition = EntityDef {
            label: "Control".into(),
            parent: None,
            components: BTreeMap::from([(
                UI.into(),
                json!({"kind":"button","text":"Go","rect":[1,1,80,40]}),
            )]),
        };
        let engine = build_multi_panel_hud_engine(4)
            .edited_candidate(|world| world.spawn(new_id, definition.clone()).map(|_| ()))
            .unwrap();
        let request = UiLayoutRequest {
            device: None,
            viewport: [1280., 720.],
            scroll: BTreeMap::new(),
        };
        let mut cache = UiLayoutCache::new();
        let before = resolve_world_ui_layout(engine.world(), &request).unwrap();
        assert_eq!(
            resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap(),
            &before
        );
        let engine = engine
            .edited_candidate(|world| {
                world.despawn(new_id)?;
                world.spawn(new_id, definition.clone()).map(|_| ())
            })
            .unwrap();
        let after = resolve_world_ui_layout(engine.world(), &request).unwrap();
        assert_ne!(before.routing.lifetimes, after.routing.lifetimes);
        assert_eq!(
            resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap(),
            &after
        );
    }

    #[test]
    fn scroll_fast_path_matches_uncached_under_motion_keys_and_container_text() {
        let root_id = format!("82540000-0000-4000-8000-{:012x}", 1u32);
        let scroll_id = format!("82540000-0000-4000-8000-{:012x}", 6u32);
        let engine = build_multi_panel_hud_engine(32)
            .edited_candidate(|world| world.insert(&root_id, crate::UiMotion { offset: [0., 40.] }))
            .unwrap();
        let request = |y: f32| UiLayoutRequest {
            device: None,
            viewport: [1280., 720.],
            scroll: BTreeMap::from([(scroll_id.clone(), [0., y])]),
        };
        let uncached = |engine: &engine_core::Engine, y: f32| {
            resolve_world_ui_layout(engine.world(), &request(y)).unwrap()
        };

        let mut cache = UiLayoutCache::new();
        for y in [0., 96.] {
            assert_eq!(
                resolve_world_ui_layout_cached(engine.world(), &request(y), &mut cache).unwrap(),
                &uncached(&engine, y)
            );
        }
        assert_eq!(cache.stats().scroll_fast_hits, 1);

        // Keyed, then unkeyed at another scroll, then keyed at the first one again.
        let projections = BTreeMap::new();
        for (key, y) in [(Some(1), 0.), (None, 96.), (Some(1), 0.)] {
            let cached = match key {
                Some(key) => cache.resolve_world_projected_with_key(
                    engine.world(),
                    &request(y),
                    &projections,
                    key,
                ),
                None => cache.resolve_world_projected(engine.world(), &request(y), &projections),
            };
            assert_eq!(cached.unwrap(), &uncached(&engine, y), "{key:?} {y}");
        }

        // Text owned by the scroll container is floored after scrolling.
        let engine = engine
            .edited_candidate(|world| {
                world.get_mut::<UiElement>(&scroll_id).unwrap().text = "Quest feed".into();
                world.insert(&scroll_id, UiText::default())
            })
            .unwrap();
        resolve_world_ui_layout_cached(engine.world(), &request(0.), &mut cache).unwrap();
        let fast = cache.stats().scroll_fast_hits;
        assert_eq!(
            resolve_world_ui_layout_cached(engine.world(), &request(0.5), &mut cache).unwrap(),
            &uncached(&engine, 0.5)
        );
        assert_eq!(cache.stats().scroll_fast_hits, fast);
    }

    #[test]
    fn bench_engine_ui_cached_vs_uncached_multi_panel_hud() {
        use std::time::Instant;

        let engine = build_multi_panel_hud_engine(48);
        let scroll_id = format!("82540000-0000-4000-8000-{:012x}", 6u32);
        let request = UiLayoutRequest {
            device: None,
            viewport: [3840., 2160.],
            scroll: BTreeMap::from([(scroll_id, [0., 64.])]),
        };

        let mut cache = UiLayoutCache::new();
        cache.register_typed_resource::<HudTelemetryResource, _>(HUD_RES, |hud, ptr| match ptr {
            "/score" => Some(UiBoundValue::U64(hud.score)),
            "/health" => Some(UiBoundValue::F32(hud.health)),
            "/ammo" => Some(UiBoundValue::U64(u64::from(hud.ammo))),
            "/zone" => Some(UiBoundValue::Str(Cow::Owned(hud.zone.clone()))),
            _ => None,
        });
        let baseline = resolve_world_ui_layout(engine.world(), &request).unwrap();
        assert_eq!(
            resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap(),
            &baseline
        );

        let iters = 200u32;
        let t_uncached = Instant::now();
        for _ in 0..iters {
            let r = resolve_world_ui_layout(engine.world(), &request).unwrap();
            std::hint::black_box(r.elements.len());
        }
        let uncached_us = t_uncached.elapsed().as_secs_f64() * 1e6 / f64::from(iters);

        let t_cached = Instant::now();
        for _ in 0..iters {
            let r = resolve_world_ui_layout_cached(engine.world(), &request, &mut cache).unwrap();
            std::hint::black_box(r.elements.len());
        }
        let cached_us = t_cached.elapsed().as_secs_f64() * 1e6 / f64::from(iters);

        let projections = BTreeMap::new();
        let _ = cache
            .resolve_world_projected_with_key(engine.world(), &request, &projections, 1)
            .unwrap();
        let t_keyed = Instant::now();
        for _ in 0..iters {
            let r = cache
                .resolve_world_projected_with_key(engine.world(), &request, &projections, 1)
                .unwrap();
            std::hint::black_box(r.elements.len());
        }
        let keyed_us = t_keyed.elapsed().as_secs_f64() * 1e6 / f64::from(iters);

        let mut scroll_req = request.clone();
        let scroll_id = scroll_req.scroll.keys().next().cloned().unwrap();
        let t_scroll = Instant::now();
        for i in 0..iters {
            scroll_req
                .scroll
                .insert(scroll_id.clone(), [0., ((i * 7) % 600) as f32]);
            let r = cache
                .resolve_world_projected_with_key(engine.world(), &scroll_req, &projections, 1)
                .unwrap();
            std::hint::black_box(r.elements.len());
        }
        let scroll_us = t_scroll.elapsed().as_secs_f64() * 1e6 / f64::from(iters);
        assert!(cache.stats().scroll_fast_hits >= u64::from(iters) - 1);

        eprintln!(
            "[engine_ui layout bench 54-node HUD] uncached: {uncached_us:.1} us/eval | cached (full fingerprint): {cached_us:.1} us/eval ({:.1}x) | cached (scroll fast-path): {scroll_us:.1} us/eval ({:.1}x) | cached (world_key): {keyed_us:.2} us/eval ({:.1}x)",
            uncached_us / cached_us.max(0.01),
            uncached_us / scroll_us.max(0.01),
            uncached_us / keyed_us.max(0.01),
        );
    }
}
