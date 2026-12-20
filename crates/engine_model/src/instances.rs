//! Immutable instance tables and bounded, presentation-only analytic trajectories.
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
pub const INSTANCE_SET: &str = "engine.instance_set@1";
pub const INSTANCE_BURST: &str = "engine.instance_burst@1";
pub const MAX_INSTANCES: usize = 65_536;
pub const MAX_INSTANCE_TABLE_BYTES: usize = 4 * 1024 * 1024;
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceRecord {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: f32,
    pub palette_row: u16,
    pub reveal_key: u16,
}
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceTable {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub records: Vec<InstanceRecord>,
}
fn position(v: &[f32; 3]) -> bool {
    v.iter().all(|x| x.is_finite() && x.abs() <= 10_000.)
}
#[inline]
fn rotation_unit_valid(rotation: &[f32; 4]) -> bool {
    let norm_sq = f64::from(rotation[0]) * f64::from(rotation[0])
        + f64::from(rotation[1]) * f64::from(rotation[1])
        + f64::from(rotation[2]) * f64::from(rotation[2])
        + f64::from(rotation[3]) * f64::from(rotation[3]);
    // Inside [0.99980002, 1.00019998], `|sqrt(norm_sq) - 1.0| < 1e-4` is guaranteed
    // without calling `libm::sqrt`; outside, fall back to exact `libm::sqrt`.
    if (0.999_800_02..=1.000_199_98).contains(&norm_sq) {
        return true;
    }
    let norm = libm::sqrt(norm_sq);
    norm.is_finite() && (norm - 1.).abs() <= 1e-4
}
fn hash(v: &str) -> bool {
    crate::is_lowercase_sha256(v)
}
impl InstanceTable {
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 40 || bytes.len() > MAX_INSTANCE_TABLE_BYTES || &bytes[..4] != b"EINS" {
            return Err("Invalid EINS table size or magic".into());
        }
        let word = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        let count = word(8) as usize;
        if word(4) != 1
            || word(12) != 0
            || !(1..=MAX_INSTANCES).contains(&count)
            || bytes.len() != 40 + count * 40
        {
            return Err("Invalid EINS version, reserved word, count or record length".into());
        }
        let vector = |offset| std::array::from_fn(|i| f32::from_bits(word(offset + i * 4)));
        let min = vector(16);
        let max = vector(28);
        if !position(&min) || !position(&max) || (0..3).any(|i| min[i] > max[i]) {
            return Err("Invalid EINS position bounds".into());
        }
        let mut records = Vec::with_capacity(count);
        for n in 0..count {
            let i = 40 + n * 40;
            let p = vector(i);
            let rotation: [f32; 4] = std::array::from_fn(|j| f32::from_bits(word(i + 12 + j * 4)));
            let scale = f32::from_bits(word(i + 28));
            if !position(&p)
                || (0..3).any(|j| p[j] < min[j] || p[j] > max[j])
                || !rotation_unit_valid(&rotation)
                || !scale.is_finite()
                || scale <= 0.
                || scale > 1000.
                || word(i + 36) != 0
            {
                return Err(format!("Invalid EINS record {n}"));
            }
            records.push(InstanceRecord {
                position: p,
                rotation,
                scale,
                palette_row: u16::from_le_bytes(bytes[i + 32..i + 34].try_into().unwrap()),
                reveal_key: u16::from_le_bytes(bytes[i + 34..i + 36].try_into().unwrap()),
            });
        }
        Ok(Self { min, max, records })
    }
    fn validate_records(&self) -> Result<(), String> {
        if !(1..=MAX_INSTANCES).contains(&self.records.len()) {
            return Err("Invalid instance count".into());
        }
        if !position(&self.min) || !position(&self.max) || (0..3).any(|i| self.min[i] > self.max[i])
        {
            return Err("Invalid EINS position bounds".into());
        }
        for (n, r) in self.records.iter().enumerate() {
            if !position(&r.position)
                || (0..3).any(|j| r.position[j] < self.min[j] || r.position[j] > self.max[j])
                || !rotation_unit_valid(&r.rotation)
                || !r.scale.is_finite()
                || r.scale <= 0.
                || r.scale > 1000.
            {
                return Err(format!("Invalid EINS record {n}"));
            }
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate_records()?;
        let mut bytes = Vec::with_capacity(40 + self.records.len() * 40);
        bytes.extend_from_slice(b"EINS");
        for v in [1u32, self.records.len() as u32, 0] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        for v in self.min.into_iter().chain(self.max) {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        for r in &self.records {
            for v in r.position.into_iter().chain(r.rotation).chain([r.scale]) {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            bytes.extend_from_slice(&r.palette_row.to_le_bytes());
            bytes.extend_from_slice(&r.reveal_key.to_le_bytes());
            bytes.extend_from_slice(&0u32.to_le_bytes());
        }
        Ok(bytes)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceShadows {
    Cast,
    #[default]
    ReceiveOnly,
    None,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceOutlineIds {
    #[default]
    Instance,
    Entity,
    None,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceSet {
    pub mesh: String,
    pub mesh_node: u32,
    pub table: String,
    pub visible: [u32; 2],
    #[serde(default)]
    pub shadows: InstanceShadows,
    #[serde(default)]
    pub outline_ids: InstanceOutlineIds,
}
impl InstanceSet {
    pub fn validate(&self) -> Result<(), String> {
        if !hash(&self.mesh)
            || !hash(&self.table)
            || self.visible[0].saturating_add(self.visible[1]) > MAX_INSTANCES as u32
        {
            return Err(
                "Instance set requires mesh/table hashes and a bounded visible range".into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BurstSurface {
    Plane {
        center: [f32; 3],
    },
    Dome {
        center: [f32; 3],
        radius: f32,
        height: f32,
        exponent: f32,
    },
}
fn bounded(x: f32, min: f32, max: f32) -> bool {
    x.is_finite() && (min..=max).contains(&x)
}
impl BurstSurface {
    pub fn validate(&self) -> Result<(), String> {
        let valid = match self {
            Self::Plane { center } => position(center),
            Self::Dome {
                center,
                radius,
                height,
                exponent,
            } => {
                position(center)
                    && bounded(*radius, 0.01, 100.)
                    && bounded(*height, 0., 100.)
                    && bounded(*exponent, 0.25, 8.)
            }
        };
        if valid {
            Ok(())
        } else {
            Err("Invalid bounded burst surface".into())
        }
    }
    /// Surface height and upward normal. Dome extends as a plane outside its radius.
    pub fn sample(&self, x: f32, z: f32) -> (f32, [f32; 3]) {
        match *self {
            Self::Plane { center } => (center[1], [0., 1., 0.]),
            Self::Dome {
                center,
                radius,
                height,
                exponent,
            } => {
                let dx = x - center[0];
                let dz = z - center[2];
                let r2 = (dx * dx + dz * dz) / (radius * radius);
                if r2 >= 1. {
                    return (center[1], [0., 1., 0.]);
                }
                let base = 1. - r2;
                let h = height * libm::powf(base, exponent);
                let slope = 2. * height * exponent * libm::powf(base.max(1e-6), exponent - 1.)
                    / (radius * radius);
                let n = Vec3::new(dx * slope, 1., dz * slope).normalize();
                (center[1] + h, n.to_array())
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BurstTarget {
    pub center: [f32; 3],
    pub radius: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BurstEnd {
    Sink,
    Fade,
    Hold,
}
fn end_ticks() -> u32 {
    20
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Burst {
    pub start_tick: u64,
    pub seed: u32,
    pub count: u32,
    pub origin: [f32; 3],
    pub target: BurstTarget,
    pub flight_ticks: u32,
    pub apex: f32,
    pub bounces: u32,
    pub restitution: f32,
    pub spin: f32,
    pub settle_ticks: u32,
    pub end: BurstEnd,
    #[serde(default = "end_ticks")]
    pub end_ticks: u32,
    pub palette_row: u8,
}
impl Burst {
    pub fn validate(&self) -> Result<(), String> {
        if self.start_tick > (1u64 << 53) - 1
            || !(1..=256).contains(&self.count)
            || !(1..=600).contains(&self.flight_ticks)
            || self.settle_ticks > 600
            || self.end_ticks > 120
            || self.flight_ticks + self.settle_ticks + self.end_ticks > 600
            || self.bounces > 4
            || !position(&self.origin)
            || !position(&self.target.center)
            || !bounded(self.target.radius, 0., 100.)
            || !bounded(self.apex, 0., 100.)
            || !bounded(self.restitution, 0., 1.)
            || !bounded(self.spin, 0., 64.)
        {
            return Err("Invalid bounded analytic burst".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceBurst {
    pub mesh: String,
    pub mesh_node: u32,
    pub max_live: u32,
    pub surface: BurstSurface,
    pub bursts: Vec<Burst>,
}
impl InstanceBurst {
    pub fn validate(&self) -> Result<(), String> {
        if !hash(&self.mesh) || !(1..=1024).contains(&self.max_live) || self.bursts.len() > 32 {
            return Err("Invalid mesh hash or analytic burst limits".into());
        }
        self.surface.validate()?;
        for burst in &self.bursts {
            burst.validate()?;
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct BurstTransform {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: f32,
    pub fade: f32,
}
fn random(seed: u32, lane: u32) -> f32 {
    let mut x = seed.wrapping_add(lane.wrapping_mul(0x9e3779b9));
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^= x >> 16;
    (x >> 8) as f32 / 16_777_216.
}
/// Exact integer age is narrowed only after the bounded lifetime check. No material clock.
/// The flight stays above the sampled terrain; hops occupy the settling interval.
pub fn burst_transform(
    b: &Burst,
    s: &BurstSurface,
    i: u32,
    tau_ticks: u64,
    frac: f32,
) -> Option<BurstTransform> {
    if i >= b.count || !frac.is_finite() || !(0. ..=1.).contains(&frac) {
        return None;
    }
    let duration = u64::from(b.flight_ticks + b.settle_ticks + b.end_ticks);
    if b.end != BurstEnd::Hold && tau_ticks >= duration {
        return None;
    }
    let seed = b.seed.wrapping_add(i.wrapping_mul(0x85ebca6b));
    let angle = random(seed, 0) * std::f32::consts::TAU;
    let radius = libm::sqrtf(random(seed, 1)) * b.target.radius;
    let landing = Vec3::new(
        b.target.center[0] + libm::cosf(angle) * radius,
        0.,
        b.target.center[2] + libm::sinf(angle) * radius,
    );
    let (landing_y, normal) = s.sample(landing.x, landing.z);
    let age = if tau_ticks > duration {
        duration as f32
    } else {
        tau_ticks as f32 + frac
    };
    let flight = (age / b.flight_ticks as f32).clamp(0., 1.);
    let origin = Vec3::from_array(b.origin)
        + Vec3::new(
            (random(seed, 2) - 0.5) * 0.02,
            0.,
            (random(seed, 3) - 0.5) * 0.02,
        );
    let target = Vec3::new(landing.x, landing_y, landing.z);
    let mut p = origin.lerp(target, flight);
    p.y += 4. * b.apex * flight * (1. - flight);
    if flight < 1. {
        p.y = p.y.max(s.sample(p.x, p.z).0);
    } else if b.settle_ticks > 0 && b.bounces > 0 {
        let settle = ((age - b.flight_ticks as f32) / b.settle_ticks as f32).clamp(0., 1.);
        let phase = settle * b.bounces as f32;
        let hop = phase.floor() as i32;
        let t = phase - phase.floor();
        if settle < 1. {
            p.y += 4. * t * (1. - t) * b.apex * libm::powf(b.restitution, (hop + 1) as f32);
        }
    }
    let ending = if b.end_ticks == 0 {
        1.
    } else {
        ((age - (b.flight_ticks + b.settle_ticks) as f32) / b.end_ticks as f32).clamp(0., 1.)
    };
    let scale = if b.end == BurstEnd::Sink {
        1. - ending
    } else {
        1.
    };
    if b.end == BurstEnd::Sink {
        p.y -= ending;
    }
    let settled = if b.settle_ticks == 0 {
        flight
    } else {
        ((age - b.flight_ticks as f32) / b.settle_ticks as f32).clamp(0., 1.)
    };
    let align = Quat::from_rotation_arc(Vec3::Y, Vec3::from_array(normal));
    let spin = b.spin * age.min(b.flight_ticks as f32 + b.settle_ticks as f32) / 60.;
    let rotation = Quat::IDENTITY.slerp(align, settled) * Quat::from_rotation_y(spin);
    Some(BurstTransform {
        position: p.to_array(),
        rotation: rotation.to_array(),
        scale,
        fade: if b.end == BurstEnd::Fade { ending } else { 0. },
    })
}

/// Peak simultaneous admitted instances, allowing disjoint lifetimes in separate components.
pub fn peak_burst_instances<'a>(sources: impl IntoIterator<Item = &'a InstanceBurst>) -> u64 {
    let sources: Vec<_> = sources.into_iter().collect();
    let mut events = std::collections::BTreeMap::<u64, Vec<(usize, i64)>>::new();
    for (index, source) in sources.iter().enumerate() {
        for burst in &source.bursts {
            events
                .entry(burst.start_tick)
                .or_default()
                .push((index, i64::from(burst.count)));
            if burst.end != BurstEnd::Hold {
                events
                    .entry(burst.start_tick.saturating_add(
                        u64::from(burst.flight_ticks)
                            + u64::from(burst.settle_ticks)
                            + u64::from(burst.end_ticks),
                    ))
                    .or_default()
                    .push((index, -i64::from(burst.count)));
            }
        }
    }
    let mut live = vec![0i64; sources.len()];
    let mut total = 0i64;
    let mut peak = 0;
    for changes in events.values() {
        for &(index, delta) in changes {
            let cap = i64::from(sources[index].max_live);
            let before = live[index].min(cap);
            live[index] += delta;
            total += live[index].min(cap) - before;
        }
        peak = peak.max(total);
    }
    peak as u64
}

pub(crate) fn register(registry: &mut crate::ComponentRegistry) {
    use crate::{
        AssetKind, AssetPathSegment as Path, AssetReferenceDeclaration as Reference, Diagnostic,
    };
    registry
        .register::<InstanceSet>(
            INSTANCE_SET,
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"fields":{"mesh":{"type":"asset","kind":"mesh"},"mesh_node":{"type":"integer","minimum":0},"table":{"type":"asset","kind":"instance_table"},"visible":{"type":"array","length":2,"items":"u32","sum_maximum":65536},"shadows":{"enum":["cast","receive_only","none"],"default":"receive_only"},"outline_ids":{"enum":["instance","entity","none"],"default":"instance"}},"limits":{"sets":32,"instances":65536},"state_class":"A; table S; GPU buffers D"}"#,
            ),
            InstanceSet::validate,
        )
        .expect("unique instance set");
    registry
        .register::<InstanceBurst>(
            INSTANCE_BURST,
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"fields":{"mesh":{"type":"asset","kind":"mesh"},"mesh_node":{"type":"integer","minimum":0},"max_live":{"type":"integer","minimum":1,"maximum":1024},"surface":{"kind":["plane","dome"],"center":"finite float3 within +/-10000","radius":[0.01,100],"height":[0,100],"exponent":[0.25,8]},"bursts":{"type":"array","max_items":32,"items":{"start_tick":{"type":"integer","minimum":0,"maximum":9007199254740991},"seed":"u32","count":[1,256],"origin":"finite float3 within +/-10000","target":{"center":"finite float3 within +/-10000","radius":[0,100]},"flight_ticks":[1,600],"settle_ticks":[0,600],"end_ticks":{"range":[0,120],"default":20},"apex":[0,100],"bounces":[0,4],"restitution":[0,1],"spin":[0,64],"palette_row":[0,255],"end":["sink","fade","hold"],"total_ticks_maximum":600}}},"limits":{"scene_live_instances":1024},"state_class":"A; evaluated transforms D"}"#,
            ),
            InstanceBurst::validate,
        )
        .expect("unique instance burst");
    registry
        .register_component_asset_references(
            INSTANCE_SET,
            vec![
                Reference::new(AssetKind::Mesh, [Path::field("mesh")]),
                Reference::new(AssetKind::InstanceTable, [Path::field("table")]),
            ],
        )
        .expect("set references");
    registry
        .register_component_asset_references(
            INSTANCE_BURST,
            vec![Reference::new(AssetKind::Mesh, [Path::field("mesh")])],
        )
        .expect("burst references");
    registry.register_scene_validator("engine.instances.scene_limits@1", |scene| {
        let mut sets = 0usize;
        let mut instances = 0u64;
        let mut bursts = Vec::new();
        for entity in scene.entities.values() {
            if let Some(v) = entity.components.get(INSTANCE_SET).and_then(|v| InstanceSet::deserialize(v).ok()) { sets += 1; instances += u64::from(v.visible[1]); }
            if let Some(v) = entity.components.get(INSTANCE_BURST).and_then(|v| InstanceBurst::deserialize(v).ok()).filter(|v| v.validate().is_ok()) { bursts.push(v); }
        }
        if sets > 32 || instances > MAX_INSTANCES as u64 || peak_burst_instances(bursts.iter()) > 1024 {
            vec![Diagnostic::new("instance_scene_limit", "/entities", "Scene exceeds 32 sets, 65536 visible table instances or 1024 simultaneously live analytic instances")]
        } else { vec![] }
    }).expect("unique scene instance limits");
}

#[cfg(test)]
mod tests {
    use super::*;
    fn table() -> InstanceTable {
        InstanceTable {
            min: [-1.; 3],
            max: [1.; 3],
            records: vec![InstanceRecord {
                position: [0.; 3],
                rotation: [0., 0., 0., 1.],
                scale: 1.,
                palette_row: 255,
                reveal_key: 42,
            }],
        }
    }
    fn burst() -> Burst {
        Burst {
            start_tick: 100_000_000,
            seed: 7,
            count: 24,
            origin: [0., 3., 0.],
            target: BurstTarget {
                center: [0.; 3],
                radius: 2.5,
            },
            flight_ticks: 40,
            apex: 2.,
            bounces: 2,
            restitution: 0.35,
            spin: 12.,
            settle_ticks: 20,
            end: BurstEnd::Hold,
            end_ticks: 20,
            palette_row: 2,
        }
    }
    #[test]
    fn table_roundtrip_and_rejections() {
        let source = table();
        let encoded = source.encode().unwrap();
        assert_eq!(encoded.len(), 80);
        assert_eq!(InstanceTable::decode(&encoded).unwrap(), source);
        for (offset, value) in [
            (0, 0u32),
            (4, 2),
            (8, 0),
            (8, 65537),
            (12, 1),
            (16, f32::NAN.to_bits()),
            (28, (-2f32).to_bits()),
            (40, 2f32.to_bits()),
            (52, 1f32.to_bits()),
            (68, 0),
            (68, 1001f32.to_bits()),
            (76, 1),
        ] {
            let mut bytes = encoded.clone();
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(
                InstanceTable::decode(&bytes).is_err(),
                "offset {offset} value {value}"
            );
        }
        let mut bytes = encoded.clone();
        bytes.push(0);
        assert!(InstanceTable::decode(&bytes).is_err());
        assert!(InstanceTable::decode(&vec![0; MAX_INSTANCE_TABLE_BYTES + 1]).is_err());
    }
    #[test]
    fn bounded_bursts_land_and_restore_at_large_ticks() {
        let b = burst();
        let s = BurstSurface::Dome {
            center: [0., 0.1, 0.],
            radius: 3.2,
            height: 1.4,
            exponent: 1.6,
        };
        b.validate().unwrap();
        s.validate().unwrap();
        let restored: Burst = serde_json::from_slice(&serde_json::to_vec(&b).unwrap()).unwrap();
        for i in 0..b.count {
            for age in 0..=80 {
                let a = burst_transform(&b, &s, i, age, 0.25).unwrap();
                let r =
                    burst_transform(&restored, &s, i, (b.start_tick + age) - b.start_tick, 0.25)
                        .unwrap();
                assert_eq!(a, r);
                assert!(a.position[1] >= s.sample(a.position[0], a.position[2]).0 - 1e-5);
            }
            let landing = burst_transform(&b, &s, i, 60, 0.).unwrap();
            assert_eq!(
                landing.position[1],
                s.sample(landing.position[0], landing.position[2]).0
            );
            let n = Vec3::from_array(s.sample(landing.position[0], landing.position[2]).1);
            assert!((Quat::from_array(landing.rotation) * Vec3::Y).dot(n) > 0.99999);
            assert_eq!(
                burst_transform(&b, &s, i, u64::MAX, 0.),
                burst_transform(&b, &s, i, 80, 0.)
            );
        }
    }
    #[test]
    fn finite_ends_and_bounds() {
        let mut b = burst();
        let s = BurstSurface::Plane { center: [0.; 3] };
        b.end = BurstEnd::Fade;
        assert!(burst_transform(&b, &s, 0, 80, 0.).is_none());
        assert!(burst_transform(&b, &s, 24, 0, 0.).is_none());
        assert!(burst_transform(&b, &s, 0, 1, f32::NAN).is_none());
        for update in [0, 1, 2, 3] {
            let mut invalid = b.clone();
            match update {
                0 => invalid.count = 257,
                1 => invalid.start_tick = 1 << 53,
                2 => invalid.flight_ticks = 601,
                _ => invalid.spin = f32::INFINITY,
            };
            assert!(invalid.validate().is_err());
        }
        let catalog = crate::builtin_registry().catalog();
        assert_eq!(
            catalog["components"][INSTANCE_SET]["asset_references"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn wave50_rotation_unit_valid_matches_libm_sqrt_at_boundaries() {
        let reference = |r: &[f32; 4]| {
            let norm = libm::sqrt(r.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>());
            norm.is_finite() && (norm - 1.).abs() <= 1e-4
        };
        let cases: [[f32; 4]; 10] = [
            [0.0, 0.0, 0.0, 1.0],
            [0.5, 0.5, 0.5, 0.5],
            [0.0, 0.0, 0.0, 1.0 + 9e-5],
            [0.0, 0.0, 0.0, 1.0 - 9e-5],
            [0.0, 0.0, 0.0, 1.0 + 1.1e-4],
            [0.0, 0.0, 0.0, 1.0 - 1.1e-4],
            [0.0, 0.0, 0.0, 0.0],
            [f32::NAN, 0.0, 0.0, 1.0],
            [f32::INFINITY, 0.0, 0.0, 0.0],
            [0.70710677, 0.0, 0.70710677, 0.0],
        ];
        for r in cases {
            assert_eq!(rotation_unit_valid(&r), reference(&r), "rot={r:?}");
        }
    }
}
