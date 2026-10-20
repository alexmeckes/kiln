use engine_model::{DebugCircle, DebugDraw, DebugLine, Scene, builtin_registry};
use serde_json::json;
#[test]
fn debug_data_has_atomic_edits_explicit_lifetime_and_exact_numeric_roundtrip() {
    let mut draw = DebugDraw::default();
    draw.add_line(DebugLine {
        start: [0.; 3],
        end: [1., 0., 0.],
        color: [1., 0., 0.],
    })
    .unwrap();
    draw.add_circle(DebugCircle {
        center: [0.; 3],
        normal: [0., 0., 1.],
        radius: 0.001,
        color: [0., 1., 0.],
    })
    .unwrap();
    let before = draw.clone();
    let invalid = DebugLine {
        start: [f64::NAN; 3],
        end: [0.; 3],
        color: [1.; 3],
    };
    assert!(draw.replace(vec![invalid], vec![]).is_err());
    assert_eq!(draw, before);
    assert_eq!(
        serde_json::from_value::<DebugDraw>(serde_json::to_value(&draw).unwrap()).unwrap(),
        draw
    );
    draw.clear();
    assert_eq!(draw.segment_count(), 0);
    assert!(draw.depth_test);
    assert!(!draw.local);
}
#[test]
fn complete_candidate_budget_counts_dormant_geometry_and_rejects_bad_fields() {
    let mut entities = serde_json::Map::new();
    for i in 0..9 {
        entities.insert(format!("ed000000-0000-4000-8000-{i:012}"),json!({"label":"diagnostics","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            "engine.presentation@1":{"active":false,"role":"diagnostic"},
            "engine.debug_draw@1":{"circles":vec![json!({"center":[0,0,0],"normal":[0,1,0],"radius":1,"color":[1,0,0]});16]}
        }}));
    }
    let scene:Scene=serde_json::from_value(json!({"schema_version":1,"id":"ed000000-0000-4000-8000-999999999999","label":"capacity","entities":entities})).unwrap();
    assert!(
        scene
            .validate_with_registry(&builtin_registry())
            .iter()
            .any(|d| d.code == "debug_draw_capacity")
    );
    for value in [
        json!({"circles":[{"center":[0,0,0],"normal":[0,0,0],"radius":1,"color":[1,1,1]}]}),
        json!({"lines":[{"start":[0,0,0],"end":[0,0,0],"color":[1.0000000001,0,0]}]}),
        json!({"duration_ticks":4}),
    ] {
        assert!(
            !builtin_registry()
                .validate_component("engine.debug_draw@1", &value)
                .is_empty()
        );
    }
}
