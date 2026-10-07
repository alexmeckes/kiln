#[path = "../examples/support/blend_2d_demo.rs"]
mod demo;
use engine_core::{Engine, InputState, SystemDescriptor, Transform};
use engine_features::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
fn component<'a>(source: &'a mut engine_model::Scene, name: &str) -> &'a mut Value {
    source
        .entities
        .get_mut(demo::ROOT)
        .unwrap()
        .components
        .get_mut(name)
        .unwrap()
}
fn graph(positions: &[[f32; 2]], triangles: &[[usize; 3]]) -> AnimationBlendGraph {
    let mut nodes: BTreeMap<_, _> = positions
        .iter()
        .enumerate()
        .map(|(i, _)| {
            (
                format!("pose_{i}"),
                BlendNode::Clip {
                    clip: format!("pose_{i}"),
                },
            )
        })
        .collect();
    nodes.insert(
        "move".into(),
        BlendNode::Blend2d {
            parameters: ["x".into(), "y".into()],
            samples: positions
                .iter()
                .enumerate()
                .map(|(i, position)| BlendSample2d {
                    position: *position,
                    node: format!("pose_{i}"),
                })
                .collect(),
            triangles: triangles.to_vec(),
        },
    );
    AnimationBlendGraph {
        root: "move".into(),
        nodes,
        autoplay: true,
    }
}
fn at(mut source: engine_model::Scene, x: f64, y: f64) -> Engine {
    component(&mut source, ANIMATION_PARAMETERS)["values"] = json!({"x":x,"y":y});
    demo::builder().unwrap().build(source, 17).unwrap()
}
fn weights(run: &Engine) -> &BTreeMap<String, f32> {
    &run.world()
        .get::<AnimationBlendState>(demo::ROOT)
        .unwrap()
        .weights["move"]
}
fn pose(run: &Engine) -> &Transform {
    run.world().get::<Transform>(demo::HIP).unwrap()
}
#[test]
fn exact_vertices_edges_interiors_and_outside_projection_have_observable_weights() {
    for (index, position) in demo::POSITIONS.iter().enumerate() {
        let run = at(demo::scene(false), position[0] as f64, position[1] as f64);
        for sample in 0..5 {
            assert_eq!(
                weights(&run)[&format!("pose_{sample}")],
                if sample == index { 1. } else { 0. }
            );
        }
        assert_eq!(
            pose(&run).rotation,
            glam::Quat::from_rotation_y(position[0] * 0.4 + position[1] * 0.2).to_array()
        );
        assert_eq!(pose(&run).scale, [1. + index as f32 * 0.1, 1., 1.]);
    }
    for (point, expected) in [
        ([0.5, 0.], [0.5, 0.5, 0., 0., 0.]),
        ([0.25, 0.25], [0.5, 0.25, 0.25, 0., 0.]),
        ([2., 2.], [0., 0.5, 0.5, 0., 0.]),
        ([-2., 0.], [0., 0., 0., 1., 0.]),
    ] {
        let run = at(demo::scene(false), point[0], point[1]);
        assert_eq!(
            weights(&run).values().copied().collect::<Vec<_>>(),
            expected
        );
    }
}
#[test]
fn huge_allowed_parameters_keep_small_nearest_boundary_differences() {
    let mut source = demo::scene(false);
    *component(&mut source, ANIMATION_BLEND_GRAPH) = json!(graph(
        &[[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        &[[0, 1, 2], [0, 2, 3]]
    ));
    let run = at(source, 1e12, 0.75);
    assert_eq!(
        weights(&run),
        &BTreeMap::from([
            ("pose_0".into(), 0.),
            ("pose_1".into(), 0.25),
            ("pose_2".into(), 0.75),
            ("pose_3".into(), 0.)
        ])
    );
}
#[test]
fn triangle_order_and_cyclic_corner_order_do_not_change_pose_or_weights() {
    for point in [[0.2, 0.3], [0.5, 0.], [-0.5, 0.5], [0., 0.], [2., 2.]] {
        let normal = at(demo::scene(false), point[0], point[1]);
        let mut source = demo::scene(false);
        component(&mut source, ANIMATION_BLEND_GRAPH)["nodes"]["move"]["triangles"] =
            json!([[4, 1, 0], [3, 4, 0], [2, 3, 0], [1, 2, 0]]);
        let reordered = at(source, point[0], point[1]);
        assert_eq!(pose(&normal), pose(&reordered));
        assert_eq!(weights(&normal), weights(&reordered));
    }
}
#[test]
fn quaternion_blend_approaches_shared_edge_without_vanishing_reference_jump() {
    let mut source = demo::scene(false);
    *component(&mut source, ANIMATION_BLEND_GRAPH) =
        json!(graph(&[[0., 0.], [1., 0.], [0., 1.]], &[[0, 1, 2]]));
    for (index, angle) in [0., 170_f32.to_radians(), -170_f32.to_radians()]
        .into_iter()
        .enumerate()
    {
        component(&mut source, RIG)["clips"][format!("pose_{index}")]["tracks"][1]["keys"][0]["value"] =
            json!(glam::Quat::from_rotation_y(angle).to_array());
    }
    let edge = at(source.clone(), 0.5, 0.5);
    let interior = at(source, 0.499995, 0.499995);
    let edge_rotation = glam::Quat::from_array(pose(&edge).rotation);
    let interior_rotation = glam::Quat::from_array(pose(&interior).rotation);
    assert!(edge_rotation.y.abs() > 0.99999);
    assert!(
        edge_rotation.dot(interior_rotation).abs() > 0.99999,
        "edge {:?}, interior {:?}",
        edge_rotation,
        interior_rotation
    );
}
#[test]
fn topology_rejects_degeneracy_crossings_holes_concavity_and_unused_samples() {
    let valid = graph(&[[0., 0.], [1., 0.], [0., 1.]], &[[0, 1, 2]]);
    validate_blend_graph(&valid).unwrap();
    for invalid in [
        graph(&[[0., 0.], [1., 0.], [0., 1.]], &[[0, 2, 1]]),
        graph(&[[0., 0.], [1., 0.], [2., 0.]], &[[0, 1, 2]]),
        graph(&[[0., 0.], [1., 0.], [1., 1e-10]], &[[0, 1, 2]]),
        graph(&[[0., 0.], [1., 0.], [0., 1.]], &[[0, 1, 2], [0, 1, 2]]),
        graph(&[[0., 0.], [1., 0.], [0., 1.]], &[[0, 1, 3]]),
        graph(&[[0., 0.], [1., 0.], [0., 1.], [1., 1.]], &[[0, 1, 2]]),
        graph(
            &[[0., 0.], [1., 0.], [0., 1.], [1., 0.]],
            &[[0, 1, 2], [0, 3, 2]],
        ),
        graph(
            &[[0., 0.], [2., 0.], [0., 2.], [2., 2.]],
            &[[0, 1, 2], [0, 1, 3]],
        ),
        graph(
            &[[0., 0.], [1., 0.], [0., 1.], [3., 0.], [4., 0.], [3., 1.]],
            &[[0, 1, 2], [3, 4, 5]],
        ),
        graph(
            &[[0., 0.], [2., 0.], [1., 0.5], [0., 2.]],
            &[[0, 1, 2], [0, 2, 3]],
        ),
        // A conforming ring has two boundary loops rather than a filled domain.
        graph(
            &[
                [0., 0.],
                [3., 0.],
                [3., 3.],
                [0., 3.],
                [1., 1.],
                [2., 1.],
                [2., 2.],
                [1., 2.],
            ],
            &[
                [0, 1, 5],
                [0, 5, 4],
                [1, 2, 6],
                [1, 6, 5],
                [2, 3, 7],
                [2, 7, 6],
                [3, 0, 4],
                [3, 4, 7],
            ],
        ),
        // Nonconforming subdivision: sample3 lies inside another face's edge.
        graph(
            &[[0., 0.], [2., 0.], [0., 2.], [1., 0.], [1., -1.]],
            &[[0, 1, 2], [3, 0, 4], [1, 3, 4]],
        ),
    ] {
        assert!(validate_blend_graph(&invalid).is_err(), "{invalid:?}");
    }
}
#[test]
fn parameter_count_types_and_duplicate_axis_names_fail_before_startup() {
    let mut source = demo::scene(false);
    component(&mut source, ANIMATION_PARAMETERS)["values"]["y"] = json!(true);
    assert!(demo::builder().unwrap().build(source, 17).is_err());
    let mut excessive = graph(&[[0., 0.], [1., 0.], [0., 1.]], &[[0, 1, 2]]);
    excessive.nodes.remove("move");
    for i in 0..33 {
        let name = format!("blend_{i}");
        excessive.nodes.insert(
            name.clone(),
            BlendNode::Blend2d {
                parameters: [format!("x_{i}"), format!("y_{i}")],
                samples: vec![
                    BlendSample2d {
                        position: [0., 0.],
                        node: if i == 0 {
                            "pose_0".into()
                        } else {
                            format!("blend_{}", i - 1)
                        },
                    },
                    BlendSample2d {
                        position: [1., 0.],
                        node: "pose_1".into(),
                    },
                    BlendSample2d {
                        position: [0., 1.],
                        node: "pose_2".into(),
                    },
                ],
                triangles: vec![[0, 1, 2]],
            },
        );
        excessive.root = name;
    }
    assert!(
        validate_blend_graph(&excessive)
            .unwrap_err()
            .contains("64 distinct")
    );
    let mut duplicate = graph(&[[0., 0.], [1., 0.], [0., 1.]], &[[0, 1, 2]]);
    if let BlendNode::Blend2d { parameters, .. } = duplicate.nodes.get_mut("move").unwrap() {
        parameters[1] = parameters[0].clone();
    }
    assert!(validate_blend_graph(&duplicate).is_err());
}
#[test]
fn pose_and_root_motion_use_identical_selection_and_pairwise_arithmetic() {
    for [x, y] in [[0.2, 0.3], [0.5, 0.], [2., 2.], [-0.75, 0.25], [0., -1.]] {
        let mut visual = demo::builder()
            .unwrap()
            .build(demo::scene(false), 17)
            .unwrap();
        let mut extracted = demo::builder()
            .unwrap()
            .build(demo::scene(true), 17)
            .unwrap();
        visual.step(demo::input(&[("x", x), ("y", y)])).unwrap();
        extracted.step(demo::input(&[("x", x), ("y", y)])).unwrap();
        let delta = extracted
            .world()
            .get::<RootMotionState>(demo::ROOT)
            .unwrap()
            .delta;
        assert_eq!(
            delta,
            [
                pose(&visual).translation[0],
                0.,
                pose(&visual).translation[2]
            ]
        );
        assert_eq!(weights(&visual), weights(&extracted));
        assert_eq!(pose(&visual).rotation, pose(&extracted).rotation);
        assert_eq!(pose(&extracted).translation, [0., 1., 0.]);
        assert!(visual.world().events().is_empty());
    }
}
#[test]
fn pause_pending_parameters_control_and_full_checkpoint_continuation_are_exact() {
    let source = demo::scene(true);
    let mut run = demo::builder().unwrap().build(source.clone(), 17).unwrap();
    run.advance(11, demo::input(&[("x", 0.25), ("y", 0.5)]))
        .unwrap();
    run.step(demo::input(&[("pause", 1.), ("x", -1.)])).unwrap();
    let before = pose(&run).clone();
    let sampled = run
        .world()
        .get::<AnimationBlendState>(demo::ROOT)
        .unwrap()
        .clone();
    run.step(demo::input(&[("x", 0.), ("y", -1.)])).unwrap();
    assert_eq!(pose(&run), &before);
    assert_eq!(
        run.world().get::<AnimationBlendState>(demo::ROOT),
        Some(&sampled)
    );
    let cp =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = demo::builder()
        .unwrap()
        .restore_checkpoint(source, cp)
        .unwrap();
    for tick in 0..30 {
        let mut input = demo::input(&[("x", 0.125 * (tick % 9) as f32), ("y", -0.75)]);
        for (at, name) in [(0, "sample"), (2, "seek"), (4, "restart"), (6, "resume")] {
            if tick == at {
                input.actions.insert(name.into(), 1.);
            }
        }
        run.step(input.clone()).unwrap();
        restored.step(input).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}
#[test]
fn malformed_live_topology_fails_before_sample_writes() {
    let mut b = demo::builder().unwrap();
    b.add_system(
        SystemDescriptor::new("invalid.topology").before("features.animation_blend"),
        |world, _| {
            let graph = world.get_mut::<AnimationBlendGraph>(demo::ROOT).unwrap();
            if let BlendNode::Blend2d { triangles, .. } = graph.nodes.get_mut("move").unwrap() {
                triangles[0] = [0, 0, 999];
            }
            Ok(())
        },
    )
    .unwrap();
    let mut run = b.build(demo::scene(false), 17).unwrap();
    let before = pose(&run).clone();
    let state = run
        .world()
        .get::<AnimationBlendState>(demo::ROOT)
        .unwrap()
        .clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run.step(InputState::default())
    }));
    assert!(result.is_ok());
    assert!(result.unwrap().is_err());
    assert_eq!(pose(&run), &before);
    assert_eq!(
        run.world().get::<AnimationBlendState>(demo::ROOT),
        Some(&state)
    );
}
#[test]
fn resigned_coefficients_parameters_and_pose_tampering_are_rejected_atomically() {
    let mut run = at(demo::scene(false), 0.25, 0.25);
    let before = run.checkpoint().unwrap();
    for variant in 0..3 {
        let mut cp = before.clone();
        if variant == 2 {
            cp.scene
                .entities
                .get_mut(demo::HIP)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["scale"] = json!([2, 2, 2]);
        } else {
            let state = component(&mut cp.scene, ANIMATION_BLEND_STATE);
            if variant == 0 {
                state["weights"]["move"]["pose_0"] = json!(1);
            } else {
                state["sampled_parameters"]["x"] = json!(0.75);
            }
        }
        cp.checksum = engine_core::canonical_hash(&(
            cp.format,
            &cp.engine,
            &cp.catalog_hash,
            &cp.scene_revision,
            cp.tick,
            cp.seed,
            &cp.scene,
            &cp.resources,
            &cp.events,
        ))
        .unwrap();
        assert!(run.restore(cp).is_err());
        assert_eq!(run.checkpoint().unwrap(), before);
    }
}
