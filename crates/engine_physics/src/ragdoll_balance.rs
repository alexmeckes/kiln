//! Contact-gated balance assistance for physical ragdolls. These are explicitly
//! bounded external force/torque actuators, not an inferred anatomical muscle model.
use super::*;
use glam::{Quat, Vec2, Vec3};
pub const RAGDOLL_BALANCE: &str = "engine.ragdoll_balance@1";
pub const RAGDOLL_BALANCE_STATE: &str = "engine.ragdoll_balance_state@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollBalance {
    pub root: String,
    pub supports: Vec<String>,
    /// Desired root world orientation, also defines up/support plane.
    pub rotation: [f32; 4],
    /// Desired complete-group center-of-mass height above sampled contacts.
    pub height: f32,
    pub position_gain: f32,
    pub velocity_damping: f32,
    pub angular_gain: f32,
    pub angular_damping: f32,
    pub max_force: f32,
    pub max_torque: f32,
    pub enabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollSupport {
    pub body: String,
    pub ground: String,
    pub point: [f32; 3],
    pub normal: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollBalanceSample {
    pub source: RagdollBalance,
    pub tick: u64,
    pub physical: bool,
    pub mass: f32,
    pub center: [f32; 3],
    pub velocity: [f32; 3],
    pub root_rotation: [f32; 4],
    pub root_angular_velocity: [f32; 3],
    pub gravity: [f32; 3],
    pub supports: Vec<RagdollSupport>,
    pub target: Option<[f32; 3]>,
    pub impulse: [f32; 3],
    pub angular_impulse: [f32; 3],
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollBalanceState {
    pub sample: Option<RagdollBalanceSample>,
}
fn valid(s: &RagdollBalance) -> Result<(), String> {
    if !grounding::uuid(&s.root)
        || s.supports.is_empty()
        || s.supports.len() > 8
        || s.supports.iter().any(|id| !grounding::uuid(id))
        || s.supports.iter().collect::<BTreeSet<_>>().len() != s.supports.len()
        || !convex::unit_rotation(s.rotation)
        || !finite_range(s.height, 0.01, 10.)
        || !finite_range(s.position_gain, 0., 100.)
        || !finite_range(s.velocity_damping, 0., 100.)
        || !finite_range(s.angular_gain, 0., 10000.)
        || !finite_range(s.angular_damping, 0., 10000.)
        || !finite_range(s.max_force, 0., 1e6)
        || !finite_range(s.max_torque, 0., 1e6)
    {
        return Err("Ragdoll balance requires an explicit root,1..8 support bodies, unit target rotation, height0.01..10m and bounded gains/force/torque".into());
    }
    Ok(())
}
type Output = (Option<[f32; 3]>, [f32; 3], [f32; 3]);
fn resolve(s: &RagdollBalanceSample) -> Output {
    if !s.physical || !s.source.enabled || s.supports.is_empty() {
        return (None, [0.; 3], [0.; 3]);
    }
    let frame = Quat::from_array(s.source.rotation);
    let points: Vec<_> = s
        .supports
        .iter()
        .map(|p| (frame.inverse() * Vec3::from_array(p.point)).to_array())
        .collect();
    let hull = balance::hull(&points);
    let center = Vec3::from_array(s.center);
    let local = frame.inverse() * center;
    let projected = balance::nearest(Vec2::new(local.x, local.z), &hull);
    let plane = points.iter().map(|p| p[1]).sum::<f32>() / points.len() as f32;
    let target = frame * Vec3::new(projected.x, plane + s.source.height, projected.y);
    let force = ((target - center) * s.source.position_gain
        - Vec3::from_array(s.velocity) * s.source.velocity_damping
        - Vec3::from_array(s.gravity))
        * s.mass;
    let mut error = frame * Quat::from_array(s.root_rotation).inverse();
    if error.w < 0. {
        error = -error;
    }
    let torque = error.to_scaled_axis() * s.source.angular_gain
        - Vec3::from_array(s.root_angular_velocity) * s.source.angular_damping;
    let dt = 1. / engine_core::TICK_HZ as f32;
    (
        Some(target.to_array()),
        (force.clamp_length_max(s.source.max_force) * dt).to_array(),
        (torque.clamp_length_max(s.source.max_torque) * dt).to_array(),
    )
}
fn state_valid(state: &RagdollBalanceState) -> Result<(), String> {
    let Some(s) = &state.sample else {
        return Ok(());
    };
    valid(&s.source)?;
    if s.tick > engine_core::MAX_TICK
        || !finite_range(s.mass, 0.001, 3_200_000.)
        || !grounding::point(s.center)
        || !convex::unit_rotation(s.root_rotation)
        || s.velocity
            .iter()
            .chain(&s.root_angular_velocity)
            .chain(&s.gravity)
            .any(|n| !n.is_finite() || n.abs() > 100000.)
        || s.supports.len() > 64
    {
        return Err("Invalid ragdoll balance sample bounds".into());
    }
    let up = Quat::from_array(s.source.rotation) * Vec3::Y;
    for p in &s.supports {
        let normal = Vec3::from_array(p.normal);
        if !s.source.supports.contains(&p.body)
            || !grounding::uuid(&p.ground)
            || p.body == p.ground
            || !grounding::point(p.point)
            || !normal.is_finite()
            || (normal.length_squared() - 1.).abs() > 0.0001
            || normal.dot(up) < 0.5
        {
            return Err("Invalid sampled ragdoll support".into());
        }
    }
    if (s.target, s.impulse, s.angular_impulse) != resolve(s) {
        return Err(
            "Ragdoll balance output differs from saved COM/support/velocity reduction".into(),
        );
    }
    Ok(())
}
fn bindings(source: &RagdollBalance, ragdoll: &Ragdoll) -> Result<(), String> {
    valid(source)?;
    let bodies: BTreeSet<_> = ragdoll.bones.iter().map(|bone| &bone.body).collect();
    if !bodies.contains(&source.root) || source.supports.iter().any(|id| !bodies.contains(id)) {
        return Err("Balance root/supports must belong to the same ragdoll".into());
    }
    Ok(())
}
pub(super) fn initialize(w: &mut EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<RagdollBalance>() {
        return Ok(());
    }
    let mut uninitialized = Vec::new();
    for (id, balance) in w.iter::<RagdollBalance>() {
        bindings(
            balance,
            w.get::<Ragdoll>(id).ok_or("Balance requires ragdoll")?,
        )?;
        if w.get::<RagdollBalanceState>(id).is_none() {
            uninitialized.push(id.to_owned());
        }
    }
    for id in uninitialized {
        w.insert(&id, RagdollBalanceState::default())?;
    }
    Ok(())
}
pub(super) fn apply(w: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    if !w.has_component_type::<RagdollBalance>() {
        return Ok(());
    }
    let gravity = w
        .resource::<PhysicsSettings>()
        .ok_or("Missing physics settings")?
        .gravity;
    let mut samples = Vec::new();
    for id in w.query_active::<RagdollBalance>() {
        let source = w.get::<RagdollBalance>(&id).unwrap().clone();
        let ragdoll = w.get::<Ragdoll>(&id).ok_or("Missing ragdoll")?;
        bindings(&source, ragdoll)?;
        let physical = w
            .get::<RagdollState>(&id)
            .ok_or("Missing ragdoll runtime")?
            .mode
            == RagdollMode::Physical;
        let p = w.resource::<PhysicsState>().ok_or("Missing physics")?;
        let mut mass = 0.;
        let mut center = Vector::ZERO;
        let mut velocity = Vector::ZERO;
        let owned: BTreeSet<_> = ragdoll
            .bones
            .iter()
            .map(|bone| bone.body.as_str())
            .collect();
        // Kinematic mode has zero solver mass. Its source masses still produce a
        // valid idle observation; no actuator is applied in that mode.
        for bone in &ragdoll.bones {
            let link = &p.links[&bone.body];
            let body = &p.world.bodies[link.body];
            let m = if physical {
                body.mass()
            } else {
                link.config.mass
            };
            mass += m;
            center += body.center_of_mass() * m;
            velocity += body.linvel() * m;
        }
        center /= mass;
        velocity /= mass;
        let root = &p.world.bodies[p.links[&source.root].body];
        let up = Vector::from_array((Quat::from_array(source.rotation) * Vec3::Y).to_array());
        let mut supports = Vec::new();
        if physical && source.enabled {
            for foot in &source.supports {
                let collider = p.links[foot].collider;
                for pair in p.world.contact_pairs() {
                    let first = pair.collider1 == collider;
                    if !first && pair.collider2 != collider {
                        continue;
                    }
                    let other = if first {
                        pair.collider2
                    } else {
                        pair.collider1
                    };
                    let Some(ground) = p.collider_entity(other) else {
                        continue;
                    };
                    if owned.contains(ground) {
                        continue;
                    }
                    for manifold in pair.manifolds() {
                        if manifold.data.solver_contacts.is_empty() {
                            continue;
                        }
                        let normal = (if first {
                            -manifold.data.normal
                        } else {
                            manifold.data.normal
                        })
                        .try_normalize()
                        .ok_or("Invalid ragdoll support normal")?;
                        if normal.dot(up) < 0.5 {
                            continue;
                        }
                        for point in &manifold.points {
                            let local = if first {
                                point.local_p1
                            } else {
                                point.local_p2
                            };
                            let point = p.world.colliders[collider]
                                .position()
                                .transform_point(local);
                            supports.push(RagdollSupport {
                                body: foot.clone(),
                                ground: ground.to_owned(),
                                point: point.to_array(),
                                normal: normal.to_array(),
                            });
                            if supports.len() > 64 {
                                return Err("Ragdoll balance exceeds64 support contacts".into());
                            }
                        }
                    }
                }
            }
        }
        supports.sort_by(|a, b| {
            a.body
                .cmp(&b.body)
                .then(a.ground.cmp(&b.ground))
                .then_with(|| a.point[0].total_cmp(&b.point[0]))
                .then_with(|| a.point[1].total_cmp(&b.point[1]))
                .then_with(|| a.point[2].total_cmp(&b.point[2]))
        });
        let mut sample = RagdollBalanceSample {
            source,
            tick: ctx.tick,
            physical,
            mass,
            center: center.to_array(),
            velocity: velocity.to_array(),
            root_rotation: root.rotation().to_array(),
            root_angular_velocity: root.angvel().to_array(),
            gravity,
            supports,
            target: None,
            impulse: [0.; 3],
            angular_impulse: [0.; 3],
        };
        (sample.target, sample.impulse, sample.angular_impulse) = resolve(&sample);
        let state = RagdollBalanceState {
            sample: Some(sample),
        };
        state_valid(&state)?;
        samples.push((id, state));
    }
    for (id, state) in samples {
        let sample = state.sample.as_ref().unwrap();
        if sample.target.is_some() {
            let p = w.resource_mut::<PhysicsState>().unwrap();
            let root = p.links[&sample.source.root].body;
            p.world.bodies[root].apply_impulse(Vector::from_array(sample.impulse), true);
            p.world.bodies[root]
                .apply_torque_impulse(Vector::from_array(sample.angular_impulse), true);
            p.mark_body_dirty(root);
        }
        w.insert(&id, state)?;
    }
    Ok(())
}
pub(super) fn validate_restored(w: &EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<RagdollBalance>() && !w.has_component_type::<RagdollBalanceState>() {
        return Ok(());
    }
    if w.has_component_type::<RagdollBalance>() {
        for (id, balance) in w.iter::<RagdollBalance>() {
            bindings(
                balance,
                w.get::<Ragdoll>(id).ok_or("Balance requires ragdoll")?,
            )?;
            let state = w
                .get::<RagdollBalanceState>(id)
                .ok_or("Missing balance state")?;
            state_valid(state)?;
            if state
                .sample
                .as_ref()
                .is_some_and(|s| s.tick != w.tick() && s.tick.checked_add(1) != Some(w.tick()))
            {
                return Err("Stale ragdoll balance sample".into());
            }
        }
    }
    if w.has_component_type::<RagdollBalanceState>() {
        for (id, _) in w.iter::<RagdollBalanceState>() {
            if w.get::<RagdollBalance>(id).is_none() {
                return Err("Orphan ragdoll balance state".into());
            }
        }
    }
    Ok(())
}
pub(super) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<RagdollBalance>(RAGDOLL_BALANCE,json!({"requires":[RAGDOLL],"entity_references":["/root","/supports/*"],"description":"Contact-gated bounded external COM force and root orientation torque for physical ragdolls. Supports are actual prior-solver contacts on declared bones; no contacts means no actuation. This is assisted balance, not anatomical muscle inference.","fields":{"root":"owned body UUID","supports":"1..8 owned body UUIDs","rotation":"unit target world quaternion","height":"COM meters above support plane,0.01..10","position_gain":"0..100/s²","velocity_damping":"0..100/s","angular_gain":"0..10000 Nm/rad","angular_damping":"0..10000 Nm/(rad/s)","max_force":"0..1e6N","max_torque":"0..1e6Nm","enabled":"bool"}}),valid)?;
    b.register_component::<RagdollBalanceState>(RAGDOLL_BALANCE_STATE,json!({"scope":"runtime","requires":[RAGDOLL_BALANCE],"entity_references":["/sample/source/root","/sample/source/supports/*"],"description":"Saved full COM, mass, velocity, contact and orientation inputs with exact capped impulse reduction. Contact UUIDs are historical provenance."}),state_valid)?;
    b.register_component_clock_fields::<RagdollBalanceState>(
        RAGDOLL_BALANCE_STATE,
        engine_core::ClockFields::new(&["/sample/tick"]),
    )?;
    b.model_registry_mut()
        .register_scene_validator(RAGDOLL_BALANCE, |scene| {
            scene
                .entities
                .iter()
                .filter_map(|(id, e)| {
                    let value = e.components.get(RAGDOLL_BALANCE)?;
                    let source: RagdollBalance = serde::Deserialize::deserialize(value).ok()?;
                    let result = e
                        .components
                        .get(RAGDOLL)
                        .ok_or("Balance requires ragdoll".into())
                        .and_then(|v| {
                            <Ragdoll as serde::Deserialize>::deserialize(v)
                                .map_err(|e| e.to_string())
                        })
                        .and_then(|r| bindings(&source, &r));
                    result.err().map(|error| {
                        engine_model::Diagnostic::new(
                            "ragdoll_balance",
                            format!("/entities/{id}"),
                            error,
                        )
                    })
                })
                .collect()
        })?;
    b.model_registry_mut()
        .declare_builtin_scene_validator_reads(
            RAGDOLL_BALANCE,
            &[],
            &[(&[RAGDOLL_BALANCE], &[RAGDOLL_BALANCE, RAGDOLL])],
            Some(&[RAGDOLL_BALANCE]),
        )?;
    b.model_registry_mut()
        .declare_builtin_scene_validator_watch(
            RAGDOLL_BALANCE,
            &[RAGDOLL_BALANCE, RAGDOLL],
            &[],
            false,
            false,
        )?;
    Ok(())
}
