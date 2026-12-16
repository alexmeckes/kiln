//! Bounded flat lighting extraction. Shared by every camera and both GPU backends.
use engine_core::RenderEntity;
use engine_model::{MAX_LIGHTS2D, MAX_OCCLUDER_EDGES2D, MAX_OCCLUDERS2D};
use glam::{Mat4, Vec3};

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native"),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct LightUniform {
    pub position_radius: [f32; 4],
    pub color_intensity: [f32; 4],
    pub masks_layers: [f32; 4],
    /// `[height, soft_radius, falloff, is_spot]`
    pub shape: [f32; 4],
    /// `[dir_x, dir_y, cos_outer_half, cos_inner_half]`
    pub spot: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native"),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct EdgeUniform {
    pub endpoints: [f32; 4],
    pub mask: [u32; 4],
}
#[repr(C)]
#[derive(Clone, Copy)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native"),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct Uniforms {
    pub ambient_count: [f32; 4],
    pub counts: [u32; 4],
    pub lights: [LightUniform; MAX_LIGHTS2D],
    pub edges: [EdgeUniform; MAX_OCCLUDER_EDGES2D],
}
impl Default for Uniforms {
    fn default() -> Self {
        Self {
            ambient_count: [0.1, 0.1, 0.1, 0.],
            counts: [0; 4],
            lights: [LightUniform::default(); MAX_LIGHTS2D],
            edges: [EdgeUniform::default(); MAX_OCCLUDER_EDGES2D],
        }
    }
}

/// Conservative XY frustum tester for orthographic 2D views where clip X/Y are independent
/// of sprite world Z. Perspective or tilted 3D cameras return `None` (fail open) so no
/// receiver at another Z depth can ever lose illumination.
#[derive(Clone, Copy)]
struct LightFrustum2d {
    x_axis: glam::Vec2,
    y_axis: glam::Vec2,
    w_xy: glam::Vec2,
    abs_x: glam::Vec2,
    abs_y: glam::Vec2,
    abs_w: glam::Vec2,
    clip_w: f32,
}

impl LightFrustum2d {
    fn from_view_projection(vp: Mat4) -> Option<Self> {
        // Require pure XY orthographic projection (no Z -> X/Y/W coupling, no perspective W).
        if vp.x_axis.w != 0.0
            || vp.y_axis.w != 0.0
            || vp.z_axis.x != 0.0
            || vp.z_axis.y != 0.0
            || vp.z_axis.w != 0.0
            || !vp.w_axis.w.is_finite()
            || vp.w_axis.w <= 0.0
        {
            return None;
        }
        let x_axis = glam::Vec2::new(vp.x_axis.x, vp.x_axis.y);
        let y_axis = glam::Vec2::new(vp.y_axis.x, vp.y_axis.y);
        let w_xy = glam::Vec2::new(vp.w_axis.x, vp.w_axis.y);
        if !x_axis.is_finite() || !y_axis.is_finite() || !w_xy.is_finite() {
            return None;
        }
        Some(Self {
            x_axis,
            y_axis,
            w_xy,
            abs_x: x_axis.abs(),
            abs_y: y_axis.abs(),
            abs_w: w_xy.abs(),
            clip_w: vp.w_axis.w,
        })
    }

    /// Returns `false` only when the light's entire XY world AABB `[px-r..px+r] x [py-r..py+r]`
    /// lies strictly outside one of the four X/Y clip planes with conservative error margin.
    #[inline]
    fn disc_visible(&self, px: f32, py: f32, radius: f32) -> bool {
        let center = self.x_axis * px + self.y_axis * py + self.w_xy;
        let extent = (self.abs_x + self.abs_y) * radius;
        let mag = self.abs_x * (px.abs() + radius) + self.abs_y * (py.abs() + radius) + self.abs_w;
        let tol = mag.max_element().max(self.clip_w).max(1.0) * (32.0 * f32::EPSILON);
        if !center.is_finite() || !extent.is_finite() || !tol.is_finite() {
            return true;
        }
        let limit = self.clip_w + tol;
        center.x + extent.x >= -limit
            && center.x - extent.x <= limit
            && center.y + extent.y >= -limit
            && center.y - extent.y <= limit
    }
}

/// View-aware 2D lighting extraction. Validates every active lighting entity and
/// enforces the full `MAX_LIGHTS2D` admission budget regardless of camera position,
/// then skips packing zero-output lights (zero intensity/radius/color) and lights
/// strictly outside an orthographic XY view frustum to eliminate wasted GPU shader work.
pub(super) fn extract_if_active_for_view_into(
    entities: &[RenderEntity],
    view_projection: Option<Mat4>,
    scratch: &mut Option<Box<Uniforms>>,
) -> Result<bool, String> {
    let result = extract_if_active_for_view_inner(entities, view_projection, scratch);
    if result.is_err() {
        // Never retain partially-written scratch uniforms after a rejected frame.
        *scratch = None;
    }
    result
}

fn extract_if_active_for_view_inner(
    entities: &[RenderEntity],
    view_projection: Option<Mat4>,
    scratch: &mut Option<Box<Uniforms>>,
) -> Result<bool, String> {
    let frustum = view_projection.and_then(LightFrustum2d::from_view_projection);
    let mut active = false;
    let mut prev_lights = 0usize;
    let mut prev_edges = 0usize;
    let (mut admitted_lights, mut lights, mut edges, mut occluders, mut environments) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    for entity in entities.iter().filter(|entity| entity.active) {
        if entity.light2d_environment.is_none()
            && entity.light2d.is_none()
            && entity.light2d_occluder.is_none()
            && entity.light2d_receiver.is_none()
        {
            continue;
        }
        let result = if !active {
            active = true;
            if let Some(buf) = scratch.as_mut() {
                prev_lights = (buf.ambient_count[3] as usize).min(MAX_LIGHTS2D);
                prev_edges = (buf.counts[0] as usize).min(MAX_OCCLUDER_EDGES2D);
                buf.ambient_count = [0.1, 0.1, 0.1, 0.];
                buf.counts = [0; 4];
                buf
            } else {
                scratch.insert(Box::new(Uniforms::default()))
            }
        } else {
            scratch.as_mut().expect("active lighting2d scratch")
        };
        if let Some(environment) = &entity.light2d_environment {
            environment.validate()?;
            environments += 1;
            if environments > 1 {
                return Err("Renderer permits one active 2D lighting environment".into());
            }
            result.ambient_count[..3].copy_from_slice(&environment.ambient);
        }
        if entity.light2d.is_none()
            && entity.light2d_occluder.is_none()
            && entity.light2d_receiver.is_none()
        {
            continue;
        }
        let matrix = super::transform::entity_matrix(entity);
        engine_model::validate_lighting2d_matrix(matrix.to_cols_array_2d())?;
        if let Some(receiver) = &entity.light2d_receiver {
            receiver.validate()?;
        }
        if entity.light2d_receiver.is_some() && entity.sprite.is_none() && entity.tilemap.is_none()
        {
            return Err(format!(
                "2D receiver {} needs a sprite or tilemap",
                entity.id
            ));
        }
        if let Some(light) = &entity.light2d {
            light.validate()?;
            if light.enabled {
                if admitted_lights == MAX_LIGHTS2D {
                    return Err(format!("Renderer exceeds {MAX_LIGHTS2D} active 2D lights"));
                }
                admitted_lights += 1;
                if light.intensity <= 0.0
                    || light.radius <= 0.0
                    || (light.color[0] <= 0.0 && light.color[1] <= 0.0 && light.color[2] <= 0.0)
                {
                    continue;
                }
                let p = matrix.transform_point3(Vec3::ZERO);
                if frustum.is_some_and(|f| !f.disc_visible(p.x, p.y, light.radius)) {
                    continue;
                }
                let (is_spot, spot) = if let Some(dir) = light.direction
                    && light.cone_angle_deg < 360.0
                {
                    let world_dir = matrix.transform_vector3(Vec3::new(dir[0], dir[1], 0.));
                    let xy = glam::Vec2::new(world_dir.x, world_dir.y);
                    let len = xy.length();
                    let unit = if len > 1e-6 { xy / len } else { glam::Vec2::X };
                    let cos_outer = (light.cone_angle_deg * 0.5).to_radians().cos();
                    let cos_inner = (light.inner_cone_angle_deg * 0.5).to_radians().cos();
                    (1.0, [unit.x, unit.y, cos_outer, cos_inner])
                } else {
                    (0.0, [0.0, 0.0, -1.0, -1.0])
                };
                result.lights[lights] = LightUniform {
                    position_radius: [p.x, p.y, light.radius, 0.],
                    shape: [light.height, light.soft_radius, light.falloff, is_spot],
                    spot,
                    color_intensity: [
                        light.color[0],
                        light.color[1],
                        light.color[2],
                        light.intensity,
                    ],
                    masks_layers: [
                        light.receiver_mask as f32,
                        light.shadow_mask as f32,
                        light.min_layer as f32,
                        light.max_layer as f32,
                    ],
                };
                lights += 1;
            }
        }
        if let Some(occluder) = &entity.light2d_occluder {
            occluder.validate()?;
            if !occluder.enabled {
                continue;
            }
            let n = occluder.vertices.len();
            occluders += 1;
            if occluders > MAX_OCCLUDERS2D || edges + n > MAX_OCCLUDER_EDGES2D {
                return Err(format!(
                    "Renderer exceeds {MAX_OCCLUDERS2D} 2D occluders or {MAX_OCCLUDER_EDGES2D} polygon edges"
                ));
            }
            // Transform and validate world polygon inline on the stack (n is in 3..=16
            // after occluder.validate()) without per-occluder heap allocations.
            let mut world_points = [Vec3::ZERO; 16];
            let mut world_xy = [[0.0f32; 2]; 16];
            for (i, p) in occluder.vertices.iter().enumerate() {
                let world = matrix.transform_point3(Vec3::new(p[0], p[1], 0.));
                if !world.is_finite() || world.abs().max_element() > 1_000_000. {
                    return Err("2D occluder world vertices exceed +/-1000000".into());
                }
                world_points[i] = world;
                world_xy[i] = [world.x, world.y];
            }
            for i in 0..n {
                let a = world_points[i];
                let b = world_points[(i + 1) % n];
                if a.distance_squared(b) < 0.0000000001 {
                    return Err("2D occluder composed transform collapses an edge".into());
                }
            }
            validate_world_polygon_topology(&world_xy[..n])?;
            for i in 0..n {
                let a = world_xy[i];
                let b = world_xy[(i + 1) % n];
                result.edges[edges] = EdgeUniform {
                    endpoints: [a[0], a[1], b[0], b[1]],
                    mask: [occluder.mask as u32, 0, 0, 0],
                };
                edges += 1;
            }
        }
    }
    if active {
        let result = scratch.as_mut().expect("active lighting2d scratch");
        if lights < prev_lights {
            result.lights[lights..prev_lights].fill(LightUniform::default());
        }
        if edges < prev_edges {
            result.edges[edges..prev_edges].fill(EdgeUniform::default());
        }
        result.ambient_count[3] = lights as f32;
        result.counts = [edges as u32, occluders as u32, 0, 0];
    }
    Ok(active)
}

/// Fast-path extraction: returns `Ok(None)` without zero-initializing the
/// `Uniforms` struct when no active entity carries 2D lighting, occluder,
/// receiver, or environment components.
pub(super) fn extract_if_active(
    entities: &[RenderEntity],
) -> Result<Option<Box<Uniforms>>, String> {
    let mut scratch = None;
    if extract_if_active_for_view_into(entities, None, &mut scratch)? {
        Ok(scratch)
    } else {
        Ok(None)
    }
}

#[cfg(test)]
pub(super) fn extract(entities: &[RenderEntity]) -> Result<Uniforms, String> {
    Ok(extract_if_active(entities)?.map(|u| *u).unwrap_or_default())
}

fn validate_world_polygon_topology(vertices: &[[f32; 2]]) -> Result<(), String> {
    let n = vertices.len();
    let origin = vertices[0];
    let mut area = 0f64;
    let check_intersections = n >= 4;
    for i in 0..n {
        let a = vertices[i];
        let b = vertices[(i + 1) % n];
        area += (a[0] as f64 - origin[0] as f64) * (b[1] as f64 - origin[1] as f64)
            - (a[1] as f64 - origin[1] as f64) * (b[0] as f64 - origin[0] as f64);
        if check_intersections {
            for j in (i + 1)..n {
                if j == i + 1 || (i == 0 && j == n - 1) {
                    continue;
                }
                if segments_intersect(a, b, vertices[j], vertices[(j + 1) % n]) {
                    return Err("2D occluder polygon must be simple, without crossing or touching nonadjacent edges".into());
                }
            }
        }
    }
    if area == 0. {
        return Err("2D occluder polygon must have nonzero area".into());
    }
    Ok(())
}

fn segments_intersect(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
    let orient = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
        (q[0] as f64 - p[0] as f64) * (r[1] as f64 - p[1] as f64)
            - (q[1] as f64 - p[1] as f64) * (r[0] as f64 - p[0] as f64)
    };
    let overlap =
        (0..2).all(|i| a[i].min(b[i]) <= c[i].max(d[i]) && c[i].min(d[i]) <= a[i].max(b[i]));
    overlap && orient(a, b, c) * orient(a, b, d) <= 0. && orient(c, d, a) * orient(c, d, b) <= 0.
}
