//! CPU-side quad expansion and stable painter ordering shared by GPU rendering and picking.
use engine_core::{RenderEntity, Sprite, Tilemap};
use glam::{Mat4, Vec3};

#[path = "renderer_sprites/assemble.rs"]
mod assemble;
#[path = "renderer_sprites/batches.rs"]
mod batches;
#[path = "renderer_sprites/clip.rs"]
mod clip;
#[path = "renderer_sprites/sort.rs"]
mod sort;
#[cfg(test)]
#[path = "renderer_sprites/tests.rs"]
mod tests;

pub(super) use assemble::quads;
#[cfg(test)]
pub(super) use assemble::{extract_visible_quads, visible_quads};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(super) use assemble::{extract_visible_quads_into_with_scratch, validate};
#[cfg(test)]
pub(super) use batches::append_batch_quads;
pub(super) use batches::append_validated_batch_quads_with_scratch;
#[cfg(test)]
pub(super) use clip::cull_quads_against_frustum;
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(super) use sort::QuadSortKey;
#[cfg(test)]
pub(super) use sort::{batches, sort_quads};
pub(super) use sort::{pick, sort_quads_with_scratch};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native", test),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct Instance {
    pub model: [[f32; 4]; 4],
    pub uv_rect: [f32; 4],
    pub tint: [f32; 4],
    pub lighting: [f32; 4],
    pub triangle_uv01: [f32; 4],
    pub triangle_uv2: [f32; 4],
    /// Pixel sprites: pivot flag, pivot clip-space z, cutout flag and outline owner.
    /// Every path other than a pixel sprite writes zeros.
    pub pixel: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct SpriteReceiverMaterial {
    /// Pre-multiplied linear receiver emissive RGB bits (`emissive_color * emissive_intensity`).
    pub emissive: [u32; 3],
    /// Tangent-space normal relief strength bits (default `1.0`).
    pub normal_strength: u32,
    /// Blinn-Phong 2D specular intensity bits (default `0.0`).
    pub specular_intensity: u32,
    /// Blinn-Phong 2D specular shininess bits (default `32.0`).
    pub shininess: u32,
}

impl Default for SpriteReceiverMaterial {
    fn default() -> Self {
        Self {
            emissive: [0; 3],
            normal_strength: 1.0f32.to_bits(),
            specular_intensity: 0.0f32.to_bits(),
            shininess: 32.0f32.to_bits(),
        }
    }
}

impl SpriteReceiverMaterial {
    pub(super) fn from_entity(entity: &RenderEntity) -> Self {
        let Some(receiver) = entity.light2d_receiver.as_ref() else {
            return Self::default();
        };
        let emissive = if receiver.emissive_intensity == 0. {
            [0; 3]
        } else {
            [
                (receiver.emissive_color[0] * receiver.emissive_intensity).to_bits(),
                (receiver.emissive_color[1] * receiver.emissive_intensity).to_bits(),
                (receiver.emissive_color[2] * receiver.emissive_intensity).to_bits(),
            ]
        };
        Self {
            emissive,
            normal_strength: receiver.normal_strength.to_bits(),
            specular_intensity: receiver.specular_intensity.to_bits(),
            shininess: receiver.shininess.to_bits(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Quad<'a> {
    pub entity: &'a str,
    pub texture: Option<&'a str>,
    pub surface: Option<&'a engine_model::SurfaceDefinition>,
    pub normal_texture: Option<&'a str>,
    pub emissive_texture: Option<&'a str>,
    pub receiver_material: SpriteReceiverMaterial,
    pub additive: bool,
    pub linear: bool,
    pub layer: i32,
    pub depth: f32,
    pub index: usize,
    pub instance: Instance,
}

/// Per-view work counters. Tile cell counts include empty slots; quad counts do not.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub(super) struct VisibilityStatistics {
    pub source_cells: usize,
    pub visited_tile_cells: usize,
    pub skipped_tile_cells: usize,
    pub tested_quads: usize,
    pub emitted_quads: usize,
    pub culled_sprites: usize,
    pub culled_tile_quads: usize,
}

#[cfg(test)]
pub(super) struct Frame<'a> {
    pub quads: Vec<Quad<'a>>,
    pub statistics: VisibilityStatistics,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct QuadBatch<'a> {
    pub texture: Option<&'a str>,
    pub surface: Option<&'a engine_model::SurfaceDefinition>,
    pub normal_texture: Option<&'a str>,
    pub emissive_texture: Option<&'a str>,
    pub receiver_material: SpriteReceiverMaterial,
    pub linear: bool,
    pub additive: bool,
    pub start: u32,
    pub end: u32,
}

pub(super) fn local_bounds(entity: &RenderEntity) -> Option<(Vec3, Vec3)> {
    if let Some(skin) = &entity.sprite_skin {
        let points =
            engine_core::deform_sprite_skin(skin, super::transform::entity_matrix(entity)).ok()?;
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for p in points {
            let p = Vec3::new(p[0], p[1], 0.);
            min = min.min(p);
            max = max.max(p);
        }
        return Some((min, max));
    }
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
            [
                1.,
                receiver.mask as f32,
                layer as f32,
                if receiver.normal_texture.is_some() {
                    1.
                } else {
                    0.
                },
            ]
        })
}

/// The pixel-sprite lane: pivot flag, pivot clip z (filled once a view is known),
/// cutout flag and outline owner (filled once the outline frame is known).
fn pixel_lane(sprite: &Sprite) -> [f32; 4] {
    [
        f32::from(sprite.depth == engine_model::SpriteDepth::Pivot),
        0.,
        f32::from(sprite.alpha == engine_model::SpriteAlpha::Cutout),
        0.,
    ]
}

#[inline]
fn sprite_model(sprite: &Sprite, world: Mat4) -> Mat4 {
    let x_axis = world.x_axis * sprite.size[0];
    let y_axis = world.y_axis * sprite.size[1];
    let w_axis = world.w_axis
        + world.x_axis * (-sprite.anchor[0] * sprite.size[0])
        + world.y_axis * (-sprite.anchor[1] * sprite.size[1]);
    Mat4::from_cols(x_axis, y_axis, world.z_axis, w_axis)
}

fn sprite_quad_with_model<'a>(
    entity: &'a RenderEntity,
    sprite: &'a Sprite,
    model: Mat4,
) -> Quad<'a> {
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
        surface: entity.surface.as_deref(),
        normal_texture: entity
            .light2d_receiver
            .as_ref()
            .and_then(|r| r.normal_texture.as_deref()),
        emissive_texture: entity
            .light2d_receiver
            .as_ref()
            .and_then(|r| r.emissive_texture.as_deref()),
        receiver_material: SpriteReceiverMaterial::from_entity(entity),
        additive: sprite.blend == engine_model::SpriteBlend::Additive,
        linear: sprite.filter == "linear",
        layer: sprite.layer,
        depth: model.transform_point3(Vec3::new(0.5, 0.5, 0.)).z,
        index: 0,
        instance: Instance {
            model: model.to_cols_array_2d(),
            uv_rect,
            tint: sprite.tint,
            lighting: receiver(entity, sprite.layer),
            triangle_uv01: [0.; 4],
            triangle_uv2: [0.; 4],
            pixel: pixel_lane(sprite),
        },
    }
}

fn sprite_quad<'a>(entity: &'a RenderEntity, sprite: &'a Sprite, world: Mat4) -> Quad<'a> {
    sprite_quad_with_model(entity, sprite, sprite_model(sprite, world))
}

/// With a view, a pivot sprite carries the clip depth of its pivot (the entity's world
/// translation). The painter key stays world Z for every orientation, so drawing and
/// picking (which assembles without a view) agree on one order.
fn place_pixel_sprite(quad: &mut Quad<'_>, sprite: &Sprite, world: Mat4, view_projection: Mat4) {
    if sprite.depth != engine_model::SpriteDepth::Pivot {
        return;
    }
    let pivot = view_projection * world.w_axis;
    if pivot.w == 0. || !pivot.is_finite() {
        return;
    }
    quad.instance.pixel[1] = pivot.z / pivot.w;
}

struct TilemapBasis<'a> {
    entity: &'a RenderEntity,
    map: &'a Tilemap,
    surface: Option<&'a engine_model::SurfaceDefinition>,
    normal_texture: Option<&'a str>,
    emissive_texture: Option<&'a str>,
    linear: bool,
    lighting: [f32; 4],
    receiver_material: SpriteReceiverMaterial,
    scaled_x: glam::Vec4,
    scaled_y: glam::Vec4,
    z_axis: glam::Vec4,
    origin: glam::Vec4,
    uv_size: [f32; 2],
}

impl<'a> TilemapBasis<'a> {
    fn new(entity: &'a RenderEntity, map: &'a Tilemap, world: Mat4) -> Self {
        Self {
            entity,
            map,
            surface: entity.surface.as_deref(),
            normal_texture: entity
                .light2d_receiver
                .as_ref()
                .and_then(|r| r.normal_texture.as_deref()),
            emissive_texture: entity
                .light2d_receiver
                .as_ref()
                .and_then(|r| r.emissive_texture.as_deref()),
            linear: map.filter == "linear",
            lighting: receiver(entity, map.layer),
            receiver_material: SpriteReceiverMaterial::from_entity(entity),
            scaled_x: world.x_axis * map.tile_size[0],
            scaled_y: world.y_axis * map.tile_size[1],
            z_axis: world.z_axis,
            origin: world.w_axis,
            uv_size: [1. / map.atlas_columns as f32, 1. / map.atlas_rows as f32],
        }
    }
    fn quad(&self, column: usize, row: usize, index: usize, tile: u32) -> Quad<'a> {
        let w_axis =
            self.origin + self.scaled_x * (column as f32) + self.scaled_y * -(row as f32 + 1.);
        let model = Mat4::from_cols(self.scaled_x, self.scaled_y, self.z_axis, w_axis);
        let uv = [
            (tile % self.map.atlas_columns) as f32 * self.uv_size[0],
            (tile / self.map.atlas_columns) as f32 * self.uv_size[1],
        ];
        Quad {
            entity: &self.entity.id,
            texture: Some(&self.map.texture),
            surface: self.surface,
            normal_texture: self.normal_texture,
            emissive_texture: self.emissive_texture,
            receiver_material: self.receiver_material,
            additive: false,
            linear: self.linear,
            layer: self.map.layer,
            depth: w_axis.z + 0.5 * (self.scaled_x.z + self.scaled_y.z),
            index,
            instance: Instance {
                model: model.to_cols_array_2d(),
                uv_rect: [
                    uv[0],
                    uv[1],
                    uv[0] + self.uv_size[0],
                    uv[1] + self.uv_size[1],
                ],
                tint: self.map.tint,
                lighting: self.lighting,
                triangle_uv01: [0.; 4],
                triangle_uv2: [0.; 4],
                pixel: [0.; 4],
            },
        }
    }
}
