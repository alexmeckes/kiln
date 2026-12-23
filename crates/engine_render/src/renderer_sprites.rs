//! CPU-side quad expansion and stable painter ordering shared by GPU rendering and picking.
use engine_core::{RenderEntity, Sprite, Tilemap};
use glam::{Mat4, Vec3};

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

/// Conservative world-space AABB of a `[0, 1] x [0, 1]` quad transformed by `instance.model`.
/// Returns `None` if any model column has non-finite components so callers never cull it.
#[cfg(test)]
pub(super) fn quad_world_aabb(instance: &Instance) -> Option<(Vec3, Vec3)> {
    let origin = Vec3::new(
        instance.model[3][0],
        instance.model[3][1],
        instance.model[3][2],
    );
    let axis_x = Vec3::new(
        instance.model[0][0],
        instance.model[0][1],
        instance.model[0][2],
    );
    let axis_y = Vec3::new(
        instance.model[1][0],
        instance.model[1][1],
        instance.model[1][2],
    );
    if !origin.is_finite() || !axis_x.is_finite() || !axis_y.is_finite() {
        return None;
    }
    let center = origin + (axis_x + axis_y) * 0.5;
    let half = (axis_x.abs() + axis_y.abs()) * 0.5;
    Some((center - half, center + half))
}

/// Conservatively culls 2D sprite quads whose world-space AABB lies wholly outside `frustum`,
/// preserving exact painter order for all visible, pixel-snapped, or non-finite quads.
#[cfg(test)]
pub(super) fn cull_quads_against_frustum(
    quads: &mut Vec<Quad<'_>>,
    frustum: Option<&super::gpu_bounds::FrustumPlanes>,
) -> u32 {
    let Some(frustum) = frustum else {
        return 0;
    };
    let before = quads.len();
    quads.retain(|quad| {
        if quad.instance.pixel[0] > 0.5 {
            return true;
        }
        let Some((min, max)) = quad_world_aabb(&quad.instance) else {
            return true;
        };
        frustum.intersects_aabb(min, max)
    });
    before.saturating_sub(quads.len()) as u32
}

#[cfg(test)]
pub(super) struct Frame<'a> {
    pub quads: Vec<Quad<'a>>,
    pub statistics: VisibilityStatistics,
}

/// Conservative world-space inner (definitely visible) and outer (definitely culled)
/// bounds for axis-aligned orthographic 2D views. Quads outside the thin boundary band
/// resolve in 6 scalar comparisons; boundary quads fall back to exact `corners_visible`.
#[derive(Clone, Copy)]
struct OrthoClipBounds {
    inner_min: [f32; 3],
    inner_max: [f32; 3],
    outer_min: [f32; 3],
    outer_max: [f32; 3],
}

impl OrthoClipBounds {
    fn from_matrix(v: Mat4) -> Option<Self> {
        let is_diag = v.x_axis.y == 0.
            && v.x_axis.z == 0.
            && v.x_axis.w == 0.
            && v.y_axis.x == 0.
            && v.y_axis.z == 0.
            && v.y_axis.w == 0.
            && v.z_axis.x == 0.
            && v.z_axis.y == 0.
            && v.z_axis.w == 0.
            && v.w_axis.w == 1.
            && v.x_axis.x != 0.
            && v.y_axis.y != 0.
            && v.z_axis.z != 0.;
        if !is_diag || !v.is_finite() {
            return None;
        }
        let axis_bounds = |scale: f32,
                           trans: f32,
                           clip_lo: f32,
                           clip_hi: f32|
         -> Option<(f32, f32, f32)> {
            let a = (f64::from(clip_lo) - f64::from(trans)) / f64::from(scale);
            let b = (f64::from(clip_hi) - f64::from(trans)) / f64::from(scale);
            let lo = a.min(b);
            let hi = a.max(b);
            let margin = ((hi - lo).abs() + lo.abs().max(hi.abs()) + 1.0) * 1e-4;
            if !lo.is_finite() || !hi.is_finite() || !margin.is_finite() || hi - lo <= 2.0 * margin
            {
                return None;
            }
            Some((lo as f32, hi as f32, margin as f32))
        };
        let (x_lo, x_hi, mx) = axis_bounds(v.x_axis.x, v.w_axis.x, -1., 1.)?;
        let (y_lo, y_hi, my) = axis_bounds(v.y_axis.y, v.w_axis.y, -1., 1.)?;
        let (z_lo, z_hi, mz) = axis_bounds(v.z_axis.z, v.w_axis.z, 0., 1.)?;
        let inner_min = [x_lo + mx, y_lo + my, z_lo + mz];
        let inner_max = [x_hi - mx, y_hi - my, z_hi - mz];
        let outer_min = [x_lo - mx, y_lo - my, z_lo - mz];
        let outer_max = [x_hi + mx, y_hi + my, z_hi + mz];
        if inner_min.iter().any(|x| !x.is_finite())
            || inner_max.iter().any(|x| !x.is_finite())
            || outer_min.iter().any(|x| !x.is_finite())
            || outer_max.iter().any(|x| !x.is_finite())
        {
            return None;
        }
        Some(Self {
            inner_min,
            inner_max,
            outer_min,
            outer_max,
        })
    }

    #[inline(always)]
    fn classify_2d_aabb(
        &self,
        min_x: f32,
        max_x: f32,
        min_y: f32,
        max_y: f32,
        z: f32,
    ) -> Option<bool> {
        if !min_x.is_finite()
            || !max_x.is_finite()
            || !min_y.is_finite()
            || !max_y.is_finite()
            || !z.is_finite()
        {
            return None;
        }
        if max_x >= self.inner_min[0]
            && min_x <= self.inner_max[0]
            && max_y >= self.inner_min[1]
            && min_y <= self.inner_max[1]
            && z >= self.inner_min[2]
            && z <= self.inner_max[2]
        {
            return Some(true);
        }
        if max_x < self.outer_min[0]
            || min_x > self.outer_max[0]
            || max_y < self.outer_min[1]
            || min_y > self.outer_max[1]
            || z < self.outer_min[2]
            || z > self.outer_max[2]
        {
            return Some(false);
        }
        None
    }
}

/// Precomputed view matrix + elementwise absolute value, shared across all quads
/// in one view so `absolute(view)` is never recomputed per sprite.
#[derive(Clone, Copy)]
struct ViewClip {
    view: Mat4,
    abs_view: Mat4,
    ortho: Option<OrthoClipBounds>,
}

impl ViewClip {
    fn new(view: Mat4) -> Self {
        Self {
            view,
            abs_view: Mat4::from_cols(
                view.x_axis.abs(),
                view.y_axis.abs(),
                view.z_axis.abs(),
                view.w_axis.abs(),
            ),
            ortho: OrthoClipBounds::from_matrix(view),
        }
    }

    /// Fast-path clip-space visibility for an axis-aligned 2D quad (`rotation == 0.0`)
    /// at `[x0..x0+sx, y0..y0+sy, z]`, avoiding `sin_cos`, 4x4 `Mat4` construction, and
    /// 2/3 of the matrix-vector multiplies used by the general `quad_visible` path.
    #[inline]
    fn quad_visible_axis_aligned(&self, x0: f32, y0: f32, z: f32, sx: f32, sy: f32) -> bool {
        if let Some(ortho) = self.ortho {
            let x1 = x0 + sx;
            let y1 = y0 + sy;
            if let Some(vis) =
                ortho.classify_2d_aabb(x0.min(x1), x0.max(x1), y0.min(y1), y0.max(y1), z)
            {
                return vis;
            }
        }
        let c0 =
            self.view.x_axis * x0 + self.view.y_axis * y0 + self.view.z_axis * z + self.view.w_axis;
        let cx = self.view.x_axis * sx;
        let cy = self.view.y_axis * sy;
        let a0 = self.abs_view.x_axis * x0.abs()
            + self.abs_view.y_axis * y0.abs()
            + self.abs_view.z_axis * z.abs()
            + self.abs_view.w_axis;
        let ax = self.abs_view.x_axis * sx.abs();
        let ay = self.abs_view.y_axis * sy.abs();
        let tolerance = (a0 + ax + ay).max_element().max(1_f32) * (32. * f32::EPSILON);
        Self::corners_visible(c0, cx, cy, tolerance)
    }

    /// Fast-path clip-space visibility for a rotated 2D quad whose local X/Y axes lie in XY
    /// (`x_axis = (xx, xy, 0, 0)`, `y_axis = (yx, yy, 0, 0)`, `w_axis = (tx, ty, z, 1)`),
    /// skipping zero Z/W column multiplies while remaining bit-exact to `quad_visible`.
    #[inline]
    fn quad_visible_2d_rotated(
        &self,
        [tx, ty, z]: [f32; 3],
        [xx, xy]: [f32; 2],
        [yx, yy]: [f32; 2],
    ) -> bool {
        if let Some(ortho) = self.ortho {
            let min_x = tx + xx.min(0.) + yx.min(0.);
            let max_x = tx + xx.max(0.) + yx.max(0.);
            let min_y = ty + xy.min(0.) + yy.min(0.);
            let max_y = ty + xy.max(0.) + yy.max(0.);
            if let Some(vis) = ortho.classify_2d_aabb(min_x, max_x, min_y, max_y, z) {
                return vis;
            }
        }
        let c0 =
            self.view.x_axis * tx + self.view.y_axis * ty + self.view.z_axis * z + self.view.w_axis;
        let cx = self.view.x_axis * xx + self.view.y_axis * xy;
        let cy = self.view.x_axis * yx + self.view.y_axis * yy;
        let a0 = self.abs_view.x_axis * tx.abs()
            + self.abs_view.y_axis * ty.abs()
            + self.abs_view.z_axis * z.abs()
            + self.abs_view.w_axis;
        let ax = self.abs_view.x_axis * xx.abs() + self.abs_view.y_axis * xy.abs();
        let ay = self.abs_view.x_axis * yx.abs() + self.abs_view.y_axis * yy.abs();
        let tolerance = (a0 + ax + ay).max_element().max(1_f32) * (32. * f32::EPSILON);
        Self::corners_visible(c0, cx, cy, tolerance)
    }

    /// Exact clip-space visibility for a unit quad `[0, 1] x [0, 1]` transformed by `model`,
    /// avoiding two full 4x4 matrix multiplies per sprite by transforming only `col0`, `col1`, `col3`.
    #[inline]
    fn quad_visible(&self, model: Mat4) -> bool {
        if let Some(ortho) = self.ortho
            && model.x_axis.z == 0.
            && model.x_axis.w == 0.
            && model.y_axis.z == 0.
            && model.y_axis.w == 0.
            && model.w_axis.w == 1.
        {
            let tx = model.w_axis.x;
            let ty = model.w_axis.y;
            let min_x = tx + model.x_axis.x.min(0.) + model.y_axis.x.min(0.);
            let max_x = tx + model.x_axis.x.max(0.) + model.y_axis.x.max(0.);
            let min_y = ty + model.x_axis.y.min(0.) + model.y_axis.y.min(0.);
            let max_y = ty + model.x_axis.y.max(0.) + model.y_axis.y.max(0.);
            if let Some(vis) = ortho.classify_2d_aabb(min_x, max_x, min_y, max_y, model.w_axis.z) {
                return vis;
            }
        }
        let c0 = self.view * model.w_axis;
        let cx = self.view * model.x_axis;
        let cy = self.view * model.y_axis;
        let a0 = self.abs_view * model.w_axis.abs();
        let ax = self.abs_view * model.x_axis.abs();
        let ay = self.abs_view * model.y_axis.abs();
        let tolerance = (a0 + ax + ay).max_element().max(1_f32) * (32. * f32::EPSILON);
        Self::corners_visible(c0, cx, cy, tolerance)
    }

    #[inline(always)]
    fn corners_visible(c0: glam::Vec4, cx: glam::Vec4, cy: glam::Vec4, tolerance: f32) -> bool {
        let p0 = c0;
        let p1 = c0 + cx;
        let p2 = p1 + cy;
        let p3 = c0 + cy;
        if !tolerance.is_finite()
            || !p0.is_finite()
            || !p1.is_finite()
            || !p2.is_finite()
            || !p3.is_finite()
        {
            return true;
        }
        let neg_tol = -tolerance;
        !(p0.x + p0.w < neg_tol
            && p1.x + p1.w < neg_tol
            && p2.x + p2.w < neg_tol
            && p3.x + p3.w < neg_tol)
            && !(p0.w - p0.x < neg_tol
                && p1.w - p1.x < neg_tol
                && p2.w - p2.x < neg_tol
                && p3.w - p3.x < neg_tol)
            && !(p0.y + p0.w < neg_tol
                && p1.y + p1.w < neg_tol
                && p2.y + p2.w < neg_tol
                && p3.y + p3.w < neg_tol)
            && !(p0.w - p0.y < neg_tol
                && p1.w - p1.y < neg_tol
                && p2.w - p2.y < neg_tol
                && p3.w - p3.y < neg_tol)
            && !(p0.z < neg_tol && p1.z < neg_tol && p2.z < neg_tol && p3.z < neg_tol)
            && !(p0.w - p0.z < neg_tol
                && p1.w - p1.z < neg_tol
                && p2.w - p2.z < neg_tol
                && p3.w - p3.z < neg_tol)
    }
}

/// Use all four corners and the GPU's homogeneous clip planes (0 <= Z <= W).
/// The absolute-product bound retains numerically uncertain edges, including
/// large translations cancelled by the camera. Nonfinite intermediates fail open.
struct ClipTransform {
    matrix: Mat4,
    magnitude: Mat4,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Outside,
    Intersecting,
    Inside,
}
impl ClipTransform {
    fn from_view(view: ViewClip, model: Mat4) -> Self {
        let abs_model = Mat4::from_cols(
            model.x_axis.abs(),
            model.y_axis.abs(),
            model.z_axis.abs(),
            model.w_axis.abs(),
        );
        Self {
            matrix: view.view * model,
            magnitude: view.abs_view * abs_model,
        }
    }
    fn visible(&self, min: [f32; 2], max: [f32; 2]) -> bool {
        self.classify(min, max) != Visibility::Outside
    }
    fn classify(&self, min: [f32; 2], max: [f32; 2]) -> Visibility {
        let local = [
            glam::Vec4::new(min[0], min[1], 0., 1.),
            glam::Vec4::new(max[0], min[1], 0., 1.),
            glam::Vec4::new(max[0], max[1], 0., 1.),
            glam::Vec4::new(min[0], max[1], 0., 1.),
        ];
        let points = local.map(|point| self.matrix * point);
        let tolerance = local
            .map(|point| (self.magnitude * point.abs()).max_element())
            .into_iter()
            .fold(1_f32, f32::max)
            * (32. * f32::EPSILON);
        if !tolerance.is_finite() || points.iter().any(|point| !point.is_finite()) {
            return Visibility::Intersecting;
        }
        let distances =
            points.map(|p| [p.x + p.w, p.w - p.x, p.y + p.w, p.w - p.y, p.z, p.w - p.z]);
        if (0..6).any(|plane| distances.iter().all(|d| d[plane] < -tolerance)) {
            Visibility::Outside
        } else if distances.iter().flatten().all(|d| *d > tolerance) {
            Visibility::Inside
        } else {
            Visibility::Intersecting
        }
    }
}

pub(super) fn quads(entities: &[RenderEntity]) -> Result<Vec<Quad<'_>>, String> {
    let mut quads = Vec::new();
    assemble_into(entities, None, &mut quads)?;
    sort_quads(&mut quads);
    Ok(quads)
}

#[cfg(test)]
pub(super) fn visible_quads(
    entities: &[RenderEntity],
    view_projection: Mat4,
) -> Result<Frame<'_>, String> {
    let mut frame = extract_visible_quads(entities, view_projection)?;
    sort_quads(&mut frame.quads);
    Ok(frame)
}

/// Preserve source order until the renderer adds XY particles and sorts once.
#[cfg(test)]
pub(super) fn extract_visible_quads(
    entities: &[RenderEntity],
    view_projection: Mat4,
) -> Result<Frame<'_>, String> {
    let mut quads = Vec::new();
    let statistics = assemble_into(entities, Some(view_projection), &mut quads)?;
    Ok(Frame { quads, statistics })
}

/// Pooled zero-allocation parallel entity-sprite extraction reusing caller-owned chunk scratch.
pub(super) fn extract_visible_quads_into_with_scratch<'a>(
    entities: &'a [RenderEntity],
    view_projection: Mat4,
    quads: &mut Vec<Quad<'a>>,
    chunk_scratch: &mut Vec<Vec<Quad<'a>>>,
) -> Result<VisibilityStatistics, String> {
    assemble_into_with_scratch(entities, Some(view_projection), quads, chunk_scratch, true)
}

/// Append validated game-owned 2D sprite batches into an assembled 2D frame, sharing the
/// `MAX_2D_QUADS` (65,536) renderer budget while bypassing the 4,096-entity cap.
#[cfg(test)]
pub(super) fn append_batch_quads<'a>(
    batches: &'a engine_model::SpriteBatches2d,
    view_projection: Option<Mat4>,
    frame: &mut Frame<'a>,
) -> Result<(), String> {
    if batches.batches.is_empty() {
        return Ok(());
    }
    batches.validate()?;
    append_validated_batch_quads(
        batches,
        view_projection,
        &mut frame.quads,
        &mut frame.statistics,
    )
}

const PARALLEL_BATCH_THRESHOLD: usize = 512;
const PARALLEL_BATCH_MIN_CHUNK: usize = 256;
const PARALLEL_ENTITY_SPRITE_THRESHOLD: usize = 512;
const PARALLEL_ENTITY_SPRITE_MIN_CHUNK: usize = 128;

#[derive(Clone, Copy)]
struct BatchInstanceStyle<'a> {
    texture: Option<&'a str>,
    additive: bool,
    linear: bool,
    layer: i32,
    view_clip: Option<ViewClip>,
}

#[inline]
fn push_batch_instance<'a>(
    inst: &engine_model::SpriteInstance2d,
    current_index: usize,
    style: BatchInstanceStyle<'a>,
    out: &mut Vec<Quad<'a>>,
    tested: &mut usize,
    culled: &mut usize,
) {
    let BatchInstanceStyle {
        texture,
        additive,
        linear,
        layer,
        view_clip,
    } = style;
    if inst.tint[3] <= 0. {
        return;
    }
    *tested += 1;
    let model_cols = if inst.rotation == 0. {
        let x0 = inst.position[0] - inst.anchor[0] * inst.size[0];
        let y0 = inst.position[1] - inst.anchor[1] * inst.size[1];
        let z = inst.position[2];
        if view_clip.is_some_and(|clip| {
            !clip.quad_visible_axis_aligned(x0, y0, z, inst.size[0], inst.size[1])
        }) {
            *culled += 1;
            return;
        }
        [
            [inst.size[0], 0., 0., 0.],
            [0., inst.size[1], 0., 0.],
            [0., 0., 1., 0.],
            [x0, y0, z, 1.],
        ]
    } else {
        let (sin, cos) = inst.rotation.sin_cos();
        let ox = -inst.anchor[0] * inst.size[0];
        let oy = -inst.anchor[1] * inst.size[1];
        let xx = cos * inst.size[0];
        let xy = sin * inst.size[0];
        let yx = -sin * inst.size[1];
        let yy = cos * inst.size[1];
        let tx = inst.position[0] + cos * ox - sin * oy;
        let ty = inst.position[1] + sin * ox + cos * oy;
        let z = inst.position[2];
        if view_clip
            .is_some_and(|clip| !clip.quad_visible_2d_rotated([tx, ty, z], [xx, xy], [yx, yy]))
        {
            *culled += 1;
            return;
        }
        [
            [xx, xy, 0., 0.],
            [yx, yy, 0., 0.],
            [0., 0., 1., 0.],
            [tx, ty, z, 1.],
        ]
    };
    let mut uv_rect = inst.uv_rect;
    if inst.flip_x {
        uv_rect.swap(0, 2);
    }
    if inst.flip_y {
        uv_rect.swap(1, 3);
    }
    out.push(Quad {
        entity: "",
        texture,
        surface: None,
        normal_texture: None,
        emissive_texture: None,
        receiver_material: SpriteReceiverMaterial::default(),
        additive,
        linear,
        layer,
        depth: inst.position[2],
        index: current_index,
        instance: Instance {
            model: model_cols,
            uv_rect,
            tint: inst.tint,
            lighting: [0.; 4],
            triangle_uv01: [0.; 4],
            triangle_uv2: [0.; 4],
            pixel: [0.; 4],
        },
    });
}

/// Fast path for batches already validated on admission (`set_sprite_batches` /
/// `set_interpolated_sprite_batches`): skips redundant per-draw validation and uses
/// precomputed `ViewClip` culling directly into caller-owned quad storage.
#[cfg(test)]
pub(super) fn append_validated_batch_quads<'a>(
    batches: &'a engine_model::SpriteBatches2d,
    view_projection: Option<Mat4>,
    quads: &mut Vec<Quad<'a>>,
    statistics: &mut VisibilityStatistics,
) -> Result<(), String> {
    let mut chunk_scratch = Vec::new();
    append_validated_batch_quads_impl(
        batches,
        view_projection,
        quads,
        &mut chunk_scratch,
        statistics,
        true,
    )
}

/// Pooled zero-allocation parallel path: reuses caller-owned per-worker chunk buffers
/// across frames so 65k sprite batches incur zero per-frame heap allocations/frees.
pub(super) fn append_validated_batch_quads_with_scratch<'a>(
    batches: &'a engine_model::SpriteBatches2d,
    view_projection: Option<Mat4>,
    quads: &mut Vec<Quad<'a>>,
    chunk_scratch: &mut Vec<Vec<Quad<'a>>>,
    statistics: &mut VisibilityStatistics,
) -> Result<(), String> {
    append_validated_batch_quads_impl(
        batches,
        view_projection,
        quads,
        chunk_scratch,
        statistics,
        true,
    )
}

fn append_validated_batch_quads_impl<'a>(
    batches: &'a engine_model::SpriteBatches2d,
    view_projection: Option<Mat4>,
    quads: &mut Vec<Quad<'a>>,
    chunk_scratch: &mut Vec<Vec<Quad<'a>>>,
    statistics: &mut VisibilityStatistics,
    allow_parallel: bool,
) -> Result<(), String> {
    if batches.batches.is_empty() {
        return Ok(());
    }
    let batch_instances = batches.total_instances();
    let total_cells = statistics
        .source_cells
        .checked_add(batch_instances)
        .ok_or("2D quad count overflow")?;
    if total_cells > engine_model::MAX_2D_QUADS {
        return Err("2D presentation exceeds 65,536 sprite/tile/batch quads".into());
    }
    statistics.source_cells = total_cells;
    let view_clip = view_projection.map(ViewClip::new);
    quads.reserve(if view_clip.is_some() {
        batch_instances.min(4096)
    } else {
        batch_instances
    });
    let mut quad_index = 0usize;
    let worker_count = crate::parallel::worker_count();
    let use_pool = allow_parallel && worker_count > 1;
    for batch in &batches.batches {
        let additive = batch.blend == engine_model::SpriteBlend::Additive;
        let linear = batch.filter == "linear";
        let texture = Some(batch.texture.as_str());
        let layer = batch.layer;
        if use_pool && batch.instances.len() >= PARALLEL_BATCH_THRESHOLD {
            let base_index = quad_index;
            let instances = batch.instances.as_slice();
            quad_index += instances.len();
            let num_chunks = worker_count
                .min(instances.len() / PARALLEL_BATCH_MIN_CHUNK)
                .max(1);
            if chunk_scratch.len() < num_chunks {
                chunk_scratch.resize_with(num_chunks, Vec::new);
            }
            let total_tested = std::sync::atomic::AtomicUsize::new(0);
            let total_culled = std::sync::atomic::AtomicUsize::new(0);
            let base_chunk = instances.len() / num_chunks;
            let remainder = instances.len() % num_chunks;
            crate::parallel::for_each_chunk_mut(
                &mut chunk_scratch[..num_chunks],
                1,
                |offset, slots| {
                    for (local_i, local_quads) in slots.iter_mut().enumerate() {
                        let chunk_idx = offset + local_i;
                        let start = chunk_idx * base_chunk + chunk_idx.min(remainder);
                        let len = base_chunk + usize::from(chunk_idx < remainder);
                        let end = start + len;
                        local_quads.clear();
                        let min_reserve = if view_clip.is_some() {
                            len.min(512)
                        } else {
                            len
                        };
                        if local_quads.capacity() < min_reserve {
                            local_quads.reserve(min_reserve);
                        }
                        let mut tested = 0usize;
                        let mut culled = 0usize;
                        let style = BatchInstanceStyle {
                            texture,
                            additive,
                            linear,
                            layer,
                            view_clip,
                        };
                        for (i, inst) in instances[start..end].iter().enumerate() {
                            push_batch_instance(
                                inst,
                                base_index + start + i,
                                style,
                                local_quads,
                                &mut tested,
                                &mut culled,
                            );
                        }
                        total_tested.fetch_add(tested, std::sync::atomic::Ordering::Relaxed);
                        total_culled.fetch_add(culled, std::sync::atomic::Ordering::Relaxed);
                    }
                },
            );
            statistics.tested_quads += total_tested.load(std::sync::atomic::Ordering::Relaxed);
            statistics.culled_sprites += total_culled.load(std::sync::atomic::Ordering::Relaxed);
            let additional: usize = chunk_scratch[..num_chunks].iter().map(Vec::len).sum();
            quads.reserve(additional);
            for local_quads in &mut chunk_scratch[..num_chunks] {
                quads.extend_from_slice(local_quads);
                local_quads.clear();
            }
        } else {
            let style = BatchInstanceStyle {
                texture,
                additive,
                linear,
                layer,
                view_clip,
            };
            for inst in &batch.instances {
                let current_index = quad_index;
                quad_index += 1;
                push_batch_instance(
                    inst,
                    current_index,
                    style,
                    quads,
                    &mut statistics.tested_quads,
                    &mut statistics.culled_sprites,
                );
            }
        }
    }
    statistics.emitted_quads = quads.len();
    Ok(())
}

/// Complete raw-presentation admission, including hidden weighted geometry.
pub(super) fn validate(entities: &[RenderEntity]) -> Result<(), String> {
    validate_and_deform(entities, false).map(|_| ())
}

type DeformedSpriteSkin = (usize, Vec<[f32; 2]>);

fn validate_and_deform(
    entities: &[RenderEntity],
    keep_active: bool,
) -> Result<(Vec<DeformedSpriteSkin>, usize, bool), String> {
    let mut count = 0;
    let mut vertices = 0;
    let mut primitives = 0;
    let mut active_cells = 0usize;
    let mut has_tilemap = false;
    let mut deformed = Vec::new();
    for (entity_index, e) in entities.iter().enumerate() {
        let sprite_tris = if let Some(s) = &e.sprite_skin {
            if e.sprite.is_none() || e.tilemap.is_some() || e.mesh_id.is_some() || e.skin.is_some()
            {
                return Err("Sprite skin needs exclusive sprite presentation".into());
            }
            count += 1;
            vertices += s.source.vertices.len();
            let tris = s.source.triangles.len();
            primitives += tris;
            if count > 128 || vertices > 32768 {
                return Err("Sprite skin presentation budget exceeded".into());
            }
            let points = engine_core::deform_sprite_skin(s, super::transform::entity_matrix(e))?;
            if keep_active
                && e.active
                && e.sprite
                    .as_ref()
                    .is_some_and(|sp| sp.tint[3] > 0. || e.surface.is_some())
            {
                deformed.push((entity_index, points));
            }
            tris
        } else {
            let n = usize::from(e.sprite.is_some());
            primitives += n;
            n
        };
        let tile_count = if let Some(m) = &e.tilemap {
            has_tilemap = true;
            m.tiles.len()
        } else {
            0
        };
        primitives += tile_count;
        if primitives > engine_model::MAX_2D_QUADS {
            return Err("2D source exceeds 65,536 primitives including skin triangles".into());
        }
        if e.active {
            active_cells = active_cells
                .checked_add(sprite_tris + tile_count)
                .ok_or("2D quad count overflow")?;
        }
    }
    Ok((deformed, active_cells, has_tilemap))
}

fn assemble_into<'a>(
    entities: &'a [RenderEntity],
    view_projection: Option<Mat4>,
    result: &mut Vec<Quad<'a>>,
) -> Result<VisibilityStatistics, String> {
    let mut chunk_scratch = Vec::new();
    assemble_into_with_scratch(entities, view_projection, result, &mut chunk_scratch, true)
}

fn assemble_into_with_scratch<'a>(
    entities: &'a [RenderEntity],
    view_projection: Option<Mat4>,
    result: &mut Vec<Quad<'a>>,
    chunk_scratch: &mut Vec<Vec<Quad<'a>>>,
    allow_parallel: bool,
) -> Result<VisibilityStatistics, String> {
    let (deformed_vec, count, has_tilemap) = validate_and_deform(entities, true)?;
    let mut deformed = deformed_vec.into_iter();
    // Admission always sees the full active source, even when every cell is offscreen.
    if count > engine_model::MAX_2D_QUADS {
        return Err("2D presentation exceeds 65,536 sprite/tile cells".into());
    }
    let mut statistics = VisibilityStatistics {
        source_cells: count,
        ..Default::default()
    };
    let view_clip = view_projection.map(ViewClip::new);
    // A large source no longer forces a large frame allocation when it is hidden.
    result.clear();
    let reserve_target = if view_clip.is_some() {
        count.min(256)
    } else {
        count
    };
    if result.capacity() < reserve_target {
        result.reserve(reserve_target - result.len());
    }
    let worker_count = crate::parallel::worker_count();
    if allow_parallel
        && !has_tilemap
        && deformed.len() == 0
        && count >= PARALLEL_ENTITY_SPRITE_THRESHOLD
        && worker_count > 1
    {
        let num_chunks = worker_count
            .min(entities.len() / PARALLEL_ENTITY_SPRITE_MIN_CHUNK)
            .max(1);
        if chunk_scratch.len() < num_chunks {
            chunk_scratch.resize_with(num_chunks, Vec::new);
        }
        let total_tested = std::sync::atomic::AtomicUsize::new(0);
        let total_culled = std::sync::atomic::AtomicUsize::new(0);
        let base_chunk = entities.len() / num_chunks;
        let remainder = entities.len() % num_chunks;
        crate::parallel::for_each_chunk_mut(
            &mut chunk_scratch[..num_chunks],
            1,
            |offset, slots| {
                for (local_i, local_quads) in slots.iter_mut().enumerate() {
                    let chunk_idx = offset + local_i;
                    let start = chunk_idx * base_chunk + chunk_idx.min(remainder);
                    let len = base_chunk + usize::from(chunk_idx < remainder);
                    let end = start + len;
                    local_quads.clear();
                    let mut tested = 0usize;
                    let mut culled = 0usize;
                    for entity in &entities[start..end] {
                        if !entity.active {
                            continue;
                        }
                        let Some(sprite) = &entity.sprite else {
                            continue;
                        };
                        if sprite.tint[3] <= 0. && entity.surface.is_none() {
                            continue;
                        }
                        let world = super::transform::entity_matrix(entity);
                        let model = sprite_model(sprite, world);
                        tested += 1;
                        if view_clip.is_none_or(|clip| clip.quad_visible(model)) {
                            let mut quad = sprite_quad_with_model(entity, sprite, model);
                            if let Some(view) = view_projection {
                                place_pixel_sprite(&mut quad, sprite, world, view);
                            }
                            local_quads.push(quad);
                        } else {
                            culled += 1;
                        }
                    }
                    total_tested.fetch_add(tested, std::sync::atomic::Ordering::Relaxed);
                    total_culled.fetch_add(culled, std::sync::atomic::Ordering::Relaxed);
                }
            },
        );
        statistics.tested_quads = total_tested.load(std::sync::atomic::Ordering::Relaxed);
        statistics.culled_sprites = total_culled.load(std::sync::atomic::Ordering::Relaxed);
        let additional: usize = chunk_scratch[..num_chunks].iter().map(Vec::len).sum();
        result.reserve(additional);
        for local_quads in &mut chunk_scratch[..num_chunks] {
            result.extend_from_slice(local_quads);
            local_quads.clear();
        }
        statistics.emitted_quads = result.len();
        return Ok(statistics);
    }
    for (entity_index, entity) in entities.iter().enumerate().filter(|(_, e)| e.active) {
        if let Some(sprite) = &entity.sprite {
            if sprite.tint[3] > 0. || entity.surface.is_some() {
                let world = super::transform::entity_matrix(entity);
                if let Some(skin) = &entity.sprite_skin {
                    let (deformed_index, points) = deformed
                        .next()
                        .expect("validated active sprite skin points");
                    debug_assert_eq!(deformed_index, entity_index);
                    for (index, t) in skin.source.triangles.iter().enumerate() {
                        let [a, b, c] = t.map(|i| {
                            let p = points[usize::from(i)];
                            Vec3::new(p[0], p[1], 0.)
                        });
                        if (b - a).cross(c - a).z.abs() < 1e-10 {
                            continue;
                        }
                        let model = world
                            * Mat4::from_cols(
                                (b - a).extend(0.),
                                (c - a).extend(0.),
                                Vec3::Z.extend(0.),
                                a.extend(1.),
                            );
                        statistics.tested_quads += 1;
                        if view_clip.is_some_and(|clip| !clip.quad_visible(model)) {
                            statistics.culled_sprites += 1;
                            continue;
                        }
                        let uv = t.map(|i| {
                            let mut uv = skin.source.vertices[usize::from(i)].uv;
                            if sprite.flip_x {
                                uv[0] = 1. - uv[0];
                            }
                            if sprite.flip_y {
                                uv[1] = 1. - uv[1];
                            }
                            [
                                sprite.uv_rect[0] + uv[0] * (sprite.uv_rect[2] - sprite.uv_rect[0]),
                                sprite.uv_rect[1] + uv[1] * (sprite.uv_rect[3] - sprite.uv_rect[1]),
                            ]
                        });
                        let mut quad = sprite_quad(entity, sprite, world);
                        quad.index = index;
                        quad.depth = world.transform_point3((a + b + c) / 3.).z;
                        quad.instance.model = model.to_cols_array_2d();
                        quad.instance.uv_rect = sprite.uv_rect;
                        quad.instance.triangle_uv01 = [uv[0][0], uv[0][1], uv[1][0], uv[1][1]];
                        quad.instance.triangle_uv2 = [uv[2][0], uv[2][1], 1., 0.];
                        // Weighted triangles keep the blend path: pixel fields do not apply.
                        quad.instance.pixel = [0.; 4];
                        result.push(quad);
                    }
                    continue;
                }
                let model = sprite_model(sprite, world);
                statistics.tested_quads += 1;
                if view_clip.is_none_or(|clip| clip.quad_visible(model)) {
                    let mut quad = sprite_quad_with_model(entity, sprite, model);
                    if let Some(view) = view_projection {
                        place_pixel_sprite(&mut quad, sprite, world, view);
                    }
                    result.push(quad);
                } else {
                    statistics.culled_sprites += 1;
                }
            }
        } else if let Some(map) = &entity.tilemap {
            if map.columns == 0 || map.atlas_columns == 0 || map.atlas_rows == 0 {
                return Err("Tilemap dimensions must be positive".into());
            }
            if map.tint[3] <= 0. && entity.surface.is_none() {
                continue;
            }
            let world = super::transform::entity_matrix(entity);
            let columns = map.columns as usize;
            let rows = map.tiles.len().div_ceil(columns);
            let clip = view_clip.map(|view| ClipTransform::from_view(view, world));
            let map_visibility = clip.as_ref().map_or(Visibility::Inside, |clip| {
                clip.classify(
                    [0., -(rows as f32) * map.tile_size[1]],
                    [columns as f32 * map.tile_size[0], 0.],
                )
            });
            if map_visibility == Visibility::Outside {
                statistics.skipped_tile_cells += map.tiles.len();
                continue;
            }
            let tile_basis = TilemapBasis::new(entity, map, world);
            // Fixed chunks need no cached authored state or invalidation. Reject
            // them before touching their cells or constructing per-tile models.
            // A wholly contained map retains the original row-major fast path.
            let chunk_size = if map_visibility == Visibility::Intersecting {
                16
            } else {
                columns.max(rows).max(1)
            };
            for first_row in (0..rows).step_by(chunk_size) {
                for first_column in (0..columns).step_by(chunk_size) {
                    let end_row = (first_row + chunk_size).min(rows);
                    let end_column = (first_column + chunk_size).min(columns);
                    let min = [
                        first_column as f32 * map.tile_size[0],
                        -(end_row as f32) * map.tile_size[1],
                    ];
                    let max = [
                        end_column as f32 * map.tile_size[0],
                        -(first_row as f32) * map.tile_size[1],
                    ];
                    let visibility = if map_visibility == Visibility::Inside {
                        Visibility::Inside
                    } else {
                        clip.as_ref()
                            .map_or(Visibility::Inside, |clip| clip.classify(min, max))
                    };
                    if visibility == Visibility::Outside {
                        // A raw presentation can contain a partial final row.
                        for row in first_row..end_row {
                            statistics.skipped_tile_cells += (end_column
                                .min(map.tiles.len().saturating_sub(row * columns)))
                            .saturating_sub(first_column);
                        }
                        continue;
                    }
                    for row in first_row..end_row {
                        for column in first_column..end_column {
                            let index = row * columns + column;
                            let Some(tile) = map.tiles.get(index) else {
                                continue;
                            };
                            statistics.visited_tile_cells += 1;
                            let Some(tile) = tile else {
                                continue;
                            };
                            if visibility != Visibility::Inside {
                                statistics.tested_quads += 1;
                            }
                            let min = [
                                column as f32 * map.tile_size[0],
                                -(row as f32 + 1.) * map.tile_size[1],
                            ];
                            let max = [
                                (column as f32 + 1.) * map.tile_size[0],
                                -(row as f32) * map.tile_size[1],
                            ];
                            if visibility == Visibility::Inside
                                || clip.as_ref().is_none_or(|clip| clip.visible(min, max))
                            {
                                result.push(tile_basis.quad(column, row, index, *tile));
                            } else {
                                statistics.culled_tile_quads += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    statistics.emitted_quads = result.len();
    Ok(statistics)
}

#[inline]
fn quad_cmp(a: &Quad<'_>, b: &Quad<'_>) -> std::cmp::Ordering {
    a.layer
        .cmp(&b.layer)
        .then_with(|| a.depth.total_cmp(&b.depth))
        .then_with(|| a.entity.cmp(b.entity))
        .then_with(|| a.index.cmp(&b.index))
}

/// Compact 16-byte cache-resident sort key matching [`quad_cmp`] bit-for-bit.
/// Keeps O(N log N) sorting inside L2/L3 cache without random dereferences into
/// the ~280-byte `Quad` array and with zero heap allocations via `sort_unstable`.
#[derive(Clone, Copy)]
pub(super) struct QuadSortKey {
    layer_depth: u64,
    index: u32,
    orig: u32,
}

#[inline(always)]
fn f32_total_key(v: f32) -> u32 {
    let bits = v.to_bits();
    let mask = (((bits as i32) >> 31) as u32) | 0x8000_0000;
    bits ^ mask
}

#[inline(always)]
fn pack_layer_depth(layer: i32, depth: f32) -> u64 {
    ((u64::from((layer as u32) ^ 0x8000_0000)) << 32) | u64::from(f32_total_key(depth))
}

/// Sprites and XY particles share one painter order; batching never changes it.
/// Uses a zero-allocation monotonic check first, and for large unsorted frames (>64 quads)
/// sorts compact 16-byte keys + in-place cycle permutation using caller-pooled scratch
/// storage to avoid moving ~280-byte `Quad` structs O(N log N) times or allocating per frame.
pub(super) fn sort_quads_with_scratch(result: &mut [Quad<'_>], keys: &mut Vec<QuadSortKey>) {
    #[cfg(feature = "allocation-tracing")]
    let _preparation = crate::allocation_probe::PreparationScope::new(2);
    #[cfg(feature = "allocation-tracing")]
    let mut comparisons = 0;
    let mut already_sorted = true;
    let mut all_empty_entity = true;
    let mut u32_indices = true;
    if let Some(first) = result.first() {
        all_empty_entity &= first.entity.is_empty();
        u32_indices &= first.index <= u32::MAX as usize;
    }
    for i in 1..result.len() {
        let a = &result[i - 1];
        let b = &result[i];
        all_empty_entity &= b.entity.is_empty();
        u32_indices &= b.index <= u32::MAX as usize;
        if already_sorted {
            #[cfg(feature = "allocation-tracing")]
            {
                comparisons += 1;
            }
            if quad_cmp(a, b).is_gt() {
                already_sorted = false;
            }
        }
    }
    if !already_sorted {
        if result.len() <= 64 {
            // In-place insertion sort: zero heap allocations and 100% stable.
            for i in 1..result.len() {
                let mut j = i;
                while j > 0 {
                    #[cfg(feature = "allocation-tracing")]
                    {
                        comparisons += 1;
                    }
                    if quad_cmp(&result[j - 1], &result[j]).is_gt() {
                        result.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
        } else {
            keys.clear();
            keys.reserve(result.len());
            for (orig, q) in result.iter().enumerate() {
                keys.push(QuadSortKey {
                    layer_depth: pack_layer_depth(q.layer, q.depth),
                    index: q.index as u32,
                    orig: orig as u32,
                });
            }
            if all_empty_entity && u32_indices {
                keys.sort_unstable_by(|a, b| {
                    #[cfg(feature = "allocation-tracing")]
                    {
                        comparisons += 1;
                    }
                    a.layer_depth
                        .cmp(&b.layer_depth)
                        .then_with(|| a.index.cmp(&b.index))
                        .then_with(|| a.orig.cmp(&b.orig))
                });
            } else {
                keys.sort_unstable_by(|a, b| {
                    #[cfg(feature = "allocation-tracing")]
                    {
                        comparisons += 1;
                    }
                    a.layer_depth
                        .cmp(&b.layer_depth)
                        .then_with(|| {
                            result[a.orig as usize]
                                .entity
                                .cmp(result[b.orig as usize].entity)
                        })
                        .then_with(|| {
                            result[a.orig as usize]
                                .index
                                .cmp(&result[b.orig as usize].index)
                        })
                        .then_with(|| a.orig.cmp(&b.orig))
                });
            }
            // In-place cycle permutation moves each ~280B Quad at most once.
            for start in 0..keys.len() {
                let mut current = start;
                while keys[current].orig as usize != start {
                    let next = keys[current].orig as usize;
                    result.swap(current, next);
                    keys[current].orig = current as u32;
                    current = next;
                }
                keys[current].orig = current as u32;
            }
        }
    }
    #[cfg(feature = "allocation-tracing")]
    crate::allocation_probe::record_sort(0, result.len(), comparisons);
}

pub(super) fn sort_quads(result: &mut [Quad<'_>]) {
    let mut keys = Vec::new();
    sort_quads_with_scratch(result, &mut keys);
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

/// Only adjacent compatible quads are batched, preserving alpha composition.
#[cfg(test)]
pub(super) fn batches<'a>(quads: &[Quad<'a>]) -> Vec<QuadBatch<'a>> {
    let mut result: Vec<QuadBatch<'a>> = Vec::new();
    for (index, quad) in quads.iter().enumerate() {
        if let Some(last) = result.last_mut()
            && last.texture == quad.texture
            && last.linear == quad.linear
            && last.additive == quad.additive
            && last.surface == quad.surface
            && last.normal_texture == quad.normal_texture
            && last.emissive_texture == quad.emissive_texture
            && last.receiver_material == quad.receiver_material
        {
            last.end = index as u32 + 1;
            continue;
        }
        result.push(QuadBatch {
            texture: quad.texture,
            surface: quad.surface,
            normal_texture: quad.normal_texture,
            emissive_texture: quad.emissive_texture,
            receiver_material: quad.receiver_material,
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
        (t >= 0.
            && point.x >= 0.
            && point.x <= 1.
            && point.y >= 0.
            && point.y <= 1.
            && (quad.instance.triangle_uv2[2] == 0. || point.x + point.y <= 1.))
            .then_some(quad.entity)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_sprite_entity(
        id: &str,
        layer: i32,
        blend: &str,
        tint: [f32; 4],
    ) -> engine_core::RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": "Sprite",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "sprite": {
                "texture": "a".repeat(64),
                "layer": layer,
                "blend": blend,
                "tint": tint
            }
        }))
        .unwrap()
    }

    #[test]
    fn sprite_blend_additive_and_hdr_tint_propagate_to_quad_batches() {
        let entities = vec![
            test_sprite_entity("a", 0, "alpha", [1.0, 1.0, 1.0, 1.0]),
            test_sprite_entity("b", 0, "additive", [3.0, 1.5, 0.25, 0.8]),
            test_sprite_entity("c", 0, "additive", [2.0, 2.0, 2.0, 1.0]),
        ];
        let quads = quads(&entities).unwrap();
        assert_eq!(quads.len(), 3);
        assert!(!quads[0].additive);
        assert!(quads[1].additive);
        assert!(quads[2].additive);
        assert_eq!(quads[1].instance.tint, [3.0, 1.5, 0.25, 0.8]);

        let grouped = batches(&quads);
        assert_eq!(grouped.len(), 2);
        assert!(!grouped[0].additive);
        assert_eq!((grouped[0].start, grouped[0].end), (0, 1));
        assert!(grouped[1].additive);
        assert_eq!((grouped[1].start, grouped[1].end), (1, 3));
    }

    #[test]
    fn append_batch_quads_handles_over_entity_cap_culling_and_budget() {
        let mut instances = Vec::with_capacity(5001);
        for i in 0..5000 {
            instances.push(engine_model::SpriteInstance2d {
                id: i + 1,
                position: [
                    (i % 50) as f32 * 0.02 - 0.5,
                    (i / 50) as f32 * 0.01 - 0.5,
                    0.0,
                ],
                size: [0.2, 0.2],
                tint: [2.5, 1.0, 0.5, 1.0],
                ..Default::default()
            });
        }
        // One far-offscreen sprite that should be frustum-culled.
        instances.push(engine_model::SpriteInstance2d {
            id: 99999,
            position: [500.0, 500.0, 0.0],
            size: [1.0, 1.0],
            ..Default::default()
        });
        let batch_set = engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: "b".repeat(64),
                filter: "linear".into(),
                layer: 2,
                blend: engine_model::SpriteBlend::Additive,
                instances,
            }],
        };

        let camera = super::super::camera::Camera::authored_2d(
            Vec3::ZERO,
            10.0,
            10.0,
            [0.0; 4],
            [800.0, 600.0],
            800.0 / 600.0,
        );
        let vp = camera.matrix(800.0 / 600.0);
        let mut frame = extract_visible_quads(&[], vp).unwrap();
        append_batch_quads(&batch_set, Some(vp), &mut frame).unwrap();

        assert_eq!(frame.statistics.source_cells, 5001);
        assert_eq!(frame.statistics.culled_sprites, 1);
        assert_eq!(frame.statistics.emitted_quads, 5000);
        assert_eq!(frame.quads.len(), 5000);
        assert!(frame.quads[0].additive);
        assert!(frame.quads[0].linear);
        assert_eq!(frame.quads[0].instance.tint, [2.5, 1.0, 0.5, 1.0]);

        sort_quads(&mut frame.quads);
        let grouped = batches(&frame.quads);
        assert_eq!(grouped.len(), 1);
        assert_eq!((grouped[0].start, grouped[0].end), (0, 5000));

        // Combined budget enforcement: existing 1 scene sprite + 65,536 batch sprites exceeds 65,536.
        let one_entity = vec![test_sprite_entity("scene", 0, "alpha", [1.0; 4])];
        let mut over_frame = extract_visible_quads(&one_entity, vp).unwrap();
        let full_batch = engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: "b".repeat(64),
                instances: vec![
                    engine_model::SpriteInstance2d::default();
                    engine_model::MAX_2D_QUADS
                ],
                ..Default::default()
            }],
        };
        assert!(append_batch_quads(&full_batch, Some(vp), &mut over_frame).is_err());
    }

    #[test]
    fn sprite_shader_uses_gradient_sampling_for_mipmaps() {
        let src = include_str!("sprites.wgsl");
        assert!(src.contains("textureSampleGrad(_engine_atlas,_engine_atlas_sampler,uv,dpdx(effect.uv),dpdy(effect.uv))"));
        // Cutout outline prepass stays on mip 0.
        assert!(src.contains("textureSampleLevel(_engine_atlas,_engine_atlas_sampler,uv,0.).a"));
    }

    #[test]
    fn view_clip_matches_clip_transform_and_sorts_large_unsorted_quads() {
        let camera = super::super::camera::Camera::authored_2d(
            Vec3::new(3.5, -2.0, 0.0),
            12.0,
            12.0,
            [0.0; 4],
            [800.0, 600.0],
            800.0 / 600.0,
        );
        let vp = camera.matrix(800.0 / 600.0);
        let view_clip = ViewClip::new(vp);
        let models = [
            Mat4::from_translation(Vec3::new(3.5, -2.0, 0.0)),
            Mat4::from_translation(Vec3::new(200.0, 0.0, 0.0)),
            Mat4::from_translation(Vec3::new(-200.0, 0.0, 0.0)),
            Mat4::from_scale_rotation_translation(
                Vec3::new(2.5, 1.5, 1.0),
                glam::Quat::from_rotation_z(0.75),
                Vec3::new(9.0, -2.0, 0.0),
            ),
            Mat4::from_translation(Vec3::new(f32::NAN, 0.0, 0.0)),
        ];
        for model in models {
            let expected = ClipTransform::from_view(view_clip, model).visible([0., 0.], [1., 1.]);
            assert_eq!(view_clip.quad_visible(model), expected);
        }
        // Verify axis-aligned fast path matches general ViewClip::quad_visible bit-for-bit.
        for (x0, y0, z, sx, sy) in [
            (3.0, -2.5, 0.0, 1.0, 1.0),
            (200.0, 0.0, 0.0, 1.0, 1.0),
            (-200.0, 0.0, 0.0, 2.0, 2.0),
            (11.4, -2.0, 0.0, 0.5, 0.5),
            (f32::NAN, 0.0, 0.0, 1.0, 1.0),
        ] {
            let model = Mat4::from_cols(
                glam::Vec4::new(sx, 0., 0., 0.),
                glam::Vec4::new(0., sy, 0., 0.),
                glam::Vec4::Z,
                glam::Vec4::new(x0, y0, z, 1.),
            );
            assert_eq!(
                view_clip.quad_visible_axis_aligned(x0, y0, z, sx, sy),
                view_clip.quad_visible(model),
            );
        }

        // Exercise the >64 unsorted compact index sort + in-place cycle permutation path.
        let mut quads: Vec<Quad<'static>> = (0..128)
            .map(|i| {
                let layer = ((i * 37) % 11) as i32 - 5;
                let depth = ((i * 19) % 23) as f32 * 0.25;
                Quad {
                    entity: if i % 2 == 0 { "b" } else { "a" },
                    texture: Some("tex"),
                    surface: None,
                    normal_texture: None,
                    emissive_texture: None,
                    receiver_material: SpriteReceiverMaterial::default(),
                    additive: false,
                    linear: false,
                    layer,
                    depth,
                    index: 128 - i,
                    instance: Instance {
                        model: Mat4::IDENTITY.to_cols_array_2d(),
                        uv_rect: [0., 0., 1., 1.],
                        tint: [1.; 4],
                        lighting: [0.; 4],
                        triangle_uv01: [0.; 4],
                        triangle_uv2: [0.; 4],
                        pixel: [0.; 4],
                    },
                }
            })
            .collect();
        let mut expected_indices: Vec<usize> = (0..quads.len()).collect();
        expected_indices.sort_by(|&a, &b| quad_cmp(&quads[a], &quads[b]));
        let expected_order: Vec<usize> = expected_indices.iter().map(|&i| quads[i].index).collect();
        sort_quads(&mut quads);
        let actual_order: Vec<usize> = quads.iter().map(|q| q.index).collect();
        assert_eq!(actual_order, expected_order);
        assert!(quads.windows(2).all(|w| !quad_cmp(&w[0], &w[1]).is_gt()));
    }

    #[test]
    fn parallel_sprite_batches_match_sequential_bit_for_bit() {
        let instances: Vec<engine_model::SpriteInstance2d> = (0..8_192)
            .map(|i| {
                let f = i as f32;
                let offscreen = i % 5 == 0;
                engine_model::SpriteInstance2d {
                    position: [
                        if offscreen {
                            5000.0 + f
                        } else {
                            ((i % 97) as f32 - 48.0) * 0.2
                        },
                        (((i * 7) % 83) as f32 - 41.0) * 0.2,
                        (i % 16) as f32 * 0.01,
                    ],
                    size: [0.5 + (i % 4) as f32 * 0.25, 0.75 + (i % 3) as f32 * 0.25],
                    anchor: [0.5, 0.5],
                    rotation: if i % 3 == 0 {
                        0.0
                    } else {
                        (i % 360) as f32 * 0.017_453_3
                    },
                    uv_rect: [0.0, 0.0, 0.5, 0.5],
                    tint: if i % 17 == 0 {
                        [1.0, 1.0, 1.0, 0.0]
                    } else {
                        [1.0, 0.8, 0.6, 1.0]
                    },
                    flip_x: i % 2 == 1,
                    flip_y: i % 4 == 3,
                    ..Default::default()
                }
            })
            .collect();
        let batches = engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: "tex_horde".into(),
                layer: 2,
                blend: engine_model::SpriteBlend::Alpha,
                filter: "nearest".into(),
                instances,
            }],
        };
        let view = Mat4::orthographic_rh(-12.0, 12.0, -12.0, 12.0, -10.0, 10.0);

        let mut seq_quads = Vec::new();
        let mut seq_chunks = Vec::new();
        let mut seq_stats = VisibilityStatistics::default();
        append_validated_batch_quads_impl(
            &batches,
            Some(view),
            &mut seq_quads,
            &mut seq_chunks,
            &mut seq_stats,
            false,
        )
        .unwrap();

        let mut par_quads = Vec::new();
        let mut par_chunks = Vec::new();
        let mut par_stats = VisibilityStatistics::default();
        append_validated_batch_quads_impl(
            &batches,
            Some(view),
            &mut par_quads,
            &mut par_chunks,
            &mut par_stats,
            true,
        )
        .unwrap();

        assert_eq!(par_stats.source_cells, seq_stats.source_cells);
        assert_eq!(par_stats.tested_quads, seq_stats.tested_quads);
        assert_eq!(par_stats.culled_sprites, seq_stats.culled_sprites);
        assert_eq!(par_stats.emitted_quads, seq_stats.emitted_quads);
        assert_eq!(par_quads.len(), seq_quads.len());
        assert!(par_stats.culled_sprites > 0);
        assert!(par_quads.len() > 2_000);
        for (a, b) in par_quads.iter().zip(&seq_quads) {
            assert_eq!(a.index, b.index);
            assert_eq!(a.layer, b.layer);
            assert_eq!(a.depth.to_bits(), b.depth.to_bits());
            assert_eq!(
                a.instance.model.map(|c| c.map(f32::to_bits)),
                b.instance.model.map(|c| c.map(f32::to_bits))
            );
            assert_eq!(
                a.instance.uv_rect.map(f32::to_bits),
                b.instance.uv_rect.map(f32::to_bits)
            );
            assert_eq!(
                a.instance.tint.map(f32::to_bits),
                b.instance.tint.map(f32::to_bits)
            );
        }
    }

    #[test]
    fn rotated_2d_clip_and_compact_sort_key_match_reference_bit_for_bit() {
        let camera = super::super::camera::Camera::authored_2d(
            Vec3::new(1.5, -0.75, 0.0),
            10.0,
            10.0,
            [0.0; 4],
            [800.0, 600.0],
            800.0 / 600.0,
        );
        let view_clip = ViewClip::new(camera.matrix(800.0 / 600.0));
        for (i, &(tx, ty, z, sx, sy, angle)) in [
            (1.5, -0.75, 0.0, 1.0, 2.0, 0.4f32),
            (200.0, 0.0, 0.0, 1.5, 1.5, 1.1),
            (-200.0, -50.0, 0.0, 2.0, 1.0, -2.3),
            (8.1, -0.75, 0.0, 0.8, 0.4, 0.785),
            (f32::NAN, 0.0, 0.0, 1.0, 1.0, 0.5),
        ]
        .iter()
        .enumerate()
        {
            let (sin, cos) = angle.sin_cos();
            let xx = cos * sx;
            let xy = sin * sx;
            let yx = -sin * sy;
            let yy = cos * sy;
            let model = Mat4::from_cols(
                glam::Vec4::new(xx, xy, 0., 0.),
                glam::Vec4::new(yx, yy, 0., 0.),
                glam::Vec4::Z,
                glam::Vec4::new(tx, ty, z, 1.),
            );
            assert_eq!(
                view_clip.quad_visible_2d_rotated([tx, ty, z], [xx, xy], [yx, yy]),
                view_clip.quad_visible(model),
                "case {i}"
            );
        }
        // Verify f32_total_key agrees with f32::total_cmp across every IEEE-754 class.
        let special = [
            f32::from_bits(0xffff_ffff), // -NaN
            f32::NEG_INFINITY,
            -1e10,
            -1.0,
            -f32::MIN_POSITIVE,
            -f32::from_bits(1),
            -0.0,
            0.0,
            f32::from_bits(1),
            f32::MIN_POSITIVE,
            1.0,
            1e10,
            f32::INFINITY,
            f32::from_bits(0x7fc0_0000), // +qNaN
        ];
        for &a in &special {
            for &b in &special {
                assert_eq!(f32_total_key(a).cmp(&f32_total_key(b)), a.total_cmp(&b));
            }
        }
        // Verify pooled chunk scratch reuses backing allocations across repeated 4k batch frames.
        let batches = engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: "tex".into(),
                layer: 0,
                blend: engine_model::SpriteBlend::Alpha,
                filter: "nearest".into(),
                instances: vec![engine_model::SpriteInstance2d::default(); 4_096],
            }],
        };
        let mut quads = Vec::new();
        let mut chunk_scratch = Vec::new();
        let mut stats = VisibilityStatistics::default();
        append_validated_batch_quads_with_scratch(
            &batches,
            None,
            &mut quads,
            &mut chunk_scratch,
            &mut stats,
        )
        .unwrap();
        let ptrs_first: Vec<*const Quad<'_>> = chunk_scratch.iter().map(Vec::as_ptr).collect();
        let caps_first: Vec<usize> = chunk_scratch.iter().map(Vec::capacity).collect();
        quads.clear();
        stats = VisibilityStatistics::default();
        append_validated_batch_quads_with_scratch(
            &batches,
            None,
            &mut quads,
            &mut chunk_scratch,
            &mut stats,
        )
        .unwrap();
        let ptrs_second: Vec<*const Quad<'_>> = chunk_scratch.iter().map(Vec::as_ptr).collect();
        let caps_second: Vec<usize> = chunk_scratch.iter().map(Vec::capacity).collect();
        assert_eq!(ptrs_first, ptrs_second);
        assert_eq!(caps_first, caps_second);
        assert_eq!(quads.len(), 4_096);
    }

    #[test]
    fn wave49_ortho_view_clip_and_parallel_entity_sprites_match_sequential_bit_exact() {
        let ortho = Mat4::orthographic_rh(-5.0, 5.0, -4.0, 4.0, 0.1, 100.0)
            * Mat4::look_at_rh(
                Vec3::new(1.5, -0.75, 10.0),
                Vec3::new(1.5, -0.75, 0.0),
                Vec3::Y,
            );
        let fast_clip = ViewClip::new(ortho);
        assert!(fast_clip.ortho.is_some());
        let slow_clip = ViewClip {
            ortho: None,
            ..fast_clip
        };

        // 1) Ortho fast-accept/fast-reject must agree 100% with exact corners_visible across
        // interior, offscreen, boundary, negative-scale, rotated, and non-finite quads.
        for i in 0..1_200 {
            let x0 = ((i % 40) as f32 - 20.0) * 0.45;
            let y0 = ((i / 40) as f32 - 15.0) * 0.45;
            let z = match i % 7 {
                0 => -120.0,
                1 => 15.0,
                _ => ((i % 11) as f32 - 5.0) * 0.25,
            };
            let sx = if i % 9 == 0 { -0.8 } else { 0.8 };
            let sy = if i % 13 == 0 { -0.6 } else { 0.6 };
            assert_eq!(
                fast_clip.quad_visible_axis_aligned(x0, y0, z, sx, sy),
                slow_clip.quad_visible_axis_aligned(x0, y0, z, sx, sy),
                "axis-aligned mismatch at ({x0}, {y0}, {z}, {sx}, {sy})"
            );
            let angle = (i as f32) * 0.31;
            let (s, c) = angle.sin_cos();
            let (xx, xy, yx, yy) = (c * sx, s * sx, -s * sy, c * sy);
            assert_eq!(
                fast_clip.quad_visible_2d_rotated([x0, y0, z], [xx, xy], [yx, yy]),
                slow_clip.quad_visible_2d_rotated([x0, y0, z], [xx, xy], [yx, yy]),
                "rotated mismatch at ({x0}, {y0}, {z}, angle={angle})"
            );
            let model = Mat4::from_cols(
                glam::Vec4::new(xx, xy, 0., 0.),
                glam::Vec4::new(yx, yy, 0., 0.),
                glam::Vec4::Z,
                glam::Vec4::new(x0, y0, z, 1.),
            );
            assert_eq!(
                fast_clip.quad_visible(model),
                slow_clip.quad_visible(model),
                "quad_visible mismatch at i={i}"
            );
        }
        assert!(fast_clip.quad_visible_axis_aligned(f32::NAN, 0., 0., 1., 1.));
        assert!(fast_clip.quad_visible_axis_aligned(f32::INFINITY, 0., 0., 1., 1.));

        // 2) Parallel entity-sprite assembly (>= 512 entities) matches sequential bit-for-bit
        // and reuses pooled chunk_scratch across steady-state frames.
        let entities: Vec<RenderEntity> = (0..1_024usize)
            .map(|i| {
                let x = ((i % 32) as f32 - 16.0) * 0.7;
                let y = ((i / 32) as f32 - 16.0) * 0.7;
                let angle = if i.is_multiple_of(3) {
                    0.0
                } else {
                    (i as f32) * 0.19
                };
                let (s, c) = (angle * 0.5).sin_cos();
                serde_json::from_value(serde_json::json!({
                    "id": format!("e8490000-0000-4000-8000-{i:012}"),
                    "label": format!("S{i}"),
                    "kind": "none",
                    "translation": [x, y, (i % 5) as f32 * 0.1],
                    "rotation": [0.0, 0.0, s, c],
                    "scale": [1.0, 1.0, 1.0],
                    "color": [1.0, 1.0, 1.0],
                    "role": "object",
                    "active": !i.is_multiple_of(19),
                    "sprite": {
                        "texture": "a".repeat(64),
                        "size": [0.6, 0.8],
                        "anchor": [0.5, 0.5],
                        "tint": [1.0, 0.8, 0.6, if i.is_multiple_of(23) { 0.0 } else { 1.0 }],
                        "layer": (i % 7) as i32 - 3,
                        "flip_x": i.is_multiple_of(4),
                        "flip_y": i.is_multiple_of(6)
                    }
                }))
                .unwrap()
            })
            .collect();

        let mut seq_quads = Vec::new();
        let mut seq_chunks = Vec::new();
        let seq_stats = assemble_into_with_scratch(
            &entities,
            Some(ortho),
            &mut seq_quads,
            &mut seq_chunks,
            false,
        )
        .unwrap();
        let mut par_quads = Vec::new();
        let mut par_chunks = Vec::new();
        let par_stats = assemble_into_with_scratch(
            &entities,
            Some(ortho),
            &mut par_quads,
            &mut par_chunks,
            true,
        )
        .unwrap();
        assert_eq!(par_stats.source_cells, seq_stats.source_cells);
        assert_eq!(par_stats.tested_quads, seq_stats.tested_quads);
        assert_eq!(par_stats.culled_sprites, seq_stats.culled_sprites);
        assert_eq!(par_stats.emitted_quads, seq_stats.emitted_quads);
        assert!(par_stats.culled_sprites > 200 && par_stats.emitted_quads > 100);
        assert_eq!(par_quads.len(), seq_quads.len());
        for (a, b) in par_quads.iter().zip(&seq_quads) {
            assert_eq!(a.entity, b.entity);
            assert_eq!(a.layer, b.layer);
            assert_eq!(a.depth.to_bits(), b.depth.to_bits());
            assert_eq!(a.index, b.index);
            assert_eq!(
                bytemuck::bytes_of(&a.instance),
                bytemuck::bytes_of(&b.instance)
            );
        }

        // Steady-state reuse keeps exact same chunk_scratch pointers/capacities.
        let ptrs_a: Vec<*const Quad<'_>> = par_chunks.iter().map(Vec::as_ptr).collect();
        let caps_a: Vec<usize> = par_chunks.iter().map(Vec::capacity).collect();
        let _ = assemble_into_with_scratch(
            &entities,
            Some(ortho),
            &mut par_quads,
            &mut par_chunks,
            true,
        )
        .unwrap();
        let ptrs_b: Vec<*const Quad<'_>> = par_chunks.iter().map(Vec::as_ptr).collect();
        let caps_b: Vec<usize> = par_chunks.iter().map(Vec::capacity).collect();
        assert_eq!(ptrs_a, ptrs_b);
        assert_eq!(caps_a, caps_b);

        // Painter sort preserves exact ordering parity.
        let mut keys_a = Vec::new();
        let mut keys_b = Vec::new();
        sort_quads_with_scratch(&mut seq_quads, &mut keys_a);
        sort_quads_with_scratch(&mut par_quads, &mut keys_b);
        for (a, b) in par_quads.iter().zip(&seq_quads) {
            assert_eq!(a.entity, b.entity);
            assert_eq!(a.layer, b.layer);
            assert_eq!(a.depth.to_bits(), b.depth.to_bits());
        }

        // 3) Mid-scale batch (768 sprites >= lowered PARALLEL_BATCH_THRESHOLD=512) matches sequential.
        let batches = engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: "b".repeat(64),
                layer: 1,
                blend: engine_model::SpriteBlend::Alpha,
                filter: "linear".into(),
                instances: (0..768u32)
                    .map(|i| engine_model::SpriteInstance2d {
                        id: i + 1,
                        position: [
                            ((i % 32) as f32 - 16.0) * 0.6,
                            ((i / 32) as f32 - 12.0) * 0.6,
                            (i % 9) as f32 * 0.05,
                        ],
                        size: [0.5, 0.5],
                        rotation: if i.is_multiple_of(2) {
                            0.0
                        } else {
                            i as f32 * 0.11
                        },
                        ..Default::default()
                    })
                    .collect(),
            }],
        };
        let mut b_seq = Vec::new();
        let mut b_par = Vec::new();
        let mut b_seq_stats = VisibilityStatistics::default();
        let mut b_par_stats = VisibilityStatistics::default();
        let mut b_chunks = Vec::new();
        append_validated_batch_quads_impl(
            &batches,
            Some(ortho),
            &mut b_seq,
            &mut Vec::new(),
            &mut b_seq_stats,
            false,
        )
        .unwrap();
        append_validated_batch_quads_impl(
            &batches,
            Some(ortho),
            &mut b_par,
            &mut b_chunks,
            &mut b_par_stats,
            true,
        )
        .unwrap();
        assert_eq!(b_par_stats.tested_quads, b_seq_stats.tested_quads);
        assert_eq!(b_par_stats.culled_sprites, b_seq_stats.culled_sprites);
        assert_eq!(b_par.len(), b_seq.len());
        for (a, b) in b_par.iter().zip(&b_seq) {
            assert_eq!(
                bytemuck::bytes_of(&a.instance),
                bytemuck::bytes_of(&b.instance)
            );
        }
    }
}
