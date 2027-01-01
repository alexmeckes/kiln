//! Exact analytic two-bone inverse kinematics solver.
use crate::error::{Result, invalid};
use crate::types::{cross, dot, sub};
use serde::{Deserialize, Serialize};

/// Result of exact analytic two-bone inverse kinematics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct TwoBoneIkResult {
    /// Unit quaternion `[x, y, z, w]` rotating the rest upper-bone vector onto the solved upper-bone vector.
    pub upper_rotation: [f32; 4],
    /// Unit quaternion `[x, y, z, w]` rotating the rest lower-bone vector onto the solved lower-bone vector.
    pub lower_rotation: [f32; 4],
    /// Solved mid-joint (knee/elbow) position.
    pub solved_mid: [f32; 3],
    /// Solved end-effector (ankle/wrist) position.
    pub solved_end: [f32; 3],
    /// Distance `|solved_end - target|`.
    pub reach_error: f32,
    /// `true` when `target` lay outside the reachable annulus `[|L1 - L2|, L1 + L2]`.
    pub clamped: bool,
}

#[inline]
fn norm_f64(v: [f64; 3]) -> f64 {
    dot(v, v).sqrt()
}

#[inline]
fn scale_f64(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

#[inline]
fn add_f64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn orthogonal_unit_vec(v: [f64; 3]) -> [f64; 3] {
    let ref_axis = if v[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let c = cross(v, ref_axis);
    let len = norm_f64(c);
    if len > 1e-15 {
        scale_f64(c, 1.0 / len)
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn quat_normalize_f64(q: [f64; 4]) -> [f64; 4] {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len > 1e-15 && len.is_finite() {
        [q[0] / len, q[1] / len, q[2] / len, q[3] / len]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn quat_from_two_unit_vectors_f64(from: [f64; 3], to: [f64; 3]) -> [f64; 4] {
    let c = dot(from, to).clamp(-1.0, 1.0);
    if c > 1.0 - 1e-12 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    if c < -1.0 + 1e-12 {
        let axis = orthogonal_unit_vec(from);
        return [axis[0], axis[1], axis[2], 0.0];
    }
    let v = cross(from, to);
    quat_normalize_f64([v[0], v[1], v[2], 1.0 + c])
}

/// Solves exact analytic two-bone inverse kinematics for `(root -> mid -> end)` reaching `target`
/// with bend direction guided by `pole_dir`.
pub fn solve_two_bone_ik(
    root: [f32; 3],
    mid: [f32; 3],
    end: [f32; 3],
    target: [f32; 3],
    pole_dir: [f32; 3],
) -> Result<TwoBoneIkResult> {
    if root
        .iter()
        .chain(&mid)
        .chain(&end)
        .chain(&target)
        .chain(&pole_dir)
        .any(|c| !c.is_finite())
    {
        return Err(invalid("solve_two_bone_ik requires finite coordinates"));
    }

    let r = root.map(f64::from);
    let m = mid.map(f64::from);
    let e = end.map(f64::from);
    let t = target.map(f64::from);
    let pole = pole_dir.map(f64::from);

    let u_rest = sub(m, r);
    let l_rest = sub(e, m);
    let l1 = norm_f64(u_rest);
    let l2 = norm_f64(l_rest);
    if l1 <= 1e-6 || l2 <= 1e-6 {
        return Err(invalid(
            "solve_two_bone_ik requires non-degenerate upper and lower bone lengths (> 1e-6)",
        ));
    }

    let u_rest_dir = scale_f64(u_rest, 1.0 / l1);
    let l_rest_dir = scale_f64(l_rest, 1.0 / l2);

    let to_target = sub(t, r);
    let raw_dist = norm_f64(to_target);
    let margin = 1e-5_f64.min(0.25 * l1.min(l2));
    let min_reach = (l1 - l2).abs() + margin;
    let max_reach = (l1 + l2) - margin;

    let clamped = raw_dist < min_reach || raw_dist > max_reach;
    let d = raw_dist.clamp(min_reach, max_reach);

    let t_dir = if raw_dist > 1e-12 {
        scale_f64(to_target, 1.0 / raw_dist)
    } else {
        u_rest_dir
    };

    let pole_proj = sub(pole, scale_f64(t_dir, dot(pole, t_dir)));
    let pole_proj_len = norm_f64(pole_proj);
    let bend_dir = if pole_proj_len > 1e-9 {
        scale_f64(pole_proj, 1.0 / pole_proj_len)
    } else {
        let rest_proj = sub(u_rest, scale_f64(t_dir, dot(u_rest, t_dir)));
        let rest_proj_len = norm_f64(rest_proj);
        if rest_proj_len > 1e-9 {
            scale_f64(rest_proj, 1.0 / rest_proj_len)
        } else {
            orthogonal_unit_vec(t_dir)
        }
    };

    let cos_alpha = ((l1 * l1 + d * d - l2 * l2) / (2.0 * l1 * d)).clamp(-1.0, 1.0);
    let sin_alpha = (1.0 - cos_alpha * cos_alpha).max(0.0).sqrt();

    let solved_mid_f64 = add_f64(
        r,
        add_f64(
            scale_f64(t_dir, l1 * cos_alpha),
            scale_f64(bend_dir, l1 * sin_alpha),
        ),
    );
    let solved_end_f64 = add_f64(r, scale_f64(t_dir, d));

    let u_solved = sub(solved_mid_f64, r);
    let l_solved = sub(solved_end_f64, solved_mid_f64);
    let u_solved_dir = scale_f64(u_solved, 1.0 / norm_f64(u_solved));
    let l_solved_dir = scale_f64(l_solved, 1.0 / norm_f64(l_solved));

    let upper_q = quat_from_two_unit_vectors_f64(u_rest_dir, u_solved_dir);
    let lower_q = quat_from_two_unit_vectors_f64(l_rest_dir, l_solved_dir);

    let solved_mid = solved_mid_f64.map(|v| v as f32);
    let solved_end = solved_end_f64.map(|v| v as f32);
    let reach_error = norm_f64(sub(solved_end.map(f64::from), t)) as f32;

    Ok(TwoBoneIkResult {
        upper_rotation: upper_q.map(|v| v as f32),
        lower_rotation: lower_q.map(|v| v as f32),
        solved_mid,
        solved_end,
        reach_error,
        clamped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_bone_ik_reaches_interior_and_clamps_far_target() {
        let res = solve_two_bone_ik(
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 0.5],
            [0.0, 0.0, 0.0],
            [0.0, 0.3, 0.2],
            [0.0, 1.0, 0.0],
        )
        .unwrap();
        assert!(!res.clamped);
        assert!(res.reach_error < 1e-4);

        let far = solve_two_bone_ik(
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 0.5],
            [0.0, 0.0, 0.0],
            [0.0, 5.0, 0.0],
            [0.0, 1.0, 0.0],
        )
        .unwrap();
        assert!(far.clamped);
    }
}
