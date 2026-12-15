//! Translation-only continuous trigger observations. Historical samples are saved;
//! resets and changed frames observe only the new endpoint.
use super::*;
use crate::deferred_commands::EntityLifetime;
use crate::messages::Message;
use crate::spatial::{SpatialDimensions, SpatialFilter};
use crate::spatial_volumes::SPATIAL_VOLUME;
use crate::swept_geometry::{SweptWorldShape, sweep_interval};

pub const SWEPT_TRIGGERS: &str = "engine.swept_triggers@1";
pub const MAX_SWEPT_TRIGGER_WATCHES: usize = 64;
pub const MAX_SWEPT_TRIGGER_TARGETS: usize = 4096;
pub const MAX_SWEPT_TRIGGER_EVENTS: usize = 128;
pub const MAX_SWEPT_TRIGGER_NARROWPHASE: usize = 4096;
pub const MAX_SWEPT_TRIGGER_PAIRS: usize = 262144;
pub const MAX_SWEPT_TRIGGER_STATE_BYTES: usize = 4 * 1024 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweptTriggerId {
    scene_id: uuid::Uuid,
    serial: u64,
}
impl SweptTriggerId {
    pub fn serial(self) -> u64 {
        self.serial
    }
    pub fn scene_id(self) -> uuid::Uuid {
        self.scene_id
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SweptTriggerShape {
    Sphere { radius: f32 },
    Capsule { radius: f32, half_height: f32 },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweptTriggerQuery {
    pub offset: [f32; 3],
    pub shape: SweptTriggerShape,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweptTriggerEvent {
    pub watch: SweptTriggerId,
    pub owner: EntityLifetime,
    pub target: EntityLifetime,
    pub sample_sequence: u64,
    pub enter_fraction: f64,
    pub exit_fraction: f64,
    pub started_inside: bool,
    pub ended_inside: bool,
    /// True for initial samples, resets and incompatible historical frames.
    pub sampled_only: bool,
}
impl Message for SweptTriggerEvent {
    const NAME: &'static str = "engine.swept_trigger_events@1";
    fn validate(&self) -> Result<(), String> {
        lifetime(&self.owner)?;
        lifetime(&self.target)?;
        if self.watch.serial == 0
            || self.watch.serial > MAX_TICK
            || self.sample_sequence == 0
            || self.sample_sequence > MAX_TICK
            || self.owner.entity_id == self.target.entity_id
            || !self.enter_fraction.is_finite()
            || !self.exit_fraction.is_finite()
            || !(0. ..=1.).contains(&self.enter_fraction)
            || self.exit_fraction < self.enter_fraction
            || self.exit_fraction > 1.
            || (!self.sampled_only
                && (self.started_inside != (self.enter_fraction == 0.)
                    || self.ended_inside != (self.exit_fraction == 1.)))
            || (self.sampled_only
                && (self.enter_fraction != 1.
                    || self.exit_fraction != 1.
                    || !self.ended_inside
                    || self.started_inside))
        {
            return Err("Invalid swept trigger event".into());
        }
        Ok(())
    }
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    dimensions: SpatialDimensions,
    owner: EntityLifetime,
    shape: SweptWorldShape,
    layers: u32,
    active: bool,
    linear: [[f32; 3]; 3],
    authored: serde_json::Value,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    query: SweptTriggerQuery,
    shape: SweptWorldShape,
    linear: [[f32; 3]; 3],
    active: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Watch {
    dimensions: SpatialDimensions,
    owner: EntityLifetime,
    query: SweptTriggerQuery,
    filter: SpatialFilter,
    pending_cancel: bool,
    reset: bool,
    prior: Option<Source>,
    prior_filter: Option<SpatialFilter>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SweptTriggers {
    serial: u64,
    sample_sequence: u64,
    watches: BTreeMap<u64, Watch>,
    targets: Vec<Target>,
}
pub struct SweptTriggerPlugin {
    descriptor: SystemDescriptor,
}
impl SweptTriggerPlugin {
    pub fn new(descriptor: SystemDescriptor) -> Self {
        Self { descriptor }
    }
}
impl Plugin for SweptTriggerPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.registry.components.contains_key(SPATIAL_VOLUME) {
            return Err("Install SpatialVolumePlugin before SweptTriggerPlugin".into());
        }
        if self.descriptor.processing.is_some()
            || self.descriptor.owner.is_some()
            || self.descriptor.input_context.is_some()
        {
            return Err("Swept triggers require an ordinary unowned gameplay system".into());
        }
        builder.register_resource(SWEPT_TRIGGERS, SweptTriggers::default(), validate_shape)?;
        builder.register_message::<SweptTriggerEvent>()?;
        builder
            .registry
            .resources
            .get_mut(SWEPT_TRIGGERS)
            .unwrap()
            .descriptor["swept_trigger_contract"] = json!({"version":1,"sampling":"explicit_order_gameplay","delivery":"next_step_boundary","motion":"translation_only_relative","discontinuity":"endpoint_only","dimensions":["xy","xyz"],"max_watches":MAX_SWEPT_TRIGGER_WATCHES,"max_targets":MAX_SWEPT_TRIGGER_TARGETS,"max_events":MAX_SWEPT_TRIGGER_EVENTS,"max_pairs":MAX_SWEPT_TRIGGER_PAIRS,"max_narrowphase":MAX_SWEPT_TRIGGER_NARROWPHASE,"max_saved_bytes":MAX_SWEPT_TRIGGER_STATE_BYTES});
        builder.add_system(
            self.descriptor
                .clone()
                .reads(SPATIAL_VOLUME)
                .reads(engine_model::TRANSFORM)
                .reads(activation::ACTIVATION)
                .writes(SWEPT_TRIGGERS)
                .writes(SweptTriggerEvent::NAME),
            sample_system,
        )?;
        Ok(())
    }
}
fn lifetime(v: &EntityLifetime) -> Result<(), String> {
    if v.generation > MAX_TICK || !engine_model::is_canonical_uuid(&v.entity_id) {
        Err("Invalid swept trigger lifetime".into())
    } else {
        Ok(())
    }
}
fn query_valid(v: &SweptTriggerQuery) -> Result<(), String> {
    let (r, h) = match v.shape {
        SweptTriggerShape::Sphere { radius } => (radius, 0.),
        SweptTriggerShape::Capsule {
            radius,
            half_height,
        } => (radius, half_height),
    };
    if v.offset.iter().all(|v| v.is_finite())
        && r.is_finite()
        && r >= 0.
        && h.is_finite()
        && h >= 0.
    {
        Ok(())
    } else {
        Err("Invalid swept trigger query".into())
    }
}
fn validate_sampled_center(shape: &SweptWorldShape) -> Result<(), String> {
    // World transforms produce f32 centers. Preserve that numeric domain on
    // restore; fabricated sub-f32 values can underflow squared f64 distances.
    if shape.center().iter().any(|v| f64::from(*v as f32) != *v) {
        return Err("Swept sampled center must preserve its f32 source".into());
    }
    Ok(())
}
fn validate_shape(s: &SweptTriggers) -> Result<(), String> {
    if s.serial > MAX_TICK
        || s.sample_sequence > MAX_TICK
        || s.watches.len() > MAX_SWEPT_TRIGGER_WATCHES
        || s.targets.len() > MAX_SWEPT_TRIGGER_TARGETS * 2
        || (s.sample_sequence == 0 && !s.targets.is_empty())
    {
        return Err("Swept trigger state exceeds bounds".into());
    }
    if s.watches.is_empty() && s.targets.is_empty() {
        return Ok(());
    }
    let mut previous: Option<(u8, &str)> = None;
    let mut target_counts = [0; 2];
    for t in &s.targets {
        target_counts[usize::from(dim_key(t.dimensions))] += 1;
        if target_counts[usize::from(dim_key(t.dimensions))] > MAX_SWEPT_TRIGGER_TARGETS {
            return Err("Swept target dimension capacity exceeded".into());
        }
        lifetime(&t.owner)?;
        t.shape.validate(t.dimensions)?;
        validate_sampled_center(&t.shape)?;
        if !t.linear.iter().flatten().all(|v| v.is_finite()) {
            return Err("Invalid swept target frame".into());
        }
        let volume = crate::spatial_volumes::SpatialVolume::deserialize(&t.authored)
            .map_err(|e| e.to_string())?;
        if volume.layers != t.layers || !volume.offset.iter().all(|v| v.is_finite()) {
            return Err("Invalid swept authored target".into());
        }
        crate::spatial_volumes::validate_swept_frame(
            &volume.shape,
            t.linear,
            t.dimensions,
            &t.shape,
        )?;
        match volume.shape {
            crate::spatial_volumes::SpatialVolumeShape::Sphere { radius }
                if radius.is_finite() && radius >= 0. => {}
            crate::spatial_volumes::SpatialVolumeShape::Box { half_extents }
                if half_extents.iter().all(|v| v.is_finite() && *v > 0.) => {}
            _ => return Err("Invalid swept authored shape".into()),
        }

        if previous.is_some_and(|id| id >= (dim_key(t.dimensions), t.owner.entity_id.as_str())) {
            return Err("Swept targets must be unique and sorted".into());
        }
        previous = Some((dim_key(t.dimensions), t.owner.entity_id.as_str()));
    }
    for (id, w) in &s.watches {
        if *id == 0
            || *id > s.serial
            || (s.sample_sequence == 0 && w.prior.is_some())
            || w.prior.is_some() != w.prior_filter.is_some()
        {
            return Err("Invalid swept watch history".into());
        }
        lifetime(&w.owner)?;
        query_valid(&w.query)?;
        if let Some(p) = &w.prior {
            query_valid(&p.query)?;
            p.shape.validate(w.dimensions)?;
            validate_sampled_center(&p.shape)?;
            let expected = source_shape(&p.query, p.linear, [0.; 3], w.dimensions)?;
            if !expected.same_frame(&p.shape) {
                return Err("Swept source query does not match saved geometry".into());
            }
        }
    }
    if crate::canonical_hash::json_byte_len(s)? > MAX_SWEPT_TRIGGER_STATE_BYTES {
        return Err("Swept trigger saved byte bound exceeded".into());
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.registry.resources.contains_key(SWEPT_TRIGGERS) {
        return Ok(());
    }
    let s = world
        .resource::<SweptTriggers>()
        .ok_or("Missing swept triggers")?;
    validate_shape(s)?;
    let generation = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    if s.watches.values().any(|w| w.owner.generation > generation)
        || s.targets.iter().any(|t| t.owner.generation > generation)
    {
        return Err("Swept history exceeds entity generations".into());
    }
    let scene_uuid = uuid::Uuid::parse_str(world.scene_id()).ok();
    messages::validate_retained_payloads::<SweptTriggerEvent>(world, |e| {
        e.validate()?;
        if e.owner.generation > generation
            || e.target.generation > generation
            || e.watch.serial > s.serial
            || e.sample_sequence > s.sample_sequence
            || Some(e.watch.scene_id) != scene_uuid
        {
            return Err("Swept event exceeds saved history".into());
        }
        Ok(())
    })
}
impl EngineWorld {
    pub fn watch_swept_trigger(
        &mut self,
        owner: &EntityLifetime,
        dimensions: SpatialDimensions,
        query: SweptTriggerQuery,
        filter: SpatialFilter,
    ) -> Result<SweptTriggerId, String> {
        query_valid(&query)?;
        if self.entity_lifetime(&owner.entity_id).as_ref() != Some(owner) {
            return Err("Swept trigger requires live owner".into());
        }
        let scene_id =
            uuid::Uuid::parse_str(self.scene_id()).map_err(|_| "Invalid scene identity")?;
        let s = self
            .resource_mut::<SweptTriggers>()
            .ok_or("SweptTriggerPlugin is not installed")?;
        if s.watches.len() >= MAX_SWEPT_TRIGGER_WATCHES {
            return Err("Swept trigger watch capacity reached".into());
        }
        let serial = s
            .serial
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Swept watch serial exhausted")?;
        s.watches.insert(
            serial,
            Watch {
                dimensions,
                owner: owner.clone(),
                query,
                filter,
                pending_cancel: false,
                reset: false,
                prior: None,
                prior_filter: None,
            },
        );
        s.serial = serial;
        Ok(SweptTriggerId { scene_id, serial })
    }
    pub fn update_swept_trigger_filter(
        &mut self,
        id: SweptTriggerId,
        filter: SpatialFilter,
    ) -> Result<(), String> {
        self.swept_watch_mut(id)?.filter = filter;
        Ok(())
    }
    pub fn update_swept_trigger_query(
        &mut self,
        id: SweptTriggerId,
        query: SweptTriggerQuery,
    ) -> Result<(), String> {
        query_valid(&query)?;
        let w = self.swept_watch_mut(id)?;
        w.query = query;
        w.reset = true;
        Ok(())
    }
    /// Invalidate all saved source and target intervals, for teleport discontinuities.
    pub fn reset_swept_trigger_history(&mut self) -> Result<(), String> {
        let s = self
            .resource_mut::<SweptTriggers>()
            .ok_or("SweptTriggerPlugin is not installed")?;
        s.targets.clear();
        for w in s.watches.values_mut() {
            w.reset = true;
        }
        Ok(())
    }
    pub fn reset_swept_trigger(&mut self, id: SweptTriggerId) -> Result<(), String> {
        self.swept_watch_mut(id)?.reset = true;
        Ok(())
    }
    fn swept_watch_mut(&mut self, id: SweptTriggerId) -> Result<&mut Watch, String> {
        if uuid::Uuid::parse_str(self.scene_id()).ok() != Some(id.scene_id) {
            return Err("Foreign swept trigger watch".into());
        }
        let w = self
            .resource_mut::<SweptTriggers>()
            .and_then(|s| s.watches.get_mut(&id.serial))
            .ok_or("Unknown swept trigger watch")?;
        if w.pending_cancel {
            return Err("Swept cancellation pending".into());
        }
        Ok(w)
    }
    pub fn cancel_swept_trigger(&mut self, id: SweptTriggerId) -> bool {
        if uuid::Uuid::parse_str(self.scene_id()).ok() != Some(id.scene_id) {
            return false;
        }
        let Some(w) = self
            .resource_mut::<SweptTriggers>()
            .and_then(|s| s.watches.get_mut(&id.serial))
        else {
            return false;
        };
        w.pending_cancel = true;
        true
    }
}
fn sample_source(world: &EngineWorld, w: &Watch) -> Result<Source, String> {
    let m = world.world_matrix(&w.owner.entity_id)?;
    let linear = [
        m.x_axis.truncate().to_array(),
        m.y_axis.truncate().to_array(),
        m.z_axis.truncate().to_array(),
    ];
    let center = m
        .transform_point3(Vec3::from_array(w.query.offset))
        .to_array()
        .map(f64::from);
    let shape = source_shape(&w.query, linear, center, w.dimensions)?;
    Ok(Source {
        query: w.query.clone(),
        shape,
        linear,
        active: world.is_entity_active(&w.owner.entity_id),
    })
}
fn source_shape(
    query: &SweptTriggerQuery,
    linear: [[f32; 3]; 3],
    mut center: [f64; 3],
    dimensions: SpatialDimensions,
) -> Result<SweptWorldShape, String> {
    query_valid(query)?;
    let b = linear.map(|v| v.map(f64::from));
    let dot = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let l = b.map(|a| dot(a, a).sqrt());
    if l.iter().any(|v| !v.is_finite() || *v == 0.)
        || (0..3).any(|i| {
            (l[i] / l[0] - 1.).abs() > 1e-6
                || (0..i).any(|j| (dot(b[i], b[j]) / (l[i] * l[j])).abs() > 1e-6)
        })
    {
        return Err("Swept source requires uniform orthogonal composed scale".into());
    }
    if dimensions == SpatialDimensions::Xy {
        if b[0][2] != 0. || b[1][2] != 0. {
            return Err("XY swept sources require planar transform".into());
        }
        center[2] = 0.;
    }
    let shape = match query.shape {
        SweptTriggerShape::Sphere { radius } => SweptWorldShape::Sphere {
            center,
            radius: f64::from(radius) * l[0],
        },
        SweptTriggerShape::Capsule {
            radius,
            half_height,
        } => {
            if b[1][0].abs() / l[1] > 1e-6 || b[1][2].abs() / l[1] > 1e-6 {
                return Err("Swept capsule must remain upright Y".into());
            }
            SweptWorldShape::Capsule {
                center,
                half_axis: [0., f64::from(half_height) * l[1], 0.],
                radius: f64::from(radius) * l[0],
            }
        }
    };
    shape.validate(dimensions)?;
    Ok(shape)
}
fn sample_system(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    validate_world(world)?;
    let old = world.resource::<SweptTriggers>().unwrap();
    if old.watches.is_empty() {
        return Ok(());
    }
    let mut next = old.clone();
    let seq = old
        .sample_sequence
        .checked_add(1)
        .filter(|n| *n <= MAX_TICK)
        .ok_or("Swept sample serial exhausted")?;
    next.watches.retain(|_, w| {
        !w.pending_cancel && world.entity_lifetime(&w.owner.entity_id).as_ref() == Some(&w.owner)
    });
    let mut targets = Vec::new();
    let mut xy_end = 0usize;
    for dimensions in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
        if !next.watches.values().any(|w| w.dimensions == dimensions) {
            if dimensions == SpatialDimensions::Xy {
                xy_end = targets.len();
            }
            continue;
        }
        for sampled in crate::spatial_volumes::sample_swept_targets(world, dimensions)? {
            let authored = serde_json::to_value(sampled.volume).map_err(|e| e.to_string())?;
            targets.push(Target {
                dimensions,
                owner: sampled.owner,
                shape: sampled.shape,
                layers: sampled.layers,
                active: sampled.active,
                linear: sampled.linear,
                authored,
            });
        }
        if dimensions == SpatialDimensions::Xy {
            xy_end = targets.len();
        }
    }
    // Pre-match sorted `targets` against sorted `old.targets` once via O(N + M) merge
    // and precompute target broadphase extents once instead of per watch.
    let mut target_prev: Vec<Option<usize>> = Vec::with_capacity(targets.len());
    let mut target_extents: Vec<[f64; 3]> = Vec::with_capacity(targets.len());
    let mut old_idx = 0usize;
    for t in &targets {
        let key = (dim_key(t.dimensions), t.owner.entity_id.as_str());
        while old_idx < old.targets.len()
            && (
                dim_key(old.targets[old_idx].dimensions),
                old.targets[old_idx].owner.entity_id.as_str(),
            ) < key
        {
            old_idx += 1;
        }
        let prev = if old_idx < old.targets.len()
            && (
                dim_key(old.targets[old_idx].dimensions),
                old.targets[old_idx].owner.entity_id.as_str(),
            ) == key
        {
            let p = &old.targets[old_idx];
            let bridgeable = p.owner == t.owner
                && p.linear == t.linear
                && p.authored == t.authored
                && p.layers == t.layers
                && p.active == t.active
                && p.shape.same_frame(&t.shape);
            bridgeable.then_some(old_idx)
        } else {
            None
        };
        target_prev.push(prev);
        target_extents.push(shape_extent(&t.shape));
    }
    let scene_id = uuid::Uuid::parse_str(world.scene_id()).map_err(|_| "Invalid scene identity")?;
    let mut events = Vec::new();
    let mut pairs = 0usize;
    let mut narrowphase = 0usize;
    for (id, w) in &mut next.watches {
        let source = sample_source(world, w)?;
        if source.active {
            let watch_can_bridge = !w.reset
                && w.prior_filter.is_some_and(|f| {
                    f.layers == w.filter.layers && f.active_only == w.filter.active_only
                })
                && w.prior.as_ref().is_some_and(|p| {
                    p.active && p.linear == source.linear && p.shape.same_frame(&source.shape)
                });
            let source_ext = shape_extent(&source.shape);
            let prior_shape = w.prior.as_ref().map(|p| &p.shape);
            let prior_ext = prior_shape.map(shape_extent);
            let range = if w.dimensions == SpatialDimensions::Xy {
                0..xy_end
            } else {
                xy_end..targets.len()
            };
            for target_idx in range {
                let t = &targets[target_idx];
                if t.owner.entity_id == w.owner.entity_id
                    || t.layers & w.filter.layers == 0
                    || (w.filter.active_only && !t.active)
                {
                    continue;
                }
                pairs += 1;
                if pairs > MAX_SWEPT_TRIGGER_PAIRS {
                    return Err("Swept work bound exceeded".into());
                }
                let prev_idx = if watch_can_bridge {
                    target_prev[target_idx]
                } else {
                    None
                };
                let bridge = prev_idx.is_some();
                let (start, qe, ts) = if let Some(prev_idx) = prev_idx {
                    (
                        prior_shape.unwrap(),
                        prior_ext.unwrap(),
                        &old.targets[prev_idx].shape,
                    )
                } else {
                    (&source.shape, source_ext, &t.shape)
                };
                if !swept_bounds_overlap_with_extents(
                    start,
                    qe,
                    &source.shape,
                    ts,
                    target_extents[target_idx],
                    &t.shape,
                    w.dimensions,
                ) {
                    continue;
                }
                narrowphase += 1;
                if narrowphase > MAX_SWEPT_TRIGGER_NARROWPHASE {
                    return Err("Swept narrowphase work bound exceeded".into());
                }
                if let Some([enter, exit]) =
                    sweep_interval(start, &source.shape, ts, &t.shape, w.dimensions)?
                {
                    if events.len() == MAX_SWEPT_TRIGGER_EVENTS {
                        return Err("Swept event capacity exceeded".into());
                    }
                    events.push(SweptTriggerEvent {
                        watch: SweptTriggerId {
                            scene_id,
                            serial: *id,
                        },
                        owner: w.owner.clone(),
                        target: t.owner.clone(),
                        sample_sequence: seq,
                        enter_fraction: if bridge { enter } else { 1. },
                        exit_fraction: if bridge { exit } else { 1. },
                        started_inside: bridge && enter == 0.,
                        ended_inside: exit == 1.,
                        sampled_only: !bridge,
                    });
                }
            }
        }
        w.prior = Some(source);
        w.prior_filter = Some(w.filter);
        w.reset = false;
    }
    next.targets = targets;
    next.sample_sequence = seq;
    validate_shape(&next)?;
    world.publish_message_batch(&events)?;
    *world.resource_mut::<SweptTriggers>().unwrap() = next;
    Ok(())
}

fn dim_key(d: SpatialDimensions) -> u8 {
    if d == SpatialDimensions::Xy { 0 } else { 1 }
}
fn shape_extent(s: &SweptWorldShape) -> [f64; 3] {
    match s {
        SweptWorldShape::Sphere { radius, .. } => [*radius; 3],
        SweptWorldShape::Capsule {
            radius, half_axis, ..
        } => half_axis.map(|v| (v.abs() + radius).next_up()),
        SweptWorldShape::Box { edges, .. } => std::array::from_fn(|i| {
            edges
                .iter()
                .fold(0f64, |sum, e| (sum + e[i].abs()).next_up())
        }),
    }
}
fn swept_bounds_overlap_with_extents(
    q0: &SweptWorldShape,
    qe: [f64; 3],
    q1: &SweptWorldShape,
    t0: &SweptWorldShape,
    te: [f64; 3],
    t1: &SweptWorldShape,
    d: SpatialDimensions,
) -> bool {
    let a = q0.center();
    let b = q1.center();
    let c = t0.center();
    let e = t1.center();
    (0..if d == SpatialDimensions::Xy { 2 } else { 3 }).all(|i| {
        (a[i].min(b[i]) - qe[i]).next_down() <= (c[i].max(e[i]) + te[i]).next_up()
            && (c[i].min(e[i]) - te[i]).next_down() <= (a[i].max(b[i]) + qe[i]).next_up()
    })
}
#[cfg(test)]
fn swept_bounds_overlap(
    q0: &SweptWorldShape,
    q1: &SweptWorldShape,
    t0: &SweptWorldShape,
    t1: &SweptWorldShape,
    d: SpatialDimensions,
) -> bool {
    swept_bounds_overlap_with_extents(q0, shape_extent(q0), q1, t0, shape_extent(t0), t1, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owner(n: u128) -> EntityLifetime {
        EntityLifetime {
            entity_id: uuid::Uuid::from_u128(n).to_string(),
            generation: 1,
        }
    }
    fn event() -> SweptTriggerEvent {
        SweptTriggerEvent {
            watch: SweptTriggerId {
                scene_id: uuid::Uuid::from_u128(1),
                serial: 1,
            },
            owner: owner(2),
            target: owner(3),
            sample_sequence: 1,
            enter_fraction: 0.,
            exit_fraction: 1.,
            started_inside: true,
            ended_inside: true,
            sampled_only: false,
        }
    }
    #[test]
    fn restored_centers_reject_sub_f32_numeric_domain() {
        let mut shape = SweptWorldShape::Sphere {
            center: [1e-300, 0., 0.],
            radius: 0.,
        };
        assert!(validate_sampled_center(&shape).is_err());
        if let SweptWorldShape::Sphere { center, .. } = &mut shape {
            center[0] = f64::from(f32::from_bits(1));
        }
        assert!(validate_sampled_center(&shape).is_ok());
    }
    #[test]
    fn capsule_broadphase_rounds_extent_before_cancelling_center() {
        let capsule = SweptWorldShape::Capsule {
            center: [0., -1e20, 0.],
            half_axis: [0., 1e20, 0.],
            radius: 1.,
        };
        // The segment ends at y=0 and its rounded cap includes y=0.5.
        let point = SweptWorldShape::Sphere {
            center: [0., 0.5, 0.],
            radius: 0.,
        };
        assert!(swept_bounds_overlap(
            &capsule,
            &capsule,
            &point,
            &point,
            SpatialDimensions::Xyz
        ));
    }
    #[test]
    fn retained_event_flags_must_match_interval() {
        let e = event();
        assert!(e.validate().is_ok());
        let mut e = event();
        e.started_inside = false;
        assert!(e.validate().is_err());
        let mut e = event();
        e.ended_inside = false;
        assert!(e.validate().is_err());
        let mut e = event();
        e.enter_fraction = 0.1;
        assert!(e.validate().is_err());
        let mut e = event();
        e.exit_fraction = 0.9;
        assert!(e.validate().is_err());
    }
    #[test]
    fn historical_source_frames_validate_without_live_world() {
        let query = SweptTriggerQuery {
            offset: [0.; 3],
            shape: SweptTriggerShape::Sphere { radius: 1. },
        };
        let unit = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        assert!(source_shape(&query, unit, [0.; 3], SpatialDimensions::Xyz).is_ok());
        let mut frame = unit;
        frame[1][0] = 0.25;
        assert!(source_shape(&query, frame, [0.; 3], SpatialDimensions::Xyz).is_err());
        let mut frame = unit;
        frame[1][1] = 2.;
        assert!(source_shape(&query, frame, [0.; 3], SpatialDimensions::Xyz).is_err());
        let frame = [[1., 0., 0.], [0., 0., 1.], [0., 1., 0.]];
        assert!(source_shape(&query, frame, [0.; 3], SpatialDimensions::Xy).is_err());
    }
    #[test]
    fn malformed_saved_geometry_is_rejected() {
        let unit = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let query = SweptTriggerQuery {
            offset: [0.; 3],
            shape: SweptTriggerShape::Sphere { radius: 1. },
        };
        let prior = Source {
            query: query.clone(),
            shape: source_shape(&query, unit, [0.; 3], SpatialDimensions::Xyz).unwrap(),
            linear: unit,
            active: true,
        };
        let mut state = SweptTriggers {
            serial: 1,
            sample_sequence: 1,
            ..Default::default()
        };
        state.watches.insert(
            1,
            Watch {
                dimensions: SpatialDimensions::Xyz,
                owner: owner(2),
                query,
                filter: SpatialFilter::default(),
                pending_cancel: false,
                reset: false,
                prior: Some(prior),
                prior_filter: Some(SpatialFilter::default()),
            },
        );
        assert!(validate_shape(&state).is_ok());
        let mut saved = serde_json::to_value(&state).unwrap();
        saved["watches"]["1"]["prior"]["linear"][1][1] = json!(2.);
        let malformed: SweptTriggers = serde_json::from_value(saved).unwrap();
        assert!(validate_shape(&malformed).is_err());
        state.targets.push(Target {
            dimensions: SpatialDimensions::Xyz,
            owner: owner(3),
            shape: SweptWorldShape::Sphere {
                center: [0.; 3],
                radius: 2.,
            },
            layers: 1,
            active: true,
            linear: unit,
            authored: json!({"offset":[0,0,0],"shape":{"kind":"sphere","radius":1},"layers":1}),
        });
        let saved = serde_json::to_vec(&state).unwrap();
        let malformed: SweptTriggers = serde_json::from_slice(&saved).unwrap();
        assert!(validate_shape(&malformed).is_err());
    }
    #[test]
    fn historical_target_shape_must_match_authored_frame() {
        let linear = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let authored = crate::spatial_volumes::SpatialVolumeShape::Sphere { radius: 1. };
        let good = SweptWorldShape::Sphere {
            center: [100., 0., 0.],
            radius: 1.,
        };
        assert!(
            crate::spatial_volumes::validate_swept_frame(
                &authored,
                linear,
                SpatialDimensions::Xyz,
                &good
            )
            .is_ok()
        );
        let bad = SweptWorldShape::Sphere {
            center: [100., 0., 0.],
            radius: 2.,
        };
        assert!(
            crate::spatial_volumes::validate_swept_frame(
                &authored,
                linear,
                SpatialDimensions::Xyz,
                &bad
            )
            .is_err()
        );
        let bad = SweptWorldShape::Box {
            center: [100., 0., 0.],
            edges: linear.map(|v| v.map(f64::from)),
        };
        assert!(
            crate::spatial_volumes::validate_swept_frame(
                &authored,
                linear,
                SpatialDimensions::Xyz,
                &bad
            )
            .is_err()
        );
    }
}
