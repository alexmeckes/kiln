//! Explicit directed transitions between disconnected walkable regions.
use super::navigation::*;
use serde::{Deserialize, Serialize};

pub const MAX_NAVIGATION_LINKS: usize = 256;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NavigationLinkKind {
    Jump,
    Drop,
    /// Thirty-second bounded physical carrier traversal (includes boarding).
    Ride,
}

/// A directed, author-certified entry/exit pair. Link geometry does not assert
/// that physical clearance exists between those anchors; physics remains authority.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationLink {
    pub from: String,
    pub to: String,
    pub entry: [f32; 3],
    pub exit: [f32; 3],
    pub kind: NavigationLinkKind,
    pub clearance: NavigationClearance,
    pub enabled: bool,
    /// Nonnegative additional distance cost; never changes physical movement.
    pub extra_cost: f32,
}

/// Fixed capsule/controller capabilities used to admit ballistic links. Omitted
/// capabilities mean walking only, preserving old route requests.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationTraversalCapabilities {
    pub speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    pub max_drop: f32,
}
impl NavigationTraversalCapabilities {
    pub fn validate(&self) -> Result<(), String> {
        if !self.speed.is_finite()
            || !(0.001..=120.).contains(&self.speed)
            || !self.jump_speed.is_finite()
            || !(0. ..=100.).contains(&self.jump_speed)
            || !self.gravity.is_finite()
            || !(0.001..=100.).contains(&self.gravity)
            || !self.max_drop.is_finite()
            || !(0. ..=100.).contains(&self.max_drop)
        {
            return Err(
                "Traversal needs bounded speed, jump speed, positive gravity and maximum drop"
                    .into(),
            );
        }
        Ok(())
    }
}

/// Flight estimate for routing and timeout budgets. Physical landing is observed,
/// never inferred from this estimate. Drop links permit takeoff run-up from ground.
pub fn navigation_link_flight(
    link: &NavigationLink,
    capabilities: &NavigationTraversalCapabilities,
) -> Option<f32> {
    if link.kind == NavigationLinkKind::Ride {
        return Some(28.);
    }
    let delta = glam::Vec3::from_array(link.exit) - glam::Vec3::from_array(link.entry);
    if delta.y < -capabilities.max_drop {
        return None;
    }
    let launch = match link.kind {
        NavigationLinkKind::Jump => capabilities.jump_speed,
        NavigationLinkKind::Drop if delta.y < 0. => 0.,
        _ => return None,
    };
    let discriminant = launch * launch - 2. * capabilities.gravity * delta.y;
    if discriminant < 0. {
        return None;
    }
    let duration = (launch + discriminant.sqrt()) / capabilities.gravity;
    let horizontal = glam::Vec2::new(delta.x, delta.z).length();
    (duration > 0. && duration <= 30. && horizontal <= capabilities.speed * duration)
        .then_some(duration)
}
