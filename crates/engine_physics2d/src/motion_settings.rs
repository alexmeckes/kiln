//! In-place reconciliation preserves solver allocation and no-op history.
use engine_core::{EngineBuilder, EngineWorld};
use rapier2d::prelude::*;
pub type BodyMotionSettings2d = engine_core::body_motion_settings::BodyMotionSettings<2>;
pub const BODY_MOTION_SETTINGS: &str = "engine.body_motion2d@1";
pub(crate) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    engine_core::body_motion_settings::register::<2>(
        b,
        BODY_MOTION_SETTINGS,
        crate::RIGID_BODY2D,
        &[
            "engine.character_controller2d@1",
            "engine.top_down_controller2d@1",
            "engine.character_platform2d@1",
        ],
    )
}
pub(crate) fn validate_world(w: &EngineWorld) -> Result<(), String> {
    engine_core::body_motion_settings::validate_world::<2>(w, |view| {
        view.get::<crate::RigidBody2d>().is_some_and(|b| {
            b.kind == crate::BodyKind2d::Dynamic
                && view.get::<crate::CharacterController2d>().is_none()
                && view.get::<crate::TopDownController2d>().is_none()
                && view.get::<crate::CharacterPlatform2d>().is_none()
        })
    })
}
pub(crate) fn locks(s: &BodyMotionSettings2d, config: &crate::RigidBody2d) -> LockedAxes {
    let mut flags = crate::state::locked_axes(config);
    if s.lock_translation[0] {
        flags |= LockedAxes::TRANSLATION_LOCKED_X;
    }
    if s.lock_translation[1] {
        flags |= LockedAxes::TRANSLATION_LOCKED_Y;
    }
    if s.lock_rotation[2] {
        flags |= LockedAxes::ROTATION_LOCKED;
    }
    flags
}
fn thresholds(s: &BodyMotionSettings2d) -> (f32, f32) {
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
    settings: Option<&BodyMotionSettings2d>,
    config: &crate::RigidBody2d,
) -> Result<(), String> {
    let s = settings.cloned().unwrap_or_default();
    s.validate()?;
    let (linear, angular) = thresholds(&s);
    let a = body.activation();
    if body.linear_damping() != s.linear_damping
        || body.angular_damping() != s.angular_damping
        || body.locked_axes() != locks(&s, config)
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
    if !w.has_component_type::<BodyMotionSettings2d>()
        && w.resource::<crate::state::PhysicsState>()
            .unwrap()
            .clean_no_motion_settings
    {
        return Ok(());
    }
    // Only opted-in or formerly opted-in bodies need settings work. Do not
    // allocate a second full-body list for legacy scenes.
    let mut desired: Vec<(
        usize,
        engine_core::EntityHandle,
        Option<BodyMotionSettings2d>,
    )> = {
        let state = w.resource::<crate::state::PhysicsState>().unwrap();
        w.iter_handles::<BodyMotionSettings2d>()
            .map(|(handle, settings)| {
                let id = w.entity_id(handle).unwrap();
                let idx = state
                    .links
                    .index_by_handle_checked(handle, id)
                    .expect("2D physics link for BodyMotionSettings2d");
                (idx, handle, Some(settings.clone()))
            })
            .collect()
    };
    let state = w.resource_mut::<crate::state::PhysicsState>().unwrap();
    if !state.clean_no_motion_settings {
        let before_len = desired.len();
        for (idx, entry) in state.links.entries().iter().enumerate() {
            if entry.value.motion_settings.is_some()
                && let Some(handle) = entry.handle
                && desired[..before_len]
                    .binary_search_by_key(&idx, |&(i, _, _)| i)
                    .is_err()
            {
                desired.push((idx, handle, None));
            }
        }
        if desired.len() > before_len {
            desired.sort_unstable_by_key(|&(idx, _, _)| idx);
        }
    }
    if desired.is_empty() {
        state.clean_no_motion_settings = true;
        return Ok(());
    }
    let mut updates = vec![];
    for (idx, handle, settings) in desired {
        let link = &mut state.links.get_index_mut(idx).value;
        let s = settings.clone().unwrap_or_default();
        let changed = s != link.motion_settings.clone().unwrap_or_default();
        let body = &state.world.bodies[link.body];
        let mut linear = [body.linvel().x, body.linvel().y, 0.];
        let mut angular = [0., 0., body.angvel()];
        let before = (linear, angular);
        for axis in 0..3 {
            // Preserve tiny solver roundoff on unchanged settings. Rewriting it
            // on every no-op edit would lose exact history and inhibit sleeping.
            if s.lock_translation[axis] && (changed || linear[axis].abs() > 1e-5) {
                linear[axis] = 0.;
            }
            if (s.lock_rotation[axis] || (axis == 2 && link.config.lock_rotation))
                && (changed || angular[axis].abs() > 1e-5)
            {
                angular[axis] = 0.;
            }
        }
        if changed || before != (linear, angular) {
            let body_handle = link.body;
            let body = &mut state.world.bodies[body_handle];
            if changed {
                body.set_linear_damping(s.linear_damping);
                body.set_angular_damping(s.angular_damping);
                body.set_locked_axes(locks(&s, &link.config), true);
                body.enable_ccd(s.ccd_enabled);
                let (linear, angular) = thresholds(&s);
                let a = body.activation_mut();
                a.normalized_linear_threshold = linear;
                a.angular_threshold = angular;
                a.time_since_can_sleep = 0.;
                body.wake_up(true);
            }
            body.set_linvel(Vector::new(linear[0], linear[1]), changed);
            body.set_angvel(angular[2], changed);
            link.config.velocity = [linear[0], linear[1]];
            link.config.angular_velocity = angular[2];
            updates.push((handle, link.config.clone()));
            link.motion_settings = settings;
            state.mark_body_dirty(body_handle);
            state.invalidate_character_cache();
            state.invalidate_live_validation();
            continue;
        }
        if link.motion_settings != settings {
            link.motion_settings = settings;
            state.invalidate_character_cache();
            state.invalidate_live_validation();
        }
    }
    state.clean_no_motion_settings = !state.links.values().any(|l| l.motion_settings.is_some());
    for (handle, body) in updates {
        let id = w.entity_id(handle).unwrap().to_owned();
        w.insert(&id, body)?;
    }
    Ok(())
}
