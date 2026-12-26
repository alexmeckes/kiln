//! Fixed-tick planning, capsule intent submission and post-sweep observations.
use super::*;
use engine_core::{EntityHandle, TICK_HZ, TickContext};
use engine_features::{NavigationRouteRequest, NavigationRouteStatus};
use glam::Vec2;
use std::cell::RefCell;

const MAX_NAV3D_SCRATCH_CAP: usize = MAX_NAVIGATION_AGENTS;

/// Dual-lane 128-bit deterministic structural hasher for fast cache validation.
/// Returns `None` on any NaN float so IEEE `NaN != NaN` equality semantics are preserved.
struct FastHash128 {
    h1: u64,
    h2: u64,
    has_nan: bool,
}

impl FastHash128 {
    #[inline]
    fn new(seed: u64) -> Self {
        Self {
            h1: 0xcbf2_9ce4_8422_2325 ^ seed,
            h2: 0x9e37_79b9_7f4a_7c15 ^ seed.rotate_left(17),
            has_nan: false,
        }
    }

    #[inline]
    fn mix_u64(&mut self, v: u64) {
        self.h1 = (self.h1 ^ v).wrapping_mul(0x1000_0000_01b3);
        self.h2 = (self.h2.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn mix_f32(&mut self, v: f32) {
        if v.is_nan() {
            self.has_nan = true;
            return;
        }
        let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
        self.mix_u64(u64::from(bits));
    }

    #[inline]
    fn mix_str(&mut self, s: &str) {
        self.mix_u64(s.len() as u64);
        let (chunks, rem) = s.as_bytes().as_chunks::<8>();
        for &chunk in chunks {
            self.mix_u64(u64::from_le_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= u64::from(b) << (i * 8);
            }
            self.mix_u64(tail);
        }
    }

    #[inline]
    fn finish(self) -> Option<(u64, u64)> {
        (!self.has_nan).then_some((self.h1, self.h2))
    }
}

fn mesh_fingerprint(mesh: &NavigationMesh) -> Option<(u64, u64)> {
    let mut h = FastHash128::new(0x4d45_5348_3344_0001);
    h.mix_u64(mesh.regions.len() as u64);
    for (id, region) in &mesh.regions {
        h.mix_str(id);
        h.mix_u64(region.vertices.len() as u64);
        for v in &region.vertices {
            h.mix_f32(v[0]);
            h.mix_f32(v[1]);
            h.mix_f32(v[2]);
        }
        h.mix_f32(region.clearance.radius);
        h.mix_f32(region.clearance.height);
    }
    h.mix_u64(mesh.portals.len() as u64);
    for (id, portal) in &mesh.portals {
        h.mix_str(id);
        h.mix_str(&portal.from);
        h.mix_str(&portal.to);
        for p in &portal.endpoints {
            h.mix_f32(p[0]);
            h.mix_f32(p[1]);
            h.mix_f32(p[2]);
        }
        h.mix_u64(u64::from(portal.bidirectional));
    }
    h.mix_u64(mesh.links.len() as u64);
    for (id, link) in &mesh.links {
        h.mix_str(id);
        h.mix_str(&link.from);
        h.mix_str(&link.to);
        for v in link.entry {
            h.mix_f32(v);
        }
        for v in link.exit {
            h.mix_f32(v);
        }
        h.mix_u64(match link.kind {
            engine_features::NavigationLinkKind::Jump => 1,
            engine_features::NavigationLinkKind::Drop => 2,
            engine_features::NavigationLinkKind::Ride => 3,
        });
        h.mix_f32(link.clearance.radius);
        h.mix_f32(link.clearance.height);
        h.mix_u64(u64::from(link.enabled));
        h.mix_f32(link.extra_cost);
    }
    h.finish()
}

fn mix_projection_report(
    h: &mut FastHash128,
    report: &engine_features::NavigationProjectionReport,
) {
    h.mix_u64(match report.status {
        engine_features::NavigationProjectionStatus::Projected => 1,
        engine_features::NavigationProjectionStatus::NoEligibleRegion => 2,
        engine_features::NavigationProjectionStatus::OutsideProjectionLimit => 3,
    });
    match &report.projection {
        Some(proj) => {
            h.mix_u64(1);
            h.mix_str(&proj.region);
            for v in proj.point {
                h.mix_f32(v);
            }
            h.mix_f32(proj.distance);
        }
        None => h.mix_u64(0),
    }
    match report.closest_distance {
        Some(d) => {
            h.mix_u64(1);
            h.mix_f32(d);
        }
        None => h.mix_u64(0),
    }
    h.mix_u64(u64::from(report.eligible_regions));
}

fn route_fingerprint(route: &NavigationRoute) -> Option<(u64, u64)> {
    let mut h = FastHash128::new(0x524f_5554_4533_0001);
    h.mix_str(&route.source_hash);
    match &route.request.traversal {
        Some(t) => {
            h.mix_u64(1);
            h.mix_f32(t.speed);
            h.mix_f32(t.jump_speed);
            h.mix_f32(t.gravity);
            h.mix_f32(t.max_drop);
        }
        None => h.mix_u64(0),
    }
    h.mix_u64(route.request.excluded_links.len() as u64);
    for l in &route.request.excluded_links {
        h.mix_str(l);
    }
    for v in route.request.start {
        h.mix_f32(v);
    }
    for v in route.request.goal {
        h.mix_f32(v);
    }
    h.mix_f32(route.request.profile.radius);
    h.mix_f32(route.request.profile.height);
    h.mix_f32(route.request.profile.max_slope_degrees);
    h.mix_f32(route.request.max_projection_distance);
    h.mix_u64(u64::from(route.request.max_visited));
    h.mix_u64(route.request.excluded_regions.len() as u64);
    for r in &route.request.excluded_regions {
        h.mix_str(r);
    }
    h.mix_u64(match route.status {
        NavigationRouteStatus::Found => 1,
        NavigationRouteStatus::StartNotFound => 2,
        NavigationRouteStatus::GoalNotFound => 3,
        NavigationRouteStatus::Disconnected => 4,
        NavigationRouteStatus::BudgetExceeded => 5,
    });
    h.mix_str(&route.reason);
    mix_projection_report(&mut h, &route.start);
    mix_projection_report(&mut h, &route.goal);
    h.mix_u64(route.waypoints.len() as u64);
    for wp in &route.waypoints {
        h.mix_f32(wp[0]);
        h.mix_f32(wp[1]);
        h.mix_f32(wp[2]);
    }
    h.mix_u64(route.regions.len() as u64);
    for r in &route.regions {
        h.mix_str(r);
    }
    h.mix_u64(route.portals.len() as u64);
    for p in &route.portals {
        h.mix_str(p);
    }
    h.mix_u64(route.traversals.len() as u64);
    for (&k, v) in &route.traversals {
        h.mix_u64(k as u64);
        h.mix_str(v);
    }
    h.mix_f32(route.distance);
    h.mix_u64(u64::from(route.visited));
    h.finish()
}

#[inline]
fn nav3d_cell_coord(value: f32, inv_cell_size: f32) -> i32 {
    (value * inv_cell_size)
        .floor()
        .clamp(-1_000_000_000.0, 1_000_000_000.0) as i32
}

/// Deterministic per-tick XZ spatial hash over UUID-ordered [`NavigationNeighbor`] entries.
struct NeighborSpatialGrid3d {
    inv_cell_size: f32,
    entries: Vec<(i32, i32, usize)>,
}

impl NeighborSpatialGrid3d {
    fn new() -> Self {
        Self {
            inv_cell_size: 1.0,
            entries: Vec::new(),
        }
    }

    fn build(&mut self, neighbors: &[NavigationNeighbor], max_neighbor_dist: f32) {
        self.entries.clear();
        if neighbors.is_empty() {
            return;
        }
        let cell_size = max_neighbor_dist.clamp(1.0, 16.0);
        self.inv_cell_size = 1.0 / cell_size;
        self.entries.reserve(neighbors.len());
        for (idx, n) in neighbors.iter().enumerate() {
            let cx = nav3d_cell_coord(n.foot[0], self.inv_cell_size);
            let cz = nav3d_cell_coord(n.foot[2], self.inv_cell_size);
            self.entries.push((cx, cz, idx));
        }
        self.entries.sort_unstable();
    }

    fn query_relevant_indices(
        &self,
        neighbors: &[NavigationNeighbor],
        owner_idx: usize,
        settings: &NavigationAvoidance,
        out_indices: &mut Vec<usize>,
    ) {
        out_indices.clear();
        let owner = &neighbors[owner_idx];
        let limit = settings.neighbor_distance;
        let pad = limit * 1.0001 + 1e-4;
        let min_cx = nav3d_cell_coord(owner.foot[0] - pad, self.inv_cell_size);
        let max_cx = nav3d_cell_coord(owner.foot[0] + pad, self.inv_cell_size);
        let min_cz = nav3d_cell_coord(owner.foot[2] - pad, self.inv_cell_size);
        let max_cz = nav3d_cell_coord(owner.foot[2] + pad, self.inv_cell_size);
        let cell_count = (i64::from(max_cx) - i64::from(min_cx) + 1)
            .saturating_mul(i64::from(max_cz) - i64::from(min_cz) + 1);
        if neighbors.len() <= 8 || cell_count >= neighbors.len() as i64 {
            for (nb_idx, n) in neighbors.iter().enumerate() {
                if nb_idx != owner_idx && avoidance::relevant_neighbor(owner, n, settings) {
                    out_indices.push(nb_idx);
                }
            }
            return;
        }
        for cx in min_cx..=max_cx {
            for cz in min_cz..=max_cz {
                let start = self
                    .entries
                    .partition_point(|&(gx, gz, _)| (gx, gz) < (cx, cz));
                for &(gx, gz, nb_idx) in &self.entries[start..] {
                    if (gx, gz) != (cx, cz) {
                        break;
                    }
                    if nb_idx != owner_idx
                        && avoidance::relevant_neighbor(owner, &neighbors[nb_idx], settings)
                    {
                        out_indices.push(nb_idx);
                    }
                }
            }
        }
        // `neighbors` is strictly UUID-ordered, so sorting by index restores exact ascending UUID order.
        out_indices.sort_unstable();
    }

    fn clear_and_cap(&mut self, max_cap: usize) {
        cap_vec_clear(&mut self.entries, max_cap);
    }
}

fn copy_neighbor_in_place(dst: &mut NavigationNeighbor, src: &NavigationNeighbor) {
    if dst.entity != src.entity {
        dst.entity.clear();
        dst.entity.push_str(&src.entity);
    }
    dst.foot = src.foot;
    dst.radius = src.radius;
    dst.height = src.height;
    dst.velocity = src.velocity;
}

fn cap_vec_clear<T>(vec: &mut Vec<T>, max_cap: usize) {
    vec.clear();
    if vec.capacity() > max_cap {
        vec.shrink_to(max_cap);
    }
}

fn cap_vec_retain<T>(vec: &mut Vec<T>, max_cap: usize) {
    if vec.len() > max_cap {
        vec.truncate(max_cap);
    }
    if vec.capacity() > max_cap {
        vec.shrink_to(max_cap);
    }
}

fn push_reused_str(vec: &mut Vec<String>, count: &mut usize, value: &str) {
    if *count < vec.len() {
        let slot = &mut vec[*count];
        slot.clear();
        slot.push_str(value);
    } else {
        vec.push(value.to_owned());
    }
    *count += 1;
}

struct FollowerEntry3d {
    handle: EntityHandle,
    id: String,
    profile: NavigationQueryProfile,
    foot: [f32; 3],
}

struct Follow3dScratch {
    agent_ids: Vec<String>,
    mesh_ids: Vec<String>,
    bakes: Vec<Arc<PreparedNavigation>>,
    followers: Vec<FollowerEntry3d>,
    follower_agents: Vec<NavigationAgent>,
    neighbors: Vec<NavigationNeighbor>,
    neighbor_grid: NeighborSpatialGrid3d,
    neighbor_candidates: Vec<usize>,
    mesh_obstacles: Vec<(usize, Vec<NavigationObstacleSample>)>,
    deferred_samples: Vec<(
        EntityHandle,
        String,
        NavigationAgentState,
        NavigationSample,
        bool,
        bool,
    )>,
    steering_slots: Vec<Option<usize>>,
}

impl Follow3dScratch {
    fn new() -> Self {
        Self {
            agent_ids: Vec::new(),
            mesh_ids: Vec::new(),
            bakes: Vec::new(),
            followers: Vec::new(),
            follower_agents: Vec::new(),
            neighbors: Vec::new(),
            neighbor_grid: NeighborSpatialGrid3d::new(),
            neighbor_candidates: Vec::new(),
            mesh_obstacles: Vec::new(),
            deferred_samples: Vec::new(),
            steering_slots: Vec::new(),
        }
    }

    fn clear_and_cap(&mut self) {
        cap_vec_retain(&mut self.agent_ids, MAX_NAV3D_SCRATCH_CAP);
        cap_vec_retain(&mut self.mesh_ids, MAX_NAV3D_SCRATCH_CAP);
        cap_vec_clear(&mut self.bakes, MAX_NAV3D_SCRATCH_CAP);
        cap_vec_retain(&mut self.followers, MAX_NAV3D_SCRATCH_CAP);
        cap_vec_retain(&mut self.follower_agents, MAX_NAV3D_SCRATCH_CAP);
        cap_vec_retain(&mut self.neighbors, MAX_NAV3D_SCRATCH_CAP);
        self.neighbor_grid.clear_and_cap(MAX_NAV3D_SCRATCH_CAP);
        cap_vec_clear(&mut self.neighbor_candidates, MAX_NAV3D_SCRATCH_CAP);
        cap_vec_clear(&mut self.mesh_obstacles, MAX_NAV3D_SCRATCH_CAP);
        cap_vec_clear(&mut self.deferred_samples, MAX_NAV3D_SCRATCH_CAP);
        cap_vec_clear(&mut self.steering_slots, MAX_NAV3D_SCRATCH_CAP);
    }
}

thread_local! {
    static FOLLOW3D_SCRATCH: RefCell<Follow3dScratch> = RefCell::new(Follow3dScratch::new());
    static COMPLETE3D_SCRATCH: RefCell<Vec<EntityHandle>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn displacement(start: [f32; 3], target: Option<[f32; 3]>, speed: f32) -> [f32; 3] {
    let Some(target) = target else { return [0.; 3] };
    let delta = Vec2::new(target[0] - start[0], target[2] - start[2]);
    let length = delta.length();
    if length == 0. {
        return [0.; 3];
    }
    let step = delta * ((speed / TICK_HZ as f32).min(length) / length);
    [step.x, 0., step.y]
}
pub(super) fn sampled_displacement(sample: &NavigationSample) -> Result<[f32; 3], String> {
    let preferred = displacement(sample.start, sample.target, sample.speed);
    let motion = sample.steering.as_ref().map_or(Ok(preferred), |steering| {
        avoidance::steer(preferred, steering)
    })?;
    apply_passage_gates(sample, motion)
}
fn apply_passage_gates(sample: &NavigationSample, motion: [f32; 3]) -> Result<[f32; 3], String> {
    let mut result = sample
        .passage_gate
        .as_ref()
        .map_or(Ok(motion), |gate| gate.apply(sample.start, motion))?;
    let route_gates = sample.route_passage_gates.as_deref().unwrap_or_default();
    if route_gates.len() > MAX_NAVIGATION_PASSAGES {
        return Err("Too many sampled route gates".into());
    }
    for gate in route_gates {
        result = gate.apply(sample.start, result)?;
    }
    Ok(result)
}
pub(super) fn capabilities(
    agent: &NavigationAgent,
    controller: &CharacterController,
) -> Option<engine_features::NavigationTraversalCapabilities> {
    (agent.traversal && agent.speed > 0.).then_some(
        engine_features::NavigationTraversalCapabilities {
            speed: agent.speed,
            jump_speed: controller.jump_speed,
            gravity: controller.gravity,
            max_drop: agent.max_drop,
        },
    )
}

fn no_progress(sample: &NavigationSample, receipt: &CharacterMotionReceipt, vertical: f32) -> bool {
    let intent = Vec2::new(
        receipt.requested_displacement[0],
        receipt.requested_displacement[2],
    );
    let applied = Vec2::new(
        receipt.applied_displacement[0],
        receipt.applied_displacement[2],
    );
    // A glancing wall contact or tiny numerical shortfall is not a stuck agent.
    if intent.length_squared() > 0. {
        applied.dot(intent) < intent.length_squared() * 0.1
    } else {
        // A different elevation at the same X/Z is not arrival. Gravity gets
        // time to settle; an unreachable height eventually consumes the budget.
        sample.speed > 0.
            && sample.target.is_some_and(|target| {
                (sample.start[1] + receipt.applied_displacement[1] - target[1]).abs() > vertical
            })
    }
}
fn vertical_tolerance(config: &CharacterController) -> f32 {
    config.ground_snap + config.skin_width + 0.05
}
fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    Vec2::new(a[0] - b[0], a[2] - b[2]).length()
}
fn at_point(foot: [f32; 3], target: [f32; 3], radius: f32, vertical: f32) -> bool {
    distance(foot, target) <= radius && (foot[1] - target[1]).abs() <= vertical
}
fn mesh_bakes_into(
    world: &mut EngineWorld,
    bakes: &mut Vec<Arc<PreparedNavigation>>,
    mesh_ids: &mut Vec<String>,
    agent_ids: &mut Vec<String>,
) -> Result<(), String> {
    bakes.clear();
    let mut agent_count = 0usize;
    let mut mesh_count = 0usize;
    for (id, agent) in world.iter::<NavigationAgent>() {
        push_reused_str(agent_ids, &mut agent_count, id);
        if !mesh_ids[..mesh_count]
            .iter()
            .any(|m| m.as_str() == agent.mesh.as_str())
        {
            push_reused_str(mesh_ids, &mut mesh_count, &agent.mesh);
        }
    }
    if agent_count > MAX_NAVIGATION_AGENTS {
        return Err(format!(
            "At most {MAX_NAVIGATION_AGENTS} navigation agents are supported"
        ));
    }
    let agents_slice = &agent_ids[..agent_count];
    let meshes_slice = &mesh_ids[..mesh_count];
    let needs_prune = {
        let cache = world
            .resource::<NavigationCache>()
            .ok_or("Missing navigation cache")?;
        cache
            .meshes
            .keys()
            .any(|id| !meshes_slice.iter().any(|m| m == id))
            || cache
                .carved
                .keys()
                .any(|id| agents_slice.binary_search(id).is_err())
            || cache
                .paths
                .keys()
                .any(|id| agents_slice.binary_search(id).is_err())
            || cache.routes.len() > MAX_NAVIGATION_AGENTS
    };
    if needs_prune {
        let cache = world
            .resource_mut::<NavigationCache>()
            .ok_or("Missing navigation cache")?;
        cache
            .meshes
            .retain(|id, _| meshes_slice.iter().any(|m| m == id));
        cache
            .mesh_fingerprints
            .retain(|id, _| meshes_slice.iter().any(|m| m == id));
        cache
            .carved
            .retain(|id, _| agents_slice.binary_search(id).is_ok());
        cache
            .paths
            .retain(|id, _| agents_slice.binary_search(id).is_ok());
        if cache.routes.len() > MAX_NAVIGATION_AGENTS {
            cache.routes.clear();
        }
    }
    for mesh_id in meshes_slice {
        let (cached_bake, fp) = {
            let mesh = world
                .get::<NavigationMesh>(mesh_id)
                .ok_or("Navigation mesh reference is missing")?;
            let fp = mesh_fingerprint(mesh);
            let hit = world.resource::<NavigationCache>().and_then(|cache| {
                let (source, bake) = cache.meshes.get(mesh_id)?;
                let matched = match (fp, cache.mesh_fingerprints.get(mesh_id).copied()) {
                    (Some(cur), Some(cached)) => {
                        cur == cached
                            && source.regions.len() == mesh.regions.len()
                            && source.portals.len() == mesh.portals.len()
                            && source.links.len() == mesh.links.len()
                    }
                    _ => source == mesh,
                };
                matched.then(|| Arc::clone(bake))
            });
            (hit, fp)
        };
        let bake = if let Some(bake) = cached_bake {
            bake
        } else {
            let mesh = world
                .get::<NavigationMesh>(mesh_id)
                .ok_or("Navigation mesh reference is missing")?
                .clone();
            let bake = Arc::new(PreparedNavigation::from_mesh(&mesh).map_err(|e| e.to_string())?);
            let cache = world
                .resource_mut::<NavigationCache>()
                .ok_or("Missing navigation cache")?;
            cache
                .meshes
                .insert(mesh_id.clone(), (mesh, Arc::clone(&bake)));
            if let Some(fp) = fp {
                cache.mesh_fingerprints.insert(mesh_id.clone(), fp);
            } else {
                cache.mesh_fingerprints.remove(mesh_id);
            }
            bake
        };
        bakes.push(bake);
    }
    Ok(())
}

fn mesh_bakes(world: &mut EngineWorld) -> Result<(), String> {
    let mut bakes = Vec::new();
    let mut mesh_ids = Vec::new();
    let mut agent_ids = Vec::new();
    mesh_bakes_into(world, &mut bakes, &mut mesh_ids, &mut agent_ids)
}
pub(super) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<NavigationAgent>()
        && !world.has_component_type::<NavigationMesh>()
    {
        return Ok(());
    }
    mesh_bakes(world)?;
    if !world.has_component_type::<NavigationAgent>() {
        return Ok(());
    }
    for id in world.query::<NavigationAgent>() {
        profile(world, &id, world.get::<NavigationAgent>(&id).unwrap())?;
        world.insert(&id, NavigationAgentState::default())?;
    }
    Ok(())
}
pub(super) fn reconcile_layers(
    world: &mut EngineWorld,
    context: &TickContext,
) -> Result<(), String> {
    let has_agents = world.has_component_type::<NavigationAgent>();
    if !has_agents
        && !world.has_component_type::<NavigationMesh>()
        && !budgeted::enabled(world)
        && !shared::enabled(world)
    {
        return Ok(());
    }
    mesh_bakes(world)?;
    if has_agents {
        let mut uninitialized = Vec::new();
        for (id, agent) in world.iter::<NavigationAgent>() {
            profile(world, id, agent)?;
            if world.get::<NavigationAgentState>(id).is_none() {
                uninitialized.push(id.to_owned());
            }
        }
        for id in uninitialized {
            world.insert(
                &id,
                NavigationAgentState {
                    admitted_tick: context.tick,
                    // The unsampled planning clock starts at admission too, so
                    // both clocks rebase together when this scene is dormant.
                    planned_tick: context.tick,
                    ..Default::default()
                },
            )?;
        }
    }
    budgeted::synchronize(world)?;
    shared::synchronize(world)?;
    Ok(())
}

fn plan(
    world: &mut EngineWorld,
    state: &mut NavigationAgentState,
    ctx: &PlanContext<'_>,
    request: NavigationRouteRequest,
    admissions: &mut usize,
) -> Result<(), String> {
    if shared::enabled(world) {
        return shared::plan(world, state, ctx, request, admissions);
    }
    if budgeted::enabled(world) {
        return budgeted::plan(world, state, ctx, request, admissions);
    }
    let route = ctx.prepared.route(&request).map_err(|e| e.to_string())?;
    accept_route(state, route, ctx.tick);
    Ok(())
}
pub(super) fn accept_route(state: &mut NavigationAgentState, route: NavigationRoute, tick: u64) {
    state.status = if route.status == NavigationRouteStatus::Found {
        NavigationStatus::Following
    } else {
        NavigationStatus::Unreachable
    };
    state.reason = route.reason.clone();
    state.waypoint = if route.status == NavigationRouteStatus::Found {
        1
    } else {
        0
    };
    state.traversal = None;
    state.path = None;
    state.route = Some(route);
    state.planned_tick = tick;
    state.blocked_ticks = 0;
}
pub(super) fn follow(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let has_agents = world.has_component_type::<NavigationAgent>();
    if !has_agents
        && !world.has_component_type::<NavigationMesh>()
        && !budgeted::enabled(world)
        && !shared::enabled(world)
    {
        return Ok(());
    }
    let mut scratch = FOLLOW3D_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, Follow3dScratch::new()))
            .unwrap_or_else(|_| Follow3dScratch::new())
    });
    let result = follow_with_scratch(world, context, has_agents, &mut scratch);
    scratch.clear_and_cap();
    FOLLOW3D_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

fn follow_with_scratch(
    world: &mut EngineWorld,
    context: &TickContext,
    has_agents: bool,
    scratch: &mut Follow3dScratch,
) -> Result<(), String> {
    mesh_bakes_into(
        world,
        &mut scratch.bakes,
        &mut scratch.mesh_ids,
        &mut scratch.agent_ids,
    )?;
    budgeted::synchronize(world)?;
    shared::synchronize(world)?;
    budgeted::begin(world)?;
    shared::begin(world)?;
    shared::synchronize(world)?;
    if !has_agents {
        return Ok(());
    }
    let mut follower_count = 0usize;
    let mut any_avoidance = false;
    let mut max_neighbor_dist = 0.0_f32;
    for (view, agent) in world.iter_views_with::<NavigationAgent>() {
        if !view.is_active() {
            continue;
        }
        let handle = view.handle();
        let id = view.id();
        if let Some(avoid) = &agent.avoidance {
            any_avoidance = true;
            max_neighbor_dist = max_neighbor_dist.max(avoid.neighbor_distance);
        }
        let (dimensions, transform) = profile_and_transform_for_view(world, &view, agent)?;
        let foot = [
            transform.translation[0],
            transform.translation[1] - transform.scale[1] * 0.5,
            transform.translation[2],
        ];
        if follower_count < scratch.followers.len() {
            let slot = &mut scratch.followers[follower_count];
            slot.handle = handle;
            slot.id.clear();
            slot.id.push_str(id);
            slot.profile = dimensions;
            slot.foot = foot;
        } else {
            scratch.followers.push(FollowerEntry3d {
                handle,
                id: id.to_owned(),
                profile: dimensions,
                foot,
            });
        }
        follower_count += 1;
    }
    if follower_count == 0 {
        return Ok(());
    }
    let mut neighbor_count = 0usize;
    if any_avoidance {
        for entry in &scratch.followers[..follower_count] {
            let velocity = world
                .get_by_handle::<CharacterMotion>(entry.handle)
                .and_then(|v| v.receipt.as_ref())
                .map_or([0.; 2], |r| {
                    [
                        r.applied_displacement[0] * TICK_HZ as f32,
                        r.applied_displacement[2] * TICK_HZ as f32,
                    ]
                });
            if neighbor_count < scratch.neighbors.len() {
                let slot = &mut scratch.neighbors[neighbor_count];
                slot.entity.clear();
                slot.entity.push_str(&entry.id);
                slot.foot = entry.foot;
                slot.radius = entry.profile.radius;
                slot.height = entry.profile.height;
                slot.velocity = velocity;
            } else {
                scratch.neighbors.push(NavigationNeighbor {
                    entity: entry.id.clone(),
                    foot: entry.foot,
                    radius: entry.profile.radius,
                    height: entry.profile.height,
                    velocity,
                });
            }
            neighbor_count += 1;
        }
    }
    let neighbors = &scratch.neighbors[..neighbor_count];
    if any_avoidance && neighbor_count > 0 {
        scratch.neighbor_grid.build(neighbors, max_neighbor_dist);
    }
    budgeted::order_by_id(world, &mut scratch.followers[..follower_count], |e| {
        e.id.as_str()
    });
    shared::order_by_id(world, &mut scratch.followers[..follower_count], |e| {
        e.id.as_str()
    });
    let mut admissions = budgeted::MAX_NAVIGATION_ADMISSIONS_PER_TICK;
    let defer_steering =
        any_avoidance && follower_count >= avoidance::PARALLEL_AVOIDANCE_THRESHOLD3D;
    scratch.deferred_samples.clear();
    scratch.mesh_obstacles.clear();

    // Parallel individual A* / portal-route replan batch when neither shared nor
    // budgeted planners are active and enough agents need synchronous replanning.
    let mut replanned_mask: Vec<bool> = Vec::new();
    if !shared::enabled(world)
        && !budgeted::enabled(world)
        && follower_count >= budgeted::PARALLEL_NAV_REBUILD_THRESHOLD3D
    {
        struct ReplanJob3d {
            follower_idx: usize,
            handle: EntityHandle,
            derived: Arc<PreparedNavigation>,
            request: NavigationRouteRequest,
            primary: bool,
        }
        let mut replan_jobs: Vec<ReplanJob3d> = Vec::new();
        for follower_idx in 0..follower_count {
            let (handle, id, profile, foot) = {
                let entry = &scratch.followers[follower_idx];
                (entry.handle, entry.id.as_str(), entry.profile, entry.foot)
            };
            let live_agent = world.get_by_handle::<NavigationAgent>(handle).unwrap();
            let mesh_idx = scratch.mesh_ids[..scratch.bakes.len()]
                .iter()
                .position(|m| m == &live_agent.mesh)
                .expect("cached navigation mesh bake");
            if follower_idx < scratch.follower_agents.len() {
                if &scratch.follower_agents[follower_idx] != live_agent {
                    scratch.follower_agents[follower_idx].clone_from(live_agent);
                }
            } else {
                scratch.follower_agents.push(live_agent.clone());
            }
            let agent = &scratch.follower_agents[follower_idx];
            let source = &scratch.bakes[mesh_idx];
            let obs_pos = if let Some(pos) = scratch
                .mesh_obstacles
                .iter()
                .position(|(m, _)| *m == mesh_idx)
            {
                pos
            } else {
                let sampled = obstacles::sample(world, &agent.mesh)?;
                scratch.mesh_obstacles.push((mesh_idx, sampled));
                scratch.mesh_obstacles.len() - 1
            };
            let obstacle_samples = scratch.mesh_obstacles[obs_pos].1.as_slice();
            let cached_carve = world
                .resource::<NavigationCache>()
                .and_then(|c| c.carved.get(id))
                .filter(|c| c.matches(source.bake(), profile, obstacle_samples, agent))
                .map(|c| c.result.clone());
            let (derived, excluded, excluded_links) = if let Some(res) = cached_carve {
                res
            } else {
                let res = obstacles::effective(
                    source,
                    profile,
                    obstacle_samples,
                    &agent.excluded_regions,
                    &agent.excluded_links,
                )?;
                world
                    .resource_mut::<NavigationCache>()
                    .unwrap()
                    .carved
                    .insert(
                        id.to_owned(),
                        NavigationCarveCache {
                            source_hash: source.bake().source_hash.clone(),
                            profile,
                            obstacles: obstacle_samples.to_vec(),
                            excluded_regions: agent.excluded_regions.clone(),
                            excluded_links: agent.excluded_links.clone(),
                            result: res.clone(),
                        },
                    );
                res
            };
            let Some(state) = world.get_by_handle::<NavigationAgentState>(handle) else {
                continue;
            };
            validate_state(state)?;
            let bake = derived.bake();
            if let Some(route) = &state.route {
                let fp = route_fingerprint(route);
                let cache = world
                    .resource::<NavigationCache>()
                    .ok_or("Navigation cache missing")?;
                if !(fp.is_some() && cache.routes.get(id).copied() == fp) {
                    if route.source_hash == bake.source_hash
                        && !shared::route_matches(world, id, &derived, route)?
                    {
                        return Err("Live navigation route differs from its source query".into());
                    }
                    if let Some(cur_fp) = fp {
                        world
                            .resource_mut::<NavigationCache>()
                            .unwrap()
                            .routes
                            .insert(id.to_owned(), cur_fp);
                    }
                }
            }
            let state = world.get_by_handle::<NavigationAgentState>(handle).unwrap();
            if state
                .sample
                .as_ref()
                .is_some_and(|s| s.tick >= context.tick)
            {
                return Err("Navigation intent cannot be sampled twice in a tick".into());
            }
            if !agent.enabled || agent.destination.is_none() {
                continue;
            }
            let controller = world.get_by_handle::<CharacterController>(handle).unwrap();
            let request_pending = state.request.revision != state.request.sampled_revision;
            let route_invalidated = request_pending
                || state.route.as_ref().is_none_or(|r| {
                    r.source_hash != bake.source_hash
                        || r.request.profile != profile
                        || r.request.excluded_regions != excluded
                        || r.request.max_projection_distance != agent.projection_distance
                        || r.request.excluded_links != excluded_links
                        || r.request.traversal != capabilities(agent, controller)
                })
                || state.settings.as_ref().is_none_or(|previous| {
                    previous.smoothing != agent.smoothing
                        || previous.mesh != agent.mesh
                        || !previous.enabled
                        || previous.arrival_radius != agent.arrival_radius
                        || previous.blocked_ticks != agent.blocked_ticks
                        || previous.max_replans != agent.max_replans
                });
            let displaced_arrival = state.status == NavigationStatus::Arrived
                && state
                    .route
                    .as_ref()
                    .and_then(|route| route.waypoints.last())
                    .is_none_or(|goal| {
                        !at_point(
                            foot,
                            *goal,
                            agent.arrival_radius,
                            vertical_tolerance(controller),
                        )
                    });
            let goal_changed = state
                .route
                .as_ref()
                .is_some_and(|r| Some(r.request.goal) != agent.destination);
            let interval_elapsed =
                context.tick.saturating_sub(state.planned_tick) >= u64::from(agent.replan_interval);
            let primary =
                route_invalidated || displaced_arrival || (goal_changed && interval_elapsed);
            let blocked_replan = !primary
                && state.status == NavigationStatus::Following
                && state.traversal.is_none()
                && state.blocked_ticks >= agent.blocked_ticks
                && interval_elapsed
                && state.replan_count < agent.max_replans;
            if primary || blocked_replan {
                let request = NavigationRouteRequest {
                    traversal: capabilities(agent, controller),
                    excluded_links,
                    start: foot,
                    goal: agent
                        .destination
                        .ok_or("Cannot plan without a destination")?,
                    profile,
                    max_projection_distance: agent.projection_distance,
                    max_visited: engine_features::MAX_NAVIGATION_VISITED,
                    excluded_regions: excluded,
                };
                replan_jobs.push(ReplanJob3d {
                    follower_idx,
                    handle,
                    derived,
                    request,
                    primary,
                });
            }
        }
        if replan_jobs.len() >= budgeted::PARALLEL_NAV_REBUILD_THRESHOLD3D {
            let min_chunk = (replan_jobs.len() / crate::parallel::worker_count()).max(1);
            let routes = crate::parallel::try_map_indexed(replan_jobs.len(), min_chunk, |k| {
                let job = &replan_jobs[k];
                job.derived.route(&job.request).map_err(|e| e.to_string())
            })?;
            replanned_mask.resize(follower_count, false);
            for (job, route) in replan_jobs.into_iter().zip(routes) {
                let state = world
                    .get_mut_by_handle::<NavigationAgentState>(job.handle)
                    .unwrap();
                if job.primary {
                    if state.status != NavigationStatus::Pending {
                        state.replan_count = 0;
                    }
                } else {
                    state.replan_count += 1;
                }
                accept_route(state, route, context.tick);
                replanned_mask[job.follower_idx] = true;
            }
        }
    }

    for follower_idx in 0..follower_count {
        let already_replanned = replanned_mask.get(follower_idx).copied().unwrap_or(false);
        let (handle, id, profile, foot) = {
            let entry = &scratch.followers[follower_idx];
            (entry.handle, entry.id.as_str(), entry.profile, entry.foot)
        };
        let live_agent = world.get_by_handle::<NavigationAgent>(handle).unwrap();
        let mesh_idx = scratch.mesh_ids[..scratch.bakes.len()]
            .iter()
            .position(|m| m == &live_agent.mesh)
            .expect("cached navigation mesh bake");
        if follower_idx < scratch.follower_agents.len() {
            if &scratch.follower_agents[follower_idx] != live_agent {
                scratch.follower_agents[follower_idx].clone_from(live_agent);
            }
        } else {
            scratch.follower_agents.push(live_agent.clone());
        }
        let agent = &scratch.follower_agents[follower_idx];
        let source = &scratch.bakes[mesh_idx];
        let obs_pos = if let Some(pos) = scratch
            .mesh_obstacles
            .iter()
            .position(|(m, _)| *m == mesh_idx)
        {
            pos
        } else {
            let sampled = obstacles::sample(world, &agent.mesh)?;
            scratch.mesh_obstacles.push((mesh_idx, sampled));
            scratch.mesh_obstacles.len() - 1
        };
        let obstacle_samples = scratch.mesh_obstacles[obs_pos].1.as_slice();
        let result = world
            .resource::<NavigationCache>()
            .and_then(|c| c.carved.get(id))
            .filter(|c| c.matches(source.bake(), profile, obstacle_samples, agent))
            .map(|c| c.result.clone());
        let (derived, excluded, excluded_links) = if let Some(result) = result {
            result
        } else {
            let result = obstacles::effective(
                source,
                profile,
                obstacle_samples,
                &agent.excluded_regions,
                &agent.excluded_links,
            )?;
            world
                .resource_mut::<NavigationCache>()
                .unwrap()
                .carved
                .insert(
                    id.to_owned(),
                    NavigationCarveCache {
                        source_hash: source.bake().source_hash.clone(),
                        profile,
                        obstacles: obstacle_samples.to_vec(),
                        excluded_regions: agent.excluded_regions.clone(),
                        excluded_links: agent.excluded_links.clone(),
                        result: result.clone(),
                    },
                );
            result
        };
        let bake = derived.bake();
        let mut route_cached_ok = false;
        let mut state = if let Some(slot) = world.get_mut_by_handle::<NavigationAgentState>(handle)
        {
            std::mem::take(slot)
        } else {
            NavigationAgentState::default()
        };
        if let Err(err) = validate_state(&state) {
            if let Some(slot) = world.get_mut_by_handle::<NavigationAgentState>(handle) {
                *slot = state;
            }
            return Err(err);
        }
        if !already_replanned && let Some(route) = &state.route {
            let fp = route_fingerprint(route);
            let cache = world
                .resource::<NavigationCache>()
                .ok_or("Navigation cache missing")?;
            if let Some(cur_fp) = fp
                && cache.routes.get(id).copied() == Some(cur_fp)
            {
                route_cached_ok = true;
            } else {
                if route.source_hash == bake.source_hash
                    && !shared::route_matches(world, id, &derived, route)?
                {
                    return Err("Live navigation route differs from its source query".into());
                }
                if let Some(cur_fp) = fp {
                    world
                        .resource_mut::<NavigationCache>()
                        .unwrap()
                        .routes
                        .insert(id.to_owned(), cur_fp);
                    route_cached_ok = true;
                }
            }
        }
        if state
            .sample
            .as_ref()
            .is_some_and(|s| s.tick >= context.tick)
        {
            return Err("Navigation intent cannot be sampled twice in a tick".into());
        }
        let mut target = None;
        let mut carrier_sample = None;
        let mut jump = false;
        if !agent.enabled || agent.destination.is_none() {
            budgeted::cancel(world, id)?;
            shared::release(world, id)?;
            // Mutate in place to retain `reason`, `settings`, and `obstacles` heap buffers
            // across idle ticks (zero steady-state String/Vec churn).
            state.status = if agent.enabled {
                NavigationStatus::Idle
            } else {
                NavigationStatus::Disabled
            };
            let next_reason = if agent.enabled {
                "No destination"
            } else {
                "Disabled by policy"
            };
            if state.reason != next_reason {
                state.reason.clear();
                state.reason.push_str(next_reason);
            }
            state.traversal = None;
            state.route = None;
            state.path = None;
            state.waypoint = 0;
            state.planned_tick = 0;
            state.replan_count = 0;
            state.blocked_ticks = 0;
            state.last_motion = None;
            state.sample = None;
        } else {
            let request_pending = state.request.revision != state.request.sampled_revision;
            let route_invalidated = request_pending
                || state.route.as_ref().is_none_or(|r| {
                    r.source_hash != bake.source_hash
                        || r.request.profile != profile
                        || r.request.excluded_regions != excluded
                        || r.request.max_projection_distance != agent.projection_distance
                        || r.request.excluded_links != excluded_links
                        || r.request.traversal
                            != capabilities(
                                agent,
                                world.get_by_handle::<CharacterController>(handle).unwrap(),
                            )
                })
                || state.settings.as_ref().is_none_or(|previous| {
                    previous.smoothing != agent.smoothing
                        || previous.mesh != agent.mesh
                        || !previous.enabled
                        || previous.arrival_radius != agent.arrival_radius
                        || previous.blocked_ticks != agent.blocked_ticks
                        || previous.max_replans != agent.max_replans
                });
            // Terminal observations belong to the policy and physical pose that
            // produced them. Replan after edited arrival/retry bounds, or when a
            // supported external movement displaces an arrived capsule.
            let displaced_arrival = state.status == NavigationStatus::Arrived
                && state
                    .route
                    .as_ref()
                    .and_then(|route| route.waypoints.last())
                    .is_none_or(|goal| {
                        !at_point(
                            foot,
                            *goal,
                            agent.arrival_radius,
                            vertical_tolerance(
                                world.get_by_handle::<CharacterController>(handle).unwrap(),
                            ),
                        )
                    });
            let goal_changed = state
                .route
                .as_ref()
                .is_some_and(|r| Some(r.request.goal) != agent.destination);
            let interval_elapsed =
                context.tick.saturating_sub(state.planned_tick) >= u64::from(agent.replan_interval);
            let make_request = || -> Result<NavigationRouteRequest, String> {
                Ok(NavigationRouteRequest {
                    traversal: capabilities(
                        agent,
                        world.get_by_handle::<CharacterController>(handle).unwrap(),
                    ),
                    excluded_links: excluded_links.clone(),
                    start: foot,
                    goal: agent
                        .destination
                        .ok_or("Cannot plan without a destination")?,
                    profile,
                    max_projection_distance: agent.projection_distance,
                    max_visited: engine_features::MAX_NAVIGATION_VISITED,
                    excluded_regions: excluded.clone(),
                })
            };
            if already_replanned {
                route_cached_ok = false;
            } else if route_invalidated || displaced_arrival || (goal_changed && interval_elapsed) {
                if state.status != NavigationStatus::Pending {
                    state.replan_count = 0;
                }
                let request = make_request()?;
                let plan_ctx = PlanContext {
                    id,
                    agent,
                    prepared: &derived,
                    tick: context.tick,
                };
                plan(world, &mut state, &plan_ctx, request, &mut admissions)?;
                route_cached_ok = false;
            } else if state.status == NavigationStatus::Following
                && state.traversal.is_none()
                && state.blocked_ticks >= agent.blocked_ticks
                && interval_elapsed
            {
                if state.replan_count < agent.max_replans {
                    state.replan_count += 1;
                    let request = make_request()?;
                    let plan_ctx = PlanContext {
                        id,
                        agent,
                        prepared: &derived,
                        tick: context.tick,
                    };
                    plan(world, &mut state, &plan_ctx, request, &mut admissions)?;
                    route_cached_ok = false;
                } else {
                    state.status = NavigationStatus::Blocked;
                    state.reason="Physics made no progress; blockage retry budget exhausted. Change destination or region closures to request a new route.".into();
                }
            }
            smoothing::refresh(world, id, &mut state, &derived, agent)?;
            if state.status == NavigationStatus::Following {
                let route = state.route.as_ref().ok_or("Following without route")?;
                let points = state
                    .path
                    .as_ref()
                    .map_or(route.waypoints.as_slice(), |p| p.waypoints.as_slice());
                let config = world.get_by_handle::<CharacterController>(handle).unwrap();
                let motor = world.get_by_handle::<CharacterMotor>(handle).unwrap();
                let vertical = vertical_tolerance(config);
                if let Some(traversal) = &mut state.traversal
                    && traversal.carrier_phase.is_none()
                {
                    traversal.airborne |= !motor.grounded;
                    let exit = points[state.waypoint];
                    if traversal.airborne
                        && motor.grounded
                        && at_point(foot, exit, agent.arrival_radius, vertical)
                    {
                        state.traversal = None;
                        state.waypoint += 1;
                    } else if context.tick.saturating_sub(traversal.started_tick)
                        >= u64::from(traversal.timeout_ticks)
                        || (traversal.airborne
                            && motor.grounded
                            && !at_point(foot, exit, agent.arrival_radius, vertical))
                    {
                        state.traversal = None;
                        state.status = NavigationStatus::Blocked;
                        state.reason = "Traversal failed to land at its declared exit; change destination or link availability to replan".into();
                        state.replan_count = agent.max_replans;
                        state.blocked_ticks = agent.blocked_ticks;
                    }
                }
                if state.status == NavigationStatus::Following {
                    while state.traversal.is_none()
                        && state.waypoint + 1 < points.len()
                        && at_point(foot, points[state.waypoint], 0.001, vertical)
                    {
                        if let Some(link_id) = route.traversals.get(&state.waypoint) {
                            let link = &bake.links[link_id];
                            if !motor.grounded {
                                break;
                            }
                            let flight = engine_features::navigation_link_flight(
                                link,
                                &route
                                    .request
                                    .traversal
                                    .ok_or("Traversal lacks capabilities")?,
                            )
                            .ok_or("Traversal capability changed")?;
                            jump = link.kind == engine_features::NavigationLinkKind::Jump;
                            state.traversal = Some(NavigationTraversalState {
                                link: link_id.clone(),
                                started_tick: context.tick,
                                timeout_ticks: ((flight * TICK_HZ as f32).ceil() as u32 + 120)
                                    .min(3600),
                                airborne: false,
                                carrier_phase: (link.kind
                                    == engine_features::NavigationLinkKind::Ride)
                                    .then_some(NavigationCarrierPhase::Waiting),
                            });
                            state.waypoint += 1;
                            break;
                        }
                        state.waypoint += 1;
                    }
                    let mut carrier_target = None;
                    if let Some(traversal) = &mut state.traversal
                        && let Some(phase) = traversal.carrier_phase
                    {
                        let sampled = carriers::sample(
                            world,
                            id,
                            &agent.mesh,
                            &traversal.link,
                            &bake.links[&traversal.link],
                            phase,
                        )?;
                        if sampled.decision.blocked
                            || context.tick.saturating_sub(traversal.started_tick)
                                >= u64::from(traversal.timeout_ticks)
                        {
                            state.traversal = None;
                            state.status = NavigationStatus::Blocked;
                            state.reason =
                                "Carrier traversal lost support, met an obstruction or timed out"
                                    .into();
                            state.replan_count = agent.max_replans;
                            state.blocked_ticks = agent.blocked_ticks;
                            carrier_target = Some(None);
                        } else if sampled.decision.done {
                            state.traversal = None;
                            state.waypoint += 1;
                        } else {
                            traversal.carrier_phase = Some(sampled.decision.phase);
                            carrier_target = Some(sampled.decision.target);
                        }
                        carrier_sample = Some(sampled);
                    }
                    let waypoint = points[state.waypoint];
                    if state.traversal.is_none()
                        && state.waypoint + 1 == points.len()
                        && at_point(foot, waypoint, agent.arrival_radius, vertical)
                    {
                        state.status = NavigationStatus::Arrived;
                        state.reason = "Arrived at the projected destination".into();
                        state.blocked_ticks = 0;
                    } else {
                        target = carrier_target.unwrap_or(Some(waypoint));
                    }
                }
            }
        }

        state.request.sampled_revision = state.request.revision;
        if state.obstacles.as_slice() != obstacle_samples {
            state.obstacles = obstacle_samples.to_vec();
        }
        if state.settings.as_ref() != Some(agent) {
            state.settings = Some(agent.clone());
        }
        let prev_steering = state.sample.as_mut().and_then(|s| s.steering.take());
        let steering = if state.traversal.is_none() && target.is_some() {
            agent.avoidance.as_ref().and_then(|settings| {
                let owner_idx = neighbors
                    .binary_search_by(|n| n.entity.as_str().cmp(id))
                    .ok()?;
                let owner = &neighbors[owner_idx];
                state.route.as_ref().map(|route| {
                    let target_corridor = &bake.regions[&route.regions[state.waypoint - 1]];
                    scratch.neighbor_grid.query_relevant_indices(
                        neighbors,
                        owner_idx,
                        settings,
                        &mut scratch.neighbor_candidates,
                    );
                    let mut sample = match prev_steering {
                        Some(mut prev) => {
                            copy_neighbor_in_place(&mut prev.owner, owner);
                            prev.settings = settings.clone();
                            if prev.corridor != *target_corridor {
                                prev.corridor.clone_from(target_corridor);
                            }
                            prev
                        }
                        None => NavigationSteeringSample {
                            owner: owner.clone(),
                            settings: settings.clone(),
                            corridor: target_corridor.clone(),
                            neighbors: Vec::with_capacity(scratch.neighbor_candidates.len()),
                        },
                    };
                    let matched_count = scratch.neighbor_candidates.len();
                    for (slot_idx, &nb_idx) in scratch.neighbor_candidates.iter().enumerate() {
                        let nb = &neighbors[nb_idx];
                        if slot_idx < sample.neighbors.len() {
                            copy_neighbor_in_place(&mut sample.neighbors[slot_idx], nb);
                        } else {
                            sample.neighbors.push(nb.clone());
                        }
                    }
                    sample.neighbors.truncate(matched_count);
                    sample
                })
            })
        } else {
            None
        };
        let route_passage_gates =
            passages::route_sample(world, id, agent, &state, profile.radius, context.tick)?;
        let mut sample = NavigationSample {
            target_request: targets::sample_request(world, id),
            route_passage_gates,
            passage_gate: passages::sampled_gate(world, id, context.tick),
            carrier: carrier_sample,
            steering,
            jump,
            traversing: state.traversal.is_some(),
            tick: context.tick,
            start: foot,
            target,
            speed: agent.speed,
            blocked_before: state.blocked_ticks,
            requested: displacement(foot, target, agent.speed),
        };
        if defer_steering {
            scratch.deferred_samples.push((
                handle,
                id.to_owned(),
                state,
                sample,
                jump,
                route_cached_ok,
            ));
        } else {
            sample.requested = sampled_displacement(&sample)?;
            let motor_jump = world
                .get_by_handle::<CharacterMotor>(handle)
                .ok_or("Missing navigation motor")?
                .jump;
            if motor_jump != jump {
                world
                    .get_mut_by_handle::<CharacterMotor>(handle)
                    .ok_or("Missing navigation motor")?
                    .jump = jump;
            }
            crate::character_motion::submit_character_motion_by_handle(
                world,
                handle,
                crate::CharacterMotionRequest {
                    tick: context.tick,
                    displacement: sample.requested,
                    delta_yaw: 0.,
                },
            )?;
            state.sample = Some(sample);
            if !route_cached_ok
                && let Some(route) = &state.route
                && let Some(cur_fp) = route_fingerprint(route)
            {
                let cache = world
                    .resource_mut::<NavigationCache>()
                    .ok_or("Navigation cache missing")?;
                if cache.routes.get(id).copied() != Some(cur_fp) {
                    cache.routes.insert(id.to_owned(), cur_fp);
                }
            }
            if let Some(existing) = world.get_mut_by_handle::<NavigationAgentState>(handle) {
                *existing = state;
            } else {
                world.insert(id, state)?;
            }
        }
    }
    if defer_steering {
        let mut steering_reqs: Vec<([f32; 3], &NavigationSteeringSample)> =
            Vec::with_capacity(scratch.deferred_samples.len());
        scratch.steering_slots.clear();
        for (_, _, _, sample, _, _) in &scratch.deferred_samples {
            if let Some(steering) = &sample.steering {
                scratch.steering_slots.push(Some(steering_reqs.len()));
                steering_reqs.push((sample.requested, steering));
            } else {
                scratch.steering_slots.push(None);
            }
        }
        let steered = avoidance::steer_batch_refs(&steering_reqs)?;
        for (slot, (handle, id, mut state, mut sample, jump, route_cached_ok)) in scratch
            .steering_slots
            .drain(..)
            .zip(scratch.deferred_samples.drain(..))
        {
            let motion = slot.map_or(sample.requested, |idx| steered[idx]);
            sample.requested = apply_passage_gates(&sample, motion)?;
            let motor_jump = world
                .get_by_handle::<CharacterMotor>(handle)
                .ok_or("Missing navigation motor")?
                .jump;
            if motor_jump != jump {
                world
                    .get_mut_by_handle::<CharacterMotor>(handle)
                    .ok_or("Missing navigation motor")?
                    .jump = jump;
            }
            crate::character_motion::submit_character_motion_by_handle(
                world,
                handle,
                crate::CharacterMotionRequest {
                    tick: context.tick,
                    displacement: sample.requested,
                    delta_yaw: 0.,
                },
            )?;
            state.sample = Some(sample);
            if !route_cached_ok
                && let Some(route) = &state.route
                && let Some(cur_fp) = route_fingerprint(route)
            {
                let needs_insert = world
                    .resource::<NavigationCache>()
                    .ok_or("Navigation cache missing")?
                    .routes
                    .get(&id)
                    .copied()
                    != Some(cur_fp);
                if needs_insert {
                    world
                        .resource_mut::<NavigationCache>()
                        .ok_or("Navigation cache missing")?
                        .routes
                        .insert(id.clone(), cur_fp);
                }
            }
            if let Some(existing) = world.get_mut_by_handle::<NavigationAgentState>(handle) {
                *existing = state;
            } else {
                world.insert(&id, state)?;
            }
        }
    }
    Ok(())
}
pub(super) fn complete(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<NavigationAgent>() {
        return Ok(());
    }
    let mut active_handles = COMPLETE3D_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut buf| std::mem::take(&mut *buf))
            .unwrap_or_default()
    });
    active_handles.clear();
    for (view, _) in world.iter_views_with::<NavigationAgent>() {
        if view.is_active() {
            active_handles.push(view.handle());
        }
    }
    let result = (|| -> Result<(), String> {
        for &handle in &active_handles {
            let receipt = world
                .get_by_handle::<CharacterMotion>(handle)
                .and_then(|m| m.receipt.as_ref())
                .ok_or("Navigation physics receipt missing")?
                .clone();
            let vertical = vertical_tolerance(
                world
                    .get_by_handle::<CharacterController>(handle)
                    .ok_or("Navigation controller missing")?,
            );
            let state = world
                .get_mut_by_handle::<NavigationAgentState>(handle)
                .ok_or("Navigation state missing")?;
            let sample = state.sample.as_ref().ok_or("Navigation sample missing")?;
            if receipt.tick != context.tick
                || sample.tick != context.tick
                || receipt.requested_displacement != sample.requested
                || receipt.delta_yaw != 0.
            {
                return Err("Navigation intent differs from the consumed physics request".into());
            }
            let limit = state
                .settings
                .as_ref()
                .ok_or("Navigation sampled settings missing")?
                .blocked_ticks;
            state.blocked_ticks = if sample.traversing {
                0
            } else if sample.target.is_some() {
                if no_progress(sample, &receipt, vertical) {
                    sample.blocked_before.saturating_add(1).min(limit)
                } else {
                    0
                }
            } else {
                sample.blocked_before
            };
            state.last_motion = Some(receipt);
        }
        Ok(())
    })();
    cap_vec_clear(&mut active_handles, MAX_NAV3D_SCRATCH_CAP);
    COMPLETE3D_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = active_handles;
        }
    });
    result
}
pub(super) fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    if world.has_component_type::<NavigationAgent>() {
        let cache = world.resource::<NavigationCache>();
        // World is immutable across this pass: verify each distinct mesh source
        // equality once instead of repeating O(regions) equality per agent.
        let mut verified_meshes: Vec<(&str, bool, Arc<PreparedNavigation>)> = Vec::new();
        let mut count = 0usize;
        for (view, agent) in world.iter_views_with::<NavigationAgent>() {
            let id = view.id();
            count += 1;
            if count > MAX_NAVIGATION_AGENTS {
                return Err("Navigation agent capacity exceeded".into());
            }
            let (current_profile, agent_transform) =
                profile_and_transform_for_view(world, &view, agent)?;
            let (from_cache, prepared) = if let Some((_, cached_hit, prepared)) = verified_meshes
                .iter()
                .find(|(mesh_id, _, _)| *mesh_id == agent.mesh.as_str())
            {
                (*cached_hit, Arc::clone(prepared))
            } else {
                let mesh = world
                    .get::<NavigationMesh>(&agent.mesh)
                    .ok_or("Navigation mesh missing on restore")?;
                // This validator also runs after ordinary ticks. Reuse only exact
                // source/route matches from the private derived cache; restored caches
                // are empty, so a save always receives full geometric reconstruction.
                let mesh_fp = mesh_fingerprint(mesh);
                let cached_bake = cache.and_then(|cache| {
                    let (source, bake) = cache.meshes.get(&agent.mesh)?;
                    let matched = match (mesh_fp, cache.mesh_fingerprints.get(&agent.mesh).copied())
                    {
                        (Some(cur), Some(cached)) => {
                            cur == cached
                                && source.regions.len() == mesh.regions.len()
                                && source.portals.len() == mesh.portals.len()
                                && source.links.len() == mesh.links.len()
                        }
                        _ => source == mesh,
                    };
                    matched.then_some(bake)
                });
                let (cached_hit, prepared) = if let Some(prepared) = cached_bake {
                    (true, Arc::clone(prepared))
                } else {
                    (
                        false,
                        Arc::new(PreparedNavigation::from_mesh(mesh).map_err(|e| e.to_string())?),
                    )
                };
                verified_meshes.push((agent.mesh.as_str(), cached_hit, Arc::clone(&prepared)));
                (cached_hit, prepared)
            };
            let state = view
                .get::<NavigationAgentState>()
                .ok_or("Navigation state missing on restore")?;
            validate_state(state)?;
            let sampled_settings = state.settings.as_ref().unwrap_or(agent);
            let cached_carve = cache.and_then(|c| c.carved.get(id)).filter(|c| {
                c.matches(
                    prepared.bake(),
                    current_profile,
                    &state.obstacles,
                    sampled_settings,
                )
            });
            let owned_carve;
            let (derived, expected_excluded, expected_links): (
                &PreparedNavigation,
                &BTreeSet<String>,
                &BTreeSet<String>,
            ) = if let Some(cached) = cached_carve {
                (&cached.result.0, &cached.result.1, &cached.result.2)
            } else {
                owned_carve = obstacles::effective(
                    &prepared,
                    current_profile,
                    &state.obstacles,
                    &sampled_settings.excluded_regions,
                    &sampled_settings.excluded_links,
                )?;
                (&owned_carve.0, &owned_carve.1, &owned_carve.2)
            };
            let bake = derived.bake();
            if let Some(submitted) = state.request.submitted_tick
                && (submitted > world.tick()
                    || submitted < state.admitted_tick
                    || (state.request.sampled_revision < state.request.revision
                        && state
                            .sample
                            .as_ref()
                            .is_some_and(|sample| submitted < sample.tick))
                    || (state.request.sampled_revision == state.request.revision
                        && state
                            .sample
                            .as_ref()
                            .is_none_or(|sample| submitted > sample.tick)))
            {
                return Err(
                    "Navigation request identity is inconsistent with its sampled clock".into(),
                );
            }
            if state.sample.is_none() {
                if state.admitted_tick > world.tick()
                    || *state
                        != (NavigationAgentState {
                            admitted_tick: state.admitted_tick,
                            planned_tick: state.admitted_tick,
                            request: state.request.clone(),
                            ..Default::default()
                        })
                {
                    return Err("Navigation history is incomplete".into());
                }
                continue;
            }
            let sample = state.sample.as_ref().unwrap();
            let settings = state
                .settings
                .as_ref()
                .ok_or("Navigation sampled settings missing")?;
            let receipt = view
                .get::<CharacterMotion>()
                .and_then(|m| m.receipt.as_ref())
                .ok_or("Navigation receipt missing")?;
            let controller = view.get::<CharacterController>().unwrap();
            let half_height = agent_transform.scale[1] * 0.5;
            let expected_start = [
                receipt.start_translation[0],
                receipt.start_translation[1] - half_height,
                receipt.start_translation[2],
            ];
            if state.admitted_tick > sample.tick
                || sample.tick >= world.tick()
                || receipt.tick != sample.tick
                || state.last_motion.as_ref() != Some(receipt)
                || sample.start != expected_start
                || sample.requested != receipt.requested_displacement
                || receipt.delta_yaw != 0.
                || sample.speed != settings.speed
                || state.planned_tick > sample.tick
                || state.replan_count > settings.max_replans
            {
                return Err("Navigation sample, counters or receipt are inconsistent".into());
            }
            let expected_blocked = if sample.traversing {
                0
            } else if sample.target.is_some() {
                if no_progress(sample, receipt, vertical_tolerance(controller)) {
                    sample
                        .blocked_before
                        .saturating_add(1)
                        .min(settings.blocked_ticks)
                } else {
                    0
                }
            } else {
                sample.blocked_before
            };
            if state.blocked_ticks != expected_blocked {
                return Err("Navigation blocked counter differs from receipt".into());
            }
            if sample.steering.is_some()
                != (settings.avoidance.is_some() && sample.target.is_some() && !sample.traversing)
            {
                return Err("Navigation avoidance admission differs from sampled policy".into());
            }
            if let Some(carrier) = &sample.carrier {
                carriers::validate_sample(carrier, bake, sample.start, current_profile.radius)?;
                if let Some(traversal) = &state.traversal {
                    if traversal.link != carrier.link
                        || traversal.carrier_phase != Some(carrier.decision.phase)
                        || carrier.decision.done
                        || carrier.decision.blocked
                        || sample.target != carrier.decision.target
                    {
                        return Err("Carrier phase/intent differs from sampled decision".into());
                    }
                } else if !carrier.decision.done && state.status != NavigationStatus::Blocked {
                    return Err("Unfinished carrier traversal lost its phase".into());
                }
            } else if state
                .traversal
                .as_ref()
                .is_some_and(|t| t.carrier_phase.is_some())
            {
                return Err("Carrier traversal is missing sampled evidence".into());
            }
            if let Some(traversal) = &state.traversal {
                let route = state.route.as_ref().ok_or("Traversal without route")?;
                let link = bake
                    .links
                    .get(&traversal.link)
                    .ok_or("Traversal link missing")?;
                let flight = engine_features::navigation_link_flight(
                    link,
                    &route
                        .request
                        .traversal
                        .ok_or("Traversal capabilities missing")?,
                )
                .ok_or("Traversal no longer feasible")?;
                let timeout = ((flight * TICK_HZ as f32).ceil() as u32 + 120).min(3600);
                if (link.kind == engine_features::NavigationLinkKind::Ride)
                    != traversal.carrier_phase.is_some()
                    || traversal.timeout_ticks != timeout
                    || sample.tick.saturating_sub(traversal.started_tick) >= u64::from(timeout)
                    || sample.jump
                        != (traversal.started_tick == sample.tick
                            && link.kind == engine_features::NavigationLinkKind::Jump)
                {
                    return Err(
                        "Navigation traversal timeout or launch sample is inconsistent".into(),
                    );
                }
            }
            if let Some(steering) = &sample.steering {
                let route = state.route.as_ref().ok_or("Steering without route")?;
                if steering.owner.entity != id
                    || steering.owner.foot != sample.start
                    || steering.owner.radius != current_profile.radius
                    || steering.owner.height != current_profile.height
                    || settings.avoidance.as_ref() != Some(&steering.settings)
                    || state.waypoint == 0
                    || bake.regions.get(&route.regions[state.waypoint - 1])
                        != Some(&steering.corridor)
                {
                    return Err(
                        "Navigation steering sample differs from its corridor or owner".into(),
                    );
                }
            }
            smoothing::validate(world, id, state, derived, settings)?;
            let points = smoothing::points(state);
            match &state.route {
                Some(route) => {
                    if !settings.enabled || settings.destination.is_none() {
                        return Err("Navigation route needs an enabled sampled destination".into());
                    }
                    if settings.mesh != agent.mesh
                        || route.request.profile != current_profile
                        || route.source_hash != bake.source_hash
                        || &route.request.excluded_regions != expected_excluded
                        || route.request.max_projection_distance != settings.projection_distance
                        || &route.request.excluded_links != expected_links
                        || route.request.traversal != capabilities(settings, controller)
                        || (!(from_cache
                            && route_fingerprint(route).is_some_and(|cur_fp| {
                                cache.and_then(|cache| cache.routes.get(id).copied())
                                    == Some(cur_fp)
                            }))
                            && !shared::route_matches(world, id, derived, route)?)
                    {
                        return Err(
                            "Navigation checkpoint route differs from source geometry and query"
                                .into(),
                        );
                    }
                    match state.status {
                        NavigationStatus::Following => {
                            if route.status != NavigationRouteStatus::Found
                                || (state
                                    .traversal
                                    .as_ref()
                                    .is_none_or(|t| t.carrier_phase.is_none())
                                    && sample.target != points.get(state.waypoint).copied())
                            {
                                return Err(
                                    "Navigation cursor or following intent is inconsistent".into(),
                                );
                            }
                        }
                        NavigationStatus::Arrived => {
                            if route.status != NavigationRouteStatus::Found
                                || state.waypoint + 1 != route.waypoints.len()
                                || sample.target.is_some()
                                || !at_point(
                                    sample.start,
                                    points[state.waypoint],
                                    settings.arrival_radius,
                                    controller.ground_snap + controller.skin_width + 0.05,
                                )
                            {
                                return Err("Navigation arrival is inconsistent".into());
                            }
                        }
                        NavigationStatus::Unreachable => {
                            if route.status == NavigationRouteStatus::Found
                                || sample.target.is_some()
                            {
                                return Err("Navigation unreachable status is inconsistent".into());
                            }
                        }
                        NavigationStatus::Blocked => {
                            if route.status != NavigationRouteStatus::Found
                                || sample.target.is_some()
                                || state.replan_count != settings.max_replans
                                || state.blocked_ticks < settings.blocked_ticks
                            {
                                return Err("Navigation blockage budget is inconsistent".into());
                            }
                        }
                        _ => return Err("Idle navigation cannot retain a route".into()),
                    }
                }
                None => {
                    if !matches!(
                        state.status,
                        NavigationStatus::Idle
                            | NavigationStatus::Disabled
                            | NavigationStatus::Pending
                    ) || sample.target.is_some()
                        || (state.status == NavigationStatus::Idle
                            && (!settings.enabled || settings.destination.is_some()))
                        || (state.status == NavigationStatus::Disabled && settings.enabled)
                        || (state.status == NavigationStatus::Pending
                            && (!(budgeted::enabled(world) || shared::enabled(world))
                                || !settings.enabled
                                || settings.destination.is_none()))
                    {
                        return Err("Navigation without route has inconsistent policy".into());
                    }
                }
            }
        }
    }
    if world.has_component_type::<NavigationAgentState>() {
        for (id, _) in world.iter::<NavigationAgentState>() {
            if world.get::<NavigationAgent>(id).is_none() {
                return Err("Orphaned navigation state".into());
            }
        }
    }
    budgeted::validate(world)?;
    shared::validate(world)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState};
    use engine_features::FeaturesPlugin;

    #[test]
    fn wave47_navigation3d_runtime_and_avoidance_scratch_parity_and_bounded_caps() {
        let floor = "91000000-0000-4000-8000-000000000001";
        let mesh = "91000000-0000-4000-8000-000000000002";
        let region = "91000000-0000-4000-8000-000000000003";
        let agent_a = "91000000-0000-4000-8000-000000000004";
        let agent_b = "91000000-0000-4000-8000-000000000005";

        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(crate::PhysicsPlugin).unwrap();
        builder.add_plugin(PhysicsNavigationPlugin).unwrap();

        let static_body = serde_json::to_value(crate::RigidBody {
            kind: "fixed".into(),
            ..Default::default()
        })
        .unwrap();
        let kinematic_body = serde_json::to_value(crate::RigidBody {
            kind: "kinematic".into(),
            ..Default::default()
        })
        .unwrap();
        let box_collider = serde_json::to_value(crate::Collider {
            shape: "box".into(),
            sensor: false,
        })
        .unwrap();
        let capsule_collider = serde_json::to_value(crate::Collider {
            shape: "capsule".into(),
            sensor: false,
        })
        .unwrap();
        let controller = serde_json::to_value(CharacterController::default()).unwrap();
        let motor = serde_json::to_value(CharacterMotor::default()).unwrap();
        let motion = serde_json::to_value(CharacterMotion::default()).unwrap();

        let scene_json = serde_json::json!({
            "schema_version": 1,
            "id": "91000000-0000-4000-8000-000000000000",
            "label": "Wave47 Nav3D Scratch Scene",
            "entities": {
                floor: {
                    "label": "Floor",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation":[0.0, -0.5, 0.0], "rotation":[0.0, 0.0, 0.0, 1.0], "scale":[20.0, 1.0, 20.0]},
                        "engine.rigid_body@1": static_body,
                        "engine.collider@1": box_collider
                    }
                },
                mesh: {
                    "label": "NavMesh",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation":[0.0, 0.0, 0.0], "rotation":[0.0, 0.0, 0.0, 1.0], "scale":[1.0, 1.0, 1.0]},
                        "engine.navigation_mesh@1": {
                            "regions": {
                                region: {
                                    "vertices": [[-8.0, 0.0, -8.0], [-8.0, 0.0, 8.0], [8.0, 0.0, 8.0], [8.0, 0.0, -8.0]],
                                    "clearance": {"radius": 0.5, "height": 2.0}
                                }
                            },
                            "portals": {},
                            "links": {}
                        }
                    }
                },
                agent_a: {
                    "label": "Agent A",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation":[-4.0, 0.9, 0.0], "rotation":[0.0, 0.0, 0.0, 1.0], "scale":[0.8, 1.8, 0.8]},
                        "engine.rigid_body@1": kinematic_body,
                        "engine.collider@1": capsule_collider,
                        "engine.character_controller@1": controller,
                        "engine.character_motor@1": motor,
                        "engine.character_motion@1": motion,
                        "engine.navigation_agent@1": {
                            "mesh": mesh,
                            "destination": [4.0, 0.0, 0.0],
                            "speed": 3.5,
                            "arrival_radius": 0.3,
                            "projection_distance": 1.5,
                            "replan_interval": 10,
                            "blocked_ticks": 60,
                            "max_replans": 4,
                            "enabled": true,
                            "avoidance": {"neighbor_distance": 6.0, "horizon_seconds": 1.2, "margin": 0.15}
                        }
                    }
                },
                agent_b: {
                    "label": "Agent B",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation":[4.0, 0.9, 0.0], "rotation":[0.0, 0.0, 0.0, 1.0], "scale":[0.8, 1.8, 0.8]},
                        "engine.rigid_body@1": kinematic_body,
                        "engine.collider@1": capsule_collider,
                        "engine.character_controller@1": controller,
                        "engine.character_motor@1": motor,
                        "engine.character_motion@1": motion,
                        "engine.navigation_agent@1": {
                            "mesh": mesh,
                            "destination": [-4.0, 0.0, 0.0],
                            "speed": 3.5,
                            "arrival_radius": 0.3,
                            "projection_distance": 1.5,
                            "replan_interval": 10,
                            "blocked_ticks": 60,
                            "max_replans": 4,
                            "enabled": true,
                            "avoidance": {"neighbor_distance": 6.0, "horizon_seconds": 1.2, "margin": 0.15}
                        }
                    }
                }
            }
        });
        let scene = engine_model::Scene::from_json_with_registry(
            &scene_json.to_string(),
            builder.model_registry(),
        )
        .unwrap();
        let mut engine = builder.build(scene, 47).unwrap();

        for _ in 0..8 {
            engine.step(InputState::default()).unwrap();
        }
        let cp = engine.checkpoint().unwrap();
        let hash_at_8 = engine.state_hash().unwrap();

        let caps_warmup = FOLLOW3D_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.agent_ids.capacity(),
                s.mesh_ids.capacity(),
                s.bakes.capacity(),
                s.followers.capacity(),
                s.neighbors.capacity(),
                s.mesh_obstacles.capacity(),
            )
        });
        let complete_cap_warmup = COMPLETE3D_SCRATCH.with(|cell| cell.borrow().capacity());
        assert!(caps_warmup.3 <= MAX_NAV3D_SCRATCH_CAP);
        assert!(caps_warmup.4 <= MAX_NAV3D_SCRATCH_CAP);
        assert!(complete_cap_warmup <= MAX_NAV3D_SCRATCH_CAP);

        for _ in 0..24 {
            engine.step(InputState::default()).unwrap();
        }
        let hash_at_32 = engine.state_hash().unwrap();

        let caps_steady = FOLLOW3D_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.agent_ids.capacity(),
                s.mesh_ids.capacity(),
                s.bakes.capacity(),
                s.followers.capacity(),
                s.neighbors.capacity(),
                s.mesh_obstacles.capacity(),
            )
        });
        let complete_cap_steady = COMPLETE3D_SCRATCH.with(|cell| cell.borrow().capacity());
        assert_eq!(caps_warmup, caps_steady);
        assert_eq!(complete_cap_warmup, complete_cap_steady);

        // Both opposing agents must have sampled active 3D avoidance steering.
        let state_a = engine.world().get::<NavigationAgentState>(agent_a).unwrap();
        let state_b = engine.world().get::<NavigationAgentState>(agent_b).unwrap();
        assert!(
            state_a
                .sample
                .as_ref()
                .and_then(|s| s.steering.as_ref())
                .is_some()
        );
        assert!(
            state_b
                .sample
                .as_ref()
                .and_then(|s| s.steering.as_ref())
                .is_some()
        );

        engine.restore(cp).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_at_8);
        for _ in 0..24 {
            engine.step(InputState::default()).unwrap();
        }
        assert_eq!(engine.state_hash().unwrap(), hash_at_32);
    }

    #[test]
    fn spatial_hash_3d_neighbor_gathering_matches_bruteforce_bit_exact() {
        let mut neighbors = Vec::new();
        for i in 0..96usize {
            let x = (i % 12) as f32 * 2.1 - 11.0;
            let z = (i / 12) as f32 * 2.1 - 8.0;
            let y = if i % 5 == 0 { 2.5 } else { 0.0 };
            neighbors.push(NavigationNeighbor {
                entity: format!("99000000-0000-4000-8000-{i:012x}"),
                foot: [x, y, z],
                radius: 0.4,
                height: 1.8,
                velocity: [(i % 3) as f32 - 1.0, (i % 5) as f32 * 0.3 - 0.6],
            });
        }
        let mut grid = NeighborSpatialGrid3d::new();
        grid.build(&neighbors, 6.0);
        let mut found = Vec::new();
        for limit in [0.5_f32, 2.1, 4.2, 6.0, 25.0] {
            let settings = NavigationAvoidance {
                neighbor_distance: limit,
                horizon_seconds: 1.2,
                margin: 0.15,
            };
            for owner_idx in 0..neighbors.len() {
                let owner = &neighbors[owner_idx];
                grid.query_relevant_indices(&neighbors, owner_idx, &settings, &mut found);
                let expected: Vec<usize> = neighbors
                    .iter()
                    .enumerate()
                    .filter(|&(j, n)| {
                        j != owner_idx && avoidance::relevant_neighbor(owner, n, &settings)
                    })
                    .map(|(j, _)| j)
                    .collect();
                assert_eq!(
                    found, expected,
                    "3D spatial hash mismatch for owner_idx={owner_idx}, limit={limit}"
                );
            }
        }
    }
}
