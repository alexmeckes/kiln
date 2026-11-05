//! Read-only particle quad assembly, frustum admission and shared transparent ordering.
//! Runtime clocks, particle budgets and random state remain in engine_features.
use super::{camera::Camera, sprites};
use engine_features::{ParticleBlend, ParticleDimension, ParticleRenderInstance};
use glam::{Mat4, Vec3, Vec4};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct ParticleQuad<'a> {
    pub depth: f32,
    pub quad: sprites::Quad<'a>,
}

pub(super) struct Frame<'a> {
    pub xy: Vec<sprites::Quad<'a>>,
    pub billboards: Vec<ParticleQuad<'a>>,
    pub culled: usize,
    pub hidden: usize,
}

/// A quad is culled only if all four vertices lie outside a common homogeneous
/// clip plane. Checking only its center would incorrectly drop large edge effects.
fn visible(model: Mat4, view_projection: Mat4) -> bool {
    let matrix = view_projection * model;
    let points = [Vec3::ZERO, Vec3::X, Vec3::new(1., 1., 0.), Vec3::Y]
        .map(|point| matrix * point.extend(1.));
    !points.iter().all(|p| p.x < -p.w)
        && !points.iter().all(|p| p.x > p.w)
        && !points.iter().all(|p| p.y < -p.w)
        && !points.iter().all(|p| p.y > p.w)
        && !points.iter().all(|p| p.z < 0.)
        && !points.iter().all(|p| p.z > p.w)
}

/// +Y follows projected velocity; the authored angle is applied afterward.
/// No camera observation or velocity projection is written back to a save.
fn billboard_geometry(
    particle: &ParticleRenderInstance,
    mut basis: Mat4,
) -> Result<(Mat4, f32, f32), String> {
    let Some(style) = &particle.billboard else {
        return Ok((basis, particle.size, particle.size));
    };
    style.validate(particle.size)?;
    let velocity = Vec3::from_array(particle.velocity.ok_or("Missing particle velocity")?);
    if !velocity.is_finite() || velocity.abs().max_element() > 10_000_000. {
        return Err("Invalid particle velocity".into());
    }
    let speed_squared = velocity.length_squared();
    if style.velocity_aligned {
        let x = velocity.dot(basis.x_axis.truncate());
        let y = velocity.dot(basis.y_axis.truncate());
        let projected = x * x + y * y;
        // Relative threshold avoids unstable normalization for camera-parallel
        // travel, with an absolute floor for stationary/subnormal particles.
        if projected > 1e-12 * speed_squared.max(1.) {
            let inverse = 1. / projected.sqrt();
            basis *= Mat4::from_cols(
                Vec4::new(y * inverse, -x * inverse, 0., 0.),
                Vec4::new(x * inverse, y * inverse, 0., 0.),
                Vec4::Z,
                Vec4::W,
            );
        }
    }
    let height =
        (particle.size + speed_squared.sqrt() * style.stretch_seconds).min(style.max_length);
    Ok((basis, particle.size * style.aspect_ratio, height))
}

#[cfg(test)]
pub(super) fn frame<'a>(
    particles: &'a [ParticleRenderInstance],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &BTreeSet<&str>,
    surfaces: &BTreeMap<&str, &'a engine_model::SurfaceDefinition>,
) -> Result<Frame<'a>, String> {
    let mut result = Frame {
        xy: Vec::new(),
        billboards: Vec::new(),
        culled: 0,
        hidden: 0,
    };
    fill_frame(
        particles,
        camera,
        aspect,
        hidden_emitters,
        surfaces,
        &mut result,
    )?;
    Ok(result)
}

pub(super) fn fill_frame<'a>(
    particles: &'a [ParticleRenderInstance],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &BTreeSet<&str>,
    surfaces: &BTreeMap<&str, &'a engine_model::SurfaceDefinition>,
    result: &mut Frame<'a>,
) -> Result<(), String> {
    #[cfg(feature = "allocation-tracing")]
    let _preparation = crate::allocation_probe::PreparationScope::new(1);
    if particles.len() > engine_features::MAX_WORLD_PARTICLES as usize {
        return Err("Particle presentation exceeds 8192 live particles".into());
    }
    let eye = camera.eye();
    let view_projection = camera.matrix(aspect);
    let forward = (camera.target - eye).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward).normalize();
    let billboard_basis = Mat4::from_cols(
        right.extend(0.),
        up.extend(0.),
        (-forward).extend(0.),
        Vec3::ZERO.extend(1.),
    );
    debug_assert!(result.xy.is_empty() && result.billboards.is_empty());
    for particle in particles {
        // Match the emitter's own Presentation.active flag, exactly like sprite
        // and mesh rendering. This hides output without pausing its simulation.
        if hidden_emitters.contains(particle.emitter.as_str()) {
            result.hidden += 1;
            continue;
        }
        let surface = surfaces.get(particle.emitter.as_str()).copied();
        if surface.is_some() && particle.mesh.is_some() {
            return Err("Mesh particle surface programs are unsupported".into());
        }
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
            || particle.texture.as_ref().is_some_and(|id| {
                id.len() != 64
                    || !id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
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
        let basis = match particle.dimension {
            ParticleDimension::Xy => Mat4::IDENTITY,
            ParticleDimension::Billboard => billboard_basis,
        };
        let (basis, width, height) = billboard_geometry(particle, basis)?;
        let model = Mat4::from_translation(position)
            * basis
            * Mat4::from_rotation_z(particle.rotation)
            * Mat4::from_scale(Vec3::new(width, height, 1.))
            * Mat4::from_translation(Vec3::new(-0.5, -0.5, 0.));
        if particle.size == 0.
            || (particle.color[3] <= 0. && surface.is_none())
            || !visible(model, view_projection)
        {
            result.culled += 1;
            continue;
        }
        let quad = sprites::Quad {
            surface,
            normal_texture: None,
            entity: &particle.emitter,
            texture: particle.texture.as_deref(),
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

pub(super) fn sort_transparent(entries: &mut [TransparentEntry<'_>]) {
    #[cfg(feature = "allocation-tracing")]
    let _preparation = crate::allocation_probe::PreparationScope::new(3);
    #[cfg(feature = "allocation-tracing")]
    let mut comparisons = 0;
    super::sort::stable_by(entries, |a, b| {
        #[cfg(feature = "allocation-tracing")]
        {
            comparisons += 1;
        }
        b.depth
            .total_cmp(&a.depth)
            .then_with(|| a.entity.cmp(b.entity))
            .then_with(|| transparent_kind(a.item).cmp(&transparent_kind(b.item)))
            .then_with(|| a.index.cmp(&b.index))
    });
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
pub(super) fn meshes(
    particles: &[ParticleRenderInstance],
    hidden: &BTreeSet<&str>,
) -> Result<Vec<engine_core::RenderEntity>, String> {
    if particles.iter().filter(|p| p.mesh.is_some()).count() > 256 {
        return Err("At most 256 mesh particles per frame".into());
    }
    particles
        .iter()
        .filter(|p| {
            p.mesh.is_some()
                && !hidden.contains(p.emitter.as_str())
                && p.size > 0.
                && p.color[3] > 0.
        })
        .map(|particle| {
            let rgb = [particle.color[0], particle.color[1], particle.color[2]];
            // Mesh reflectance stays in its material bounds. HDR excess is
            // unlit emission; legacy <=1 colors keep exactly their old material.
            let color = rgb.map(|channel| channel.min(1.));
            let emissive = rgb.map(|channel| (channel - 1.).max(0.));
            serde_json::from_value(serde_json::json!({
                "id":format!("{}:particle:{}", particle.emitter, particle.serial),
                "label":"Mesh particle","kind":"mesh","translation":particle.position,
                "rotation":glam::Quat::from_rotation_z(particle.rotation).to_array(),
                "scale":([particle.size;3]),"color":color,"role":"particle","active":true,
                "mesh_id":particle.mesh,"material_override":true,"roughness":0.65,"metallic":0,
                "material_features":engine_model::MaterialFeatures{
                    opacity:particle.color[3],emissive,
                    alpha_mode:engine_model::AlphaMode::Blend,..Default::default()
                }
            }))
            .map_err(|error| error.to_string())
        })
        .collect()
}
