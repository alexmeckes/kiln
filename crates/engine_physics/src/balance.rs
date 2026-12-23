//! Bounded kinematic balance: project an explicit center onto the sampled foot
//! support hull, then submit one swept capsule request. This is not ragdoll dynamics.
use crate::*;
use engine_core::{ClockFields, MAX_TICK, TICK_HZ};
use engine_model::Scene;
use glam::{Quat, Vec2, Vec3};

pub const CHARACTER_BALANCE: &str = "engine.character_balance@1";
pub const CHARACTER_BALANCE_STATE: &str = "engine.character_balance_state@1";
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterBalance {
    pub probes: Vec<String>,
    /// World-XZ game input in meters/sec; correction and input share max_speed.
    pub desired_velocity: [f32; 2],
    /// Body yaw-frame meters from capsule center, projected into the support plane.
    pub center_offset: [f32; 3],
    pub gain: f32,
    pub max_correction_speed: f32,
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BalanceOutput {
    pub support_hull: Vec<[f32; 2]>,
    pub projected_center: [f32; 2],
    pub correction: [f32; 2],
    pub displacement: [f32; 3],
    pub no_support: bool,
    pub correction_capped: bool,
    pub speed_capped: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BalanceSample {
    pub tick: u64,
    pub sampled: CharacterBalance,
    pub center: [f32; 2],
    pub contacts: Vec<[f32; 3]>,
    pub max_speed: f32,
    pub output: BalanceOutput,
    pub receipt: Option<CharacterMotionReceipt>,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterBalanceState {
    pub admitted_tick: u64,
    pub probes: Vec<String>,
    pub sample: Option<BalanceSample>,
}
fn ids(ids: &[String]) -> bool {
    !ids.is_empty()
        && ids.len() <= 8
        && ids.iter().all(|s| crate::grounding::uuid(s))
        && ids.iter().collect::<BTreeSet<_>>().len() == ids.len()
}
fn validate(d: &CharacterBalance) -> Result<(), String> {
    if !ids(&d.probes)
        || d.desired_velocity
            .iter()
            .any(|v| !finite_range(*v, -100., 100.))
        || d.center_offset.iter().any(|v| !finite_range(*v, -10., 10.))
        || !finite_range(d.gain, 0., 60.)
        || !finite_range(d.max_correction_speed, 0., 10.)
    {
        return Err("Balance requires1..8 distinct probe UUIDs, velocity +/-100m/s, center offset +/-10m, gain0..60/sec and correction0..10m/s".into());
    }
    Ok(())
}
fn cross(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (b - a).perp_dot(c - a)
}
pub(crate) fn hull(contacts: &[[f32; 3]]) -> Vec<Vec2> {
    let mut p: Vec<_> = contacts.iter().map(|p| Vec2::new(p[0], p[2])).collect();
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let mut lower = Vec::new();
    let mut upper = Vec::new();
    for &v in &p {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], v) <= 0. {
            lower.pop();
        }
        lower.push(v);
    }
    for &v in p.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], v) <= 0. {
            upper.pop();
        }
        upper.push(v);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}
pub(crate) fn nearest(p: Vec2, h: &[Vec2]) -> Vec2 {
    if h.is_empty() {
        return p;
    }
    if h.len() == 1 {
        return h[0];
    }
    if h.len() >= 3 && (0..h.len()).all(|i| cross(h[i], h[(i + 1) % h.len()], p) >= 0.) {
        return p;
    }
    let mut best = h[0];
    let mut distance = (p - best).length_squared();
    for i in 0..h.len() {
        let a = h[i];
        let edge = h[(i + 1) % h.len()] - a;
        let t = ((p - a).dot(edge) / edge.length_squared()).clamp(0., 1.);
        let v = a + edge * t;
        let d = (v - p).length_squared();
        if d < distance {
            distance = d;
            best = v;
        }
    }
    best
}
fn limited(v: Vec2, max: f32) -> (Vec2, bool) {
    let length = v.length();
    if length > max {
        (
            if max == 0. {
                Vec2::ZERO
            } else {
                v * (max / length)
            },
            true,
        )
    } else {
        (v, false)
    }
}
fn solve(s: &BalanceSample) -> BalanceOutput {
    let h = hull(&s.contacts);
    let center = Vec2::from_array(s.center);
    let projected = nearest(center, &h);
    let raw = if s.sampled.enabled {
        (projected - center) * (s.sampled.gain / TICK_HZ as f32)
    } else {
        Vec2::ZERO
    };
    let (correction, correction_capped) =
        limited(raw, s.sampled.max_correction_speed / TICK_HZ as f32);
    let (displacement, speed_capped) = limited(
        Vec2::from_array(s.sampled.desired_velocity) / TICK_HZ as f32 + correction,
        s.max_speed / TICK_HZ as f32,
    );
    BalanceOutput {
        support_hull: h.iter().map(|v| v.to_array()).collect(),
        projected_center: projected.to_array(),
        correction: correction.to_array(),
        displacement: [displacement.x, 0., displacement.y],
        no_support: h.is_empty(),
        correction_capped,
        speed_capped,
    }
}
fn validate_state(s: &CharacterBalanceState) -> Result<(), String> {
    if !ids(&s.probes) || s.admitted_tick > MAX_TICK {
        return Err("Invalid balance admission/bindings".into());
    }
    if let Some(p) = &s.sample {
        validate(&p.sampled)?;
        if p.tick > MAX_TICK
            || p.tick < s.admitted_tick
            || p.sampled.probes != s.probes
            || p.contacts.len() > s.probes.len()
            || p.contacts.iter().any(|v| !crate::grounding::point(*v))
            || !crate::grounding::point([p.center[0], 0., p.center[1]])
            || !finite_range(p.max_speed, 0., 100.)
            || solve(p) != p.output
        {
            return Err("Balance output disagrees with bounded support/input sample".into());
        }
        if let Some(r) = &p.receipt {
            crate::character_motion::validate_receipt(r)?;
            if r.tick != p.tick
                || r.requested_displacement != p.output.displacement
                || r.delta_yaw != 0.
            {
                return Err("Balance motion receipt differs from its request".into());
            }
        }
    }
    Ok(())
}
fn validate_live(w: &EngineWorld) -> Result<(), String> {
    let ids = w.query::<CharacterBalance>();
    if ids.len() > 16 {
        return Err("At most16 balance controllers".into());
    }
    for id in ids {
        let d = w.get::<CharacterBalance>(&id).unwrap();
        validate(d)?;
        if w.get::<CharacterController>(&id).is_none()
            || w.get::<CharacterMotion>(&id).is_none()
            || w.get::<CharacterMotor>(&id).is_none()
            || w.get::<NavigationAgent>(&id).is_some()
            || w.get::<CharacterRootMotion>(&id).is_some()
        {
            return Err("Balance requires exclusive CharacterMotion authority; navigation/root-motion are incompatible".into());
        }
        for p in &d.probes {
            if !w.get::<GroundProbe>(p).is_some_and(|p| p.body == id) {
                return Err("Balance probes must belong to this capsule".into());
            }
        }
    }
    Ok(())
}
pub(crate) fn validate_scene(s: &Scene) -> Result<(), String> {
    let mut count = 0;
    for (id, e) in &s.entities {
        let Some(v) = e.components.get(CHARACTER_BALANCE) else {
            continue;
        };
        count += 1;
        let d: CharacterBalance = serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
        validate(&d)?;
        if !e.components.contains_key(CHARACTER_CONTROLLER)
            || !e.components.contains_key(CHARACTER_MOTION)
            || !e.components.contains_key(CHARACTER_MOTOR)
            || e.components.contains_key(NAV_AGENT)
            || e.components.contains_key(CHARACTER_ROOT_MOTION)
        {
            return Err("Balance requires exclusive capsule displacement mode".into());
        }
        for p in &d.probes {
            let p: GroundProbe = serde_json::from_value(
                s.entities
                    .get(p)
                    .and_then(|e| e.components.get(GROUND_PROBE))
                    .ok_or("Balance probe missing")?
                    .clone(),
            )
            .map_err(|e| e.to_string())?;
            if p.body != *id {
                return Err("Balance probe belongs to another body".into());
            }
        }
    }
    if count > 16 {
        return Err("At most16 balance controllers".into());
    }
    Ok(())
}
fn initialize(w: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    validate_live(w)?;
    for id in w.query::<CharacterBalance>() {
        let probes = w.get::<CharacterBalance>(&id).unwrap().probes.clone();
        if w.get::<CharacterBalanceState>(&id)
            .is_none_or(|s| s.probes != probes)
        {
            w.insert(
                &id,
                CharacterBalanceState {
                    admitted_tick: w.tick(),
                    probes,
                    sample: None,
                },
            )?;
        }
    }
    for id in w.query::<CharacterBalanceState>() {
        if w.get::<CharacterBalance>(&id).is_none() {
            w.remove_component::<CharacterBalanceState>(&id)?;
        }
    }
    Ok(())
}
fn update(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    initialize(w, c)?;
    for id in w.query::<CharacterBalance>() {
        let d = w.get::<CharacterBalance>(&id).unwrap().clone();
        let t = &w
            .resource::<PhysicsState>()
            .unwrap()
            .links
            .get(&id)
            .ok_or("Balance body missing from physics")?
            .last_transform;
        let center = Vec3::from_array(t.translation)
            + Quat::from_array(t.rotation) * Vec3::from_array(d.center_offset);
        let mut contacts = Vec::new();
        for p in &d.probes {
            let p = w
                .get::<GroundProbeState>(p)
                .ok_or("Balance ground sample missing")?;
            if p.tick != c.tick {
                return Err("Balance needs this tick's prior-physics probe observations".into());
            }
            if let Some(point) = p.contact {
                contacts.push(point);
            }
        }
        let mut s = BalanceSample {
            tick: c.tick,
            sampled: d,
            center: [center.x, center.z],
            contacts,
            max_speed: w.get::<CharacterController>(&id).unwrap().max_speed,
            output: BalanceOutput {
                support_hull: vec![],
                projected_center: [0.; 2],
                correction: [0.; 2],
                displacement: [0.; 3],
                no_support: true,
                correction_capped: false,
                speed_capped: false,
            },
            receipt: None,
        };
        s.output = solve(&s);
        submit_character_motion(
            w,
            &id,
            CharacterMotionRequest {
                tick: c.tick,
                displacement: s.output.displacement,
                delta_yaw: 0.,
            },
        )?;
        w.get_mut::<CharacterBalanceState>(&id).unwrap().sample = Some(s);
    }
    Ok(())
}
fn complete(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    for id in w.query::<CharacterBalance>() {
        let receipt = w
            .get::<CharacterMotion>(&id)
            .and_then(|m| m.receipt.clone())
            .ok_or("Balance request was not consumed")?;
        let s = w
            .get_mut::<CharacterBalanceState>(&id)
            .ok_or("Balance state missing")?;
        let p = s.sample.as_mut().ok_or("Balance sample missing")?;
        if p.tick != c.tick || receipt.tick != c.tick {
            return Err("Balance receipt has stale clock".into());
        }
        p.receipt = Some(receipt);
        validate_state(s)?;
    }
    Ok(())
}
fn restored(w: &EngineWorld) -> Result<(), String> {
    validate_live(w)?;
    for id in w.query::<CharacterBalance>() {
        let s = w
            .get::<CharacterBalanceState>(&id)
            .ok_or("Balance state missing")?;
        validate_state(s)?;
        if s.probes != w.get::<CharacterBalance>(&id).unwrap().probes || s.admitted_tick > w.tick()
        {
            return Err("Balance admission/bindings stale".into());
        }
        if let Some(p) = &s.sample {
            if p.tick.checked_add(1) != Some(w.tick())
                || p.receipt.is_none()
                || p.receipt != w.get::<CharacterMotion>(&id).unwrap().receipt
            {
                return Err("Balance completed receipt/clock disagrees with physics".into());
            }
        } else if s.admitted_tick != w.tick() {
            return Err("Balance omitted a completed sample".into());
        }
    }
    for id in w.query::<CharacterBalanceState>() {
        if w.get::<CharacterBalance>(&id).is_none() {
            return Err("Orphan balance state".into());
        }
    }
    Ok(())
}
pub(crate) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.add_startup_system(
        SystemDescriptor::new("physics.balance.initialize").after("physics.grounding.initialize"),
        initialize,
    )?;
    b.add_reconcile_system(
        SystemDescriptor::new("physics.balance.reconcile").after("physics.grounding.reconcile"),
        initialize,
    )?;
    b.add_system(
        SystemDescriptor::new("physics.balance")
            .after("physics.grounding")
            .before("physics.step")
            .reads(CHARACTER_BALANCE)
            .reads(GROUND_PROBE_STATE)
            .writes(CHARACTER_MOTION)
            .writes(CHARACTER_BALANCE_STATE),
        update,
    )?;
    b.add_system(
        SystemDescriptor::new("physics.balance.complete")
            .after("physics.step")
            .reads(CHARACTER_MOTION)
            .writes(CHARACTER_BALANCE_STATE),
        complete,
    )?;
    b.add_restore_validator(restored);
    Ok(())
}

pub(crate) fn register_types(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<CharacterBalance>(CHARACTER_BALANCE,json!({"requires":[CHARACTER_CONTROLLER,CHARACTER_MOTOR,CHARACTER_MOTION],"entity_references":["/probes/*"],"description":"Exclusive swept-capsule balance controller. Explicit foot support convex hull in worldXZ; projected center correction shares controller speed budget with game input. No ragdoll dynamics, gait inference or navigation/root-motion composition. Max16.","fields":{"probes":"1..8 owned GroundProbe UUIDs","desired_velocity":"worldXZ m/s +/-100","center_offset":"body yaw-frame meters +/-10","gain":"0..60/sec","max_correction_speed":"0..10m/s","enabled":"bool; disabling correction retains manual velocity"}}),validate)?;
    b.register_component::<CharacterBalanceState>(CHARACTER_BALANCE_STATE,json!({"scope":"runtime","requires":[CHARACTER_BALANCE],"description":"Captured support hull, correction/speed caps, submitted request and complete physics receipt. Applied motion includes gravity/collision/carry; cannot uniquely attribute it to correction."}),validate_state)?;
    b.register_component_clock_fields::<CharacterBalanceState>(
        CHARACTER_BALANCE_STATE,
        ClockFields::new(&["/admitted_tick", "/sample/tick", "/sample/receipt/tick"]),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn support_projection_handles_inside_edge_point_and_line() {
        let h = hull(&[
            [1., 0., 1.],
            [-1., 0., 1.],
            [1., 0., -1.],
            [-1., 0., -1.],
            [0., 0., 0.],
        ]);
        assert_eq!(h.len(), 4);
        assert_eq!(nearest(Vec2::ZERO, &h), Vec2::ZERO);
        assert_eq!(nearest(Vec2::new(2., 0.), &h), Vec2::new(1., 0.));
        assert_eq!(nearest(Vec2::new(1., 1.), &[Vec2::ZERO, Vec2::X]), Vec2::X);
        assert_eq!(nearest(Vec2::ONE, &[Vec2::ZERO]), Vec2::ZERO);
        assert_eq!(nearest(Vec2::ONE, &[]), Vec2::ONE);
    }
}
