//! In-place reconciliation preserves solver allocation and no-op history.
use engine_core::{EngineBuilder, EngineWorld};
use rapier3d::prelude::*;
pub type BodyMotionSettings3d = engine_core::body_motion_settings::BodyMotionSettings<3>;
pub const BODY_MOTION_SETTINGS: &str = "engine.body_motion3d@1";
pub(crate) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    engine_core::body_motion_settings::register::<3>(
        b,
        BODY_MOTION_SETTINGS,
        crate::RIGID_BODY,
        &[
            "engine.character_controller@1",
            "engine.character_platform@1",
        ],
    )
}
pub(crate) fn validate_world(w: &EngineWorld) -> Result<(), String> {
    for id in w.query::<BodyMotionSettings3d>() {
        w.get::<BodyMotionSettings3d>(&id).unwrap().validate()?;
        if !w.get::<crate::RigidBody>(&id).is_some_and(|b| {
            let id = id.as_str();
            b.kind == "dynamic"
                && w.get::<crate::CharacterController>(id).is_none()
                && w.get::<crate::CharacterPlatform>(id).is_none()
        }) {
            return Err("Motion settings require an ordinary dynamic body".into());
        }
    }
    Ok(())
}
pub(crate) fn locks(s: &BodyMotionSettings3d) -> LockedAxes {
    let mut flags = LockedAxes::empty();
    for (locked, flag) in s.lock_translation.iter().zip([
        LockedAxes::TRANSLATION_LOCKED_X,
        LockedAxes::TRANSLATION_LOCKED_Y,
        LockedAxes::TRANSLATION_LOCKED_Z,
    ]) {
        if *locked {
            flags |= flag;
        }
    }
    for (locked, flag) in s.lock_rotation.iter().zip([
        LockedAxes::ROTATION_LOCKED_X,
        LockedAxes::ROTATION_LOCKED_Y,
        LockedAxes::ROTATION_LOCKED_Z,
    ]) {
        if *locked {
            flags |= flag;
        }
    }
    flags
}
fn thresholds(s: &BodyMotionSettings3d) -> (f32, f32) {
    if s.can_sleep {
        (
            RigidBodyActivation::default_normalized_linear_threshold(),
            RigidBodyActivation::default_angular_threshold(),
        )
    } else {
        (-1., -1.)
    }
}
pub(crate) fn validate_backend(
    body: &RigidBody,
    settings: Option<&BodyMotionSettings3d>,
) -> Result<(), String> {
    let s = settings.cloned().unwrap_or_default();
    s.validate()?;
    let (linear, angular) = thresholds(&s);
    let a = body.activation();
    if body.linear_damping() != s.linear_damping
        || body.angular_damping() != s.angular_damping
        || body.locked_axes() != locks(&s)
        || body.is_ccd_enabled() != s.ccd_enabled
        || a.normalized_linear_threshold != linear
        || a.angular_threshold != angular
        || a.time_until_sleep != RigidBodyActivation::default_time_until_sleep()
        || (!s.can_sleep && body.is_sleeping())
    {
        return Err("Body motion settings disagree with solver checkpoint".into());
    }
    Ok(())
}
pub(crate) fn reconcile(w: &mut EngineWorld) -> Result<(), String> {
    // Only opted-in or formerly opted-in bodies need settings work. Do not
    // allocate a second full-body list for legacy scenes.
    let mut desired: std::collections::BTreeMap<_, _> = w
        .query::<BodyMotionSettings3d>()
        .into_iter()
        .map(|id| {
            let settings = w.get::<BodyMotionSettings3d>(&id).cloned();
            (id, settings)
        })
        .collect();
    let state = w.resource_mut::<crate::PhysicsState>().unwrap();
    for (id, link) in &state.links {
        if link.motion_settings.is_some() {
            desired.entry(id.clone()).or_insert(None);
        }
    }
    let mut updates = vec![];
    for (id, settings) in desired {
        let link = state.links.get_mut(&id).unwrap();
        let s = settings.clone().unwrap_or_default();
        let changed = s != link.motion_settings.clone().unwrap_or_default();
        let body = &state.world.bodies[link.body];
        let mut linear = body.linvel().to_array();
        let mut angular = body.angvel().to_array();
        let before = (linear, angular);
        for axis in 0..3 {
            // Preserve tiny solver roundoff on unchanged settings. Rewriting it
            // on every no-op edit would lose exact history and inhibit sleeping.
            if s.lock_translation[axis] && (changed || linear[axis].abs() > 1e-5) {
                linear[axis] = 0.;
            }
            if s.lock_rotation[axis] && (changed || angular[axis].abs() > 1e-5) {
                angular[axis] = 0.;
            }
        }
        if changed || before != (linear, angular) {
            let body = &mut state.world.bodies[link.body];
            if changed {
                body.set_linear_damping(s.linear_damping);
                body.set_angular_damping(s.angular_damping);
                body.set_locked_axes(locks(&s), true);
                body.enable_ccd(s.ccd_enabled);
                let (linear, angular) = thresholds(&s);
                let a = body.activation_mut();
                a.normalized_linear_threshold = linear;
                a.angular_threshold = angular;
                a.time_since_can_sleep = 0.;
                body.wake_up(true);
            }
            body.set_linvel(Vector::from_array(linear), changed);
            body.set_angvel(Vector::from_array(angular), changed);
            link.config.velocity = linear;
            updates.push((id, link.config.clone()));
        }
        link.motion_settings = settings;
    }
    for (id, body) in updates {
        w.insert(&id, body)?;
    }
    Ok(())
}
