//! Read-only particle quad assembly, frustum admission and shared transparent ordering.
//! Runtime clocks, particle budgets and random state remain in engine_features.
use super::{camera::Camera, sprites};
use engine_features::{ParticleBlend, ParticleDimension, ParticleRenderInstance};
use glam::{Mat4, Vec3};
use std::collections::BTreeSet;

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

pub(super) fn frame<'a>(
    particles: &'a [ParticleRenderInstance],
    camera: &Camera,
    aspect: f32,
    hidden_emitters: &BTreeSet<&str>,
) -> Result<Frame<'a>, String> {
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
    let mut result = Frame {
        xy: Vec::new(),
        billboards: Vec::new(),
        culled: 0,
        hidden: 0,
    };
    for particle in particles {
        // Match the emitter's own Presentation.active flag, exactly like sprite
        // and mesh rendering. This hides output without pausing its simulation.
        if hidden_emitters.contains(particle.emitter.as_str()) {
            result.hidden += 1;
            continue;
        }
        let position = Vec3::from_array(particle.position);
        if !position.is_finite()
            || position.abs().max_element() > 10_000_000.
            || !particle.size.is_finite()
            || !(0. ..=100.).contains(&particle.size)
            || !particle.rotation.is_finite()
            || !particle
                .color
                .iter()
                .all(|channel| channel.is_finite() && (0. ..=1.).contains(channel))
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
        let basis = match particle.dimension {
            ParticleDimension::Xy => Mat4::IDENTITY,
            ParticleDimension::Billboard => billboard_basis,
        };
        let model = Mat4::from_translation(position)
            * basis
            * Mat4::from_rotation_z(particle.rotation)
            * Mat4::from_scale(Vec3::new(particle.size, particle.size, 1.))
            * Mat4::from_translation(Vec3::new(-0.5, -0.5, 0.));
        if particle.size == 0. || particle.color[3] <= 0. || !visible(model, view_projection) {
            result.culled += 1;
            continue;
        }
        let quad = sprites::Quad {
            surface: None,
            entity: &particle.emitter,
            texture: particle.texture.as_deref(),
            additive: particle.blend == ParticleBlend::Additive,
            linear: true,
            layer: particle.layer,
            depth: particle.position[2],
            index: particle.serial as usize,
            instance: sprites::Instance {
                model: model.to_cols_array_2d(),
                uv_rect: particle.uv_rect,
                tint: particle.color,
                lighting: [0.; 4],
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
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransparentItem {
    Mesh(usize),
    Particle(usize),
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
    entries.sort_by(|a, b| {
        b.depth
            .total_cmp(&a.depth)
            .then_with(|| a.entity.cmp(b.entity))
            .then_with(|| match (a.item, b.item) {
                (TransparentItem::Mesh(_), TransparentItem::Particle(_)) => {
                    std::cmp::Ordering::Less
                }
                (TransparentItem::Particle(_), TransparentItem::Mesh(_)) => {
                    std::cmp::Ordering::Greater
                }
                _ => a.index.cmp(&b.index),
            })
    });
}
