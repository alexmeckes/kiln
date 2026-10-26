//! Analytic support-point projection over a fixed-axis rigid arc. Used only to
//! certify separation; failure to certify must retain the collision candidate.
use glam::DVec3;

pub struct SupportMotion {
    pub points: Vec<DVec3>,
    pub center: f64,
    pub radius: f64,
    pub normal: DVec3,
    pub axis: DVec3,
    pub angle: f64,
    pub drift: f64,
}

impl SupportMotion {
    fn bounds(
        &self,
        span: f64,
        shift: f64,
        samples: &mut u32,
        budget: u32,
    ) -> Result<(f64, f64), String> {
        let mut bounds = (f64::INFINITY, f64::NEG_INFINITY);
        for point in &self.points {
            if *samples == budget {
                return Err("Rotation sweep support-projection budget exceeded".into());
            }
            *samples += 1;
            let (lo, hi) = projection_bounds(
                *point,
                self.normal,
                self.axis,
                self.angle,
                self.drift - shift,
                span,
            );
            bounds.0 = bounds.0.min(self.center + lo - self.radius);
            bounds.1 = bounds.1.max(self.center + hi + self.radius);
        }
        if !bounds.0.is_finite() || !bounds.1.is_finite() {
            return Err("Rotation sweep support projection is nonfinite".into());
        }
        Ok(bounds)
    }
}

/// A translating plane separates the complete swept shapes, not merely their
/// initial contact witnesses. Halving only searches for a certifiable interval;
/// it never treats discrete clear samples as proof of a clear interval.
pub fn certified_prefix(
    a: &SupportMotion,
    b: &SupportMotion,
    remaining: f32,
    plane_shifts: [f64; 3],
    samples: &mut u32,
    budget: u32,
) -> Result<Option<f32>, String> {
    let initial_a = a.bounds(0., 0., samples, budget)?.1;
    let initial_b = b.bounds(0., 0., samples, budget)?.0;
    if initial_a > initial_b {
        return Ok(None);
    }
    let mut span = remaining;
    for _ in 0..24 {
        // The midpoint pivot speed alone is too restrictive for an offset COM:
        // try either pivot's speed too, always proving the complete interval.
        for (i, shift) in plane_shifts.iter().enumerate() {
            if plane_shifts[..i].contains(shift) {
                continue;
            }
            let swept_a = a.bounds(f64::from(span), *shift, samples, budget)?.1;
            let swept_b = b.bounds(f64::from(span), *shift, samples, budget)?.0;
            if swept_a <= initial_a && swept_b >= initial_b {
                return Ok(Some(span));
            }
        }
        span *= 0.5;
    }
    Ok(None)
}

/// Extrema of n·R(axis, angle*t)point + drift*t on [0, span]. The sphere
/// radius in a ball/capsule support representation is constant under rotation.
pub fn projection_bounds(
    point: DVec3,
    normal: DVec3,
    axis: DVec3,
    angle: f64,
    drift: f64,
    span: f64,
) -> (f64, f64) {
    let initial = normal.dot(point);
    if angle == 0. {
        let end = initial + drift * span;
        return (initial.min(end), initial.max(end));
    }
    let a = normal.dot(point - axis * axis.dot(point));
    let b = normal.dot(axis.cross(point));
    let sample =
        |t: f64| initial + a * (libm::cos(angle * t) - 1.) + b * libm::sin(angle * t) + drift * t;
    let end = sample(span);
    let mut bounds = (initial.min(end), initial.max(end));
    // Derivative: (b*w)cos(wt) - (a*w)sin(wt) + drift.
    let u = b * angle;
    let v = -a * angle;
    let radius = libm::hypot(u, v);
    if radius != 0. && drift.abs() <= radius {
        let phase = libm::atan2(v, u);
        let offset = libm::acos((-drift / radius).clamp(-1., 1.));
        // Requests contain at most one turn; this covers either signed interval.
        for winding in -2..=2 {
            for root in [phase - offset, phase + offset] {
                let t = (root + f64::from(winding) * std::f64::consts::TAU) / angle;
                if t > 0. && t < span {
                    let value = sample(t);
                    bounds.0 = bounds.0.min(value);
                    bounds.1 = bounds.1.max(value);
                }
            }
        }
    }
    bounds
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extrema_include_interior_and_signed_turns() {
        for angle in [std::f64::consts::TAU, -std::f64::consts::TAU] {
            let (lo, hi) = projection_bounds(DVec3::X, DVec3::X, DVec3::Z, angle, 0., 1.);
            assert!((lo + 1.).abs() < 1e-12);
            assert!((hi - 1.).abs() < 1e-12);
        }
        assert_eq!(
            projection_bounds(DVec3::Y, DVec3::X, DVec3::Z, 0., -2., 0.5),
            (-1., 0.)
        );
    }
}
