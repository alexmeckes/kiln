//! Bounded virtual-mass impulses from the character's own sweep contacts.
//! Kinematic movement remains swept; push impulses affect real dynamic bodies.
use super::*;
use rapier3d::control::CharacterCollision;
pub const CHARACTER_PUSH: &str = "engine.character_push@1";
pub const CHARACTER_PUSH_STATE: &str = "engine.character_push_state@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterPush {
    pub mass: f32,
    pub max_force: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterPushHit {
    /// Historical provenance, not a live binding.
    pub body: String,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub body_mass: f32,
    pub body_velocity: [f32; 3],
    pub impulse: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterPushSample {
    pub source: CharacterPush,
    pub tick: u64,
    pub velocity: [f32; 3],
    pub hits: Vec<CharacterPushHit>,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterPushState {
    pub sample: Option<CharacterPushSample>,
}
fn validate(c: &CharacterPush) -> Result<(), String> {
    if !finite_range(c.mass, 0.001, 100000.) || !finite_range(c.max_force, 0., 100000.) {
        return Err("Character push requires mass0.001..100000kg and total force0..100000N".into());
    }
    Ok(())
}
fn impulses(sample: &CharacterPushSample) -> Vec<[f32; 3]> {
    let mut remaining = sample.source.max_force / engine_core::TICK_HZ as f32;
    sample
        .hits
        .iter()
        .map(|hit| {
            let normal = Vector::from_array(hit.normal);
            let relative =
                Vector::from_array(hit.body_velocity) - Vector::from_array(sample.velocity);
            let mass = sample.source.mass * hit.body_mass / (sample.source.mass + hit.body_mass);
            let magnitude = (mass * relative.dot(normal).max(0.)).min(remaining);
            remaining = (remaining - magnitude).max(0.);
            (-normal * magnitude).to_array()
        })
        .collect()
}
fn valid_state(state: &CharacterPushState) -> Result<(), String> {
    let Some(s) = &state.sample else {
        return Ok(());
    };
    validate(&s.source)?;
    if s.tick > engine_core::MAX_TICK
        || s.hits.len() > 16
        || s.velocity.iter().any(|n| !n.is_finite() || n.abs() > 1000.)
    {
        return Err("Invalid character push sample bounds".into());
    }
    let mut previous = None;
    for h in &s.hits {
        if !crate::grounding::uuid(&h.body)
            || previous.is_some_and(|id| id >= h.body.as_str())
            || !crate::grounding::point(h.point)
            || !finite_range(h.body_mass, 0.001, 100000.)
            || h.body_velocity
                .iter()
                .any(|n| !n.is_finite() || n.abs() > 100000.)
            || (Vector::from_array(h.normal).length_squared() - 1.).abs() > 0.0001
            || h.normal.iter().any(|n| !n.is_finite())
        {
            return Err("Invalid character push contact sample".into());
        }
        previous = Some(h.body.as_str());
    }
    if s.hits.iter().map(|h| h.impulse).ne(impulses(s)) {
        return Err("Character push impulse differs from recorded masses, velocity and cap".into());
    }
    Ok(())
}
pub(super) fn solve(
    physics: &mut PhysicsState,
    source: CharacterPush,
    tick: u64,
    velocity: Vector,
    collisions: &[CharacterCollision],
) -> Result<CharacterPushState, String> {
    let mut hits = BTreeMap::new();
    for collision in collisions {
        let Some(id) = physics.collider_entity(collision.handle) else {
            continue;
        };
        let Some(link) = physics.links.get(id) else {
            continue;
        };
        let body = &physics.world.bodies[link.body];
        if !body.is_dynamic() {
            continue;
        }
        let normal = collision
            .hit
            .normal1
            .try_normalize()
            .ok_or("Invalid push contact normal")?;
        let point = collision.hit.witness1;
        hits.entry(id.to_owned()).or_insert(CharacterPushHit {
            body: id.to_owned(),
            point: point.to_array(),
            normal: normal.to_array(),
            body_mass: body.mass(),
            body_velocity: body.velocity_at_point(point).to_array(),
            impulse: [0.; 3],
        });
    }
    if hits.len() > 16 {
        return Err("Character push exceeded16 dynamic contacts".into());
    }
    let mut sample = CharacterPushSample {
        source,
        tick,
        velocity: velocity.to_array(),
        hits: hits.into_values().collect(),
    };
    let resolved = impulses(&sample);
    for (hit, impulse) in sample.hits.iter_mut().zip(resolved) {
        hit.impulse = impulse;
    }
    let state = CharacterPushState {
        sample: Some(sample),
    };
    valid_state(&state)?;
    for hit in &state.sample.as_ref().unwrap().hits {
        let handle = physics.links[&hit.body].body;
        physics.world.bodies[handle].apply_impulse_at_point(
            Vector::from_array(hit.impulse),
            Vector::from_array(hit.point),
            true,
        );
        physics.mark_body_dirty(handle);
    }
    Ok(state)
}
pub(super) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<CharacterPush>() {
        return Ok(());
    }
    for id in world.query::<CharacterPush>() {
        if world.get::<CharacterPushState>(&id).is_none() {
            world.insert(&id, CharacterPushState::default())?;
        }
    }
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<CharacterPushState>() {
        return Ok(());
    }
    for (view, state) in world.iter_views_with::<CharacterPushState>() {
        if view.get::<CharacterPush>().is_none() {
            return Err("Orphan character push receipt".into());
        }
        valid_state(state)?;
        if state
            .sample
            .as_ref()
            .is_some_and(|s| s.tick != world.tick() && s.tick.checked_add(1) != Some(world.tick()))
        {
            return Err("Stale character push receipt".into());
        }
    }
    Ok(())
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<CharacterPush>(CHARACTER_PUSH,json!({"requires":[CHARACTER_CONTROLLER],"description":"Own-motion swept contacts push dynamic bodies with reduced virtual/target mass, capped by one total force budget. Up to16 distinct targets, stable UUID order; no carry or penetration impulses.","fields":{"mass":"0.001..100000kg","max_force":"0..100000N"}}),validate)?;
    builder.register_component::<CharacterPushState>(CHARACTER_PUSH_STATE,json!({"scope":"runtime","requires":[CHARACTER_PUSH],"description":"Saved sampled masses, velocity, contact geometry and actual bounded push impulses. Target UUIDs are historical provenance."}),valid_state)?;
    builder.register_component_clock_fields::<CharacterPushState>(
        CHARACTER_PUSH_STATE,
        engine_core::ClockFields::new(&["/sample/tick"]),
    )?;
    Ok(())
}
