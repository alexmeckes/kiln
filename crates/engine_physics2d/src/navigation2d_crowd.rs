//! Cooperative local steering from one immutable pre-follow neighbor frame.
use super::*;
use engine_features::PreparedNavigation2d;
use glam::Vec2;
pub const NAVIGATION_CROWD2D: &str = "engine.navigation_crowd2d@1";
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCrowd2d {
    pub neighbor_distance: f32,
    pub horizon_ticks: u32,
    /// Higher values keep preference; lower-priority followers slow before avoidance.
    pub priority: i16,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationNeighbor2d {
    pub entity: String,
    pub position: [f32; 2],
    pub velocity: [f32; 2],
    pub radius: f32,
    pub priority: i16,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCrowdSample2d {
    pub owner: String,
    pub policy: NavigationCrowd2d,
    pub neighbors: Vec<NavigationNeighbor2d>,
    /// Producer-owned clearance observations for the nine deterministic candidates.
    pub clear: [bool; 9],
}
pub(super) fn policy(p: &NavigationCrowd2d) -> Result<(), String> {
    if !p.neighbor_distance.is_finite()
        || !(0.1..=100.).contains(&p.neighbor_distance)
        || !(1..=120).contains(&p.horizon_ticks)
        || !(-128..=127).contains(&p.priority)
    {
        return Err("Invalid crowd distance, horizon or priority".into());
    }
    Ok(())
}
pub(super) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<NavigationCrowd2d>(NAVIGATION_CROWD2D,json!({"requires":[NAVIGATION_AGENT2D],"description":"Opt-in deterministic local XY crowd steering. Nine serial velocity candidates use one prior-motion neighbor frame and sampled grid clearance. No deadlock or dense-crowd guarantee.","fields":{"neighbor_distance":"0.1..100 meters","horizon_ticks":"1..120","priority":"-128..127"}}),policy).map(|_| ())
}
pub(super) struct CrowdFrameEntry {
    pub grid: String,
    pub neighbor: NavigationNeighbor2d,
}
pub(super) fn capture_with_followers(
    w: &EngineWorld,
    followers: &[runtime::FollowerSnapshot],
) -> Result<Vec<CrowdFrameEntry>, String> {
    if !w.has_component_type::<NavigationCrowd2d>()
        || w.iter::<NavigationCrowd2d>().next().is_none()
    {
        return Ok(Vec::new());
    }
    let mut frame = Vec::with_capacity(followers.len());
    for follower in followers {
        if !follower.active {
            continue;
        }
        let a = w.get::<NavigationAgent2d>(&follower.id).unwrap();
        let velocity = w
            .get::<crate::TopDownMotor2d>(&follower.id)
            .and_then(|m| m.receipt.as_ref())
            .map_or([0.; 2], |r| {
                r.applied_translation
                    .map(|v| v * engine_core::TICK_HZ as f32)
            });
        let priority = w
            .get::<NavigationCrowd2d>(&follower.id)
            .map_or(0, |p| p.priority);
        frame.push(CrowdFrameEntry {
            grid: a.grid.clone(),
            neighbor: NavigationNeighbor2d {
                entity: follower.id.clone(),
                position: follower.start,
                velocity,
                radius: follower.profile.radius + follower.profile.skin_width,
                priority,
            },
        });
    }
    if frame.len() > 64 {
        return Err("Crowd exceeds64 followers".into());
    }
    Ok(frame)
}
fn collision(
    start: Vec2,
    radius: f32,
    velocity: Vec2,
    n: &NavigationNeighbor2d,
    horizon: f32,
) -> bool {
    let delta = Vec2::from_array(n.position) - start;
    let relative = Vec2::from_array(n.velocity) - velocity;
    // Within the extra avoidance margin, permit separating motion. Treating
    // the t=0 margin overlap as a collision for every candidate would deadlock
    // two nonpenetrating circles at rest. Physics still resolves actual overlap.
    if delta.length_squared() < (radius + n.radius + 0.02).powi(2) && delta.dot(relative) > 0. {
        return false;
    }
    let time = if relative.length_squared() > 1e-10 {
        (-delta.dot(relative) / relative.length_squared()).clamp(0., horizon)
    } else {
        0.
    };
    (delta + relative * time).length_squared() < (radius + n.radius + 0.02).powi(2)
}
fn candidates(
    start: [f32; 2],
    radius: f32,
    desired: [f32; 2],
    s: &NavigationCrowdSample2d,
) -> [Vec2; 9] {
    let mut preferred = Vec2::from_array(desired);
    let horizon = s.policy.horizon_ticks as f32 / engine_core::TICK_HZ as f32;
    if s.neighbors.iter().any(|n| {
        (n.priority > s.policy.priority || (n.priority == s.policy.priority && n.entity < s.owner))
            && collision(Vec2::from_array(start), radius, preferred, n, horizon)
    }) {
        preferred *= 0.5;
    }
    let rotate = |cos: f32, sin: f32| {
        Vec2::new(
            preferred.x * cos - preferred.y * sin,
            preferred.x * sin + preferred.y * cos,
        )
    };
    [
        preferred,
        rotate(0.8660254, -0.5),
        rotate(0.8660254, 0.5),
        rotate(0.5, -0.8660254),
        rotate(0.5, 0.8660254),
        rotate(0., -1.),
        rotate(0., 1.),
        preferred * 0.5,
        Vec2::ZERO,
    ]
}
pub(super) fn resolve(
    start: [f32; 2],
    radius: f32,
    desired: [f32; 2],
    s: &NavigationCrowdSample2d,
) -> Result<[f32; 2], String> {
    policy(&s.policy)?;
    if !validation::canonical_id(&s.owner)
        || s.neighbors.len() > 63
        || s.neighbors.windows(2).any(|p| p[0].entity >= p[1].entity)
    {
        return Err("Invalid ordered crowd sample".into());
    }
    for n in &s.neighbors {
        if !validation::canonical_id(&n.entity)
            || n.entity == s.owner
            || !n.radius.is_finite()
            || !(0.001..=1000.).contains(&n.radius)
            || n.position
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 100000.)
            || n.velocity.iter().any(|v| !v.is_finite() || v.abs() > 200.)
            || !(-128..=127).contains(&n.priority)
            || (Vec2::from_array(n.position) - Vec2::from_array(start)).length()
                > s.policy.neighbor_distance + 0.001
        {
            return Err("Invalid bounded crowd neighbor".into());
        }
    }
    let horizon = s.policy.horizon_ticks as f32 / engine_core::TICK_HZ as f32;
    for (i, v) in candidates(start, radius, desired, s).iter().enumerate() {
        if s.clear[i]
            && !s
                .neighbors
                .iter()
                .any(|n| collision(Vec2::from_array(start), radius, *v, n, horizon))
        {
            return Ok(v.to_array());
        }
    }
    Ok([0.; 2])
}
pub(super) fn sample(
    w: &EngineWorld,
    id: &str,
    start: [f32; 2],
    profile: NavigationProfile2d,
    desired: [f32; 2],
    grid: &PreparedNavigation2d,
    frame: &[CrowdFrameEntry],
) -> Result<Option<NavigationCrowdSample2d>, String> {
    if frame.is_empty() {
        return Ok(None);
    }
    let Some(policy) = w.get::<NavigationCrowd2d>(id) else {
        return Ok(None);
    };
    let agent = w.get::<NavigationAgent2d>(id).unwrap();
    let start_vec = Vec2::from_array(start);
    let limit = policy.neighbor_distance;
    let neighbors = frame
        .iter()
        .filter(|entry| {
            if entry.neighbor.entity.as_str() == id || entry.grid != agent.grid {
                return false;
            }
            let diff = Vec2::from_array(entry.neighbor.position) - start_vec;
            diff.x.abs() <= limit && diff.y.abs() <= limit && diff.length() <= limit
        })
        .map(|entry| entry.neighbor.clone())
        .collect();
    let mut s = NavigationCrowdSample2d {
        owner: id.into(),
        policy: policy.clone(),
        neighbors,
        clear: [false; 9],
    };
    let horizon = 1. / engine_core::TICK_HZ as f32;
    for (i, v) in candidates(start, profile.radius + profile.skin_width, desired, &s)
        .iter()
        .enumerate()
    {
        s.clear[i] = grid.segment_clear(start, (start_vec + *v * horizon).to_array())?;
    }
    Ok(Some(s))
}
