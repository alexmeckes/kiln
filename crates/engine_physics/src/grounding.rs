//! Explicit prior-physics foot probes. Animation consumes resolved contacts before
//! sampling; neither queries nor pose modifiers write physical transforms.
use crate::*;
use engine_core::{ClockFields, MAX_TICK};
use engine_features::{
    FootPlant, FootPlantSurface, JointConstraint, JointConstraintKind, TwoBoneIk,
};
use engine_model::{Diagnostic, Scene};
use glam::{Quat, Vec3};

pub const GROUND_PROBE: &str = "engine.ground_probe@1";
pub const GROUND_PROBE_STATE: &str = "engine.ground_probe_state@1";

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroundProbe {
    pub body: String,
    /// Meters from the capsule bottom in its yaw frame; capsule scale is not applied.
    pub offset: [f32; 3],
    pub above: f32,
    pub below: f32,
    pub snap_distance: f32,
    pub max_slope_radians: f32,
    pub sole_height: f32,
    /// Reacquire once a retained anchor is farther than this from the new ray hit.
    pub max_anchor_drift: f32,
    pub memberships: u32,
    pub filter: u32,
    pub generation: u32,
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroundAnchor {
    pub entity: String,
    pub point: [f32; 3],
    pub normal: [f32; 3],
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroundProbeState {
    pub sampled: GroundProbe,
    pub tick: u64,
    pub body_frame: Transform,
    pub hit: Option<RayHit3d>,
    /// Unit-scale physical collider frame, including nonuniform box shapes.
    pub surface_frame: Option<Transform>,
    pub previous: Option<GroundAnchor>,
    pub anchor: Option<GroundAnchor>,
    pub contact: Option<[f32; 3]>,
    pub normal: [f32; 3],
}
pub(crate) fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
            }
        })
}
pub(crate) fn point(p: [f32; 3]) -> bool {
    p.iter().all(|v| v.is_finite() && v.abs() <= 100000.)
}
fn unit(p: [f32; 3]) -> bool {
    Vec3::from_array(p).is_finite() && (Vec3::from_array(p).length_squared() - 1.).abs() <= 0.0001
}
fn frame(t: &Transform) -> bool {
    point(t.translation)
        && t.scale
            .iter()
            .all(|v| v.is_finite() && *v > 0. && *v <= 100000.)
        && Quat::from_array(t.rotation).is_finite()
        && (Quat::from_array(t.rotation).length_squared() - 1.).abs() <= 0.0001
}
fn validate(p: &GroundProbe) -> Result<(), String> {
    if !uuid(&p.body)
        || p.offset.iter().any(|v| !finite_range(*v, -10., 10.))
        || !finite_range(p.above, 0.001, 10.)
        || !finite_range(p.below, 0., 10.)
        || !finite_range(p.snap_distance, 0., p.below)
        || !finite_range(p.max_slope_radians, 0., 1.5)
        || !finite_range(p.sole_height, 0., 1.)
        || !finite_range(p.max_anchor_drift, 0., 2.)
    {
        return Err("Ground probe requires a body UUID, bounded meter offsets/range, snap <= below, slope0..1.5rad, sole0..1m and drift0..2m".into());
    }
    Ok(())
}
fn up(t: &Transform) -> Vec3 {
    Quat::from_array(t.rotation) * Vec3::Y
}
fn foot(p: &GroundProbe, t: &Transform) -> Vec3 {
    Vec3::from_array(t.translation) - up(t) * (t.scale[1] * 0.5)
        + Quat::from_array(t.rotation) * Vec3::from_array(p.offset)
}
fn query(p: &GroundProbe, t: &Transform) -> RayQuery3d {
    RayQuery3d {
        origin: (foot(p, t) + up(t) * p.above).to_array(),
        direction: (-up(t)).to_array(),
        max_distance: p.above + p.below,
        memberships: p.memberships,
        filter: p.filter,
        excluded_entities: vec![p.body.clone()],
        include_sensors: false,
    }
}
fn anchor_valid(a: &GroundAnchor) -> bool {
    uuid(&a.entity) && point(a.point) && unit(a.normal)
}
type GroundResolution = (Option<GroundAnchor>, Option<[f32; 3]>, [f32; 3]);

/// Pure reduction over captured inputs. Replay never queries today's geometry.
fn resolve(s: &GroundProbeState) -> Result<GroundResolution, String> {
    let p = &s.sampled;
    let up = up(&s.body_frame);
    let Some(h) = &s.hit else {
        return Ok((None, None, up.to_array()));
    };
    let t = s
        .surface_frame
        .as_ref()
        .ok_or("Ground hit has no sampled collider frame")?;
    let rotation = Quat::from_array(t.rotation);
    let origin = Vec3::from_array(t.translation);
    if !p.enabled
        || !unit(h.normal)
        || Vec3::from_array(h.normal).dot(up) < glam::Vec2::from_angle(p.max_slope_radians).x
        || (Vec3::from_array(h.point) - foot(p, &s.body_frame))
            .dot(up)
            .abs()
            > p.snap_distance
    {
        return Ok((None, None, up.to_array()));
    }
    let fresh = GroundAnchor {
        entity: h.entity_id.clone(),
        point: (rotation.inverse() * (Vec3::from_array(h.point) - origin)).to_array(),
        normal: (rotation.inverse() * Vec3::from_array(h.normal))
            .normalize()
            .to_array(),
    };
    let a = s
        .previous
        .as_ref()
        .filter(|a| {
            a.entity == h.entity_id
                && (origin + rotation * Vec3::from_array(a.point) - Vec3::from_array(h.point))
                    .length()
                    <= p.max_anchor_drift
                && (rotation * Vec3::from_array(a.normal)).dot(up)
                    >= glam::Vec2::from_angle(p.max_slope_radians).x
        })
        .unwrap_or(&fresh)
        .clone();
    let normal = (rotation * Vec3::from_array(a.normal)).normalize();
    let contact = origin + rotation * Vec3::from_array(a.point) + normal * p.sole_height;
    if !point(contact.to_array()) {
        return Err("Ground contact exceeds world bounds".into());
    }
    Ok((Some(a), Some(contact.to_array()), normal.to_array()))
}
fn validate_state(s: &GroundProbeState) -> Result<(), String> {
    validate(&s.sampled)?;
    if s.tick > MAX_TICK
        || !frame(&s.body_frame)
        || s.surface_frame
            .as_ref()
            .is_some_and(|t| !frame(t) || t.scale != [1.; 3])
        || s.hit.is_some() != s.surface_frame.is_some()
        || s.previous.as_ref().is_some_and(|a| !anchor_valid(a))
        || s.anchor.as_ref().is_some_and(|a| !anchor_valid(a))
        || s.hit.as_ref().is_some_and(|h| {
            !uuid(&h.entity_id)
                || h.entity_id == s.sampled.body
                || !point(h.point)
                || !point(h.normal)
                || !finite_range(h.distance, 0., s.sampled.above + s.sampled.below)
        })
    {
        return Err("Ground sample contains invalid frames, hit, anchor or clock".into());
    }
    if (s.anchor.clone(), s.contact, s.normal) != resolve(s)? {
        return Err("Ground sample disagrees with captured probe reduction".into());
    }
    Ok(())
}
fn bindings(
    p: &GroundProbe,
    controller: bool,
    ik: Option<&TwoBoneIk>,
    plant: bool,
    surface: bool,
    constraint: Option<&JointConstraint>,
) -> Result<(), String> {
    validate(p)?;
    let ik = ik.ok_or("Ground probe requires TwoBoneIk on the same modifier")?;
    let c =
        constraint.ok_or("Ground probe requires AlignNormal constraint on the same modifier")?;
    if !controller
        || !plant
        || surface
        || c.rig != ik.rig
        || c.joint != ik.tip_joint
        || !matches!(c.kind, JointConstraintKind::AlignNormal { .. })
    {
        return Err("Ground probe requires a capsule, FootPlant and same-rig tip AlignNormal; cannot combine FootPlantSurface".into());
    }
    Ok(())
}
pub(crate) fn validate_live(w: &EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<GroundProbe>() {
        return Ok(());
    }
    let mut count = 0usize;
    for (view, p) in w.iter_views_with::<GroundProbe>() {
        count += 1;
        if count > 64 {
            return Err("At most64 ground probes per scene".into());
        }
        bindings(
            p,
            w.get::<CharacterController>(&p.body).is_some(),
            view.get::<TwoBoneIk>(),
            view.get::<FootPlant>().is_some(),
            view.get::<FootPlantSurface>().is_some(),
            view.get::<JointConstraint>(),
        )?;
    }
    Ok(())
}
fn sample(w: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    validate_live(w)?;
    if !w.has_component_type::<GroundProbe>() {
        return Ok(());
    }
    // Compute all query results in a single deterministic batch before publishing any animation controls.
    struct PendingProbe {
        id: String,
        probe: GroundProbe,
        body_frame: Transform,
        previous: Option<GroundAnchor>,
        ray_slot: Option<usize>,
    }
    let backend = w
        .resource::<PhysicsState>()
        .ok_or("Missing physics backend")?;
    let mut pending = Vec::new();
    let mut rays = Vec::new();
    for (view, p) in w.iter_views_with::<GroundProbe>() {
        let id = view.id();
        let t = backend
            .links
            .get(&p.body)
            .ok_or("Ground body is not admitted to physics")?
            .last_transform
            .clone();
        let ray_slot = if p.enabled {
            let slot = rays.len();
            rays.push(query(p, &t));
            Some(slot)
        } else {
            None
        };
        let previous = view
            .get::<GroundProbeState>()
            .filter(|s| &s.sampled == p)
            .and_then(|s| s.anchor.clone());
        pending.push(PendingProbe {
            id: id.to_owned(),
            probe: p.clone(),
            body_frame: t,
            previous,
            ray_slot,
        });
    }
    let mut ray_hits = if rays.is_empty() {
        Vec::new()
    } else {
        filtered_ray_cast_batch(w, &rays)?
    };
    let backend = w
        .resource::<PhysicsState>()
        .ok_or("Missing physics backend")?;
    let mut samples = Vec::with_capacity(pending.len());
    for item in pending {
        let hit = item.ray_slot.and_then(|slot| ray_hits[slot].take());
        let surface_frame = hit.as_ref().map(|h| {
            let mut t = backend.links[&h.entity_id].last_transform.clone();
            t.scale = [1.; 3];
            t
        });
        let mut s = GroundProbeState {
            sampled: item.probe,
            tick: w.tick(),
            body_frame: item.body_frame,
            hit,
            surface_frame,
            previous: item.previous,
            anchor: None,
            contact: None,
            normal: [0., 1., 0.],
        };
        (s.anchor, s.contact, s.normal) = resolve(&s)?;
        validate_state(&s)?;
        samples.push((item.id, s));
    }
    for (id, s) in samples {
        let plant = w.get_mut::<FootPlant>(&id).unwrap();
        plant.tracking = true;
        plant.contact = s.contact;
        let c = w.get_mut::<JointConstraint>(&id).unwrap();
        if let JointConstraintKind::AlignNormal { normal, .. } = &mut c.kind {
            *normal = s.normal;
        }
        c.enabled = s.contact.is_some();
        w.insert(&id, s)?;
    }
    Ok(())
}
fn restored(w: &EngineWorld) -> Result<(), String> {
    validate_live(w)?;
    if w.has_component_type::<GroundProbe>() {
        for (view, p) in w.iter_views_with::<GroundProbe>() {
            let s = view
                .get::<GroundProbeState>()
                .ok_or("Ground probe missing sample")?;
            validate_state(s)?;
            if (s.tick != w.tick() && s.tick.checked_add(1) != Some(w.tick()))
                || s.sampled.body != p.body
            {
                return Err("Ground probe sample has stale binding/clock".into());
            }
        }
    }
    if w.has_component_type::<GroundProbeState>()
        && w.iter_views_with::<GroundProbeState>()
            .any(|(view, _)| view.get::<GroundProbe>().is_none())
    {
        return Err("Orphan ground probe sample".into());
    }
    Ok(())
}
fn reconcile(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    if w.has_component_type::<GroundProbeState>() {
        let mut orphans = Vec::new();
        for (view, _) in w.iter_views_with::<GroundProbeState>() {
            if view.get::<GroundProbe>().is_none() {
                orphans.push(view.id().to_owned());
            }
        }
        for id in orphans {
            w.remove_component::<GroundProbeState>(&id)?;
        }
    }
    // A zero-delta membership edit may change geometry. Updating producer intent
    // is safe; retained animation samples remain historical until the next tick.
    sample(w, c)
}
fn scene_validate(s: &Scene) -> Vec<Diagnostic> {
    let result = (|| -> Result<(), String> {
        let mut count = 0;
        for e in s.entities.values() {
            let Some(v) = e.components.get(GROUND_PROBE) else {
                continue;
            };
            count += 1;
            let p: GroundProbe = serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
            let ik: Option<TwoBoneIk> = e
                .components
                .get(engine_features::TWO_BONE_IK)
                .map(serde::Deserialize::deserialize)
                .transpose()
                .map_err(|e| e.to_string())?;
            let c: Option<JointConstraint> = e
                .components
                .get(engine_features::JOINT_CONSTRAINT)
                .map(serde::Deserialize::deserialize)
                .transpose()
                .map_err(|e| e.to_string())?;
            bindings(
                &p,
                s.entities
                    .get(&p.body)
                    .is_some_and(|e| e.components.contains_key(CHARACTER_CONTROLLER)),
                ik.as_ref(),
                e.components.contains_key(engine_features::FOOT_PLANT),
                e.components
                    .contains_key(engine_features::FOOT_PLANT_SURFACE),
                c.as_ref(),
            )?;
        }
        if count > 64 {
            return Err("At most64 ground probes per scene".into());
        }
        crate::balance::validate_scene(s)
    })();
    result
        .err()
        .map(|e| vec![Diagnostic::new("character_environment", "/entities", e)])
        .unwrap_or_default()
}
/// Install after PhysicsPlugin and FeaturesPlugin. No automatic gait inference:
/// game policy explicitly controls probe enabled/generation and balance velocity.
pub struct PhysicsCharacterEnvironmentPlugin;
impl Plugin for PhysicsCharacterEnvironmentPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        for name in ["physics.step", "features.animation_blend"] {
            if !b.catalog()["systems"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["name"] == name))
            {
                return Err(
                    "Install PhysicsPlugin and FeaturesPlugin before character environment plugin"
                        .into(),
                );
            }
        }
        b.add_startup_system(
            SystemDescriptor::new("physics.grounding.initialize")
                .after("physics.initialize")
                .before("features.initialize")
                .writes(engine_features::FOOT_PLANT)
                .writes(engine_features::JOINT_CONSTRAINT)
                .writes(GROUND_PROBE_STATE),
            sample,
        )?;
        b.add_system(
            SystemDescriptor::new("physics.grounding")
                .before("features.animation")
                .before("features.animation_blend")
                .before("features.rig")
                .before("physics.step")
                .reads(PHYSICS_STATE)
                .reads(GROUND_PROBE)
                .writes(engine_features::FOOT_PLANT)
                .writes(engine_features::JOINT_CONSTRAINT)
                .writes(GROUND_PROBE_STATE),
            sample,
        )?;
        b.add_reconcile_system(
            SystemDescriptor::new("physics.grounding.reconcile")
                .after("physics.reconcile")
                .before("features.reconcile"),
            reconcile,
        )?;
        b.add_restore_validator(restored);
        crate::balance::register(b)
    }
}

pub(crate) fn register_types(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<GroundProbe>(GROUND_PROBE,json!({"requires":[engine_features::TWO_BONE_IK,engine_features::FOOT_PLANT,engine_features::JOINT_CONSTRAINT],"entity_references":["/body"],"description":"Prior-completed-physics downward ray from explicit capsule-bottom meter offset; world-Y gravity only. Owns FootPlant tracking/contact and same-modifier tip AlignNormal normal/enabled. Max64. Game controls before physics.grounding.","fields":{"body":"CharacterController UUID","offset":"body yaw-frame meters +/-10","above":"0.001..10m","below":"0..10m","snap_distance":"0..below","max_slope_radians":"0..1.5","sole_height":"0..1m","max_anchor_drift":"0..2m","memberships":"u32","filter":"u32","generation":"u32 reacquisition token","enabled":"bool explicit gait phase"}}),validate)?;
    b.register_component::<GroundProbeState>(GROUND_PROBE_STATE,json!({"scope":"runtime","requires":[GROUND_PROBE],"description":"Captured query, completed body/surface frame and local anchor. Historical hit IDs are provenance. Pure exact reduction; no geometry query on restore."}),validate_state)?;
    b.register_component_clock_fields::<GroundProbeState>(
        GROUND_PROBE_STATE,
        ClockFields::new(&["/tick"]),
    )?;
    b.model_registry_mut()
        .register_scene_validator("engine.character_environment@1", scene_validate)?;
    crate::balance::register_types(b)
}
