//! Pixel-presentation stability (docs/pixel-presentation.md, "Stability"): entity
//! and group snap deltas, the authored texel-snapped shadow box, lazily allocated
//! shadow targets, the dither-fade lane mapping and their receipt.
use super::*;
use engine_model::{PixelSettings, ShadowSettings};
use glam::{DMat4, DVec3};
use std::borrow::Cow;

/// The orthographic primary view's pixel lattice: the view-plane axes and the
/// metres per internal pixel, the same grid the camera snap uses.
#[derive(Clone, Copy, Debug)]
pub(super) struct SnapView {
    right: DVec3,
    up: DVec3,
    step: f64,
}
impl SnapView {
    /// None for a perspective camera: snapping is ignored there.
    pub fn new(camera: &Camera, step: f64) -> Option<Self> {
        if camera.perspective {
            return None;
        }
        let (right, up) = basis(camera.yaw, camera.pitch);
        Some(Self { right, up, step })
    }
}

/// The camera's right and up vectors in f64. `camera_snap::basis` is private to
/// The module, which this package must not edit, so the same three lines live
/// here; the test below pins both to one lattice.
pub(super) fn basis(yaw: f32, pitch: f32) -> (DVec3, DVec3) {
    let (yaw, pitch) = (f64::from(yaw), f64::from(pitch));
    let back = DVec3::new(
        yaw.sin() * pitch.cos(),
        pitch.sin(),
        yaw.cos() * pitch.cos(),
    );
    let forward = -back;
    let right = forward.cross(DVec3::Y).normalize();
    (right, right.cross(forward).normalize())
}

/// The world-space move that puts `world_translation` on the nearest grid point of
/// the view plane. Depth along the view direction is untouched. Used
/// for sprite pivots and burst origins.
pub(super) fn snap_delta(world_translation: DVec3, view: &SnapView) -> DVec3 {
    camera_snap::snap_pixel(world_translation, view.right, view.up, view.step).0 - world_translation
}

fn world_translation(entity: &RenderEntity) -> DVec3 {
    entity_matrix(entity).w_axis.truncate().as_dvec3()
}

/// What one snapping pass did, for the receipt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SnapReceipt {
    /// Entities that declare `engine.pixel_snap@1`.
    pub declared: usize,
    /// Declared entities whose draw position was snapped.
    pub snapped: usize,
    pub groups: usize,
    pub groups_missing: usize,
    pub active: bool,
}
impl SnapReceipt {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "pixel_snap": if self.declared == 0 { "none" } else if self.active { "active" } else { "inactive" },
            "snap_entities": self.snapped,
            "snap_groups": self.groups,
            "snap_groups_missing": self.groups_missing,
        })
    }
}

/// Entities as drawn and picked: every `pixel_snap` entity moved by its own
/// delta, or by the group root's delta when `group` names one that exists. A
/// missing root (deleted under the retain policy) leaves its members unsnapped.
/// Nothing is cloned unless a position changes.
pub(super) fn snap_entities<'a>(
    entities: &'a [RenderEntity],
    view: Option<&SnapView>,
) -> (Cow<'a, [RenderEntity]>, SnapReceipt) {
    let mut declared = 0usize;
    let mut has_groups = false;
    for entity in entities {
        if let Some(snap) = &entity.pixel_snap {
            declared += 1;
            has_groups |= snap.group.is_some();
        }
    }
    let mut receipt = SnapReceipt {
        declared,
        ..SnapReceipt::default()
    };
    let Some(view) = view.filter(|_| receipt.declared > 0) else {
        return (Cow::Borrowed(entities), receipt);
    };
    receipt.active = true;
    let by_id: FastMap<&str, &RenderEntity> = if has_groups {
        entities.iter().map(|e| (e.id.as_str(), e)).collect()
    } else {
        FastMap::default()
    };
    let mut groups = FastSet::default();
    let mut missing = FastSet::default();
    let mut deltas = Vec::with_capacity(declared);
    let mut uuid_buf = [0u8; 45];
    for (index, entity) in entities.iter().enumerate() {
        let Some(snap) = &entity.pixel_snap else {
            continue;
        };
        let source = match snap.group {
            None => entity,
            Some(group) => {
                let id = group.hyphenated().encode_lower(&mut uuid_buf);
                match by_id.get(&*id) {
                    Some(root) => {
                        groups.insert(group);
                        root
                    }
                    None => {
                        missing.insert(group);
                        continue;
                    }
                }
            }
        };
        deltas.push((index, snap_delta(world_translation(source), view)));
    }
    receipt.groups = groups.len();
    receipt.groups_missing = missing.len();
    receipt.snapped = deltas.len();
    if deltas.is_empty() || deltas.iter().all(|(_, delta)| *delta == DVec3::ZERO) {
        return (Cow::Borrowed(entities), receipt);
    }
    let mut moved = entities.to_vec();
    for (index, delta) in deltas {
        if delta == DVec3::ZERO {
            continue;
        }
        let entity = &mut moved[index];
        let shift = |value: [f32; 3]| {
            let moved = DVec3::from_array(value.map(f64::from)) + delta;
            [moved.x as f32, moved.y as f32, moved.z as f32]
        };
        entity.translation = shift(entity.translation);
        if let Some(matrix) = &mut entity.world_matrix {
            let w = shift([matrix[3][0], matrix[3][1], matrix[3][2]]);
            matrix[3][..3].copy_from_slice(&w);
        }
    }
    (Cow::Owned(moved), receipt)
}

/// What the Bayer lane does for one entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Lane {
    /// No `engine.dither_fade@1`: the caller's own lane value (mesh LOD) stands.
    Unset,
    /// Coverage 0 through the complementary pattern: skip the draw.
    Skip,
    Value(f32),
}
pub(super) fn lane(entity: &RenderEntity) -> Lane {
    match entity.dither_fade.map(|fade| fade.lane()) {
        None => Lane::Unset,
        Some(None) => Lane::Skip,
        Some(Some(value)) => Lane::Value(value),
    }
}

fn shadow_box_projection(
    mut center: DVec3,
    xy_radius: f64,
    depth_radius: f64,
    map_size: u32,
    snap: bool,
    light_direction: Vec3,
) -> Mat4 {
    let direction = light_direction.as_dvec3().normalize();
    let up = if direction.y.abs() > 0.98 {
        DVec3::Z
    } else {
        DVec3::Y
    };
    if snap {
        let right = (-direction).cross(up).normalize();
        let up = right.cross(-direction).normalize();
        let texel = 2. * xy_radius / f64::from(map_size.max(1));
        let (a, b) = (center.dot(right) / texel, center.dot(up) / texel);
        center += right * ((a.round() - a) * texel) + up * ((b.round() - b) * texel);
    }
    let eye = center + direction * (depth_radius * 2. + 10.);
    let view = DMat4::look_at_rh(eye, center, up);
    let projection = DMat4::orthographic_rh(
        -xy_radius,
        xy_radius,
        -xy_radius,
        xy_radius,
        0.1,
        depth_radius * 4. + 20.,
    );
    Mat4::from_cols_array(&(projection * view).to_cols_array().map(|v| v as f32))
}

/// The authored directional light box: centred on `bounds.center`, spanning
/// `radius`, with its light-space (right, up) translation snapped to whole shadow
/// texels when `snap` is set, so a moving light box shifts the map by texels only.
pub(super) fn authored_projection(settings: &ShadowSettings, light_direction: Vec3) -> Mat4 {
    shadow_box_projection(
        DVec3::from_array(settings.bounds.center),
        settings.bounds.radius,
        settings.bounds.radius,
        settings.map_size,
        settings.snap,
        light_direction,
    )
}

/// Two-cascade authored directional projections `(near, far)` sharing the same
/// far depth span so distant casters still shadow receivers inside the near box.
/// The near cascade centres on `focus` clamped within the authored bounds so it
/// never drifts outside the far cascade, and snaps to its own finer texel grid.
pub(super) fn authored_cascade_projections(
    settings: &ShadowSettings,
    light_direction: Vec3,
    focus: Vec3,
    tile_size: u32,
) -> (Mat4, Mat4) {
    let bounds_center = DVec3::from_array(settings.bounds.center);
    let far_radius = settings.bounds.radius;
    let near_radius = (far_radius * f64::from(settings.cascade_split)).max(0.1);
    let max_offset = (far_radius - near_radius).max(0.0);
    let delta = focus.as_dvec3() - bounds_center;
    let near_center = bounds_center
        + DVec3::new(
            delta.x.clamp(-max_offset, max_offset),
            delta.y.clamp(-max_offset, max_offset),
            delta.z.clamp(-max_offset, max_offset),
        );
    let near = shadow_box_projection(
        near_center,
        near_radius,
        far_radius,
        tile_size,
        settings.snap,
        light_direction,
    );
    let far = shadow_box_projection(
        bounds_center,
        far_radius,
        far_radius,
        tile_size,
        settings.snap,
        light_direction,
    );
    (near, far)
}

/// Lazily allocated shadow targets. Until a frame needs one, a 1x1 depth texture
/// cleared to 1.0 stands in (everything lit); the real texture replaces it the
/// first time shadows are on and something casts (directional) or a local-light
/// plan has faces (atlas).
#[derive(Debug, Default)]
pub(super) struct ShadowAlloc {
    pub directional: Option<(u32, u32)>,
    pub local: Option<u32>,
    total_bytes: u64,
    authored: bool,
    /// The directional tile size the last frame asked for.
    wanted: u32,
    /// Number of directional shadow cascades active on the last frame (`1` or `2`).
    cascades: u32,
}
impl ShadowAlloc {
    fn bytes_square(size: Option<u32>) -> u64 {
        size.map_or(0, |size| u64::from(size) * u64::from(size) * 4)
    }
    fn bytes_2d(dims: Option<(u32, u32)>) -> u64 {
        dims.map_or(0, |(w, h)| u64::from(w) * u64::from(h) * 4)
    }
    /// Resident bytes of the allocated maps.
    pub fn resident_bytes(&self) -> u64 {
        Self::bytes_2d(self.directional) + Self::bytes_square(self.local)
    }
    /// Bytes ever allocated, for `render_targets.allocation_bytes`.
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }
}

impl SceneRenderer {
    /// The directional map size a frame with `settings` uses.
    pub(super) fn directional_shadow_size(&self, settings: Option<&ShadowSettings>) -> u32 {
        settings.map_or(self.shadow_size, |s| s.map_size.min(self.max_dimension))
    }

    /// `(cascades, tile_size, texture_width, texture_height)` for directional shadows.
    /// Single-cascade stays square (`tile x tile`); 2-cascade packs side-by-side (`2*tile x tile`)
    /// while respecting `max_dimension` on every WebGPU and WebGL2 adapter.
    pub(super) fn directional_shadow_layout(
        &self,
        settings: Option<&ShadowSettings>,
    ) -> (u32, u32, u32, u32) {
        let cascades = settings.map_or(1, |s| s.cascades.clamp(1, 2));
        let base = self.directional_shadow_size(settings);
        if cascades == 2 {
            let tile = base.min((self.max_dimension / 2).max(1));
            (2, tile, tile * 2, tile)
        } else {
            (1, base, base, base)
        }
    }

    /// The pixel lattice of the primary view, when snapping applies to it.
    pub(super) fn snap_view(&self, pixel: Option<&PixelSettings>) -> Option<SnapView> {
        SnapView::new(&self.camera, pixel?.pixel_world_size)
    }

    /// Entities as the live primary view shows and picks them.
    pub(super) fn snapped_for_queries<'a>(
        &self,
        entities: &'a [RenderEntity],
    ) -> Cow<'a, [RenderEntity]> {
        let pixel = self.pixel_state().map(|(settings, _)| settings);
        let view = self.snap_view(pixel.as_ref());
        let snapped = snap_entities(entities, view.as_ref()).0;
        self.with_pixel_sprites(
            snapped,
            view.as_ref(),
            pixel.map_or(0., |p| p.pixel_world_size),
        )
        .0
    }

    /// Allocate what this frame needs and rebind. Sizes only ever grow a texture
    /// from a placeholder or change it when the authored `map_size` or cascade layout changed.
    pub(super) fn ensure_shadow_targets(&mut self, directional: Option<(u32, u32)>, local: bool) {
        let mut changed = false;
        if let Some((width, height)) = directional
            && self.shadow_alloc.directional != Some((width, height))
        {
            let (tex, view) = shadow_depth_texture_and_view(
                &self.device,
                width,
                height,
                true,
                self.shadow_cache.static_copy_supported,
                "Directional shadow map",
            );
            self.shadow_depth_texture = tex;
            self.shadow_depth = view;
            self.shadow_depth_dirty = true;
            self.shadow_cache.invalidate_directional(true);
            self.shadow_alloc.directional = Some((width, height));
            self.shadow_alloc.total_bytes += ShadowAlloc::bytes_2d(Some((width, height)));
            changed = true;
        }
        if local && self.shadow_alloc.local.is_none() {
            let size = self.shadow_size;
            let (tex, view) = shadow_depth_texture_and_view(
                &self.device,
                size,
                size,
                true,
                self.shadow_cache.static_copy_supported,
                "Local point/spot shadow atlas",
            );
            self.local_shadow_depth_texture = tex;
            self.local_shadow_depth = view;
            self.local_shadow_depth_dirty = true;
            self.shadow_cache.invalidate_local(true);
            self.shadow_alloc.local = Some(size);
            self.shadow_alloc.total_bytes += ShadowAlloc::bytes_square(Some(size));
            changed = true;
        }
        if changed {
            self.shadow_group = self.shadow_bind_group();
            self.shadow_group_generation = self.shadow_group_generation.wrapping_add(1);
            self.opaque_bundles.invalidate();
        }
    }

    pub(super) fn shadow_bind_group(&self) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shadow comparison map"),
            layout: &self.shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.shadow_depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.local_shadow_depth),
                },
            ],
        })
    }

    /// Record the sizes a frame asked for, for the receipt.
    pub(super) fn note_shadow_frame(&mut self, authored: bool, wanted: u32, cascades: u32) {
        self.shadow_alloc.authored = authored;
        self.shadow_alloc.wanted = wanted;
        self.shadow_alloc.cascades = cascades.clamp(1, 2);
    }

    /// `capabilities_json()["shadows"]`.
    pub(super) fn shadow_receipt(&self) -> serde_json::Value {
        let alloc = &self.shadow_alloc;
        let wanted = if alloc.wanted == 0 {
            self.shadow_size
        } else {
            alloc.wanted
        };
        serde_json::json!({
            "mode": if alloc.authored { "authored" } else { "refit" },
            "map_size": wanted,
            "cascades": alloc.cascades.max(1),
            "local_atlas_size": self.shadow_size,
            "directional_allocated": alloc.directional.is_some(),
            "local_atlas_allocated": alloc.local.is_some(),
            "shadow_bytes": alloc.resident_bytes(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(id: &str, at: [f32; 3]) -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id, "label": id, "kind": "box", "translation": at,
            "rotation": [0., 0., 0., 1.], "scale": [1., 1., 1.], "color": [1., 1., 1.],
            "role": "prop", "active": true,
        }))
        .unwrap()
    }
    fn with_snap(mut e: RenderEntity, group: Option<&str>) -> RenderEntity {
        e.pixel_snap = Some(Box::new(engine_model::PixelSnap {
            group: group.map(|g| g.parse().unwrap()),
        }));
        e
    }
    const A: &str = "af000000-0000-4000-8000-00000000000a";
    const B: &str = "af000000-0000-4000-8000-00000000000b";
    const C: &str = "af000000-0000-4000-8000-00000000000c";

    fn ortho() -> Camera {
        Camera {
            perspective: false,
            ..Camera::default()
        }
    }
    fn view() -> SnapView {
        SnapView::new(&ortho(), 0.25).unwrap()
    }

    #[test]
    fn the_local_basis_snaps_to_the_same_lattice_as_the_camera() {
        // `resolve_pixel` snaps the camera target with PX-6b's own basis; the
        // entity delta must land on the identical lattice.
        let camera = Camera {
            yaw: 0.7,
            pitch: -0.5,
            target: Vec3::new(1.37, 0.21, -2.9),
            ..ortho()
        };
        let (snapped, _) = camera_snap::resolve_pixel(&camera, 0.25, true);
        let view = SnapView::new(&camera, 0.25).unwrap();
        let delta = snap_delta(camera.target.as_dvec3(), &view);
        assert!((camera.target.as_dvec3() + delta - snapped.target.as_dvec3()).length() < 1e-6);
    }

    #[test]
    fn group_members_share_one_delta_and_depth_is_untouched() {
        let view = SnapView::new(
            &Camera {
                yaw: 0.,
                pitch: 0.,
                ..ortho()
            },
            0.25,
        )
        .unwrap();
        let root = with_snap(entity(A, [0.1, 0.4, 3.3]), None);
        let wheel = with_snap(entity(B, [0.6, 0.3, 3.3]), Some(A));
        let free = entity(C, [0.1, 0.1, 0.1]);
        let list = [root.clone(), wheel.clone(), free.clone()];
        let (moved, receipt) = snap_entities(&list, Some(&view));
        let root_delta = moved[0].translation[0] - root.translation[0];
        let wheel_delta = moved[1].translation[0] - wheel.translation[0];
        assert!((root_delta - wheel_delta).abs() < 1e-6);
        assert!((moved[0].translation[0] - 0.0).abs() < 1e-6);
        assert!((moved[0].translation[1] - 0.5).abs() < 1e-6);
        assert_eq!(moved[0].translation[2], 3.3);
        assert_eq!(moved[2], free);
        assert_eq!(
            receipt,
            SnapReceipt {
                declared: 2,
                snapped: 2,
                groups: 1,
                groups_missing: 0,
                active: true
            }
        );
    }

    #[test]
    fn a_missing_group_root_draws_members_unsnapped_and_is_counted_once() {
        let wheels = [
            with_snap(entity(B, [0.6, 0.3, 0.]), Some(A)),
            with_snap(entity(C, [0.7, 0.3, 0.]), Some(A)),
        ];
        let (moved, receipt) = snap_entities(&wheels, Some(&view()));
        assert!(matches!(moved, Cow::Borrowed(_)));
        assert_eq!(receipt.groups_missing, 1);
        assert_eq!(receipt.snapped, 0);
        assert_eq!(receipt.json()["pixel_snap"], "active");
    }

    #[test]
    fn snapping_is_inactive_without_a_view_and_borrows_when_unused() {
        let list = [with_snap(entity(A, [0.1, 0.1, 0.]), None)];
        let (moved, receipt) = snap_entities(&list, None);
        assert!(matches!(moved, Cow::Borrowed(_)));
        assert_eq!(receipt.json()["pixel_snap"], "inactive");
        let plain = [entity(A, [0.1, 0.1, 0.])];
        assert_eq!(
            snap_entities(&plain, Some(&view())).1.json()["pixel_snap"],
            "none"
        );
    }

    #[test]
    fn dither_lane_skips_only_full_negative_fade() {
        let mut e = entity(A, [0.; 3]);
        assert_eq!(lane(&e), Lane::Unset);
        for (fade, expected) in [
            (0., Lane::Value(0.)),
            (0.25, Lane::Value(0.25)),
            (-0.75, Lane::Value(-0.25)),
            (-1., Lane::Skip),
        ] {
            e.dither_fade = Some(engine_model::DitherFade { fade });
            assert_eq!(lane(&e), expected);
        }
    }

    #[test]
    fn authored_box_translation_is_a_whole_number_of_shadow_texels() {
        let settings = ShadowSettings {
            bounds: engine_model::ShadowBounds {
                center: [0.123, 0.456, -0.789],
                radius: 9.,
            },
            map_size: 1024,
            snap: true,
            pcf_radius: 1.0,
            cascades: 1,
            cascade_split: 0.35,
            cascade_blend: 0.1,
        };
        let direction = Vec3::new(-0.5, 0.8, 0.35).normalize();
        let snapped = authored_projection(&settings, direction);
        // The world origin's light-space image is `-centre / texel` texels from the
        // box centre: whole texels once the centre is snapped, fractional if not.
        let texels = |m: Mat4| {
            let origin = m.project_point3(Vec3::ZERO);
            [origin.x, origin.y].map(|v| f64::from(v) * 512.)
        };
        let fraction = |t: f64| (t - t.round()).abs();
        assert!(texels(snapped).iter().all(|t| fraction(*t) < 2e-3));
        let unsnapped = authored_projection(
            &ShadowSettings {
                snap: false,
                ..settings
            },
            direction,
        );
        assert!(texels(unsnapped).iter().any(|t| fraction(*t) > 2e-2));
    }

    #[test]
    fn cascade_projections_snap_near_box_and_clamp_focus_within_far_bounds() {
        let settings = ShadowSettings {
            bounds: engine_model::ShadowBounds {
                center: [0.0, 0.0, 0.0],
                radius: 20.0,
            },
            map_size: 1024,
            snap: true,
            pcf_radius: 1.0,
            cascades: 2,
            cascade_split: 0.35,
            cascade_blend: 0.1,
        };
        let direction = Vec3::new(-0.5, 0.8, 0.35).normalize();
        let (near, far) =
            authored_cascade_projections(&settings, direction, Vec3::new(1.37, 0.0, -2.19), 1024);
        let texels = |m: Mat4| {
            let origin = m.project_point3(Vec3::ZERO);
            [origin.x, origin.y].map(|v| f64::from(v) * 512.)
        };
        let fraction = |t: f64| (t - t.round()).abs();
        assert!(texels(near).iter().all(|t| fraction(*t) < 2e-3));
        assert!(texels(far).iter().all(|t| fraction(*t) < 2e-3));
        // A point near the clamped focus stays inside both near and far NDC boxes, while a point
        // at distance 15 falls outside the near cascade (radius 7) yet remains inside the far cascade.
        let near_pt = near.project_point3(Vec3::new(1.37, 0.0, -2.19));
        assert!(near_pt.x.abs() < 0.25 && near_pt.y.abs() < 0.25);
        let far_only = Vec3::new(15.0, 0.0, 0.0);
        let in_near = near.project_point3(far_only);
        let in_far = far.project_point3(far_only);
        assert!(in_near.x.abs() > 1.0 || in_near.y.abs() > 1.0);
        assert!(in_far.x.abs() < 1.0 && in_far.y.abs() < 1.0);
        // Far-out focus clamps inside the authored bounds so near never leaves far.
        let (clamped_near, _) =
            authored_cascade_projections(&settings, direction, Vec3::new(500.0, 0.0, 0.0), 1024);
        let edge_pt = clamped_near.project_point3(Vec3::new(13.0, 0.0, 0.0));
        assert!(edge_pt.x.abs() < 0.25 && edge_pt.y.abs() < 0.25);
    }
}
