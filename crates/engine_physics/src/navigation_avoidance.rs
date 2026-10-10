//! Deterministic bounded local steering. Neighbor inputs are sampled together
//! before any agent submits motion; UUID order never becomes movement authority.
use super::*;
use glam::Vec2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationAvoidance {
    pub neighbor_distance: f32,
    pub horizon_seconds: f32,
    pub margin: f32,
}
impl NavigationAvoidance {
    pub fn validate(&self) -> Result<(), String> {
        if !self.neighbor_distance.is_finite()
            || !(0.1..=100.).contains(&self.neighbor_distance)
            || !self.horizon_seconds.is_finite()
            || !(0.05..=5.).contains(&self.horizon_seconds)
            || !self.margin.is_finite()
            || !(0. ..=2.).contains(&self.margin)
        {
            return Err(
                "Avoidance requires neighbor distance 0.1..100, horizon 0.05..5 and margin 0..2"
                    .into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationNeighbor {
    pub entity: String,
    pub foot: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub velocity: [f32; 2],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationSteeringSample {
    pub corridor: engine_features::NavigationBakedRegion,
    pub owner: NavigationNeighbor,
    pub settings: NavigationAvoidance,
    pub neighbors: Vec<NavigationNeighbor>,
}

pub(crate) fn steer(
    preferred: [f32; 3],
    sample: &NavigationSteeringSample,
) -> Result<[f32; 3], String> {
    sample.settings.validate()?;
    let valid = |n: &NavigationNeighbor| {
        canonical_id(&n.entity)
            && finite_point(&n.foot)
            && n.radius.is_finite()
            && (0.001..=1000.).contains(&n.radius)
            && n.height.is_finite()
            && (2. * n.radius..=2000.).contains(&n.height)
            && n.velocity.iter().all(|v| v.is_finite() && v.abs() <= 120.)
    };
    if !valid(&sample.owner)
        || sample.neighbors.len() > 63
        || sample
            .neighbors
            .iter()
            .any(|n| !valid(n) || n.entity == sample.owner.entity)
        || !sample
            .neighbors
            .windows(2)
            .all(|pair| pair[0].entity < pair[1].entity)
    {
        return Err(
            "Avoidance sample requires bounded distinct UUID-sorted neighbor observations".into(),
        );
    }
    if !(3..=16).contains(&sample.corridor.vertices.len())
        || sample
            .corridor
            .vertices
            .iter()
            .flatten()
            .any(|v| !v.is_finite() || v.abs() > 100000.)
    {
        return Err("Avoidance corridor is invalid".into());
    }
    let inside = |p: Vec2| {
        sample.corridor.vertices.iter().enumerate().all(|(i, a)| {
            let b = sample.corridor.vertices[(i + 1) % sample.corridor.vertices.len()];
            let edge = Vec2::new(b[0] - a[0], b[2] - a[2]);
            edge.perp_dot(p - Vec2::new(a[0], a[2])) <= 0.0001 * edge.length()
        })
    };
    let velocity = Vec2::new(preferred[0], preferred[2]) * engine_core::TICK_HZ as f32;
    let mut candidates = Vec::with_capacity(17);
    // Fixed relative-angle order gives head-on agents the same passing convention.
    // Frozen UUID-sorted observations remove agent iteration order as an input.
    for angle in [0f32, 0.4, -0.4, 0.8, -0.8, 1.3, -1.3, std::f32::consts::PI] {
        let axis = Vec2::from_angle(angle);
        let (sin, cos) = (axis.y, axis.x);
        let candidate = Vec2::new(
            cos * velocity.x - sin * velocity.y,
            sin * velocity.x + cos * velocity.y,
        );
        candidates.push(candidate);
        candidates.push(candidate * 0.5);
    }
    candidates.push(Vec2::ZERO);
    let origin = Vec2::new(sample.owner.foot[0], sample.owner.foot[2]);
    let mut best = (f32::INFINITY, Vec2::ZERO);
    for candidate in candidates {
        if !inside(origin + candidate / engine_core::TICK_HZ as f32) {
            continue;
        }
        let mut penalty = (candidate - velocity).length_squared();
        for neighbor in &sample.neighbors {
            if neighbor.foot[1] >= sample.owner.foot[1] + sample.owner.height
                || sample.owner.foot[1] >= neighbor.foot[1] + neighbor.height
            {
                continue;
            }
            let offset = Vec2::new(neighbor.foot[0], neighbor.foot[2]) - origin;
            if offset.length() > sample.settings.neighbor_distance {
                continue;
            }
            let relative = candidate - Vec2::from_array(neighbor.velocity);
            let time = if relative.length_squared() > 1e-8 {
                (offset.dot(relative) / relative.length_squared())
                    .clamp(0., sample.settings.horizon_seconds)
            } else {
                0.
            };
            let separation = (offset - relative * time).length();
            let required = sample.owner.radius + neighbor.radius + sample.settings.margin;
            if separation < required {
                penalty += 10000. + (required - separation) * 10000.;
            }
        }
        if penalty < best.0 {
            best = (penalty, candidate);
        }
    }
    Ok([
        best.1.x / engine_core::TICK_HZ as f32,
        0.,
        best.1.y / engine_core::TICK_HZ as f32,
    ])
}
