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

pub(super) struct Frame<'a> {
    pub xy: Vec<sprites::Quad<'a>>,
    pub billboards: Vec<ParticleQuad<'a>>,
    pub culled: usize,
    pub frustum_culled: usize,
    pub hidden: usize,
}

/// Conservative world-space AABB enclosing a billboard or XY particle quad,
/// including rotated quads and velocity-stretched billboards. Returns `None`
/// on non-finite inputs so invalid/degenerate transforms are never culled.
pub(super) fn world_aabb(particle: &ParticleRenderInstance) -> Option<(Vec3, Vec3)> {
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
        let height = if let Some(vel) = particle.velocity {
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

/// Conservative frustum test for a particle instance. Always returns `true`
/// when `frustum` is `None` or when the particle's world bounds are non-finite.
pub(super) fn is_visible(
    particle: &ParticleRenderInstance,
    frustum: Option<&super::gpu_bounds::FrustumPlanes>,
) -> bool {
    let Some(frustum) = frustum else {
        return true;
    };
    let Some((min, max)) = world_aabb(particle) else {
        return true;
    };
    frustum.intersects_aabb(min, max)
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
    let height =
        (particle.size + speed_squared.sqrt() * style.stretch_seconds).min(style.max_length);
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

pub(super) fn fill_frame<'a>(
    particles: &'a [ParticleRenderInstance],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &[&str],
    surfaces: &[(&str, &'a engine_model::SurfaceDefinition)],
    result: &mut Frame<'a>,
) -> Result<(), String> {
    #[cfg(feature = "allocation-tracing")]
    let _preparation = crate::allocation_probe::PreparationScope::new(1);
    if particles.len() > engine_features::MAX_WORLD_PARTICLES as usize {
        return Err("Particle presentation exceeds 8192 live particles".into());
    }
    let eye = camera.eye();
    let view_projection = camera.matrix(aspect);
    let view_frustum = view_projection
        .to_cols_array()
        .iter()
        .all(|v| v.is_finite())
        .then(|| super::gpu_bounds::FrustumPlanes::new(view_projection));
    let forward = (camera.target - eye).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward).normalize();
    let billboard_x = right.extend(0.);
    let billboard_y = up.extend(0.);
    let billboard_z = (-forward).extend(0.);
    debug_assert!(result.xy.is_empty() && result.billboards.is_empty());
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
            result.hidden += 1;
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
            result.culled += 1;
            continue;
        }
        if !is_visible(particle, view_frustum.as_ref()) {
            result.culled += 1;
            result.frustum_culled += 1;
            continue;
        }
        let (bx, by, bz) = match particle.dimension {
            ParticleDimension::Xy => (Vec4::X, Vec4::Y, Vec4::Z),
            ParticleDimension::Billboard => (billboard_x, billboard_y, billboard_z),
        };
        let (bx, by, width, height) = billboard_axes(particle, velocity, bx, by);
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
        if !visible(model, view_projection) {
            result.culled += 1;
            result.frustum_culled += 1;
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
            ParticleDimension::Xy => result.xy.push(quad),
            ParticleDimension::Billboard => result.billboards.push(ParticleQuad {
                depth: (position - eye).dot(forward),
                quad,
            }),
        }
    }
    Ok(())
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
