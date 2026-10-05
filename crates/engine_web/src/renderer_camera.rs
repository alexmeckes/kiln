use glam::{Mat4, Vec3};
use serde_json::{Value, json};

pub(super) struct Camera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub ortho_height: f32,
    pub perspective: bool,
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
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.05,
            far: 4000.0,
        }
    }
}

impl Camera {
    pub fn eye(&self) -> Vec3 {
        self.target
            + Vec3::new(
                self.yaw.sin() * self.pitch.cos(),
                self.pitch.sin(),
                self.yaw.cos() * self.pitch.cos(),
            ) * self.distance
    }
    pub fn matrix(&self, aspect: f32) -> Mat4 {
        let projection = if self.perspective {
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
        };
        projection * Mat4::look_at_rh(self.eye(), self.target, Vec3::Y)
    }
    pub fn ray(&self, aspect: f32, x: f32, y: f32) -> (Vec3, Vec3) {
        let inverse = self.matrix(aspect).inverse();
        let near = inverse.project_point3(Vec3::new(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0));
        let far = inverse.project_point3(Vec3::new(x * 2.0 - 1.0, 1.0 - y * 2.0, 1.0));
        (near, (far - near).normalize_or_zero())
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
        let radius = ((max - min).length() * 0.5).max(0.25);
        let half_angle = (self.fov_y * 0.5).min(((self.fov_y * 0.5).tan() * aspect).atan());
        self.distance = (radius / half_angle.sin() * 1.2).clamp(0.1, 1800.0);
        self.ortho_height = (radius * 2.5 / aspect.min(1.0)).clamp(0.1, 4000.0);
    }
    pub fn json(&self) -> String {
        json!({"projection":if self.perspective {"perspective"} else {"orthographic"},"target":self.target.to_array(),"yaw":self.yaw,"pitch":self.pitch,"distance":self.distance,"ortho_height":self.ortho_height,"fov_y":self.fov_y,"near":self.near,"far":self.far}).to_string()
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
            _ => return Err("Camera projection must be perspective or orthographic".into()),
        };
        let target = vector(&value["target"])?;
        let candidate = Self {
            target,
            perspective,
            yaw: number("yaw")?,
            pitch: number("pitch")?,
            distance: number("distance")?,
            ortho_height: number("ortho_height")?,
            fov_y: number("fov_y")?,
            near: number("near")?,
            far: number("far")?,
        };
        if target.abs().max_element() > 100_000.0
            || candidate.yaw.abs() > 100_000.0
            || candidate.pitch.abs() > 1.54
            || !(0.1..=1800.0).contains(&candidate.distance)
            || !(0.1..=4000.0).contains(&candidate.ortho_height)
            || !(0.1..=2.5).contains(&candidate.fov_y)
            || !(0.001..=10.0).contains(&candidate.near)
            || candidate.far <= candidate.near
            || candidate.far > 100_000.0
        {
            return Err("Camera values are outside supported ranges".into());
        }
        Ok(candidate)
    }
}

pub(super) fn vector(value: &Value) -> Result<Vec3, String> {
    let a = value
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or("Expected a three-number vector")?;
    let mut result = [0.0; 3];
    for (i, v) in a.iter().enumerate() {
        result[i] = v
            .as_f64()
            .filter(|x| x.is_finite() && x.abs() <= 100_000.0)
            .ok_or("Vector components must be finite and bounded")? as f32;
    }
    Ok(Vec3::from_array(result))
}
