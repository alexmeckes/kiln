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
    for (view, settings) in w.iter_views_with::<BodyMotionSettings3d>() {
        settings.validate()?;
        if !view.get::<crate::RigidBody>().is_some_and(|b| {
            b.kind == "dynamic"
                && view.get::<crate::CharacterController>().is_none()
                && view.get::<crate::CharacterPlatform>().is_none()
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
    let a = body.activation();
    let Some(s) = settings else {
        if body.linear_damping() != 0.
            || body.angular_damping() != 0.
            || body.locked_axes() != LockedAxes::empty()
            || !body.is_ccd_enabled()
            || a.normalized_linear_threshold
                != RigidBodyActivation::default_normalized_linear_threshold()
            || a.angular_threshold != RigidBodyActivation::default_angular_threshold()
            || a.time_until_sleep != RigidBodyActivation::default_time_until_sleep()
        {
            return Err("Body motion settings disagree with solver checkpoint".into());
        }
        return Ok(());
    };
    s.validate()?;
    let (linear, angular) = thresholds(s);
    if body.linear_damping() != s.linear_damping
        || body.angular_damping() != s.angular_damping
        || body.locked_axes() != locks(s)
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
    if !w.has_component_type::<BodyMotionSettings3d>()
        && w.resource::<crate::PhysicsState>()
            .unwrap()
            .clean_no_motion_settings
    {
        return Ok(());
    }
    // Only opted-in or formerly opted-in bodies need settings work. Do not
    // allocate a second full-body list for legacy scenes.
    let mut desired: std::collections::BTreeMap<_, _> = w
        .iter::<BodyMotionSettings3d>()
        .map(|(id, settings)| (id.to_owned(), Some(settings.clone())))
        .collect();
    let state = w.resource_mut::<crate::PhysicsState>().unwrap();
    if !state.clean_no_motion_settings {
        for (id, link) in &state.links {
            if link.motion_settings.is_some() {
                desired.entry(id.clone()).or_insert(None);
            }
        }
    }
    if desired.is_empty() {
        state.clean_no_motion_settings = true;
        return Ok(());
    }
    let mut updates = vec![];
    for (id, settings) in desired {
        let link = state.links.get_mut(&id).unwrap();
        let s = settings.clone().unwrap_or_default();
        let changed = s != link.motion_settings.as_deref().cloned().unwrap_or_default();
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
        link.motion_settings = settings.map(Box::new);
    }
    if !updates.is_empty() {
        state.invalidate_character_cache();
    }
    state.clean_no_motion_settings = !state.links.values().any(|l| l.motion_settings.is_some());
    for (id, body) in updates {
        w.insert(&id, body)?;
    }
    Ok(())
}
