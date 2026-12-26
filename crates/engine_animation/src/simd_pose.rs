//! Deterministic 4-wide FMA-free IEEE-754 SIMD-friendly SoA pose blending,
//! batched track sampling, and flat parent-index forward kinematics.
//!
//! All floating-point operations strictly avoid fused multiply-add (`.mul_add()`)
//! and platform-dependent transcendentals, using only IEEE-754 `+`, `-`, `*`, `/`,
//! and `.sqrt()` in fixed lane order so `1T == NT == Wasm` outputs match bit-for-bit.
use crate::SoaTrack;
use engine_core::Transform;
use glam::{Mat4, Quat, Vec3};

/// 4-wide FMA-free IEEE-754 exact-endpoint linear interpolation matching `glam::Vec3::lerp`:
/// `a * (1.0 - t) + b * t`.
#[inline(always)]
fn lerp4_affine(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let inv_t = 1.0 - t;
    [
        a[0] * inv_t + b[0] * t,
        a[1] * inv_t + b[1] * t,
        a[2] * inv_t + b[2] * t,
        a[3] * inv_t + b[3] * t,
    ]
}

/// 4-wide FMA-free IEEE-754 linear interpolation with per-lane factors `t[0..4]`:
/// `a + (b - a) * t` (matching `SoaTrack` keyframe interpolation and quaternion nlerp bit-for-bit).
#[inline(always)]
fn lerp4_varying(a: [f32; 4], b: [f32; 4], t: [f32; 4]) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t[0],
        a[1] + (b[1] - a[1]) * t[1],
        a[2] + (b[2] - a[2]) * t[2],
        a[3] + (b[3] - a[3]) * t[3],
    ]
}

/// 4-wide FMA-free IEEE-754 `Vec3` lerp across 4 joints simultaneously, bit-identical to `Vec3::lerp`.
#[inline]
pub fn lerp_vec3_4wide(a: [Vec3; 4], b: [Vec3; 4], t: f32) -> [Vec3; 4] {
    let rx = lerp4_affine(
        [a[0].x, a[1].x, a[2].x, a[3].x],
        [b[0].x, b[1].x, b[2].x, b[3].x],
        t,
    );
    let ry = lerp4_affine(
        [a[0].y, a[1].y, a[2].y, a[3].y],
        [b[0].y, b[1].y, b[2].y, b[3].y],
        t,
    );
    let rz = lerp4_affine(
        [a[0].z, a[1].z, a[2].z, a[3].z],
        [b[0].z, b[1].z, b[2].z, b[3].z],
        t,
    );
    [
        Vec3::new(rx[0], ry[0], rz[0]),
        Vec3::new(rx[1], ry[1], rz[1]),
        Vec3::new(rx[2], ry[2], rz[2]),
        Vec3::new(rx[3], ry[3], rz[3]),
    ]
}

/// 4-wide FMA-free IEEE-754 shortest-arc normalized quaternion lerp (nlerp) across 4 joints.
///
/// Bit-identical to scalar `(a + ((if a.dot(b) < 0 { -b } else { b }) - a) * t).normalize()`.
#[inline]
pub fn nlerp_quat_4wide(a: [Quat; 4], b: [Quat; 4], t: f32) -> [Quat; 4] {
    nlerp_quat_4wide_varying(a, b, [t, t, t, t])
}

/// 4-wide FMA-free IEEE-754 shortest-arc nlerp with independent per-lane factors `t[0..4]`.
#[inline]
pub fn nlerp_quat_4wide_varying(a: [Quat; 4], b: [Quat; 4], t: [f32; 4]) -> [Quat; 4] {
    let ax = [a[0].x, a[1].x, a[2].x, a[3].x];
    let ay = [a[0].y, a[1].y, a[2].y, a[3].y];
    let az = [a[0].z, a[1].z, a[2].z, a[3].z];
    let aw = [a[0].w, a[1].w, a[2].w, a[3].w];

    let mut bx = [b[0].x, b[1].x, b[2].x, b[3].x];
    let mut by = [b[0].y, b[1].y, b[2].y, b[3].y];
    let mut bz = [b[0].z, b[1].z, b[2].z, b[3].z];
    let mut bw = [b[0].w, b[1].w, b[2].w, b[3].w];

    // Left-to-right IEEE-754 dot product matching glam::Quat::dot exactly.
    let dot = [
        ax[0] * bx[0] + ay[0] * by[0] + az[0] * bz[0] + aw[0] * bw[0],
        ax[1] * bx[1] + ay[1] * by[1] + az[1] * bz[1] + aw[1] * bw[1],
        ax[2] * bx[2] + ay[2] * by[2] + az[2] * bz[2] + aw[2] * bw[2],
        ax[3] * bx[3] + ay[3] * by[3] + az[3] * bz[3] + aw[3] * bw[3],
    ];

    for lane in 0..4 {
        if dot[lane] < 0.0 {
            bx[lane] = -bx[lane];
            by[lane] = -by[lane];
            bz[lane] = -bz[lane];
            bw[lane] = -bw[lane];
        }
    }

    let rx = lerp4_varying(ax, bx, t);
    let ry = lerp4_varying(ay, by, t);
    let rz = lerp4_varying(az, bz, t);
    let rw = lerp4_varying(aw, bw, t);

    let len_sq = [
        rx[0] * rx[0] + ry[0] * ry[0] + rz[0] * rz[0] + rw[0] * rw[0],
        rx[1] * rx[1] + ry[1] * ry[1] + rz[1] * rz[1] + rw[1] * rw[1],
        rx[2] * rx[2] + ry[2] * ry[2] + rz[2] * rz[2] + rw[2] * rw[2],
        rx[3] * rx[3] + ry[3] * ry[3] + rz[3] * rz[3] + rw[3] * rw[3],
    ];
    let inv_len = [
        len_sq[0].sqrt().recip(),
        len_sq[1].sqrt().recip(),
        len_sq[2].sqrt().recip(),
        len_sq[3].sqrt().recip(),
    ];

    [
        Quat::from_xyzw(
            rx[0] * inv_len[0],
            ry[0] * inv_len[0],
            rz[0] * inv_len[0],
            rw[0] * inv_len[0],
        ),
        Quat::from_xyzw(
            rx[1] * inv_len[1],
            ry[1] * inv_len[1],
            rz[1] * inv_len[1],
            rw[1] * inv_len[1],
        ),
        Quat::from_xyzw(
            rx[2] * inv_len[2],
            ry[2] * inv_len[2],
            rz[2] * inv_len[2],
            rw[2] * inv_len[2],
        ),
        Quat::from_xyzw(
            rx[3] * inv_len[3],
            ry[3] * inv_len[3],
            rz[3] * inv_len[3],
            rw[3] * inv_len[3],
        ),
    ]
}

/// Scalar FMA-free shortest-arc nlerp for tail lanes (`len % 4`), bit-identical to `nlerp_quat_4wide`.
#[inline(always)]
fn nlerp_quat_scalar(a: Quat, b: Quat, t: f32) -> Quat {
    let mut b = b;
    let dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    if dot < 0.0 {
        b = -b;
    }
    let rx = a.x + (b.x - a.x) * t;
    let ry = a.y + (b.y - a.y) * t;
    let rz = a.z + (b.z - a.z) * t;
    let rw = a.w + (b.w - a.w) * t;
    let inv_len = (rx * rx + ry * ry + rz * rz + rw * rw).sqrt().recip();
    Quat::from_xyzw(rx * inv_len, ry * inv_len, rz * inv_len, rw * inv_len)
}

/// Blend `a` and `b` into `dst` 4 joints at a time using FMA-free IEEE-754 lerp.
#[inline]
pub fn lerp_vec3_slice_4wide(dst: &mut [Vec3], a: &[Vec3], b: &[Vec3], amount: f32) {
    debug_assert_eq!(dst.len(), a.len());
    debug_assert_eq!(dst.len(), b.len());
    if amount == 0.0 {
        dst.copy_from_slice(a);
        return;
    }
    if amount == 1.0 {
        dst.copy_from_slice(b);
        return;
    }
    let chunks = dst.len() / 4;
    let mut i = 0usize;
    for _ in 0..chunks {
        let out = lerp_vec3_4wide(
            [a[i], a[i + 1], a[i + 2], a[i + 3]],
            [b[i], b[i + 1], b[i + 2], b[i + 3]],
            amount,
        );
        dst[i] = out[0];
        dst[i + 1] = out[1];
        dst[i + 2] = out[2];
        dst[i + 3] = out[3];
        i += 4;
    }
    let inv_amount = 1.0 - amount;
    while i < dst.len() {
        dst[i] = Vec3::new(
            a[i].x * inv_amount + b[i].x * amount,
            a[i].y * inv_amount + b[i].y * amount,
            a[i].z * inv_amount + b[i].z * amount,
        );
        i += 1;
    }
}

/// Blend `other` into `acc` in place (`acc = lerp(acc, other, amount)`) 4 joints at a time.
#[inline]
pub fn lerp_vec3_slice_in_place_4wide(acc: &mut [Vec3], other: &[Vec3], amount: f32) {
    debug_assert_eq!(acc.len(), other.len());
    if amount == 0.0 {
        return;
    }
    if amount == 1.0 {
        acc.copy_from_slice(other);
        return;
    }
    let chunks = acc.len() / 4;
    let mut i = 0usize;
    for _ in 0..chunks {
        let out = lerp_vec3_4wide(
            [acc[i], acc[i + 1], acc[i + 2], acc[i + 3]],
            [other[i], other[i + 1], other[i + 2], other[i + 3]],
            amount,
        );
        acc[i] = out[0];
        acc[i + 1] = out[1];
        acc[i + 2] = out[2];
        acc[i + 3] = out[3];
        i += 4;
    }
    let inv_amount = 1.0 - amount;
    while i < acc.len() {
        acc[i] = Vec3::new(
            acc[i].x * inv_amount + other[i].x * amount,
            acc[i].y * inv_amount + other[i].y * amount,
            acc[i].z * inv_amount + other[i].z * amount,
        );
        i += 1;
    }
}

/// Blend `from` into `dst` in place (`dst = lerp(from, dst, amount)`) 4 joints at a time.
#[inline]
pub fn lerp_vec3_slice_from_4wide(dst: &mut [Vec3], from: &[Vec3], amount: f32) {
    debug_assert_eq!(dst.len(), from.len());
    if amount == 0.0 {
        dst.copy_from_slice(from);
        return;
    }
    if amount == 1.0 {
        return;
    }
    let chunks = dst.len() / 4;
    let mut i = 0usize;
    for _ in 0..chunks {
        let out = lerp_vec3_4wide(
            [from[i], from[i + 1], from[i + 2], from[i + 3]],
            [dst[i], dst[i + 1], dst[i + 2], dst[i + 3]],
            amount,
        );
        dst[i] = out[0];
        dst[i + 1] = out[1];
        dst[i + 2] = out[2];
        dst[i + 3] = out[3];
        i += 4;
    }
    let inv_amount = 1.0 - amount;
    while i < dst.len() {
        dst[i] = Vec3::new(
            from[i].x * inv_amount + dst[i].x * amount,
            from[i].y * inv_amount + dst[i].y * amount,
            from[i].z * inv_amount + dst[i].z * amount,
        );
        i += 1;
    }
}

/// Blend `a` and `b` quaternions into `dst` 4 joints at a time using FMA-free shortest-arc nlerp.
#[inline]
pub fn nlerp_quat_slice_4wide(dst: &mut [Quat], a: &[Quat], b: &[Quat], amount: f32) {
    debug_assert_eq!(dst.len(), a.len());
    debug_assert_eq!(dst.len(), b.len());
    if amount == 0.0 {
        dst.copy_from_slice(a);
        return;
    }
    if amount == 1.0 {
        dst.copy_from_slice(b);
        return;
    }
    let chunks = dst.len() / 4;
    let mut i = 0usize;
    for _ in 0..chunks {
        let out = nlerp_quat_4wide(
            [a[i], a[i + 1], a[i + 2], a[i + 3]],
            [b[i], b[i + 1], b[i + 2], b[i + 3]],
            amount,
        );
        dst[i] = out[0];
        dst[i + 1] = out[1];
        dst[i + 2] = out[2];
        dst[i + 3] = out[3];
        i += 4;
    }
    while i < dst.len() {
        dst[i] = nlerp_quat_scalar(a[i], b[i], amount);
        i += 1;
    }
}

/// Blend `other` into `acc` in place (`acc = nlerp(acc, other, amount)`) 4 joints at a time.
#[inline]
pub fn nlerp_quat_slice_in_place_4wide(acc: &mut [Quat], other: &[Quat], amount: f32) {
    debug_assert_eq!(acc.len(), other.len());
    if amount == 0.0 {
        return;
    }
    if amount == 1.0 {
        acc.copy_from_slice(other);
        return;
    }
    let chunks = acc.len() / 4;
    let mut i = 0usize;
    for _ in 0..chunks {
        let out = nlerp_quat_4wide(
            [acc[i], acc[i + 1], acc[i + 2], acc[i + 3]],
            [other[i], other[i + 1], other[i + 2], other[i + 3]],
            amount,
        );
        acc[i] = out[0];
        acc[i + 1] = out[1];
        acc[i + 2] = out[2];
        acc[i + 3] = out[3];
        i += 4;
    }
    while i < acc.len() {
        acc[i] = nlerp_quat_scalar(acc[i], other[i], amount);
        i += 1;
    }
}

/// Blend `from` into `dst` in place (`dst = nlerp(from, dst, amount)`) 4 joints at a time.
#[inline]
pub fn nlerp_quat_slice_from_4wide(dst: &mut [Quat], from: &[Quat], amount: f32) {
    debug_assert_eq!(dst.len(), from.len());
    if amount == 0.0 {
        dst.copy_from_slice(from);
        return;
    }
    if amount == 1.0 {
        return;
    }
    let chunks = dst.len() / 4;
    let mut i = 0usize;
    for _ in 0..chunks {
        let out = nlerp_quat_4wide(
            [from[i], from[i + 1], from[i + 2], from[i + 3]],
            [dst[i], dst[i + 1], dst[i + 2], dst[i + 3]],
            amount,
        );
        dst[i] = out[0];
        dst[i + 1] = out[1];
        dst[i + 2] = out[2];
        dst[i + 3] = out[3];
        i += 4;
    }
    while i < dst.len() {
        dst[i] = nlerp_quat_scalar(from[i], dst[i], amount);
        i += 1;
    }
}

/// Blend two complete SoA poses (`a` -> `b` by `amount`) into `dst` 4 joints at a time.
#[allow(clippy::too_many_arguments)]
#[inline]
pub fn blend_soa_4wide(
    dst_t: &mut [Vec3],
    dst_r: &mut [Quat],
    dst_s: &mut [Vec3],
    a_t: &[Vec3],
    a_r: &[Quat],
    a_s: &[Vec3],
    b_t: &[Vec3],
    b_r: &[Quat],
    b_s: &[Vec3],
    amount: f32,
) {
    lerp_vec3_slice_4wide(dst_t, a_t, b_t, amount);
    nlerp_quat_slice_4wide(dst_r, a_r, b_r, amount);
    lerp_vec3_slice_4wide(dst_s, a_s, b_s, amount);
}

/// Blend `other` into `acc` in place (`acc = blend(acc, other, amount)`) 4 joints at a time.
#[inline]
pub fn blend_soa_in_place_4wide(
    acc_t: &mut [Vec3],
    acc_r: &mut [Quat],
    acc_s: &mut [Vec3],
    other_t: &[Vec3],
    other_r: &[Quat],
    other_s: &[Vec3],
    amount: f32,
) {
    lerp_vec3_slice_in_place_4wide(acc_t, other_t, amount);
    nlerp_quat_slice_in_place_4wide(acc_r, other_r, amount);
    lerp_vec3_slice_in_place_4wide(acc_s, other_s, amount);
}

/// Blend `from` into `dst` in place (`dst = blend(from, dst, amount)`) 4 joints at a time.
#[inline]
pub fn blend_soa_from_4wide(
    dst_t: &mut [Vec3],
    dst_r: &mut [Quat],
    dst_s: &mut [Vec3],
    from_t: &[Vec3],
    from_r: &[Quat],
    from_s: &[Vec3],
    amount: f32,
) {
    lerp_vec3_slice_from_4wide(dst_t, from_t, amount);
    nlerp_quat_slice_from_4wide(dst_r, from_r, amount);
    lerp_vec3_slice_from_4wide(dst_s, from_s, amount);
}

/// Direct 4-wide FMA-free blend over raw `SkeletonPose` array slices
/// (`dst = blend(from, dst, amount)`).
#[inline]
pub fn blend_packed_arrays_4wide(
    dst_pos: &mut [[f32; 3]],
    dst_rot: &mut [[f32; 4]],
    dst_scale: &mut [[f32; 3]],
    from_pos: &[[f32; 3]],
    from_rot: &[[f32; 4]],
    from_scale: &[[f32; 3]],
    amount: f32,
) {
    debug_assert_eq!(dst_pos.len(), from_pos.len());
    debug_assert_eq!(dst_rot.len(), from_rot.len());
    debug_assert_eq!(dst_scale.len(), from_scale.len());
    if amount == 0.0 {
        dst_pos.copy_from_slice(from_pos);
        dst_rot.copy_from_slice(from_rot);
        dst_scale.copy_from_slice(from_scale);
        return;
    }
    if amount == 1.0 {
        return;
    }
    let chunks = dst_pos.len() / 4;
    let mut i = 0usize;
    for _ in 0..chunks {
        let p = lerp_vec3_4wide(
            [
                Vec3::from_array(from_pos[i]),
                Vec3::from_array(from_pos[i + 1]),
                Vec3::from_array(from_pos[i + 2]),
                Vec3::from_array(from_pos[i + 3]),
            ],
            [
                Vec3::from_array(dst_pos[i]),
                Vec3::from_array(dst_pos[i + 1]),
                Vec3::from_array(dst_pos[i + 2]),
                Vec3::from_array(dst_pos[i + 3]),
            ],
            amount,
        );
        let r = nlerp_quat_4wide(
            [
                Quat::from_array(from_rot[i]),
                Quat::from_array(from_rot[i + 1]),
                Quat::from_array(from_rot[i + 2]),
                Quat::from_array(from_rot[i + 3]),
            ],
            [
                Quat::from_array(dst_rot[i]),
                Quat::from_array(dst_rot[i + 1]),
                Quat::from_array(dst_rot[i + 2]),
                Quat::from_array(dst_rot[i + 3]),
            ],
            amount,
        );
        let s = lerp_vec3_4wide(
            [
                Vec3::from_array(from_scale[i]),
                Vec3::from_array(from_scale[i + 1]),
                Vec3::from_array(from_scale[i + 2]),
                Vec3::from_array(from_scale[i + 3]),
            ],
            [
                Vec3::from_array(dst_scale[i]),
                Vec3::from_array(dst_scale[i + 1]),
                Vec3::from_array(dst_scale[i + 2]),
                Vec3::from_array(dst_scale[i + 3]),
            ],
            amount,
        );
        for lane in 0..4 {
            dst_pos[i + lane] = p[lane].to_array();
            dst_rot[i + lane] = r[lane].to_array();
            dst_scale[i + lane] = s[lane].to_array();
        }
        i += 4;
    }
    let inv_amount = 1.0 - amount;
    while i < dst_pos.len() {
        dst_pos[i] = [
            from_pos[i][0] * inv_amount + dst_pos[i][0] * amount,
            from_pos[i][1] * inv_amount + dst_pos[i][1] * amount,
            from_pos[i][2] * inv_amount + dst_pos[i][2] * amount,
        ];
        dst_rot[i] = nlerp_quat_scalar(
            Quat::from_array(from_rot[i]),
            Quat::from_array(dst_rot[i]),
            amount,
        )
        .to_array();
        dst_scale[i] = [
            from_scale[i][0] * inv_amount + dst_scale[i][0] * amount,
            from_scale[i][1] * inv_amount + dst_scale[i][1] * amount,
            from_scale[i][2] * inv_amount + dst_scale[i][2] * amount,
        ];
        i += 1;
    }
}

/// Sample 4 bound [`SoaTrack`]s of the same property type in a single 4-wide FMA-free pass,
/// returning bit-identical outputs to calling [`SoaTrack::sample_into_soa`] sequentially.
#[inline]
pub(crate) fn sample_4_tracks_same_property(
    tracks: [&SoaTrack; 4],
    joint_indices: [usize; 4],
    tick: u32,
    translations: &mut [Vec3],
    rotations: &mut [Quat],
    scales: &mut [Vec3],
) -> Result<(), String> {
    let prop = tracks[0].property;
    let mut a_vals = [[0.0f32; 4]; 4];
    let mut b_vals = [[0.0f32; 4]; 4];
    let mut factors = [0.0f32; 4];
    // Before the first key and from the last one on, the stored bits are used as they are. A tick
    // on any other key still interpolates, which normalizes a rotation.
    let mut clamped = [false; 4];

    for lane in 0..4 {
        let track = tracks[lane];
        let len = track.ticks.len();
        if len == 0 {
            return Err("Animation track has no keyframes".into());
        }
        let end = track.ticks.partition_point(|&t| t <= tick);
        if end == len {
            let v = track.values[len - 1];
            a_vals[lane] = v;
            b_vals[lane] = v;
            clamped[lane] = true;
        } else if end == 0 {
            let v = track.values[0];
            a_vals[lane] = v;
            b_vals[lane] = v;
            clamped[lane] = true;
        } else {
            let t0 = track.ticks[end - 1];
            let t1 = track.ticks[end];
            a_vals[lane] = track.values[end - 1];
            b_vals[lane] = track.values[end];
            factors[lane] = (tick - t0) as f32 / (t1 - t0) as f32;
        }
    }

    match prop {
        crate::AnimationProperty::Translation => {
            let rx = lerp4_varying(
                [a_vals[0][0], a_vals[1][0], a_vals[2][0], a_vals[3][0]],
                [b_vals[0][0], b_vals[1][0], b_vals[2][0], b_vals[3][0]],
                factors,
            );
            let ry = lerp4_varying(
                [a_vals[0][1], a_vals[1][1], a_vals[2][1], a_vals[3][1]],
                [b_vals[0][1], b_vals[1][1], b_vals[2][1], b_vals[3][1]],
                factors,
            );
            let rz = lerp4_varying(
                [a_vals[0][2], a_vals[1][2], a_vals[2][2], a_vals[3][2]],
                [b_vals[0][2], b_vals[1][2], b_vals[2][2], b_vals[3][2]],
                factors,
            );
            for lane in 0..4 {
                translations[joint_indices[lane]] = if clamped[lane] {
                    Vec3::new(a_vals[lane][0], a_vals[lane][1], a_vals[lane][2])
                } else {
                    Vec3::new(rx[lane], ry[lane], rz[lane])
                };
            }
            Ok(())
        }
        crate::AnimationProperty::Scale => {
            let rx = lerp4_varying(
                [a_vals[0][0], a_vals[1][0], a_vals[2][0], a_vals[3][0]],
                [b_vals[0][0], b_vals[1][0], b_vals[2][0], b_vals[3][0]],
                factors,
            );
            let ry = lerp4_varying(
                [a_vals[0][1], a_vals[1][1], a_vals[2][1], a_vals[3][1]],
                [b_vals[0][1], b_vals[1][1], b_vals[2][1], b_vals[3][1]],
                factors,
            );
            let rz = lerp4_varying(
                [a_vals[0][2], a_vals[1][2], a_vals[2][2], a_vals[3][2]],
                [b_vals[0][2], b_vals[1][2], b_vals[2][2], b_vals[3][2]],
                factors,
            );
            for lane in 0..4 {
                scales[joint_indices[lane]] = if clamped[lane] {
                    Vec3::new(a_vals[lane][0], a_vals[lane][1], a_vals[lane][2])
                } else {
                    Vec3::new(rx[lane], ry[lane], rz[lane])
                };
            }
            Ok(())
        }
        crate::AnimationProperty::Rotation => {
            let qa = [
                Quat::from_array(a_vals[0]),
                Quat::from_array(a_vals[1]),
                Quat::from_array(a_vals[2]),
                Quat::from_array(a_vals[3]),
            ];
            let qb = [
                Quat::from_array(b_vals[0]),
                Quat::from_array(b_vals[1]),
                Quat::from_array(b_vals[2]),
                Quat::from_array(b_vals[3]),
            ];
            let res = nlerp_quat_4wide_varying(qa, qb, factors);
            for lane in 0..4 {
                rotations[joint_indices[lane]] = if clamped[lane] { qa[lane] } else { res[lane] };
            }
            Ok(())
        }
        _ => Err("Rig clips only animate transforms".into()),
    }
}

/// Convert local TRS into a column-major `Mat4` using FMA-free IEEE-754 arithmetic.
#[inline]
pub fn trs_to_mat4(pos: [f32; 3], rot: [f32; 4], scale: [f32; 3]) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        Vec3::from_array(scale),
        Quat::from_array(rot),
        Vec3::from_array(pos),
    )
}

/// Compute flat parent-index forward kinematics directly into `world_matrices` and (when
/// `inverse_bind_matrices` has length `positions.len()`) `skin_matrices`, bypassing all
/// per-joint ECS UUID lookups, `Mutex<Hierarchy>` gathers, and polar matrix decompositions.
///
/// - Fast path: when `parent_indices` is topologically ordered (`parent < i` for all `i`),
///   evaluates in a single linear cache-friendly pass with zero extra allocations beyond
///   scratch reuse.
/// - Fallback: handles arbitrary valid acyclic parent index orders via deterministic
///   topological ordering.
/// - `world_matrices[i] = rig_world * rig_local[i]`
/// - `skin_matrices[i] = rig_local[i] * inverse_bind_matrices[i]`
///   (algebraically identical to `rig_world.inverse() * world_matrices[i] * inv_bind[i]`,
///   avoiding matrix inversion and world-coordinate precision loss).
#[allow(clippy::too_many_arguments)]
pub fn compute_flat_fk(
    rig_world: Mat4,
    parent_indices: &[i16],
    positions: &[[f32; 3]],
    rotations: &[[f32; 4]],
    scales: &[[f32; 3]],
    inverse_bind_matrices: &[[[f32; 4]; 4]],
    world_matrices: &mut Vec<[[f32; 4]; 4]>,
    skin_matrices: &mut Vec<[[f32; 4]; 4]>,
) -> Result<(), String> {
    let n = positions.len();
    if parent_indices.len() != n || rotations.len() != n || scales.len() != n {
        return Err("SkeletonPose arrays must have matching joint counts".into());
    }
    if n > crate::MAX_JOINTS {
        return Err(format!("SkeletonPose exceeds {} joints", crate::MAX_JOINTS));
    }

    let mut local_mats = [Mat4::IDENTITY; crate::MAX_JOINTS];
    let mut rig_local_mats = [Mat4::IDENTITY; crate::MAX_JOINTS];
    let mut is_topological = true;

    for i in 0..n {
        let p = parent_indices[i];
        if p >= 0 {
            let pu = p as usize;
            if pu >= n || pu == i {
                return Err(format!("Invalid skeleton parent index {p} for joint {i}"));
            }
            if pu > i {
                is_topological = false;
            }
        } else if p != -1 {
            return Err(format!("Invalid skeleton parent index {p} for joint {i}"));
        }
        local_mats[i] = trs_to_mat4(positions[i], rotations[i], scales[i]);
    }

    if is_topological {
        for i in 0..n {
            let p = parent_indices[i];
            rig_local_mats[i] = if p < 0 {
                local_mats[i]
            } else {
                rig_local_mats[p as usize] * local_mats[i]
            };
        }
    } else {
        // Deterministic Kahn-style topological order without heap allocations.
        let mut order = [0u16; crate::MAX_JOINTS];
        let mut resolved = [false; crate::MAX_JOINTS];
        let mut count = 0usize;
        for _ in 0..n {
            let prev = count;
            for i in 0..n {
                if resolved[i] {
                    continue;
                }
                let p = parent_indices[i];
                if p < 0 || resolved[p as usize] {
                    order[count] = i as u16;
                    resolved[i] = true;
                    count += 1;
                }
            }
            if count == n {
                break;
            }
            if count == prev {
                return Err("SkeletonPose parent_indices contains a cycle".into());
            }
        }
        for &idx_u16 in &order[..n] {
            let i = usize::from(idx_u16);
            let p = parent_indices[i];
            rig_local_mats[i] = if p < 0 {
                local_mats[i]
            } else {
                rig_local_mats[p as usize] * local_mats[i]
            };
        }
    }

    world_matrices.clear();
    world_matrices.reserve(n);
    for m in &rig_local_mats[..n] {
        world_matrices.push((rig_world * *m).to_cols_array_2d());
    }

    skin_matrices.clear();
    if inverse_bind_matrices.len() == n {
        skin_matrices.reserve(n);
        for i in 0..n {
            let skin_mat = rig_local_mats[i] * Mat4::from_cols_array_2d(&inverse_bind_matrices[i]);
            skin_matrices.push(skin_mat.to_cols_array_2d());
        }
    }
    Ok(())
}

/// Compose the exact rig-local [`Transform`] of `joint_idx` along its flat `parent_indices`
/// chain without polar matrix decomposition (used when writing back a materialized socket
/// `Joint` entity that is parented directly to the rig entity, skipping intermediate bones).
pub fn compose_rig_local_trs(
    joint_idx: usize,
    parent_indices: &[i16],
    positions: &[[f32; 3]],
    rotations: &[[f32; 4]],
    scales: &[[f32; 3]],
) -> Transform {
    let mut chain = [0usize; crate::MAX_JOINTS];
    let mut depth = 0usize;
    let mut cursor = joint_idx;
    while depth < crate::MAX_JOINTS {
        chain[depth] = cursor;
        depth += 1;
        let p = parent_indices[cursor];
        if p < 0 {
            break;
        }
        cursor = p as usize;
    }

    let root = chain[depth - 1];
    let mut t = Vec3::from_array(positions[root]);
    let mut r = Quat::from_array(rotations[root]);
    let mut s = Vec3::from_array(scales[root]);

    for step in (0..depth - 1).rev() {
        let idx = chain[step];
        let ct = Vec3::from_array(positions[idx]);
        let cr = Quat::from_array(rotations[idx]);
        let cs = Vec3::from_array(scales[idx]);
        t += r * (s * ct);
        r = (r * cr).normalize();
        s *= cs;
    }

    Transform {
        translation: t.to_array(),
        rotation: r.to_array(),
        scale: s.to_array(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::blend_pose;

    fn deterministic_quat(seed: u32) -> Quat {
        // Simple deterministic LCG -> normalized quat without transcendentals.
        let mut x = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mut next = || {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((x >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
        };
        let q = Quat::from_xyzw(next(), next(), next(), next());
        if q.length_squared() < 1e-6 {
            Quat::IDENTITY
        } else {
            q.normalize()
        }
    }

    #[test]
    fn four_wide_blend_matches_scalar_blend_pose_bit_for_bit() {
        for len in [0usize, 1, 2, 3, 4, 5, 7, 16, 60, 64, 127] {
            let mut a_t = Vec::with_capacity(len);
            let mut a_r = Vec::with_capacity(len);
            let mut a_s = Vec::with_capacity(len);
            let mut b_t = Vec::with_capacity(len);
            let mut b_r = Vec::with_capacity(len);
            let mut b_s = Vec::with_capacity(len);
            for i in 0..len {
                let f = i as f32;
                a_t.push(Vec3::new(f * 0.13 - 2.0, f * -0.07 + 1.5, f * 0.03));
                b_t.push(Vec3::new(f * -0.11 + 3.0, f * 0.09 - 0.5, f * -0.05 + 1.0));
                let qa = deterministic_quat(i as u32 * 2 + 1);
                let mut qb = deterministic_quat(i as u32 * 2 + 2);
                if i % 3 == 0 {
                    // Force shortest-arc negative-dot hemisphere flip.
                    if qa.dot(qb) >= 0.0 {
                        qb = -qb;
                    }
                }
                a_r.push(qa);
                b_r.push(qb);
                a_s.push(Vec3::new(1.0 + f * 0.01, 0.9, 1.1));
                b_s.push(Vec3::new(0.8, 1.2 + f * 0.005, 0.95));
            }

            for amount in [0.0f32, 0.25, 0.5, 0.73, 1.0] {
                let mut dst_t = vec![Vec3::ZERO; len];
                let mut dst_r = vec![Quat::IDENTITY; len];
                let mut dst_s = vec![Vec3::ONE; len];
                blend_soa_4wide(
                    &mut dst_t, &mut dst_r, &mut dst_s, &a_t, &a_r, &a_s, &b_t, &b_r, &b_s, amount,
                );

                let mut ip_t = a_t.clone();
                let mut ip_r = a_r.clone();
                let mut ip_s = a_s.clone();
                blend_soa_in_place_4wide(&mut ip_t, &mut ip_r, &mut ip_s, &b_t, &b_r, &b_s, amount);

                let mut from_t = b_t.clone();
                let mut from_r = b_r.clone();
                let mut from_s = b_s.clone();
                blend_soa_from_4wide(
                    &mut from_t,
                    &mut from_r,
                    &mut from_s,
                    &a_t,
                    &a_r,
                    &a_s,
                    amount,
                );

                for i in 0..len {
                    let expected = blend_pose(
                        &Transform {
                            translation: a_t[i].to_array(),
                            rotation: a_r[i].to_array(),
                            scale: a_s[i].to_array(),
                        },
                        &Transform {
                            translation: b_t[i].to_array(),
                            rotation: b_r[i].to_array(),
                            scale: b_s[i].to_array(),
                        },
                        amount,
                    );
                    assert_eq!(
                        dst_t[i].to_array().map(f32::to_bits),
                        expected.translation.map(f32::to_bits),
                        "len={len} i={i} amount={amount} translation mismatch"
                    );
                    assert_eq!(
                        dst_r[i].to_array().map(f32::to_bits),
                        expected.rotation.map(f32::to_bits),
                        "len={len} i={i} amount={amount} rotation mismatch"
                    );
                    assert_eq!(
                        dst_s[i].to_array().map(f32::to_bits),
                        expected.scale.map(f32::to_bits),
                        "len={len} i={i} amount={amount} scale mismatch"
                    );
                    assert_eq!(
                        ip_t[i].to_array().map(f32::to_bits),
                        expected.translation.map(f32::to_bits)
                    );
                    assert_eq!(
                        ip_r[i].to_array().map(f32::to_bits),
                        expected.rotation.map(f32::to_bits)
                    );
                    assert_eq!(
                        from_r[i].to_array().map(f32::to_bits),
                        expected.rotation.map(f32::to_bits)
                    );
                }
            }
        }
    }

    #[test]
    fn four_track_sampling_matches_single_tracks_bit_for_bit_on_and_between_keys() {
        use crate::AnimationProperty::{Rotation, Scale, Translation};
        let mut normalization_changes_a_key = false;
        for property in [Translation, Rotation, Scale] {
            for seed in 0..64u32 {
                // Lanes start and end at different ticks, so one batch mixes clamped lanes with
                // lanes on and between keys.
                let tracks: [SoaTrack; 4] = std::array::from_fn(|lane| {
                    let lane = lane as u32;
                    let ticks = (0..4).map(|key| 2 + lane + key * 3).collect();
                    let values = (0..4)
                        .map(|key| {
                            let q = deterministic_quat(seed * 16 + lane * 4 + key);
                            normalization_changes_a_key |=
                                q.normalize().to_array().map(f32::to_bits)
                                    != q.to_array().map(f32::to_bits);
                            match property {
                                Rotation => q.to_array(),
                                _ => [q.x, -0.0, q.z, 0.0],
                            }
                        })
                        .collect();
                    SoaTrack::from_raw(property, ticks, values)
                });
                for tick in 0..18 {
                    let blank = || ([Vec3::ZERO; 4], [Quat::IDENTITY; 4], [Vec3::ONE; 4]);
                    let (mut t, mut r, mut s) = blank();
                    sample_4_tracks_same_property(
                        tracks.each_ref(),
                        [2, 0, 3, 1],
                        tick,
                        &mut t,
                        &mut r,
                        &mut s,
                    )
                    .unwrap();
                    let (mut et, mut er, mut es) = blank();
                    for (track, joint) in tracks.iter().zip([2, 0, 3, 1]) {
                        track
                            .sample_into_soa(tick, joint, &mut et, &mut er, &mut es)
                            .unwrap();
                    }
                    let bits = |t: [Vec3; 4], r: [Quat; 4], s: [Vec3; 4]| {
                        (
                            t.map(|v| v.to_array().map(f32::to_bits)),
                            r.map(|v| v.to_array().map(f32::to_bits)),
                            s.map(|v| v.to_array().map(f32::to_bits)),
                        )
                    };
                    assert_eq!(
                        bits(t, r, s),
                        bits(et, er, es),
                        "{property:?} seed={seed} tick={tick}"
                    );
                }
            }
        }
        assert!(normalization_changes_a_key);
    }

    #[test]
    fn flat_parent_index_fk_matches_hierarchy_and_handles_unsorted_parents() {
        let rig_world = Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 1.0, 1.0),
            Quat::from_rotation_y(0.5),
            Vec3::new(10.0, 2.0, -4.0),
        );
        // 4-bone chain: root(0) -> spine(1) -> arm(2) -> hand(3)
        let parents = [-1i16, 0, 1, 2];
        let pos = [
            [0.0, 1.0, 0.0],
            [0.0, 0.5, 0.0],
            [0.3, 0.2, 0.0],
            [0.4, 0.0, 0.1],
        ];
        let rot = [
            Quat::IDENTITY.to_array(),
            Quat::from_rotation_z(0.25).to_array(),
            Quat::from_rotation_x(-0.4).to_array(),
            Quat::from_rotation_y(0.3).to_array(),
        ];
        let scale = [[1.0; 3]; 4];
        let inv_binds: Vec<[[f32; 4]; 4]> = (0..4)
            .map(|i| {
                Mat4::from_translation(Vec3::new(0.0, -(i as f32) * 0.5, 0.0)).to_cols_array_2d()
            })
            .collect();

        let mut world_mats = Vec::new();
        let mut skin_mats = Vec::new();
        compute_flat_fk(
            rig_world,
            &parents,
            &pos,
            &rot,
            &scale,
            &inv_binds,
            &mut world_mats,
            &mut skin_mats,
        )
        .unwrap();

        let mut expected_local = Vec::new();
        for i in 0..4 {
            let l = trs_to_mat4(pos[i], rot[i], scale[i]);
            let rl = if i == 0 { l } else { expected_local[i - 1] * l };
            expected_local.push(rl);
            let ew = rig_world * rl;
            assert_eq!(
                world_mats[i].map(|c| c.map(f32::to_bits)),
                ew.to_cols_array_2d().map(|c| c.map(f32::to_bits))
            );
            let es = rl * Mat4::from_cols_array_2d(&inv_binds[i]);
            assert_eq!(
                skin_mats[i].map(|c| c.map(f32::to_bits)),
                es.to_cols_array_2d().map(|c| c.map(f32::to_bits))
            );
        }

        // Now reverse joint order (child indices precede parent indices) -> identical world matrices!
        let rev_parents = [1i16, 2, 3, -1];
        let rev_pos = [pos[3], pos[2], pos[1], pos[0]];
        let rev_rot = [rot[3], rot[2], rot[1], rot[0]];
        let rev_scale = [scale[3], scale[2], scale[1], scale[0]];
        let rev_inv = [inv_binds[3], inv_binds[2], inv_binds[1], inv_binds[0]];
        let mut rev_world = Vec::new();
        let mut rev_skin = Vec::new();
        compute_flat_fk(
            rig_world,
            &rev_parents,
            &rev_pos,
            &rev_rot,
            &rev_scale,
            &rev_inv,
            &mut rev_world,
            &mut rev_skin,
        )
        .unwrap();
        for i in 0..4 {
            assert_eq!(
                rev_world[3 - i].map(|c| c.map(f32::to_bits)),
                world_mats[i].map(|c| c.map(f32::to_bits))
            );
            assert_eq!(
                rev_skin[3 - i].map(|c| c.map(f32::to_bits)),
                skin_mats[i].map(|c| c.map(f32::to_bits))
            );
        }

        // Cycle detection rejects invalid skeletons.
        let mut cycle_w = Vec::new();
        let mut cycle_s = Vec::new();
        assert!(
            compute_flat_fk(
                rig_world,
                &[1, 0],
                &[[0.0; 3]; 2],
                &[[0.0, 0.0, 0.0, 1.0]; 2],
                &[[1.0; 3]; 2],
                &[],
                &mut cycle_w,
                &mut cycle_s,
            )
            .is_err()
        );

        // compose_rig_local_trs matches rig_local_mats[3] translation and rotation.
        let composed = compose_rig_local_trs(3, &parents, &pos, &rot, &scale);
        let composed_mat = trs_to_mat4(composed.translation, composed.rotation, composed.scale);
        let diff = (composed_mat - expected_local[3])
            .to_cols_array()
            .into_iter()
            .map(f32::abs)
            .fold(0.0f32, f32::max);
        assert!(diff < 1e-5, "composed TRS max matrix diff {diff}");
    }
}
