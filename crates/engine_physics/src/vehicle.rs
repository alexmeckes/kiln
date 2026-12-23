//! Suspension queries and traction impulses over the real solver. Ray/sphere/
//! cylinder tires remain query geometry; chassis owns physical body authority.
use super::*;
#[path = "vehicle_drive.rs"]
mod drive;
pub use drive::{VehicleDifferential, VehicleDriveFrame, VehicleDrivetrain, WheelDynamics};
use glam::{Quat, Vec3};
pub const VEHICLE: &str = "engine.vehicle@1";
pub const VEHICLE_CONTROL: &str = "engine.vehicle_control@1";
pub const VEHICLE_STATE: &str = "engine.vehicle_state@1";
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WheelContact {
    #[default]
    Ray,
    Sphere,
    Cylinder {
        width: f32,
    },
}
fn is_ray(value: &WheelContact) -> bool {
    matches!(value, WheelContact::Ray)
}
fn unit() -> f32 {
    1.
}
fn is_unit(value: &f32) -> bool {
    *value == 1.
}
fn first_gear() -> i8 {
    1
}
fn is_first(value: &i8) -> bool {
    *value == 1
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VehicleWheel {
    #[serde(default, skip_serializing_if = "is_ray")]
    pub contact: WheelContact,
    #[serde(default = "unit", skip_serializing_if = "is_unit")]
    pub inertia: f32,
    pub connection: [f32; 3],
    pub radius: f32,
    pub suspension_length: f32,
    pub spring: f32,
    pub damping: f32,
    pub max_suspension_force: f32,
    pub friction: f32,
    pub driven: bool,
    pub steering: bool,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Vehicle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drivetrain: Option<VehicleDrivetrain>,
    pub wheels: Vec<VehicleWheel>,
    pub engine_force: f32,
    pub brake_force: f32,
    pub max_steer: f32,
    #[serde(default)]
    pub groups: CollisionGroups,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct VehicleControl {
    #[serde(default = "first_gear", skip_serializing_if = "is_first")]
    pub gear: i8,
    #[serde(default = "unit", skip_serializing_if = "is_unit")]
    pub clutch: f32,
    pub throttle: f32,
    pub brake: f32,
    pub steering: f32,
}
impl Default for VehicleControl {
    fn default() -> Self {
        Self {
            throttle: 0.,
            brake: 0.,
            steering: 0.,
            gear: 1,
            clutch: 1.,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WheelReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamics: Option<WheelDynamics>,
    pub hit: Option<String>,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub length: f32,
    pub suspension_force: f32,
    pub traction_impulse: [f32; 3],
    pub rotation: f32,
    pub steering: f32,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VehicleState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<VehicleDriveFrame>,
    pub source: Vehicle,
    pub tick: u64,
    pub wheels: Vec<WheelReceipt>,
    pub velocity: [f32; 3],
}
#[cfg(test)]
thread_local! {
    static FORCE_SEQUENTIAL_VEHICLE_QUERIES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_force_sequential_vehicle_queries(force: bool) {
    FORCE_SEQUENTIAL_VEHICLE_QUERIES.with(|cell| cell.set(force));
}

#[cfg(test)]
fn force_sequential_vehicle_queries() -> bool {
    FORCE_SEQUENTIAL_VEHICLE_QUERIES.with(std::cell::Cell::get)
}

#[cfg(not(test))]
fn force_sequential_vehicle_queries() -> bool {
    false
}

fn validate(v: &Vehicle) -> Result<(), String> {
    drive::validate(v)?;
    if !(2..=8).contains(&v.wheels.len())
        || !finite_range(v.engine_force, 0., 100000.)
        || !finite_range(v.brake_force, 0., 100000.)
        || !finite_range(v.max_steer, 0., 1.4)
    {
        return Err(
            "Vehicle requires 2..8 wheels, bounded forces and steering0..1.4 radians".into(),
        );
    }
    for w in &v.wheels {
        if !finite_range(w.inertia, 0.01, 100.)
            || matches!(w.contact,WheelContact::Cylinder{width} if !finite_range(width,0.01,10.))
        {
            return Err("Wheel inertia requires0.01..100kgm2 and cylinder width0.01..10m".into());
        }

        if w.connection.iter().any(|x| !finite_range(*x, -100., 100.))
            || !finite_range(w.radius, 0.01, 10.)
            || !finite_range(w.suspension_length, 0.01, 10.)
            || !finite_range(w.spring, 0., 1000000.)
            || !finite_range(w.damping, 0., 100000.)
            || !finite_range(w.max_suspension_force, 0., 1000000.)
            || !finite_range(w.friction, 0., 10.)
        {
            return Err("Invalid wheel/suspension bounds".into());
        }
    }
    Ok(())
}
fn control(c: &VehicleControl) -> Result<(), String> {
    if !(-1..=8).contains(&c.gear)
        || !finite_range(c.clutch, 0., 1.)
        || !finite_range(c.throttle, -1., 1.)
        || !finite_range(c.steering, -1., 1.)
        || !finite_range(c.brake, 0., 1.)
    {
        return Err("Vehicle controls require throttle/steer +/-1 and brake0..1".into());
    }
    Ok(())
}
fn state(s: &VehicleState) -> Result<(), String> {
    validate(&s.source)?;
    if s.tick > engine_core::MAX_TICK
        || s.wheels.len() != s.source.wheels.len()
        || s.velocity.iter().any(|v| !v.is_finite())
    {
        return Err("Invalid vehicle receipt".into());
    }
    drive::validate_state(s)?;
    for (w, r) in s.source.wheels.iter().zip(&s.wheels) {
        if !finite_range(r.length, 0., w.suspension_length)
            || !finite_range(r.suspension_force, 0., w.max_suspension_force)
            || !finite_range(r.rotation, -std::f32::consts::PI, std::f32::consts::PI)
            || !finite_range(r.steering, -s.source.max_steer, s.source.max_steer)
            || r.point
                .iter()
                .chain(&r.normal)
                .chain(&r.traction_impulse)
                .any(|v| !v.is_finite())
            || (r.hit.is_none() && (r.suspension_force != 0. || r.traction_impulse != [0.; 3]))
        {
            return Err("Invalid wheel receipt".into());
        }
    }
    Ok(())
}
fn authority(v: &Vehicle, b: &RigidBody, c: &Collider, character: bool) -> Result<(), String> {
    validate(v)?;
    if b.kind != "dynamic" || c.sensor || character {
        return Err(
            "Vehicle chassis requires a solid dynamic body with exclusive movement authority"
                .into(),
        );
    }
    Ok(())
}
pub(crate) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<Vehicle>(VEHICLE,json!({"requires":[RIGID_BODY,COLLIDER,"engine.transform3d@1"],"description":"Suspension-query vehicle: chassis local +Y up, +Z forward; wheel connections in rigid-body metres, independent of collider scale. At most32 vehicles, 2..8 wheels. Solver impulses include reaction on dynamic ground. Optional sphere/cylinder tire sweeps and geared torque drivetrain; wheels remain query geometry, not separate solver bodies.","fields":{"wheels":"2..8 VehicleWheel: connection[3] +/-100m, radius/length .01..10m, spring0..1e6 N/m, damping0..1e5 Ns/m, max_suspension_force0..1e6 N, friction0..10, driven/steering bool, inertia0.01..100kgm2 default1, contact:{kind:ray|sphere|cylinder,width?:0.01..10m} default ray","engine_force":"0..100000 N per driven wheel; must0 with drivetrain","drivetrain":"optional {forward_ratios:1..8 values0.1..20,reverse_ratio:0.1..20,final_drive:0.1..20,peak_torque:0..10000Nm,idle_rpm:100..3000,redline_rpm:idle+100..20000,differential:{kind:open|locked|limited_slip,coupling?:0..10000,max_torque?:0..10000}}","brake_force":"0..100000 N per wheel","max_steer":"0..1.4 radians","groups":"CollisionGroups, all enabled by default"}}),validate)?;
    b.register_component::<VehicleControl>(VEHICLE_CONTROL,json!({"requires":[VEHICLE],"description":"Held game intent consumed once per physics tick. Set before physics.step.","fields":{"throttle":"-1..1","brake":"0..1","steering":"-1..1","gear":"-1 reverse,0 neutral,1..8 forward; default1; requires drivetrain when nondefault","clutch":"0..1 engagement default1; drivetrain throttle0..1"}}),control)?;
    b.register_component::<VehicleState>(VEHICLE_STATE,json!({"scope":"runtime","requires":[VEHICLE],"description":"Completed solver velocity and pre-step wheel contacts/impulses. Contact UUIDs are historical provenance. Source-bound receipts and wheel angles survive saves.","fields":{"source":VEHICLE,"tick":"absolute tick","wheels":"ordered WheelReceipt array","velocity":"completed chassis world velocity","drive":"optional saved control/previous wheel frames, coupled engineRPM, ratio and torque allocation; recomputed on restore"}}),state)?;
    b.register_component_clock_fields::<VehicleState>(
        VEHICLE_STATE,
        engine_core::ClockFields::new(&["/tick"]),
    )?;
    b.model_registry_mut()
        .register_scene_validator("engine.vehicle.scene@1", |scene| {
            let mut errors = vec![];
            let mut count = 0;
            for (id, e) in &scene.entities {
                if let Some(v) = e.components.get(VEHICLE) {
                    count += 1;
                    let result = (|| {
                        let v: Vehicle =
                            serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
                        let body: RigidBody = serde_json::from_value(
                            e.components
                                .get(RIGID_BODY)
                                .ok_or("Missing vehicle body")?
                                .clone(),
                        )
                        .map_err(|e| e.to_string())?;
                        let c: Collider = serde_json::from_value(
                            e.components
                                .get(COLLIDER)
                                .ok_or("Missing chassis collider")?
                                .clone(),
                        )
                        .map_err(|e| e.to_string())?;
                        authority(
                            &v,
                            &body,
                            &c,
                            e.components.contains_key(CHARACTER_CONTROLLER),
                        )
                    })();
                    if let Err(err) = result {
                        errors.push(engine_model::Diagnostic::new(
                            "vehicle",
                            format!("/entities/{id}"),
                            err,
                        ));
                    }
                }
            }
            if count > 32 {
                errors.push(engine_model::Diagnostic::new(
                    "vehicle_capacity",
                    "/entities",
                    "At most32 vehicles",
                ));
            }
            errors
        })?;
    Ok(())
}
pub(crate) fn validate_world(w: &EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<Vehicle>() {
        return Ok(());
    }
    let has_character = w.has_component_type::<CharacterController>();
    let has_control = w.has_component_type::<VehicleControl>();
    let mut count = 0usize;
    for (view, source) in w.iter_views_with::<Vehicle>() {
        count += 1;
        if count > 32 {
            return Err("At most32 vehicles".into());
        }
        authority(
            source,
            view.get::<RigidBody>().ok_or("Missing vehicle body")?,
            view.get::<Collider>().ok_or("Missing chassis collider")?,
            has_character && view.get::<CharacterController>().is_some(),
        )?;
        if has_control && let Some(c) = view.get::<VehicleControl>() {
            control(c)?;
            if source.drivetrain.is_none() && (c.gear != 1 || c.clutch != 1.) {
                return Err("Gears and clutch require an explicit drivetrain".into());
            }
            if let Some(d) = &source.drivetrain
                && (c.throttle < 0. || c.gear as i16 > d.forward_ratios.len() as i16)
            {
                return Err("Unsupported drivetrain gear/throttle".into());
            }
        }
    }
    Ok(())
}
pub(crate) fn initialize(w: &mut EngineWorld) -> Result<(), String> {
    validate_world(w)?;
    for id in w.query::<Vehicle>() {
        if w.get::<VehicleState>(&id).is_none() {
            let v = w.get::<Vehicle>(&id).unwrap().clone();
            let wheels = v
                .wheels
                .iter()
                .map(|wheel| WheelReceipt {
                    dynamics: v.drivetrain.as_ref().map(|_| WheelDynamics {
                        angular_velocity: 0.,
                        road_impulse: 0.,
                        brake_impulse: 0.,
                    }),
                    hit: None,
                    point: [0.; 3],
                    normal: [0.; 3],
                    length: wheel.suspension_length,
                    suspension_force: 0.,
                    traction_impulse: [0.; 3],
                    rotation: 0.,
                    steering: 0.,
                })
                .collect();
            w.insert(
                &id,
                VehicleState {
                    drive: None,
                    source: v,
                    tick: w.tick(),
                    wheels,
                    velocity: w.get::<RigidBody>(&id).unwrap().velocity,
                },
            )?;
        }
    }
    Ok(())
}
pub(crate) fn apply(w: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    if !w.has_component_type::<Vehicle>() {
        if w.has_component_type::<VehicleControl>() || w.has_component_type::<VehicleState>() {
            validate_world(w)?;
        }
        return Ok(());
    }
    initialize(w)?;
    let active_vehicles = w.query_active::<Vehicle>();
    if active_vehicles.is_empty() {
        return Ok(());
    }
    // Reconciliation may teleport a chassis or ground body. Query the admitted
    // poses, not the previous broadphase; the bounded query scans collider shapes.
    {
        let p = w.resource_mut::<PhysicsState>().unwrap();
        p.world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut p.world.colliders);
    }
    // Pre-collect all active vehicle poses and wheel queries (impulses never alter
    // collider poses prior to `step_solver`), then evaluate the read-only spatial
    // query batch deterministically across the persistent worker pool above threshold.
    enum WheelQueryKind {
        Ray {
            query: RayQuery3d,
            radius: f32,
            suspension_length: f32,
        },
        Shape {
            query: ShapeCastQuery3d,
            geometry: Option<SharedShape>,
            suspension_length: f32,
        },
    }
    struct PreparedVehicle {
        id: String,
        v: Vehicle,
        c: VehicleControl,
        old: VehicleState,
        pose: Pose,
        q: Quat,
        up: Vec3,
        drivetrain: Option<VehicleDriveFrame>,
        wheel_offset: usize,
    }
    let mut prepared = Vec::with_capacity(active_vehicles.len());
    let mut wheel_queries = Vec::new();
    for id in active_vehicles {
        let v = w.get::<Vehicle>(&id).unwrap().clone();
        let c = w.get::<VehicleControl>(&id).cloned().unwrap_or_default();
        let old = w.get::<VehicleState>(&id).unwrap().clone();
        if old.source != v {
            return Err("Vehicle source changed; recreate controller state explicitly".into());
        }
        let pose = {
            let p = w.resource::<PhysicsState>().unwrap();
            *p.world.bodies[p.links[&id].body].position()
        };
        let q = Quat::from_array(pose.rotation.to_array());
        let up = q * Vec3::Y;
        let drivetrain = if v.drivetrain.is_some() {
            Some(drive::prepare(
                &v,
                &c,
                old.wheels
                    .iter()
                    .map(|r| r.dynamics.as_ref().map_or(0., |d| d.angular_velocity))
                    .collect(),
                old.wheels.iter().map(|r| r.rotation).collect(),
            )?)
        } else {
            None
        };
        let wheel_offset = wheel_queries.len();
        for wheel in &v.wheels {
            let origin = Vec3::from_array(pose.translation.to_array())
                + q * Vec3::from_array(wheel.connection);
            let steer = if wheel.steering {
                c.steering * v.max_steer
            } else {
                0.
            };
            match wheel.contact {
                WheelContact::Ray => {
                    wheel_queries.push(WheelQueryKind::Ray {
                        query: RayQuery3d {
                            origin: origin.to_array(),
                            direction: (-up).to_array(),
                            max_distance: wheel.suspension_length + wheel.radius,
                            memberships: v.groups.memberships,
                            filter: v.groups.filter,
                            excluded_entities: vec![id.clone()],
                            ..Default::default()
                        },
                        radius: wheel.radius,
                        suspension_length: wheel.suspension_length,
                    });
                }
                _ => {
                    let rotation = q
                        * Quat::from_rotation_y(steer)
                        * Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
                    let geometry = match wheel.contact {
                        WheelContact::Cylinder { width } => {
                            Some(SharedShape::cylinder(width * 0.5, wheel.radius))
                        }
                        _ => None,
                    };
                    wheel_queries.push(WheelQueryKind::Shape {
                        query: ShapeCastQuery3d {
                            query: ShapeQuery3d {
                                shape: ConvexShape3d::Sphere {
                                    radius: wheel.radius,
                                },
                                position: origin.to_array(),
                                rotation: rotation.to_array(),
                                filter: QueryFilter3d {
                                    memberships: v.groups.memberships,
                                    filter: v.groups.filter,
                                    excluded_entities: vec![id.clone()],
                                    ..Default::default()
                                },
                            },
                            direction: (-up).to_array(),
                            max_distance: wheel.suspension_length,
                        },
                        geometry,
                        suspension_length: wheel.suspension_length,
                    });
                }
            }
        }
        prepared.push(PreparedVehicle {
            id,
            v,
            c,
            old,
            pose,
            q,
            up,
            drivetrain,
            wheel_offset,
        });
    }
    type WheelHit = Option<(String, [f32; 3], [f32; 3], f32)>;
    let mut wheel_hits: Vec<WheelHit> = {
        let scene = QueryScene::from_world(w)?;
        let eval_wheel = |spec: &WheelQueryKind| -> Result<WheelHit, String> {
            match spec {
                WheelQueryKind::Ray {
                    query,
                    radius,
                    suspension_length,
                } => Ok(scene.filtered_ray_cast_unchecked(query)?.map(|hit| {
                    (
                        hit.entity_id,
                        hit.point,
                        hit.normal,
                        (hit.distance - *radius).clamp(0., *suspension_length),
                    )
                })),
                WheelQueryKind::Shape {
                    query,
                    geometry,
                    suspension_length,
                } => Ok(scene
                    .shape_cast_with_geometry_unchecked(query, geometry.clone())?
                    .map(|hit| {
                        (
                            hit.entity_id,
                            hit.point,
                            hit.normal,
                            hit.distance.clamp(0., *suspension_length),
                        )
                    })),
            }
        };
        if force_sequential_vehicle_queries() || wheel_queries.len() < PARALLEL_QUERY_THRESHOLD3D {
            wheel_queries
                .iter()
                .map(eval_wheel)
                .collect::<Result<Vec<_>, _>>()?
        } else {
            let min_chunk = (wheel_queries.len() / crate::parallel::worker_count()).max(4);
            crate::parallel::try_map_indexed(wheel_queries.len(), min_chunk, |idx| {
                eval_wheel(&wheel_queries[idx])
            })?
        }
    };
    for PreparedVehicle {
        id,
        v,
        c,
        old,
        pose,
        q,
        up,
        drivetrain,
        wheel_offset,
    } in prepared
    {
        let mut receipts = Vec::with_capacity(v.wheels.len());
        for (index, wheel) in v.wheels.iter().enumerate() {
            let origin = Vec3::from_array(pose.translation.to_array())
                + q * Vec3::from_array(wheel.connection);
            let steer = if wheel.steering {
                c.steering * v.max_steer
            } else {
                0.
            };
            let forward = q * (Quat::from_rotation_y(steer) * Vec3::Z);
            let mut r = WheelReceipt {
                dynamics: v.drivetrain.as_ref().map(|_| WheelDynamics {
                    angular_velocity: 0.,
                    road_impulse: 0.,
                    brake_impulse: 0.,
                }),
                hit: None,
                point: (origin - up * (wheel.suspension_length + wheel.radius)).to_array(),
                normal: [0.; 3],
                length: wheel.suspension_length,
                suspension_force: 0.,
                traction_impulse: [0.; 3],
                rotation: old.wheels[index].rotation,
                steering: steer,
            };
            let hit = wheel_hits[wheel_offset + index].take();
            if let Some((hit_entity, hit_point, hit_normal, hit_length)) = hit {
                let n = Vec3::from_array(hit_normal);
                let alignment = n.dot(up);
                if alignment > 0.1 {
                    let p = w.resource_mut::<PhysicsState>().unwrap();
                    let chassis = p.links[&id].body;
                    let ground = p.links[&hit_entity].body;
                    let point = Vector::from_array(hit_point);
                    let relative = p.world.bodies[chassis].velocity_at_point(point)
                        - p.world.bodies[ground].velocity_at_point(point);
                    let relative = Vec3::from_array(relative.to_array());
                    r.hit = Some(hit_entity);
                    r.point = hit_point;
                    r.normal = hit_normal;
                    r.length = hit_length;
                    r.suspension_force = (wheel.spring * (wheel.suspension_length - r.length)
                        - wheel.damping * relative.dot(up))
                    .clamp(0., wheel.max_suspension_force);
                    let f = (forward - n * forward.dot(n)).normalize_or_zero();
                    let side = n.cross(f).normalize_or_zero();
                    let share = p.world.bodies[chassis].mass() / v.wheels.len() as f32;
                    let speed = relative.dot(f);
                    let braking = (-speed * share).clamp(
                        -v.brake_force * c.brake * ctx.dt,
                        v.brake_force * c.brake * ctx.dt,
                    );
                    let longitudinal = if let Some(frame) = &drivetrain {
                        let (free, _) = drive::free_speed(
                            wheel,
                            frame.previous_angular[index],
                            frame.torque[index],
                            v.brake_force * c.brake,
                            ctx.dt,
                        );
                        // Effective wheel+chassis mass prevents one contact from
                        // consuming more angular momentum than its wheel carries.
                        let effective =
                            1. / (1. / share + wheel.radius * wheel.radius / wheel.inertia);
                        (free * wheel.radius - speed) * effective
                    } else {
                        (if wheel.driven {
                            c.throttle * v.engine_force * ctx.dt
                        } else {
                            0.
                        }) + braking
                    };
                    let traction = (f * longitudinal - side * (relative.dot(side) * share))
                        .clamp_length_max(wheel.friction * r.suspension_force * ctx.dt);
                    r.traction_impulse = traction.to_array();
                    if let Some(dynamic) = &mut r.dynamics {
                        dynamic.road_impulse = traction.dot(f);
                    } else {
                        r.rotation = wrap_angle(r.rotation + speed / wheel.radius * ctx.dt);
                    }
                    let impulse = Vector::from_array(
                        (up * r.suspension_force * ctx.dt + traction).to_array(),
                    );
                    p.world.bodies[chassis].apply_impulse_at_point(impulse, point, true);
                    p.world.bodies[ground].apply_impulse_at_point(-impulse, point, true);
                    p.mark_body_dirty(chassis);
                    p.mark_body_dirty(ground);
                }
            }
            receipts.push(r);
        }
        if let Some(frame) = &drivetrain {
            drive::finish(&v, frame, &mut receipts, ctx.dt);
            for (index, receipt) in receipts.iter_mut().enumerate() {
                receipt.rotation = wrap_angle(
                    old.wheels[index].rotation
                        + receipt.dynamics.as_ref().unwrap().angular_velocity * ctx.dt,
                );
            }
        }
        w.insert(
            &id,
            VehicleState {
                drive: drivetrain,
                source: v,
                tick: ctx.tick + 1,
                wheels: receipts,
                velocity: old.velocity,
            },
        )?;
    }
    Ok(())
}
fn wrap_angle(a: f32) -> f32 {
    (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}
pub(crate) fn complete(w: &mut EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<Vehicle>() {
        return Ok(());
    }
    for id in w.query::<Vehicle>() {
        let velocity = w.get::<RigidBody>(&id).unwrap().velocity;
        w.get_mut::<VehicleState>(&id)
            .ok_or("Missing vehicle state")?
            .velocity = velocity;
    }
    Ok(())
}
pub(crate) fn validate_restored(w: &EngineWorld) -> Result<(), String> {
    validate_world(w)?;
    for id in w.query::<Vehicle>() {
        let s = w.get::<VehicleState>(&id).ok_or("Missing vehicle state")?;
        state(s)?;
        if &s.source != w.get::<Vehicle>(&id).unwrap()
            || s.tick != w.tick()
            || s.velocity != w.get::<RigidBody>(&id).unwrap().velocity
        {
            return Err("Vehicle receipt disagrees with source, clock or completed solver".into());
        }
    }
    Ok(())
}
