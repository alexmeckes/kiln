use engine_features::*;
fn ray(origin: [f32; 3], direction: [f32; 3]) -> PointerRay {
    PointerRay { origin, direction }
}
#[test]
fn explicit_planes_intersect_world_rays_and_normalize_actions() {
    let ray = ray([2., 10., -3.], [0., -1., 0.]);
    assert_eq!(
        pointer_plane_point(&ray, [0., 1., 0.], 2.).unwrap(),
        Some([2., 2., -3.])
    );
    let maps = InputMap {
        pointer_lock: false,
        bindings: vec![
            InputBinding::PointerPlaneAxis {
                axis: PointerAxis3d::X,
                normal: [0., 1., 0.],
                offset: 2.,
                action: "aim_x".into(),
                min: -10.,
                max: 10.,
            },
            InputBinding::PointerPlaneAxis {
                axis: PointerAxis3d::Z,
                normal: [0., 1., 0.],
                offset: 2.,
                action: "aim_z".into(),
                min: -10.,
                max: 10.,
            },
        ],
    };
    let sample = InputSample {
        pointer_ray: Some(ray),
        ..Default::default()
    };
    let mapped = map_input(&maps, &sample).unwrap();
    assert!((mapped.action("aim_x") - 0.2).abs() < 1e-6);
    assert!((mapped.action("aim_z") + 0.3).abs() < 1e-6);
    let restored: InputSample =
        serde_json::from_str(&serde_json::to_string(&sample).unwrap()).unwrap();
    assert_eq!(map_input(&maps, &restored).unwrap(), mapped);
    assert_eq!(
        map_input(&maps, &InputSample::default())
            .unwrap()
            .action("aim_x"),
        0.
    );
}
#[test]
fn parallel_behind_eye_and_far_intersections_release_the_pointer() {
    for ray in [
        ray([0., 1., 0.], [1., 0., 0.]),
        ray([0., 1., 0.], [0., 1., 0.]),
        ray([1_000_000., 1., 0.], [0., -1., 0.]),
    ] {
        assert_eq!(pointer_plane_point(&ray, [0., 1., 0.], 0.).unwrap(), None);
    }
    assert!(pointer_plane_point(&ray([0., 1., 0.], [0., -2., 0.]), [0., 1., 0.], 0.).is_err());
    assert!(pointer_plane_point(&ray([0., 1., 0.], [0., -1., 0.]), [0.; 3], 0.).is_err());
    assert!(
        pointer_plane_point(&ray([0., f32::NAN, 0.], [0., -1., 0.]), [0., 1., 0.], 0.).is_err()
    );
}
#[test]
fn legacy_xy_pointer_stays_independent_and_new_binding_bounds_are_checked() {
    let map = InputMap {
        pointer_lock: false,
        bindings: vec![InputBinding::PointerAxis {
            axis: MouseAxis::X,
            action: "legacy".into(),
            min: -10.,
            max: 10.,
        }],
    };
    let sample = InputSample {
        pointer_ray: Some(ray([3., 2., 1.], [0., -1., 0.])),
        ..Default::default()
    };
    assert_eq!(map_input(&map, &sample).unwrap().action("legacy"), 0.);
    for (normal, offset, min, max) in [
        ([0.; 3], 0., -1., 1.),
        ([0., 2., 0.], 0., -1., 1.),
        ([0., 1., 0.], f32::INFINITY, -1., 1.),
        ([0., 1., 0.], 0., 1., 1.),
    ] {
        assert!(
            validate_input_map(&InputMap {
                pointer_lock: false,
                bindings: vec![InputBinding::PointerPlaneAxis {
                    axis: PointerAxis3d::Y,
                    normal,
                    offset,
                    min,
                    max,
                    action: "aim".into()
                }]
            })
            .is_err()
        );
    }
}

#[test]
fn pointer_capture_opt_in_defaults_off_and_does_not_change_mapping() {
    let old: InputMap = serde_json::from_value(serde_json::json!({"bindings":[]})).unwrap();
    assert!(!old.pointer_lock);
    assert_eq!(
        serde_json::to_value(&old).unwrap(),
        serde_json::json!({"bindings":[]})
    );
    let captured: InputMap =
        serde_json::from_value(serde_json::json!({"bindings":[],"pointer_lock":true})).unwrap();
    validate_input_map(&captured).unwrap();
    let sample = InputSample::default();
    assert_eq!(
        map_inputs(&[old], &sample).unwrap(),
        map_inputs(&[captured], &sample).unwrap()
    );
}
