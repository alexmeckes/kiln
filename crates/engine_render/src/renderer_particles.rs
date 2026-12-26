//! Read-only particle quad assembly, frustum admission and shared transparent ordering.
//! Runtime clocks, particle budgets and random state remain in engine_features.
use super::{camera::Camera, sprites};
use engine_features::{ParticleBlend, ParticleDimension, ParticleRenderInstance};
use glam::{Mat4, Vec3, Vec4};
#[cfg(test)]
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct ParticleQuad<'a> {
    pub depth: f32,
    pub quad: sprites::Quad<'a>,
}

#[derive(Default)]
pub(super) struct ParticleChunk<'a> {
    pub xy: Vec<sprites::Quad<'a>>,
    pub billboards: Vec<ParticleQuad<'a>>,
    pub culled: usize,
    pub frustum_culled: usize,
    pub hidden: usize,
    pub error: Option<String>,
}

pub(super) struct Frame<'a> {
    pub xy: Vec<sprites::Quad<'a>>,
    pub billboards: Vec<ParticleQuad<'a>>,
    pub chunks: Vec<ParticleChunk<'a>>,
    pub culled: usize,
    pub frustum_culled: usize,
    pub hidden: usize,
}

const PARALLEL_PARTICLE_THRESHOLD: usize = 512;
const PARALLEL_PARTICLE_MIN_CHUNK: usize = 128;

/// Conservative world-space AABB enclosing a billboard or XY particle quad,
/// including rotated quads and velocity-stretched billboards. Returns `None`
/// on non-finite inputs so invalid/degenerate transforms are never culled.
#[inline]
fn world_aabb_with_speed(
    particle: &ParticleRenderInstance,
    precomputed_speed: Option<f32>,
) -> Option<(Vec3, Vec3)> {
    let position = Vec3::from_array(particle.position);
    if !position.is_finite() || !particle.size.is_finite() || particle.size < 0.0 {
        return None;
    }
    let mut max_dim = particle.size;
    if let Some(style) = &particle.billboard {
        if !style.aspect_ratio.is_finite()
            || !style.stretch_seconds.is_finite()
            || !style.max_length.is_finite()
            || style.aspect_ratio < 0.0
            || style.stretch_seconds < 0.0
            || style.max_length < 0.0
        {
            return None;
        }
        let width = particle.size * style.aspect_ratio;
        let height = if let Some(speed) = precomputed_speed {
            (particle.size + speed * style.stretch_seconds).min(style.max_length)
        } else if let Some(vel) = particle.velocity {
            let v = Vec3::from_array(vel);
            if !v.is_finite() {
                return None;
            }
            (particle.size + v.length() * style.stretch_seconds).min(style.max_length)
        } else {
            style.max_length.max(particle.size)
        };
        max_dim = max_dim.max(width).max(height);
    }
    // 0.75 * max_dim strictly exceeds sqrt(2)/2 * max_dim (~0.7071), enclosing any rotation.
    let radius = max_dim * 0.75;
    if !radius.is_finite() {
        return None;
    }
    let ext = Vec3::splat(radius);
    let min = position - ext;
    let max = position + ext;
    (min.is_finite() && max.is_finite()).then_some((min, max))
}

/// Conservative frustum classification for a particle instance. Always returns
/// `FrustumContainment::Intersecting` when `frustum` is `None` or bounds are non-finite.
#[inline]
pub(super) fn classify_visibility(
    particle: &ParticleRenderInstance,
    precomputed_speed: Option<f32>,
    frustum: Option<&super::gpu_bounds::FrustumPlanes>,
) -> super::gpu_bounds::FrustumContainment {
    let Some(frustum) = frustum else {
        return super::gpu_bounds::FrustumContainment::Intersecting;
    };
    let Some((min, max)) = world_aabb_with_speed(particle, precomputed_speed) else {
        return super::gpu_bounds::FrustumContainment::Intersecting;
    };
    frustum.classify_aabb(min, max)
}

/// Conservative frustum test for a particle instance. Always returns `true`
/// when `frustum` is `None` or when the particle's world bounds are non-finite.
#[cfg(test)]
pub(super) fn is_visible(
    particle: &ParticleRenderInstance,
    frustum: Option<&super::gpu_bounds::FrustumPlanes>,
) -> bool {
    classify_visibility(particle, None, frustum) != super::gpu_bounds::FrustumContainment::Outside
}

/// A quad is culled only if all four vertices lie outside a common homogeneous
/// clip plane. Checking only its center would incorrectly drop large edge effects.
fn visible(model: Mat4, view_projection: Mat4) -> bool {
    let cx = view_projection * model.x_axis;
    let cy = view_projection * model.y_axis;
    let cw = view_projection * model.w_axis;
    let points = [cw, cw + cx, cw + cx + cy, cw + cy];
    !points.iter().all(|p| p.x < -p.w)
        && !points.iter().all(|p| p.x > p.w)
        && !points.iter().all(|p| p.y < -p.w)
        && !points.iter().all(|p| p.y > p.w)
        && !points.iter().all(|p| p.z < 0.)
        && !points.iter().all(|p| p.z > p.w)
}

/// Validate billboard parameters and velocity independently of culling.
fn validate_billboard(particle: &ParticleRenderInstance) -> Result<Option<Vec3>, String> {
    let Some(style) = &particle.billboard else {
        return Ok(None);
    };
    style.validate(particle.size)?;
    let velocity = Vec3::from_array(particle.velocity.ok_or("Missing particle velocity")?);
    if !velocity.is_finite() || velocity.abs().max_element() > 10_000_000. {
        return Err("Invalid particle velocity".into());
    }
    Ok(Some(velocity))
}

/// +Y follows projected velocity; the authored angle is applied afterward.
/// No camera observation or velocity projection is written back to a save.
fn billboard_axes(
    particle: &ParticleRenderInstance,
    velocity: Option<Vec3>,
    speed: f32,
    mut bx: Vec4,
    mut by: Vec4,
) -> (Vec4, Vec4, f32, f32) {
    let (Some(style), Some(velocity)) = (&particle.billboard, velocity) else {
        return (bx, by, particle.size, particle.size);
    };
    let speed_squared = velocity.length_squared();
    if style.velocity_aligned {
        let x = velocity.dot(bx.truncate());
        let y = velocity.dot(by.truncate());
        let projected = x * x + y * y;
        // Relative threshold avoids unstable normalization for camera-parallel
        // travel, with an absolute floor for stationary/subnormal particles.
        if projected > 1e-12 * speed_squared.max(1.) {
            let inverse = 1. / projected.sqrt();
            let (rx, ry) = (
                bx * (y * inverse) + by * (-x * inverse),
                bx * (x * inverse) + by * (y * inverse),
            );
            bx = rx;
            by = ry;
        }
    }
    let height = (particle.size + speed * style.stretch_seconds).min(style.max_length);
    (bx, by, particle.size * style.aspect_ratio, height)
}

#[cfg(test)]
pub(super) fn frame<'a>(
    particles: &'a [ParticleRenderInstance],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &BTreeSet<&str>,
    surfaces: &BTreeMap<&str, &'a engine_model::SurfaceDefinition>,
) -> Result<Frame<'a>, String> {
    let hidden: Vec<&str> = hidden_emitters.iter().copied().collect();
    let surface_list: Vec<(&str, &'a engine_model::SurfaceDefinition)> =
        surfaces.iter().map(|(&k, &v)| (k, v)).collect();
    let mut result = Frame {
        xy: Vec::new(),
        billboards: Vec::new(),
        chunks: Vec::new(),
        culled: 0,
        frustum_culled: 0,
        hidden: 0,
    };
    fill_frame(
        particles,
        camera,
        aspect,
        &hidden,
        &surface_list,
        &mut result,
    )?;
    Ok(result)
}

#[derive(Clone, Copy)]
struct FrameBasis {
    eye: Vec3,
    forward: Vec3,
    view_projection: Mat4,
    view_frustum: Option<super::gpu_bounds::FrustumPlanes>,
    billboard_x: Vec4,
    billboard_y: Vec4,
    billboard_z: Vec4,
}

impl FrameBasis {
    fn new(
        camera: &Camera,
        aspect: f32,
        precomputed: Option<(Mat4, Option<super::gpu_bounds::FrustumPlanes>)>,
    ) -> Self {
        let eye = camera.eye();
        let (view_projection, view_frustum) = match precomputed {
            Some(pair) => pair,
            None => {
                let vp = camera.matrix(aspect);
                let frustum = vp
                    .to_cols_array()
                    .iter()
                    .all(|v| v.is_finite())
                    .then(|| super::gpu_bounds::FrustumPlanes::new(vp));
                (vp, frustum)
            }
        };
        let forward = (camera.target - eye).normalize();
        let right = forward.cross(Vec3::Y).normalize();
        let up = right.cross(forward).normalize();
        Self {
            eye,
            forward,
            view_projection,
            view_frustum,
            billboard_x: right.extend(0.),
            billboard_y: up.extend(0.),
            billboard_z: (-forward).extend(0.),
        }
    }
}

#[derive(Clone, Copy)]
struct ParticleFilter<'f, 'a> {
    hidden_emitters: &'f [&'f str],
    surfaces: &'f [(&'f str, &'a engine_model::SurfaceDefinition)],
}

struct ParticleSliceOut<'a, 'b> {
    xy: &'b mut Vec<sprites::Quad<'a>>,
    billboards: &'b mut Vec<ParticleQuad<'a>>,
    culled: &'b mut usize,
    frustum_culled: &'b mut usize,
    hidden: &'b mut usize,
}

#[derive(Clone, Copy)]
pub(super) struct ParticleView<'a> {
    pub(super) camera: &'a Camera,
    pub(super) aspect: f32,
    pub(super) precomputed: Option<(Mat4, Option<super::gpu_bounds::FrustumPlanes>)>,
}

fn process_particle_slice<'a>(
    particles: &'a [ParticleRenderInstance],
    basis: &FrameBasis,
    filter: ParticleFilter<'_, 'a>,
    out: ParticleSliceOut<'a, '_>,
) -> Result<(), String> {
    let ParticleFilter {
        hidden_emitters,
        surfaces,
    } = filter;
    let ParticleSliceOut {
        xy: xy_out,
        billboards: billboards_out,
        culled: culled_out,
        frustum_culled: frustum_culled_out,
        hidden: hidden_out,
    } = out;
    // Particles from the same emitter are typically contiguous; cache emitter
    // lookups and validated texture IDs across consecutive instances.
    let mut cached_emitter: Option<(&str, bool, Option<&'a engine_model::SurfaceDefinition>)> =
        None;
    let mut cached_valid_texture: Option<&str> = None;
    for particle in particles {
        // Match the emitter's own Presentation.active flag, exactly like sprite
        // and mesh rendering. This hides output without pausing its simulation.
        let emitter = particle.emitter.as_str();
        let (is_hidden, surface) = match cached_emitter {
            Some((prev, is_hidden, surface)) if prev == emitter => (is_hidden, surface),
            _ => {
                let is_hidden = hidden_emitters.binary_search(&emitter).is_ok();
                let surface = if is_hidden {
                    None
                } else {
                    surfaces
                        .binary_search_by_key(&emitter, |(id, _)| *id)
                        .ok()
                        .map(|index| surfaces[index].1)
                };
                cached_emitter = Some((emitter, is_hidden, surface));
                (is_hidden, surface)
            }
        };
        if is_hidden {
            *hidden_out += 1;
            continue;
        }
        if surface.is_some() && particle.mesh.is_some() {
            return Err("Mesh particle surface programs are unsupported".into());
        }
        let invalid_texture = match particle.texture.as_deref() {
            None => false,
            Some(id) if cached_valid_texture == Some(id) => false,
            Some(id) => {
                let valid = id.len() == 64
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
                if valid {
                    cached_valid_texture = Some(id);
                    false
                } else {
                    true
                }
            }
        };
        let position = Vec3::from_array(particle.position);
        if !particle.soft_distance.is_finite()
            || !(0. ..=100.).contains(&particle.soft_distance)
            || (particle.soft_distance > 0. && particle.dimension != ParticleDimension::Billboard)
            || particle.mesh.as_ref().is_some_and(|id| {
                id.len() != 64
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    || particle.texture.is_some()
                    || particle.soft_distance != 0.
                    || particle.blend != ParticleBlend::Alpha
            })
            || !position.is_finite()
            || position.abs().max_element() > 10_000_000.
            || !particle.size.is_finite()
            || !(0. ..=100.).contains(&particle.size)
            || !particle.rotation.is_finite()
            || !particle.color.iter().enumerate().all(|(index, channel)| {
                channel.is_finite() && (0. ..=if index == 3 { 1. } else { 64. }).contains(channel)
            })
            || !particle
                .uv_rect
                .iter()
                .all(|channel| channel.is_finite() && (0. ..=1.).contains(channel))
            || particle.uv_rect[0] >= particle.uv_rect[2]
            || particle.uv_rect[1] >= particle.uv_rect[3]
            || invalid_texture
        {
            return Err("Particle presentation contains invalid geometry or color".into());
        }
        if particle.billboard.is_some() != particle.velocity.is_some() {
            return Err(
                "Particle billboard geometry requires paired instantaneous velocity".into(),
            );
        }
        if particle.mesh.is_some() {
            if particle.billboard.is_some() {
                return Err("Mesh particles cannot use billboard geometry".into());
            }
            continue;
        }
        let velocity = validate_billboard(particle)?;
        if particle.size == 0. || (particle.color[3] <= 0. && surface.is_none()) {
            *culled_out += 1;
            continue;
        }
        let speed = velocity.map_or(0.0, Vec3::length);
        let containment = classify_visibility(
            particle,
            velocity.map(|_| speed),
            basis.view_frustum.as_ref(),
        );
        if containment == super::gpu_bounds::FrustumContainment::Outside {
            *culled_out += 1;
            *frustum_culled_out += 1;
            continue;
        }
        let (bx, by, bz) = match particle.dimension {
            ParticleDimension::Xy => (Vec4::X, Vec4::Y, Vec4::Z),
            ParticleDimension::Billboard => {
                (basis.billboard_x, basis.billboard_y, basis.billboard_z)
            }
        };
        let (bx, by, width, height) = billboard_axes(particle, velocity, speed, bx, by);
        let (x_axis, y_axis) = if particle.rotation == 0. {
            (bx * width, by * height)
        } else {
            let (sin, cos) = particle.rotation.sin_cos();
            (
                (bx * cos + by * sin) * width,
                (by * cos - bx * sin) * height,
            )
        };
        let w_axis = position.extend(1.) - 0.5 * (x_axis + y_axis);
        let model = Mat4::from_cols(x_axis, y_axis, bz, w_axis);
        if containment != super::gpu_bounds::FrustumContainment::Inside
            && !visible(model, basis.view_projection)
        {
            *culled_out += 1;
            *frustum_culled_out += 1;
            continue;
        }
        let quad = sprites::Quad {
            surface,
            normal_texture: None,
            entity: &particle.emitter,
            texture: particle.texture.as_deref(),
            emissive_texture: None,
            receiver_material: sprites::SpriteReceiverMaterial::default(),
            additive: particle.blend == ParticleBlend::Additive,
            linear: true,
            layer: particle.layer,
            depth: particle.position[2],
            index: particle.serial as usize,
            instance: sprites::Instance {
                triangle_uv01: [0.; 4],
                triangle_uv2: [0.; 4],
                pixel: [0.; 4],
                model: model.to_cols_array_2d(),
                uv_rect: particle.uv_rect,
                tint: particle.color,
                lighting: [0., 0., 0., -particle.soft_distance],
            },
        };
        match particle.dimension {
            ParticleDimension::Xy => xy_out.push(quad),
            ParticleDimension::Billboard => billboards_out.push(ParticleQuad {
                depth: (position - basis.eye).dot(basis.forward),
                quad,
            }),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn fill_frame<'a>(
    particles: &'a [ParticleRenderInstance],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &[&str],
    surfaces: &[(&str, &'a engine_model::SurfaceDefinition)],
    result: &mut Frame<'a>,
) -> Result<(), String> {
    fill_frame_impl(
        particles,
        ParticleView {
            camera,
            aspect,
            precomputed: None,
        },
        hidden_emitters,
        surfaces,
        result,
        true,
    )
}

pub(super) fn fill_frame_with_view<'a>(
    particles: &'a [ParticleRenderInstance],
    view: ParticleView<'_>,
    hidden_emitters: &[&str],
    surfaces: &[(&str, &'a engine_model::SurfaceDefinition)],
    result: &mut Frame<'a>,
) -> Result<(), String> {
    fill_frame_impl(particles, view, hidden_emitters, surfaces, result, true)
}

fn fill_frame_impl<'a>(
    particles: &'a [ParticleRenderInstance],
    view: ParticleView<'_>,
    hidden_emitters: &[&str],
    surfaces: &[(&str, &'a engine_model::SurfaceDefinition)],
    result: &mut Frame<'a>,
    allow_parallel: bool,
) -> Result<(), String> {
    let ParticleView {
        camera,
        aspect,
        precomputed: precomputed_view,
    } = view;
    #[cfg(feature = "allocation-tracing")]
    let _preparation = crate::allocation_probe::PreparationScope::new(1);
    if particles.len() > engine_features::MAX_WORLD_PARTICLES as usize {
        return Err("Particle presentation exceeds 8192 live particles".into());
    }
    debug_assert!(result.xy.is_empty() && result.billboards.is_empty());
    let basis = FrameBasis::new(camera, aspect, precomputed_view);
    let worker_count = crate::parallel::worker_count();
    if allow_parallel && worker_count > 1 && particles.len() >= PARALLEL_PARTICLE_THRESHOLD {
        let num_chunks = worker_count
            .min(particles.len() / PARALLEL_PARTICLE_MIN_CHUNK)
            .max(1);
        if result.chunks.len() < num_chunks {
            result
                .chunks
                .resize_with(num_chunks, ParticleChunk::default);
        }
        let base_chunk = particles.len() / num_chunks;
        let remainder = particles.len() % num_chunks;
        crate::parallel::for_each_chunk_mut(
            &mut result.chunks[..num_chunks],
            1,
            |offset, slots| {
                for (local_i, chunk) in slots.iter_mut().enumerate() {
                    let chunk_idx = offset + local_i;
                    let start = chunk_idx * base_chunk + chunk_idx.min(remainder);
                    let len = base_chunk + usize::from(chunk_idx < remainder);
                    let end = start + len;
                    chunk.xy.clear();
                    chunk.billboards.clear();
                    chunk.culled = 0;
                    chunk.frustum_culled = 0;
                    chunk.hidden = 0;
                    chunk.error = process_particle_slice(
                        &particles[start..end],
                        &basis,
                        ParticleFilter {
                            hidden_emitters,
                            surfaces,
                        },
                        ParticleSliceOut {
                            xy: &mut chunk.xy,
                            billboards: &mut chunk.billboards,
                            culled: &mut chunk.culled,
                            frustum_culled: &mut chunk.frustum_culled,
                            hidden: &mut chunk.hidden,
                        },
                    )
                    .err();
                }
            },
        );
        // Surface the exact first error in ascending particle index order.
        for chunk in &mut result.chunks[..num_chunks] {
            if let Some(err) = chunk.error.take() {
                for slot in &mut result.chunks[..num_chunks] {
                    slot.xy.clear();
                    slot.billboards.clear();
                    slot.error = None;
                }
                return Err(err);
            }
        }
        let total_xy: usize = result.chunks[..num_chunks].iter().map(|c| c.xy.len()).sum();
        let total_billboards: usize = result.chunks[..num_chunks]
            .iter()
            .map(|c| c.billboards.len())
            .sum();
        result.xy.reserve(total_xy);
        result.billboards.reserve(total_billboards);
        for chunk in &mut result.chunks[..num_chunks] {
            result.culled += chunk.culled;
            result.frustum_culled += chunk.frustum_culled;
            result.hidden += chunk.hidden;
            result.xy.append(&mut chunk.xy);
            result.billboards.append(&mut chunk.billboards);
        }
        return Ok(());
    }
    process_particle_slice(
        particles,
        &basis,
        ParticleFilter {
            hidden_emitters,
            surfaces,
        },
        ParticleSliceOut {
            xy: &mut result.xy,
            billboards: &mut result.billboards,
            culled: &mut result.culled,
            frustum_culled: &mut result.frustum_culled,
            hidden: &mut result.hidden,
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransparentItem {
    Mesh(usize),
    Particle(usize),
    Trail(usize),
}

/// Both mesh primitive centers and particle centers use the same camera view
/// depth, then stable entity/primitive identity. No material or blend regrouping
/// may reorder this stream. Center sorting cannot solve intersecting triangles.
pub(super) struct TransparentEntry<'a> {
    pub depth: f32,
    pub entity: &'a str,
    pub index: usize,
    pub item: TransparentItem,
}

#[inline]
fn transparent_cmp(a: &TransparentEntry<'_>, b: &TransparentEntry<'_>) -> std::cmp::Ordering {
    b.depth
        .total_cmp(&a.depth)
        .then_with(|| a.entity.cmp(b.entity))
        .then_with(|| transparent_kind(a.item).cmp(&transparent_kind(b.item)))
        .then_with(|| a.index.cmp(&b.index))
}

#[cfg(test)]
pub(super) fn sort_transparent(entries: &mut [TransparentEntry<'_>]) {
    let mut order = Vec::new();
    sort_transparent_with_scratch(entries, &mut order);
}

pub(super) fn sort_transparent_with_scratch(
    entries: &mut [TransparentEntry<'_>],
    order: &mut Vec<u32>,
) {
    #[cfg(feature = "allocation-tracing")]
    let _preparation = crate::allocation_probe::PreparationScope::new(3);
    #[cfg(feature = "allocation-tracing")]
    let mut comparisons = 0;
    let already_sorted = entries.windows(2).all(|pair| {
        #[cfg(feature = "allocation-tracing")]
        {
            comparisons += 1;
        }
        !transparent_cmp(&pair[0], &pair[1]).is_gt()
    });
    if !already_sorted {
        if entries.len() <= 64 {
            for i in 1..entries.len() {
                let mut j = i;
                while j > 0 {
                    #[cfg(feature = "allocation-tracing")]
                    {
                        comparisons += 1;
                    }
                    if transparent_cmp(&entries[j - 1], &entries[j]).is_gt() {
                        entries.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
        } else {
            // Sort compact 4-byte indices with `sort_unstable_by` + original-index
            // tie-breaker (zero heap allocations, strictly stable), then permute in place.
            order.clear();
            order.reserve(entries.len());
            order.extend(0..entries.len() as u32);
            order.sort_unstable_by(|&ia, &ib| {
                #[cfg(feature = "allocation-tracing")]
                {
                    comparisons += 1;
                }
                transparent_cmp(&entries[ia as usize], &entries[ib as usize])
                    .then_with(|| ia.cmp(&ib))
            });
            for start in 0..order.len() {
                let mut current = start;
                while order[current] as usize != start {
                    let next = order[current] as usize;
                    entries.swap(current, next);
                    order[current] = current as u32;
                    current = next;
                }
                order[current] = current as u32;
            }
        }
    }
    #[cfg(feature = "allocation-tracing")]
    crate::allocation_probe::record_sort(1, entries.len(), comparisons);
}

fn transparent_kind(item: TransparentItem) -> u8 {
    match item {
        TransparentItem::Mesh(_) => 0,
        TransparentItem::Particle(_) => 1,
        TransparentItem::Trail(_) => 2,
    }
}

/// Synthetic mesh presentation never enters the world, picking or checkpoints.
#[cfg(test)]
pub(super) fn meshes(
    particles: &[ParticleRenderInstance],
    hidden: &BTreeSet<&str>,
) -> Result<Vec<engine_core::RenderEntity>, String> {
    let hidden: Vec<&str> = hidden.iter().copied().collect();
    meshes_sorted(particles, &hidden)
}

#[cfg(test)]
pub(super) fn meshes_sorted(
    particles: &[ParticleRenderInstance],
    hidden: &[&str],
) -> Result<Vec<engine_core::RenderEntity>, String> {
    let mut out = Vec::new();
    fill_meshes_sorted_into(particles, hidden, &mut out)?;
    Ok(out)
}

pub(super) fn fill_meshes_sorted_into(
    particles: &[ParticleRenderInstance],
    hidden: &[&str],
    out: &mut Vec<engine_core::RenderEntity>,
) -> Result<(), String> {
    out.clear();
    if particles.iter().filter(|p| p.mesh.is_some()).count() > 256 {
        return Err("At most 256 mesh particles per frame".into());
    }
    out.extend(
        particles
            .iter()
            .filter(|p| {
                p.mesh.is_some()
                    && hidden.binary_search(&p.emitter.as_str()).is_err()
                    && p.size > 0.
                    && p.color[3] > 0.
            })
            .map(|particle| {
                let rgb = [particle.color[0], particle.color[1], particle.color[2]];
                // Mesh reflectance stays in its material bounds. HDR excess is
                // unlit emission; legacy <=1 colors keep exactly their old material.
                let color = rgb.map(|channel| channel.min(1.));
                let emissive = rgb.map(|channel| (channel - 1.).max(0.));
                engine_core::RenderEntity {
                    id: format!("{}:particle:{}", particle.emitter, particle.serial),
                    label: "Mesh particle".into(),
                    kind: "mesh".into(),
                    translation: particle.position,
                    rotation: glam::Quat::from_rotation_z(particle.rotation).to_array(),
                    scale: [particle.size; 3],
                    color,
                    role: "particle".into(),
                    active: true,
                    mesh_id: particle.mesh.clone(),
                    procedural_mesh: None,
                    instance_set: None,
                    instance_burst: None,
                    vat_crowd: None,
                    gpu_particle_emitter: None,
                    gpu_particle_state: None,
                    terrain: None,
                    environment_lighting: None,
                    reflection_probe: None,
                    lightmap: None,
                    debug_draw: None,
                    decal: None,
                    mesh_node: None,
                    skin: None,
                    sprite_skin: None,
                    morph_weights: None,
                    roughness: 0.65,
                    metallic: 0.,
                    material_override: true,
                    color_texture: None,
                    material_features: Some(Box::new(engine_model::MaterialFeatures {
                        opacity: particle.color[3],
                        emissive,
                        alpha_mode: engine_model::AlphaMode::Blend,
                        ..Default::default()
                    })),
                    surface: None,
                    render_pipeline: None,
                    view_texture: None,
                    light: None,
                    light2d: None,
                    light2d_environment: None,
                    light2d_receiver: None,
                    light2d_occluder: None,
                    lod: None,
                    mesh_lod: None,
                    pixel_snap: None,
                    dither_fade: None,
                    world_matrix: None,
                    sprite: None,
                    tilemap: None,
                    camera2d: None,
                }
            }),
    );
    Ok(())
}

/// 48-byte GPU vertex instance for CPU-simulated and auto-offloaded particles.
///
/// Emitted straight from `ParticlePool::cohorts` without intermediate 176-byte
/// `ParticleRenderInstance` or 160-byte `sprites::Instance` conversions and
/// with zero per-particle `String` clones.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native", test),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct CompactParticleGpu {
    pub position_width: [f32; 4],
    pub color: [f32; 4],
    pub height_angle: [f32; 2],
    pub uv_rect_packed: [u16; 4],
}

const _: () = assert!(std::mem::size_of::<CompactParticleGpu>() == 48);

impl CompactParticleGpu {
    #[inline]
    pub(super) fn from_compact(src: &engine_features::CompactParticleInstance) -> Self {
        Self {
            position_width: src.position_width,
            color: src.color,
            height_angle: src.height_angle,
            uv_rect_packed: src.uv_rect_packed,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct CompactDrawBatch {
    pub texture: Option<String>,
    pub soft_distance: f32,
    pub additive: bool,
    pub start: u32,
    pub end: u32,
}

#[derive(Default)]
pub(super) struct CompactFrameBuffer {
    pub billboard_instances: Vec<CompactParticleGpu>,
    pub billboard_batches: Vec<CompactDrawBatch>,
    pub xy_instances: Vec<CompactParticleGpu>,
    pub xy_batches: Vec<CompactDrawBatch>,
    sort_order: Vec<usize>,
    pub frustum_culled: usize,
}

impl CompactFrameBuffer {
    pub(super) fn clear(&mut self) {
        self.billboard_instances.clear();
        self.billboard_batches.clear();
        self.xy_instances.clear();
        self.xy_batches.clear();
        self.sort_order.clear();
        self.frustum_culled = 0;
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.billboard_batches.is_empty() && self.xy_batches.is_empty()
    }
}

#[inline]
fn compact_visible_in_frustum(
    inst: &engine_features::CompactParticleInstance,
    frustum: &super::gpu_bounds::FrustumPlanes,
) -> bool {
    let pos = Vec3::new(
        inst.position_width[0],
        inst.position_width[1],
        inst.position_width[2],
    );
    let max_dim = inst.position_width[3].max(inst.height_angle[0]);
    let radius = max_dim * 0.75;
    if !pos.is_finite() || !radius.is_finite() || radius < 0.0 {
        return true;
    }
    let ext = Vec3::splat(radius);
    frustum.intersects_aabb(pos - ext, pos + ext)
}

/// Assemble frustum-culled, depth/layer-sorted 48-byte GPU particle instances
/// and merged draw batches directly from `ParticleFrameScratch` with zero
/// per-particle `String` clones and zero intermediate 176B/160B Vecs.
pub(super) fn assemble_compact_frame(
    scratch: &engine_features::ParticleFrameScratch,
    camera: &Camera,
    frustum: Option<&super::gpu_bounds::FrustumPlanes>,
    out: &mut CompactFrameBuffer,
) {
    out.clear();
    let eye = camera.eye();
    let forward = (camera.target - eye).normalize();

    if !scratch.compact_billboard_keys.is_empty() {
        out.sort_order.clear();
        out.sort_order.reserve(scratch.compact_billboard_keys.len());
        for (idx, key) in scratch.compact_billboard_keys.iter().enumerate() {
            let inst = &scratch.compact_billboards[key.particle_index as usize];
            if let Some(f) = frustum
                && !compact_visible_in_frustum(inst, f)
            {
                out.frustum_culled += 1;
                continue;
            }
            out.sort_order.push(idx);
        }
        let keys = &scratch.compact_billboard_keys;
        let instances = &scratch.compact_billboards;
        out.sort_order.sort_unstable_by(|&ia, &ib| {
            let ka = keys[ia];
            let kb = keys[ib];
            let pa = instances[ka.particle_index as usize].position_width;
            let pb = instances[kb.particle_index as usize].position_width;
            let da = (Vec3::new(pa[0], pa[1], pa[2]) - eye).dot(forward);
            let db = (Vec3::new(pb[0], pb[1], pb[2]) - eye).dot(forward);
            db.total_cmp(&da)
                .then_with(|| ka.emitter_index.cmp(&kb.emitter_index))
                .then_with(|| ka.serial.cmp(&kb.serial))
        });
        out.billboard_instances.reserve(out.sort_order.len());
        for &k_idx in &out.sort_order {
            let key = keys[k_idx];
            let meta = &scratch.compact_billboard_emitters[key.emitter_index as usize];
            let gpu = CompactParticleGpu::from_compact(&instances[key.particle_index as usize]);
            let pos = out.billboard_instances.len() as u32;
            out.billboard_instances.push(gpu);
            let additive = meta.blend == ParticleBlend::Additive;
            if let Some(last) = out.billboard_batches.last_mut()
                && last.additive == additive
                && last.soft_distance.to_bits() == meta.soft_distance.to_bits()
                && last.texture == meta.texture
            {
                last.end = pos + 1;
            } else {
                out.billboard_batches.push(CompactDrawBatch {
                    texture: meta.texture.clone(),
                    soft_distance: meta.soft_distance,
                    additive,
                    start: pos,
                    end: pos + 1,
                });
            }
        }
    }

    if !scratch.compact_xy_keys.is_empty() {
        out.sort_order.clear();
        out.sort_order.reserve(scratch.compact_xy_keys.len());
        for (idx, key) in scratch.compact_xy_keys.iter().enumerate() {
            let inst = &scratch.compact_xy[key.particle_index as usize];
            if let Some(f) = frustum
                && !compact_visible_in_frustum(inst, f)
            {
                out.frustum_culled += 1;
                continue;
            }
            out.sort_order.push(idx);
        }
        let keys = &scratch.compact_xy_keys;
        let instances = &scratch.compact_xy;
        out.sort_order.sort_unstable_by(|&ia, &ib| {
            let ka = keys[ia];
            let kb = keys[ib];
            ka.layer
                .cmp(&kb.layer)
                .then_with(|| ka.depth.total_cmp(&kb.depth))
                .then_with(|| ka.emitter_index.cmp(&kb.emitter_index))
                .then_with(|| ka.serial.cmp(&kb.serial))
        });
        out.xy_instances.reserve(out.sort_order.len());
        for &k_idx in &out.sort_order {
            let key = keys[k_idx];
            let meta = &scratch.compact_xy_emitters[key.emitter_index as usize];
            let gpu = CompactParticleGpu::from_compact(&instances[key.particle_index as usize]);
            let pos = out.xy_instances.len() as u32;
            out.xy_instances.push(gpu);
            let additive = meta.blend == ParticleBlend::Additive;
            if let Some(last) = out.xy_batches.last_mut()
                && last.additive == additive
                && last.texture == meta.texture
            {
                last.end = pos + 1;
            } else {
                out.xy_batches.push(CompactDrawBatch {
                    texture: meta.texture.clone(),
                    soft_distance: 0.0,
                    additive,
                    start: pos,
                    end: pos + 1,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gpu_bounds::{FrustumContainment, FrustumPlanes};
    use super::super::particle_scratch;
    use super::*;

    fn make_particle(serial: u32, pos: [f32; 3], dim: ParticleDimension) -> ParticleRenderInstance {
        ParticleRenderInstance {
            emitter: if serial.is_multiple_of(37) {
                "hidden-emitter".into()
            } else {
                format!("emitter-{}", serial % 4)
            },
            serial,
            position: pos,
            size: if serial.is_multiple_of(53) { 0.0 } else { 0.4 },
            rotation: if serial.is_multiple_of(3) {
                0.0
            } else {
                (serial as f32) * 0.17
            },
            color: [
                0.8,
                0.5,
                0.2,
                if serial.is_multiple_of(41) { 0.0 } else { 0.9 },
            ],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            texture: None,
            dimension: dim,
            blend: if serial.is_multiple_of(2) {
                ParticleBlend::Additive
            } else {
                ParticleBlend::Alpha
            },
            layer: (serial % 5) as i32 - 2,
            soft_distance: if dim == ParticleDimension::Billboard {
                0.5
            } else {
                0.0
            },
            mesh: None,
            billboard: (dim == ParticleDimension::Billboard && serial.is_multiple_of(5)).then_some(
                engine_model::ParticleBillboard {
                    velocity_aligned: true,
                    aspect_ratio: 0.75,
                    stretch_seconds: 0.25,
                    max_length: 2.5,
                },
            ),
            velocity: (dim == ParticleDimension::Billboard && serial.is_multiple_of(5))
                .then_some([2.0, 3.0, -1.0]),
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    struct QuadSig {
        entity: String,
        layer: i32,
        depth: u32,
        index: usize,
        additive: bool,
        model: [u32; 16],
        tint: [u32; 4],
    }

    fn quad_signature(q: &sprites::Quad<'_>) -> QuadSig {
        let model: [u32; 16] = std::array::from_fn(|i| q.instance.model[i / 4][i % 4].to_bits());
        let tint: [u32; 4] = q.instance.tint.map(f32::to_bits);
        QuadSig {
            entity: q.entity.to_string(),
            layer: q.layer,
            depth: q.depth.to_bits(),
            index: q.index,
            additive: q.additive,
            model,
            tint,
        }
    }

    #[test]
    fn wave49_parallel_particle_fill_frame_matches_sequential_bit_exact_and_reuses_pool() {
        let camera = Camera {
            perspective: false,
            target: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            distance: 10.0,
            ortho_height: 8.0,
            ..Default::default()
        };
        let vp = camera.matrix(1.0);
        let frustum = FrustumPlanes::new(vp);

        // Verify Inside / Intersecting / Outside classification on individual particles.
        let p_in = make_particle(1, [0.0, 0.0, 0.0], ParticleDimension::Billboard);
        let p_edge = make_particle(2, [4.0, 0.0, 0.0], ParticleDimension::Billboard);
        let p_out = make_particle(3, [40.0, 0.0, 0.0], ParticleDimension::Billboard);
        assert_eq!(
            classify_visibility(&p_in, None, Some(&frustum)),
            FrustumContainment::Inside
        );
        assert_eq!(
            classify_visibility(&p_edge, None, Some(&frustum)),
            FrustumContainment::Intersecting
        );
        assert_eq!(
            classify_visibility(&p_out, None, Some(&frustum)),
            FrustumContainment::Outside
        );

        // Build 2,048 mixed particles crossing Inside, Intersecting, Outside, Xy, Billboard, hidden, zero-alpha.
        let particles: Vec<ParticleRenderInstance> = (0..2_048u32)
            .map(|i| {
                let x = match i % 4 {
                    0 => ((i % 32) as f32) * 0.15 - 2.4, // strictly inside [-4, 4]
                    1 => 4.0 + ((i % 5) as f32 - 2.0) * 0.12, // boundary intersecting
                    2 => 30.0 + (i % 10) as f32,         // strictly outside
                    _ => ((i % 24) as f32) * 0.2 - 2.4,  // inside
                };
                let y = ((i / 32) as f32 % 16.0) * 0.3 - 2.4;
                let dim = if i.is_multiple_of(3) {
                    ParticleDimension::Xy
                } else {
                    ParticleDimension::Billboard
                };
                make_particle(i, [x, y, (i % 7) as f32 * 0.1 - 0.3], dim)
            })
            .collect();

        let hidden = ["hidden-emitter"];
        let mut seq_frame = Frame {
            xy: Vec::new(),
            billboards: Vec::new(),
            chunks: Vec::new(),
            culled: 0,
            frustum_culled: 0,
            hidden: 0,
        };
        let view = ParticleView {
            camera: &camera,
            aspect: 1.0,
            precomputed: Some((vp, Some(frustum))),
        };
        fill_frame_impl(&particles, view, &hidden, &[], &mut seq_frame, false).unwrap();

        let mut pool = particle_scratch::Pool::default();
        {
            let mut par_frame = pool.lease();
            fill_frame_with_view(&particles, view, &hidden, &[], &mut par_frame).unwrap();
            assert_eq!(par_frame.culled, seq_frame.culled);
            assert_eq!(par_frame.frustum_culled, seq_frame.frustum_culled);
            assert_eq!(par_frame.hidden, seq_frame.hidden);
            assert_eq!(par_frame.xy.len(), seq_frame.xy.len());
            assert_eq!(par_frame.billboards.len(), seq_frame.billboards.len());
            assert!(par_frame.frustum_culled > 300);
            assert!(par_frame.xy.len() > 200 && par_frame.billboards.len() > 400);
            for (a, b) in par_frame.xy.iter().zip(&seq_frame.xy) {
                assert_eq!(quad_signature(a), quad_signature(b));
            }
            for (a, b) in par_frame.billboards.iter().zip(&seq_frame.billboards) {
                assert_eq!(a.depth.to_bits(), b.depth.to_bits());
                assert_eq!(quad_signature(&a.quad), quad_signature(&b.quad));
            }
        }
        // Second identical frame reuses pooled billboards, xy, and per-worker chunks with zero growth/trims.
        let growth_after_first = pool.receipt()["growth_views"].as_u64().unwrap();
        {
            let mut par_frame = pool.lease();
            fill_frame_with_view(&particles, view, &hidden, &[], &mut par_frame).unwrap();
            assert_eq!(par_frame.xy.len(), seq_frame.xy.len());
            assert_eq!(par_frame.billboards.len(), seq_frame.billboards.len());
        }
        assert_eq!(
            pool.receipt()["growth_views"].as_u64().unwrap(),
            growth_after_first,
            "steady-state parallel particle frame must reuse pooled buffers without growth"
        );
        assert_eq!(pool.receipt()["trims"], 0);

        // Deterministic first-error priority across parallel chunks.
        let mut bad_particles = particles.clone();
        bad_particles[700].billboard = Some(engine_model::ParticleBillboard {
            velocity_aligned: false,
            aspect_ratio: 1.0,
            stretch_seconds: 0.0,
            max_length: 1.0,
        });
        bad_particles[700].velocity = None; // paired velocity error at index 700
        bad_particles[1500].size = -5.0; // invalid geometry error at index 1500
        let mut seq_err_frame = Frame {
            xy: Vec::new(),
            billboards: Vec::new(),
            chunks: Vec::new(),
            culled: 0,
            frustum_culled: 0,
            hidden: 0,
        };
        let seq_err = fill_frame_impl(
            &bad_particles,
            ParticleView {
                camera: &camera,
                aspect: 1.0,
                precomputed: None,
            },
            &hidden,
            &[],
            &mut seq_err_frame,
            false,
        )
        .unwrap_err();
        let mut par_err_frame = pool.lease();
        let par_err = fill_frame_with_view(&bad_particles, view, &hidden, &[], &mut par_err_frame)
            .unwrap_err();
        assert_eq!(par_err, seq_err);
    }
}
