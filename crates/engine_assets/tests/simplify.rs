#[allow(dead_code)]
#[path = "../examples/support/simplification.rs"]
mod fixture;
use engine_assets::{
    CharacterAsset,
    simplify::{SimplifyOptions, prepare},
};
use fixture::{grid, support};

#[test]
fn deterministic_compaction_preserves_borders_and_reports_constraints() {
    let bytes = grid();
    let options = SimplifyOptions {
        target_triangles: 64,
        max_error: 2.,
    };
    let a = prepare(&bytes, 0, 0, &options).unwrap();
    let b = prepare(&bytes, 0, 0, &options).unwrap();
    assert_eq!(a.glb, b.glb);
    assert!(a.report.triangles <= 64, "{:?}", a.report);
    assert!(a.glb.len() < bytes.len());
    assert!(a.report.maximum_displacement <= 2.);
    let asset = CharacterAsset::parse(&a.glb).unwrap();
    for x in 0..9 {
        for v in [
            [x as f32, 0., 0.],
            [x as f32, 0., 8.],
            [0., 0., x as f32],
            [8., 0., x as f32],
        ] {
            assert!(asset.primitives[0].vertices.iter().any(|p| p.position == v));
        }
    }
    let constrained = prepare(
        &bytes,
        0,
        0,
        &SimplifyOptions {
            target_triangles: 16,
            max_error: 0.,
        },
    )
    .unwrap();
    assert!(!constrained.report.target_reached);
    assert_eq!(constrained.report.triangles, 128);
    assert!(
        prepare(
            &bytes,
            0,
            0,
            &SimplifyOptions {
                target_triangles: 0,
                max_error: 2.
            }
        )
        .is_err()
    );
}
#[test]
fn rejects_skin_and_unknown_selection() {
    assert!(
        prepare(
            &support::Fixture::new().bytes(),
            0,
            0,
            &SimplifyOptions {
                target_triangles: 1,
                max_error: 1.
            }
        )
        .is_err()
    );
    assert!(
        prepare(
            &grid(),
            99,
            0,
            &SimplifyOptions {
                target_triangles: 1,
                max_error: 1.
            }
        )
        .is_err()
    );
}
