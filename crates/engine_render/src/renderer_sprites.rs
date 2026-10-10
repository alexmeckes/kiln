//! CPU-side quad expansion and stable painter ordering shared by GPU rendering and picking.
use engine_core::{RenderEntity, Sprite, Tilemap};
use glam::{Mat4, Vec3};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub(super) struct Instance {
    pub model: [[f32; 4]; 4],
    pub uv_rect: [f32; 4],
    pub tint: [f32; 4],
    pub lighting: [f32; 4],
}

pub(super) struct Quad<'a> {
    pub entity: &'a str,
    pub texture: Option<&'a str>,
    pub surface: Option<&'a engine_model::SurfaceDefinition>,
    pub additive: bool,
    pub linear: bool,
    pub layer: i32,
    pub depth: f32,
    pub index: usize,
    pub instance: Instance,
}

pub(super) fn local_bounds(entity: &RenderEntity) -> Option<(Vec3, Vec3)> {
    if let Some(sprite) = &entity.sprite {
        let min = Vec3::new(
            -sprite.anchor[0] * sprite.size[0],
            -sprite.anchor[1] * sprite.size[1],
            0.,
        );
        Some((min, min + Vec3::new(sprite.size[0], sprite.size[1], 0.)))
    } else if let Some(map) = &entity.tilemap {
        let rows = map.tiles.len() / map.columns.max(1) as usize;
        Some((
            Vec3::new(0., -(rows as f32) * map.tile_size[1], 0.),
            Vec3::new(map.columns as f32 * map.tile_size[0], 0., 0.),
        ))
    } else {
        None
    }
}

fn receiver(entity: &RenderEntity, layer: i32) -> [f32; 4] {
    entity
        .light2d_receiver
        .as_ref()
        .map_or([0.; 4], |receiver| {
            [1., receiver.mask as f32, layer as f32, 0.]
        })
}

fn sprite_quad<'a>(entity: &'a RenderEntity, sprite: &'a Sprite, world: Mat4) -> Quad<'a> {
    let min = Vec3::new(
        -sprite.anchor[0] * sprite.size[0],
        -sprite.anchor[1] * sprite.size[1],
        0.,
    );
    let model = world
        * Mat4::from_translation(min)
        * Mat4::from_scale(Vec3::new(sprite.size[0], sprite.size[1], 1.));
    let mut uv_rect = sprite.uv_rect;
    if sprite.flip_x {
        uv_rect.swap(0, 2);
    }
    if sprite.flip_y {
        uv_rect.swap(1, 3);
    }
    Quad {
        entity: &entity.id,
        texture: Some(&sprite.texture),
        surface: entity.surface.as_ref(),
        additive: false,
        linear: sprite.filter == "linear",
        layer: sprite.layer,
        depth: model.transform_point3(Vec3::new(0.5, 0.5, 0.)).z,
        index: 0,
        instance: Instance {
            model: model.to_cols_array_2d(),
            uv_rect,
            tint: sprite.tint,
            lighting: receiver(entity, sprite.layer),
        },
    }
}
fn tile_quad<'a>(
    entity: &'a RenderEntity,
    map: &'a Tilemap,
    world: Mat4,
    index: usize,
    tile: u32,
) -> Quad<'a> {
    let column = index % map.columns as usize;
    let row = index / map.columns as usize;
    let min = Vec3::new(
        column as f32 * map.tile_size[0],
        -(row as f32 + 1.) * map.tile_size[1],
        0.,
    );
    let model = world
        * Mat4::from_translation(min)
        * Mat4::from_scale(Vec3::new(map.tile_size[0], map.tile_size[1], 1.));
    let uv_size = [1. / map.atlas_columns as f32, 1. / map.atlas_rows as f32];
    let uv = [
        (tile % map.atlas_columns) as f32 * uv_size[0],
        (tile / map.atlas_columns) as f32 * uv_size[1],
    ];
    Quad {
        entity: &entity.id,
        texture: Some(&map.texture),
        surface: entity.surface.as_ref(),
        additive: false,
        linear: map.filter == "linear",
        layer: map.layer,
        depth: model.transform_point3(Vec3::new(0.5, 0.5, 0.)).z,
        index,
        instance: Instance {
            model: model.to_cols_array_2d(),
            uv_rect: [uv[0], uv[1], uv[0] + uv_size[0], uv[1] + uv_size[1]],
            tint: map.tint,
            lighting: receiver(entity, map.layer),
        },
    }
}

pub(super) fn quads(entities: &[RenderEntity]) -> Result<Vec<Quad<'_>>, String> {
    // Reserve once from the validated authored bound, including empty cells. Do not allocate
    // an unbounded intermediate before applying the limit when called on untrusted presentation.
    let count = entities
        .iter()
        .filter(|e| e.active)
        .try_fold(0usize, |count, e| {
            count
                .checked_add(
                    usize::from(e.sprite.is_some())
                        + e.tilemap.as_ref().map_or(0, |m| m.tiles.len()),
                )
                .ok_or("2D quad count overflow")
        })?;
    if count > engine_model::MAX_2D_QUADS {
        return Err("2D presentation exceeds 65,536 sprite/tile cells".into());
    }
    let mut result = Vec::with_capacity(count);
    for entity in entities.iter().filter(|e| e.active) {
        let world = super::transform::entity_matrix(entity);
        if let Some(sprite) = &entity.sprite {
            if sprite.tint[3] > 0. || entity.surface.is_some() {
                result.push(sprite_quad(entity, sprite, world));
            }
        } else if let Some(map) = &entity.tilemap {
            if map.columns == 0 || map.atlas_columns == 0 || map.atlas_rows == 0 {
                return Err("Tilemap dimensions must be positive".into());
            }
            if map.tint[3] > 0. || entity.surface.is_some() {
                result.extend(map.tiles.iter().enumerate().filter_map(|(i, tile)| {
                    tile.map(|tile| tile_quad(entity, map, world, i, tile))
                }));
            }
        }
    }
    sort_quads(&mut result);
    Ok(result)
}

/// Sprites and XY particles share one painter order; batching never changes it.
pub(super) fn sort_quads(result: &mut [Quad<'_>]) {
    result.sort_by(|a, b| {
        a.layer
            .cmp(&b.layer)
            .then_with(|| a.depth.total_cmp(&b.depth))
            .then_with(|| a.entity.cmp(b.entity))
            .then_with(|| a.index.cmp(&b.index))
    });
}

#[derive(Clone, Copy, Debug)]
pub(super) struct QuadBatch<'a> {
    pub texture: Option<&'a str>,
    pub surface: Option<&'a engine_model::SurfaceDefinition>,
    pub linear: bool,
    pub additive: bool,
    pub start: u32,
    pub end: u32,
}

/// Only adjacent compatible quads are batched, preserving alpha composition.
pub(super) fn batches<'a>(quads: &[Quad<'a>]) -> Vec<QuadBatch<'a>> {
    let mut result: Vec<QuadBatch<'a>> = Vec::new();
    for (index, quad) in quads.iter().enumerate() {
        if let Some(last) = result.last_mut()
            && last.texture == quad.texture
            && last.linear == quad.linear
            && last.additive == quad.additive
            && last.surface == quad.surface
        {
            last.end = index as u32 + 1;
            continue;
        }
        result.push(QuadBatch {
            texture: quad.texture,
            surface: quad.surface,
            linear: quad.linear,
            additive: quad.additive,
            start: index as u32,
            end: index as u32 + 1,
        });
    }
    result
}

/// Rectangle picking intentionally ignores per-pixel alpha; empty tilemap cells never pick.
/// Rendering and picking share painter order so visually higher layers win deterministically.
pub(super) fn pick<'a>(quads: &[Quad<'a>], origin: Vec3, direction: Vec3) -> Option<&'a str> {
    quads.iter().rev().find_map(|quad| {
        let inverse = Mat4::from_cols_array_2d(&quad.instance.model).inverse();
        let origin = inverse.transform_point3(origin);
        let direction = inverse.transform_vector3(direction);
        if direction.z.abs() < 1e-7 {
            return None;
        }
        let t = -origin.z / direction.z;
        let point = origin + direction * t;
        (t >= 0. && point.x >= 0. && point.x <= 1. && point.y >= 0. && point.y <= 1.)
            .then_some(quad.entity)
    })
}
