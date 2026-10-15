use engine_model::{TerrainDefinition, TerrainLayer};
use std::collections::BTreeMap;
fn source() -> TerrainDefinition {
    TerrainDefinition {
        holes: vec![],
        lod_transition: 0.,
        samples: [9, 9],
        size: [8., 8.],
        heights: (0..81).map(|i| (i % 9) as f32 * 0.1).collect(),
        layers: vec![
            TerrainLayer {
                texture: None,
                color: [1., 0., 0.],
                roughness: 0.2,
                metallic: 0.,
            },
            TerrainLayer {
                texture: None,
                color: [0., 0., 1.],
                roughness: 0.8,
                metallic: 1.,
            },
        ],
        weights: vec![[0.25, 0.75, 0., 0.]; 81],
        lod_distances: vec![10., 30.],
    }
}
#[test]
fn every_lod_preserves_exact_boundary_chain_and_winding() {
    let s = source();
    let mut boundary = None;
    let mut previous = usize::MAX;
    for tier in 0..3 {
        let m = s.mesh(tier).unwrap();
        assert!(m.indices.len() < previous);
        previous = m.indices.len();
        let mut edges = BTreeMap::new();
        for t in m.indices.as_chunks::<3>().0.iter() {
            let [a, b, c] =
                [t[0], t[1], t[2]].map(|i| glam::Vec3::from_array(m.vertices[i as usize].position));
            assert!((b - a).cross(c - a).y > 0.);
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
            }
        }
        assert!(edges.values().all(|n| *n == 1 || *n == 2));
        let outer: Vec<_> = edges
            .into_iter()
            .filter(|(_, n)| *n == 1)
            .map(|(e, _)| e)
            .collect();
        assert_eq!(outer.len(), 32);
        if let Some(ref expected) = boundary {
            assert_eq!(&outer, expected);
        } else {
            boundary = Some(outer);
        }
        assert_eq!(m.vertices[40].color, [0.25, 0., 0.75]);
        assert!((m.vertices[40].roughness - 0.65).abs() < 1e-6);
    }
    assert_eq!(s.tier(9.999), 0);
    assert_eq!(s.tier(10.), 1);
    assert_eq!(s.tier(30.), 2);
}
#[test]
fn source_identity_and_bounds_reject_malformed_or_ambiguous_data() {
    let s = source();
    let hash = s.source_hash().unwrap();
    let mut changed = s.clone();
    changed.heights[40] += 1.;
    assert_ne!(hash, changed.source_hash().unwrap());
    for mutate in [
        |s: &mut TerrainDefinition| s.heights.pop().map(|_| ()).unwrap(),
        |s: &mut TerrainDefinition| s.samples = [8, 9],
        |s: &mut TerrainDefinition| s.weights[0] = [0., 0., 0., 1.],
        |s: &mut TerrainDefinition| s.lod_distances = vec![30., 10.],
    ] {
        let mut bad = s.clone();
        mutate(&mut bad);
        assert!(bad.validate().is_err());
    }
}
#[test]
fn brushes_are_guarded_atomic_and_holes_preserve_render_topology() {
    use engine_model::TerrainBrush;
    let s = source();
    let hash = s.source_hash().unwrap();
    let carved = s
        .brushed(
            &hash,
            &[
                TerrainBrush::Raise {
                    center: [0., 0.],
                    radius: 2.,
                    delta: 3.,
                },
                TerrainBrush::Cut {
                    center: [0.5, 0.5],
                    radius: 0.2,
                },
            ],
        )
        .unwrap();
    assert_eq!(carved.heights[40], s.heights[40] + 3.);
    assert_eq!(
        carved.mesh(0).unwrap().indices.len(),
        s.mesh(0).unwrap().indices.len() - 6
    );
    assert_eq!(carved.tier(1000.), 0);
    assert!(
        s.brushed(
            "stale",
            &[TerrainBrush::Cut {
                center: [0., 0.],
                radius: 1.
            }]
        )
        .is_err()
    );
    assert!(
        s.brushed(
            &hash,
            &[TerrainBrush::Raise {
                center: [0., 0.],
                radius: 1.,
                delta: 2000.
            }]
        )
        .is_err()
    );
    assert_eq!(s.source_hash().unwrap(), hash);
    let filled = carved
        .brushed(
            &carved.source_hash().unwrap(),
            &[TerrainBrush::Fill {
                center: [0.5, 0.5],
                radius: 0.2,
            }],
        )
        .unwrap();
    assert_eq!(
        filled.mesh(0).unwrap().indices.len(),
        s.mesh(0).unwrap().indices.len()
    );
}
#[test]
fn continuous_lod_reaches_coarse_planes_without_changing_source_or_edges() {
    let mut s = source();
    s.lod_transition = 0.25;
    for (i, h) in s.heights.iter_mut().enumerate() {
        *h = ((i * 37) % 19) as f32 / 5.;
    }
    let hash = s.source_hash().unwrap();
    assert_eq!(s.lod_sample(7.5), (0, 0.));
    assert_eq!(s.lod_sample(8.75), (0, 0.5));
    assert_eq!(s.lod_sample(10.), (1, 0.));
    for tier in 0..2 {
        let transition = s.transition_mesh(tier).unwrap();
        let coarse = s.mesh(tier + 1).unwrap();
        for v in &transition.vertices {
            let p = glam::Vec3::new(v.position[0], v.target_height, v.position[2]);
            let on_plane = coarse.indices.as_chunks::<3>().0.iter().any(|tri| {
                let [a, b, c] = [tri[0], tri[1], tri[2]]
                    .map(|i| glam::Vec3::from_array(coarse.vertices[i as usize].position));
                let n = (b - a).cross(c - a);
                let bounds = (0..3).all(|axis| {
                    axis == 1
                        || (p[axis] >= a[axis].min(b[axis]).min(c[axis]) - 1e-5
                            && p[axis] <= a[axis].max(b[axis]).max(c[axis]) + 1e-5)
                });
                bounds && n.dot(p - a).abs() < 1e-4
            });
            assert!(on_plane, "morph target must reach a coarse triangle plane");
            if v.position[0].abs() == 4. || v.position[2].abs() == 4. {
                assert!((v.position[1] - v.target_height).abs() < 1e-5);
            }
        }
        // No missing or overlapping XZ coverage after triangle clipping.
        let area: f32 = transition
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]]
                    .map(|i| glam::Vec3::from_array(transition.vertices[i as usize].position));
                (b - a).cross(c - a).y * 0.5
            })
            .sum();
        assert!((area - 64.).abs() < 1e-3, "coverage={area}");
    }
    assert_eq!(s.source_hash().unwrap(), hash);
}
