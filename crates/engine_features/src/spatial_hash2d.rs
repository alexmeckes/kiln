//! Deterministic, allocation-reusable 2D spatial hash grid for high-count
//! gameplay queries (e.g., 10,000–65,000 horde units paired with `SpriteBatches2d`)
//! without ECS entity or Rapier2D rigid-body overhead.
//!
//! All query methods take `&self`, use integer cell math via `libm::floorf`,
//! and return deterministically sorted `u32` IDs across native and Wasm targets.

const EMPTY_BUCKET: u32 = u32::MAX;
const MIN_BUCKETS: usize = 64;
const MAX_CELL_SPAN: i64 = 256;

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
    entry_idx: u32,
    next: u32,
}

/// Pure, deterministic 2D spatial hash grid with reusable storage.
///
/// Typical per-tick usage:
/// 1. `grid.clear()` (retains allocated capacity — zero per-tick heap churn)
/// 2. `grid.insert(id, x, y, radius)?` for each active unit/projectile
/// 3. `grid.query_radius(...)` / `grid.query_aabb(...)` / `grid.nearest_k(...)`
#[derive(Clone, Debug)]
pub struct SpatialHash2d {
    cell_size: f32,
    inv_cell_size: f32,
    entries: Vec<SpatialEntry2d>,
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
        let bucket_count = capacity
            .saturating_mul(2)
            .max(MIN_BUCKETS)
            .next_power_of_two();
        Ok(Self {
            cell_size,
            inv_cell_size: 1.0 / cell_size,
            entries: Vec::with_capacity(capacity),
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
        self.max_entry_radius = 0.0;
    }

    /// Insert an item at `(x, y)` with non-negative `radius`.
    pub fn insert(&mut self, id: u32, x: f32, y: f32, radius: f32) -> Result<(), String> {
        if !x.is_finite() || !y.is_finite() || !radius.is_finite() || radius < 0.0 {
            return Err(
                "SpatialHash2d entry coordinates and radius must be finite (radius >= 0)".into(),
            );
        }
        let min_cx = self.cell_coord(x - radius);
        let max_cx = self.cell_coord(x + radius);
        let min_cy = self.cell_coord(y - radius);
        let max_cy = self.cell_coord(y + radius);
        let span_x = i64::from(max_cx) - i64::from(min_cx) + 1;
        let span_y = i64::from(max_cy) - i64::from(min_cy) + 1;
        if span_x > MAX_CELL_SPAN || span_y > MAX_CELL_SPAN {
            return Err(format!(
                "SpatialHash2d entry spans {span_x}x{span_y} cells (max {MAX_CELL_SPAN} per axis)"
            ));
        }

        let entry_idx = u32::try_from(self.entries.len())
            .map_err(|_| "SpatialHash2d entry capacity exceeded".to_owned())?;
        self.entries.push(SpatialEntry2d { id, x, y, radius });
        if radius > self.max_entry_radius {
            self.max_entry_radius = radius;
        }

        let added_nodes = (span_x * span_y) as usize;
        if self.nodes.len().saturating_add(added_nodes) > self.buckets.len() {
            let new_buckets = self
                .nodes
                .len()
                .saturating_add(added_nodes)
                .saturating_mul(2)
                .max(MIN_BUCKETS)
                .next_power_of_two();
            self.rehash(new_buckets);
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
                    entry_idx,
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
        if self.entries.is_empty()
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
        let mask = self.buckets.len() - 1;
        for cy in min_cy..=max_cy {
            for cx in min_cx..=max_cx {
                let mut node_idx = self.buckets[cell_hash(cx, cy) & mask];
                while node_idx != EMPTY_BUCKET {
                    let node = self.nodes[node_idx as usize];
                    if node.cell_x == cx && node.cell_y == cy {
                        let entry = self.entries[node.entry_idx as usize];
                        let dx = f64::from(entry.x) - f64::from(x);
                        let dy = f64::from(entry.y) - f64::from(y);
                        let limit = f64::from(radius) + f64::from(entry.radius);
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

    /// Populate `out` with all entry IDs whose bounding box `[x - r, x + r] x [y - r, y + r]`
    /// overlaps `[min_x, max_x] x [min_y, max_y]`, sorted ascending and deduplicated.
    pub fn query_aabb(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32, out: &mut Vec<u32>) {
        out.clear();
        if self.entries.is_empty()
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
                        let entry = self.entries[node.entry_idx as usize];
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

    /// Populate `out` with up to `k` nearest entry IDs overlapping `(x, y, max_radius)`,
    /// ordered deterministically by `(center_distance_sq, id)`.
    pub fn nearest_k(&self, x: f32, y: f32, max_radius: f32, k: usize, out: &mut Vec<u32>) {
        out.clear();
        if k == 0
            || self.entries.is_empty()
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
        let mask = self.buckets.len() - 1;
        let mut candidates: Vec<(f64, u32, u32)> = Vec::new();
        for cy in min_cy..=max_cy {
            for cx in min_cx..=max_cx {
                let mut node_idx = self.buckets[cell_hash(cx, cy) & mask];
                while node_idx != EMPTY_BUCKET {
                    let node = self.nodes[node_idx as usize];
                    if node.cell_x == cx && node.cell_y == cy {
                        let entry = self.entries[node.entry_idx as usize];
                        let dx = f64::from(entry.x) - f64::from(x);
                        let dy = f64::from(entry.y) - f64::from(y);
                        let dist_sq = dx * dx + dy * dy;
                        let limit = f64::from(max_radius) + f64::from(entry.radius);
                        if dist_sq <= limit * limit {
                            candidates.push((dist_sq, entry.id, node.entry_idx));
                        }
                    }
                    node_idx = node.next;
                }
            }
        }
        candidates.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        let mut prev_entry_idx = None;
        for (_, id, entry_idx) in candidates {
            if prev_entry_idx == Some(entry_idx) {
                continue;
            }
            prev_entry_idx = Some(entry_idx);
            if out.contains(&id) {
                continue;
            }
            out.push(id);
            if out.len() == k {
                break;
            }
        }
    }

    #[inline]
    fn cell_coord(&self, value: f32) -> i32 {
        let scaled = libm::floorf(value * self.inv_cell_size);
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

        // Verify clear() retains allocations and rebuilds cleanly.
        let cap_before = grid.entries.capacity();
        grid.clear();
        assert!(grid.is_empty());
        assert_eq!(grid.entries.capacity(), cap_before);
        grid.insert(7, 1.0, 2.0, 0.5).unwrap();
        grid.query_radius(1.0, 2.0, 0.5, &mut actual);
        assert_eq!(actual, vec![7]);
    }
}
