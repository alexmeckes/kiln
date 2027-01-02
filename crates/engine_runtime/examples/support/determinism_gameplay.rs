use super::*;
use engine_features::{PARTICLE_EMITTER, ParticleState, SCRIPT, ScriptState, ScriptValue};

pub const DRIVER: &str = "dc020000-0000-4000-8000-000000000001";

pub fn add_driver(scene: &mut Scene, case: Replay) {
    let mut source = String::from(
        r#"
        let steering = action_value("drive");
        translate(steering * 0.125, 0.0, 0.0);
        if input_pressed("drive") {
            set_var("boosts", get_var("boosts", 0) + 1);
        }
    "#,
    );
    if case == Mixed {
        // Transfer the physical body's motion to a steerable world-space trail.
        source.push_str(
            r#"
            let body = get_entity_pos(find_entity_by_label("Slider"));
            set_pos(get_pos_x(), body.y, body.x);
        "#,
        );
    }
    let mut driver = entity(
        "Driver",
        [
            (TRANSFORM, pose([0.5, 1.25, 0.], [1.; 3])),
            (
                SCRIPT,
                json!({"enabled":true, "source":source, "fuel_limit":4096}),
            ),
        ],
    );
    if matches!(case, Particles | Mixed) {
        driver.components.insert(PARTICLE_EMITTER.into(), json!({
            "capacity": 16, "autoplay": true, "rate_per_second": 60,
            "lifetime_ticks": [5, 9],
            "shape": {"kind":"sphere", "inner_radius":0.1, "outer_radius":0.6},
            "velocity_shape": {"kind":"cone", "axis":[0,1,0], "half_angle_radians":0.45, "speed":[1.0,2.5]}
        }));
    }
    scene.entities.insert(DRIVER.into(), driver);
}

pub fn verify_input(engine: &Engine, inputs: &[i8]) -> Result<(), String> {
    let state = engine
        .world()
        .resource::<ScriptState>()
        .ok_or("missing script state")?;
    let boosts = inputs
        .iter()
        .enumerate()
        .filter(|&(i, &v)| v > 2 && (i == 0 || inputs[i - 1] <= 2))
        .count();
    let x = 0.5 + f32::from(inputs.iter().sum::<i8>()) / 32.;
    if !state.last_errors.is_empty()
        || state
            .entity_vars
            .get(DRIVER)
            .and_then(|vars| vars.get("boosts"))
            != Some(&ScriptValue::Int(boosts as i64))
        || engine
            .world()
            .get::<Transform>(DRIVER)
            .is_none_or(|t| t.translation[0] != x)
    {
        return Err(format!(
            "script steering or press count incorrect, expected x={x}, boosts={boosts}, state={state:?}"
        ));
    }
    Ok(())
}

pub fn verify_particles(engine: &Engine, case: Replay) -> Result<(), String> {
    let state = engine
        .world()
        .get::<ParticleState>(DRIVER)
        .ok_or("missing particle state")?;
    let first = state.particles.get(0).ok_or("empty particle pool")?;
    if state.emitted != engine.tick()
        || state.expired == 0
        || first.age_ticks == 0
        || !state
            .particles
            .iter()
            .any(|p| p.birth_frame[3][0] != first.birth_frame[3][0])
    {
        return Err("particles did not age, expire and follow scripted steering".into());
    }
    if case == Mixed
        && !state
            .particles
            .iter()
            .any(|p| p.birth_frame[3][2] != first.birth_frame[3][2])
    {
        return Err("particle trail did not inherit physics motion through the script".into());
    }
    Ok(())
}
