//! Deterministic, allocation-reusable 2D spatial hash grid for high-count
//! gameplay queries (e.g., 10,000–65,000 horde units paired with `SpriteBatches2d`)
//! without ECS entity or Rapier2D rigid-body overhead.
//!
//! All query methods take `&self`, use deterministic IEEE-754 cell floor math,
//! and return deterministically sorted `u32` IDs across native and Wasm targets.

const EMPTY_BUCKET: u32 = u32::MAX;
const MIN_BUCKETS: usize = 64;
const MAX_CELL_SPAN: i64 = 256;
const PARALLEL_BATCH_THRESHOLD: usize = 16;
const PARALLEL_BATCH_INTO_THRESHOLD: usize = 64;
const MAX_NEAREST_CANDIDATES_SCRATCH_CAP: usize = 4_096;

thread_local! {
    static NEAREST_CANDIDATES_SCRATCH: std::cell::RefCell<Vec<(f64, u32)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy, Debug)]
struct SpatialEntry2d {
    id: u32,
    x: f32,
    y: f32,
    radius: f32,
}

#[derive(Clone, Copy, Debug)]
struct GridNode {
    cell_x: i32,
    cell_y: i32,
    entry: SpatialEntry2d,
    next: u32,
}

/// Pure, deterministic 2D spatial hash grid with reusable storage.
///
/// Typical per-tick usage:
/// 1. `grid.clear()` (retains allocated capacity — zero per-tick heap churn)
/// 2. `grid.insert(id, x, y, radius)?` for each active unit/projectile (or `grid.rebuild(slice)?`)
/// 3. `grid.query_radius(...)` / `grid.query_aabb(...)` / `grid.nearest_k(...)`
#[derive(Clone, Debug)]
pub struct SpatialHash2d {
    cell_size: f32,
    inv_cell_size: f32,
    entry_count: usize,
    /// L1-friendly direct-mapped cell bucket heads (`u32::MAX` = empty).
    buckets: Vec<u32>,
    nodes: Vec<GridNode>,
    max_entry_radius: f32,
}

impl SpatialHash2d {
    /// Create a spatial hash grid with the given positive finite cell size.
    pub fn new(cell_size: f32) -> Result<Self, String> {
        Self::with_capacity(cell_size, 0)
    }

    /// Create a spatial hash grid pre-sized for `capacity` entries.
    pub fn with_capacity(cell_size: f32, capacity: usize) -> Result<Self, String> {
        if !cell_size.is_finite() || cell_size <= 0.0 {
            return Err("SpatialHash2d cell_size must be finite and positive".into());
        }
        // Keep the direct-mapped bucket table L1-cache friendly (<= 32 KiB for 8192 slots)
        // so clear() + insert() stay branchless without hash-table cache misses.
        let bucket_count = (capacity / 2).clamp(MIN_BUCKETS, 8_192).next_power_of_two();
        Ok(Self {
            cell_size,
            inv_cell_size: 1.0 / cell_size,
            entry_count: 0,
            buckets: vec![EMPTY_BUCKET; bucket_count],
            nodes: Vec::with_capacity(capacity),
            max_entry_radius: 0.0,
        })
    }

    #[inline]
    pub fn cell_size(&self) -> f32 {
        self.cell_size
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entry_count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entry_count == 0
    }

    /// Remove all entries while preserving allocated buffers for the next tick.
    pub fn clear(&mut self) {
        self.entry_count = 0;
        self.nodes.clear();
        self.buckets.fill(EMPTY_BUCKET);
        self.max_entry_radius = 0.0;
    }

    /// Bulk-rebuild the spatial grid from `(id, x, y, radius)` tuples, reusing all
    /// allocated storage across ticks and matching `clear()` + `insert()` bit-for-bit.
    pub fn rebuild(&mut self, entries: &[(u32, f32, f32, f32)]) -> Result<(), String> {
        let desired_buckets = (entries.len() / 2)
            .clamp(MIN_BUCKETS, 16_384)
            .next_power_of_two();
        if self.buckets.len() < desired_buckets {
            self.buckets.resize(desired_buckets, EMPTY_BUCKET);
        }
        self.clear();
        if self.nodes.capacity() < entries.len() {
            self.nodes.reserve(entries.len() - self.nodes.len());
        }
        for &(id, x, y, radius) in entries {
            self.insert(id, x, y, radius)?;
        }
        Ok(())
    }

    /// Insert an item at `(x, y)` with non-negative `radius`.
    #[inline]
    pub fn insert(&mut self, id: u32, x: f32, y: f32, radius: f32) -> Result<(), String> {
        if !x.is_finite() || !y.is_finite() || !radius.is_finite() || radius < 0.0 {
            return Err(
                "SpatialHash2d entry coordinates and radius must be finite (radius >= 0)".into(),
            );
        }
        if self.entry_count >= u32::MAX as usize {
            return Err("SpatialHash2d entry capacity exceeded".to_owned());
        }
        let min_cx = self.cell_coord(x - radius);
        let max_cx = self.cell_coord(x + radius);
        let min_cy = self.cell_coord(y - radius);
        let max_cy = self.cell_coord(y + radius);
        let entry = SpatialEntry2d { id, x, y, radius };
        if min_cx == max_cx && min_cy == max_cy {
            self.entry_count += 1;
            if radius > self.max_entry_radius {
                self.max_entry_radius = radius;
            }
            if self.nodes.len() >= self.buckets.len() * 4 && self.buckets.len() < 16_384 {
                self.rehash((self.buckets.len() * 2).min(16_384));
            }
            let mask = self.buckets.len() - 1;
            let bucket = cell_hash(min_cx, min_cy) & mask;
            let node_idx = self.nodes.len() as u32;
            let next = self.buckets[bucket];
            self.nodes.push(GridNode {
                cell_x: min_cx,
                cell_y: min_cy,
                entry,
                next,
            });
            self.buckets[bucket] = node_idx;
            return Ok(());
        }
        let span_x = i64::from(max_cx) - i64::from(min_cx) + 1;
        let span_y = i64::from(max_cy) - i64::from(min_cy) + 1;
        if span_x > MAX_CELL_SPAN || span_y > MAX_CELL_SPAN {
            return Err(format!(
                "SpatialHash2d entry spans {span_x}x{span_y} cells (max {MAX_CELL_SPAN} per axis)"
            ));
        }

        self.entry_count += 1;
        if radius > self.max_entry_radius {
            self.max_entry_radius = radius;
        }
        let added = (span_x * span_y) as usize;
        if self.nodes.len().saturating_add(added) >= self.buckets.len() * 4
            && self.buckets.len() < 16_384
        {
            self.rehash((self.buckets.len() * 2).min(16_384));
        }
        let mask = self.buckets.len() - 1;
        for cy in min_cy..=max_cy {
            for cx in min_cx..=max_cx {
                let bucket = cell_hash(cx, cy) & mask;
                let node_idx = self.nodes.len() as u32;
                let next = self.buckets[bucket];
                self.nodes.push(GridNode {
                    cell_x: cx,
                    cell_y: cy,
                    entry,
                    next,
                });
                self.buckets[bucket] = node_idx;
            }
        }
        Ok(())
    }

    /// Populate `out` with all entry IDs whose circle `(entry.x, entry.y, entry.radius)`
    /// intersects the query circle `(x, y, radius)`, sorted ascending and deduplicated.
    pub fn query_radius(&self, x: f32, y: f32, radius: f32, out: &mut Vec<u32>) {
        out.clear();
        if self.entry_count == 0
            || !x.is_finite()
            || !y.is_finite()
            || !radius.is_finite()
            || radius < 0.0
        {
            return;
        }
        let min_cx = self.cell_coord(x - radius);
        let max_cx = self.cell_coord(x + radius);
        let min_cy = self.cell_coord(y - radius);
        let max_cy = self.cell_coord(y + radius);
        let qx = f64::from(x);
        let qy = f64::from(y);
        let qr = f64::from(radius);
        let mask = self.buckets.len() - 1;
        for cy in min_cy..=max_cy {
            for cx in min_cx..=max_cx {
                let mut node_idx = self.buckets[cell_hash(cx, cy) & mask];
                while node_idx != EMPTY_BUCKET {
                    let node = self.nodes[node_idx as usize];
                    if node.cell_x == cx && node.cell_y == cy {
                        let entry = node.entry;
                        let dx = f64::from(entry.x) - qx;
                        let dy = f64::from(entry.y) - qy;
                        let limit = qr + f64::from(entry.radius);
                        if dx * dx + dy * dy <= limit * limit {
                            out.push(entry.id);
                        }
                    }
                    node_idx = node.next;
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Reusable-buffer `[f32; 2]` variant of [`Self::query_radius`], clearing and
    /// populating `out` in deterministic ascending deduplicated order without
    /// reallocating once `out` has sufficient capacity.
    #[inline]
    pub fn query_radius_into(&self, center: [f32; 2], radius: f32, out: &mut Vec<u32>) {
        self.query_radius(center[0], center[1], radius, out);
    }

    /// Populate `out` with all entry IDs whose bounding box `[x - r, x + r] x [y - r, y + r]`
    /// overlaps `[min_x, max_x] x [min_y, max_y]`, sorted ascending and deduplicated.
    pub fn query_aabb(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32, out: &mut Vec<u32>) {
        out.clear();
        if self.entry_count == 0
            || !min_x.is_finite()
            || !min_y.is_finite()
            || !max_x.is_finite()
            || !max_y.is_finite()
            || min_x > max_x
            || min_y > max_y
        {
            return;
        }
        let min_cx = self.cell_coord(min_x);
        let max_cx = self.cell_coord(max_x);
        let min_cy = self.cell_coord(min_y);
        let max_cy = self.cell_coord(max_y);
        let mask = self.buckets.len() - 1;
        for cy in min_cy..=max_cy {
            for cx in min_cx..=max_cx {
                let mut node_idx = self.buckets[cell_hash(cx, cy) & mask];
                while node_idx != EMPTY_BUCKET {
                    let node = self.nodes[node_idx as usize];
                    if node.cell_x == cx && node.cell_y == cy {
                        let entry = node.entry;
                        if entry.x + entry.radius >= min_x
                            && entry.x - entry.radius <= max_x
                            && entry.y + entry.radius >= min_y
                            && entry.y - entry.radius <= max_y
                        {
                            out.push(entry.id);
                        }
                    }
                    node_idx = node.next;
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Reusable-buffer `[f32; 2]` variant of [`Self::query_aabb`], clearing and
    /// populating `out` in deterministic ascending deduplicated order without
    /// reallocating once `out` has sufficient capacity.
    #[inline]
    pub fn query_aabb_into(&self, min: [f32; 2], max: [f32; 2], out: &mut Vec<u32>) {
        self.query_aabb(min[0], min[1], max[0], max[1], out);
    }

    /// Populate `out` with up to `k` nearest entry IDs overlapping `(x, y, max_radius)`,
    /// ordered deterministically by `(center_distance_sq, id)`.
    pub fn nearest_k(&self, x: f32, y: f32, max_radius: f32, k: usize, out: &mut Vec<u32>) {
        out.clear();
        if k == 0
            || self.entry_count == 0
            || !x.is_finite()
            || !y.is_finite()
            || !max_radius.is_finite()
            || max_radius < 0.0
        {
            return;
        }
        let min_cx = self.cell_coord(x - max_radius);
        let max_cx = self.cell_coord(x + max_radius);
        let min_cy = self.cell_coord(y - max_radius);
        let max_cy = self.cell_coord(y + max_radius);
        let qx = f64::from(x);
        let qy = f64::from(y);
        let qr = f64::from(max_radius);
        let mask = self.buckets.len() - 1;
        NEAREST_CANDIDATES_SCRATCH.with(|cell| {
            let mut slot = cell.try_borrow_mut().ok();
            let mut local = Vec::new();
            let candidates: &mut Vec<(f64, u32)> = match slot.as_deref_mut() {
                Some(buf) => {
                    buf.clear();
                    buf
                }
                None => &mut local,
            };
            for cy in min_cy..=max_cy {
                for cx in min_cx..=max_cx {
                    let mut node_idx = self.buckets[cell_hash(cx, cy) & mask];
                    while node_idx != EMPTY_BUCKET {
                        let node = self.nodes[node_idx as usize];
                        if node.cell_x == cx && node.cell_y == cy {
                            let entry = node.entry;
                            let dx = f64::from(entry.x) - qx;
                            let dy = f64::from(entry.y) - qy;
                            let dist_sq = dx * dx + dy * dy;
                            let limit = qr + f64::from(entry.radius);
                            if dist_sq <= limit * limit {
                                candidates.push((dist_sq, entry.id));
                            }
                        }
                        node_idx = node.next;
                    }
                }
            }
            candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut prev_id = None;
            for &(_, id) in candidates.iter() {
                if prev_id == Some(id) || out.contains(&id) {
                    continue;
                }
                prev_id = Some(id);
                out.push(id);
                if out.len() == k {
                    break;
                }
            }
            if let Some(buf) = slot.as_deref_mut() {
                buf.clear();
                if buf.capacity() > MAX_NEAREST_CANDIDATES_SCRATCH_CAP {
                    buf.shrink_to_fit();
                }
            }
        });
    }

    /// Populate `out` with all entry IDs whose circle `(entry.x, entry.y, entry.radius)`
    /// intersects the swept capsule from `(x0, y0)` to `(x1, y1)` with `radius`,
    /// visiting only grid cells overlapped by the swept capsule and returning
    /// deterministically sorted deduplicated `u32` IDs.
    pub fn query_segment(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        out: &mut Vec<u32>,
    ) {
        out.clear();
        if self.entry_count == 0
            || !x0.is_finite()
            || !y0.is_finite()
            || !x1.is_finite()
            || !y1.is_finite()
            || !radius.is_finite()
            || radius < 0.0
        {
            return;
        }
        let abx = f64::from(x1) - f64::from(x0);
        let aby = f64::from(y1) - f64::from(y0);
        let ab_len_sq = abx * abx + aby * aby;
        self.visit_capsule_cells(x0, y0, x1, y1, radius, |entry| {
            let apx = f64::from(entry.x) - f64::from(x0);
            let apy = f64::from(entry.y) - f64::from(y0);
            let t = if ab_len_sq > 0.0 {
                ((apx * abx + apy * aby) / ab_len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = f64::from(x0) + abx * t;
            let cy = f64::from(y0) + aby * t;
            let dx = f64::from(entry.x) - cx;
            let dy = f64::from(entry.y) - cy;
            let limit = f64::from(radius) + f64::from(entry.radius);
            if dx * dx + dy * dy <= limit * limit {
                out.push(entry.id);
            }
        });
        out.sort_unstable();
        out.dedup();
    }

    /// Cast a swept circle of `radius` from `(x0, y0)` along `(dx, dy)` up to `max_dist`,
    /// returning the closest hit `(id, distance)` with deterministic lowest-`id` tie-breaking.
    pub fn raycast_nearest(
        &self,
        x0: f32,
        y0: f32,
        dx: f32,
        dy: f32,
        max_dist: f32,
        radius: f32,
    ) -> Option<(u32, f32)> {
        if self.entry_count == 0
            || !x0.is_finite()
            || !y0.is_finite()
            || !dx.is_finite()
            || !dy.is_finite()
            || !max_dist.is_finite()
            || max_dist < 0.0
            || !radius.is_finite()
            || radius < 0.0
        {
            return None;
        }
        let dxf = f64::from(dx);
        let dyf = f64::from(dy);
        let dir_len = (dxf * dxf + dyf * dyf).sqrt();
        if !dir_len.is_finite() || dir_len == 0.0 {
            return None;
        }
        let ux = dxf / dir_len;
        let uy = dyf / dir_len;
        let max_d = f64::from(max_dist);
        let x1 = (f64::from(x0) + ux * max_d) as f32;
        let y1 = (f64::from(y0) + uy * max_d) as f32;
        if !x1.is_finite() || !y1.is_finite() {
            return None;
        }
        let mut best: Option<(f64, u32)> = None;
        self.visit_capsule_cells(x0, y0, x1, y1, radius, |entry| {
            let Some(dist) = ray_circle_hit_distance(x0, y0, ux, uy, max_d, radius, entry) else {
                return;
            };
            let better = match best {
                None => true,
                Some((best_dist, best_id)) => match dist.total_cmp(&best_dist) {
                    std::cmp::Ordering::Less => true,
                    std::cmp::Ordering::Equal => entry.id < best_id,
                    std::cmp::Ordering::Greater => false,
                },
            };
            if better {
                best = Some((dist, entry.id));
            }
        });
        best.map(|(dist, id)| (id, dist as f32))
    }

    /// Execute a batch of `(x, y, radius)` circle queries into disjoint per-query
    /// output buffers, running in parallel on native targets when `queries.len() >= 16`.
    /// Results are bit-exact identical to calling [`Self::query_radius`] sequentially.
    pub fn query_radius_batch(&self, queries: &[(f32, f32, f32)], out: &mut [Vec<u32>]) {
        assert_eq!(
            queries.len(),
            out.len(),
            "SpatialHash2d::query_radius_batch requires out.len() == queries.len()"
        );
        if queries.len() < PARALLEL_BATCH_THRESHOLD {
            for (&(x, y, r), dst) in queries.iter().zip(out.iter_mut()) {
                self.query_radius(x, y, r, dst);
            }
            return;
        }
        crate::parallel::for_each_chunk_mut(out, 4, |start, chunk| {
            for (offset, dst) in chunk.iter_mut().enumerate() {
                let (x, y, r) = queries[start + offset];
                self.query_radius(x, y, r, dst);
            }
        });
    }

    fn query_radius_batch_into_impl(
        &self,
        queries: &[([f32; 2], f32)],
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
                    self.query_radius_into(center, radius, dst);
                }
            });
        } else {
            for (&(center, radius), dst) in queries.iter().zip(out.iter_mut()) {
                self.query_radius_into(center, radius, dst);
            }
        }
    }

    /// Execute a batch of `(center, radius)` 2D circle queries into a reusable
    /// `Vec<Vec<u32>>`, reusing both outer and inner slot capacities across frames.
    /// Runs in parallel on native targets when `queries.len() >= 64` with 100%
    /// bit-exact parity across native and `wasm32`.
    pub fn query_radius_batch_into(&self, queries: &[([f32; 2], f32)], out: &mut Vec<Vec<u32>>) {
        self.query_radius_batch_into_impl(queries, out, true);
    }

    fn query_aabb_batch_into_impl(
        &self,
        queries: &[([f32; 2], [f32; 2])],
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

    /// Execute a batch of `(min, max)` 2D AABB queries into a reusable `Vec<Vec<u32>>`,
    /// reusing both outer and inner slot capacities across frames. Runs in parallel on
    /// native targets when `queries.len() >= 64` with 100% bit-exact parity.
    pub fn query_aabb_batch_into(&self, queries: &[([f32; 2], [f32; 2])], out: &mut Vec<Vec<u32>>) {
        self.query_aabb_batch_into_impl(queries, out, true);
    }

    /// Execute a batch of `(min, max)` 2D AABB queries, running in parallel on native
    /// targets when `queries.len() >= 64`. Results are bit-exact identical to calling
    /// [`Self::query_aabb_into`] sequentially.
    pub fn query_aabb_batch(&self, queries: &[([f32; 2], [f32; 2])]) -> Vec<Vec<u32>> {
        let mut out = Vec::with_capacity(queries.len());
        self.query_aabb_batch_into(queries, &mut out);
        out
    }

    /// Execute a batch of `(x0, y0, x1, y1, radius)` swept-capsule queries into disjoint
    /// per-query output buffers, running in parallel on native targets when `queries.len() >= 16`.
    /// Results are bit-exact identical to calling [`Self::query_segment`] sequentially.
    pub fn query_segment_batch(&self, queries: &[(f32, f32, f32, f32, f32)], out: &mut [Vec<u32>]) {
        assert_eq!(
            queries.len(),
            out.len(),
            "SpatialHash2d::query_segment_batch requires out.len() == queries.len()"
        );
        if queries.len() < PARALLEL_BATCH_THRESHOLD {
            for (&(x0, y0, x1, y1, r), dst) in queries.iter().zip(out.iter_mut()) {
                self.query_segment(x0, y0, x1, y1, r, dst);
            }
            return;
        }
        crate::parallel::for_each_chunk_mut(out, 4, |start, chunk| {
            for (offset, dst) in chunk.iter_mut().enumerate() {
                let (x0, y0, x1, y1, r) = queries[start + offset];
                self.query_segment(x0, y0, x1, y1, r, dst);
            }
        });
    }

    /// Execute a batch of `(x0, y0, dx, dy, max_dist, radius)` raycasts into disjoint
    /// output slots, running in parallel on native targets when `queries.len() >= 16`.
    /// Results and tie-breaking are bit-exact identical to [`Self::raycast_nearest`].
    pub fn raycast_nearest_batch(
        &self,
        queries: &[(f32, f32, f32, f32, f32, f32)],
        out: &mut [Option<(u32, f32)>],
    ) {
        assert_eq!(
            queries.len(),
            out.len(),
            "SpatialHash2d::raycast_nearest_batch requires out.len() == queries.len()"
        );
        if queries.len() < PARALLEL_BATCH_THRESHOLD {
            for (&(x0, y0, dx, dy, max_dist, r), dst) in queries.iter().zip(out.iter_mut()) {
                *dst = self.raycast_nearest(x0, y0, dx, dy, max_dist, r);
            }
            return;
        }
        crate::parallel::for_each_chunk_mut(out, 4, |start, chunk| {
            for (offset, dst) in chunk.iter_mut().enumerate() {
                let (x0, y0, dx, dy, max_dist, r) = queries[start + offset];
                *dst = self.raycast_nearest(x0, y0, dx, dy, max_dist, r);
            }
        });
    }

    fn visit_capsule_cells(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        mut visit: impl FnMut(SpatialEntry2d),
    ) {
        let min_y = y0.min(y1) - radius;
        let max_y = y0.max(y1) + radius;
        let min_cy = self.cell_coord(min_y);
        let max_cy = self.cell_coord(max_y);
        let x0f = f64::from(x0);
        let y0f = f64::from(y0);
        let dxf = f64::from(x1) - x0f;
        let dyf = f64::from(y1) - y0f;
        let rf = f64::from(radius);
        let cell = f64::from(self.cell_size);
        let mask = self.buckets.len() - 1;
        for cy in min_cy..=max_cy {
            let (row_min_x, row_max_x) = if dyf.abs() <= 1e-12 {
                (x0f.min(f64::from(x1)) - rf, x0f.max(f64::from(x1)) + rf)
            } else {
                let band_min_y = f64::from(cy) * cell - rf;
                let band_max_y = f64::from(cy + 1) * cell + rf;
                let ta = (band_min_y - y0f) / dyf;
                let tb = (band_max_y - y0f) / dyf;
                let t_lo = ta.min(tb).clamp(0.0, 1.0);
                let t_hi = ta.max(tb).clamp(0.0, 1.0);
                if t_lo > t_hi {
                    continue;
                }
                let xa = x0f + dxf * t_lo;
                let xb = x0f + dxf * t_hi;
                (xa.min(xb) - rf, xa.max(xb) + rf)
            };
            let min_cx = self.cell_coord(row_min_x as f32);
            let max_cx = self.cell_coord(row_max_x as f32);
            for cx in min_cx..=max_cx {
                let mut node_idx = self.buckets[cell_hash(cx, cy) & mask];
                while node_idx != EMPTY_BUCKET {
                    let node = self.nodes[node_idx as usize];
                    if node.cell_x == cx && node.cell_y == cy {
                        visit(node.entry);
                    }
                    node_idx = node.next;
                }
            }
        }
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
            let bucket = cell_hash(node.cell_x, node.cell_y) & mask;
            node.next = self.buckets[bucket];
            self.buckets[bucket] = idx as u32;
        }
    }
}

#[inline]
fn ray_circle_hit_distance(
    x0: f32,
    y0: f32,
    ux: f64,
    uy: f64,
    max_dist: f64,
    radius: f32,
    entry: SpatialEntry2d,
) -> Option<f64> {
    let ox = f64::from(entry.x) - f64::from(x0);
    let oy = f64::from(entry.y) - f64::from(y0);
    let r = f64::from(radius) + f64::from(entry.radius);
    let r_sq = r * r;
    let dist_sq = ox * ox + oy * oy;
    if dist_sq <= r_sq {
        return Some(0.0);
    }
    let proj = ox * ux + oy * uy;
    if proj < 0.0 {
        return None;
    }
    let perp_sq = dist_sq - proj * proj;
    if perp_sq > r_sq {
        return None;
    }
    let hit = (proj - (r_sq - perp_sq).max(0.0).sqrt()).max(0.0);
    (hit <= max_dist).then_some(hit)
}

#[inline]
fn cell_hash(cx: i32, cy: i32) -> usize {
    let h = (cx as u32).wrapping_mul(73_856_093) ^ (cy as u32).wrapping_mul(19_349_663);
    // Finalizer mix so consecutive coordinates distribute cleanly across power-of-2 buckets.
    let mixed = (h ^ (h >> 16)).wrapping_mul(0x7feb_352d);
    (mixed ^ (mixed >> 15)) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_cell_size_and_non_finite_entries() {
        assert!(SpatialHash2d::new(0.0).is_err());
        assert!(SpatialHash2d::new(-2.0).is_err());
        assert!(SpatialHash2d::new(f32::NAN).is_err());
        let mut grid = SpatialHash2d::new(4.0).unwrap();
        assert!(grid.insert(1, f32::NAN, 0.0, 1.0).is_err());
        assert!(grid.insert(1, 0.0, f32::INFINITY, 1.0).is_err());
        assert!(grid.insert(1, 0.0, 0.0, -0.1).is_err());
        assert!(grid.is_empty());
    }

    #[test]
    fn boundary_cells_multi_cell_radii_and_order_independence() {
        let items = [
            (40_u32, -0.01_f32, -0.01_f32, 0.25_f32),
            (10, 0.0, 0.0, 0.5),
            (30, 3.99, 3.99, 1.25),
            (20, 4.01, 4.01, 0.1),
            (50, -4.0, 4.0, 2.5),
        ];
        let mut forward = SpatialHash2d::new(4.0).unwrap();
        for &(id, x, y, r) in &items {
            forward.insert(id, x, y, r).unwrap();
        }
        let mut reverse = SpatialHash2d::new(4.0).unwrap();
        for &(id, x, y, r) in items.iter().rev() {
            reverse.insert(id, x, y, r).unwrap();
        }

        let mut a = Vec::new();
        let mut b = Vec::new();
        forward.query_radius(0.0, 0.0, 0.2, &mut a);
        reverse.query_radius(0.0, 0.0, 0.2, &mut b);
        assert_eq!(a, vec![10, 40]);
        assert_eq!(a, b);

        forward.query_aabb(3.5, 3.5, 4.1, 4.1, &mut a);
        reverse.query_aabb(3.5, 3.5, 4.1, 4.1, &mut b);
        assert_eq!(a, vec![20, 30]);
        assert_eq!(a, b);

        forward.nearest_k(0.0, 0.0, 6.0, 3, &mut a);
        reverse.nearest_k(0.0, 0.0, 6.0, 3, &mut b);
        assert_eq!(a, vec![10, 40, 30]);
        assert_eq!(a, b);
    }

    #[test]
    fn ten_thousand_entries_match_brute_force_and_reuse_buffers() {
        let mut grid = SpatialHash2d::with_capacity(8.0, 10_000).unwrap();
        let mut positions = Vec::with_capacity(10_000);
        let mut seed = 0x9e37_79b9_u32;
        for id in 0..10_000_u32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = ((seed >> 8) as f32 / 16_777_215.0) * 400.0 - 200.0;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y = ((seed >> 8) as f32 / 16_777_215.0) * 400.0 - 200.0;
            let radius = 0.5 + (id % 5) as f32 * 0.25;
            positions.push((id, x, y, radius));
            grid.insert(id, x, y, radius).unwrap();
        }
        assert_eq!(grid.len(), 10_000);

        let qx = 12.5_f32;
        let qy = -33.25_f32;
        let qr = 15.0_f32;
        let mut actual = Vec::new();
        grid.query_radius(qx, qy, qr, &mut actual);

        let mut expected: Vec<u32> = positions
            .iter()
            .filter_map(|&(id, x, y, r)| {
                let dx = f64::from(x) - f64::from(qx);
                let dy = f64::from(y) - f64::from(qy);
                let limit = f64::from(qr) + f64::from(r);
                (dx * dx + dy * dy <= limit * limit).then_some(id)
            })
            .collect();
        expected.sort_unstable();
        assert_eq!(actual, expected);

        let mut nearest = Vec::new();
        grid.nearest_k(qx, qy, qr, 8, &mut nearest);
        let mut expected_nearest: Vec<(f64, u32)> = positions
            .iter()
            .filter_map(|&(id, x, y, r)| {
                let dx = f64::from(x) - f64::from(qx);
                let dy = f64::from(y) - f64::from(qy);
                let d2 = dx * dx + dy * dy;
                let limit = f64::from(qr) + f64::from(r);
                (d2 <= limit * limit).then_some((d2, id))
            })
            .collect();
        expected_nearest.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let expected_ids: Vec<u32> = expected_nearest
            .into_iter()
            .take(8)
            .map(|(_, id)| id)
            .collect();
        assert_eq!(nearest, expected_ids);

        // Verify clear() retains allocations and rebuild() matches clear() + insert() bit-for-bit.
        let cap_before = grid.nodes.capacity();
        grid.clear();
        assert!(grid.is_empty());
        assert_eq!(grid.nodes.capacity(), cap_before);
        grid.rebuild(&positions).unwrap();
        assert_eq!(grid.len(), 10_000);
        grid.query_radius(qx, qy, qr, &mut actual);
        assert_eq!(actual, expected);
        grid.clear();
        grid.insert(7, 1.0, 2.0, 0.5).unwrap();
        grid.query_radius(1.0, 2.0, 0.5, &mut actual);
        assert_eq!(actual, vec![7]);
    }

    #[test]
    fn segment_and_raycast_queries_match_brute_force_and_break_ties_deterministically() {
        let mut grid = SpatialHash2d::with_capacity(6.0, 2_000).unwrap();
        let mut entries = Vec::with_capacity(2_000);
        let mut seed = 0x517c_c1b7_u32;
        for id in 0..2_000_u32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = ((seed >> 8) as f32 / 16_777_215.0) * 160.0 - 80.0;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y = ((seed >> 8) as f32 / 16_777_215.0) * 160.0 - 80.0;
            let r = 0.25 + (id % 6) as f32 * 0.2;
            entries.push((id, x, y, r));
            grid.insert(id, x, y, r).unwrap();
        }

        let segments = [
            (-50.0_f32, -40.0_f32, 60.0_f32, 55.0_f32, 1.5_f32),
            (-70.0, 10.0, 70.0, 10.0, 0.0),
            (5.0, -70.0, 5.0, 70.0, 2.0),
            (12.0, -8.0, 12.0, -8.0, 3.0),
        ];
        let mut actual = Vec::new();
        for &(x0, y0, x1, y1, radius) in &segments {
            grid.query_segment(x0, y0, x1, y1, radius, &mut actual);
            let abx = f64::from(x1) - f64::from(x0);
            let aby = f64::from(y1) - f64::from(y0);
            let ab_len_sq = abx * abx + aby * aby;
            let mut expected: Vec<u32> = entries
                .iter()
                .filter_map(|&(id, ex, ey, er)| {
                    let apx = f64::from(ex) - f64::from(x0);
                    let apy = f64::from(ey) - f64::from(y0);
                    let t = if ab_len_sq > 0.0 {
                        ((apx * abx + apy * aby) / ab_len_sq).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let dx = f64::from(ex) - (f64::from(x0) + abx * t);
                    let dy = f64::from(ey) - (f64::from(y0) + aby * t);
                    let lim = f64::from(radius) + f64::from(er);
                    (dx * dx + dy * dy <= lim * lim).then_some(id)
                })
                .collect();
            expected.sort_unstable();
            assert_eq!(
                actual, expected,
                "segment mismatch for ({x0},{y0})->({x1},{y1}) r={radius}"
            );
        }

        for &(x0, y0, dx, dy, max_dist, radius) in &[
            (-60.0_f32, -45.0_f32, 1.2_f32, 0.9_f32, 140.0_f32, 0.5_f32),
            (0.0, 0.0, -1.0, 0.0, 80.0, 0.0),
            (25.0, -30.0, 0.0, 1.0, 60.0, 1.25),
        ] {
            let got = grid.raycast_nearest(x0, y0, dx, dy, max_dist, radius);
            let len = (f64::from(dx) * f64::from(dx) + f64::from(dy) * f64::from(dy)).sqrt();
            let ux = f64::from(dx) / len;
            let uy = f64::from(dy) / len;
            let mut expected: Option<(f64, u32)> = None;
            for &(id, x, y, r) in &entries {
                if let Some(d) = ray_circle_hit_distance(
                    x0,
                    y0,
                    ux,
                    uy,
                    f64::from(max_dist),
                    radius,
                    SpatialEntry2d {
                        id,
                        x,
                        y,
                        radius: r,
                    },
                ) {
                    let take = match expected {
                        None => true,
                        Some((bd, bid)) => d.total_cmp(&bd).then_with(|| id.cmp(&bid)).is_lt(),
                    };
                    if take {
                        expected = Some((d, id));
                    }
                }
            }
            assert_eq!(got, expected.map(|(d, id)| (id, d as f32)));
        }

        // Exact equal-distance tie must deterministically choose the lowest ID.
        let mut tie_grid = SpatialHash2d::new(4.0).unwrap();
        tie_grid.insert(99, 10.0, 0.0, 1.0).unwrap();
        tie_grid.insert(12, 10.0, 0.0, 1.0).unwrap();
        tie_grid.insert(45, 10.0, 0.0, 1.0).unwrap();
        assert_eq!(
            tie_grid.raycast_nearest(0.0, 0.0, 1.0, 0.0, 20.0, 0.0),
            Some((12, 9.0))
        );
    }

    #[test]
    fn batch_queries_match_sequential_bit_exact() {
        let mut grid = SpatialHash2d::with_capacity(4.0, 2_504).unwrap();
        let mut state: u64 = 0x517C_C1B7_2722_0A95;
        let mut next_f32 = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 32) as u32) as f32 / (u32::MAX as f32)
        };
        let mut positions = Vec::with_capacity(2_504);
        for id in 0..2_500_u32 {
            let x = (next_f32() - 0.5) * 160.0;
            let y = (next_f32() - 0.5) * 160.0;
            let r = 0.25 + next_f32() * 1.25;
            grid.insert(id, x, y, r).unwrap();
            positions.push((x, y));
        }
        // Add an exact-distance tie-breaking cluster outside the random [-80, 80] arena.
        for tie_id in [9_004_u32, 9_001, 9_003, 9_002] {
            grid.insert(tie_id, 500.0, 500.0, 1.0).unwrap();
            positions.push((500.0, 500.0));
        }

        const QUERIES: usize = 64;
        let mut radius_queries = Vec::with_capacity(QUERIES);
        let mut segment_queries = Vec::with_capacity(QUERIES);
        let mut ray_queries = Vec::with_capacity(QUERIES);
        for q in 0..QUERIES {
            let (qx, qy) = positions[(q * 37) % positions.len()];
            let (x1, y1) = positions[(q * 37 + 13) % positions.len()];
            let angle = (q as f32) * 0.19;
            radius_queries.push((qx, qy, 5.5));
            segment_queries.push((qx, qy, x1, y1, 0.65));
            if q == 0 {
                // Direct hit on the isolated exact-distance tie cluster.
                ray_queries.push((488.0, 500.0, 1.0, 0.0, 25.0, 0.0));
            } else {
                ray_queries.push((qx, qy, libm::cosf(angle), libm::sinf(angle), 30.0, 0.4));
            }
        }

        // Pre-populate output slots with junk to verify batch methods clear each slot cleanly.
        let mut par_radius: Vec<Vec<u32>> = (0..QUERIES).map(|q| vec![q as u32, 777]).collect();
        let mut par_segment: Vec<Vec<u32>> = (0..QUERIES).map(|q| vec![888, q as u32]).collect();
        let mut par_rays: Vec<Option<(u32, f32)>> = vec![Some((u32::MAX, -1.0)); QUERIES];

        grid.query_radius_batch(&radius_queries, &mut par_radius);
        grid.query_segment_batch(&segment_queries, &mut par_segment);
        grid.raycast_nearest_batch(&ray_queries, &mut par_rays);

        let mut seq_buf = Vec::new();
        for (idx, &(qx, qy, r)) in radius_queries.iter().enumerate() {
            grid.query_radius(qx, qy, r, &mut seq_buf);
            assert_eq!(par_radius[idx], seq_buf, "radius batch mismatch at {idx}");
        }
        for (idx, &(x0, y0, x1, y1, r)) in segment_queries.iter().enumerate() {
            grid.query_segment(x0, y0, x1, y1, r, &mut seq_buf);
            assert_eq!(par_segment[idx], seq_buf, "segment batch mismatch at {idx}");
        }
        for (idx, &(x0, y0, dx, dy, max_dist, r)) in ray_queries.iter().enumerate() {
            let expected = grid.raycast_nearest(x0, y0, dx, dy, max_dist, r);
            assert_eq!(
                par_rays[idx].map(|(id, d)| (id, d.to_bits())),
                expected.map(|(id, d)| (id, d.to_bits())),
                "raycast batch mismatch at {idx}"
            );
        }
        assert_eq!(par_rays[0], Some((9_001, 11.0)));
    }

    #[test]
    fn wave39_zero_alloc_into_and_parallel_batch_parity_2d() {
        // Edge cases on empty grid.
        let empty = SpatialHash2d::new(4.0).unwrap();
        let mut out = vec![1, 2, 3];
        empty.query_radius_into([0.0, 0.0], 10.0, &mut out);
        assert!(out.is_empty());
        out.extend([4, 5]);
        empty.query_aabb_into([-5.0, -5.0], [5.0, 5.0], &mut out);
        assert!(out.is_empty());
        assert!(empty.query_aabb_batch(&[([0.0, 0.0], [1.0, 1.0])])[0].is_empty());

        // Populate 2,048 entries including multi-cell large-radius entries.
        let mut grid = SpatialHash2d::with_capacity(4.0, 2_048).unwrap();
        let mut entries = Vec::with_capacity(2_048);
        let mut state: u64 = 0x39A1_2D00_CAFE_BABE;
        let mut next_f32 = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 32) as u32) as f32 / (u32::MAX as f32)
        };
        for id in 0..2_048_u32 {
            let x = (next_f32() - 0.5) * 200.0;
            let y = (next_f32() - 0.5) * 200.0;
            let r = if id % 16 == 0 {
                6.5 // Spans multiple 4.0 cells
            } else {
                0.25 + next_f32() * 1.5
            };
            entries.push((id, x, y, r));
        }
        grid.rebuild(&entries).unwrap();
        assert_eq!(grid.len(), 2_048);

        // Steady-state rebuild reuses internal nodes & buckets without reallocation.
        let nodes_ptr = grid.nodes.as_ptr();
        let nodes_cap = grid.nodes.capacity();
        let buckets_ptr = grid.buckets.as_ptr();
        let buckets_cap = grid.buckets.capacity();
        for _ in 0..3 {
            grid.rebuild(&entries).unwrap();
            assert_eq!(grid.nodes.as_ptr(), nodes_ptr);
            assert_eq!(grid.nodes.capacity(), nodes_cap);
            assert_eq!(grid.buckets.as_ptr(), buckets_ptr);
            assert_eq!(grid.buckets.capacity(), buckets_cap);
        }

        // Edge cases on populated grid: non-finite, negative radius, inverted AABB.
        out.extend([99]);
        grid.query_radius_into([f32::NAN, 0.0], 5.0, &mut out);
        assert!(out.is_empty());
        out.extend([99]);
        grid.query_radius_into([0.0, 0.0], -1.0, &mut out);
        assert!(out.is_empty());
        out.extend([99]);
        grid.query_aabb_into([10.0, 0.0], [-10.0, 5.0], &mut out);
        assert!(out.is_empty());
        out.extend([99]);
        grid.query_aabb_into([0.0, f32::INFINITY], [5.0, 5.0], &mut out);
        assert!(out.is_empty());

        // 256+ queries (>= 64 parallel threshold), including edge queries.
        const QUERIES: usize = 260;
        let mut radius_queries = Vec::with_capacity(QUERIES);
        let mut aabb_queries = Vec::with_capacity(QUERIES);
        for q in 0..QUERIES {
            let (_, x, y, _) = entries[(q * 19) % entries.len()];
            if q == 1 {
                radius_queries.push(([x, y], -1.0));
                aabb_queries.push(([x + 2.0, y], [x - 2.0, y + 2.0]));
            } else if q == 2 {
                radius_queries.push(([f32::NAN, y], 5.0));
                aabb_queries.push(([f32::NAN, y], [x, y]));
            } else {
                let half = 3.0 + (q % 7) as f32 * 1.25;
                radius_queries.push(([x, y], half));
                aabb_queries.push(([x - half, y - half], [x + half, y + half]));
            }
        }

        // 1) Bit-exact parity: sequential vs parallel batch & single-query _into.
        let mut seq_radius = Vec::new();
        let mut par_radius = Vec::new();
        grid.query_radius_batch_into_impl(&radius_queries, &mut seq_radius, false);
        grid.query_radius_batch_into_impl(&radius_queries, &mut par_radius, true);
        assert_eq!(par_radius, seq_radius);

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
            assert_eq!(single_buf.as_ptr(), single_ptr);
            assert_eq!(single_buf.capacity(), single_cap);
        }
        for (i, &(min, max)) in aabb_queries.iter().enumerate() {
            grid.query_aabb_into(min, max, &mut single_buf);
            assert_eq!(single_buf, seq_aabb[i]);
            assert_eq!(single_buf.as_ptr(), single_ptr);
            assert_eq!(single_buf.capacity(), single_cap);
        }

        // 3) Batch zero steady-state realloc on outer Vec and every inner Vec<u32> slot.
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
        }
    }

    #[test]
    fn wave50_nearest_k_and_rebuild_determinism_with_pooled_scratch() {
        let mut grid = SpatialHash2d::new(10.0).unwrap();
        // Large initial cloud followed by smaller cloud to verify rebuild clears cleanly
        // and pooled nearest_k scratch retains no stale entries across calls.
        let large: Vec<(u32, f32, f32, f32)> = (0..200_u32)
            .map(|i| (i, (i % 20) as f32 * 3.0, (i / 20) as f32 * 3.0, 0.5))
            .collect();
        grid.rebuild(&large).unwrap();
        let mut out = Vec::new();
        grid.nearest_k(0.0, 0.0, 100.0, 5, &mut out);
        assert_eq!(out.len(), 5);
        assert_eq!(out[0], 0);

        // Smaller tie-breaking cloud.
        let small = vec![
            (10, 5.0, 0.0, 0.0),
            (2, -5.0, 0.0, 0.0),
            (7, 0.0, 5.0, 0.0),
            (1, 0.0, -5.0, 0.0),
        ];
        grid.rebuild(&small).unwrap();
        grid.nearest_k(0.0, 0.0, 10.0, 3, &mut out);
        // Equal distance (5.0) => ascending ID tie-break: 1, 2, 7.
        assert_eq!(out, vec![1, 2, 7]);
        grid.nearest_k(0.0, 0.0, 10.0, 0, &mut out);
        assert!(out.is_empty());
        grid.nearest_k(f32::NAN, 0.0, 10.0, 2, &mut out);
        assert!(out.is_empty());
    }
}
