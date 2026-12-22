//! Analytical screen-space framing, overlap, and pixel-health reports for `kiln see`.
//!
//! Designed so an agent can inspect visual framing, visibility, HUD overlaps, and
//! rendered luminance balance with or without a GPU adapter.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const NEAR_CLIP_W: f32 = 1.0e-4;
const MAX_OVERLAP_ENTRIES: usize = 32;

/// Active camera parameters matching `engine_render`'s right-handed camera model.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CameraSpec {
    pub projection: String,
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub ortho_height: f32,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for CameraSpec {
    fn default() -> Self {
        Self {
            projection: "perspective".into(),
            target: [0.0, 0.0, 0.0],
            yaw: 0.62,
            pitch: 0.65,
            distance: 28.0,
            ortho_height: 22.0,
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.05,
            far: 4000.0,
        }
    }
}

impl CameraSpec {
    /// Construct a flat 2D orthographic camera matching `Camera::authored_2d`.
    pub fn authored_2d(
        center: [f32; 3],
        height: f32,
        minimum_width: f32,
        insets: [f32; 4],
        viewport: [f32; 2],
        aspect: f32,
    ) -> Self {
        let [width, viewport_height] = viewport;
        let [mut top, mut right, mut bottom, mut left] = insets;
        let horizontal = ((width - 1.0).max(0.0) / (left + right).max(1.0)).min(1.0);
        let vertical = ((viewport_height - 1.0).max(0.0) / (top + bottom).max(1.0)).min(1.0);
        left *= horizontal;
        right *= horizontal;
        top *= vertical;
        bottom *= vertical;
        let available_width = (width - left - right).max(1.0) / width.max(1.0);
        let available_height = (viewport_height - top - bottom).max(1.0) / viewport_height.max(1.0);
        let safe_aspect = aspect.max(1.0e-4);
        let ortho_height =
            (height / available_height).max(minimum_width / (safe_aspect * available_width));
        let ndc_x = (left - right) / width.max(1.0);
        let ndc_y = (bottom - top) / viewport_height.max(1.0);
        Self {
            projection: "2d".into(),
            target: [
                center[0] - ndc_x * ortho_height * safe_aspect * 0.5,
                center[1] - ndc_y * ortho_height * 0.5,
                center[2],
            ],
            yaw: 0.0,
            pitch: 0.0,
            ortho_height,
            ..Self::default()
        }
    }

    /// Frame a world-space AABB matching `Camera::frame`.
    pub fn frame_bounds(min: [f32; 3], max: [f32; 3], aspect: f32, flat_2d: bool) -> Self {
        let safe_aspect = aspect.max(1.0e-4);
        let target = [
            (min[0] + max[0]) * 0.5,
            (min[1] + max[1]) * 0.5,
            (min[2] + max[2]) * 0.5,
        ];
        if flat_2d {
            let ortho_height =
                ((max[1] - min[1]).max((max[0] - min[0]) / safe_aspect) * 1.15).clamp(0.1, 4000.0);
            let distance = ((max[2] - min[2]) * 0.5 + 10.0).clamp(0.1, 1800.0);
            return Self {
                projection: "2d".into(),
                target,
                yaw: 0.0,
                pitch: 0.0,
                distance,
                ortho_height,
                ..Self::default()
            };
        }
        let mut cam = Self {
            target,
            ..Self::default()
        };
        let dx = max[0] - min[0];
        let dy = max[1] - min[1];
        let dz = max[2] - min[2];
        let radius = ((dx * dx + dy * dy + dz * dz).sqrt() * 0.5).max(0.25);
        let half_fov = cam.fov_y * 0.5;
        let half_angle = half_fov.min((half_fov.tan() * safe_aspect).atan());
        cam.distance = (radius / half_angle.sin().max(1.0e-4) * 1.2).clamp(0.1, 1800.0);
        cam.ortho_height = (radius * 2.5 / safe_aspect.min(1.0)).clamp(0.1, 4000.0);
        cam
    }

    /// Parse camera JSON emitted by `SceneRenderer::camera_json()` or user override.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let projection = value
            .get("projection")
            .and_then(Value::as_str)
            .ok_or("Camera projection must be perspective, orthographic, or 2d")?;
        if !matches!(projection, "perspective" | "orthographic" | "2d") {
            return Err("Camera projection must be perspective, orthographic, or 2d".into());
        }
        let target_arr = value
            .get("target")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 3)
            .ok_or("Camera target must be a 3-element array")?;
        let mut target = [0.0f32; 3];
        for (i, item) in target_arr.iter().enumerate() {
            let v = item
                .as_f64()
                .filter(|x| x.is_finite())
                .ok_or("Camera target must contain finite numbers")?;
            target[i] = v as f32;
        }
        let num = |key: &str, default: f32| -> Result<f32, String> {
            match value.get(key) {
                None | Some(Value::Null) => Ok(default),
                Some(v) => v
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .map(|x| x as f32)
                    .ok_or_else(|| format!("Camera {key} must be a finite number")),
            }
        };
        let defaults = Self::default();
        let flat_2d = projection == "2d";
        let yaw = if flat_2d {
            0.0
        } else {
            num("yaw", defaults.yaw)?
        };
        let pitch = if flat_2d {
            0.0
        } else {
            num("pitch", defaults.pitch)?
        };
        let distance = num("distance", defaults.distance)?;
        let ortho_height = num("ortho_height", defaults.ortho_height)?;
        let fov_y = num("fov_y", defaults.fov_y)?;
        let near = num("near", defaults.near)?;
        let far = num("far", defaults.far)?;
        if distance <= 0.0 || ortho_height <= 0.0 || near <= 0.0 || far <= near || fov_y <= 0.0 {
            return Err("Camera parameters are outside valid bounds".into());
        }
        Ok(Self {
            projection: projection.into(),
            target,
            yaw,
            pitch,
            distance,
            ortho_height,
            fov_y,
            near,
            far,
        })
    }

    pub fn is_perspective(&self) -> bool {
        self.projection == "perspective"
    }

    pub fn is_2d(&self) -> bool {
        self.projection == "2d"
    }

    pub fn eye(&self) -> [f32; 3] {
        let cp = self.pitch.cos();
        [
            self.target[0] + self.yaw.sin() * cp * self.distance,
            self.target[1] + self.pitch.sin() * self.distance,
            self.target[2] + self.yaw.cos() * cp * self.distance,
        ]
    }

    pub fn forward(&self) -> [f32; 3] {
        let eye = self.eye();
        normalize3([
            self.target[0] - eye[0],
            self.target[1] - eye[1],
            self.target[2] - eye[2],
        ])
    }

    /// Column-major view-projection matrix matching `glam::Mat4::perspective_rh` / `orthographic_rh`
    /// multiplied by `Mat4::look_at_rh(eye, target, Y)`.
    pub fn view_proj(&self, aspect: f32) -> [[f32; 4]; 4] {
        let safe_aspect = aspect.max(1.0e-4);
        let proj = if self.is_perspective() {
            perspective_rh(self.fov_y, safe_aspect, self.near, self.far)
        } else {
            let half = self.ortho_height * 0.5;
            orthographic_rh(
                -half * safe_aspect,
                half * safe_aspect,
                -half,
                half,
                self.near,
                self.far,
            )
        };
        let view = look_at_rh(self.eye(), self.target, [0.0, 1.0, 0.0]);
        mul_mat4(proj, view)
    }

    /// Project a world point to normalized `[x, y, depth_ndc]` in `[0,1]` screen space.
    /// Returns `None` when behind camera or outside `[near, far]`.
    pub fn project_point(&self, aspect: f32, point: [f32; 3]) -> Option<[f32; 3]> {
        let vp = self.view_proj(aspect);
        let clip = mul_mat4_vec4(vp, [point[0], point[1], point[2], 1.0]);
        if !clip.iter().all(|v| v.is_finite()) || clip[3] <= 0.0 {
            return None;
        }
        let inv_w = 1.0 / clip[3];
        let ndc_x = clip[0] * inv_w;
        let ndc_y = clip[1] * inv_w;
        let ndc_z = clip[2] * inv_w;
        if !(0.0..=1.0).contains(&ndc_z) {
            return None;
        }
        Some([ndc_x * 0.5 + 0.5, 0.5 - ndc_y * 0.5, ndc_z])
    }
}

/// Input description for one renderable 2D/3D entity in the scene.
#[derive(Clone, Debug)]
pub struct WorldEntityInput {
    pub entity_id: String,
    pub label: String,
    pub kind: String,
    pub role: String,
    pub is_focal: bool,
    pub local_min: [f32; 3],
    pub local_max: [f32; 3],
    pub world_matrix: [[f32; 4]; 4],
}

/// Input description for one UI element produced by `engine_features` layout.
#[derive(Clone, Debug)]
pub struct UiElementInput {
    pub entity_id: String,
    pub label: String,
    pub visible: bool,
    pub interactive: bool,
    pub z_index: i32,
    /// True if the element paints visible visuals, text, image, or interactive widget chrome.
    pub has_visual_content: bool,
    /// Optional parent UI entity ID from `UiLayout.parent` or ECS hierarchy, used to suppress
    /// false `hud_over_hud` warnings between a container panel and its own descendants.
    pub parent_id: Option<String>,
    /// Clipped/painted pixel rect `[x, y, width, height]` in viewport pixels.
    pub pixel_rect: [f32; 4],
    pub text_preview: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntityVisibility {
    Visible,
    Clipped,
    Offscreen,
    BehindCamera,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProjectedEntity {
    pub entity_id: String,
    pub label: String,
    pub kind: String,
    pub role: String,
    /// Clamped normalized `[x, y, width, height]` in `[0, 1]`, or `[0, 0, 0, 0]` if offscreen/behind.
    pub screen_rect: [f32; 4],
    /// Clamped viewport pixel `[x, y, width, height]`.
    pub pixel_rect: [f32; 4],
    /// Percentage of total viewport area covered (`0.0..=100.0`).
    pub coverage_pct: f32,
    /// Signed distance along camera forward axis from camera eye to entity center.
    pub depth: f32,
    pub visibility: EntityVisibility,
    #[serde(skip_serializing_if = "is_false", default)]
    pub is_focal: bool,
    #[serde(skip_serializing_if = "is_false", default)]
    pub camera_inside: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiElementReport {
    pub entity_id: String,
    pub label: String,
    pub visible: bool,
    pub interactive: bool,
    pub z_index: i32,
    pub screen_rect: [f32; 4],
    pub pixel_rect: [f32; 4],
    pub coverage_pct: f32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub text_preview: Option<String>,
    #[serde(skip)]
    has_visual_content: bool,
    #[serde(skip)]
    parent_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OverlapEntry {
    pub kind: String,
    pub a_id: String,
    pub a_label: String,
    pub b_id: String,
    pub b_label: String,
    pub intersection_rect: [f32; 4],
    pub iou: f32,
    /// Percentage of the target / smaller element covered by the overlap (`0.0..=100.0`).
    pub overlap_pct: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ImageHealth {
    pub mean_luminance: f32,
    pub min_luminance: f32,
    pub max_luminance: f32,
    pub dynamic_range: f32,
    pub p05_luminance: f32,
    pub p95_luminance: f32,
    pub non_black_pct: f32,
    pub all_black: bool,
    pub all_solid: bool,
    pub low_contrast: bool,
    pub edge_score: f32,
    pub luminance_grid_4x4: [[f32; 4]; 4],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScreenWarning {
    pub code: String,
    pub severity: String,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub entities: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScreenReport {
    pub viewport: [u32; 2],
    pub camera: CameraSpec,
    pub entity_counts: EntityCounts,
    pub entities: Vec<ProjectedEntity>,
    pub ui_elements: Vec<UiElementReport>,
    pub hud_overlaps: Vec<OverlapEntry>,
    pub entity_overlaps: Vec<OverlapEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_health: Option<ImageHealth>,
    pub warnings: Vec<ScreenWarning>,
    pub summary: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntityCounts {
    pub total: usize,
    pub visible: usize,
    pub clipped: usize,
    pub offscreen: usize,
    pub behind_camera: usize,
    pub ui_visible: usize,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Analyze an sRGB RGBA8 frame buffer for luminance distribution, contrast,
/// visual edge density, blank/black frame failure flags, and a 4x4 spatial luminance grid.
pub fn analyze_rgba_image_health(rgba: &[u8], width: u32, height: u32) -> ImageHealth {
    let w = width as usize;
    let h = height as usize;
    let pixel_count = w.saturating_mul(h);
    if pixel_count == 0 || rgba.len() < pixel_count.saturating_mul(4) {
        return ImageHealth {
            mean_luminance: 0.0,
            min_luminance: 0.0,
            max_luminance: 0.0,
            dynamic_range: 0.0,
            p05_luminance: 0.0,
            p95_luminance: 0.0,
            non_black_pct: 0.0,
            all_black: true,
            all_solid: true,
            low_contrast: false,
            edge_score: 0.0,
            luminance_grid_4x4: [[0.0; 4]; 4],
        };
    }

    let mut luma = vec![0.0f32; pixel_count];
    let mut hist = [0u64; 256];
    let mut sum = 0.0f64;
    let mut min_l = 1.0f32;
    let mut max_l = 0.0f32;
    let mut non_black = 0u64;
    let mut grid_sum = [[0.0f64; 4]; 4];
    let mut grid_cnt = [[0u64; 4]; 4];

    for y in 0..h {
        let gy = ((y * 4) / h).min(3);
        let row_base = y * w;
        for x in 0..w {
            let idx = row_base + x;
            let p = idx * 4;
            let r = f32::from(rgba[p]) / 255.0;
            let g = f32::from(rgba[p + 1]) / 255.0;
            let b = f32::from(rgba[p + 2]) / 255.0;
            let l = (0.2126 * r + 0.7152 * g + 0.0722 * b).clamp(0.0, 1.0);
            luma[idx] = l;
            sum += f64::from(l);
            if l < min_l {
                min_l = l;
            }
            if l > max_l {
                max_l = l;
            }
            if l >= 0.02 {
                non_black += 1;
            }
            let bin = ((l * 255.0).round() as usize).min(255);
            hist[bin] += 1;
            let gx = ((x * 4) / w).min(3);
            grid_sum[gy][gx] += f64::from(l);
            grid_cnt[gy][gx] += 1;
        }
    }

    let mean_l = (sum / pixel_count as f64) as f32;
    let dynamic_range = (max_l - min_l).max(0.0);
    let p05 = histogram_percentile(&hist, pixel_count as u64, 0.05);
    let p95 = histogram_percentile(&hist, pixel_count as u64, 0.95);
    let non_black_pct = (non_black as f64 / pixel_count as f64 * 100.0) as f32;

    let mut edge_sum = 0.0f64;
    let mut edge_count = 0u64;
    if w >= 2 && h >= 2 {
        for y in 0..(h - 1) {
            let row = y * w;
            let next_row = (y + 1) * w;
            for x in 0..(w - 1) {
                let c = luma[row + x];
                let dx = (luma[row + x + 1] - c).abs();
                let dy = (luma[next_row + x] - c).abs();
                edge_sum += f64::from((dx + dy) * 0.5);
                edge_count += 1;
            }
        }
    }
    let edge_score = if edge_count > 0 {
        (edge_sum / edge_count as f64) as f32
    } else {
        0.0
    };

    let mut grid = [[0.0f32; 4]; 4];
    for gy in 0..4 {
        for gx in 0..4 {
            grid[gy][gx] = if grid_cnt[gy][gx] > 0 {
                round3((grid_sum[gy][gx] / grid_cnt[gy][gx] as f64) as f32)
            } else {
                0.0
            };
        }
    }

    let all_black = max_l < 0.015;
    let all_solid = dynamic_range < 0.01;
    // A sparse dark-background scene (e.g. neon/space arcade or dungeon with bright focal
    // sprites/HUD) can have p95-p05 < 0.08 while still having high foreground-to-background
    // dynamic range. Only flag low_contrast when overall dynamic range is also narrow.
    let low_contrast = !all_solid && (p95 - p05) < 0.08 && dynamic_range < 0.35;

    ImageHealth {
        mean_luminance: round4(mean_l),
        min_luminance: round4(min_l),
        max_luminance: round4(max_l),
        dynamic_range: round4(dynamic_range),
        p05_luminance: round4(p05),
        p95_luminance: round4(p95),
        non_black_pct: round2(non_black_pct),
        all_black,
        all_solid,
        low_contrast,
        edge_score: round4(edge_score),
        luminance_grid_4x4: grid,
    }
}

fn histogram_percentile(hist: &[u64; 256], total: u64, frac: f64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    let target = ((total as f64 - 1.0) * frac).round().max(0.0) as u64;
    let mut acc = 0u64;
    for (bin, &count) in hist.iter().enumerate() {
        acc += count;
        if acc > target {
            return bin as f32 / 255.0;
        }
    }
    1.0
}

/// Project one world-space entity box through `camera` into viewport coordinates.
pub fn project_entity(
    camera: &CameraSpec,
    viewport: [u32; 2],
    input: &WorldEntityInput,
) -> ProjectedEntity {
    let w = viewport[0].max(1) as f32;
    let h = viewport[1].max(1) as f32;
    let aspect = w / h;
    let vp = camera.view_proj(aspect);
    let eye = camera.eye();
    let forward = camera.forward();

    let local_corners = aabb_corners(input.local_min, input.local_max);
    let mut world_corners = [[0.0f32; 3]; 8];
    let mut clip_corners = [[0.0f32; 4]; 8];
    let mut w_min = [f32::INFINITY; 3];
    let mut w_max = [f32::NEG_INFINITY; 3];
    for i in 0..8 {
        let wc = transform_point(input.world_matrix, local_corners[i]);
        world_corners[i] = wc;
        for axis in 0..3 {
            w_min[axis] = w_min[axis].min(wc[axis]);
            w_max[axis] = w_max[axis].max(wc[axis]);
        }
        clip_corners[i] = mul_mat4_vec4(vp, [wc[0], wc[1], wc[2], 1.0]);
    }
    let center = [
        (w_min[0] + w_max[0]) * 0.5,
        (w_min[1] + w_max[1]) * 0.5,
        (w_min[2] + w_max[2]) * 0.5,
    ];
    let depth = dot3(
        [center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]],
        forward,
    );
    let camera_inside = !camera.is_2d()
        && eye[0] >= w_min[0]
        && eye[0] <= w_max[0]
        && eye[1] >= w_min[1]
        && eye[1] <= w_max[1]
        && eye[2] >= w_min[2]
        && eye[2] <= w_max[2];

    let any_in_front = clip_corners
        .iter()
        .any(|c| c[3] > NEAR_CLIP_W && c[2] >= 0.0);
    let all_past_far = clip_corners
        .iter()
        .all(|c| c[3] > NEAR_CLIP_W && c[2] > c[3]);
    let all_behind_near = clip_corners
        .iter()
        .all(|c| c[3] <= NEAR_CLIP_W || c[2] < 0.0);

    if !any_in_front || all_behind_near {
        return ProjectedEntity {
            entity_id: input.entity_id.clone(),
            label: input.label.clone(),
            kind: input.kind.clone(),
            role: input.role.clone(),
            screen_rect: [0.0; 4],
            pixel_rect: [0.0; 4],
            coverage_pct: 0.0,
            depth: round3(depth),
            visibility: EntityVisibility::BehindCamera,
            is_focal: input.is_focal,
            camera_inside,
        };
    }
    if all_past_far {
        return ProjectedEntity {
            entity_id: input.entity_id.clone(),
            label: input.label.clone(),
            kind: input.kind.clone(),
            role: input.role.clone(),
            screen_rect: [0.0; 4],
            pixel_rect: [0.0; 4],
            coverage_pct: 0.0,
            depth: round3(depth),
            visibility: EntityVisibility::Offscreen,
            is_focal: input.is_focal,
            camera_inside,
        };
    }

    // Collect projected NDC points from all in-front corners plus near-plane clipped box edges.
    let mut sx_min = f32::INFINITY;
    let mut sy_min = f32::INFINITY;
    let mut sx_max = f32::NEG_INFINITY;
    let mut sy_max = f32::NEG_INFINITY;
    let mut depth_clipped = false;

    let mut push_clip = |c: [f32; 4]| {
        if c[3] > NEAR_CLIP_W && c.iter().all(|v| v.is_finite()) {
            let inv_w = 1.0 / c[3];
            let sx = c[0] * inv_w * 0.5 + 0.5;
            let sy = 0.5 - c[1] * inv_w * 0.5;
            sx_min = sx_min.min(sx);
            sy_min = sy_min.min(sy);
            sx_max = sx_max.max(sx);
            sy_max = sy_max.max(sy);
        }
    };

    for &c in &clip_corners {
        if c[3] > NEAR_CLIP_W && c[2] >= 0.0 && c[2] <= c[3] {
            push_clip(c);
        } else {
            depth_clipped = true;
        }
    }

    // Clip all 12 AABB edges against near plane (z >= 0, w >= NEAR_CLIP_W) so geometry
    // straddling the camera plane projects its exact visible screen footprint.
    const EDGES: [(usize, usize); 12] = [
        (0, 1),
        (2, 3),
        (4, 5),
        (6, 7),
        (0, 2),
        (1, 3),
        (4, 6),
        (5, 7),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    for (a, b) in EDGES {
        let ca = clip_corners[a];
        let cb = clip_corners[b];
        if let Some((pa, pb)) = clip_segment_near_far(ca, cb) {
            push_clip(pa);
            push_clip(pb);
        }
    }

    if !sx_min.is_finite() || !sy_min.is_finite() {
        return ProjectedEntity {
            entity_id: input.entity_id.clone(),
            label: input.label.clone(),
            kind: input.kind.clone(),
            role: input.role.clone(),
            screen_rect: [0.0; 4],
            pixel_rect: [0.0; 4],
            coverage_pct: 0.0,
            depth: round3(depth),
            visibility: EntityVisibility::Offscreen,
            is_focal: input.is_focal,
            camera_inside,
        };
    }

    let cx0 = sx_min.clamp(0.0, 1.0);
    let cy0 = sy_min.clamp(0.0, 1.0);
    let cx1 = sx_max.clamp(0.0, 1.0);
    let cy1 = sy_max.clamp(0.0, 1.0);
    let cw = (cx1 - cx0).max(0.0);
    let ch = (cy1 - cy0).max(0.0);

    // Zero-thickness axis-aligned planes (like flat 2D sprites or thin quads) can have small
    // non-zero width & height; treat strictly outside viewport bounds as offscreen.
    let outside = sx_max < 0.0 || sx_min > 1.0 || sy_max < 0.0 || sy_min > 1.0;
    let visibility = if outside || (cw <= 0.0 && ch <= 0.0) {
        EntityVisibility::Offscreen
    } else if depth_clipped || sx_min < 0.0 || sy_min < 0.0 || sx_max > 1.0 || sy_max > 1.0 {
        EntityVisibility::Clipped
    } else {
        EntityVisibility::Visible
    };

    let (screen_rect, pixel_rect, coverage_pct) = if visibility == EntityVisibility::Offscreen {
        ([0.0; 4], [0.0; 4], 0.0)
    } else {
        (
            [round4(cx0), round4(cy0), round4(cw), round4(ch)],
            [
                round1(cx0 * w),
                round1(cy0 * h),
                round1(cw * w),
                round1(ch * h),
            ],
            round2((cw * ch * 100.0).clamp(0.0, 100.0)),
        )
    };

    ProjectedEntity {
        entity_id: input.entity_id.clone(),
        label: input.label.clone(),
        kind: input.kind.clone(),
        role: input.role.clone(),
        screen_rect,
        pixel_rect,
        coverage_pct,
        depth: round3(depth),
        visibility,
        is_focal: input.is_focal,
        camera_inside,
    }
}

/// Assemble a complete structured screen report from camera, projected entities,
/// resolved UI layout elements, and optional rendered RGBA image health.
pub fn build_screen_report(
    viewport: [u32; 2],
    camera: CameraSpec,
    world_entities: &[WorldEntityInput],
    ui_inputs: &[UiElementInput],
    image_health: Option<ImageHealth>,
) -> ScreenReport {
    let w = viewport[0].max(1) as f32;
    let h = viewport[1].max(1) as f32;

    let mut entities: Vec<ProjectedEntity> = world_entities
        .iter()
        .map(|input| project_entity(&camera, viewport, input))
        .collect();
    // Deterministic ordering: visible/clipped first by depth (front-to-back), then offscreen/behind by id.
    entities.sort_by(|a, b| {
        visibility_rank(a.visibility)
            .cmp(&visibility_rank(b.visibility))
            .then_with(|| a.depth.total_cmp(&b.depth))
            .then_with(|| a.entity_id.cmp(&b.entity_id))
    });

    let mut ui_elements: Vec<UiElementReport> = ui_inputs
        .iter()
        .map(|ui| {
            let [px, py, pw, ph] = ui.pixel_rect;
            let x0 = (px / w).clamp(0.0, 1.0);
            let y0 = (py / h).clamp(0.0, 1.0);
            let x1 = ((px + pw) / w).clamp(0.0, 1.0);
            let y1 = ((py + ph) / h).clamp(0.0, 1.0);
            let nw = (x1 - x0).max(0.0);
            let nh = (y1 - y0).max(0.0);
            UiElementReport {
                entity_id: ui.entity_id.clone(),
                label: ui.label.clone(),
                visible: ui.visible && nw > 0.0 && nh > 0.0,
                interactive: ui.interactive,
                z_index: ui.z_index,
                screen_rect: [round4(x0), round4(y0), round4(nw), round4(nh)],
                pixel_rect: [
                    round1(x0 * w),
                    round1(y0 * h),
                    round1(nw * w),
                    round1(nh * h),
                ],
                coverage_pct: round2((nw * nh * 100.0).clamp(0.0, 100.0)),
                text_preview: ui.text_preview.clone(),
                has_visual_content: ui.has_visual_content,
                parent_id: ui.parent_id.clone(),
            }
        })
        .collect();
    ui_elements.sort_by(|a, b| {
        b.z_index
            .cmp(&a.z_index)
            .then_with(|| a.entity_id.cmp(&b.entity_id))
    });

    let hud_overlaps = detect_hud_overlaps(&ui_elements, &entities);
    let entity_overlaps = detect_entity_overlaps(&entities);

    let counts = EntityCounts {
        total: entities.len(),
        visible: entities
            .iter()
            .filter(|e| e.visibility == EntityVisibility::Visible)
            .count(),
        clipped: entities
            .iter()
            .filter(|e| e.visibility == EntityVisibility::Clipped)
            .count(),
        offscreen: entities
            .iter()
            .filter(|e| e.visibility == EntityVisibility::Offscreen)
            .count(),
        behind_camera: entities
            .iter()
            .filter(|e| e.visibility == EntityVisibility::BehindCamera)
            .count(),
        ui_visible: ui_elements.iter().filter(|u| u.visible).count(),
    };

    let warnings = collect_warnings(
        &counts,
        &entities,
        &ui_elements,
        &hud_overlaps,
        &entity_overlaps,
        image_health.as_ref(),
    );

    let summary = build_summary(&counts, &warnings, image_health.as_ref());

    ScreenReport {
        viewport,
        camera,
        entity_counts: counts,
        entities,
        ui_elements,
        hud_overlaps,
        entity_overlaps,
        image_health,
        warnings,
        summary,
    }
}

fn is_background_entity(e: &ProjectedEntity) -> bool {
    let role = e.role.to_ascii_lowercase();
    let label = e.label.to_ascii_lowercase();
    e.coverage_pct >= 80.0
        || matches!(
            role.as_str(),
            "ground" | "floor" | "sky" | "backdrop" | "background" | "terrain" | "environment"
        )
        || e.kind == "terrain"
        || e.kind == "tilemap"
        || label.contains("floor")
        || label.contains("ground")
        || label.contains("sky")
        || label.contains("backdrop")
        || label.contains("background")
}

fn is_foreground_hud_widget(u: &UiElementReport) -> bool {
    if !u.visible || u.coverage_pct <= 0.0 {
        return false;
    }
    // Skip transparent full-screen layout wrappers; keep painted widgets/text/panels.
    if u.coverage_pct >= 95.0 && !u.interactive && u.text_preview.is_none() {
        return false;
    }
    u.has_visual_content || u.interactive || u.text_preview.is_some()
}

fn detect_hud_overlaps(
    ui_elements: &[UiElementReport],
    entities: &[ProjectedEntity],
) -> Vec<OverlapEntry> {
    let mut overlaps = Vec::new();
    let active_ui: Vec<&UiElementReport> = ui_elements
        .iter()
        .filter(|u| is_foreground_hud_widget(u))
        .collect();

    // 1. HUD widget over visible/clipped foreground gameplay entity
    for ui in &active_ui {
        for entity in entities {
            if !matches!(
                entity.visibility,
                EntityVisibility::Visible | EntityVisibility::Clipped
            ) || entity.coverage_pct <= 0.0
                || is_background_entity(entity)
            {
                continue;
            }
            if let Some((inter, iou, pct_of_entity)) =
                rect_overlap(ui.screen_rect, entity.screen_rect, false)
                && (pct_of_entity >= 5.0 || iou >= 0.02)
            {
                overlaps.push(OverlapEntry {
                    kind: "hud_over_entity".into(),
                    a_id: ui.entity_id.clone(),
                    a_label: ui.label.clone(),
                    b_id: entity.entity_id.clone(),
                    b_label: entity.label.clone(),
                    intersection_rect: inter,
                    iou: round4(iou),
                    overlap_pct: round2(pct_of_entity),
                });
            }
        }
    }

    // 2. HUD widget over another HUD widget (skipping true ancestor/descendant UI pairs
    // and clear parent containers enclosing a smaller child when parent_id is unavailable)
    let parent_map: BTreeMap<&str, &str> = ui_elements
        .iter()
        .filter_map(|u| Some((u.entity_id.as_str(), u.parent_id.as_deref()?)))
        .collect();
    for i in 0..active_ui.len() {
        for j in (i + 1)..active_ui.len() {
            let a = active_ui[i];
            let b = active_ui[j];
            if is_ui_ancestor(&parent_map, &a.entity_id, &b.entity_id)
                || is_ui_ancestor(&parent_map, &b.entity_id, &a.entity_id)
            {
                continue;
            }
            let area_a = a.screen_rect[2] * a.screen_rect[3];
            let area_b = b.screen_rect[2] * b.screen_rect[3];
            if let Some((inter, iou, pct_of_smaller)) =
                rect_overlap(a.screen_rect, b.screen_rect, true)
            {
                let ratio = area_a.max(area_b) / area_a.min(area_b).max(1.0e-6);
                let likely_parent_container = pct_of_smaller >= 95.0 && ratio >= 2.2;
                if !likely_parent_container && (pct_of_smaller >= 10.0 || iou >= 0.05) {
                    overlaps.push(OverlapEntry {
                        kind: "hud_over_hud".into(),
                        a_id: a.entity_id.clone(),
                        a_label: a.label.clone(),
                        b_id: b.entity_id.clone(),
                        b_label: b.label.clone(),
                        intersection_rect: inter,
                        iou: round4(iou),
                        overlap_pct: round2(pct_of_smaller),
                    });
                }
            }
        }
    }

    overlaps.sort_by(|a, b| {
        b.overlap_pct
            .total_cmp(&a.overlap_pct)
            .then_with(|| b.iou.total_cmp(&a.iou))
            .then_with(|| a.a_id.cmp(&b.a_id))
            .then_with(|| a.b_id.cmp(&b.b_id))
    });
    overlaps.truncate(MAX_OVERLAP_ENTRIES);
    overlaps
}

fn detect_entity_overlaps(entities: &[ProjectedEntity]) -> Vec<OverlapEntry> {
    let fg: Vec<&ProjectedEntity> = entities
        .iter()
        .filter(|e| {
            matches!(
                e.visibility,
                EntityVisibility::Visible | EntityVisibility::Clipped
            ) && e.coverage_pct > 0.0
                && e.coverage_pct < 75.0
                && !is_background_entity(e)
        })
        .collect();

    let mut overlaps = Vec::new();
    for i in 0..fg.len() {
        for j in (i + 1)..fg.len() {
            let a = fg[i];
            let b = fg[j];
            if let Some((inter, iou, pct_of_smaller)) =
                rect_overlap(a.screen_rect, b.screen_rect, true)
                && (iou >= 0.15 || pct_of_smaller >= 35.0)
            {
                overlaps.push(OverlapEntry {
                    kind: "entity_over_entity".into(),
                    a_id: a.entity_id.clone(),
                    a_label: a.label.clone(),
                    b_id: b.entity_id.clone(),
                    b_label: b.label.clone(),
                    intersection_rect: inter,
                    iou: round4(iou),
                    overlap_pct: round2(pct_of_smaller),
                });
            }
        }
    }

    overlaps.sort_by(|a, b| {
        b.iou
            .total_cmp(&a.iou)
            .then_with(|| b.overlap_pct.total_cmp(&a.overlap_pct))
            .then_with(|| a.a_id.cmp(&b.a_id))
            .then_with(|| a.b_id.cmp(&b.b_id))
    });
    overlaps.truncate(MAX_OVERLAP_ENTRIES);
    overlaps
}

/// Returns `(intersection_rect, iou, overlap_pct)` where `overlap_pct` is either percentage
/// of `b` (`of_smaller = false`) or percentage of `min(area_a, area_b)` (`of_smaller = true`).
fn rect_overlap(a: [f32; 4], b: [f32; 4], of_smaller: bool) -> Option<([f32; 4], f32, f32)> {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    let iw = x1 - x0;
    let ih = y1 - y0;
    if iw <= 1.0e-5 || ih <= 1.0e-5 {
        return None;
    }
    let inter_area = iw * ih;
    let area_a = (a[2] * a[3]).max(1.0e-9);
    let area_b = (b[2] * b[3]).max(1.0e-9);
    let union_area = (area_a + area_b - inter_area).max(1.0e-9);
    let iou = (inter_area / union_area).clamp(0.0, 1.0);
    let denom = if of_smaller {
        area_a.min(area_b)
    } else {
        area_b
    };
    let overlap_pct = ((inter_area / denom) * 100.0).clamp(0.0, 100.0);
    Some((
        [round4(x0), round4(y0), round4(iw), round4(ih)],
        iou,
        overlap_pct,
    ))
}

fn collect_warnings(
    counts: &EntityCounts,
    entities: &[ProjectedEntity],
    ui_elements: &[UiElementReport],
    hud_overlaps: &[OverlapEntry],
    entity_overlaps: &[OverlapEntry],
    image_health: Option<&ImageHealth>,
) -> Vec<ScreenWarning> {
    let mut warnings = Vec::new();

    if let Some(health) = image_health {
        if health.all_black {
            warnings.push(ScreenWarning {
                code: "all_black_frame".into(),
                severity: "error".into(),
                message: format!(
                    "Rendered frame is completely black (max luminance {:.4}); check camera framing, lighting, or active meshes.",
                    health.max_luminance
                ),
                entities: vec![],
            });
        } else if health.all_solid {
            warnings.push(ScreenWarning {
                code: "all_solid_frame".into(),
                severity: "warning".into(),
                message: format!(
                    "Rendered frame is a uniform solid color (dynamic range {:.4}); scene geometry may be offscreen or occluded.",
                    health.dynamic_range
                ),
                entities: vec![],
            });
        } else if health.low_contrast {
            warnings.push(ScreenWarning {
                code: "low_contrast_frame".into(),
                severity: "warning".into(),
                message: format!(
                    "Rendered frame has very low contrast (p05={:.3}, p95={:.3}); consider stronger lighting or color separation.",
                    health.p05_luminance, health.p95_luminance
                ),
                entities: vec![],
            });
        }
    }

    if counts.total > 0 && counts.visible + counts.clipped == 0 {
        warnings.push(ScreenWarning {
            code: "zero_visible_entities".into(),
            severity: "warning".into(),
            message: format!(
                "None of the {} renderable entities are visible in the camera frustum ({} offscreen, {} behind camera).",
                counts.total, counts.offscreen, counts.behind_camera
            ),
            entities: vec![],
        });
    }

    let offscreen_focal: Vec<&ProjectedEntity> = entities
        .iter()
        .filter(|e| {
            e.is_focal
                && matches!(
                    e.visibility,
                    EntityVisibility::Offscreen | EntityVisibility::BehindCamera
                )
        })
        .collect();
    for focal in offscreen_focal {
        warnings.push(ScreenWarning {
            code: "focal_entity_offscreen".into(),
            severity: "warning".into(),
            message: format!(
                "Focal entity '{}' ({}) is {:?} (depth={:.2}).",
                focal.label, focal.entity_id, focal.visibility, focal.depth
            ),
            entities: vec![focal.entity_id.clone()],
        });
    }

    let clipped_into: Vec<&ProjectedEntity> = entities
        .iter()
        .filter(|e| e.camera_inside && !is_background_entity(e))
        .collect();
    if !clipped_into.is_empty() {
        let names: Vec<String> = clipped_into.iter().map(|e| e.label.clone()).collect();
        warnings.push(ScreenWarning {
            code: "camera_clipped_into_geometry".into(),
            severity: "warning".into(),
            message: format!(
                "Camera eye lies inside entity bounding box(es): {}.",
                names.join(", ")
            ),
            entities: clipped_into.iter().map(|e| e.entity_id.clone()).collect(),
        });
    }

    let focal_ids: BTreeSet<&str> = entities
        .iter()
        .filter(|e| e.is_focal)
        .map(|e| e.entity_id.as_str())
        .collect();
    let parent_map: BTreeMap<&str, &str> = ui_elements
        .iter()
        .filter_map(|u| Some((u.entity_id.as_str(), u.parent_id.as_deref()?)))
        .collect();
    struct CumulativeHudOverlap<'a> {
        entity_label: &'a str,
        total_pct: f32,
        hud_items: Vec<(&'a str, &'a str)>,
    }

    let mut warned_entities: BTreeSet<&str> = BTreeSet::new();
    let mut cumulative_hud_over_entity: BTreeMap<&str, CumulativeHudOverlap<'_>> = BTreeMap::new();

    for overlap in hud_overlaps {
        let is_focal = focal_ids.contains(overlap.b_id.as_str());
        let entity_threshold = if is_focal { 15.0 } else { 25.0 };
        let severe = (overlap.kind == "hud_over_entity" && overlap.overlap_pct >= entity_threshold)
            || (overlap.kind == "hud_over_hud" && overlap.overlap_pct >= 20.0);
        if severe {
            if overlap.kind == "hud_over_entity" {
                warned_entities.insert(overlap.b_id.as_str());
            }
            warnings.push(ScreenWarning {
                code: "severe_hud_overlap".into(),
                severity: "warning".into(),
                message: format!(
                    "HUD '{}' overlaps '{}' ({:.1}% covered, IoU {:.2}).",
                    overlap.a_label, overlap.b_label, overlap.overlap_pct, overlap.iou
                ),
                entities: vec![overlap.a_id.clone(), overlap.b_id.clone()],
            });
        } else if overlap.kind == "hud_over_entity" {
            let entry = cumulative_hud_over_entity
                .entry(overlap.b_id.as_str())
                .or_insert_with(|| CumulativeHudOverlap {
                    entity_label: overlap.b_label.as_str(),
                    total_pct: 0.0,
                    hud_items: Vec::new(),
                });
            let related_already_counted = entry.hud_items.iter().any(|(existing_id, _)| {
                is_ui_ancestor(&parent_map, existing_id, &overlap.a_id)
                    || is_ui_ancestor(&parent_map, &overlap.a_id, existing_id)
            });
            if !related_already_counted {
                entry.total_pct = (entry.total_pct + overlap.overlap_pct).min(100.0);
                entry
                    .hud_items
                    .push((overlap.a_id.as_str(), overlap.a_label.as_str()));
            }
        }
    }

    for (entity_id, accum) in cumulative_hud_over_entity {
        let threshold = if focal_ids.contains(entity_id) {
            15.0
        } else {
            25.0
        };
        if !warned_entities.contains(entity_id)
            && accum.hud_items.len() >= 2
            && accum.total_pct >= threshold
        {
            let hud_names: Vec<&str> = accum.hud_items.iter().map(|(_, label)| *label).collect();
            let mut ids: Vec<String> = accum
                .hud_items
                .iter()
                .map(|(id, _)| (*id).to_owned())
                .collect();
            ids.push(entity_id.to_owned());
            warnings.push(ScreenWarning {
                code: "severe_hud_overlap".into(),
                severity: "warning".into(),
                message: format!(
                    "Stacked HUD widgets ({}) cumulatively overlap '{}' (~{:.1}% covered).",
                    hud_names.join(", "),
                    accum.entity_label,
                    accum.total_pct
                ),
                entities: ids,
            });
        }
    }

    let crowded: Vec<&OverlapEntry> = entity_overlaps.iter().filter(|o| o.iou >= 0.5).collect();
    if !crowded.is_empty() {
        warnings.push(ScreenWarning {
            code: "crowded_entities".into(),
            severity: "info".into(),
            message: format!(
                "{} foreground entity pair(s) overlap heavily on screen (max IoU {:.2}).",
                crowded.len(),
                crowded[0].iou
            ),
            entities: vec![crowded[0].a_id.clone(), crowded[0].b_id.clone()],
        });
    }

    warnings
}

fn build_summary(
    counts: &EntityCounts,
    warnings: &[ScreenWarning],
    image_health: Option<&ImageHealth>,
) -> String {
    let mut parts = vec![format!(
        "{}/{} entities in view ({} visible, {} clipped, {} offscreen, {} behind); {} UI visible",
        counts.visible + counts.clipped,
        counts.total,
        counts.visible,
        counts.clipped,
        counts.offscreen,
        counts.behind_camera,
        counts.ui_visible
    )];
    if let Some(health) = image_health {
        parts.push(format!(
            "mean luma {:.2}, range {:.2}, edge {:.3}",
            health.mean_luminance, health.dynamic_range, health.edge_score
        ));
    }
    if warnings.is_empty() {
        parts.push("0 warnings".into());
    } else {
        let codes: Vec<&str> = warnings.iter().map(|w| w.code.as_str()).collect();
        parts.push(format!(
            "{} warning(s): {}",
            warnings.len(),
            codes.join(", ")
        ));
    }
    parts.join(" | ")
}

fn is_ui_ancestor(parent_map: &BTreeMap<&str, &str>, ancestor: &str, descendant: &str) -> bool {
    let mut current = descendant;
    for _ in 0..32 {
        let Some(&parent) = parent_map.get(current) else {
            return false;
        };
        if parent == ancestor {
            return true;
        }
        current = parent;
    }
    false
}

fn visibility_rank(v: EntityVisibility) -> u8 {
    match v {
        EntityVisibility::Visible => 0,
        EntityVisibility::Clipped => 1,
        EntityVisibility::Offscreen => 2,
        EntityVisibility::BehindCamera => 3,
    }
}

fn aabb_corners(min: [f32; 3], max: [f32; 3]) -> [[f32; 3]; 8] {
    [
        [min[0], min[1], min[2]],
        [max[0], min[1], min[2]],
        [min[0], max[1], min[2]],
        [max[0], max[1], min[2]],
        [min[0], min[1], max[2]],
        [max[0], min[1], max[2]],
        [min[0], max[1], max[2]],
        [max[0], max[1], max[2]],
    ]
}

/// Clip a homogeneous clip-space segment against the near plane (`z >= 0` & `w >= NEAR_CLIP_W`)
/// and far plane (`z <= w`).
fn clip_segment_near_far(a: [f32; 4], b: [f32; 4]) -> Option<([f32; 4], [f32; 4])> {
    let mut t0 = 0.0f32;
    let mut t1 = 1.0f32;
    // Plane helper: f(p) >= 0 is inside
    let clip_plane = |fa: f32, fb: f32, t0: &mut f32, t1: &mut f32| -> bool {
        if fa < 0.0 && fb < 0.0 {
            return false;
        }
        if fa >= 0.0 && fb >= 0.0 {
            return true;
        }
        let denom = fa - fb;
        if denom.abs() < 1.0e-12 {
            return fa >= 0.0;
        }
        let t = (fa / denom).clamp(0.0, 1.0);
        if fa < 0.0 {
            *t0 = (*t0).max(t);
        } else {
            *t1 = (*t1).min(t);
        }
        *t0 <= *t1
    };
    if !clip_plane(a[3] - NEAR_CLIP_W, b[3] - NEAR_CLIP_W, &mut t0, &mut t1) {
        return None;
    }
    if !clip_plane(a[2], b[2], &mut t0, &mut t1) {
        return None;
    }
    if !clip_plane(a[3] - a[2], b[3] - b[2], &mut t0, &mut t1) {
        return None;
    }
    let lerp4 = |t: f32| {
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
            a[3] + (b[3] - a[3]) * t,
        ]
    };
    Some((lerp4(t0), lerp4(t1)))
}

fn transform_point(m: [[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    let v = mul_mat4_vec4(m, [p[0], p[1], p[2], 1.0]);
    [v[0], v[1], v[2]]
}

fn mul_mat4_vec4(m: [[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2] + m[3][0] * v[3],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2] + m[3][1] * v[3],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2] + m[3][2] * v[3],
        m[0][3] * v[0] + m[1][3] * v[1] + m[2][3] * v[2] + m[3][3] * v[3],
    ]
}

fn mul_mat4(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    [
        mul_mat4_vec4(a, b[0]),
        mul_mat4_vec4(a, b[1]),
        mul_mat4_vec4(a, b[2]),
        mul_mat4_vec4(a, b[3]),
    ]
}

fn perspective_rh(fov_y: f32, aspect: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
    let f = 1.0 / (fov_y * 0.5).tan();
    let r = far / (near - far);
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, r, -1.0],
        [0.0, 0.0, r * near, 0.0],
    ]
}

fn orthographic_rh(
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    near: f32,
    far: f32,
) -> [[f32; 4]; 4] {
    let rcp_w = 1.0 / (right - left);
    let rcp_h = 1.0 / (top - bottom);
    let r = 1.0 / (near - far);
    [
        [2.0 * rcp_w, 0.0, 0.0, 0.0],
        [0.0, 2.0 * rcp_h, 0.0, 0.0],
        [0.0, 0.0, r, 0.0],
        [
            -(right + left) * rcp_w,
            -(top + bottom) * rcp_h,
            near * r,
            1.0,
        ],
    ]
}

fn look_at_rh(eye: [f32; 3], center: [f32; 3], up: [f32; 3]) -> [[f32; 4]; 4] {
    let f = normalize3([center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]]);
    let s = normalize3(cross3(f, up));
    let u = cross3(s, f);
    [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot3(s, eye), -dot3(u, eye), dot3(f, eye), 1.0],
    ]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = dot3(v, v).sqrt();
    if len <= 1.0e-12 {
        [0.0, 0.0, -1.0]
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}

fn round1(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f32) -> f32 {
    (v * 10000.0).round() / 10000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translate_mat(t: [f32; 3]) -> [[f32; 4]; 4] {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [t[0], t[1], t[2], 1.0],
        ]
    }

    fn unit_box(id: &str, label: &str, pos: [f32; 3], focal: bool) -> WorldEntityInput {
        WorldEntityInput {
            entity_id: id.into(),
            label: label.into(),
            kind: "box".into(),
            role: if focal {
                "player".into()
            } else {
                "object".into()
            },
            is_focal: focal,
            local_min: [-0.5, -0.5, -0.5],
            local_max: [0.5, 0.5, 0.5],
            world_matrix: translate_mat(pos),
        }
    }

    #[test]
    fn projection_classifies_visible_clipped_offscreen_behind_and_camera_inside() {
        // Camera at (0, 0, 10) looking toward origin (0, 0, 0) along -Z.
        let cam = CameraSpec {
            projection: "perspective".into(),
            target: [0.0, 0.0, 0.0],
            yaw: 0.0,
            pitch: 0.0,
            distance: 10.0,
            ortho_height: 10.0,
            fov_y: std::f32::consts::FRAC_PI_2, // 90 deg -> visible half-height at z=0 is 10.0
            near: 0.1,
            far: 100.0,
        };
        let viewport = [800, 400]; // aspect = 2.0 -> visible half-width at z=0 is 20.0

        let center = project_entity(
            &cam,
            viewport,
            &unit_box("e1", "Center", [0.0, 0.0, 0.0], true),
        );
        assert_eq!(center.visibility, EntityVisibility::Visible);
        assert!(center.coverage_pct > 0.0);
        assert!((center.depth - 10.0).abs() < 0.01);
        assert!(!center.camera_inside);

        // Box straddling the right screen edge (x = 20.0 at z = 0) -> clipped
        let edge = project_entity(
            &cam,
            viewport,
            &unit_box("e2", "Edge", [20.0, 0.0, 0.0], false),
        );
        assert_eq!(edge.visibility, EntityVisibility::Clipped);
        assert!(edge.coverage_pct > 0.0);

        // Box far to the right (x = 50.0 at z = 0) -> offscreen
        let far_right = project_entity(
            &cam,
            viewport,
            &unit_box("e3", "Offscreen", [50.0, 0.0, 0.0], true),
        );
        assert_eq!(far_right.visibility, EntityVisibility::Offscreen);
        assert_eq!(far_right.coverage_pct, 0.0);

        // Box behind camera at z = 15 (camera eye is at z = 10 facing -Z) -> behind_camera
        let behind = project_entity(
            &cam,
            viewport,
            &unit_box("e4", "Behind", [0.0, 0.0, 15.0], false),
        );
        assert_eq!(behind.visibility, EntityVisibility::BehindCamera);
        assert!(behind.depth < 0.0);

        // Box enclosing camera eye at (0, 0, 10) -> camera_inside = true
        let enclosing = project_entity(
            &cam,
            viewport,
            &unit_box("e5", "Wall", [0.0, 0.0, 10.0], false),
        );
        assert!(enclosing.camera_inside);
    }

    #[test]
    fn hud_and_entity_overlaps_and_warnings_are_detected_accurately() {
        let cam =
            CameraSpec::authored_2d([0.0, 0.0, 0.0], 10.0, 10.0, [0.0; 4], [800.0, 400.0], 2.0);
        let entities = vec![
            unit_box("player-1", "Player", [0.0, 0.0, 0.0], true),
            unit_box("enemy-1", "Enemy", [0.2, 0.0, 0.0], false),
            unit_box("off-1", "FocalOffscreen", [40.0, 0.0, 0.0], true),
        ];
        // Player at origin projects near center (400, 200) with size ~40x40 px.
        let ui = vec![
            // Full-screen transparent root container must NOT spam false overlaps
            UiElementInput {
                entity_id: "ui-root".into(),
                label: "Root".into(),
                visible: true,
                interactive: false,
                z_index: 0,
                has_visual_content: false,
                parent_id: None,
                pixel_rect: [0.0, 0.0, 800.0, 400.0],
                text_preview: None,
            },
            // HUD banner right on top of the player at screen center!
            UiElementInput {
                entity_id: "ui-banner".into(),
                label: "CenterBanner".into(),
                visible: true,
                interactive: false,
                z_index: 10,
                has_visual_content: true,
                parent_id: None,
                pixel_rect: [370.0, 170.0, 60.0, 60.0],
                text_preview: Some("SCORE".into()),
            },
            // Second HUD widget colliding with CenterBanner
            UiElementInput {
                entity_id: "ui-button".into(),
                label: "RestartButton".into(),
                visible: true,
                interactive: true,
                z_index: 12,
                has_visual_content: true,
                parent_id: None,
                pixel_rect: [390.0, 180.0, 60.0, 50.0],
                text_preview: Some("Restart".into()),
            },
        ];

        let report = build_screen_report([800, 400], cam, &entities, &ui, None);
        assert_eq!(report.entity_counts.visible, 2);
        assert_eq!(report.entity_counts.offscreen, 1);
        assert!(
            report
                .hud_overlaps
                .iter()
                .any(|o| o.kind == "hud_over_entity"
                    && o.a_id == "ui-banner"
                    && o.b_id == "player-1"),
            "HUD banner over player must be detected: {:?}",
            report.hud_overlaps
        );
        assert!(
            report.hud_overlaps.iter().any(|o| o.kind == "hud_over_hud"
                && o.a_id == "ui-button"
                && o.b_id == "ui-banner"),
            "Colliding HUD widgets must be detected: {:?}",
            report.hud_overlaps
        );
        assert!(
            !report
                .hud_overlaps
                .iter()
                .any(|o| o.a_id == "ui-root" || o.b_id == "ui-root"),
            "Transparent full-screen root container must not cause false overlaps"
        );
        assert!(
            report
                .entity_overlaps
                .iter()
                .any(|o| o.kind == "entity_over_entity"),
            "Overlapping foreground entities must be detected"
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.code == "severe_hud_overlap")
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.code == "focal_entity_offscreen")
        );
        assert!(report.warnings.iter().any(|w| w.code == "crowded_entities"));
    }

    #[test]
    fn image_health_detects_black_solid_low_contrast_and_spatial_4x4_grid() {
        // 1. All black 16x16
        let black = vec![0u8; 16 * 16 * 4];
        let h_black = analyze_rgba_image_health(&black, 16, 16);
        assert!(h_black.all_black);
        assert!(h_black.all_solid);
        assert_eq!(h_black.non_black_pct, 0.0);

        // 2. All solid mid-gray 16x16
        let solid: Vec<u8> = [128u8, 128, 128, 255].repeat(16 * 16);
        let h_solid = analyze_rgba_image_health(&solid, 16, 16);
        assert!(!h_solid.all_black);
        assert!(h_solid.all_solid);
        assert!(!h_solid.low_contrast);
        assert_eq!(h_solid.edge_score, 0.0);

        // 3. Low contrast 16x16 (values between 120 and 130)
        let mut low = Vec::with_capacity(16 * 16 * 4);
        for i in 0..(16 * 16) {
            let v = if i % 2 == 0 { 120u8 } else { 130u8 };
            low.extend_from_slice(&[v, v, v, 255]);
        }
        let h_low = analyze_rgba_image_health(&low, 16, 16);
        assert!(!h_low.all_black);
        assert!(!h_low.all_solid);
        assert!(h_low.low_contrast);

        // 4. Asymmetric 4x4 grid: top-left quadrant bright white, rest dark
        let mut quad = vec![0u8; 16 * 16 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let p = (y * 16 + x) * 4;
                quad[p..p + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let h_quad = analyze_rgba_image_health(&quad, 16, 16);
        assert!(!h_quad.all_black);
        assert!(!h_quad.all_solid);
        assert!(h_quad.edge_score > 0.0);
        assert!((h_quad.luminance_grid_4x4[0][0] - 1.0).abs() < 1e-3);
        assert_eq!(h_quad.luminance_grid_4x4[3][3], 0.0);

        // 5. Dark-backdrop neon scene (98% dark #04060c + 2% bright cyan sprite):
        // p95 - p05 is tiny, but dynamic_range is high (~0.97) so it must NOT false-warn low_contrast.
        let mut neon = [4u8, 6, 12, 255].repeat(32 * 32);
        for y in 14..18 {
            for x in 14..18 {
                let p = (y * 32 + x) * 4;
                neon[p..p + 4].copy_from_slice(&[120, 255, 255, 255]);
            }
        }
        let h_neon = analyze_rgba_image_health(&neon, 32, 32);
        assert!(!h_neon.all_black);
        assert!(!h_neon.all_solid);
        assert!(h_neon.dynamic_range > 0.8);
        assert!(
            !h_neon.low_contrast,
            "High-contrast dark-backdrop frame must not false-warn low_contrast: {h_neon:?}"
        );
    }

    #[test]
    fn ui_parent_child_avoids_false_overlap_and_stacked_bars_trigger_cumulative_warning() {
        let cam =
            CameraSpec::authored_2d([0.0, 0.0, 0.0], 10.0, 10.0, [0.0; 4], [800.0, 400.0], 2.0);
        let entities = vec![unit_box("pillar-1", "Pillar", [0.0, 0.0, 0.0], false)];
        // Pillar projects near [380, 180, 40, 40] (height 40px).
        let ui = vec![
            // Tight parent card + child label (area ratio ~1.3 < 2.2) in top-left:
            // parent_id must suppress false hud_over_hud warning!
            UiElementInput {
                entity_id: "card".into(),
                label: "HudCard".into(),
                visible: true,
                interactive: false,
                z_index: 10,
                has_visual_content: true,
                parent_id: None,
                pixel_rect: [12.0, 12.0, 220.0, 36.0],
                text_preview: None,
            },
            UiElementInput {
                entity_id: "card-label".into(),
                label: "HudCardLabel".into(),
                visible: true,
                interactive: false,
                z_index: 11,
                has_visual_content: true,
                parent_id: Some("card".into()),
                pixel_rect: [18.0, 16.0, 200.0, 28.0],
                text_preview: Some("SCORE: 100".into()),
            },
            // Two stacked HUD strips each covering 20% of Pillar (8px out of 40px each = 40% total):
            UiElementInput {
                entity_id: "bar-top".into(),
                label: "TopBar".into(),
                visible: true,
                interactive: false,
                z_index: 10,
                has_visual_content: true,
                parent_id: None,
                pixel_rect: [360.0, 180.0, 100.0, 8.0],
                text_preview: Some("BAR 1".into()),
            },
            UiElementInput {
                entity_id: "bar-sub".into(),
                label: "SubBar".into(),
                visible: true,
                interactive: false,
                z_index: 10,
                has_visual_content: true,
                parent_id: None,
                pixel_rect: [360.0, 190.0, 100.0, 8.0],
                text_preview: Some("BAR 2".into()),
            },
        ];

        let report = build_screen_report([800, 400], cam.clone(), &entities, &ui, None);
        assert!(
            !report.hud_overlaps.iter().any(|o| o.kind == "hud_over_hud"),
            "Parent panel + child label must not emit false hud_over_hud overlap: {:?}",
            report.hud_overlaps
        );
        assert!(
            report.warnings.iter().any(|w| {
                w.code == "severe_hud_overlap" && w.message.contains("Stacked HUD widgets")
            }),
            "Stacked HUD bars covering 40% of Pillar must emit cumulative severe_hud_overlap: {:?}",
            report.warnings
        );

        // Parent panel + child label both grazing 15% of Pillar must NOT double-count to 30%:
        let parent_child_graze = vec![
            UiElementInput {
                entity_id: "graze-card".into(),
                label: "GrazeCard".into(),
                visible: true,
                interactive: false,
                z_index: 10,
                has_visual_content: true,
                parent_id: None,
                pixel_rect: [360.0, 180.0, 100.0, 6.0],
                text_preview: None,
            },
            UiElementInput {
                entity_id: "graze-label".into(),
                label: "GrazeLabel".into(),
                visible: true,
                interactive: false,
                z_index: 11,
                has_visual_content: true,
                parent_id: Some("graze-card".into()),
                pixel_rect: [360.0, 180.0, 100.0, 6.0],
                text_preview: Some("SCORE".into()),
            },
        ];
        let graze_report =
            build_screen_report([800, 400], cam, &entities, &parent_child_graze, None);
        assert!(
            !graze_report
                .warnings
                .iter()
                .any(|w| w.code == "severe_hud_overlap"),
            "Parent + child grazing 15% must not double-count into cumulative severe_hud_overlap: {:?}",
            graze_report.warnings
        );
    }
}
