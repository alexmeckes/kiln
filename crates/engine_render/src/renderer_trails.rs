//! Immutable ribbon extrusion. Fixed clocks, samples and strip breaks belong to features.
use super::{camera::Camera, sprites};
use engine_features::{ParticleBlend, TrailDimension, TrailRenderPoint, TrailRenderStrip};
use glam::{DVec3, Mat4, Vec3};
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
    pub culled_segments: usize,
    pub degenerate_segments: usize,
    pub split_joins: usize,
}

pub(super) struct Frame<'a> {
    pub vertices: Vec<Vertex>,
    pub chunks: Vec<Chunk<'a>>,
    pub statistics: Statistics,
    pub needs_soft_depth: bool,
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

#[derive(Default)]
struct HistoryBudget {
    points: usize,
    last_serial: Option<u32>,
}

/// Detached previews receive the same complete bounds as live presentation. Check
/// hidden sources too: hiding an invalid owner must not bypass raw admission.
fn validate(strips: &[TrailRenderStrip]) -> Result<(), String> {
    if strips.len() > MAX_POINTS {
        return Err("Trail presentation exceeds 4096 strip records".into());
    }
    let mut owners: BTreeMap<(&str, Option<u32>), HistoryBudget> = BTreeMap::new();
    let mut standalone = BTreeSet::new();
    let mut particle_owners: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
    let mut keys = BTreeSet::new();
    let mut total = 0usize;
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
            || !keys.insert((
                strip.emitter.as_str(),
                strip.particle_serial,
                strip.strip_serial,
            ))
        {
            return Err(
                "Trail presentation has invalid identity, texture, layer or duplicate strip".into(),
            );
        }
        if let Some(serial) = strip.particle_serial {
            particle_owners
                .entry(&strip.emitter)
                .or_default()
                .insert(serial);
        } else {
            standalone.insert(strip.emitter.as_str());
        }
        let owner = owners
            .entry((&strip.emitter, strip.particle_serial))
            .or_default();
        owner.points = owner
            .points
            .checked_add(strip.points.len())
            .ok_or("Trail point count overflow")?;
        total = total
            .checked_add(strip.points.len())
            .ok_or("Trail point count overflow")?;
        let owner_limit = if strip.particle_serial.is_some() {
            64
        } else {
            MAX_POINTS_PER_EMITTER
        };
        if owner.points > owner_limit || total > MAX_POINTS {
            return Err("Trail presentation exceeds per-history point bounds or 4096 total".into());
        }
        let mut prior_u = 0.;
        for point in &strip.points {
            if point.serial < strip.strip_serial
                || owner
                    .last_serial
                    .is_some_and(|serial| point.serial <= serial)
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
                    "Trail presentation has invalid point serial, geometry, color or UV".into(),
                );
            }
            owner.last_serial = Some(point.serial);
            prior_u = point.u;
        }
    }
    if standalone.len() > MAX_EMITTERS
        || particle_owners.len() > 64
        || particle_owners
            .values()
            .any(|histories| histories.len() > 256)
    {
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

fn visible(vertices: &[Vertex], matrix: Mat4) -> bool {
    let points: Vec<_> = vertices
        .iter()
        .map(|v| matrix * Vec3::from_array(v.position).extend(1.))
        .collect();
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

pub(super) fn frame_sorted<'a>(
    strips: &'a [TrailRenderStrip],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &[&str],
    surfaces: &[(&str, &'a engine_model::SurfaceDefinition)],
) -> Result<Frame<'a>, String> {
    validate(strips)?;
    let eye = camera.eye();
    let forward = (camera.target - eye).normalize();
    let view_projection = camera.matrix(aspect);
    let mut result = Frame {
        vertices: Vec::new(),
        needs_soft_depth: false,
        chunks: Vec::new(),
        statistics: Statistics {
            strips: strips.len(),
            points: strips.iter().map(|strip| strip.points.len()).sum(),
            ..Default::default()
        },
    };
    for strip in strips {
        if hidden_emitters
            .binary_search(&strip.emitter.as_str())
            .is_ok()
        {
            result.statistics.hidden_strips += 1;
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
        let segments: Vec<_> = strip
            .points
            .windows(2)
            .map(|pair| {
                segment(
                    DVec3::from_array(pair[0].position.map(f64::from)),
                    DVec3::from_array(pair[1].position.map(f64::from)),
                    normal,
                )
            })
            .collect();
        let mut joins = vec![None; strip.points.len()];
        for index in 1..strip.points.len().saturating_sub(1) {
            if let (Some(before), Some(after)) = (segments[index - 1], segments[index]) {
                joins[index] = joined_offset(before, after, strip.points[index].width);
                if joins[index].is_none() {
                    result.statistics.split_joins += 1;
                }
            }
        }
        let prior_count = result.chunks.len();
        for (index, segment) in segments.iter().enumerate() {
            let Some(segment) = segment else {
                result.statistics.degenerate_segments += 1;
                continue;
            };
            let a = &strip.points[index];
            let b = &strip.points[index + 1];
            let offset_a = joins[index].unwrap_or(segment.side * f64::from(a.width) * 0.5);
            let offset_b = joins[index + 1].unwrap_or(segment.side * f64::from(b.width) * 0.5);
            let left_a = vertex(a, offset_a, 0., strip.soft_distance);
            let right_a = vertex(a, -offset_a, 1., strip.soft_distance);
            let left_b = vertex(b, offset_b, 0., strip.soft_distance);
            let right_b = vertex(b, -offset_b, 1., strip.soft_distance);
            let Some(vertices) = triangulate([left_a, right_a, right_b, left_b], normal) else {
                result.statistics.degenerate_segments += 1;
                continue;
            };
            if (a.color[3] == 0. && b.color[3] == 0. && strip_surface.is_none())
                || !visible(&vertices, view_projection)
            {
                result.statistics.culled_segments += 1;
                continue;
            }
            let start = result.vertices.len();
            if start.checked_add(6).is_none_or(|end| end > MAX_VERTICES) {
                return Err("Trail geometry exceeds bounded vertex capacity".into());
            }
            result.needs_soft_depth |= strip.soft_distance > 0.;
            result.vertices.extend(vertices);
            let center = (Vec3::from_array(a.position) + Vec3::from_array(b.position)) * 0.5;
            result.chunks.push(Chunk {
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
                end: result.vertices.len() as u32,
            });
        }
        if result.chunks.len() > prior_count {
            result.statistics.visible_strips += 1;
        }
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug)]
pub(super) enum XyDraw<'a> {
    Quads(sprites::QuadBatch<'a>),
    Trail(Batch<'a>),
}

/// Merge by painter identity before batching. A trail between compatible sprites
/// breaks their batch; neither material nor texture can move it across that draw.
pub(super) fn xy_draws<'a>(quads: &[sprites::Quad<'a>], chunks: &[Chunk<'a>]) -> Vec<XyDraw<'a>> {
    if !chunks
        .iter()
        .any(|chunk| chunk.dimension == TrailDimension::Xy)
    {
        return sprites::batches(quads)
            .into_iter()
            .map(XyDraw::Quads)
            .collect();
    }
    let mut order: Vec<_> = quads
        .iter()
        .enumerate()
        .map(|(index, quad)| (quad.layer, quad.depth, quad.entity, 0u8, quad.index, index))
        .collect();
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
    let mut result = Vec::new();
    for (_, _, _, kind, _, index) in order {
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
        {
            last.end += 1;
            continue;
        }
        result.push(XyDraw::Quads(sprites::QuadBatch {
            texture: quad.texture,
            surface: quad.surface,
            normal_texture: quad.normal_texture,
            linear: quad.linear,
            additive: quad.additive,
            start: index as u32,
            end: index as u32 + 1,
        }));
    }
    result
}
