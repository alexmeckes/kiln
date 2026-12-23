//! Clip-space and frustum visibility culling for 2D sprite and tilemap quads.
#[cfg(test)]
use super::{Instance, Quad};
use glam::Mat4;
#[cfg(test)]
use glam::Vec3;

/// Conservative world-space AABB of a `[0, 1] x [0, 1]` quad transformed by `instance.model`.
/// Returns `None` if any model column has non-finite components so callers never cull it.
#[cfg(test)]
pub(in super::super) fn quad_world_aabb(instance: &Instance) -> Option<(Vec3, Vec3)> {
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
pub(in super::super) fn cull_quads_against_frustum(
    quads: &mut Vec<Quad<'_>>,
    frustum: Option<&super::super::gpu_bounds::FrustumPlanes>,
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

/// Conservative world-space inner (definitely visible) and outer (definitely culled)
/// bounds for axis-aligned orthographic 2D views. Quads outside the thin boundary band
/// resolve in 6 scalar comparisons; boundary quads fall back to exact `corners_visible`.
#[derive(Clone, Copy)]
pub(super) struct OrthoClipBounds {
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
pub(super) struct ViewClip {
    pub(super) view: Mat4,
    pub(super) abs_view: Mat4,
    pub(super) ortho: Option<OrthoClipBounds>,
}

impl ViewClip {
    pub(super) fn new(view: Mat4) -> Self {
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
    pub(super) fn quad_visible_axis_aligned(
        &self,
        x0: f32,
        y0: f32,
        z: f32,
        sx: f32,
        sy: f32,
    ) -> bool {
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
    pub(super) fn quad_visible_2d_rotated(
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
    pub(super) fn quad_visible(&self, model: Mat4) -> bool {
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
pub(super) struct ClipTransform {
    matrix: Mat4,
    magnitude: Mat4,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Visibility {
    Outside,
    Intersecting,
    Inside,
}
impl ClipTransform {
    pub(super) fn from_view(view: ViewClip, model: Mat4) -> Self {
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
    pub(super) fn visible(&self, min: [f32; 2], max: [f32; 2]) -> bool {
        self.classify(min, max) != Visibility::Outside
    }
    pub(super) fn classify(&self, min: [f32; 2], max: [f32; 2]) -> Visibility {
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
