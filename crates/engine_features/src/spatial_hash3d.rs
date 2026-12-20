//! Deterministic, allocation-reusable 3D spatial hash grid for high-throughput
//! 3D gameplay queries (thousands of entities/projectiles/triggers) without ECS
//! or Rapier3D rigid-body overhead.
//!
//! All query methods take `&self`, use deterministic IEEE-754 floor math and
//! `libm::sqrt`, and return deterministically sorted `u32` IDs with 100%
//! bit-exact parity across multi-threaded native and single-threaded `wasm32`.

const EMPTY_BUCKET: u32 = u32::MAX;
const MIN_BUCKETS: usize = 64;
const MAX_BUCKETS: usize = 16_384;
const DEFAULT_CELL_SIZE: f32 = 1.0;
const MIN_CELL_SIZE: f32 = 1e-3;
const MAX_CELL_SPAN_3D: i64 = 32;
const MAX_ENTRY_CELLS_3D: i64 = 4_096;
const MAX_QUERY_CELLS_3D: i64 = 16_384;
const PARALLEL_BATCH_THRESHOLD: usize = 16;
const PARALLEL_BATCH_INTO_THRESHOLD: usize = 64;

#[derive(Clone, Copy, Debug)]
struct SpatialEntry3d {
    id: u32,
    pos: [f32; 3],
    radius: f32,
}

#[derive(Clone, Copy, Debug)]
struct GridNode3d {
    cell_x: i32,
    cell_y: i32,
    cell_z: i32,
    entry: SpatialEntry3d,
    next: u32,
}

/// Pure, deterministic 3D spatial hash grid with reusable storage and
/// parallel batch queries via [`crate::parallel`].
///
/// Typical per-tick usage:
/// 1. `grid.clear()` (retains allocated capacity — zero per-tick heap churn)
/// 2. `grid.insert(id, pos, radius)` for each active 3D entity/projectile
/// 3. `grid.query_sphere(...)` / `grid.query_aabb(...)` / `grid.query_nearest(...)`
///    or parallel `grid.query_spheres_batch(...)` / `grid.query_nearest_batch(...)`.
#[derive(Clone, Debug)]
pub struct SpatialHash3d {
    cell_size: f32,
    inv_cell_size: f32,
    entries: Vec<SpatialEntry3d>,
    /// L1-friendly direct-mapped cell bucket heads (`u32::MAX` = empty).
    buckets: Vec<u32>,
    nodes: Vec<GridNode3d>,
}

impl SpatialHash3d {
    /// Create a 3D spatial hash grid with the given cell size.
    /// Non-finite or non-positive values safely fall back to `1.0`; very small
    /// positive values clamp to `1e-3`.
    pub fn new(cell_size: f32) -> Self {
        Self::with_capacity(cell_size, 0)
    }

    /// Strictly validated constructor matching [`crate::SpatialHash2d::new`].
    pub fn try_new(cell_size: f32) -> Result<Self, String> {
        if !cell_size.is_finite() || cell_size <= 0.0 {
            return Err("SpatialHash3d cell_size must be finite and positive".into());
        }
        Ok(Self::with_capacity(cell_size, 0))
    }

    /// Create a 3D spatial hash grid pre-sized for `capacity` entries.
    pub fn with_capacity(cell_size: f32, capacity: usize) -> Self {
        let cell_size = if !cell_size.is_finite() || cell_size <= 0.0 {
            DEFAULT_CELL_SIZE
        } else {
            cell_size.max(MIN_CELL_SIZE)
        };
        let bucket_count = (capacity / 2).clamp(MIN_BUCKETS, 8_192).next_power_of_two();
        Self {
            cell_size,
            inv_cell_size: 1.0 / cell_size,
            entries: Vec::with_capacity(capacity),
            buckets: vec![EMPTY_BUCKET; bucket_count],
            nodes: Vec::with_capacity(capacity),
        }
    }

    #[inline]
    pub fn cell_size(&self) -> f32 {
        self.cell_size
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Remove all entries while preserving allocated buffers for the next tick.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.nodes.clear();
        self.buckets.fill(EMPTY_BUCKET);
    }

    /// Bulk-rebuild the 3D spatial grid from `(id, pos, radius)` tuples, reusing all
    /// allocated storage across ticks and matching `clear()` + `insert()` bit-for-bit.
    /// Returns the number of accepted entries.
    pub fn rebuild(&mut self, entries: &[(u32, [f32; 3], f32)]) -> usize {
        let desired_buckets = (entries.len() / 2)
            .clamp(MIN_BUCKETS, MAX_BUCKETS)
            .next_power_of_two();
        if self.buckets.len() < desired_buckets {
            self.buckets.resize(desired_buckets, EMPTY_BUCKET);
        }
        self.clear();
        if self.entries.capacity() < entries.len() {
            self.entries.reserve(entries.len() - self.entries.len());
        }
        if self.nodes.capacity() < entries.len() {
            self.nodes.reserve(entries.len() - self.nodes.len());
        }
        let mut inserted = 0usize;
        for &(id, pos, radius) in entries {
            if self.insert(id, pos, radius) {
                inserted += 1;
            }
        }
        inserted
    }

    /// Insert a 3D sphere entry `(id, pos, radius)`.
    ///
    /// Returns `false` (leaving the grid unchanged) when coordinates or radius
    /// are non-finite, `radius < 0.0`, capacity is exhausted, or the entry's
    /// cell span exceeds bounded safety limits (`32` cells/axis, `4096` cells total).
    #[inline]
    pub fn insert(&mut self, id: u32, pos: [f32; 3], radius: f32) -> bool {
        if !pos.iter().all(|v| v.is_finite()) || !radius.is_finite() || radius < 0.0 {
            return false;
        }
        if self.entries.len() >= u32::MAX as usize {
            return false;
        }
        let min_cx = self.cell_coord(pos[0] - radius);
        let max_cx = self.cell_coord(pos[0] + radius);
        let min_cy = self.cell_coord(pos[1] - radius);
        let max_cy = self.cell_coord(pos[1] + radius);
        let min_cz = self.cell_coord(pos[2] - radius);
        let max_cz = self.cell_coord(pos[2] + radius);

        let entry = SpatialEntry3d { id, pos, radius };
        if min_cx == max_cx && min_cy == max_cy && min_cz == max_cz {
            if self.nodes.len() >= u32::MAX as usize {
                return false;
            }
            self.entries.push(entry);
            if self.nodes.len() >= self.buckets.len() * 4 && self.buckets.len() < MAX_BUCKETS {
                self.rehash((self.buckets.len() * 2).min(MAX_BUCKETS));
            }
            let mask = self.buckets.len() - 1;
            let bucket = cell_hash_3d(min_cx, min_cy, min_cz) & mask;
            let node_idx = self.nodes.len() as u32;
            let next = self.buckets[bucket];
            self.nodes.push(GridNode3d {
                cell_x: min_cx,
                cell_y: min_cy,
                cell_z: min_cz,
                entry,
                next,
            });
            self.buckets[bucket] = node_idx;
            return true;
        }

        let span_x = i64::from(max_cx) - i64::from(min_cx) + 1;
        let span_y = i64::from(max_cy) - i64::from(min_cy) + 1;
        let span_z = i64::from(max_cz) - i64::from(min_cz) + 1;
        if span_x > MAX_CELL_SPAN_3D || span_y > MAX_CELL_SPAN_3D || span_z > MAX_CELL_SPAN_3D {
            return false;
        }
        let Some(total_cells) = span_x
            .checked_mul(span_y)
            .and_then(|v| v.checked_mul(span_z))
        else {
            return false;
        };
        if total_cells > MAX_ENTRY_CELLS_3D {
            return false;
        }
        let added = total_cells as usize;
        if self.nodes.len().saturating_add(added) >= u32::MAX as usize {
            return false;
        }

        self.entries.push(entry);
        if self.nodes.len().saturating_add(added) >= self.buckets.len() * 4
            && self.buckets.len() < MAX_BUCKETS
        {
            self.rehash((self.buckets.len() * 2).min(MAX_BUCKETS));
        }
        let mask = self.buckets.len() - 1;
        for cz in min_cz..=max_cz {
            for cy in min_cy..=max_cy {
                for cx in min_cx..=max_cx {
                    let bucket = cell_hash_3d(cx, cy, cz) & mask;
                    let node_idx = self.nodes.len() as u32;
                    let next = self.buckets[bucket];
                    self.nodes.push(GridNode3d {
                        cell_x: cx,
                        cell_y: cy,
                        cell_z: cz,
                        entry,
                        next,
                    });
                    self.buckets[bucket] = node_idx;
                }
            }
        }
        true
    }

    /// Return all entry IDs whose sphere `(entry.pos, entry.radius)` intersects
    /// the query sphere `(center, radius)`, sorted ascending and deduplicated.
    pub fn query_sphere(&self, center: [f32; 3], radius: f32) -> Vec<u32> {
        let mut out = Vec::new();
        self.query_sphere_into(center, radius, &mut out);
        out
    }

    /// Reusable-buffer variant of [`Self::query_sphere`].
    pub fn query_sphere_into(&self, center: [f32; 3], radius: f32, out: &mut Vec<u32>) {
        out.clear();
        if self.entries.is_empty()
            || !center.iter().all(|v| v.is_finite())
            || !radius.is_finite()
            || radius < 0.0
        {
            return;
        }
        let qx = f64::from(center[0]);
        let qy = f64::from(center[1]);
        let qz = f64::from(center[2]);
        let qr = f64::from(radius);

        let min_cx = self.cell_coord(center[0] - radius);
        let max_cx = self.cell_coord(center[0] + radius);
        let min_cy = self.cell_coord(center[1] - radius);
        let max_cy = self.cell_coord(center[1] + radius);
        let min_cz = self.cell_coord(center[2] - radius);
        let max_cz = self.cell_coord(center[2] + radius);

        let cell_volume = cell_box_volume(min_cx, max_cx, min_cy, max_cy, min_cz, max_cz);
        if cell_volume.is_none_or(|vol| vol > MAX_QUERY_CELLS_3D) {
            for &entry in &self.entries {
                if sphere_intersects(entry, qx, qy, qz, qr) {
                    out.push(entry.id);
                }
            }
        } else {
            let mask = self.buckets.len() - 1;
            for cz in min_cz..=max_cz {
                for cy in min_cy..=max_cy {
                    for cx in min_cx..=max_cx {
                        let mut node_idx = self.buckets[cell_hash_3d(cx, cy, cz) & mask];
                        while node_idx != EMPTY_BUCKET {
                            let node = self.nodes[node_idx as usize];
                            if node.cell_x == cx
                                && node.cell_y == cy
                                && node.cell_z == cz
                                && sphere_intersects(node.entry, qx, qy, qz, qr)
                            {
                                out.push(node.entry.id);
                            }
                            node_idx = node.next;
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Return all entry IDs overlapping the 3D sphere `(center, radius)` (alias for
    /// [`Self::query_sphere`], mirroring [`crate::SpatialHash2d`]).
    #[inline]
    pub fn query_radius(&self, center: [f32; 3], radius: f32) -> Vec<u32> {
        self.query_sphere(center, radius)
    }

    /// Reusable-buffer alias for [`Self::query_sphere_into`], mirroring
    /// [`crate::SpatialHash2d::query_radius_into`].
    #[inline]
    pub fn query_radius_into(&self, center: [f32; 3], radius: f32, out: &mut Vec<u32>) {
        self.query_sphere_into(center, radius, out);
    }

    /// Return all entry IDs whose sphere intersects the axis-aligned box
    /// `[min, max]` (exact closest-point sphere-vs-AABB test), sorted ascending
    /// and deduplicated.
    pub fn query_aabb(&self, min: [f32; 3], max: [f32; 3]) -> Vec<u32> {
        let mut out = Vec::new();
        self.query_aabb_into(min, max, &mut out);
        out
    }

    /// Reusable-buffer variant of [`Self::query_aabb`].
    pub fn query_aabb_into(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<u32>) {
        out.clear();
        if self.entries.is_empty()
            || !min.iter().all(|v| v.is_finite())
            || !max.iter().all(|v| v.is_finite())
            || min[0] > max[0]
            || min[1] > max[1]
            || min[2] > max[2]
        {
            return;
        }
        let min_d = [f64::from(min[0]), f64::from(min[1]), f64::from(min[2])];
        let max_d = [f64::from(max[0]), f64::from(max[1]), f64::from(max[2])];

        let min_cx = self.cell_coord(min[0]);
        let max_cx = self.cell_coord(max[0]);
        let min_cy = self.cell_coord(min[1]);
        let max_cy = self.cell_coord(max[1]);
        let min_cz = self.cell_coord(min[2]);
        let max_cz = self.cell_coord(max[2]);

        let cell_volume = cell_box_volume(min_cx, max_cx, min_cy, max_cy, min_cz, max_cz);
        if cell_volume.is_none_or(|vol| vol > MAX_QUERY_CELLS_3D) {
            for &entry in &self.entries {
                if sphere_intersects_aabb(entry, min_d, max_d) {
                    out.push(entry.id);
                }
            }
        } else {
            let mask = self.buckets.len() - 1;
            for cz in min_cz..=max_cz {
                for cy in min_cy..=max_cy {
                    for cx in min_cx..=max_cx {
                        let mut node_idx = self.buckets[cell_hash_3d(cx, cy, cz) & mask];
                        while node_idx != EMPTY_BUCKET {
                            let node = self.nodes[node_idx as usize];
                            if node.cell_x == cx
                                && node.cell_y == cy
                                && node.cell_z == cz
                                && sphere_intersects_aabb(node.entry, min_d, max_d)
                            {
                                out.push(node.entry.id);
                            }
                            node_idx = node.next;
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Return the nearest entry `(id, distance)` whose sphere overlaps
    /// `(center, max_radius)`, ordered by center-to-center distance with
    /// deterministic lowest-`id` tie-breaking.
    pub fn query_nearest(&self, center: [f32; 3], max_radius: f32) -> Option<(u32, f32)> {
        if self.entries.is_empty()
            || !center.iter().all(|v| v.is_finite())
            || !max_radius.is_finite()
            || max_radius < 0.0
        {
            return None;
        }
        let qx = f64::from(center[0]);
        let qy = f64::from(center[1]);
        let qz = f64::from(center[2]);
        let qr = f64::from(max_radius);

        let min_cx = self.cell_coord(center[0] - max_radius);
        let max_cx = self.cell_coord(center[0] + max_radius);
        let min_cy = self.cell_coord(center[1] - max_radius);
        let max_cy = self.cell_coord(center[1] + max_radius);
        let min_cz = self.cell_coord(center[2] - max_radius);
        let max_cz = self.cell_coord(center[2] + max_radius);

        let mut best: Option<(f64, u32)> = None;
        let mut consider = |entry: SpatialEntry3d| {
            let dx = f64::from(entry.pos[0]) - qx;
            let dy = f64::from(entry.pos[1]) - qy;
            let dz = f64::from(entry.pos[2]) - qz;
            let dist_sq = dx * dx + dy * dy + dz * dz;
            let limit = qr + f64::from(entry.radius);
            if dist_sq <= limit * limit {
                let better = match best {
                    None => true,
                    Some((best_sq, best_id)) => match dist_sq.total_cmp(&best_sq) {
                        std::cmp::Ordering::Less => true,
                        std::cmp::Ordering::Equal => entry.id < best_id,
                        std::cmp::Ordering::Greater => false,
                    },
                };
                if better {
                    best = Some((dist_sq, entry.id));
                }
            }
        };

        let cell_volume = cell_box_volume(min_cx, max_cx, min_cy, max_cy, min_cz, max_cz);
        if cell_volume.is_none_or(|vol| vol > MAX_QUERY_CELLS_3D) {
            for &entry in &self.entries {
                consider(entry);
            }
        } else {
            let mask = self.buckets.len() - 1;
            for cz in min_cz..=max_cz {
                for cy in min_cy..=max_cy {
                    for cx in min_cx..=max_cx {
                        let mut node_idx = self.buckets[cell_hash_3d(cx, cy, cz) & mask];
                        while node_idx != EMPTY_BUCKET {
                            let node = self.nodes[node_idx as usize];
                            if node.cell_x == cx && node.cell_y == cy && node.cell_z == cz {
                                consider(node.entry);
                            }
                            node_idx = node.next;
                        }
                    }
                }
            }
        }
        best.map(|(dist_sq, id)| (id, libm::sqrt(dist_sq) as f32))
    }

    /// Execute a batch of `(center, radius)` sphere queries in parallel on native
    /// targets when `queries.len() >= 16`. Output is bit-exact identical to
    /// calling [`Self::query_sphere`] sequentially.
    pub fn query_spheres_batch(&self, queries: &[([f32; 3], f32)]) -> Vec<Vec<u32>> {
        let mut out = vec![Vec::new(); queries.len()];
        if queries.len() < PARALLEL_BATCH_THRESHOLD {
            for (&(center, radius), dst) in queries.iter().zip(out.iter_mut()) {
                self.query_sphere_into(center, radius, dst);
            }
            return out;
        }
        crate::parallel::for_each_chunk_mut(&mut out, 4, |start, chunk| {
            for (offset, dst) in chunk.iter_mut().enumerate() {
                let (center, radius) = queries[start + offset];
                self.query_sphere_into(center, radius, dst);
            }
        });
        out
    }

    fn query_radius_batch_into_impl(
        &self,
        queries: &[([f32; 3], f32)],
        out: &mut Vec<Vec<u32>>,
        allow_parallel: bool,
    ) {
        if out.len() < queries.len() {
            out.resize_with(queries.len(), Vec::new);
        } else {
            out.truncate(queries.len());
        }
        if allow_parallel
            && queries.len() >= PARALLEL_BATCH_INTO_THRESHOLD
            && crate::parallel::worker_count() > 1
        {
            crate::parallel::for_each_chunk_mut(out.as_mut_slice(), 4, |start, chunk| {
                for (offset, dst) in chunk.iter_mut().enumerate() {
                    let (center, radius) = queries[start + offset];
                    self.query_sphere_into(center, radius, dst);
                }
            });
        } else {
            for (&(center, radius), dst) in queries.iter().zip(out.iter_mut()) {
                self.query_sphere_into(center, radius, dst);
            }
        }
    }

    /// Execute a batch of `(center, radius)` 3D sphere queries into a reusable
    /// `Vec<Vec<u32>>`, reusing both outer and inner slot capacities across frames.
    /// Runs in parallel on native targets when `queries.len() >= 64` with 100%
    /// bit-exact parity across native and `wasm32`.
    pub fn query_radius_batch_into(&self, queries: &[([f32; 3], f32)], out: &mut Vec<Vec<u32>>) {
        self.query_radius_batch_into_impl(queries, out, true);
    }

    fn query_aabb_batch_into_impl(
        &self,
        queries: &[([f32; 3], [f32; 3])],
        out: &mut Vec<Vec<u32>>,
        allow_parallel: bool,
    ) {
        if out.len() < queries.len() {
            out.resize_with(queries.len(), Vec::new);
        } else {
            out.truncate(queries.len());
        }
        if allow_parallel
            && queries.len() >= PARALLEL_BATCH_INTO_THRESHOLD
            && crate::parallel::worker_count() > 1
        {
            crate::parallel::for_each_chunk_mut(out.as_mut_slice(), 4, |start, chunk| {
                for (offset, dst) in chunk.iter_mut().enumerate() {
                    let (min, max) = queries[start + offset];
                    self.query_aabb_into(min, max, dst);
                }
            });
        } else {
            for (&(min, max), dst) in queries.iter().zip(out.iter_mut()) {
                self.query_aabb_into(min, max, dst);
            }
        }
    }

    /// Execute a batch of `(min, max)` 3D AABB queries into a reusable `Vec<Vec<u32>>`,
    /// reusing both outer and inner slot capacities across frames. Runs in parallel on
    /// native targets when `queries.len() >= 64` with 100% bit-exact parity.
    pub fn query_aabb_batch_into(&self, queries: &[([f32; 3], [f32; 3])], out: &mut Vec<Vec<u32>>) {
        self.query_aabb_batch_into_impl(queries, out, true);
    }

    /// Execute a batch of `(min, max)` 3D AABB queries, running in parallel on native
    /// targets when `queries.len() >= 64`. Results are bit-exact identical to calling
    /// [`Self::query_aabb`] sequentially.
    pub fn query_aabb_batch(&self, queries: &[([f32; 3], [f32; 3])]) -> Vec<Vec<u32>> {
        let mut out = Vec::with_capacity(queries.len());
        self.query_aabb_batch_into(queries, &mut out);
        out
    }

    /// Reusable-buffer variant of [`Self::query_nearest_batch`].
    pub fn query_nearest_batch_into(
        &self,
        queries: &[([f32; 3], f32)],
        out: &mut Vec<Option<(u32, f32)>>,
    ) {
        out.resize(queries.len(), None);
        if queries.len() < PARALLEL_BATCH_THRESHOLD || crate::parallel::worker_count() <= 1 {
            for (&(center, radius), dst) in queries.iter().zip(out.iter_mut()) {
                *dst = self.query_nearest(center, radius);
            }
            return;
        }
        crate::parallel::for_each_chunk_mut(out.as_mut_slice(), 4, |start, chunk| {
            for (offset, dst) in chunk.iter_mut().enumerate() {
                let (center, radius) = queries[start + offset];
                *dst = self.query_nearest(center, radius);
            }
        });
    }

    /// Execute a batch of `(center, max_radius)` nearest-entry queries in parallel
    /// on native targets when `queries.len() >= 16`. Output and tie-breaking are
    /// bit-exact identical to calling [`Self::query_nearest`] sequentially.
    pub fn query_nearest_batch(&self, queries: &[([f32; 3], f32)]) -> Vec<Option<(u32, f32)>> {
        let mut out = Vec::with_capacity(queries.len());
        self.query_nearest_batch_into(queries, &mut out);
        out
    }

    #[inline(always)]
    fn cell_coord(&self, value: f32) -> i32 {
        let scaled = (value * self.inv_cell_size).floor();
        scaled.clamp((i32::MIN + 1) as f32, (i32::MAX - 1) as f32) as i32
    }

    fn rehash(&mut self, new_bucket_count: usize) {
        self.buckets.resize(new_bucket_count, EMPTY_BUCKET);
        self.buckets.fill(EMPTY_BUCKET);
        let mask = new_bucket_count - 1;
        for (idx, node) in self.nodes.iter_mut().enumerate() {
            let bucket = cell_hash_3d(node.cell_x, node.cell_y, node.cell_z) & mask;
            node.next = self.buckets[bucket];
            self.buckets[bucket] = idx as u32;
        }
    }
}

#[inline]
fn sphere_intersects(entry: SpatialEntry3d, qx: f64, qy: f64, qz: f64, qr: f64) -> bool {
    let dx = f64::from(entry.pos[0]) - qx;
    let dy = f64::from(entry.pos[1]) - qy;
    let dz = f64::from(entry.pos[2]) - qz;
    let limit = qr + f64::from(entry.radius);
    dx * dx + dy * dy + dz * dz <= limit * limit
}

#[inline]
fn sphere_intersects_aabb(entry: SpatialEntry3d, min: [f64; 3], max: [f64; 3]) -> bool {
    let ex = f64::from(entry.pos[0]);
    let ey = f64::from(entry.pos[1]);
    let ez = f64::from(entry.pos[2]);
    let cx = ex.clamp(min[0], max[0]);
    let cy = ey.clamp(min[1], max[1]);
    let cz = ez.clamp(min[2], max[2]);
    let dx = ex - cx;
    let dy = ey - cy;
    let dz = ez - cz;
    let r = f64::from(entry.radius);
    dx * dx + dy * dy + dz * dz <= r * r
}

#[inline]
fn cell_box_volume(
    min_cx: i32,
    max_cx: i32,
    min_cy: i32,
    max_cy: i32,
    min_cz: i32,
    max_cz: i32,
) -> Option<i64> {
    let sx = i64::from(max_cx) - i64::from(min_cx) + 1;
    let sy = i64::from(max_cy) - i64::from(min_cy) + 1;
    let sz = i64::from(max_cz) - i64::from(min_cz) + 1;
    sx.checked_mul(sy)?.checked_mul(sz)
}

#[inline]
fn cell_hash_3d(cx: i32, cy: i32, cz: i32) -> usize {
    let h = (cx as u32).wrapping_mul(73_856_093)
        ^ (cy as u32).wrapping_mul(19_349_663)
        ^ (cz as u32).wrapping_mul(83_492_791);
    let mixed = (h ^ (h >> 16)).wrapping_mul(0x7feb_352d);
    (mixed ^ (mixed >> 15)) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_hash3d_validates_cell_size_and_rejects_invalid_entries() {
        assert_eq!(SpatialHash3d::new(0.0).cell_size(), DEFAULT_CELL_SIZE);
        assert_eq!(SpatialHash3d::new(-4.0).cell_size(), DEFAULT_CELL_SIZE);
        assert_eq!(SpatialHash3d::new(f32::NAN).cell_size(), DEFAULT_CELL_SIZE);
        assert_eq!(
            SpatialHash3d::new(f32::INFINITY).cell_size(),
            DEFAULT_CELL_SIZE
        );
        assert!(SpatialHash3d::try_new(0.0).is_err());
        assert!(SpatialHash3d::try_new(-1.0).is_err());
        assert!(SpatialHash3d::try_new(f32::NAN).is_err());

        let mut grid = SpatialHash3d::new(2.0);
        assert!(grid.is_empty());
        assert!(!grid.insert(1, [f32::NAN, 0.0, 0.0], 1.0));
        assert!(!grid.insert(2, [0.0, f32::INFINITY, 0.0], 1.0));
        assert!(!grid.insert(3, [0.0, 0.0, 0.0], -0.1));
        assert!(!grid.insert(4, [0.0, 0.0, 0.0], f32::NAN));
        // Oversized cell span (> 32 cells/axis) rejected cleanly without OOM.
        assert!(!grid.insert(5, [0.0, 0.0, 0.0], 500.0));
        assert!(grid.is_empty());

        assert!(grid.insert(10, [1.0, -2.0, 3.0], 0.5));
        assert_eq!(grid.len(), 1);
        assert!(!grid.is_empty());
        grid.clear();
        assert!(grid.is_empty());
        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn spatial_hash3d_cross_cell_dedup_exact_boundaries_and_nearest_tie_break() {
        let mut grid = SpatialHash3d::new(2.0);
        // Multi-cell sphere straddling negative & positive coordinates across all 3 axes.
        assert!(grid.insert(20, [-0.5, -0.5, -0.5], 2.0));
        // Equidistant pair at distance 5.0 from origin (3,4,0) and (0,3,4).
        assert!(grid.insert(9, [3.0, 4.0, 0.0], 0.0));
        assert!(grid.insert(4, [0.0, 3.0, 4.0], 0.0));
        // Entry just outside sphere radius 5.0 (distance 5.01).
        assert!(grid.insert(15, [5.01, 0.0, 0.0], 0.0));
        // Entry whose sphere touches AABB [10,10,10]..[12,12,12] on the corner at exact radius sqrt(3).
        assert!(grid.insert(30, [9.0, 9.0, 9.0], 1.732_051));
        // Entry whose AABB overlaps [10,10,10]..[12,12,12], but sphere does NOT (corner dist sqrt(3) > 1.5).
        assert!(grid.insert(31, [9.0, 9.0, 9.0], 1.5));

        // Multi-cell sphere (20) appears only once, sorted ascending.
        let hits = grid.query_sphere([0.0, 0.0, 0.0], 5.0);
        assert_eq!(hits, vec![4, 9, 20]);

        // Exact closest-point sphere-vs-AABB test distinguishes 30 (touches corner) from 31 (misses corner).
        let box_hits = grid.query_aabb([10.0, 10.0, 10.0], [12.0, 12.0, 12.0]);
        assert_eq!(box_hits, vec![30]);

        // Querying around origin excluding multi-cell entry 20: test tie-breaking between 4 and 9.
        let mut tie_grid = SpatialHash3d::new(2.0);
        assert!(tie_grid.insert(9, [3.0, 4.0, 0.0], 0.0));
        assert!(tie_grid.insert(4, [0.0, 3.0, 4.0], 0.0));
        assert!(tie_grid.insert(12, [0.0, -3.0, -4.0], 0.0));
        let nearest = tie_grid.query_nearest([0.0, 0.0, 0.0], 5.0).unwrap();
        assert_eq!(nearest.0, 4);
        assert!((nearest.1 - 5.0).abs() < 1e-6);

        // Non-finite / inverted queries return empty / None cleanly.
        assert!(grid.query_sphere([f32::NAN, 0.0, 0.0], 5.0).is_empty());
        assert!(grid.query_sphere([0.0, 0.0, 0.0], -1.0).is_empty());
        assert!(grid.query_aabb([5.0, 0.0, 0.0], [1.0, 1.0, 1.0]).is_empty());
        assert_eq!(grid.query_nearest([0.0, 0.0, 0.0], -1.0), None);
    }

    #[test]
    fn spatial_hash3d_parallel_batch_queries_match_sequential_and_brute_force_bit_exact() {
        let mut grid = SpatialHash3d::with_capacity(4.0, 1_200);
        let mut entries = Vec::with_capacity(1_200);
        let mut seed = 0x5EED_3D29_u64;
        let mut next_f32 = |lo: f32, hi: f32| -> f32 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let u = ((seed >> 40) as f32) / 16_777_216.0;
            lo + u * (hi - lo)
        };

        for id in 0..1_200u32 {
            let pos = [
                next_f32(-60.0, 60.0),
                next_f32(-30.0, 30.0),
                next_f32(-60.0, 60.0),
            ];
            let radius = next_f32(0.0, 2.5);
            assert!(grid.insert(id, pos, radius));
            entries.push((id, pos, radius));
        }
        assert_eq!(grid.len(), 1_200);

        let mut queries = Vec::with_capacity(512);
        for _ in 0..512 {
            let center = [
                next_f32(-65.0, 65.0),
                next_f32(-35.0, 35.0),
                next_f32(-65.0, 65.0),
            ];
            let radius = next_f32(0.5, 9.0);
            queries.push((center, radius));
        }

        let par_spheres = grid.query_spheres_batch(&queries);
        let par_nearest = grid.query_nearest_batch(&queries);
        assert_eq!(par_spheres.len(), 512);
        assert_eq!(par_nearest.len(), 512);

        for (i, &(center, radius)) in queries.iter().enumerate() {
            let seq_sphere = grid.query_sphere(center, radius);
            assert_eq!(par_spheres[i], seq_sphere, "sphere batch mismatch at {i}");

            let seq_nearest = grid.query_nearest(center, radius);
            assert_eq!(
                par_nearest[i].map(|(id, d)| (id, d.to_bits())),
                seq_nearest.map(|(id, d)| (id, d.to_bits())),
                "nearest batch mismatch at {i}"
            );

            // Cross-check first 32 queries against independent O(N) brute-force ground truth.
            if i < 32 {
                let mut brute = Vec::new();
                let mut brute_nearest: Option<(f64, u32)> = None;
                for &(id, pos, er) in &entries {
                    let dx = f64::from(pos[0]) - f64::from(center[0]);
                    let dy = f64::from(pos[1]) - f64::from(center[1]);
                    let dz = f64::from(pos[2]) - f64::from(center[2]);
                    let d2 = dx * dx + dy * dy + dz * dz;
                    let lim = f64::from(radius) + f64::from(er);
                    if d2 <= lim * lim {
                        brute.push(id);
                        let better = match brute_nearest {
                            None => true,
                            Some((bd2, bid)) => d2 < bd2 || (d2 == bd2 && id < bid),
                        };
                        if better {
                            brute_nearest = Some((d2, id));
                        }
                    }
                }
                brute.sort_unstable();
                assert_eq!(par_spheres[i], brute, "brute-force sphere mismatch at {i}");
                let expected_nearest =
                    brute_nearest.map(|(d2, id)| (id, (libm::sqrt(d2) as f32).to_bits()));
                assert_eq!(
                    par_nearest[i].map(|(id, d)| (id, d.to_bits())),
                    expected_nearest,
                    "brute-force nearest mismatch at {i}"
                );
            }
        }
    }

    #[test]
    fn wave39_zero_alloc_into_and_parallel_batch_parity_3d() {
        // Edge cases on empty grid.
        let empty = SpatialHash3d::new(4.0);
        let mut out = vec![1, 2, 3];
        empty.query_radius_into([0.0, 0.0, 0.0], 10.0, &mut out);
        assert!(out.is_empty());
        out.extend([4, 5]);
        empty.query_aabb_into([-5.0, -5.0, -5.0], [5.0, 5.0, 5.0], &mut out);
        assert!(out.is_empty());
        assert!(empty.query_aabb_batch(&[([0.0; 3], [1.0; 3])])[0].is_empty());

        // Populate 2,048 entries including multi-cell large-radius spheres.
        let mut grid = SpatialHash3d::with_capacity(4.0, 2_048);
        let mut entries = Vec::with_capacity(2_048);
        let mut seed = 0x39A1_3D00_1234_5678_u64;
        let mut next_f32 = |lo: f32, hi: f32| -> f32 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let u = ((seed >> 40) as f32) / 16_777_216.0;
            lo + u * (hi - lo)
        };
        for id in 0..2_048_u32 {
            let pos = [
                next_f32(-80.0, 80.0),
                next_f32(-40.0, 40.0),
                next_f32(-80.0, 80.0),
            ];
            let r = if id % 24 == 0 {
                5.5 // Spans multiple 4.0 cells across all 3 axes
            } else {
                next_f32(0.0, 2.0)
            };
            entries.push((id, pos, r));
        }
        assert_eq!(grid.rebuild(&entries), 2_048);
        assert_eq!(grid.len(), 2_048);

        // Steady-state rebuild reuses entries, nodes, and buckets without reallocation.
        let entries_ptr = grid.entries.as_ptr();
        let entries_cap = grid.entries.capacity();
        let nodes_ptr = grid.nodes.as_ptr();
        let nodes_cap = grid.nodes.capacity();
        let buckets_ptr = grid.buckets.as_ptr();
        let buckets_cap = grid.buckets.capacity();
        for _ in 0..3 {
            assert_eq!(grid.rebuild(&entries), 2_048);
            assert_eq!(grid.entries.as_ptr(), entries_ptr);
            assert_eq!(grid.entries.capacity(), entries_cap);
            assert_eq!(grid.nodes.as_ptr(), nodes_ptr);
            assert_eq!(grid.nodes.capacity(), nodes_cap);
            assert_eq!(grid.buckets.as_ptr(), buckets_ptr);
            assert_eq!(grid.buckets.capacity(), buckets_cap);
        }

        // Edge cases on populated grid: non-finite, negative radius, inverted AABB.
        out.extend([77]);
        grid.query_radius_into([f32::NAN, 0.0, 0.0], 5.0, &mut out);
        assert!(out.is_empty());
        out.extend([77]);
        grid.query_radius_into([0.0, 0.0, 0.0], -1.0, &mut out);
        assert!(out.is_empty());
        out.extend([77]);
        grid.query_aabb_into([10.0, 0.0, 0.0], [-10.0, 5.0, 5.0], &mut out);
        assert!(out.is_empty());
        out.extend([77]);
        grid.query_aabb_into([0.0, f32::INFINITY, 0.0], [5.0, 5.0, 5.0], &mut out);
        assert!(out.is_empty());

        // 256+ queries (>= 64 parallel threshold), including edge queries.
        const QUERIES: usize = 260;
        let mut radius_queries = Vec::with_capacity(QUERIES);
        let mut aabb_queries = Vec::with_capacity(QUERIES);
        for q in 0..QUERIES {
            let (_, pos, _) = entries[(q * 23) % entries.len()];
            if q == 1 {
                radius_queries.push((pos, -2.0));
                aabb_queries.push((
                    [pos[0] + 2.0, pos[1], pos[2]],
                    [pos[0] - 2.0, pos[1], pos[2]],
                ));
            } else if q == 2 {
                radius_queries.push(([pos[0], f32::NAN, pos[2]], 4.0));
                aabb_queries.push(([pos[0], f32::NAN, pos[2]], pos));
            } else {
                let half = 3.0 + (q % 6) as f32 * 1.5;
                radius_queries.push((pos, half));
                aabb_queries.push((
                    [pos[0] - half, pos[1] - half, pos[2] - half],
                    [pos[0] + half, pos[1] + half, pos[2] + half],
                ));
            }
        }

        // 1) Bit-exact parity: sequential vs parallel batch & allocating wrappers.
        let mut seq_radius = Vec::new();
        let mut par_radius = Vec::new();
        grid.query_radius_batch_into_impl(&radius_queries, &mut seq_radius, false);
        grid.query_radius_batch_into_impl(&radius_queries, &mut par_radius, true);
        assert_eq!(par_radius, seq_radius);
        assert_eq!(grid.query_spheres_batch(&radius_queries), seq_radius);

        let mut seq_aabb = Vec::new();
        let mut par_aabb = Vec::new();
        grid.query_aabb_batch_into_impl(&aabb_queries, &mut seq_aabb, false);
        grid.query_aabb_batch_into_impl(&aabb_queries, &mut par_aabb, true);
        assert_eq!(par_aabb, seq_aabb);
        assert_eq!(grid.query_aabb_batch(&aabb_queries), seq_aabb);

        // 2) Single-query zero steady-state realloc on pre-warmed `out`.
        let mut single_buf = Vec::with_capacity(256);
        let single_ptr = single_buf.as_ptr();
        let single_cap = single_buf.capacity();
        for (i, &(center, r)) in radius_queries.iter().enumerate() {
            grid.query_radius_into(center, r, &mut single_buf);
            assert_eq!(single_buf, seq_radius[i]);
            assert_eq!(single_buf, grid.query_radius(center, r));
            assert_eq!(single_buf.as_ptr(), single_ptr);
            assert_eq!(single_buf.capacity(), single_cap);
        }
        for (i, &(min, max)) in aabb_queries.iter().enumerate() {
            grid.query_aabb_into(min, max, &mut single_buf);
            assert_eq!(single_buf, seq_aabb[i]);
            assert_eq!(single_buf, grid.query_aabb(min, max));
            assert_eq!(single_buf.as_ptr(), single_ptr);
            assert_eq!(single_buf.capacity(), single_cap);
        }

        // 3) Batch zero steady-state realloc on outer Vec, every inner Vec<u32> slot, and nearest_batch_into.
        let r_outer_ptr = par_radius.as_ptr();
        let r_outer_cap = par_radius.capacity();
        let r_slots: Vec<(*const u32, usize)> = par_radius
            .iter()
            .map(|v| (v.as_ptr(), v.capacity()))
            .collect();
        let a_outer_ptr = par_aabb.as_ptr();
        let a_outer_cap = par_aabb.capacity();
        let a_slots: Vec<(*const u32, usize)> = par_aabb
            .iter()
            .map(|v| (v.as_ptr(), v.capacity()))
            .collect();

        let mut nearest_buf = Vec::new();
        grid.query_nearest_batch_into(&radius_queries, &mut nearest_buf);
        let n_ptr = nearest_buf.as_ptr();
        let n_cap = nearest_buf.capacity();
        let expected_nearest = grid.query_nearest_batch(&radius_queries);

        for _ in 0..4 {
            grid.query_radius_batch_into(&radius_queries, &mut par_radius);
            assert_eq!(par_radius, seq_radius);
            assert_eq!(par_radius.as_ptr(), r_outer_ptr);
            assert_eq!(par_radius.capacity(), r_outer_cap);
            for (idx, &(ptr, cap)) in r_slots.iter().enumerate() {
                assert_eq!(par_radius[idx].as_ptr(), ptr);
                assert_eq!(par_radius[idx].capacity(), cap);
            }

            grid.query_aabb_batch_into(&aabb_queries, &mut par_aabb);
            assert_eq!(par_aabb, seq_aabb);
            assert_eq!(par_aabb.as_ptr(), a_outer_ptr);
            assert_eq!(par_aabb.capacity(), a_outer_cap);
            for (idx, &(ptr, cap)) in a_slots.iter().enumerate() {
                assert_eq!(par_aabb[idx].as_ptr(), ptr);
                assert_eq!(par_aabb[idx].capacity(), cap);
            }

            grid.query_nearest_batch_into(&radius_queries, &mut nearest_buf);
            assert_eq!(nearest_buf.as_ptr(), n_ptr);
            assert_eq!(nearest_buf.capacity(), n_cap);
            for (lhs, rhs) in nearest_buf.iter().zip(expected_nearest.iter()) {
                assert_eq!(
                    lhs.map(|(id, d)| (id, d.to_bits())),
                    rhs.map(|(id, d)| (id, d.to_bits()))
                );
            }
        }
    }
}
