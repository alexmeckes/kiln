#[allow(dead_code)]
#[path = "physical_characters.rs"]
mod base;
pub use base::{CAR, FLOOR};
use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_physics::*;
use serde_json::{Value, json};
pub fn source(differential: VehicleDifferential) -> Vehicle {
    let mut v = base::vehicle();
    v.engine_force = 0.;
    v.drivetrain = Some(VehicleDrivetrain {
        forward_ratios: vec![3., 1.5],
        reverse_ratio: 3.,
        final_drive: 2.,
        peak_torque: 30.,
        idle_rpm: 500.,
        redline_rpm: 6000.,
        differential,
    });
    for wheel in &mut v.wheels {
        wheel.contact = WheelContact::Cylinder { width: 0.4 };
    }
    v
}
pub fn scene(source: Vehicle) -> engine_model::Scene {
    let mut scene = base::scene();
    scene.entities.retain(|id, _| id == CAR || id == FLOOR);
    scene
        .entities
        .get_mut(CAR)
        .unwrap()
        .components
        .insert(VEHICLE.into(), json!(source));
    scene
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    for (key, min, max) in [
        ("throttle", 0., 1.),
        ("brake", 0., 1.),
        ("clutch", 0., 1.),
        ("gear", -1., 1.),
        ("steering", -1., 1.),
    ] {
        b.register_action(key, "Vehicle fixture control", min, max)
            .unwrap();
    }
    b.add_system(
        SystemDescriptor::new("vehicle.fixture.input").before("physics.step"),
        |w, c| {
            let control = w.get_mut::<VehicleControl>(CAR).unwrap();
            control.throttle = c.input.action("throttle");
            control.brake = c.input.action("brake");
            control.steering = c.input.action("steering");
            control.gear = (c.input.actions.get("gear").copied().unwrap_or(0.5) * 2.).round() as i8;
            control.clutch = c.input.actions.get("clutch").copied().unwrap_or(1.);
            Ok(())
        },
    )
    .unwrap();
    b
}
pub fn input(throttle: f32, gear: i8, clutch: f32, brake: f32) -> InputState {
    let mut i = InputState::default();
    for (k, v) in [
        ("throttle", throttle),
        ("gear", gear as f32 / 2.),
        ("clutch", clutch),
        ("brake", brake),
    ] {
        i.actions.insert(k.into(), v);
    }
    i
}
pub fn run() -> Result<Value, String> {
    let mut cases = vec![];
    for differential in [
        VehicleDifferential::Open,
        VehicleDifferential::LimitedSlip {
            coupling: 10.,
            max_torque: 30.,
        },
        VehicleDifferential::Locked,
    ] {
        let mut s = scene(source(differential.clone()));
        // One half of the axle is unsupported: differential behavior must consume
        // real wheel contact reactions rather than fabricated grip observations.
        s.entities
            .get_mut(FLOOR)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([-50., -0.5, 0.]);
        let mut e = builder().build(s, 11)?;
        e.advance(12, input(0.8, 1, 1., 0.))?;
        let save = e.checkpoint()?;
        let mut restored = e.restored_candidate(save.clone())?;
        let mut samples = vec![];
        for controls in [
            input(0.8, 2, 1., 0.),
            input(0.8, 0, 1., 0.),
            input(0.8, -1, 1., 0.),
            input(0.8, 1, 0., 0.),
            input(0., 1, 1., 1.),
        ] {
            e.step(controls.clone())?;
            restored.step(controls)?;
            if e.checkpoint()? != restored.checkpoint()? {
                return Err("Vehicle drivetrain solver continuation diverged".into());
            }
            samples.push(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}));
        }
        cases.push(json!({"differential":differential,"save":save,"samples":samples}));
    }
    let mut contacts = vec![];
    for contact in [
        WheelContact::Ray,
        WheelContact::Sphere,
        WheelContact::Cylinder { width: 0.4 },
    ] {
        let mut v = source(VehicleDifferential::Open);
        for wheel in &mut v.wheels {
            wheel.connection[0] = 0.;
            wheel.contact = contact.clone();
        }
        let mut scene = scene(v);
        let ground = scene
            .entities
            .get_mut(FLOOR)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap();
        ground["translation"] = json!([0.15, 0., 0.]);
        ground["scale"] = json!([0.05, 0.1, 10.]);
        let mut engine = builder().build(scene, 11)?;
        engine.step(input(0., 1, 1., 0.))?;
        let save = engine.checkpoint()?;
        let mut restored = engine.restored_candidate(save.clone())?;
        engine.advance(3, input(0.3, 1, 1., 0.))?;
        restored.advance(3, input(0.3, 1, 1., 0.))?;
        if engine.checkpoint()? != restored.checkpoint()? {
            return Err("Tire-volume save continuation diverged".into());
        }
        contacts.push(json!({"contact":contact,"save":save,"continued":engine.checkpoint()?}));
    }
    Ok(json!({"ok":true,"cases":cases,"contacts":contacts}))
}
