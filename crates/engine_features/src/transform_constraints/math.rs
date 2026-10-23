//! Pure frame math shared by live sampling and saved-state validation.
use super::{TransformConstraintRotation, TransformConstraintState};
use engine_core::{
    Transform,
    damping::{DampedRotation, DampedVector3},
};
use glam::{Mat3, Mat4, Quat, Vec3};

pub(super) fn unit(v: [f32; 3]) -> bool {
    let v = Vec3::from_array(v);
    v.is_finite() && (v.length_squared() - 1.).abs() <= 0.0001
}
pub(super) fn rotation(q: [f32; 4]) -> bool {
    let q = Quat::from_array(q);
    q.is_finite() && (q.length_squared() - 1.).abs() <= 0.0001
}
pub(super) fn matrix(t: &Transform) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        Vec3::from_array(t.scale),
        Quat::from_array(t.rotation),
        Vec3::from_array(t.translation),
    )
}
pub(super) fn near_matrix(a: Mat4, b: Mat4) -> bool {
    a.to_cols_array()
        .iter()
        .zip(b.to_cols_array())
        .all(|(a, b)| (*a - b).abs() <= 0.00002 * (1. + a.abs()))
}
pub(super) fn bounded(t: &Transform, local: bool) -> Result<(), String> {
    if t.translation
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 100000.)
        || !rotation(t.rotation)
        || t.scale
            .iter()
            .any(|v| !v.is_finite() || *v < 0.001 || *v > if local { 1000. } else { 100000. })
    {
        return Err("Constraint frames require bounded finite translation, normalized rotation and positive nonsingular scale".into());
    }
    Ok(())
}
pub(super) fn decompose(m: Mat4) -> Result<Transform, String> {
    let (s, r, t) = m.to_scale_rotation_translation();
    let pose = Transform {
        translation: t.to_array(),
        rotation: r.to_array(),
        scale: s.to_array(),
    };
    bounded(&pose, false)?;
    if !m.is_finite() || !near_matrix(m, matrix(&pose)) {
        return Err(
            "Transform constraint requires representable world/local TRS without shear".into(),
        );
    }
    Ok(pose)
}

pub(super) struct SolvedConstraint {
    pub output: Transform,
    pub degenerate: bool,
    pub velocity: Option<[f32; 3]>,
    pub angular_velocity: Option<[f32; 3]>,
}

/// Solve only captured frames. Used identically by sampling and restore validation.
pub(super) fn solve(s: &TransformConstraintState) -> Result<SolvedConstraint, String> {
    let c = &s.sampled;
    if !c.enabled || c.weight == 0. {
        return Ok(SolvedConstraint {
            output: s.input_local.clone(),
            degenerate: false,
            velocity: None,
            angular_velocity: None,
        });
    }
    let mut desired = s.owner_world.clone();
    let mut velocity = None;
    if let Some(p) = &c.position {
        let target = Vec3::from_array(s.target_world.translation) + Vec3::from_array(p.offset);
        desired.translation = if let Some(settings) = p.damping {
            let sample = s
                .damping
                .as_ref()
                .ok_or("Missing captured damping sample")?;
            let next = DampedVector3 {
                value: s.owner_world.translation,
                velocity: sample.input_velocity,
            }
            .step(target.to_array(), sample.dt, settings)?;
            velocity = Some(next.velocity);
            next.value
        } else {
            Vec3::from_array(s.owner_world.translation)
                .lerp(target, c.weight)
                .to_array()
        };
    }
    let mut degenerate = false;
    let mut angular_velocity = s
        .angular_damping
        .as_ref()
        .map(|sample| sample.input_velocity);
    if let Some(kind) = &c.rotation {
        let current = Quat::from_array(s.owner_world.rotation);
        let target = match kind {
            TransformConstraintRotation::Copy { offset, .. } => Some(
                (Quat::from_array(s.target_world.rotation) * Quat::from_array(*offset)).normalize(),
            ),
            TransformConstraintRotation::Aim {
                local_forward,
                local_up,
                world_up,
                ..
            } => {
                let direction = Vec3::from_array(s.target_world.translation)
                    - Vec3::from_array(desired.translation);
                let up = Vec3::from_array(*world_up);
                if direction.length_squared() <= 1e-12
                    || direction.normalize().cross(up).length_squared() <= 1e-10
                {
                    degenerate = true;
                    None
                } else {
                    let forward = direction.normalize();
                    let side = forward.cross(up).normalize();
                    let up = side.cross(forward).normalize();
                    let lf = Vec3::from_array(*local_forward);
                    let lu = Vec3::from_array(*local_up);
                    let local = Mat3::from_cols(lf, lu, lf.cross(lu));
                    let world = Mat3::from_cols(forward, up, forward.cross(up));
                    Some(Quat::from_mat3(&(world * local.transpose())).normalize())
                }
            }
        };
        if let Some(target) = target {
            desired.rotation = if let Some(settings) = kind.damping() {
                let sample = s
                    .angular_damping
                    .as_ref()
                    .ok_or("Missing captured angular damping sample")?;
                let next = DampedRotation {
                    rotation: current.to_array(),
                    angular_velocity: sample.input_velocity,
                }
                .step(target.to_array(), sample.dt, settings)?;
                angular_velocity = Some(next.angular_velocity);
                Quat::from_array(next.rotation)
            } else if c.weight == 1. {
                target
            } else {
                current.slerp(target, c.weight).normalize()
            }
            .to_array();
        }
    }
    bounded(&desired, false)?;
    let parent = matrix(&s.parent_world);
    let local = parent.inverse() * matrix(&desired);
    let decomposed = decompose(local)?;
    // Preserve the exact authored/local scale. Also preserve unowned channels
    // exactly instead of accumulating matrix decomposition round-off each tick.
    let mut output = s.input_local.clone();
    if c.position.is_some() {
        output.translation = decomposed.translation;
    }
    if c.rotation.is_some() && !degenerate {
        output.rotation = decomposed.rotation;
    }
    bounded(&output, true)?;
    if !near_matrix(parent * matrix(&output), matrix(&desired)) {
        return Err(
            "Constraint output cannot preserve local scale and unowned channels without shear"
                .into(),
        );
    }
    Ok(SolvedConstraint {
        output,
        degenerate,
        velocity,
        angular_velocity,
    })
}
