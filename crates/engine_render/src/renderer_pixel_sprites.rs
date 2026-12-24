//! Pixel sprites in 3D (docs/pixel-presentation.md, "Pixel sprites in 3D"): the
//! frame-pixel size, the camera-plane basis, the corner snap, and the receipt.
//!
//! The pass rewrites the primary view's entities before quads are assembled, so
//! sprite clips, culling, painter order, rectangle picking and bounds all see the
//! rectangle that is drawn. Pivot depth, the cutout flag and the cutout batch are
//! quad lanes (`renderer_sprites.rs`) and draws (`renderer.rs`).
use super::*;
use engine_core::Sprite;
use engine_model::{SpriteAlpha, SpriteDepth, SpriteOrientation};
use glam::DVec3;
use std::borrow::Cow;

/// What the pass needs from the renderer. `pixel_world_size` is positive exactly in
/// pixel mode, which is where `pixel_scale` applies (perspective or orthographic);
/// `view` is present only in orthographic pixel mode, where the corner snap applies.
pub(super) struct Context<'a> {
    /// A texture's real size in texels, by asset id.
    pub texture_size: &'a dyn Fn(&str) -> Option<[u32; 2]>,
    pub pixel_world_size: f64,
    pub view: Option<&'a stability::SnapView>,
    /// The primary camera's right and up in f64.
    pub axes: (DVec3, DVec3),
}

/// What one pass did, for `capabilities_json()["pixel_sprites"]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Receipt {
    pub sprites: usize,
    pub camera_plane: usize,
    pub cutout: usize,
    pub pivot: usize,
    pub pixel_scale: usize,
    pub snapped: usize,
    pub active: bool,
}
impl Receipt {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "sprites": self.sprites,
            "camera_plane": self.camera_plane,
            "cutout": self.cutout,
            "pivot": self.pivot,
            "pixel_scale": if self.active { "active" } else { "inactive" },
            "snapped": self.snapped,
        })
    }
}

/// The frame's size in texels: the `uv_rect` extent (flips only swap its corners)
/// times the texture's real size.
pub(super) fn frame_pixels(uv_rect: [f32; 4], texture: [u32; 2]) -> [u32; 2] {
    let extent = |low: f32, high: f32, size: u32| {
        ((f64::from(high) - f64::from(low)).abs() * f64::from(size))
            .round()
            .max(1.) as u32
    };
    [
        extent(uv_rect[0], uv_rect[2], texture[0]),
        extent(uv_rect[1], uv_rect[3], texture[1]),
    ]
}

/// The world move that puts the quad's min corner (`world * -anchor * size`) on the
/// pixel lattice. Snapping the corner, not the pivot, keeps odd frames on whole texels.
pub(super) fn corner_delta(
    world: Mat4,
    anchor: [f32; 2],
    size: [f32; 2],
    view: &stability::SnapView,
) -> DVec3 {
    let corner = world.transform_point3(Vec3::new(-anchor[0] * size[0], -anchor[1] * size[1], 0.));
    stability::snap_delta(corner.as_dvec3(), view)
}

/// The primary view's entities with every pixel sprite resolved to the rectangle it
/// is drawn at; borrowed untouched when none is present.
pub(super) fn resolve<'a>(
    entities: &'a [RenderEntity],
    context: &Context<'_>,
) -> (Cow<'a, [RenderEntity]>, Receipt) {
    let is_pixel = |entity: &RenderEntity| {
        entity.active
            && entity.sprite_skin.is_none()
            && entity
                .sprite
                .as_deref()
                .is_some_and(Sprite::is_pixel_sprite)
    };
    let mut receipt = Receipt::default();
    let mut moved: Option<Vec<RenderEntity>> = None;
    for (index, source) in entities.iter().enumerate() {
        if !is_pixel(source) {
            continue;
        }
        let sprite = source.sprite.as_ref().expect("pixel sprites have a sprite");
        receipt.sprites += 1;
        receipt.camera_plane += usize::from(sprite.orientation == SpriteOrientation::CameraPlane);
        receipt.cutout += usize::from(sprite.alpha == SpriteAlpha::Cutout);
        receipt.pivot += usize::from(sprite.depth == SpriteDepth::Pivot);
        let mut size = sprite.size;
        if sprite.pixel_scale
            && context.pixel_world_size > 0.
            && let Some(texture) = (context.texture_size)(&sprite.texture)
        {
            let frame = frame_pixels(sprite.uv_rect, texture);
            size = frame.map(|pixels| (f64::from(pixels) * context.pixel_world_size) as f32);
            receipt.pixel_scale += 1;
        }
        let mut world = entity_matrix(source);
        if sprite.orientation == SpriteOrientation::CameraPlane {
            let (right, up) = context.axes;
            let scale = |axis: glam::Vec4| f64::from(axis.truncate().length());
            let (sx, sy, sz) = (
                scale(world.x_axis),
                scale(world.y_axis),
                scale(world.z_axis),
            );
            let to_f32 = |v: DVec3| v.as_vec3().extend(0.);
            world = Mat4::from_cols(
                to_f32(right * sx),
                to_f32(up * sy),
                to_f32(right.cross(up).normalize() * sz),
                world.w_axis,
            );
        }
        let delta = context
            .view
            .map(|view| corner_delta(world, sprite.anchor, size, view));
        if let Some(delta) = delta {
            let shifted = world.w_axis.truncate().as_dvec3() + delta;
            world.w_axis = shifted.as_vec3().extend(1.);
            receipt.snapped += 1;
        }
        let entity = &mut moved.get_or_insert_with(|| entities.to_vec())[index];
        entity
            .sprite
            .as_mut()
            .expect("pixel sprites have a sprite")
            .size = size;
        entity.world_matrix = Some(world.to_cols_array_2d());
        entity.translation = world.w_axis.truncate().to_array();
    }
    receipt.active = receipt.pixel_scale > 0;
    (moved.map_or(Cow::Borrowed(entities), Cow::Owned), receipt)
}

impl SceneRenderer {
    /// Entities as the primary view draws and picks pixel sprites. `pixel_world_size`
    /// is 0 outside pixel mode; `view` is the pixel lattice (orthographic pixel mode
    /// only); the camera plane follows the live primary camera either way.
    pub(super) fn with_pixel_sprites<'a>(
        &self,
        entities: Cow<'a, [RenderEntity]>,
        view: Option<&stability::SnapView>,
        pixel_world_size: f64,
    ) -> (Cow<'a, [RenderEntity]>, Receipt) {
        if !entities
            .iter()
            .any(|e| e.sprite.as_deref().is_some_and(Sprite::is_pixel_sprite))
        {
            return (entities, Receipt::default());
        }
        let texture_size = |id: &str| self.textures.get(id).map(|texture| texture.size);
        let context = Context {
            texture_size: &texture_size,
            pixel_world_size,
            view,
            axes: stability::basis(self.camera.yaw, self.camera.pitch),
        };
        let (resolved, receipt) = resolve(&entities, &context);
        match resolved {
            Cow::Borrowed(_) => (entities, receipt),
            Cow::Owned(owned) => (Cow::Owned(owned), receipt),
        }
    }

    /// The cutout batches in the lit scene pass: opaque, depth written, after the
    /// meshes. A surface program's own cutout pipeline replaces the default.
    pub(super) fn draw_cutout_color(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batches: &[sprites::QuadBatch<'_>],
        materials: &[usize],
        material_table: &[MaterialKey],
        material_slots: &[usize],
        soft_group: &wgpu::BindGroup,
    ) {
        if batches.is_empty() {
            return;
        }
        pass.set_bind_group(0, self.active_camera_group(), &[]);
        pass.set_bind_group(3, soft_group, &[]);
        pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
        let mut last_program: Option<Option<interner::ProgramId>> = None;
        let mut last_texture: Option<(Option<&str>, bool)> = None;
        let mut last_material_slot: Option<usize> = None;
        let sample_count = self.post_passes.active_msaa_samples;
        for (batch, &material_index) in batches.iter().zip(materials) {
            let material = &material_table[material_index];
            if last_program != Some(material.program) {
                if let Some(id) = material.program {
                    let programs = self.programs.borrow();
                    pass.set_pipeline(
                        programs
                            .programs
                            .by_id(id)
                            .sprite_cutout_pipeline_for(self.active_hdr, sample_count),
                    );
                } else {
                    pass.set_pipeline(if sample_count == 4 {
                        &self.msaa_scene_pipelines().sprites_cutout
                    } else {
                        &self.scene_pipelines().sprites_cutout
                    });
                }
                last_program = Some(material.program);
            }
            let tex_key = (batch.texture, batch.linear);
            if last_texture != Some(tex_key) {
                pass.set_bind_group(1, self.quad_texture(batch), &[]);
                last_texture = Some(tex_key);
            }
            let slot = material_slots[material_index];
            if last_material_slot != Some(slot) {
                pass.set_bind_group(2, &self.materials.binding(slot).group, &[]);
                last_material_slot = Some(slot);
            }
            pass.draw(0..6, batch.start..batch.end);
        }
    }

    /// The same batches in the outline prepass: packed depth and the owner identity
    /// (zero for a sprite without an outline style, which still occludes). The
    /// prepass ignores a surface program's alpha: it shades only the atlas sample.
    pub(super) fn draw_cutout_prepass(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batches: &[sprites::QuadBatch<'_>],
        normals: bool,
    ) {
        if batches.is_empty() {
            return;
        }
        let scene = self.scene_pipelines();
        pass.set_pipeline(if normals {
            &scene.sprites_cutout_outline_normals
        } else {
            &scene.sprites_cutout_outline
        });
        pass.set_bind_group(0, self.active_camera_group(), &[]);
        pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
        let mut last_texture: Option<(Option<&str>, bool)> = None;
        for batch in batches {
            let tex_key = (batch.texture, batch.linear);
            if last_texture != Some(tex_key) {
                pass.set_bind_group(1, self.quad_texture(batch), &[]);
                last_texture = Some(tex_key);
            }
            pass.draw(0..6, batch.start..batch.end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> stability::SnapView {
        let camera = Camera {
            perspective: false,
            yaw: 0.,
            pitch: 0.,
            ..Camera::default()
        };
        stability::SnapView::new(&camera, 0.25).unwrap()
    }

    /// scripts/check-sprite-culling-browser.mjs asserts `instance_upload_bytes` as quads
    /// times this stride; a change to `Instance` has to update both.
    #[test]
    fn sprite_instance_stride_matches_the_browser_culling_check() {
        assert_eq!(std::mem::size_of::<sprites::Instance>(), 160);
    }

    #[test]
    fn frame_pixels_come_from_uv_rect_and_texture_size() {
        assert_eq!(frame_pixels([0., 0., 0.25, 0.375], [64, 64]), [16, 24]);
        // The renderer swaps corners for flips; the size is the same.
        assert_eq!(frame_pixels([0.25, 0.375, 0., 0.], [64, 64]), [16, 24]);
        assert_eq!(
            frame_pixels([0.25, 0., 0.484375, 0.359375], [64, 64]),
            [15, 23]
        );
        assert_eq!(frame_pixels([0., 0., 1., 1.], [48, 80]), [48, 80]);
    }

    /// Perspective pixel mode has no lattice (`view` is None) but is still pixel
    /// mode: `pixel_scale` replaces the authored size with frame × pixel_world_size.
    #[test]
    fn pixel_scale_follows_pixel_mode_not_the_orthographic_lattice() {
        let mut entity: RenderEntity = serde_json::from_value(serde_json::json!({
            "id": "af000000-0000-4000-8000-0000000000a1", "label": "sprite", "kind": "sprite",
            "translation": [0.3, 0.7, 2.], "rotation": [0., 0., 0., 1.], "scale": [1., 1., 1.],
            "color": [1., 1., 1.], "role": "prop", "active": true,
        }))
        .unwrap();
        entity.sprite = Some(Box::new(Sprite {
            texture: "atlas".into(),
            size: [1., 1.],
            uv_rect: [0., 0., 0.25, 0.375],
            pixel_scale: true,
            ..Sprite::default()
        }));
        let texture_size = |id: &str| (id == "atlas").then_some([64, 64]);
        let resolved = |pixel_world_size: f64| {
            let context = Context {
                texture_size: &texture_size,
                pixel_world_size,
                view: None,
                axes: stability::basis(0., 0.),
            };
            let (entities, receipt) = resolve(std::slice::from_ref(&entity), &context);
            (
                entities[0].sprite.as_ref().unwrap().size,
                entities[0].translation,
                receipt,
            )
        };

        let (size, translation, receipt) = resolved(0.25);
        assert_eq!(size, [4., 6.], "16x24 texels at 0.25 m");
        assert_eq!(receipt.json()["pixel_scale"], "active");
        assert_eq!((receipt.pixel_scale, receipt.snapped), (1, 0));
        assert_eq!(translation, [0.3, 0.7, 2.], "no lattice, no corner snap");

        // Pixel mode off: the authored size stands.
        let (size, _, receipt) = resolved(0.);
        assert_eq!(size, [1., 1.]);
        assert_eq!(receipt.json()["pixel_scale"], "inactive");
    }

    #[test]
    fn the_corner_lands_on_the_lattice_so_the_frame_covers_whole_pixels() {
        let view = view();
        let step = 0.25_f64;
        for frame in [[16_u32, 24], [15, 23]] {
            let size = frame.map(|pixels| (f64::from(pixels) * step) as f32);
            for rx in [-0.5, -0.25, 0., 0.25, 0.49] {
                for ry in [-0.5, -0.25, 0., 0.25, 0.49] {
                    // The pivot sits `r` texels off the lattice; the anchor is the centre.
                    let at = Vec3::new(((3. + rx) * step) as f32, ((-5. + ry) * step) as f32, 2.);
                    let world = Mat4::from_translation(at);
                    let delta = corner_delta(world, [0.5, 0.5], size, &view);
                    let corner = world
                        .transform_point3(Vec3::new(-0.5 * size[0], -0.5 * size[1], 0.))
                        .as_dvec3()
                        + delta;
                    let far = corner + DVec3::new(f64::from(size[0]), f64::from(size[1]), 0.);
                    for value in [corner.x, corner.y, far.x, far.y] {
                        let texels = value / step;
                        assert!(
                            (texels - texels.round()).abs() < 1e-5,
                            "{frame:?} r=({rx},{ry}): {texels}"
                        );
                    }
                    assert_eq!(delta.z, 0., "depth is untouched");
                    assert!(delta.x.abs() <= step / 2. + 1e-9 && delta.y.abs() <= step / 2. + 1e-9);
                }
            }
        }
    }
}
