use engine_core::damping::{AngularDampingSettings, DampedAngle, DampedRotation};
use glam::{Quat, Vec3};

fn settings() -> AngularDampingSettings {
    AngularDampingSettings {
        response_seconds: 2.,
        max_angular_speed: 100.,
    }
}
fn near_rotation(a: [f32; 4], b: Quat) {
    let a = Quat::from_array(a);
    assert!((a * Vec3::X - b * Vec3::X).length() < 0.00001);
    assert!((a * Vec3::Y - b * Vec3::Y).length() < 0.00001);
}

#[test]
fn wrapped_angle_and_fixed_axis_rotation_match_independent_response() {
    let angle = DampedAngle::at(0.)
        .unwrap()
        .step(1., 1., settings())
        .unwrap();
    assert!((angle.angle - 0.264_241_13).abs() < 1e-7);
    assert!((angle.angular_velocity - 0.367_879_45).abs() < 1e-7);
    let current = Quat::from_rotation_x(0.7);
    // A world-Y turn must multiply on the left, even for a tilted owner.
    let target = Quat::from_rotation_y(1.) * current;
    let rotation = DampedRotation::at(current.to_array())
        .unwrap()
        .step(target.to_array(), 1., settings())
        .unwrap();
    near_rotation(
        rotation.rotation,
        Quat::from_rotation_y(angle.angle) * current,
    );
    assert!(
        (Vec3::from_array(rotation.angular_velocity) - Vec3::Y * angle.angular_velocity).length()
            < 1e-6
    );
}

#[test]
fn wraparound_takes_short_arc_and_half_turn_ties_are_defined() {
    for sign in [-1_f32, 1.] {
        let start = (179. * sign).to_radians();
        let target = (-179. * sign).to_radians();
        let next = DampedAngle::at(start)
            .unwrap()
            .step(target, 0.1, settings())
            .unwrap();
        assert!(next.angular_velocity * sign > 0.);
        assert!(next.angular_velocity.abs() < 0.01);
        let next = DampedRotation::at(Quat::from_rotation_z(start).to_array())
            .unwrap()
            .step(Quat::from_rotation_z(target).to_array(), 0.1, settings())
            .unwrap();
        assert!(next.angular_velocity[2] * sign > 0.);
        assert!(Vec3::from_array(next.angular_velocity).length() < 0.01);
    }
    assert_eq!(
        DampedAngle::at(-std::f32::consts::PI).unwrap().angle,
        std::f32::consts::PI
    );
    let a = DampedAngle::at(0.)
        .unwrap()
        .step(std::f32::consts::PI, 0.1, settings())
        .unwrap();
    let b = DampedAngle::at(0.)
        .unwrap()
        .step(-std::f32::consts::PI, 0.1, settings())
        .unwrap();
    assert_eq!(a, b);
    assert!(a.angular_velocity > 0.);
    let zero = DampedRotation::at([0., 0., 0., 1.]).unwrap();
    let a = zero.step([0., -1., 0., 0.], 0.1, settings()).unwrap();
    let b = zero.step([0., 1., 0., -0.], 0.1, settings()).unwrap();
    assert_eq!(a, b);
    assert!(a.angular_velocity[1] > 0.);
}

#[test]
fn equivalent_quaternion_signs_and_small_errors_do_not_change_motion() {
    let current = (Quat::from_rotation_x(0.8) * Quat::from_rotation_z(-0.3)).to_array();
    for target in [
        current,
        Quat::from_rotation_y(0.000001).to_array(),
        [1., 0., 0., 0.],
    ] {
        let state = DampedRotation {
            rotation: current,
            angular_velocity: [0.2, -0.1, 0.3],
        };
        let expected = state.step(target, 0.1, settings()).unwrap();
        for sign_current in [-1., 1.] {
            for sign_target in [-1., 1.] {
                let actual = DampedRotation {
                    rotation: current.map(|v| v * sign_current),
                    ..state
                }
                .step(target.map(|v| v * sign_target), 0.1, settings())
                .unwrap();
                assert_eq!(actual, expected);
            }
        }
    }
    let tiny = DampedRotation::at([0., 0., 0., 1.])
        .unwrap()
        .step(Quat::from_rotation_y(0.000001).to_array(), 0.1, settings())
        .unwrap();
    assert!(tiny.angular_velocity[1] > 0. && tiny.rotation[1] > 0.);
}

#[test]
fn reversal_retains_momentum_and_caps_use_vector_magnitude() {
    let state = DampedAngle {
        angle: 0.,
        angular_velocity: 2.,
    };
    let next = state.step(-1., 0.01, settings()).unwrap();
    assert!(next.angle > 0. && next.angular_velocity > 0.);
    let state = DampedRotation {
        rotation: [0., 0., 0., 1.],
        angular_velocity: [0., 2., 0.],
    };
    let next = state
        .step(Quat::from_rotation_y(-1.).to_array(), 0.01, settings())
        .unwrap();
    assert!(next.rotation[1] > 0. && next.angular_velocity[1] > 0.);
    let limited = AngularDampingSettings {
        response_seconds: 0.1,
        max_angular_speed: 0.2,
    };
    let target = Quat::from_axis_angle(Vec3::ONE.normalize(), 2.);
    let next = DampedRotation::at([0., 0., 0., 1.])
        .unwrap()
        .step(target.to_array(), 0.1, limited)
        .unwrap();
    assert!(Vec3::from_array(next.angular_velocity).length() <= 0.200001);
    near_rotation(
        next.rotation,
        Quat::from_axis_angle(Vec3::ONE.normalize(), 0.02),
    );
}

#[test]
fn pause_reset_and_changing_axis_json_continuation_preserve_state() {
    let mut state = DampedRotation {
        rotation: [0., 0., 0., -1.],
        angular_velocity: [1., 2., 3.],
    };
    assert_eq!(state.step([0., 1., 0., 0.], 0., settings()).unwrap(), state);
    let angle = DampedAngle {
        angle: 0.4,
        angular_velocity: -2.,
    };
    assert_eq!(angle.step(2., 0., settings()).unwrap(), angle);
    assert_eq!(DampedAngle::at(angle.angle).unwrap().angular_velocity, 0.);
    for i in 0..120 {
        let saved: DampedRotation =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        let target =
            (Quat::from_rotation_x(i as f32 * 0.04) * Quat::from_rotation_y(-0.7)).to_array();
        state = state.step(target, 1. / 60., settings()).unwrap();
        assert_eq!(state, saved.step(target, 1. / 60., settings()).unwrap());
        state.validate().unwrap();
    }
    let target = Quat::from_rotation_x(-0.9) * Quat::from_rotation_z(1.2);
    for _ in 0..720 {
        state = state.step(target.to_array(), 1. / 60., settings()).unwrap();
    }
    assert!((Quat::from_array(state.rotation) * Vec3::X - target * Vec3::X).length() < 0.001);
    assert!(Vec3::from_array(state.angular_velocity).length() < 0.001);
    let reset = DampedRotation::at(state.rotation).unwrap();
    assert_eq!(reset.angular_velocity, [0.; 3]);
    near_rotation(reset.rotation, Quat::from_array(state.rotation));
}

#[test]
fn invalid_angular_inputs_reject_without_mutation_even_at_zero_time() {
    let state = DampedRotation::at([0., 0., 0., 1.]).unwrap();
    for q in [[0.; 4], [0., 0., 0., 2.], [f32::NAN, 0., 0., 1.]] {
        assert!(DampedRotation::at(q).is_err());
        assert!(state.step(q, 0., settings()).is_err());
    }
    for dt in [-1., 1.01, f32::NAN] {
        assert!(state.step(state.rotation, dt, settings()).is_err());
    }
    for speed in [0., 100001., f32::INFINITY] {
        assert!(
            state
                .step(
                    state.rotation,
                    0.,
                    AngularDampingSettings {
                        max_angular_speed: speed,
                        ..settings()
                    }
                )
                .is_err()
        );
    }
    assert!(
        DampedRotation {
            angular_velocity: [f32::NAN, 0., 0.],
            ..state
        }
        .step(state.rotation, 0., settings())
        .is_err()
    );
    assert!(
        DampedAngle {
            angle: 4.,
            angular_velocity: 0.
        }
        .validate()
        .is_err()
    );
    assert!(DampedAngle::at(f32::NAN).is_err());
    assert!(DampedAngle::at(100001.).is_err());
    assert_eq!(state.rotation, [0., 0., 0., 1.]);
}
