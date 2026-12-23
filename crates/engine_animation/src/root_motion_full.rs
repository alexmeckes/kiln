//! Full parent-relative orientation extraction. Composition is quaternion-valued;
//! graph blending uses shortest rotation vectors, not Euler channels or winding.
use super::*;

pub(super) fn canonical(q: Quat) -> Quat {
    let mut q = q.normalize();
    let first = [q.w, q.x, q.y, q.z]
        .into_iter()
        .find(|v| *v != 0.)
        .unwrap_or(1.);
    if first < 0. {
        q = -q;
    }
    // Normalize signed zero for canonical JSON checkpoints.
    Quat::from_array(q.to_array().map(|v| if v == 0. { 0. } else { v }))
}
fn relative(clip: &RigClip, joint: &Joint, tick: u32) -> Result<Quat, String> {
    let value = normalized_rotation(rotation(clip, joint, tick)?)?;
    let rest = normalized_rotation(joint.rest.rotation)?;
    if value == rest || value == -rest {
        return Ok(Quat::IDENTITY);
    }
    Ok(canonical(value * rest.conjugate()))
}
fn rotation_vector(q: Quat) -> [f32; 3] {
    let q = canonical(q);
    let v = Vec3::new(q.x, q.y, q.z);
    let length = v.length();
    if length == 0. {
        [0.; 3]
    } else {
        (v * (2. * Vec2::new(q.w, length).to_angle() / length)).to_array()
    }
}
fn tick(
    clip: &RigClip,
    joint: &Joint,
    previous: &BlendClipState,
    current: &BlendClipState,
    definition: &RootMotion,
) -> Result<(Vec3, Quat), String> {
    // Reuse the exact single-tick clock checks and endpoint translation arithmetic.
    let (delta, _) = leaf_delta(clip, joint, previous, current, definition)?;
    let old = relative(clip, joint, previous.position_ticks)?;
    let new = relative(clip, joint, current.position_ticks)?;
    let turn = if current.cycles != previous.cycles {
        old.conjugate()
            * relative(clip, joint, clip.duration_ticks)?
            * relative(clip, joint, 0)?.conjugate()
            * new
    } else {
        old.conjugate() * new
    };
    let travel = if definition.axes == [true; 3] {
        old.conjugate() * Vec3::from_array(delta)
    } else {
        Vec3::ZERO
    };
    Ok((travel, canonical(turn)))
}
#[allow(clippy::too_many_arguments)]
pub(super) fn displacement<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    graph: &AnimationBlendGraph,
    definition: &RootMotion,
    state: &AnimationBlendState,
    previous: &BTreeMap<String, BlendClipState>,
    advanced: bool,
) -> Result<([f32; 3], f32, [f32; 4]), String> {
    let joint = source(world, id, definition)?;
    if previous.len() != state.clips.len() || previous.keys().ne(state.clips.keys()) {
        return Err(
            "Root-motion previous clocks must contain exactly the current graph leaves".into(),
        );
    }
    if !advanced {
        if previous != &state.clips {
            return Err("Root-motion discontinuity must retain matching clocks".into());
        }
        return Ok(([0.; 3], 0., identity_rotation()));
    }
    let rig = world.get::<Rig>(id)?.unwrap();
    let mut translations = BTreeMap::new();
    let mut rotations = BTreeMap::new();
    for (node, current) in &state.clips {
        let clip = rig
            .clips
            .get(&current.clip)
            .ok_or("Root-motion clock has missing clip")?;
        let before = &previous[node];
        let steps = if crate::animation_controller::owns_read(world, id)? {
            crate::animation_controller::interval_steps(clip, before, current)?
        } else {
            1
        };
        let mut clock = before.clone();
        let mut travel = Vec3::ZERO;
        let mut turn = Quat::IDENTITY;
        for _ in 0..steps {
            let next = crate::animation_controller::advance_leaf(&clock, clip)?;
            let (delta, q) = tick(clip, joint, &clock, &next, definition)?;
            travel += turn * delta;
            turn = canonical(turn * q);
            clock = next;
        }
        if clock != *current {
            return Err("Root-motion interval ended at a different clock".into());
        }
        translations.insert(node.clone(), travel.to_array());
        rotations.insert(node.clone(), rotation_vector(turn));
    }
    let delta = crate::animation_blend::evaluate_displacement(
        graph,
        &state.sampled_parameters,
        &joint.name,
        &translations,
    )?;
    let vector = Vec3::from_array(crate::animation_blend::evaluate_displacement(
        graph,
        &state.sampled_parameters,
        &joint.name,
        &rotations,
    )?);
    if delta.iter().any(|v| !v.is_finite())
        || !vector.is_finite()
        || vector.length() > MAX_ROOT_MOTION_YAW
    {
        return Err(
            "Full root-motion blend exceeds finite displacement or tau rotation-vector bound"
                .into(),
        );
    }
    let turn = if vector == Vec3::ZERO {
        Quat::IDENTITY
    } else {
        canonical(Quat::from_scaled_axis(vector))
    };
    Ok((delta, 0., turn.to_array()))
}
