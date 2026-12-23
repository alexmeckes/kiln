//! Immutable ribbon extrusion. Fixed clocks, samples and strip breaks belong to features.
use super::{camera::Camera, sprites};
use engine_features::{ParticleBlend, TrailDimension, TrailRenderPoint, TrailRenderStrip};
use glam::{DVec3, Mat4, Vec3};
#[cfg(test)]
use std::collections::{BTreeMap, BTreeSet};

pub(super) const MAX_EMITTERS: usize = 32;
pub(super) const MAX_POINTS_PER_EMITTER: usize = 128;
pub(super) const MAX_POINTS: usize = MAX_EMITTERS * MAX_POINTS_PER_EMITTER;
pub(super) const MAX_VERTICES: usize = MAX_EMITTERS * (MAX_POINTS_PER_EMITTER - 1) * 6;
// These affect drawing only. A camera-parallel tangent or reversal cannot define
// a stable side; split that drawing run instead of retaining camera/history state.
const MIN_SEGMENT_LENGTH: f64 = 1e-6;
const MIN_SIDE_LENGTH_SQUARED: f64 = 1e-8;
const MIN_JOIN_DOT: f64 = 1e-4;
const MAX_MITER_MULTIPLE: f64 = 2.;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native"),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct Vertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub soft_distance: f32,
}

pub(super) struct Chunk<'a> {
    pub entity: &'a str,
    pub surface: Option<&'a engine_model::SurfaceDefinition>,
    pub texture: Option<&'a str>,
    pub additive: bool,
    pub layer: i32,
    pub world_z: f32,
    pub depth: f32,
    pub serial: usize,
    pub dimension: TrailDimension,
    pub start: u32,
    pub end: u32,
}

/// Only increasing contiguous ranges can merge without reordering transparency.
#[derive(Clone, Copy, Debug)]
pub(super) struct Batch<'a> {
    pub surface: Option<&'a engine_model::SurfaceDefinition>,
    pub texture: Option<&'a str>,
    pub additive: bool,
    pub dimension: TrailDimension,
    pub start: u32,
    pub end: u32,
}
impl<'a> Batch<'a> {
    pub fn new(chunk: &Chunk<'a>) -> Self {
        Self {
            surface: chunk.surface,
            texture: chunk.texture,
            additive: chunk.additive,
            dimension: chunk.dimension,
            start: chunk.start,
            end: chunk.end,
        }
    }
    pub fn append(&mut self, chunk: &Chunk<'a>) -> bool {
        if self.end != chunk.start
            || self.surface != chunk.surface
            || self.texture != chunk.texture
            || self.additive != chunk.additive
            || self.dimension != chunk.dimension
        {
            return false;
        }
        self.end = chunk.end;
        true
    }
}

#[derive(Default)]
pub(super) struct Statistics {
    pub strips: usize,
    pub points: usize,
    pub hidden_strips: usize,
    pub visible_strips: usize,
    pub culled_strips: usize,
    pub culled_segments: usize,
    pub degenerate_segments: usize,
    pub split_joins: usize,
}

/// Conservative world-space AABB of a trail strip expanded by its maximum miter half-width
/// (`max_half_width * MAX_MITER_MULTIPLE`). Returns `None` on empty or non-finite inputs so
/// callers never mistakenly cull a strip.
pub(super) fn strip_world_aabb(strip: &TrailRenderStrip) -> Option<(Vec3, Vec3)> {
    if strip.points.is_empty() {
        return None;
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut max_half_width = 0.0f32;
    for point in &strip.points {
        let p = Vec3::from_array(point.position);
        if !p.is_finite() || !point.width.is_finite() {
            return None;
        }
        min = min.min(p);
        max = max.max(p);
        max_half_width = max_half_width.max(point.width.abs() * 0.5);
    }
    let pad = Vec3::splat(max_half_width * (MAX_MITER_MULTIPLE as f32));
    if !pad.is_finite() {
        return None;
    }
    Some((min - pad, max + pad))
}

/// Conservative frustum visibility test for a trail strip.
/// Returns `true` whenever `frustum` is `None` or the strip bounds are empty/non-finite.
pub(super) fn strip_is_visible(
    strip: &TrailRenderStrip,
    frustum: Option<&super::gpu_bounds::FrustumPlanes>,
) -> bool {
    let Some(frustum) = frustum else {
        return true;
    };
    let Some((min, max)) = strip_world_aabb(strip) else {
        return true;
    };
    frustum.intersects_aabb(min, max)
}

#[cfg(test)]
pub(super) struct Frame<'a> {
    pub vertices: Vec<Vertex>,
    pub chunks: Vec<Chunk<'a>>,
    pub statistics: Statistics,
    pub needs_soft_depth: bool,
}

#[derive(Default)]
pub(super) struct Scratch {
    segments: Vec<Option<Segment>>,
    joins: Vec<Option<DVec3>>,
    pub(super) order: Vec<usize>,
    pub vertices: Vec<Vertex>,
}

impl Scratch {
    pub fn recycle(&mut self, max_vertex_bytes: usize) {
        self.segments.clear();
        self.joins.clear();
        self.order.clear();
        self.vertices.clear();
        if self.segments.capacity() > MAX_POINTS_PER_EMITTER * 2 {
            self.segments = Vec::new();
        }
        if self.joins.capacity() > MAX_POINTS_PER_EMITTER * 2 {
            self.joins = Vec::new();
        }
        if self.order.capacity() > MAX_POINTS {
            self.order = Vec::new();
        }
        if self.vertices.capacity() * std::mem::size_of::<Vertex>() > max_vertex_bytes {
            self.vertices = Vec::new();
        }
    }
}

fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

/// Detached previews receive the same complete bounds as live presentation. Check
/// hidden sources too: hiding an invalid owner must not bypass raw admission.
/// Zero-allocation in steady state via pooled `order` index scratch.
pub(super) fn validate_with_scratch(
    strips: &[TrailRenderStrip],
    order: &mut Vec<usize>,
) -> Result<(), String> {
    if strips.len() > MAX_POINTS {
        return Err("Trail presentation exceeds 4096 strip records".into());
    }
    for strip in strips {
        if !strip.soft_distance.is_finite()
            || !(0. ..=100.).contains(&strip.soft_distance)
            || (strip.soft_distance > 0. && strip.dimension != TrailDimension::Billboard)
        {
            return Err(
                "Soft trail presentation requires billboards and finite distance 0..100".into(),
            );
        }
        if !canonical_uuid(&strip.emitter)
            || !(-10000..=10000).contains(&strip.layer)
            || strip.texture.as_ref().is_some_and(|id| {
                id.len() != 64
                    || !id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
        {
            return Err(
                "Trail presentation has invalid identity, texture, layer or duplicate strip".into(),
            );
        }
    }
    order.clear();
    order.extend(0..strips.len());
    order.sort_unstable_by(|&a, &b| {
        let sa = &strips[a];
        let sb = &strips[b];
        sa.emitter
            .as_str()
            .cmp(sb.emitter.as_str())
            .then_with(|| sa.particle_serial.cmp(&sb.particle_serial))
            .then_with(|| sa.strip_serial.cmp(&sb.strip_serial))
    });

    let mut standalone_emitters = 0usize;
    let mut particle_emitters = 0usize;
    let mut exceeded_owner_bounds = false;
    let mut total = 0usize;
    let mut em_start = 0usize;
    let len = order.len();
    while em_start < len {
        let emitter = strips[order[em_start]].emitter.as_str();
        let mut em_end = em_start + 1;
        while em_end < len && strips[order[em_end]].emitter.as_str() == emitter {
            em_end += 1;
        }
        let mut has_standalone = false;
        let mut particle_histories = 0usize;
        let mut grp_start = em_start;
        while grp_start < em_end {
            let particle_serial = strips[order[grp_start]].particle_serial;
            let mut grp_end = grp_start + 1;
            while grp_end < em_end && strips[order[grp_end]].particle_serial == particle_serial {
                grp_end += 1;
            }
            // Within a sorted (emitter, particle_serial) run, duplicate strip_serials are adjacent.
            for pair in order[grp_start..grp_end].windows(2) {
                if strips[pair[0]].strip_serial == strips[pair[1]].strip_serial {
                    return Err(
                        "Trail presentation has invalid identity, texture, layer or duplicate strip"
                            .into(),
                    );
                }
            }
            if particle_serial.is_none() {
                has_standalone = true;
            } else {
                particle_histories += 1;
            }
            // Restore original input order within this (emitter, particle_serial) history so
            // monotonic point serial checks match input order identically.
            if grp_end - grp_start > 1 {
                order[grp_start..grp_end].sort_unstable();
            }
            let owner_limit = if particle_serial.is_some() {
                64
            } else {
                MAX_POINTS_PER_EMITTER
            };
            let mut owner_points = 0usize;
            let mut last_serial: Option<u32> = None;
            for &idx in &order[grp_start..grp_end] {
                let strip = &strips[idx];
                owner_points = owner_points
                    .checked_add(strip.points.len())
                    .ok_or("Trail point count overflow")?;
                total = total
                    .checked_add(strip.points.len())
                    .ok_or("Trail point count overflow")?;
                if owner_points > owner_limit || total > MAX_POINTS {
                    return Err(
                        "Trail presentation exceeds per-history point bounds or 4096 total".into(),
                    );
                }
                let mut prior_u = 0.;
                for point in &strip.points {
                    if point.serial < strip.strip_serial
                        || last_serial.is_some_and(|serial| point.serial <= serial)
                        || !point
                            .position
                            .iter()
                            .all(|value| value.is_finite() && value.abs() <= 10_000_000.)
                        || !point.width.is_finite()
                        || !(0. ..=100.).contains(&point.width)
                        || !point
                            .color
                            .iter()
                            .all(|value| value.is_finite() && (0. ..=1.).contains(value))
                        || !point.u.is_finite()
                        || !(prior_u..=1.).contains(&point.u)
                    {
                        return Err(
                            "Trail presentation has invalid point serial, geometry, color or UV"
                                .into(),
                        );
                    }
                    last_serial = Some(point.serial);
                    prior_u = point.u;
                }
            }
            grp_start = grp_end;
        }
        if has_standalone {
            standalone_emitters += 1;
        }
        if particle_histories > 0 {
            particle_emitters += 1;
            if particle_histories > 256 {
                exceeded_owner_bounds = true;
            }
        }
        em_start = em_end;
    }
    if standalone_emitters > MAX_EMITTERS || particle_emitters > 64 || exceeded_owner_bounds {
        return Err(
            "Trail presentation exceeds standalone or particle owner/history bounds".into(),
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Segment {
    tangent: DVec3,
    side: DVec3,
    length: f64,
}

fn segment(a: DVec3, b: DVec3, normal: DVec3) -> Option<Segment> {
    let delta = b - a;
    let length = delta.length();
    if length <= MIN_SEGMENT_LENGTH {
        return None;
    }
    let projected = delta - normal * delta.dot(normal);
    let projected_length = projected.length();
    if projected_length <= MIN_SEGMENT_LENGTH
        || (projected_length / length).powi(2) <= MIN_SIDE_LENGTH_SQUARED
    {
        return None;
    }
    // Join winding lives in the extrusion plane. Using full 3D length here
    // would miss a short projected turn on a steep depth-slanted centerline.
    let tangent = projected / projected_length;
    Some(Segment {
        tangent,
        side: normal.cross(tangent),
        length: projected_length,
    })
}

fn joined_offset(before: Segment, after: Segment, width: f32) -> Option<DVec3> {
    let sum = before.side + after.side;
    if sum.length_squared() <= MIN_SIDE_LENGTH_SQUARED {
        return None;
    }
    let miter = sum.normalize();
    let dot = miter.dot(after.side);
    if dot <= MIN_JOIN_DOT {
        return None;
    }
    let half_width = f64::from(width) * 0.5;
    let mut length = (half_width / dot).min(half_width * MAX_MITER_MULTIPLE);
    // Prevent short, wide segments from folding their inner edges backwards. Both
    // endpoints stay on their own half of each segment, even with unequal widths.
    for edge in [before, after] {
        let along = miter.dot(edge.tangent).abs();
        if along > 0. {
            length = length.min(edge.length * 0.5 / along);
        }
    }
    Some(miter * length)
}

fn vertex(point: &TrailRenderPoint, offset: DVec3, side: f32, soft_distance: f32) -> Vertex {
    Vertex {
        position: (DVec3::from_array(point.position.map(f64::from)) + offset)
            .as_vec3()
            .to_array(),
        uv: [point.u, side],
        color: point.color,
        soft_distance,
    }
}

fn visible(vertices: &[Vertex; 6], matrix: Mat4) -> bool {
    let points = [
        matrix * Vec3::from_array(vertices[0].position).extend(1.),
        matrix * Vec3::from_array(vertices[1].position).extend(1.),
        matrix * Vec3::from_array(vertices[2].position).extend(1.),
        matrix * Vec3::from_array(vertices[3].position).extend(1.),
        matrix * Vec3::from_array(vertices[4].position).extend(1.),
        matrix * Vec3::from_array(vertices[5].position).extend(1.),
    ];
    !points.iter().all(|p| p.x < -p.w)
        && !points.iter().all(|p| p.x > p.w)
        && !points.iter().all(|p| p.y < -p.w)
        && !points.iter().all(|p| p.y > p.w)
        && !points.iter().all(|p| p.z < 0.)
        && !points.iter().all(|p| p.z > p.w)
}

fn triangle_area(vertices: &[Vertex], normal: DVec3) -> f64 {
    let a = DVec3::from_array(vertices[0].position.map(f64::from));
    let b = DVec3::from_array(vertices[1].position.map(f64::from));
    let c = DVec3::from_array(vertices[2].position.map(f64::from));
    (b - a).cross(c - a).dot(normal)
}

/// A short, tapered join can form a simple concave quad. Select its interior
/// diagonal instead of assuming every valid ribbon segment is convex. Both
/// triangles must face the extrusion normal after f32 upload rounding; trying
/// both diagonals never admits a bow-tie or overlapping opposite-winding pair.
fn triangulate(corners: [Vertex; 4], normal: DVec3) -> Option<[Vertex; 6]> {
    let [left_a, right_a, right_b, left_b] = corners;
    let candidates = [
        [left_a, right_a, right_b, left_a, right_b, left_b],
        [left_a, right_a, left_b, right_a, right_b, left_b],
    ];
    candidates.into_iter().find(|vertices| {
        let areas = [
            triangle_area(&vertices[..3], normal),
            triangle_area(&vertices[3..], normal),
        ];
        areas.iter().all(|area| area.is_finite() && *area >= 0.)
            && areas.iter().any(|area| *area > 0.)
    })
}

#[cfg(test)]
pub(super) fn frame<'a>(
    strips: &'a [TrailRenderStrip],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &BTreeSet<&str>,
    surfaces: &BTreeMap<&str, &'a engine_model::SurfaceDefinition>,
) -> Result<Frame<'a>, String> {
    let hidden: Vec<&str> = hidden_emitters.iter().copied().collect();
    let surface_list: Vec<(&str, &'a engine_model::SurfaceDefinition)> =
        surfaces.iter().map(|(&k, &v)| (k, v)).collect();
    frame_sorted(strips, camera, aspect, &hidden, &surface_list)
}

#[cfg(test)]
pub(super) fn frame_sorted<'a>(
    strips: &'a [TrailRenderStrip],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &[&str],
    surfaces: &[(&str, &'a engine_model::SurfaceDefinition)],
) -> Result<Frame<'a>, String> {
    let mut scratch = Scratch::default();
    let mut chunks = Vec::new();
    let (statistics, needs_soft_depth) = fill_frame_sorted(
        strips,
        camera,
        aspect,
        hidden_emitters,
        surfaces,
        &mut scratch,
        &mut chunks,
    )?;
    Ok(Frame {
        vertices: scratch.vertices,
        chunks,
        statistics,
        needs_soft_depth,
    })
}

pub(super) fn fill_frame_sorted<'a>(
    strips: &'a [TrailRenderStrip],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &[&str],
    surfaces: &[(&str, &'a engine_model::SurfaceDefinition)],
    scratch: &mut Scratch,
    chunks: &mut Vec<Chunk<'a>>,
) -> Result<(Statistics, bool), String> {
    validate_with_scratch(strips, &mut scratch.order)?;
    let eye = camera.eye();
    let forward = (camera.target - eye).normalize();
    let view_projection = camera.matrix(aspect);
    let view_frustum = view_projection
        .to_cols_array()
        .iter()
        .all(|v| v.is_finite())
        .then(|| super::gpu_bounds::FrustumPlanes::new(view_projection));
    scratch.vertices.clear();
    chunks.clear();
    let mut needs_soft_depth = false;
    let mut statistics = Statistics {
        strips: strips.len(),
        points: strips.iter().map(|strip| strip.points.len()).sum(),
        ..Default::default()
    };
    for strip in strips {
        if hidden_emitters
            .binary_search(&strip.emitter.as_str())
            .is_ok()
        {
            statistics.hidden_strips += 1;
            continue;
        }
        if !strip.points.is_empty() && !strip_is_visible(strip, view_frustum.as_ref()) {
            statistics.culled_strips += 1;
            statistics.culled_segments += strip.points.len().saturating_sub(1);
            continue;
        }
        let strip_surface = surfaces
            .binary_search_by_key(&strip.emitter.as_str(), |(id, _)| *id)
            .ok()
            .map(|index| surfaces[index].1);
        let normal = match strip.dimension {
            TrailDimension::Xy => DVec3::Z,
            TrailDimension::Billboard => -forward.as_dvec3(),
        };
        scratch.segments.clear();
        scratch.segments.extend(strip.points.windows(2).map(|pair| {
            segment(
                DVec3::from_array(pair[0].position.map(f64::from)),
                DVec3::from_array(pair[1].position.map(f64::from)),
                normal,
            )
        }));
        scratch.joins.clear();
        scratch.joins.resize(strip.points.len(), None);
        for index in 1..strip.points.len().saturating_sub(1) {
            if let (Some(before), Some(after)) =
                (scratch.segments[index - 1], scratch.segments[index])
            {
                scratch.joins[index] = joined_offset(before, after, strip.points[index].width);
                if scratch.joins[index].is_none() {
                    statistics.split_joins += 1;
                }
            }
        }
        let prior_count = chunks.len();
        for (index, segment) in scratch.segments.iter().enumerate() {
            let Some(segment) = segment else {
                statistics.degenerate_segments += 1;
                continue;
            };
            let a = &strip.points[index];
            let b = &strip.points[index + 1];
            let offset_a = scratch.joins[index].unwrap_or(segment.side * f64::from(a.width) * 0.5);
            let offset_b =
                scratch.joins[index + 1].unwrap_or(segment.side * f64::from(b.width) * 0.5);
            let left_a = vertex(a, offset_a, 0., strip.soft_distance);
            let right_a = vertex(a, -offset_a, 1., strip.soft_distance);
            let left_b = vertex(b, offset_b, 0., strip.soft_distance);
            let right_b = vertex(b, -offset_b, 1., strip.soft_distance);
            let Some(vertices) = triangulate([left_a, right_a, right_b, left_b], normal) else {
                statistics.degenerate_segments += 1;
                continue;
            };
            if (a.color[3] == 0. && b.color[3] == 0. && strip_surface.is_none())
                || !visible(&vertices, view_projection)
            {
                statistics.culled_segments += 1;
                continue;
            }
            let start = scratch.vertices.len();
            if start.checked_add(6).is_none_or(|end| end > MAX_VERTICES) {
                return Err("Trail geometry exceeds bounded vertex capacity".into());
            }
            needs_soft_depth |= strip.soft_distance > 0.;
            scratch.vertices.extend(vertices);
            let center = (Vec3::from_array(a.position) + Vec3::from_array(b.position)) * 0.5;
            chunks.push(Chunk {
                surface: strip_surface,
                entity: &strip.emitter,
                texture: strip.texture.as_deref(),
                additive: strip.blend == ParticleBlend::Additive,
                layer: strip.layer,
                world_z: center.z,
                depth: (center - eye).dot(forward),
                serial: a.serial as usize,
                dimension: strip.dimension,
                start: start as u32,
                end: scratch.vertices.len() as u32,
            });
        }
        if chunks.len() > prior_count {
            statistics.visible_strips += 1;
        }
    }
    Ok((statistics, needs_soft_depth))
}

#[derive(Clone, Copy, Debug)]
pub(super) enum XyDraw<'a> {
    Quads(sprites::QuadBatch<'a>),
    Trail(Batch<'a>),
}

/// Merge by painter identity before batching. A trail between compatible sprites
/// breaks their batch; neither material nor texture can move it across that draw.
#[cfg(test)]
pub(super) fn xy_draws<'a>(quads: &[sprites::Quad<'a>], chunks: &[Chunk<'a>]) -> Vec<XyDraw<'a>> {
    let mut result = Vec::new();
    fill_xy_draws_merged(quads, chunks, &mut result);
    result
}

pub(super) type XyMergeEntry<'a> = (i32, f32, &'a str, u8, usize, usize);

#[cfg(test)]
pub(super) fn fill_xy_draws_merged<'a>(
    quads: &[sprites::Quad<'a>],
    chunks: &[Chunk<'a>],
    result: &mut Vec<XyDraw<'a>>,
) {
    let mut order = Vec::new();
    fill_xy_draws_merged_with_scratch(quads, chunks, result, &mut order);
}

pub(super) fn fill_xy_draws_merged_with_scratch<'a>(
    quads: &[sprites::Quad<'a>],
    chunks: &[Chunk<'a>],
    result: &mut Vec<XyDraw<'a>>,
    order: &mut Vec<XyMergeEntry<'a>>,
) {
    if !chunks
        .iter()
        .any(|chunk| chunk.dimension == TrailDimension::Xy)
    {
        for (index, quad) in quads.iter().enumerate() {
            if let Some(XyDraw::Quads(last)) = result.last_mut()
                && last.end == index as u32
                && last.texture == quad.texture
                && last.linear == quad.linear
                && last.additive == quad.additive
                && last.surface == quad.surface
                && last.normal_texture == quad.normal_texture
                && last.emissive_texture == quad.emissive_texture
                && last.receiver_material == quad.receiver_material
            {
                last.end += 1;
                continue;
            }
            result.push(XyDraw::Quads(sprites::QuadBatch {
                texture: quad.texture,
                surface: quad.surface,
                normal_texture: quad.normal_texture,
                emissive_texture: quad.emissive_texture,
                receiver_material: quad.receiver_material,
                linear: quad.linear,
                additive: quad.additive,
                start: index as u32,
                end: index as u32 + 1,
            }));
        }
        return;
    }
    order.clear();
    order.reserve(quads.len() + chunks.len());
    order.extend(
        quads
            .iter()
            .enumerate()
            .map(|(index, quad)| (quad.layer, quad.depth, quad.entity, 0u8, quad.index, index)),
    );
    order.extend(
        chunks
            .iter()
            .enumerate()
            .filter(|(_, chunk)| chunk.dimension == TrailDimension::Xy)
            .map(|(index, chunk)| {
                (
                    chunk.layer,
                    chunk.world_z,
                    chunk.entity,
                    1u8,
                    chunk.serial,
                    index,
                )
            }),
    );
    order.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.total_cmp(&b.1))
            .then_with(|| a.2.cmp(b.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.cmp(&b.4))
    });
    for &(_, _, _, kind, _, index) in order.iter() {
        if kind == 1 {
            let chunk = &chunks[index];
            if let Some(XyDraw::Trail(last)) = result.last_mut()
                && last.append(chunk)
            {
                continue;
            }
            result.push(XyDraw::Trail(Batch::new(chunk)));
            continue;
        }
        let quad = &quads[index];
        if let Some(XyDraw::Quads(last)) = result.last_mut()
            && last.end == index as u32
            && last.texture == quad.texture
            && last.linear == quad.linear
            && last.additive == quad.additive
            && last.surface == quad.surface
            && last.normal_texture == quad.normal_texture
            && last.emissive_texture == quad.emissive_texture
            && last.receiver_material == quad.receiver_material
        {
            last.end += 1;
            continue;
        }
        result.push(XyDraw::Quads(sprites::QuadBatch {
            texture: quad.texture,
            surface: quad.surface,
            normal_texture: quad.normal_texture,
            emissive_texture: quad.emissive_texture,
            receiver_material: quad.receiver_material,
            linear: quad.linear,
            additive: quad.additive,
            start: index as u32,
            end: index as u32 + 1,
        }));
    }
}
