//! Bounded carrier traversal reducer. Navigation submits planar intent; the
//! character controller is the sole owner of support/carry and collision motion.
use super::*;
use engine_features::{NavigationLink, NavigationLinkKind};
pub const NAVIGATION_CARRIERS: &str = "engine.navigation_carriers@1";
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarrierBinding {
    pub carrier: usize,
    pub entry_support: usize,
    pub exit_support: usize,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarriers {
    pub entities: Vec<String>,
    pub links: BTreeMap<String, NavigationCarrierBinding>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationCarrierPhase {
    Waiting,
    Boarding,
    Riding,
    Leaving,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarrierFrame {
    pub carrier_id: String,
    pub entry_id: String,
    pub exit_id: String,
    pub carrier: Transform,
    pub entry_support: Transform,
    pub exit_support: Transform,
    pub foot: [f32; 3],
    pub support: Option<String>,
    pub carry_blocked: bool,
    pub radius: f32,
    pub entry: [f32; 3],
    pub exit: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarrierDecision {
    pub phase: NavigationCarrierPhase,
    pub target: Option<[f32; 3]>,
    pub done: bool,
    pub blocked: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarrierSample {
    pub link: String,
    pub frame: NavigationCarrierFrame,
    pub before: NavigationCarrierPhase,
    pub decision: NavigationCarrierDecision,
}
fn validate(v: &NavigationCarriers) -> Result<(), String> {
    if v.entities.is_empty()
        || v.entities.len() > 128
        || v.entities.iter().any(|id| !canonical_id(id))
        || v.entities.iter().collect::<BTreeSet<_>>().len() != v.entities.len()
        || v.links.len() > 256
    {
        return Err(
            "Carrier bindings require1..128 unique entity UUIDs and at most256 links".into(),
        );
    }
    for (id, b) in &v.links {
        if !canonical_id(id)
            || [b.carrier, b.entry_support, b.exit_support]
                .iter()
                .any(|i| *i >= v.entities.len())
            || b.carrier == b.entry_support
            || b.carrier == b.exit_support
            || b.entry_support == b.exit_support
        {
            return Err("Invalid carrier link binding".into());
        }
    }
    Ok(())
}
fn top(t: &Transform) -> [f32; 3] {
    [
        t.translation[0],
        t.translation[1] + t.scale[1] * 0.5,
        t.translation[2],
    ]
}
fn aligned(t: &Transform) -> bool {
    (glam::Quat::from_array(t.rotation) * glam::Vec3::X - glam::Vec3::X).length_squared() <= 1e-6
}
fn docked(a: &Transform, b: &Transform) -> bool {
    aligned(a)
        && aligned(b)
        && (top(a)[1] - top(b)[1]).abs() <= 0.04
        && (a.translation[0] - b.translation[0]).abs() <= (a.scale[0] + b.scale[0]) * 0.5 + 0.02
        && (a.translation[2] - b.translation[2]).abs() <= (a.scale[2] + b.scale[2]) * 0.5 + 0.02
}
fn anchor(t: &Transform, p: [f32; 3], radius: f32) -> bool {
    aligned(t)
        && (top(t)[1] - p[1]).abs() <= 0.001
        && (p[0] - t.translation[0]).abs() + radius <= t.scale[0] * 0.5 + 0.0001
        && (p[2] - t.translation[2]).abs() + radius <= t.scale[2] * 0.5 + 0.0001
}
pub(super) fn decide(
    f: &NavigationCarrierFrame,
    phase: NavigationCarrierPhase,
) -> Result<NavigationCarrierDecision, String> {
    for (index, t) in [&f.carrier, &f.entry_support, &f.exit_support]
        .into_iter()
        .enumerate()
    {
        if t.rotation.iter().any(|v| !v.is_finite())
            || t.translation
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 100000.)
            || t.scale
                .iter()
                .any(|v| !v.is_finite() || *v <= 0. || *v > 10000.)
            || (glam::Quat::from_array(t.rotation).length_squared() - 1.).abs() > 1e-5
            || (glam::Quat::from_array(t.rotation) * glam::Vec3::Y - glam::Vec3::Y).length_squared()
                > 1e-8
            || (index > 0 && !aligned(t))
        {
            return Err("Invalid sampled carrier frame".into());
        }
    }
    if f.carrier_id == f.entry_id
        || f.carrier_id == f.exit_id
        || f.entry_id == f.exit_id
        || [&f.carrier_id, &f.entry_id, &f.exit_id]
            .iter()
            .any(|id| !canonical_id(id))
        || f.support.as_ref().is_some_and(|id| !canonical_id(id))
        || !finite_point(&f.foot)
        || !f.radius.is_finite()
        || !(0.001..=1000.).contains(&f.radius)
        || !anchor(&f.entry_support, f.entry, f.radius)
        || !anchor(&f.exit_support, f.exit, f.radius)
        || f.carrier.scale[0].min(f.carrier.scale[2]) < 2. * f.radius
    {
        return Err("Carrier station anchors or sampled capsule envelope are invalid".into());
    }
    let mut d = NavigationCarrierDecision {
        phase,
        target: None,
        done: false,
        blocked: false,
    };
    if f.carry_blocked {
        d.blocked = true;
        return Ok(d);
    }
    let on_carrier = f.support.as_ref() == Some(&f.carrier_id);
    match phase {
        NavigationCarrierPhase::Waiting => {
            d.target = Some(f.entry);
            if docked(&f.carrier, &f.entry_support) {
                d.phase = NavigationCarrierPhase::Boarding;
                d.target = Some(top(&f.carrier));
            }
        }
        NavigationCarrierPhase::Boarding => {
            if on_carrier
                && glam::Vec2::new(
                    f.foot[0] - f.carrier.translation[0],
                    f.foot[2] - f.carrier.translation[2],
                )
                .length()
                    <= 0.03
            {
                d.phase = NavigationCarrierPhase::Riding;
            } else if !on_carrier && !docked(&f.carrier, &f.entry_support) {
                d.phase = NavigationCarrierPhase::Waiting;
                d.target = Some(f.entry);
            } else {
                d.target = Some(top(&f.carrier));
            }
        }
        NavigationCarrierPhase::Riding => {
            if !on_carrier {
                d.blocked = true;
            } else if docked(&f.carrier, &f.exit_support) {
                d.phase = NavigationCarrierPhase::Leaving;
                d.target = Some(f.exit);
            }
            // Riding intentionally submits zero planar intent. Physics carries.
        }
        NavigationCarrierPhase::Leaving => {
            d.target = Some(f.exit);
            if f.support.as_ref() == Some(&f.exit_id)
                && glam::Vec2::new(f.foot[0] - f.exit[0], f.foot[2] - f.exit[2]).length() <= 0.03
            {
                d.done = true;
            } else if on_carrier && !docked(&f.carrier, &f.exit_support) {
                d.phase = NavigationCarrierPhase::Riding;
                d.target = None;
            } else if !on_carrier && f.support.as_ref() != Some(&f.exit_id) {
                d.blocked = true;
            }
        }
    }
    Ok(d)
}
pub(super) fn sample(
    world: &EngineWorld,
    actor: &str,
    mesh: &str,
    link_id: &str,
    link: &NavigationLink,
    phase: NavigationCarrierPhase,
) -> Result<NavigationCarrierSample, String> {
    let bindings = world
        .get::<NavigationCarriers>(mesh)
        .ok_or("Ride link requires navigation carrier bindings")?;
    validate(bindings)?;
    let b = bindings
        .links
        .get(link_id)
        .ok_or("Ride link binding missing")?;
    let get = |index: usize, station: bool| -> Result<(String, Transform), String> {
        let id = &bindings.entities[index];
        if world.get::<crate::CharacterPlatform>(id).is_none() {
            return Err("Ride bindings require marked character platforms".into());
        }
        if crate::platform_motion::tilting(world, id) {
            return Err("Ride bindings require upright character platforms".into());
        }
        let body = world
            .get::<crate::RigidBody>(id)
            .ok_or("Carrier body missing")?;
        if station && body.kind != "fixed" {
            return Err("Ride stations must be fixed".into());
        }
        let t = world
            .get::<Transform>(id)
            .ok_or("Carrier transform missing")?;
        let t =
            crate::observed_physical_transform(world, id, t, crate::physical_parent(world, id)?)?;
        crate::platform::validate(
            world.get::<crate::CharacterPlatform>(id).unwrap(),
            body,
            world
                .get::<crate::Collider>(id)
                .ok_or("Carrier collider missing")?,
            &t,
        )?;
        Ok((id.clone(), t))
    };
    let (carrier_id, carrier) = get(b.carrier, false)?;
    let (entry_id, entry_support) = get(b.entry_support, true)?;
    let (exit_id, exit_support) = get(b.exit_support, true)?;
    let motor = world
        .get::<CharacterMotor>(actor)
        .ok_or("Carrier actor motor missing")?;
    let frame = NavigationCarrierFrame {
        carrier_id,
        entry_id,
        exit_id,
        carrier,
        entry_support,
        exit_support,
        foot: navigation_agent_foot(world, actor)?,
        support: motor.support.clone(),
        carry_blocked: motor.carry_blocked,
        radius: profile(world, actor, world.get::<NavigationAgent>(actor).unwrap())?.radius,
        entry: link.entry,
        exit: link.exit,
    };
    let decision = decide(&frame, phase)?;
    Ok(NavigationCarrierSample {
        link: link_id.into(),
        frame,
        before: phase,
        decision,
    })
}
pub(super) fn validate_sample(
    sample: &NavigationCarrierSample,
    bake: &NavigationBake,
    start: [f32; 3],
    radius: f32,
) -> Result<(), String> {
    let link = bake
        .links
        .get(&sample.link)
        .ok_or("Sampled carrier link missing")?;
    if link.kind != NavigationLinkKind::Ride
        || sample.frame.foot != start
        || sample.frame.radius != radius
        || sample.frame.entry != link.entry
        || sample.frame.exit != link.exit
        || decide(&sample.frame, sample.before)? != sample.decision
    {
        return Err("Carrier traversal decision differs from its sampled frame".into());
    }
    Ok(())
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<NavigationCarriers>(NAVIGATION_CARRIERS,json!({"requires":[NAVIGATION_MESH],"entity_references":["/entities"],"description":"Ride link UUID to explicit carrier/entry_support/exit_support binding indices. Stations fixed; all bindings marked3D character platforms; carriers may opt into bounded world-Y yaw, docking requires axis alignment. Dock, board, ride and leave use sampled physics support."}),validate)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.navigation_carriers@1", |context| {
            let scene = context.scene();
            let mut errors = Vec::new();
            for (id, e) in &scene.entities {
                if !e.components.contains_key(NAVIGATION_CARRIERS) {
                    if !e.components.contains_key(NAVIGATION_MESH) {
                        continue;
                    }
                    let has_ride = |mesh: &NavigationMesh| {
                        mesh.links
                            .values()
                            .any(|link| link.kind == NavigationLinkKind::Ride)
                    };
                    let unbound =
                        match context.runtime_component::<NavigationMesh>(id, NAVIGATION_MESH) {
                            Some(mesh) => has_ride(mesh),
                            None => context
                                .decode::<NavigationMesh>(id, NAVIGATION_MESH)
                                .ok()
                                .flatten()
                                .as_deref()
                                .is_some_and(has_ride),
                        };
                    if unbound {
                        errors.push(engine_model::Diagnostic::new(
                            "navigation_carriers",
                            format!("/entities/{id}"),
                            "Ride links require explicit physical carrier bindings",
                        ));
                    }
                    continue;
                }
                let result: Result<(), String> = (|| {
                    let v = context
                        .decode::<NavigationCarriers>(id, NAVIGATION_CARRIERS)?
                        .ok_or("Carrier bindings missing")?;
                    validate(&v)?;
                    let decoded_mesh;
                    let mesh: &NavigationMesh =
                        match context.runtime_component::<NavigationMesh>(id, NAVIGATION_MESH) {
                            Some(mesh) => mesh,
                            None => {
                                decoded_mesh = context
                                    .decode::<NavigationMesh>(id, NAVIGATION_MESH)?
                                    .ok_or("Carrier mesh missing")?;
                                &decoded_mesh
                            }
                        };
                    for (key, b) in &v.links {
                        if !mesh
                            .links
                            .get(key)
                            .is_some_and(|l| l.kind == NavigationLinkKind::Ride)
                        {
                            return Err("Carrier binding must name an existing ride link".into());
                        }
                        let link = &mesh.links[key];
                        for (index, point) in
                            [(b.entry_support, link.entry), (b.exit_support, link.exit)]
                        {
                            let pose = crate::geometry::scene_pose(scene, &v.entities[index])
                                .ok_or("Carrier station pose missing")?;
                            if !anchor(&pose, point, link.clearance.radius) {
                                return Err(
                                    "Carrier entry/exit lacks declared support clearance".into()
                                );
                            }
                        }
                        let carrier = crate::geometry::scene_pose(scene, &v.entities[b.carrier])
                            .ok_or("Carrier pose missing")?;
                        if carrier.scale[0].min(carrier.scale[2]) < 2. * link.clearance.radius {
                            return Err("Carrier too narrow for link clearance".into());
                        }
                        for index in [b.carrier, b.entry_support, b.exit_support] {
                            let entity = scene
                                .entities
                                .get(&v.entities[index])
                                .ok_or("Carrier binding entity missing")?;
                            if !entity.components.contains_key(crate::CHARACTER_PLATFORM) {
                                return Err("Carrier binding requires character platform".into());
                            }
                            if entity.components[crate::CHARACTER_PLATFORM]
                                .get("tilting")
                                .and_then(|v| v.as_bool())
                                == Some(true)
                            {
                                return Err(
                                    "Ride bindings require upright character platforms".into()
                                );
                            }
                            if index != b.carrier
                                && entity
                                    .components
                                    .get(crate::RIGID_BODY)
                                    .and_then(|v| v.get("kind"))
                                    .and_then(|v| v.as_str())
                                    != Some("fixed")
                            {
                                return Err("Carrier stations must be fixed".into());
                            }
                        }
                    }
                    if mesh.links.iter().any(|(id, l)| {
                        l.kind == NavigationLinkKind::Ride && !v.links.contains_key(id)
                    }) {
                        return Err("Ride link lacks physical binding".into());
                    }
                    Ok(())
                })();
                if let Err(message) = result {
                    errors.push(engine_model::Diagnostic::new(
                        "navigation_carriers",
                        format!("/entities/{id}"),
                        message,
                    ));
                }
            }
            errors
        })?;
    Ok(())
}
