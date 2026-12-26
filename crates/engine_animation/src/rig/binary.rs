//! Error-bounded keyframe pruning, constant-track collapsing, and compact binary
//! `.rig` v2 (`KRIG2`) encoding/decoding for `engine.rig@1` clip banks.
//!
//! All math routes exclusively through `libm` so compression, quantization, and
//! reconstruction are bit-deterministic across native and `wasm32` targets.

use super::validation::{valid_name, validate_rig_clips};
use super::{
    JointTrack, MAX_JOINTS, MAX_RIG_CLIPS, MAX_RIG_CLIPS_ASSET_BYTES, MAX_RIG_KEYS,
    RIG_CLIPS_FORMAT, RIG_CLIPS_VERSION, RigClip, RigClipsAsset,
};
use crate::{AnimationMarker, AnimationProperty, Keyframe, SoaTrack};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Write;

/// 5-byte magic header identifying a compact binary `.rig` v2 (`KRIG2`) clip bank.
pub const RIG_CLIPS_BINARY_MAGIC: &[u8; 5] = b"KRIG2";
/// Binary format version stored in the `KRIG2` header.
pub const RIG_CLIPS_BINARY_VERSION: u8 = 2;

const HEADER_BYTES: usize = 14;
const TRACK_FLAG_CONSTANT: u8 = 1 << 0;
const TRACK_FLAG_U32_TICKS: u8 = 1 << 1;

const PROP_TRANSLATION: u8 = 0;
const PROP_ROTATION: u8 = 1;
const PROP_SCALE: u8 = 2;

const MAX_CLIP_DURATION_TICKS: u32 = 216_000;
const MAX_TRACK_KEYS: usize = 16_384;
const MAX_CLIP_MARKERS: usize = 512;
const MAX_TRACKS_PER_CLIP: usize = MAX_JOINTS * 3;

const QUAT_QUANT_MAX: i32 = 16383;
const QUAT_QUANT_MAX_U64: u64 = 16383;
const FRAC_1_SQRT_2: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Tolerances for deterministic error-bounded keyframe pruning and constant-track collapsing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigCompressConfig {
    /// Maximum allowed Euclidean translation error in rig units (default `0.0005` = 0.5 mm).
    pub translation_tolerance: f32,
    /// Maximum allowed rotation angular error in radians (default `0.0008726646` ≈ 0.05°).
    pub rotation_tolerance_rad: f32,
    /// Maximum allowed Euclidean scale error (default `0.0005`).
    pub scale_tolerance: f32,
}

impl Default for RigCompressConfig {
    fn default() -> Self {
        Self {
            translation_tolerance: 0.0005,
            rotation_tolerance_rad: 0.0008726646,
            scale_tolerance: 0.0005,
        }
    }
}

impl RigCompressConfig {
    /// Maximum Euclidean error that 16-bit range quantization may add to any retained
    /// translation or scale key.
    ///
    /// The configured tolerance bounds *pruning*, where `0` legitimately means "drop only
    /// exactly reproducible keys"; almost no animated track quantizes with zero error, so
    /// quantization is held to the looser of the configured and the default tolerance.
    fn quantization_tolerance(&self, property: AnimationProperty) -> f32 {
        let default = Self::default();
        match property {
            AnimationProperty::Scale => self.scale_tolerance.max(default.scale_tolerance),
            _ => self
                .translation_tolerance
                .max(default.translation_tolerance),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if !self.translation_tolerance.is_finite()
            || self.translation_tolerance < 0.0
            || !self.rotation_tolerance_rad.is_finite()
            || self.rotation_tolerance_rad < 0.0
            || !self.scale_tolerance.is_finite()
            || self.scale_tolerance < 0.0
        {
            return Err("Rig compression tolerances must be finite and non-negative".into());
        }
        Ok(())
    }
}

/// Byte and keyframe reduction metrics reported by [`encode_rig_clips_v2_with_stats`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigCompressStats {
    pub raw_json_bytes: usize,
    pub binary_v2_bytes: usize,
    pub compression_ratio: f32,
    pub keys_before: usize,
    pub keys_after: usize,
    pub constant_tracks_collapsed: usize,
}

/// Why a clip bank could not be encoded as `KRIG2`.
#[derive(Clone, Debug, PartialEq)]
pub enum RigEncodeError {
    /// The bank is valid, but 16-bit range quantization would move a translation or scale key
    /// further than the allowed error. The format has no raw-float animated tracks, so callers
    /// should keep the v1 JSON asset.
    QuantizationTolerance {
        clip: String,
        joint: String,
        property: AnimationProperty,
        tick: u32,
        /// Euclidean error at `tick`, the first offending key.
        error: f32,
        tolerance: f32,
    },
    /// The bank or configuration is invalid, or exceeds a format limit.
    Invalid(String),
}

impl fmt::Display for RigEncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QuantizationTolerance {
                clip,
                joint,
                property,
                tick,
                error,
                tolerance,
            } => write!(
                f,
                "KRIG2 16-bit quantization of clip '{clip}' joint '{joint}' {property:?} track has error {error} at tick {tick}, exceeding tolerance {tolerance}"
            ),
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RigEncodeError {}

impl From<String> for RigEncodeError {
    fn from(message: String) -> Self {
        Self::Invalid(message)
    }
}

impl From<&str> for RigEncodeError {
    fn from(message: &str) -> Self {
        Self::Invalid(message.to_owned())
    }
}

#[inline]
fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !len_sq.is_finite() || len_sq <= 1e-24 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let inv = 1.0 / libm::sqrtf(len_sq);
    [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
}

#[inline]
fn quat_dot(a: [f32; 4], b: [f32; 4]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
}

/// Full 3D rotation angle in radians between two unit quaternions, invariant to
/// antipodal sign (`q == -q`). Uses `2 * atan2(||a - b||, ||a + b||)` so tiny
/// sub-millidegree differences do not suffer `acos(1.0)` cancellation in `f32`.
pub(crate) fn quat_angle_rad(a: [f32; 4], b: [f32; 4]) -> f32 {
    let na = normalize_quat(a);
    let mut nb = normalize_quat(b);
    if quat_dot(na, nb) < 0.0 {
        nb = [-nb[0], -nb[1], -nb[2], -nb[3]];
    }
    let diff_sq = (na[0] - nb[0]) * (na[0] - nb[0])
        + (na[1] - nb[1]) * (na[1] - nb[1])
        + (na[2] - nb[2]) * (na[2] - nb[2])
        + (na[3] - nb[3]) * (na[3] - nb[3]);
    let sum_sq = (na[0] + nb[0]) * (na[0] + nb[0])
        + (na[1] + nb[1]) * (na[1] + nb[1])
        + (na[2] + nb[2]) * (na[2] + nb[2])
        + (na[3] + nb[3]) * (na[3] + nb[3]);
    2.0 * libm::atan2f(libm::sqrtf(diff_sq.max(0.0)), libm::sqrtf(sum_sq.max(0.0)))
}

fn slerp_libm(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let qa = normalize_quat(a);
    let mut qb = normalize_quat(b);
    let mut dot = quat_dot(qa, qb);
    if dot < 0.0 {
        qb = [-qb[0], -qb[1], -qb[2], -qb[3]];
        dot = -dot;
    }
    if dot > 0.9995 {
        return normalize_quat([
            qa[0] + (qb[0] - qa[0]) * t,
            qa[1] + (qb[1] - qa[1]) * t,
            qa[2] + (qb[2] - qa[2]) * t,
            qa[3] + (qb[3] - qa[3]) * t,
        ]);
    }
    let theta_0 = libm::acosf(dot.clamp(-1.0, 1.0));
    let sin_theta_0 = libm::sinf(theta_0);
    if sin_theta_0 <= 1e-6 {
        return qa;
    }
    let theta = theta_0 * t;
    let s0 = libm::sinf(theta_0 - theta) / sin_theta_0;
    let s1 = libm::sinf(theta) / sin_theta_0;
    normalize_quat([
        qa[0] * s0 + qb[0] * s1,
        qa[1] * s0 + qb[1] * s1,
        qa[2] * s0 + qb[2] * s1,
        qa[3] * s0 + qb[3] * s1,
    ])
}

fn nlerp_libm(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let qa = normalize_quat(a);
    let mut qb = normalize_quat(b);
    if quat_dot(qa, qb) < 0.0 {
        qb = [-qb[0], -qb[1], -qb[2], -qb[3]];
    }
    normalize_quat([
        qa[0] + (qb[0] - qa[0]) * t,
        qa[1] + (qb[1] - qa[1]) * t,
        qa[2] + (qb[2] - qa[2]) * t,
        qa[3] + (qb[3] - qa[3]) * t,
    ])
}

#[inline]
fn vec3_dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    libm::sqrtf(dx * dx + dy * dy + dz * dz)
}

#[inline]
fn vec3_lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn canonical_key_value(property: AnimationProperty, value: &[f32]) -> Vec<f32> {
    if property == AnimationProperty::Rotation && value.len() == 4 {
        normalize_quat([value[0], value[1], value[2], value[3]]).to_vec()
    } else {
        value.to_vec()
    }
}

fn value_error(property: AnimationProperty, a: &[f32], b: &[f32]) -> f32 {
    match property {
        AnimationProperty::Translation | AnimationProperty::Scale => {
            vec3_dist([a[0], a[1], a[2]], [b[0], b[1], b[2]])
        }
        AnimationProperty::Rotation => {
            quat_angle_rad([a[0], a[1], a[2], a[3]], [b[0], b[1], b[2], b[3]])
        }
        _ => f32::INFINITY,
    }
}

fn interpolated_error(
    property: AnimationProperty,
    a: &[f32],
    b: &[f32],
    factor: f32,
    actual: &[f32],
) -> f32 {
    match property {
        AnimationProperty::Translation | AnimationProperty::Scale => {
            let pred = vec3_lerp([a[0], a[1], a[2]], [b[0], b[1], b[2]], factor);
            vec3_dist(pred, [actual[0], actual[1], actual[2]])
        }
        AnimationProperty::Rotation => {
            let qa = [a[0], a[1], a[2], a[3]];
            let qb = [b[0], b[1], b[2], b[3]];
            let target = [actual[0], actual[1], actual[2], actual[3]];
            let err_slerp = quat_angle_rad(slerp_libm(qa, qb, factor), target);
            let err_nlerp = quat_angle_rad(nlerp_libm(qa, qb, factor), target);
            err_slerp.max(err_nlerp)
        }
        _ => f32::INFINITY,
    }
}

/// Deterministic error-bounded keyframe pruning and constant-track collapsing for a
/// single transform track (`Translation`, `Rotation`, or `Scale`).
///
/// - If all keys lie within the configured tolerance of the first key, collapses the
///   track to a single key at tick `0`.
/// - Otherwise applies iterative Ramer-Douglas-Peucker midpoint splitting using exact
///   interpolation (linear for translation/scale; shortest-arc `libm` slerp and runtime
///   nlerp for rotation), preserving the first and last keyframes and guaranteeing every
///   original keyframe tick reconstructs within tolerance.
pub fn reduce_transform_track(
    property: AnimationProperty,
    keys: &[Keyframe],
    config: RigCompressConfig,
) -> Vec<Keyframe> {
    if keys.is_empty() {
        return Vec::new();
    }
    let (expected_len, raw_tol) = match property {
        AnimationProperty::Translation => (3, config.translation_tolerance),
        AnimationProperty::Rotation => (4, config.rotation_tolerance_rad),
        AnimationProperty::Scale => (3, config.scale_tolerance),
        _ => return keys.to_vec(),
    };
    let tol = if raw_tol.is_finite() && raw_tol >= 0.0 {
        raw_tol
    } else {
        0.0
    };
    if keys
        .iter()
        .any(|k| k.value.len() != expected_len || k.value.iter().any(|v| !v.is_finite()))
    {
        return keys.to_vec();
    }
    if keys.len() == 1 {
        return vec![Keyframe {
            tick: keys[0].tick,
            value: canonical_key_value(property, &keys[0].value),
        }];
    }

    // Constant-track collapsing: if every key lies within tolerance of key 0, emit a
    // single key at tick 0.
    let first = &keys[0].value;
    if keys[1..]
        .iter()
        .all(|k| value_error(property, first, &k.value) <= tol)
    {
        return vec![Keyframe {
            tick: 0,
            value: canonical_key_value(property, first),
        }];
    }

    // Iterative Ramer-Douglas-Peucker split preserving first & last keys.
    let n = keys.len();
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;

    let mut stack = Vec::with_capacity(64);
    stack.push((0usize, n - 1));
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let t_start = keys[start].tick;
        let t_end = keys[end].tick;
        let span = t_end.saturating_sub(t_start);
        if span == 0 {
            for slot in &mut keep[(start + 1)..end] {
                *slot = true;
            }
            continue;
        }
        let inv_span = 1.0 / (span as f32);
        let mut worst_idx = start;
        let mut worst_err = -1.0f32;
        for (offset, key) in keys[(start + 1)..end].iter().enumerate() {
            let idx = start + 1 + offset;
            let factor = (key.tick.saturating_sub(t_start) as f32) * inv_span;
            let err = interpolated_error(
                property,
                &keys[start].value,
                &keys[end].value,
                factor,
                &key.value,
            );
            if err > worst_err {
                worst_err = err;
                worst_idx = idx;
            }
        }
        if worst_err > tol && worst_idx > start && worst_idx < end {
            keep[worst_idx] = true;
            stack.push((worst_idx, end));
            stack.push((start, worst_idx));
        }
    }

    let mut reduced = Vec::new();
    for (idx, key) in keys.iter().enumerate() {
        if keep[idx] {
            reduced.push(Keyframe {
                tick: key.tick,
                value: canonical_key_value(property, &key.value),
            });
        }
    }
    reduced
}

fn compress_rig_clips_internal(
    asset: &RigClipsAsset,
    config: RigCompressConfig,
) -> Result<(RigClipsAsset, usize, usize, usize), String> {
    config.validate()?;
    if asset.format != RIG_CLIPS_FORMAT
        || (asset.version != RIG_CLIPS_VERSION
            && asset.version != u32::from(RIG_CLIPS_BINARY_VERSION))
    {
        return Err("Rig clips asset requires format engine-rig-clips v1 or v2".into());
    }
    validate_rig_clips(&asset.clips)?;

    let mut keys_before = 0usize;
    let mut keys_after = 0usize;
    let mut constant_tracks_collapsed = 0usize;
    let mut clips = BTreeMap::new();

    for (name, clip) in &asset.clips {
        let mut tracks = Vec::with_capacity(clip.tracks.len());
        for track in &clip.tracks {
            keys_before += track.keys.len();
            let reduced = reduce_transform_track(track.property, &track.keys, config);
            if track.keys.len() > 1 && reduced.len() == 1 {
                constant_tracks_collapsed += 1;
            }
            keys_after += reduced.len();
            tracks.push(JointTrack {
                joint: track.joint.clone(),
                property: track.property,
                keys: reduced,
            });
        }
        clips.insert(
            name.clone(),
            RigClip {
                duration_ticks: clip.duration_ticks,
                looped: clip.looped,
                markers: clip.markers.clone(),
                tracks,
            },
        );
    }

    Ok((
        RigClipsAsset {
            format: asset.format.clone(),
            version: asset.version,
            clips,
        },
        keys_before,
        keys_after,
        constant_tracks_collapsed,
    ))
}

/// Apply deterministic error-bounded keyframe pruning and constant-track collapsing to
/// every track in a [`RigClipsAsset`].
pub fn compress_rig_clips_asset(
    asset: &RigClipsAsset,
    config: RigCompressConfig,
) -> Result<RigClipsAsset, String> {
    compress_rig_clips_internal(asset, config).map(|(compressed, _, _, _)| compressed)
}

fn corner_candidates(bounds: (i32, i32)) -> impl Iterator<Item = i32> {
    let (lo, hi) = bounds;
    let second = (hi != lo).then_some(hi);
    std::iter::once(lo).chain(second)
}

fn decode_quat_components(k: usize, a: i32, b: i32, c: i32) -> [f32; 4] {
    let inv = FRAC_1_SQRT_2 / (QUAT_QUANT_MAX as f32);
    let fa = (a as f32) * inv;
    let fb = (b as f32) * inv;
    let fc = (c as f32) * inv;
    let d = libm::sqrtf((1.0 - fa * fa - fb * fb - fc * fc).max(0.0));
    let rem = [fa, fb, fc];
    let mut out = [0.0f32; 4];
    let mut j = 0usize;
    for (idx, slot) in out.iter_mut().enumerate() {
        if idx == k {
            *slot = d;
        } else {
            *slot = rem[j];
            j += 1;
        }
    }
    normalize_quat(out)
}

/// Encode a unit XYZW quaternion into smallest-three 48-bit quantized form (`[u8; 6]`):
/// `(k: 2 bits | a: 15 bits | b: 15 bits | c: 15 bits)` little-endian, where each kept
/// component is quantized in `[-1/sqrt(2), +1/sqrt(2)]` to `[-16383, 16383]`.
pub fn pack_quat48(q: [f32; 4]) -> [u8; 6] {
    let mut n = normalize_quat(q);
    let mut k = 0usize;
    let mut max_abs = n[0].abs();
    for (idx, &v) in n.iter().enumerate().skip(1) {
        let av = v.abs();
        if av > max_abs {
            max_abs = av;
            k = idx;
        }
    }
    if n[k] < 0.0 {
        n = [-n[0], -n[1], -n[2], -n[3]];
    }
    let mut rem = [0.0f32; 3];
    let mut j = 0usize;
    for (idx, &v) in n.iter().enumerate() {
        if idx != k {
            rem[j] = v;
            j += 1;
        }
    }
    let scale = (QUAT_QUANT_MAX as f32) / FRAC_1_SQRT_2;
    let mut bounds = [(0i32, 0i32); 3];
    for (slot, &v) in bounds.iter_mut().zip(&rem) {
        let scaled = (v * scale).clamp(-(QUAT_QUANT_MAX as f32), QUAT_QUANT_MAX as f32);
        let lo = (libm::floorf(scaled) as i32).clamp(-QUAT_QUANT_MAX, QUAT_QUANT_MAX);
        let hi = (libm::ceilf(scaled) as i32).clamp(-QUAT_QUANT_MAX, QUAT_QUANT_MAX);
        *slot = (lo, hi);
    }

    let mut best = [bounds[0].0, bounds[1].0, bounds[2].0];
    let mut best_err_sq = f32::INFINITY;
    for a in corner_candidates(bounds[0]) {
        for b in corner_candidates(bounds[1]) {
            for c in corner_candidates(bounds[2]) {
                let candidate = decode_quat_components(k, a, b, c);
                let d0 = n[0] - candidate[0];
                let d1 = n[1] - candidate[1];
                let d2 = n[2] - candidate[2];
                let d3 = n[3] - candidate[3];
                let err_sq = d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3;
                if err_sq < best_err_sq {
                    best_err_sq = err_sq;
                    best = [a, b, c];
                }
            }
        }
    }

    let qa = (best[0] + QUAT_QUANT_MAX) as u64;
    let qb = (best[1] + QUAT_QUANT_MAX) as u64;
    let qc = (best[2] + QUAT_QUANT_MAX) as u64;
    let packed = (k as u64) | (qa << 2) | (qb << 17) | (qc << 32);
    let le = packed.to_le_bytes();
    [le[0], le[1], le[2], le[3], le[4], le[5]]
}

/// Decode a smallest-three 48-bit quantized quaternion back into a normalized XYZW quaternion.
pub fn unpack_quat48(bytes: [u8; 6]) -> Result<[f32; 4], String> {
    let packed = u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], 0, 0,
    ]);
    if (packed >> 47) != 0 {
        return Err("Invalid KRIG2 quaternion reserved bit".into());
    }
    let k = (packed & 0x3) as usize;
    let raw_a = (packed >> 2) & 0x7FFF;
    let raw_b = (packed >> 17) & 0x7FFF;
    let raw_c = (packed >> 32) & 0x7FFF;
    let max_raw = QUAT_QUANT_MAX_U64 * 2;
    if raw_a > max_raw || raw_b > max_raw || raw_c > max_raw {
        return Err("Invalid KRIG2 quantized quaternion component out of range".into());
    }
    let a = raw_a as i32 - QUAT_QUANT_MAX;
    let b = raw_b as i32 - QUAT_QUANT_MAX;
    let c = raw_c as i32 - QUAT_QUANT_MAX;
    Ok(decode_quat_components(k, a, b, c))
}

struct CountingWriter {
    bytes: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn property_to_tag(property: AnimationProperty) -> Result<u8, String> {
    match property {
        AnimationProperty::Translation => Ok(PROP_TRANSLATION),
        AnimationProperty::Rotation => Ok(PROP_ROTATION),
        AnimationProperty::Scale => Ok(PROP_SCALE),
        _ => Err("KRIG2 only supports translation, rotation, and scale tracks".into()),
    }
}

fn tag_to_property(tag: u8) -> Result<AnimationProperty, String> {
    match tag {
        PROP_TRANSLATION => Ok(AnimationProperty::Translation),
        PROP_ROTATION => Ok(AnimationProperty::Rotation),
        PROP_SCALE => Ok(AnimationProperty::Scale),
        _ => Err(format!("Invalid KRIG2 animation property tag {tag}")),
    }
}

fn property_max_bound(property: AnimationProperty) -> f32 {
    match property {
        AnimationProperty::Translation => 100_000.0,
        AnimationProperty::Scale => 1000.0,
        _ => 1.0,
    }
}

/// Reconstruct one range-quantized translation/scale component exactly as the decoder does.
#[inline]
fn dequantize_component(min: f32, extent: f32, q: u16) -> f32 {
    if extent == 0.0 {
        min
    } else {
        min + (q as f32 / 65535.0) * extent
    }
}

fn encode_compressed_clips_v2(
    clips: &BTreeMap<String, RigClip>,
    config: RigCompressConfig,
) -> Result<Vec<u8>, RigEncodeError> {
    validate_rig_clips(clips)?;

    // Build deduplicated sorted string table across all clip, joint, and marker names.
    let mut unique_strings = BTreeSet::new();
    for (clip_name, clip) in clips {
        unique_strings.insert(clip_name.as_str());
        for marker in &clip.markers {
            unique_strings.insert(marker.name.as_str());
        }
        for track in &clip.tracks {
            unique_strings.insert(track.joint.as_str());
        }
    }
    if unique_strings.len() > u16::MAX as usize {
        return Err("KRIG2 string table exceeds u16 index capacity".into());
    }
    let mut string_indices = BTreeMap::new();
    let mut string_table = Vec::new();
    string_table.extend_from_slice(&(unique_strings.len() as u16).to_le_bytes());
    for (idx, s) in unique_strings.into_iter().enumerate() {
        let len = u16::try_from(s.len()).map_err(|_| "KRIG2 string exceeds u16 length")?;
        string_indices.insert(s, idx as u16);
        string_table.extend_from_slice(&len.to_le_bytes());
        string_table.extend_from_slice(s.as_bytes());
    }
    let string_table_len =
        u32::try_from(string_table.len()).map_err(|_| "KRIG2 string table exceeds u32 length")?;

    let mut out = Vec::with_capacity(HEADER_BYTES + string_table.len() + 256);
    // Header (14 bytes).
    out.extend_from_slice(RIG_CLIPS_BINARY_MAGIC);
    out.push(RIG_CLIPS_BINARY_VERSION);
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&(clips.len() as u16).to_le_bytes());
    out.extend_from_slice(&string_table_len.to_le_bytes());
    out.extend_from_slice(&string_table);

    for (clip_name, clip) in clips {
        let name_idx = string_indices[clip_name.as_str()];
        let use_u32_ticks = clip.duration_ticks > u16::MAX as u32;
        out.extend_from_slice(&name_idx.to_le_bytes());
        out.extend_from_slice(&clip.duration_ticks.to_le_bytes());
        out.push(u8::from(clip.looped));

        out.extend_from_slice(&(clip.markers.len() as u16).to_le_bytes());
        for marker in &clip.markers {
            let marker_idx = string_indices[marker.name.as_str()];
            out.extend_from_slice(&marker_idx.to_le_bytes());
            if use_u32_ticks {
                out.extend_from_slice(&marker.tick.to_le_bytes());
            } else {
                out.extend_from_slice(&(marker.tick as u16).to_le_bytes());
            }
        }

        out.extend_from_slice(&(clip.tracks.len() as u16).to_le_bytes());
        for track in &clip.tracks {
            let joint_idx = string_indices[track.joint.as_str()];
            let prop_tag = property_to_tag(track.property)?;
            let is_constant = track.keys.len() == 1 && track.keys[0].tick == 0;
            let track_flags = if is_constant {
                TRACK_FLAG_CONSTANT
            } else if use_u32_ticks {
                TRACK_FLAG_U32_TICKS
            } else {
                0
            };

            out.extend_from_slice(&joint_idx.to_le_bytes());
            out.push(prop_tag);
            out.push(track_flags);
            out.extend_from_slice(&(track.keys.len() as u32).to_le_bytes());

            // Ticks (omitted for constant tracks, always tick 0).
            if !is_constant {
                if use_u32_ticks {
                    for key in &track.keys {
                        out.extend_from_slice(&key.tick.to_le_bytes());
                    }
                } else {
                    for key in &track.keys {
                        out.extend_from_slice(&(key.tick as u16).to_le_bytes());
                    }
                }
            }

            // Values.
            match track.property {
                AnimationProperty::Rotation => {
                    for key in &track.keys {
                        let q = [key.value[0], key.value[1], key.value[2], key.value[3]];
                        out.extend_from_slice(&pack_quat48(q));
                    }
                }
                AnimationProperty::Translation | AnimationProperty::Scale => {
                    if is_constant {
                        for &c in &track.keys[0].value[..3] {
                            out.extend_from_slice(&c.to_le_bytes());
                        }
                    } else {
                        let mut min = [f32::INFINITY; 3];
                        let mut max = [f32::NEG_INFINITY; 3];
                        for key in &track.keys {
                            for axis in 0..3 {
                                let v = key.value[axis];
                                if v < min[axis] {
                                    min[axis] = v;
                                }
                                if v > max[axis] {
                                    max[axis] = v;
                                }
                            }
                        }
                        let bound_max = property_max_bound(track.property);
                        let mut extent = [0.0f32; 3];
                        for axis in 0..3 {
                            let mut e = (max[axis] - min[axis]).max(0.0);
                            // Ensure `min + extent` never rounds above the property upper bound.
                            while e > 0.0 && min[axis] + e > bound_max {
                                e = libm::nextafterf(e, 0.0);
                            }
                            extent[axis] = e;
                        }
                        for &m in &min {
                            out.extend_from_slice(&m.to_le_bytes());
                        }
                        for &e in &extent {
                            out.extend_from_slice(&e.to_le_bytes());
                        }
                        let tolerance = config.quantization_tolerance(track.property);
                        for key in &track.keys {
                            let mut decoded = [0.0f32; 3];
                            for axis in 0..3 {
                                let q = if extent[axis] <= 0.0 {
                                    0u16
                                } else {
                                    let norm = ((key.value[axis] - min[axis]) / extent[axis])
                                        .clamp(0.0, 1.0);
                                    libm::roundf(norm * 65535.0) as u16
                                };
                                out.extend_from_slice(&q.to_le_bytes());
                                decoded[axis] = dequantize_component(min[axis], extent[axis], q);
                            }
                            let error = value_error(track.property, &key.value, &decoded);
                            if error > tolerance {
                                return Err(RigEncodeError::QuantizationTolerance {
                                    clip: clip_name.clone(),
                                    joint: track.joint.clone(),
                                    property: track.property,
                                    tick: key.tick,
                                    error,
                                    tolerance,
                                });
                            }
                        }
                    }
                }
                _ => {
                    return Err(
                        "KRIG2 only supports translation, rotation, and scale tracks".into(),
                    );
                }
            }
        }
    }

    if out.len() > MAX_RIG_CLIPS_ASSET_BYTES {
        return Err(format!(
            "Encoded KRIG2 rig clips asset ({} bytes) exceeds {} MiB limit",
            out.len(),
            MAX_RIG_CLIPS_ASSET_BYTES / (1024 * 1024)
        )
        .into());
    }
    Ok(out)
}

/// Compress and encode a [`RigClipsAsset`] into the compact binary `.rig` v2 (`KRIG2`) format.
///
/// Fails with [`RigEncodeError::QuantizationTolerance`] when a wide-ranging translation or
/// scale track cannot be stored in 16 bits per axis within the larger of the configured and
/// default tolerance.
pub fn encode_rig_clips_v2(
    asset: &RigClipsAsset,
    config: RigCompressConfig,
) -> Result<Vec<u8>, RigEncodeError> {
    let (compressed, _, _, _) = compress_rig_clips_internal(asset, config)?;
    encode_compressed_clips_v2(&compressed.clips, config)
}

/// Compress and encode a [`RigClipsAsset`] into `KRIG2` binary bytes while returning
/// exact byte and keyframe reduction statistics relative to v1 JSON. Fails like
/// [`encode_rig_clips_v2`].
pub fn encode_rig_clips_v2_with_stats(
    asset: &RigClipsAsset,
    config: RigCompressConfig,
) -> Result<(Vec<u8>, RigCompressStats), RigEncodeError> {
    let (compressed, keys_before, keys_after, constant_tracks_collapsed) =
        compress_rig_clips_internal(asset, config)?;
    let mut counter = CountingWriter { bytes: 0 };
    serde_json::to_writer(&mut counter, asset).map_err(|e| e.to_string())?;
    let raw_json_bytes = counter.bytes;
    let bytes = encode_compressed_clips_v2(&compressed.clips, config)?;
    let binary_v2_bytes = bytes.len();
    let compression_ratio = if binary_v2_bytes == 0 {
        0.0
    } else {
        raw_json_bytes as f32 / binary_v2_bytes as f32
    };
    Ok((
        bytes,
        RigCompressStats {
            raw_json_bytes,
            binary_v2_bytes,
            compression_ratio,
            keys_before,
            keys_after,
            constant_tracks_collapsed,
        },
    ))
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "KRIG2 reader offset overflow".to_owned())?;
        if end > self.bytes.len() {
            return Err("Unexpected EOF while reading KRIG2 rig clips asset".into());
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.read_slice(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, String> {
        let s = self.read_slice(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let s = self.read_slice(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn read_f32(&mut self) -> Result<f32, String> {
        let s = self.read_slice(4)?;
        let value = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        if !value.is_finite() {
            return Err("Non-finite float encountered in KRIG2 rig clips asset".into());
        }
        Ok(value)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let s = self.read_slice(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(s);
        Ok(out)
    }
}

/// Flat SoA joint track decoded directly from `KRIG2` with zero per-keyframe heap allocations.
#[derive(Clone, Debug, PartialEq)]
pub struct SoaJointTrack {
    pub joint: String,
    pub track: SoaTrack,
}

/// Flat SoA clip decoded directly from `KRIG2`.
#[derive(Clone, Debug, PartialEq)]
pub struct SoaRigClip {
    pub duration_ticks: u32,
    pub looped: bool,
    pub markers: Vec<AnimationMarker>,
    pub tracks: Vec<SoaJointTrack>,
}

/// Flat SoA clip bank decoded directly from compact binary `KRIG2` without allocating
/// per-keyframe `Vec<f32>` payloads.
#[derive(Clone, Debug, PartialEq)]
pub struct SoaRigClipsAsset {
    pub format: String,
    pub version: u32,
    pub clips: BTreeMap<String, SoaRigClip>,
}

impl SoaRigClipsAsset {
    /// Convert into wire-compatible [`RigClipsAsset`] and [`super::SharedRigClips`] with
    /// prebuilt compiled SoA tracks attached.
    pub fn into_shared_rig_clips(self) -> super::SharedRigClips {
        let mut compiled_clips = Vec::with_capacity(self.clips.len());
        let mut wire_clips = BTreeMap::new();
        for (name, clip) in self.clips {
            let mut wire_tracks = Vec::with_capacity(clip.tracks.len());
            let mut soa_tracks = Vec::with_capacity(clip.tracks.len());
            for jt in clip.tracks {
                let width = usize::from(jt.track.width);
                let mut keys = Vec::with_capacity(jt.track.ticks.len());
                for (&tick, value) in jt.track.ticks.iter().zip(jt.track.values.iter()) {
                    keys.push(Keyframe {
                        tick,
                        value: value[..width].to_vec(),
                    });
                }
                wire_tracks.push(JointTrack {
                    joint: jt.joint,
                    property: jt.track.property,
                    keys,
                });
                soa_tracks.push(jt.track);
            }
            compiled_clips.push(super::shared_clips::CompiledSoaClip {
                name: Box::from(name.as_str()),
                tracks: soa_tracks,
            });
            wire_clips.insert(
                name,
                RigClip {
                    duration_ticks: clip.duration_ticks,
                    looped: clip.looped,
                    markers: clip.markers,
                    tracks: wire_tracks,
                },
            );
        }
        super::SharedRigClips::from_compiled(
            wire_clips,
            super::shared_clips::CompiledSoaClips {
                clips: compiled_clips,
            },
        )
    }
}

fn validate_soa_rig_clips(clips: &BTreeMap<String, SoaRigClip>) -> Result<(), String> {
    if clips.is_empty() || clips.len() > MAX_RIG_CLIPS {
        return Err(format!(
            "A rig requires 1..={MAX_RIG_CLIPS} named clips (got {})",
            clips.len()
        ));
    }
    let mut total_keys = 0usize;
    let mut indices = Vec::new();
    for (name, clip) in clips {
        if !valid_name(name) || clip.tracks.len() > MAX_JOINTS * 3 {
            return Err("Invalid rig clip name or track count".into());
        }
        crate::animation::validate_markers(&clip.markers, clip.duration_ticks)?;
        if clip.tracks.is_empty() {
            return Err("Rig clips require at least one joint track".into());
        }
        for jt in &clip.tracks {
            if !valid_name(&jt.joint)
                || !matches!(
                    jt.track.property,
                    AnimationProperty::Translation
                        | AnimationProperty::Rotation
                        | AnimationProperty::Scale
                )
            {
                return Err(
                    "Rig tracks require unique joint/property targets and transform properties"
                        .into(),
                );
            }
            let keys_len = jt.track.ticks.len();
            if clip.duration_ticks == 0
                || clip.duration_ticks > MAX_CLIP_DURATION_TICKS
                || keys_len == 0
                || keys_len > MAX_TRACK_KEYS
                || keys_len != jt.track.values.len()
                || jt.track.ticks[0] != 0
            {
                return Err(
                    "Animation tracks require duration 1..=216000 and 1..=16384 keys beginning at tick 0"
                        .into(),
                );
            }
            total_keys += keys_len;
            if total_keys > MAX_RIG_KEYS {
                return Err(format!(
                    "Rig exceeds {MAX_RIG_KEYS} authored keyframes (got {total_keys})"
                ));
            }
            let (width, bounds) = match jt.track.property {
                AnimationProperty::Translation => (3usize, -100_000.0..=100_000.0),
                AnimationProperty::Scale => (3usize, 0.001..=1000.0),
                AnimationProperty::Rotation => (4usize, -1.0..=1.0),
                _ => unreachable!(),
            };
            let mut prev = None;
            for (&tick, val) in jt.track.ticks.iter().zip(jt.track.values.iter()) {
                if tick > clip.duration_ticks || prev.is_some_and(|p| tick <= p) {
                    return Err("Key ticks must be strictly increasing within clip duration".into());
                }
                prev = Some(tick);
                let slice = &val[..width];
                if !slice.iter().all(|v| bounds.contains(v)) {
                    if slice.iter().any(|v| !v.is_finite()) {
                        return Err(
                            "Keyframe dimensions must match its property and be finite".into()
                        );
                    }
                    return Err("Animation value exceeds property bounds".into());
                }
                if jt.track.property == AnimationProperty::Rotation
                    && (slice.iter().map(|v| v * v).sum::<f32>() - 1.).abs() > 0.0001
                {
                    return Err("Rotation keys must be normalized XYZW quaternions".into());
                }
            }
        }
        if clip.tracks.len() > 1 {
            indices.clear();
            indices.extend(0..clip.tracks.len());
            indices.sort_unstable_by(|&a, &b| {
                let ta = &clip.tracks[a];
                let tb = &clip.tracks[b];
                ta.joint
                    .as_str()
                    .cmp(tb.joint.as_str())
                    .then_with(|| ta.track.property.cmp(&tb.track.property))
            });
            if indices.windows(2).any(|w| {
                let ta = &clip.tracks[w[0]];
                let tb = &clip.tracks[w[1]];
                ta.joint == tb.joint && ta.track.property == tb.track.property
            }) {
                return Err(
                    "Rig tracks require unique joint/property targets and transform properties"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

/// Strictly bounded decoder for compact binary `.rig` v2 (`KRIG2`) clip banks directly
/// into flat [`SoaTrack`] buffers with zero per-keyframe heap allocations.
pub fn decode_rig_clips_v2_soa(bytes: &[u8]) -> Result<SoaRigClipsAsset, String> {
    if bytes.len() > MAX_RIG_CLIPS_ASSET_BYTES {
        return Err(format!(
            "KRIG2 rig clips asset ({} bytes) exceeds {} MiB limit",
            bytes.len(),
            MAX_RIG_CLIPS_ASSET_BYTES / (1024 * 1024)
        ));
    }
    if bytes.len() < HEADER_BYTES {
        return Err("KRIG2 rig clips asset is truncated before header end".into());
    }
    let mut reader = ByteReader::new(bytes);
    let magic = reader.read_slice(RIG_CLIPS_BINARY_MAGIC.len())?;
    if magic != RIG_CLIPS_BINARY_MAGIC {
        return Err("Invalid KRIG2 magic header".into());
    }
    let version = reader.read_u8()?;
    if version != RIG_CLIPS_BINARY_VERSION {
        return Err(format!("Unsupported KRIG2 binary version {version}"));
    }
    let flags = reader.read_u16()?;
    if flags != 0 {
        return Err(format!("Unsupported KRIG2 header flags 0x{flags:04x}"));
    }
    let clip_count = reader.read_u16()? as usize;
    if clip_count == 0 || clip_count > MAX_RIG_CLIPS {
        return Err(format!(
            "KRIG2 rig clips asset requires 1..={MAX_RIG_CLIPS} named clips (got {clip_count})"
        ));
    }
    let string_table_len = reader.read_u32()? as usize;
    if string_table_len > reader.remaining() {
        return Err("KRIG2 string table length exceeds input buffer".into());
    }

    let st_bytes = reader.read_slice(string_table_len)?;
    let mut st_reader = ByteReader::new(st_bytes);
    let string_count = st_reader.read_u16()? as usize;
    if string_count.saturating_mul(2) > st_reader.remaining() {
        return Err("KRIG2 string table entry count exceeds section size".into());
    }
    let mut strings = Vec::with_capacity(string_count);
    for _ in 0..string_count {
        let len = st_reader.read_u16()? as usize;
        let raw = st_reader.read_slice(len)?;
        let text = std::str::from_utf8(raw)
            .map_err(|_| "KRIG2 string table contains invalid UTF-8".to_owned())?;
        if !valid_name(text) {
            return Err("KRIG2 string table contains invalid or unbounded name".into());
        }
        strings.push(text.to_owned());
    }
    if st_reader.remaining() != 0 {
        return Err("KRIG2 string table contains trailing bytes".into());
    }

    let get_string = |idx: u16| -> Result<String, String> {
        strings
            .get(idx as usize)
            .cloned()
            .ok_or_else(|| format!("KRIG2 string index {idx} out of bounds"))
    };

    let mut total_keys = 0usize;
    let mut clips = BTreeMap::new();
    for _ in 0..clip_count {
        let clip_name = get_string(reader.read_u16()?)?;
        if clips.contains_key(&clip_name) {
            return Err(format!("KRIG2 duplicate clip name '{clip_name}'"));
        }
        let duration_ticks = reader.read_u32()?;
        if duration_ticks == 0 || duration_ticks > MAX_CLIP_DURATION_TICKS {
            return Err("KRIG2 clip duration outside 1..216000 ticks".into());
        }
        let looped_byte = reader.read_u8()?;
        let looped = match looped_byte {
            0 => false,
            1 => true,
            _ => return Err(format!("Invalid KRIG2 looped flag {looped_byte}")),
        };
        let use_u32_clip_ticks = duration_ticks > u16::MAX as u32;

        let marker_count = reader.read_u16()? as usize;
        if marker_count > MAX_CLIP_MARKERS {
            return Err("KRIG2 clip exceeds 128 markers".into());
        }
        let marker_bytes = if use_u32_clip_ticks { 6 } else { 4 };
        if marker_count.saturating_mul(marker_bytes) > reader.remaining() {
            return Err("KRIG2 marker table truncated".into());
        }
        let mut markers = Vec::with_capacity(marker_count);
        for _ in 0..marker_count {
            let name = get_string(reader.read_u16()?)?;
            let tick = if use_u32_clip_ticks {
                reader.read_u32()?
            } else {
                u32::from(reader.read_u16()?)
            };
            if tick > duration_ticks {
                return Err("KRIG2 marker tick exceeds clip duration".into());
            }
            markers.push(AnimationMarker { name, tick });
        }

        let track_count = reader.read_u16()? as usize;
        if track_count == 0 || track_count > MAX_TRACKS_PER_CLIP {
            return Err("KRIG2 clip requires 1..384 tracks".into());
        }
        if track_count.saturating_mul(8) > reader.remaining() {
            return Err("KRIG2 track headers truncated".into());
        }
        let mut tracks = Vec::with_capacity(track_count);
        for _ in 0..track_count {
            let joint = get_string(reader.read_u16()?)?;
            let property = tag_to_property(reader.read_u8()?)?;
            let track_flags = reader.read_u8()?;
            if (track_flags & !(TRACK_FLAG_CONSTANT | TRACK_FLAG_U32_TICKS)) != 0 {
                return Err(format!("Invalid KRIG2 track flags 0x{track_flags:02x}"));
            }
            let is_constant = (track_flags & TRACK_FLAG_CONSTANT) != 0;
            let use_u32_ticks = (track_flags & TRACK_FLAG_U32_TICKS) != 0;
            if is_constant && use_u32_ticks {
                return Err("KRIG2 constant track cannot set u32 tick flag".into());
            }

            let key_count = reader.read_u32()? as usize;
            if key_count == 0 || key_count > MAX_TRACK_KEYS {
                return Err("KRIG2 track requires 1..4096 keyframes".into());
            }
            if is_constant && key_count != 1 {
                return Err("KRIG2 constant track must store exactly 1 keyframe".into());
            }
            total_keys = total_keys.saturating_add(key_count);
            if total_keys > MAX_RIG_KEYS {
                return Err("KRIG2 asset exceeds 131072 total keyframes".into());
            }

            let tick_section_bytes = if is_constant {
                0
            } else if use_u32_ticks {
                key_count.saturating_mul(4)
            } else {
                key_count.saturating_mul(2)
            };
            let value_section_bytes = match property {
                AnimationProperty::Rotation => key_count.saturating_mul(6),
                AnimationProperty::Translation | AnimationProperty::Scale => {
                    if is_constant {
                        12
                    } else {
                        24usize.saturating_add(key_count.saturating_mul(6))
                    }
                }
                _ => unreachable!("tag_to_property only produces transform properties"),
            };
            if tick_section_bytes.saturating_add(value_section_bytes) > reader.remaining() {
                return Err("KRIG2 track payload truncated".into());
            }

            let mut ticks = Vec::with_capacity(key_count);
            if is_constant {
                ticks.push(0u32);
            } else {
                let mut prev = None;
                for _ in 0..key_count {
                    let tick = if use_u32_ticks {
                        reader.read_u32()?
                    } else {
                        u32::from(reader.read_u16()?)
                    };
                    if prev.is_none() && tick != 0 {
                        return Err("KRIG2 track must begin at tick 0".into());
                    }
                    if tick > duration_ticks || prev.is_some_and(|p| tick <= p) {
                        return Err(
                            "KRIG2 key ticks must be strictly increasing within clip duration"
                                .into(),
                        );
                    }
                    prev = Some(tick);
                    ticks.push(tick);
                }
            }

            let mut values = Vec::with_capacity(key_count);
            match property {
                AnimationProperty::Rotation => {
                    for _ in 0..key_count {
                        let packed = reader.read_array::<6>()?;
                        values.push(unpack_quat48(packed)?);
                    }
                }
                AnimationProperty::Translation | AnimationProperty::Scale => {
                    if is_constant {
                        let x = reader.read_f32()?;
                        let y = reader.read_f32()?;
                        let z = reader.read_f32()?;
                        values.push([x, y, z, 0.0]);
                    } else {
                        let min = [reader.read_f32()?, reader.read_f32()?, reader.read_f32()?];
                        let extent = [reader.read_f32()?, reader.read_f32()?, reader.read_f32()?];
                        if extent.iter().any(|&e| e < 0.0) {
                            return Err("KRIG2 track range extent must be non-negative".into());
                        }
                        for _ in 0..key_count {
                            let qx = reader.read_u16()?;
                            let qy = reader.read_u16()?;
                            let qz = reader.read_u16()?;
                            let dx = dequantize_component(min[0], extent[0], qx);
                            let dy = dequantize_component(min[1], extent[1], qy);
                            let dz = dequantize_component(min[2], extent[2], qz);
                            values.push([dx, dy, dz, 0.0]);
                        }
                    }
                }
                _ => unreachable!("tag_to_property only produces transform properties"),
            }

            tracks.push(SoaJointTrack {
                joint,
                track: SoaTrack::from_raw(property, ticks, values),
            });
        }

        clips.insert(
            clip_name,
            SoaRigClip {
                duration_ticks,
                looped,
                markers,
                tracks,
            },
        );
    }

    if reader.remaining() != 0 {
        return Err("KRIG2 rig clips asset contains trailing bytes".into());
    }

    validate_soa_rig_clips(&clips)?;
    Ok(SoaRigClipsAsset {
        format: RIG_CLIPS_FORMAT.into(),
        version: u32::from(RIG_CLIPS_BINARY_VERSION),
        clips,
    })
}

/// Strictly bounded decoder for compact binary `.rig` v2 (`KRIG2`) clip banks.
pub fn decode_rig_clips_v2(bytes: &[u8]) -> Result<RigClipsAsset, String> {
    let soa = decode_rig_clips_v2_soa(bytes)?;
    let mut clips = BTreeMap::new();
    for (clip_name, clip) in soa.clips {
        let mut tracks = Vec::with_capacity(clip.tracks.len());
        for jt in clip.tracks {
            let width = usize::from(jt.track.width);
            let mut keys = Vec::with_capacity(jt.track.ticks.len());
            for (&tick, val) in jt.track.ticks.iter().zip(jt.track.values.iter()) {
                keys.push(Keyframe {
                    tick,
                    value: val[..width].to_vec(),
                });
            }
            tracks.push(JointTrack {
                joint: jt.joint,
                property: jt.track.property,
                keys,
            });
        }
        clips.insert(
            clip_name,
            RigClip {
                duration_ticks: clip.duration_ticks,
                looped: clip.looped,
                markers: clip.markers,
                tracks,
            },
        );
    }
    Ok(RigClipsAsset {
        format: soa.format,
        version: soa.version,
        clips,
    })
}
