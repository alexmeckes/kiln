use glam::{Mat4, Vec3};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) struct Camera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub ortho_height: f32,
    pub perspective: bool,
    pub flat_2d: bool,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 0.62,
            pitch: 0.65,
            distance: 28.0,
            ortho_height: 22.0,
            perspective: true,
            flat_2d: false,
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.05,
            far: 4000.0,
        }
    }
}

impl Camera {
    /// Fit a world rectangle into the remaining CSS viewport. Projection still
    /// uses the actual render-target aspect (which can differ at texture limits).
    pub fn authored_2d(
        center: Vec3,
        height: f32,
        minimum_width: f32,
        insets: [f32; 4],
        viewport: [f32; 2],
        aspect: f32,
    ) -> Self {
        let [width, viewport_height] = viewport;
        let [mut top, mut right, mut bottom, mut left] = insets;
        // Degenerate small viewports retain one logical pixel, with reserved
        // edges reduced proportionally rather than shifting content offscreen.
        let horizontal = ((width - 1.).max(0.) / (left + right).max(1.)).min(1.);
        let vertical = ((viewport_height - 1.).max(0.) / (top + bottom).max(1.)).min(1.);
        left *= horizontal;
        right *= horizontal;
        top *= vertical;
        bottom *= vertical;
        let available_width = (width - left - right).max(1.) / width;
        let available_height = (viewport_height - top - bottom).max(1.) / viewport_height;
        let ortho_height =
            (height / available_height).max(minimum_width / (aspect * available_width));
        let ndc_x = (left - right) / width;
        let ndc_y = (bottom - top) / viewport_height;
        Self {
            target: center
                - Vec3::new(
                    ndc_x * ortho_height * aspect * 0.5,
                    ndc_y * ortho_height * 0.5,
                    0.,
                ),
            yaw: 0.,
            pitch: 0.,
            perspective: false,
            flat_2d: true,
            ortho_height,
            ..Self::default()
        }
    }
    pub fn eye(&self) -> Vec3 {
        self.target
            + Vec3::new(
                self.yaw.sin() * self.pitch.cos(),
                self.pitch.sin(),
                self.yaw.cos() * self.pitch.cos(),
            ) * self.distance
    }
    pub fn view_matrix(&self) -> Mat4 {
        Mat4::look_at_rh(self.eye(), self.target, Vec3::Y)
    }
    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        if self.perspective {
            Mat4::perspective_rh(self.fov_y, aspect, self.near, self.far)
        } else {
            let half = self.ortho_height * 0.5;
            Mat4::orthographic_rh(
                -half * aspect,
                half * aspect,
                -half,
                half,
                self.near,
                self.far,
            )
        }
    }
    pub fn matrix(&self, aspect: f32) -> Mat4 {
        self.projection_matrix(aspect) * self.view_matrix()
    }
    pub fn ray(&self, aspect: f32, x: f32, y: f32) -> (Vec3, Vec3) {
        let inverse = self.matrix(aspect).inverse();
        let near = inverse.project_point3(Vec3::new(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0));
        let far = inverse.project_point3(Vec3::new(x * 2.0 - 1.0, 1.0 - y * 2.0, 1.0));
        (near, (far - near).normalize_or_zero())
    }
    /// Read-only debug projection through the same matrix used for scene draws.
    /// Keep offscreen X/Y so a presentation layer can clip crossing segments;
    /// behind-camera and near/far-clipped points cannot form a valid segment.
    pub fn project_points_slice(
        &self,
        aspect: f32,
        points: &[[f64; 3]],
    ) -> Result<Vec<Option<[f32; 3]>>, String> {
        if points.len() > 2048 {
            return Err("Point projection supports at most 2048 points".into());
        }
        if !aspect.is_finite() || aspect <= 0. {
            return Err("Point projection requires a finite positive aspect".into());
        }
        if points
            .iter()
            .flatten()
            .any(|v| !v.is_finite() || v.abs() > 100_000.)
        {
            return Err("Projected world coordinates must be finite and within +/-100000".into());
        }
        let matrix = self.matrix(aspect);
        Ok(points
            .iter()
            .map(|point| {
                let clip = matrix * Vec3::from_array(point.map(|v| v as f32)).extend(1.);
                if !clip.is_finite() || clip.w <= 0. {
                    return None;
                }
                let ndc = clip.truncate() / clip.w;
                if !(0. ..=1.).contains(&ndc.z) {
                    return None;
                }
                Some([ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5, ndc.z])
            })
            .collect())
    }
    #[cfg(test)]
    pub fn project_points_json(&self, aspect: f32, input: &str) -> Result<String, String> {
        if input.len() > 128 * 1024 {
            return Err("Point projection request exceeds 128 KiB".into());
        }
        let points: Vec<[f64; 3]> = serde_json::from_str(input).map_err(|e| e.to_string())?;
        let projected = self.project_points_slice(aspect, &points)?;
        serde_json::to_string(&projected).map_err(|e| e.to_string())
    }
    pub fn pan(&mut self, dx: f32, dy: f32, aspect: f32) {
        let forward = (self.target - self.eye()).normalize();
        let right = forward.cross(Vec3::Y).normalize();
        let up = right.cross(forward).normalize();
        let height = if self.perspective {
            2.0 * self.distance * (self.fov_y * 0.5).tan()
        } else {
            self.ortho_height
        };
        self.target += (-right * dx * aspect + up * dy) * height;
    }
    pub fn frame(&mut self, min: Vec3, max: Vec3, aspect: f32) {
        self.target = (min + max) * 0.5;
        if self.flat_2d {
            self.ortho_height =
                ((max.y - min.y).max((max.x - min.x) / aspect) * 1.15).clamp(0.1, 4000.);
            self.distance = ((max.z - min.z) * 0.5 + 10.).clamp(0.1, 1800.);
            return;
        }
        let radius = ((max - min).length() * 0.5).max(0.25);
        let half_angle = (self.fov_y * 0.5).min(((self.fov_y * 0.5).tan() * aspect).atan());
        self.distance = (radius / half_angle.sin() * 1.2).clamp(0.1, 1800.0);
        self.ortho_height = (radius * 2.5 / aspect.min(1.0)).clamp(0.1, 4000.0);
    }
    pub fn json(&self) -> String {
        json!({"projection":if self.flat_2d {"2d"} else if self.perspective {"perspective"} else {"orthographic"},"target":self.target.to_array(),"yaw":self.yaw,"pitch":self.pitch,"distance":self.distance,"ortho_height":self.ortho_height,"fov_y":self.fov_y,"near":self.near,"far":self.far}).to_string()
    }
    pub fn from_view_camera(source: &engine_model::RenderViewCamera) -> Result<Self, String> {
        let (perspective, flat_2d) = match source.projection {
            engine_model::ViewProjection::Perspective => (true, false),
            engine_model::ViewProjection::Orthographic => (false, false),
            engine_model::ViewProjection::Flat2d => (false, true),
        };
        let extent_limit: f32 = if flat_2d { 1.0e14 } else { 100_000. };
        let target = Vec3::from_array(source.target);
        if !target.is_finite() || target.abs().max_element() > extent_limit {
            return Err("Vector components must be finite and bounded".into());
        }
        let mut candidate = Self {
            target,
            perspective,
            flat_2d,
            yaw: source.yaw,
            pitch: source.pitch,
            distance: source.distance,
            ortho_height: source.ortho_height,
            fov_y: source.fov_y,
            near: source.near,
            far: source.far,
        };
        if !candidate.yaw.is_finite()
            || !candidate.pitch.is_finite()
            || !candidate.distance.is_finite()
            || !candidate.ortho_height.is_finite()
            || !candidate.fov_y.is_finite()
            || !candidate.near.is_finite()
            || !candidate.far.is_finite()
            || candidate.yaw.abs() > 100_000.0
            || candidate.pitch.abs() > 1.54
            || !(0.1..=1800.0).contains(&candidate.distance)
            || !(0.1..=if flat_2d { extent_limit } else { 4000.0 })
                .contains(&candidate.ortho_height)
            || !(0.1..=2.5).contains(&candidate.fov_y)
            || !(0.001..=10.0).contains(&candidate.near)
            || candidate.far <= candidate.near
            || candidate.far > 100_000.0
        {
            return Err("Camera values are outside supported ranges".into());
        }
        if candidate.flat_2d {
            candidate.yaw = 0.;
            candidate.pitch = 0.;
        }
        Ok(candidate)
    }
    pub fn parse(json: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let number = |key: &str| {
            value[key]
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x as f32)
                .ok_or_else(|| format!("Camera {key} must be a finite number"))
        };
        let perspective = match value["projection"].as_str() {
            Some("perspective") => true,
            Some("orthographic") => false,
            Some("2d") => false,
            _ => return Err("Camera projection must be perspective, orthographic, or 2d".into()),
        };
        let flat_2d = value["projection"] == "2d";
        // Insets can expand a valid authored rectangle well beyond the usual
        // editor zoom range. Preserve that derived camera in capture roundtrips.
        let extent_limit: f32 = if flat_2d { 1.0e14 } else { 100_000. };
        let target = vector_bounded(&value["target"], f64::from(extent_limit))?;
        let candidate = Self {
            target,
            perspective,
            flat_2d,
            yaw: number("yaw")?,
            pitch: number("pitch")?,
            distance: number("distance")?,
            ortho_height: number("ortho_height")?,
            fov_y: number("fov_y")?,
            near: number("near")?,
            far: number("far")?,
        };
        if candidate.yaw.abs() > 100_000.0
            || candidate.pitch.abs() > 1.54
            || !(0.1..=1800.0).contains(&candidate.distance)
            || !(0.1..=if flat_2d { extent_limit } else { 4000.0 })
                .contains(&candidate.ortho_height)
            || !(0.1..=2.5).contains(&candidate.fov_y)
            || !(0.001..=10.0).contains(&candidate.near)
            || candidate.far <= candidate.near
            || candidate.far > 100_000.0
        {
            return Err("Camera values are outside supported ranges".into());
        }
        let mut candidate = candidate;
        if candidate.flat_2d {
            candidate.yaw = 0.;
            candidate.pitch = 0.;
        }
        Ok(candidate)
    }
}

pub(super) fn vector(value: &Value) -> Result<Vec3, String> {
    vector_bounded(value, 100_000.)
}

fn vector_bounded(value: &Value, limit: f64) -> Result<Vec3, String> {
    let a = value
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or("Expected a three-number vector")?;
    let mut result = [0.0; 3];
    for (i, v) in a.iter().enumerate() {
        result[i] = v
            .as_f64()
            .filter(|x| x.is_finite() && x.abs() <= limit)
            .ok_or("Vector components must be finite and bounded")? as f32;
    }
    Ok(Vec3::from_array(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_2d_offset_shifts_camera_target_in_xy_only() {
        let base = Camera::authored_2d(
            Vec3::new(3.0, -2.0, 5.0),
            10.0,
            10.0,
            [0.0; 4],
            [800.0, 600.0],
            800.0 / 600.0,
        );
        let offset = [1.25_f32, -0.75_f32];
        let shifted = Camera::authored_2d(
            Vec3::new(3.0, -2.0, 5.0) + Vec3::new(offset[0], offset[1], 0.0),
            10.0,
            10.0,
            [0.0; 4],
            [800.0, 600.0],
            800.0 / 600.0,
        );
        assert!((shifted.target.x - (base.target.x + 1.25)).abs() < 1e-5);
        assert!((shifted.target.y - (base.target.y - 0.75)).abs() < 1e-5);
        assert_eq!(shifted.target.z, base.target.z);
        assert_eq!(shifted.ortho_height, base.ortho_height);
    }
}
