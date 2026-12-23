//! Shared spatial query types, deterministic BVH construction, exclusion resolution,
//! and parallel batch runners for 2D and 3D physics adapters.
use crate::{EngineWorld, parallel};
use serde::{Deserialize, Serialize};

pub const MAX_QUERY_EXCLUSIONS: usize = 64;
pub const MAX_OVERLAP_RESULTS: usize = 256;
/// Minimum batch size before spatial queries fan out across the persistent worker pool.
pub const PARALLEL_QUERY_THRESHOLD: usize = 16;
pub const BVH_THRESHOLD: usize = 16;
pub const BVH_LEAF_MAX: usize = 4;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct QueryFilter {
    pub include_sensors: bool,
    pub memberships: u32,
    pub filter: u32,
    pub excluded_entities: Vec<String>,
}
impl Default for QueryFilter {
    fn default() -> Self {
        Self {
            include_sensors: false,
            memberships: u32::MAX,
            filter: u32::MAX,
            excluded_entities: vec![],
        }
    }
}

/// Stable UUID order, one result per body even when several compound parts
/// overlap. The caller can distinguish a truncated list from all matches.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OverlapResult {
    pub entity_ids: Vec<String>,
    pub total_matches: usize,
    pub truncated: bool,
}

#[doc(hidden)]
pub fn validate_exclusions(
    world: &EngineWorld,
    excluded: &[String],
    error: &str,
) -> Result<(), String> {
    if excluded.len() > MAX_QUERY_EXCLUSIONS || excluded.iter().any(|id| !world.contains(id)) {
        return Err(error.into());
    }
    Ok(())
}

/// Stack-stored resolved collider indices for up to [`MAX_QUERY_EXCLUSIONS`] exclusions.
#[doc(hidden)]
pub struct ResolvedExclusions {
    indices: [u32; MAX_QUERY_EXCLUSIONS],
    len: u8,
}

impl ResolvedExclusions {
    #[inline]
    pub fn resolve<'a>(
        count: usize,
        excluded_entities: &[String],
        id_at: impl Fn(usize) -> &'a str,
    ) -> Self {
        let mut out = Self {
            indices: [0; MAX_QUERY_EXCLUSIONS],
            len: 0,
        };
        if excluded_entities.is_empty() || count == 0 {
            return out;
        }
        let first_id = id_at(0);
        let last_id = id_at(count - 1);
        for ex in excluded_entities {
            let ex_str = ex.as_str();
            if ex_str < first_id || ex_str > last_id {
                continue;
            }
            let mut lo = 0usize;
            let mut hi = count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                match id_at(mid).cmp(ex_str) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => {
                        out.indices[out.len as usize] = mid as u32;
                        out.len += 1;
                        break;
                    }
                }
            }
        }
        out
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn contains(&self, entry_idx: u32) -> bool {
        let len = self.len as usize;
        let mut i = 0;
        while i < len {
            if self.indices[i] == entry_idx {
                return true;
            }
            i += 1;
        }
        false
    }
}

/// Generic deterministic AABB BVH node shared by 2D (`D=2`) and 3D (`D=3`) broadphases.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct BvhNode<const D: usize> {
    pub mins: [f32; D],
    pub maxs: [f32; D],
    /// When `count > 0`, leaf covering `order[first..first + count]`.
    /// When `count == 0`, internal node with children `first` and `first + 1`.
    pub first: u32,
    pub count: u32,
}

/// Build a deterministic median-split AABB BVH with canonical index tie-breaking.
#[doc(hidden)]
pub fn build_bvh<const D: usize>(aabbs: &[([f32; D], [f32; D])]) -> (Vec<BvhNode<D>>, Vec<u32>) {
    let n = aabbs.len();
    if n < BVH_THRESHOLD {
        return (Vec::new(), Vec::new());
    }
    let mut order: Vec<u32> = (0..n as u32).collect();
    let centroids: Vec<[f32; D]> = aabbs
        .iter()
        .map(|(mins, maxs)| std::array::from_fn(|a| (mins[a] + maxs[a]) * 0.5))
        .collect();
    let mut nodes = Vec::with_capacity((n / 2).max(1) * 2);
    nodes.push(BvhNode {
        mins: aabbs[0].0,
        maxs: aabbs[0].1,
        first: 0,
        count: n as u32,
    });
    build_node(0, 0, n, aabbs, &centroids, &mut order, &mut nodes);
    (nodes, order)
}

fn build_node<const D: usize>(
    node_idx: usize,
    start: usize,
    end: usize,
    aabbs: &[([f32; D], [f32; D])],
    centroids: &[[f32; D]],
    order: &mut [u32],
    nodes: &mut Vec<BvhNode<D>>,
) {
    let first_idx = order[start] as usize;
    let (mut mins, mut maxs) = aabbs[first_idx];
    let mut cmin = centroids[first_idx];
    let mut cmax = cmin;
    for &idx in &order[start + 1..end] {
        let (emins, emaxs) = aabbs[idx as usize];
        let c = centroids[idx as usize];
        for axis in 0..D {
            if emins[axis] < mins[axis] {
                mins[axis] = emins[axis];
            }
            if emaxs[axis] > maxs[axis] {
                maxs[axis] = emaxs[axis];
            }
            if c[axis] < cmin[axis] {
                cmin[axis] = c[axis];
            }
            if c[axis] > cmax[axis] {
                cmax[axis] = c[axis];
            }
        }
    }
    let count = end - start;
    if count <= BVH_LEAF_MAX {
        order[start..end].sort_unstable();
        nodes[node_idx] = BvhNode {
            mins,
            maxs,
            first: start as u32,
            count: count as u32,
        };
        return;
    }
    let mut axis = 0usize;
    let mut best_extent = cmax[0] - cmin[0];
    for a in 1..D {
        let extent = cmax[a] - cmin[a];
        if extent > best_extent {
            best_extent = extent;
            axis = a;
        }
    }
    let mid = count / 2;
    order[start..end].select_nth_unstable_by(mid, |&a, &b| {
        centroids[a as usize][axis]
            .total_cmp(&centroids[b as usize][axis])
            .then_with(|| a.cmp(&b))
    });
    let left_idx = nodes.len();
    let placeholder = BvhNode {
        mins,
        maxs,
        first: 0,
        count: 0,
    };
    nodes.push(placeholder);
    nodes.push(placeholder);
    nodes[node_idx] = BvhNode {
        mins,
        maxs,
        first: left_idx as u32,
        count: 0,
    };
    build_node(left_idx, start, start + mid, aabbs, centroids, order, nodes);
    build_node(
        left_idx + 1,
        start + mid,
        end,
        aabbs,
        centroids,
        order,
        nodes,
    );
}

/// Deterministic batch spatial query runner with sequential/parallel parity and
/// exact first-error ordering across 2D and 3D query scenes.
#[doc(hidden)]
pub fn run_query_batch<Req, Res>(
    world: &EngineWorld,
    requests: &[Req],
    exclusions_of: impl Fn(&Req) -> &[String],
    exclusion_err: &str,
    eval: impl Fn(&Req) -> Result<Res, String> + Sync,
) -> Result<Vec<Res>, String>
where
    Req: Sync,
    Res: Send,
{
    for query in requests {
        validate_exclusions(world, exclusions_of(query), exclusion_err)?;
    }
    if requests.len() < PARALLEL_QUERY_THRESHOLD {
        return requests.iter().map(eval).collect();
    }
    let min_chunk = (requests.len() / parallel::worker_count()).max(4);
    parallel::try_map_indexed(requests.len(), min_chunk, |i| eval(&requests[i]))
}

/// Callbacks for [`traverse_bvh_ordered`].
#[doc(hidden)]
pub struct BvhOrderedVisitor<M, T, F, B, P, V> {
    pub node_meta: M,
    pub node_tmin: T,
    pub node_filter: F,
    pub best_toi: B,
    pub stop_after_leaf: P,
    pub visit_entry: V,
}

/// Ordered nearest-child-first BVH traversal with dynamic `best_toi` pruning.
#[doc(hidden)]
#[inline]
pub fn traverse_bvh_ordered<N, S, E, M, T, F, B, P, V>(
    nodes: &[N],
    order: &[u32],
    state: &mut S,
    mut visitor: BvhOrderedVisitor<M, T, F, B, P, V>,
) -> Result<(), E>
where
    M: Fn(&N) -> (u32, u32),
    T: FnMut(&N, f32) -> Option<f32>,
    F: FnMut(&N, &S) -> bool,
    B: FnMut(&S) -> f32,
    P: FnMut(&S) -> bool,
    V: FnMut(u32, &mut S) -> Result<(), E>,
{
    let mut stack = [(0u32, 0.0f32); 64];
    let mut sp = 0usize;
    if let Some(root_t) = (visitor.node_tmin)(&nodes[0], (visitor.best_toi)(state)) {
        stack[sp] = (0, root_t);
        sp += 1;
    }
    while sp > 0 {
        sp -= 1;
        let (node_idx, tmin) = stack[sp];
        if tmin > (visitor.best_toi)(state) {
            continue;
        }
        let node = &nodes[node_idx as usize];
        if !(visitor.node_filter)(node, state) {
            continue;
        }
        let (first, count) = (visitor.node_meta)(node);
        if count > 0 {
            let start = first as usize;
            let end = start + count as usize;
            for &entry_idx in &order[start..end] {
                (visitor.visit_entry)(entry_idx, state)?;
            }
            if (visitor.stop_after_leaf)(state) {
                break;
            }
        } else {
            let left = first;
            let right = left + 1;
            let cur_toi = (visitor.best_toi)(state);
            let lt = (visitor.node_tmin)(&nodes[left as usize], cur_toi);
            let rt = (visitor.node_tmin)(&nodes[right as usize], cur_toi);
            match (lt, rt) {
                (Some(lt), Some(rt)) => {
                    if lt <= rt {
                        stack[sp] = (right, rt);
                        stack[sp + 1] = (left, lt);
                    } else {
                        stack[sp] = (left, lt);
                        stack[sp + 1] = (right, rt);
                    }
                    sp += 2;
                }
                (Some(lt), None) => {
                    stack[sp] = (left, lt);
                    sp += 1;
                }
                (None, Some(rt)) => {
                    stack[sp] = (right, rt);
                    sp += 1;
                }
                (None, None) => {}
            }
        }
    }
    Ok(())
}

/// Nearest-child-first boolean BVH traversal returning `true` on the first matching entry.
#[doc(hidden)]
#[inline]
pub fn traverse_bvh_any<N>(
    nodes: &[N],
    order: &[u32],
    node_meta: impl Fn(&N) -> (u32, u32),
    mut node_tmin: impl FnMut(&N) -> Option<f32>,
    mut hits_entry: impl FnMut(u32) -> bool,
) -> bool {
    let mut stack = [0u32; 64];
    let mut sp = 0usize;
    if node_tmin(&nodes[0]).is_some() {
        stack[sp] = 0;
        sp += 1;
    }
    while sp > 0 {
        sp -= 1;
        let node = &nodes[stack[sp] as usize];
        let (first, count) = node_meta(node);
        if count > 0 {
            let start = first as usize;
            let end = start + count as usize;
            for &entry_idx in &order[start..end] {
                if hits_entry(entry_idx) {
                    return true;
                }
            }
        } else {
            let left = first;
            let right = left + 1;
            let lt = node_tmin(&nodes[left as usize]);
            let rt = node_tmin(&nodes[right as usize]);
            match (lt, rt) {
                (Some(lt), Some(rt)) => {
                    if lt <= rt {
                        stack[sp] = right;
                        stack[sp + 1] = left;
                    } else {
                        stack[sp] = left;
                        stack[sp + 1] = right;
                    }
                    sp += 2;
                }
                (Some(_), None) => {
                    stack[sp] = left;
                    sp += 1;
                }
                (None, Some(_)) => {
                    stack[sp] = right;
                    sp += 1;
                }
                (None, None) => {}
            }
        }
    }
    false
}

/// Depth-first overlap BVH traversal visiting every entry in overlapping leaves.
#[doc(hidden)]
#[inline]
pub fn traverse_bvh_overlap<N, E>(
    nodes: &[N],
    order: &[u32],
    node_meta: impl Fn(&N) -> (u32, u32),
    mut node_overlaps: impl FnMut(&N) -> bool,
    mut visit_entry: impl FnMut(u32) -> Result<(), E>,
) -> Result<(), E> {
    let mut stack = [0u32; 64];
    let mut sp = 0usize;
    if node_overlaps(&nodes[0]) {
        stack[sp] = 0;
        sp += 1;
    }
    while sp > 0 {
        sp -= 1;
        let node = &nodes[stack[sp] as usize];
        let (first, count) = node_meta(node);
        if count > 0 {
            let start = first as usize;
            let end = start + count as usize;
            for &entry_idx in &order[start..end] {
                visit_entry(entry_idx)?;
            }
        } else {
            let left = first;
            let right = left + 1;
            if node_overlaps(&nodes[right as usize]) {
                stack[sp] = right;
                sp += 1;
            }
            if node_overlaps(&nodes[left as usize]) {
                stack[sp] = left;
                sp += 1;
            }
        }
    }
    Ok(())
}
