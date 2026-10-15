use engine_model::{MeshLevel, MeshLodDefinition};
#[test]
fn explicit_tier_boundaries_and_transition_intervals() {
    let source = MeshLodDefinition {
        levels: vec![
            MeshLevel {
                asset: "a".repeat(64),
                node_index: Some(0),
                min_distance: 0.,
            },
            MeshLevel {
                asset: "b".repeat(64),
                node_index: Some(0),
                min_distance: 10.,
            },
            MeshLevel {
                asset: "c".repeat(64),
                node_index: None,
                min_distance: 30.,
            },
        ],
        transition: 0.2,
    };
    source.validate().unwrap();
    assert_eq!(source.sample(0.), (0, 0.));
    assert_eq!(source.sample(9.), (0, 0.5));
    assert_eq!(source.sample(10.), (1, 0.));
    assert_eq!(source.sample(28.), (1, 0.5));
    assert_eq!(source.sample(30.), (2, 0.));
    let mut invalid = source.clone();
    invalid.levels[1].min_distance = 0.;
    assert!(invalid.validate().is_err());
    invalid = source;
    invalid.transition = 1.;
    assert!(invalid.validate().is_err());
}
