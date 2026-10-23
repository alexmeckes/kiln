use engine_core::damping::{DampedScalar, DampedVector3, DampingSettings};

fn settings() -> DampingSettings {
    DampingSettings {
        response_seconds: 2.,
        max_speed: 1000.,
    }
}

#[test]
fn stationary_target_matches_closed_form_and_split_time() {
    let initial = DampedScalar::at(0.).unwrap();
    let whole = initial.step(1., 1., settings()).unwrap();
    // omega=1, x0=0, target=1, v0=0: x(1)=1-2/e, v(1)=1/e.
    assert!((whole.value - 0.264_241_13).abs() < 1e-7);
    assert!((whole.velocity - 0.367_879_45).abs() < 1e-7);
    let half = initial
        .step(1., 0.5, settings())
        .unwrap()
        .step(1., 0.5, settings())
        .unwrap();
    assert!((whole.value - half.value).abs() < 1e-7);
    assert!((whole.velocity - half.velocity).abs() < 1e-7);
    let vector = DampedVector3::at([0.; 3])
        .unwrap()
        .step([1., 0., 0.], 1., settings())
        .unwrap();
    assert_eq!(vector.value[0], whole.value);
    assert_eq!(vector.velocity[0], whole.velocity);
    assert_eq!(&vector.value[1..], &[0., 0.]);
}

#[test]
fn diagonal_speed_is_bounded_as_a_vector_and_retargeting_keeps_momentum() {
    let limited = DampingSettings {
        response_seconds: 0.001,
        max_speed: 2.,
    };
    let state = DampedVector3::at([0.; 3])
        .unwrap()
        .step([100.; 3], 0.1, limited)
        .unwrap();
    let length = |v: [f32; 3]| v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    assert!((length(state.value) - 0.2).abs() < 1e-7);
    let state = DampedVector3::at([0.; 3])
        .unwrap()
        .step(
            [100.; 3],
            0.1,
            DampingSettings {
                response_seconds: 0.5,
                ..limited
            },
        )
        .unwrap();
    assert!(length(state.velocity) <= 2.000001);
    let moving = DampedScalar {
        value: 0.,
        velocity: 2.,
    };
    let reversed = moving.step(-1., 0.01, settings()).unwrap();
    assert!(
        reversed.value > 0. && reversed.velocity > 0.,
        "retargeting must retain inertia"
    );
    let mut settled = reversed;
    for _ in 0..20 {
        settled = settled.step(-1., 1., settings()).unwrap();
    }
    assert!((settled.value + 1.).abs() < 1e-5 && settled.velocity.abs() < 1e-5);
}

#[test]
fn zero_time_freezes_and_json_save_preserves_continuation() {
    let state = DampedVector3 {
        value: [1., -2., 3.],
        velocity: [4., -5., 6.],
    };
    assert_eq!(state.step([9.; 3], 0., settings()).unwrap(), state);
    let restored: DampedVector3 =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(
        state.step([9.; 3], 0.3, settings()),
        restored.step([9.; 3], 0.3, settings())
    );
    assert_eq!(DampedVector3::at(state.value).unwrap().velocity, [0.; 3]);
}

#[test]
fn invalid_admission_and_overflow_preserve_the_input() {
    let state = DampedScalar {
        value: 100_000.,
        velocity: 100_000.,
    };
    assert!(state.step(100_000., 0.01, settings()).is_err());
    assert_eq!(state.velocity, 100_000.);
    assert!(
        DampedScalar {
            value: 0.,
            velocity: f32::NAN
        }
        .step(0., 0., settings())
        .is_err()
    );
    for dt in [-1., 1.01, f32::NAN, f32::INFINITY] {
        assert!(state.step(0., dt, settings()).is_err());
    }
    for value in [f32::NAN, f32::INFINITY, 100_001.] {
        assert!(DampedScalar::at(value).is_err());
        assert!(state.step(value, 0., settings()).is_err());
    }
    for response_seconds in [0., 60.1, f32::NAN] {
        assert!(
            state
                .step(
                    0.,
                    0.,
                    DampingSettings {
                        response_seconds,
                        ..settings()
                    }
                )
                .is_err()
        );
    }
    for max_speed in [0., 100_001., f32::INFINITY] {
        assert!(
            state
                .step(
                    0.,
                    0.,
                    DampingSettings {
                        max_speed,
                        ..settings()
                    }
                )
                .is_err()
        );
    }
}
