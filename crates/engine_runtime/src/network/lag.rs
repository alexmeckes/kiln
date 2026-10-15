//! Bounded read-only historical hit proxies. No live solver/world rewind, damage
//! rules, or automatic collision inference. The host owns weapon/rate policy.
use super::*;
use glam::{Mat4, Vec3};
use std::collections::VecDeque;
pub const NETWORK_HITBOX: &str = "engine.network_hitbox@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "shape", rename_all = "snake_case", deny_unknown_fields)]
pub enum NetworkHitbox {
    Box { half_extents: [f32; 3], groups: u32 },
    Sphere { radius: f32, groups: u32 },
}
impl NetworkHitbox {
    pub fn validate(&self) -> Result<(), String> {
        let (values, groups) = match self {
            Self::Box {
                half_extents,
                groups,
            } => (half_extents.to_vec(), *groups),
            Self::Sphere { radius, groups } => (vec![*radius], *groups),
        };
        if groups == 0
            || values
                .iter()
                .any(|v| !v.is_finite() || *v <= 0. || *v > 10000.)
        {
            return Err(
                "Historical hitboxes require positive dimensions <=10000 and nonzero groups".into(),
            );
        }
        Ok(())
    }
    fn groups(&self) -> u32 {
        match self {
            Self::Box { groups, .. } | Self::Sphere { groups, .. } => *groups,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LagSettings {
    pub history_ticks: u64,
    pub max_distance: f32,
    /// Maximum world-space distance from the sampled shooter origin.
    pub origin_radius: f32,
}
impl Default for LagSettings {
    fn default() -> Self {
        Self {
            history_ticks: 12,
            max_distance: 1000.,
            origin_radius: 2.,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LagQuery {
    pub tick: u64,
    pub ownership_epoch: u64,
    pub shooter: String,
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub distance: f32,
    pub groups: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HistoricalHit {
    pub entity: String,
    pub tick: u64,
    pub distance: f32,
    pub point: [f32; 3],
}
struct Proxy {
    id: String,
    owner: Option<String>,
    matrix: Mat4,
    shape: NetworkHitbox,
}
struct Sample {
    tick: u64,
    epoch: u64,
    proxies: Vec<Proxy>,
}
pub(super) struct LagHistory {
    settings: LagSettings,
    frames: VecDeque<Sample>,
    presentation_epoch: u64,
}
impl LagHistory {
    pub(super) fn new(settings: LagSettings) -> Result<Self, String> {
        if !(1..=60).contains(&settings.history_ticks)
            || !settings.max_distance.is_finite()
            || !(0.001..=100000.).contains(&settings.max_distance)
            || !settings.origin_radius.is_finite()
            || !(0. ..=100.).contains(&settings.origin_radius)
        {
            return Err("Lag compensation requires 1..60 history ticks, distance 0.001..100000 and origin radius 0..100".into());
        }
        Ok(Self {
            settings,
            frames: VecDeque::new(),
            presentation_epoch: 0,
        })
    }
    pub(super) fn rebased(&self, world: &EngineWorld, epoch: u64) -> Result<Self, String> {
        let mut next = Self::new(self.settings.clone())?;
        next.capture(world, epoch)?;
        Ok(next)
    }
    pub(super) fn capture(&mut self, world: &EngineWorld, epoch: u64) -> Result<(), String> {
        let ids = world.query::<NetworkHitbox>();
        if ids.len() > 256 {
            return Err("Historical hitbox capacity 256 exceeded".into());
        }
        let mut proxies = Vec::new();
        for id in ids {
            let matrix = world.world_matrix(&id)?;
            if !matrix.is_finite()
                || !matrix.inverse().is_finite()
                || matrix.determinant().abs() < 1e-12
            {
                return Err(
                    "Historical hitboxes require invertible finite world transforms".into(),
                );
            }
            let shape = world.get::<NetworkHitbox>(&id).unwrap().clone();
            shape.validate()?;
            proxies.push(Proxy {
                owner: view::owner(world, &id).map(str::to_owned),
                id,
                matrix,
                shape,
            });
        }
        let tick = world.tick();
        if self.presentation_epoch != world.presentation_epoch()
            || self
                .frames
                .back()
                .is_some_and(|f| f.epoch != epoch || f.tick >= tick)
        {
            self.frames.clear();
        }
        self.presentation_epoch = world.presentation_epoch();
        self.frames.push_back(Sample {
            tick,
            epoch,
            proxies,
        });
        while self
            .frames
            .front()
            .is_some_and(|f| f.tick.saturating_add(self.settings.history_ticks) < tick)
        {
            self.frames.pop_front();
        }
        Ok(())
    }
    fn cast(
        &self,
        peer: &str,
        joined: u64,
        current: u64,
        query: &LagQuery,
    ) -> Result<Vec<HistoricalHit>, String> {
        let origin = Vec3::from_array(query.origin);
        let direction = Vec3::from_array(query.direction);
        if query.tick < joined
            || query.tick > current
            || current - query.tick > self.settings.history_ticks
            || !origin.is_finite()
            || !direction.is_finite()
            || (direction.length_squared() - 1.).abs() > 0.001
            || !query.distance.is_finite()
            || query.distance <= 0.
            || query.distance > self.settings.max_distance
            || query.groups == 0
        {
            return Err("Historical query outside admitted time/ray bounds".into());
        }
        let sample = self
            .frames
            .iter()
            .find(|f| f.tick == query.tick && f.epoch == query.ownership_epoch)
            .ok_or("Historical frame unavailable or retired")?;
        let shooter = sample
            .proxies
            .iter()
            .find(|p| p.id == query.shooter && p.owner.as_deref() == Some(peer))
            .ok_or("Historical shooter must be an owned hitbox")?;
        if origin.distance(shooter.matrix.transform_point3(Vec3::ZERO))
            > self.settings.origin_radius
        {
            return Err("Historical ray origin exceeds sampled shooter allowance".into());
        }
        let mut hits = Vec::new();
        for proxy in &sample.proxies {
            if proxy.id == query.shooter || proxy.shape.groups() & query.groups == 0 {
                continue;
            }
            let inverse = proxy.matrix.inverse();
            let o = inverse.transform_point3(origin);
            // Preserve the world distance parameter, including nonuniform scale.
            let d = inverse.transform_vector3(direction);
            if !o.is_finite() || !d.is_finite() {
                return Err("Historical ray transform overflow".into());
            }
            if let Some(distance) = intersect(o, d, &proxy.shape, query.distance) {
                hits.push(HistoricalHit {
                    entity: proxy.id.clone(),
                    tick: query.tick,
                    distance,
                    point: (origin + direction * distance).to_array(),
                });
            }
        }
        hits.sort_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then(a.entity.cmp(&b.entity))
        });
        Ok(hits)
    }
}
fn intersect(o: Vec3, d: Vec3, shape: &NetworkHitbox, max: f32) -> Option<f32> {
    match shape {
        NetworkHitbox::Box { half_extents, .. } => {
            let mut lo = 0f32;
            let mut hi = max;
            for axis in 0..3 {
                if d[axis].abs() < 1e-12 {
                    if o[axis].abs() > half_extents[axis] {
                        return None;
                    }
                    continue;
                }
                let a = (-half_extents[axis] - o[axis]) / d[axis];
                let b = (half_extents[axis] - o[axis]) / d[axis];
                lo = lo.max(a.min(b));
                hi = hi.min(a.max(b));
                if lo > hi {
                    return None;
                }
            }
            Some(lo)
        }
        NetworkHitbox::Sphere { radius, .. } => {
            let c = o.length_squared() - radius * radius;
            if c <= 0. {
                return Some(0.);
            }
            let a = d.length_squared();
            let b = o.dot(d);
            let disc = b * b - a * c;
            if disc < 0. {
                return None;
            }
            let t = (-b - libm::sqrtf(disc)) / a;
            (t >= 0. && t <= max).then_some(t)
        }
    }
}
impl NetworkServer {
    pub fn configure_lag_compensation(&mut self, settings: LagSettings) -> Result<(), String> {
        if self.peers.values().any(|p| p.generation != 0) {
            return Err("Configure lag history before any join".into());
        }
        let mut history = LagHistory::new(settings)?;
        history.capture(self.simulation.engine().world(), self.ownership_epoch)?;
        self.lag_history = Some(history);
        Ok(())
    }
    /// Trusted host API only. Authenticate the shooter and validate temporal and
    /// ownership provenance; game policy decides fire cadence and hit effects.
    /// No HTTP query endpoint is provided, avoiding a hidden-entity oracle.
    pub fn historical_hits(
        &self,
        peer: &str,
        ticket: &str,
        generation: u64,
        query: &LagQuery,
    ) -> Result<Vec<HistoricalHit>, String> {
        self.admitted(peer, ticket, generation)?;
        if query.ownership_epoch != self.ownership_epoch
            || view::owner(self.simulation.engine().world(), &query.shooter) != Some(peer)
        {
            return Err("Historical query has stale ownership".into());
        }
        self.lag_history
            .as_ref()
            .ok_or("Lag compensation is not configured")?
            .cast(
                peer,
                self.peers[peer].joined_tick,
                self.simulation.engine().tick(),
                query,
            )
    }
    pub(super) fn capture_lag_history(&mut self) -> Result<(), String> {
        if let Some(history) = &mut self.lag_history {
            history.capture(self.simulation.engine().world(), self.ownership_epoch)?;
        }
        Ok(())
    }
}
