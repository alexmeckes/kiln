//! Bounded geared torque and differential reduction. Game code owns gear choice;
//! wheel angular momentum is explicit state, independent of presentation meshes.
use super::*;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VehicleDifferential {
    Open,
    Locked,
    LimitedSlip { coupling: f32, max_torque: f32 },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VehicleDrivetrain {
    pub forward_ratios: Vec<f32>,
    pub reverse_ratio: f32,
    pub final_drive: f32,
    pub peak_torque: f32,
    pub idle_rpm: f32,
    pub redline_rpm: f32,
    pub differential: VehicleDifferential,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VehicleDriveFrame {
    pub control: VehicleControl,
    pub previous_angular: Vec<f32>,
    pub previous_rotation: Vec<f32>,
    pub engine_rpm: f32,
    pub ratio: f32,
    pub torque: Vec<f32>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WheelDynamics {
    pub angular_velocity: f32,
    pub road_impulse: f32,
    pub brake_impulse: f32,
}
pub(super) fn validate(source: &Vehicle) -> Result<(), String> {
    let Some(drive) = &source.drivetrain else {
        return Ok(());
    };
    if source.engine_force != 0.
        || !(1..=8).contains(&drive.forward_ratios.len())
        || !drive
            .forward_ratios
            .iter()
            .all(|v| finite_range(*v, 0.1, 20.))
        || !finite_range(drive.reverse_ratio, 0.1, 20.)
        || !finite_range(drive.final_drive, 0.1, 20.)
        || !finite_range(drive.peak_torque, 0., 10000.)
        || !finite_range(drive.idle_rpm, 100., 3000.)
        || !finite_range(drive.redline_rpm, drive.idle_rpm + 100., 20000.)
        || !source.wheels.iter().any(|w| w.driven)
    {
        return Err("Drivetrain needs1..8 ratios0.1..20, final/reverse0.1..20, torque0..10000Nm, idle100..3000, redline>idle+100..20000, driven wheels and legacy engine_force0".into());
    }
    if let VehicleDifferential::LimitedSlip {
        coupling,
        max_torque,
    } = drive.differential
        && (!finite_range(coupling, 0., 10000.) || !finite_range(max_torque, 0., 10000.))
    {
        return Err("Limited-slip coupling and torque cap require0..10000".into());
    }
    Ok(())
}
pub(super) fn prepare(
    source: &Vehicle,
    control: &VehicleControl,
    angular: Vec<f32>,
    rotation: Vec<f32>,
) -> Result<VehicleDriveFrame, String> {
    let drive = source.drivetrain.as_ref().ok_or("Missing drivetrain")?;
    if control.gear < -1
        || control.gear as i16 > drive.forward_ratios.len() as i16
        || control.throttle < 0.
        || angular.len() != source.wheels.len()
        || rotation.len() != source.wheels.len()
        || rotation
            .iter()
            .any(|v| !finite_range(*v, -std::f32::consts::PI, std::f32::consts::PI))
        || angular.iter().any(|v| !finite_range(*v, -2000., 2000.))
    {
        return Err("Drivetrain requires supported gear (-1 reverse,0 neutral), throttle0..1 and bounded wheel state".into());
    }
    let ratio = match control.gear {
        -1 => -drive.reverse_ratio,
        0 => 0.,
        gear => drive.forward_ratios[gear as usize - 1],
    } * drive.final_drive;
    let driven: Vec<_> = source
        .wheels
        .iter()
        .enumerate()
        .filter(|(_, w)| w.driven)
        .map(|(i, _)| i)
        .collect();
    let mean = driven.iter().map(|&i| angular[i]).sum::<f32>() / driven.len() as f32;
    // Coupled observation, not a hidden flywheel simulation. An open clutch/neutral
    // reports throttle-selected free RPM; torque still vanishes through the clutch.
    let coupled = (mean * ratio).abs() * 60. / std::f32::consts::TAU;
    let engine_rpm = if ratio == 0. || control.clutch == 0. {
        drive.idle_rpm + (drive.redline_rpm - drive.idle_rpm) * control.throttle
    } else {
        coupled.clamp(drive.idle_rpm, drive.redline_rpm)
    };
    let taper = if coupled >= drive.redline_rpm {
        0.
    } else {
        1. - 0.5 * (engine_rpm - drive.idle_rpm) / (drive.redline_rpm - drive.idle_rpm)
    };
    let total = control.throttle * control.clutch * drive.peak_torque * ratio * taper;
    let mut torque = vec![0.; source.wheels.len()];
    for &i in &driven {
        torque[i] = total / driven.len() as f32;
    }
    if let VehicleDifferential::LimitedSlip {
        coupling,
        max_torque,
    } = drive.differential
    {
        let corrections: Vec<_> = driven
            .iter()
            .map(|&i| ((mean - angular[i]) * coupling).clamp(-max_torque, max_torque))
            .collect();
        let average = corrections.iter().sum::<f32>() / corrections.len() as f32;
        for (&i, correction) in driven.iter().zip(corrections) {
            torque[i] += correction - average;
        }
    }
    Ok(VehicleDriveFrame {
        control: control.clone(),
        previous_angular: angular,
        previous_rotation: rotation,
        engine_rpm,
        ratio,
        torque,
    })
}
pub(super) fn free_speed(
    wheel: &VehicleWheel,
    old: f32,
    torque: f32,
    brake: f32,
    dt: f32,
) -> (f32, f32) {
    let impulse = torque * dt;
    let momentum = old * wheel.inertia + impulse;
    let braking = (-momentum).clamp(-brake * wheel.radius * dt, brake * wheel.radius * dt);
    (
        ((momentum + braking) / wheel.inertia).clamp(-2000., 2000.),
        braking,
    )
}
pub(super) fn finish(
    source: &Vehicle,
    frame: &VehicleDriveFrame,
    wheels: &mut [WheelReceipt],
    dt: f32,
) {
    for (i, wheel) in wheels.iter_mut().enumerate() {
        let config = &source.wheels[i];
        let dynamic = wheel.dynamics.as_mut().unwrap();
        let (free, braking) = free_speed(
            config,
            frame.previous_angular[i],
            frame.torque[i],
            source.brake_force * frame.control.brake,
            dt,
        );
        dynamic.brake_impulse = braking;
        dynamic.angular_velocity =
            (free - dynamic.road_impulse * config.radius / config.inertia).clamp(-2000., 2000.);
    }
    if matches!(
        source.drivetrain.as_ref().unwrap().differential,
        VehicleDifferential::Locked
    ) {
        let mut momentum = 0.;
        let mut inertia = 0.;
        for (config, wheel) in source.wheels.iter().zip(wheels.iter()) {
            if config.driven {
                momentum += wheel.dynamics.as_ref().unwrap().angular_velocity * config.inertia;
                inertia += config.inertia;
            }
        }
        let common = momentum / inertia;
        for (config, wheel) in source.wheels.iter().zip(wheels.iter_mut()) {
            if config.driven {
                wheel.dynamics.as_mut().unwrap().angular_velocity = common;
            }
        }
    }
}

pub(super) fn validate_state(state: &VehicleState) -> Result<(), String> {
    if state.source.drivetrain.is_none() {
        if state.drive.is_some() || state.wheels.iter().any(|w| w.dynamics.is_some()) {
            return Err("Legacy vehicle cannot own drivetrain state".into());
        }
        return Ok(());
    }
    for wheel in &state.wheels {
        let d = wheel
            .dynamics
            .as_ref()
            .ok_or("Missing wheel angular state")?;
        if !finite_range(d.angular_velocity, -2000., 2000.)
            || !d.road_impulse.is_finite()
            || !d.brake_impulse.is_finite()
            || d.road_impulse.abs()
                > glam::Vec3::from_array(wheel.traction_impulse).length() + 0.001
            || (wheel.hit.is_none() && d.road_impulse != 0.)
        {
            return Err("Invalid wheel angular/road receipt".into());
        }
    }
    let Some(frame) = &state.drive else {
        if state.wheels.iter().any(|w| {
            w.hit.is_some()
                || w.rotation != 0.
                || w.dynamics.as_ref().is_some_and(|d| {
                    d.angular_velocity != 0. || d.road_impulse != 0. || d.brake_impulse != 0.
                })
        }) {
            return Err("Initial drivetrain state is not neutral".into());
        }
        return Ok(());
    };
    super::control(&frame.control)?;
    let expected = prepare(
        &state.source,
        &frame.control,
        frame.previous_angular.clone(),
        frame.previous_rotation.clone(),
    )?;
    if &expected != frame {
        return Err("Drivetrain ratio/RPM/torque disagrees with saved input frame".into());
    }
    let mut wheels = state.wheels.clone();
    let dt = 1. / engine_core::TICK_HZ as f32;
    finish(&state.source, frame, &mut wheels, dt);
    for (i, (actual, expected)) in state.wheels.iter().zip(wheels).enumerate() {
        if actual.dynamics != expected.dynamics
            || actual.rotation
                != super::wrap_angle(
                    frame.previous_rotation[i]
                        + expected.dynamics.as_ref().unwrap().angular_velocity * dt,
                )
        {
            return Err(
                "Wheel momentum/rotation differs from recorded torque and road impulse".into(),
            );
        }
    }
    Ok(())
}
