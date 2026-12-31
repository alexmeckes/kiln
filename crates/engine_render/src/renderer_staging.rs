//! Owned upload data only; never retain scene references or draw-list identities.
use serde_json::{Value, json};
pub(super) const PER_BUFFER_LIMIT: usize = 2 * 1024 * 1024;

/// Maximum elements of `T` that fit inside `PER_BUFFER_LIMIT` without triggering a trim.
pub(super) const fn max_elements<T>() -> usize {
    match PER_BUFFER_LIMIT.checked_div(std::mem::size_of::<T>()) {
        Some(0) => 1,
        Some(count) => count,
        None => usize::MAX,
    }
}

/// Reserve room for `total_len` elements while capping geometric growth at
/// [`max_elements`] whenever `total_len <= max_elements::<T>()`.
/// Prevents standard 2x `Vec` doubling from overshooting `PER_BUFFER_LIMIT`
/// (e.g. growing from 60% to 95% of the lane budget) and triggering spurious
/// trim-to-zero reallocations on subsequent frames. Oversized draws reserve
/// exact capacity so they never double transient memory before trimming.
pub(super) fn reserve_bounded<T>(buffer: &mut Vec<T>, total_len: usize) {
    if buffer.capacity() >= total_len {
        return;
    }
    let cap_limit = max_elements::<T>();
    let target = if total_len <= cap_limit {
        buffer
            .capacity()
            .saturating_mul(2)
            .max(total_len)
            .min(cap_limit)
    } else {
        total_len
    };
    buffer.reserve_exact(target.saturating_sub(buffer.len()));
}
/// `Vec::push` whose doubling stops at [`max_elements`], so a buffer that fits the limit is
/// never grown past it and trimmed. Past the limit it grows like a plain `Vec`.
pub(super) fn push_bounded<T>(buffer: &mut Vec<T>, value: T) {
    if buffer.len() == buffer.capacity() && buffer.len() < max_elements::<T>() {
        reserve_bounded(buffer, buffer.len() + 1);
    }
    buffer.push(value);
}
pub(super) struct Buffers<M, Q> {
    pub meshes: Vec<M>,
    pub sprites: Vec<Q>,
    pub billboards: Vec<Q>,
}
impl<M, Q> Default for Buffers<M, Q> {
    fn default() -> Self {
        Self {
            meshes: Vec::new(),
            sprites: Vec::new(),
            billboards: Vec::new(),
        }
    }
}
impl<M, Q> Buffers<M, Q> {
    fn capacities(&self) -> [usize; 3] {
        [
            self.meshes.capacity(),
            self.sprites.capacity(),
            self.billboards.capacity(),
        ]
    }
    fn lengths(&self) -> [usize; 3] {
        [self.meshes.len(), self.sprites.len(), self.billboards.len()]
    }
}
pub(super) struct Pool<M, Q> {
    buffers: Buffers<M, Q>,
    leased_capacities: [usize; 3],
    growth_views: [u64; 3],
    trims: [u64; 3],
    last_lengths: [usize; 3],
    last_success: bool,
}
impl<M, Q> Default for Pool<M, Q> {
    fn default() -> Self {
        Self {
            buffers: Buffers::default(),
            leased_capacities: [0; 3],
            growth_views: [0; 3],
            trims: [0; 3],
            last_lengths: [0; 3],
            last_success: true,
        }
    }
}
fn recycle<T>(buffer: &mut Vec<T>) -> bool {
    buffer.clear();
    if buffer.capacity() * std::mem::size_of::<T>() > PER_BUFFER_LIMIT {
        // Oversized valid draws are allowed, but cannot pin their high-water mark.
        *buffer = Vec::new();
        true
    } else {
        false
    }
}
impl<M, Q> Pool<M, Q> {
    pub fn take(&mut self) -> Buffers<M, Q> {
        self.leased_capacities = self.buffers.capacities();
        std::mem::take(&mut self.buffers)
    }
    pub fn finish(&mut self, buffers: Buffers<M, Q>, success: bool) {
        self.finish_preserving_meshes(buffers, 0, success);
    }
    pub fn finish_preserving_meshes(
        &mut self,
        mut buffers: Buffers<M, Q>,
        preserve_mesh_len: usize,
        success: bool,
    ) {
        for (index, capacity) in buffers.capacities().into_iter().enumerate() {
            if capacity > self.leased_capacities[index] {
                self.growth_views[index] = self.growth_views[index].saturating_add(1);
            }
        }
        self.last_lengths = buffers.lengths();
        self.last_success = success;
        if success && preserve_mesh_len > 0 && preserve_mesh_len <= buffers.meshes.len() {
            buffers.meshes.truncate(preserve_mesh_len);
        } else if recycle(&mut buffers.meshes) {
            self.trims[0] = self.trims[0].saturating_add(1);
        }
        let trimmed = [
            recycle(&mut buffers.sprites),
            recycle(&mut buffers.billboards),
        ];
        for (index, trimmed) in trimmed.into_iter().enumerate() {
            self.trims[index + 1] = self.trims[index + 1].saturating_add(u64::from(trimmed));
        }
        self.buffers = buffers;
    }
    pub fn clear_preserved_meshes(&mut self) {
        if !self.buffers.meshes.is_empty() && recycle(&mut self.buffers.meshes) {
            self.trims[0] = self.trims[0].saturating_add(1);
        }
    }
    pub fn receipt(&self) -> Value {
        let sizes = [
            std::mem::size_of::<M>(),
            std::mem::size_of::<Q>(),
            std::mem::size_of::<Q>(),
        ];
        let bytes: [usize; 3] = std::array::from_fn(|i| self.buffers.capacities()[i] * sizes[i]);
        json!({"lanes":["meshes","sprites","billboards"],"per_buffer_limit_bytes":PER_BUFFER_LIMIT,"limit_bytes":PER_BUFFER_LIMIT*3,"retained_bytes":bytes,"lengths":self.buffers.lengths(),"growth_views":self.growth_views,"trims":self.trims,"last_view_lengths":self.last_lengths,"last_view_success":self.last_success})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct DummyQuad([f32; 40]); // 160 bytes, matching sprites::Instance

    #[test]
    fn wave46_reserve_bounded_prevents_doubling_overshoot_trims_and_caps_oversized() {
        let max_quads = max_elements::<DummyQuad>();
        assert_eq!(max_quads, PER_BUFFER_LIMIT / 160);
        let mut pool: Pool<[u8; 64], DummyQuad> = Pool::default();

        // View 1: 60% of lane cap.
        let count_a = (max_quads * 6) / 10;
        let mut bufs = pool.take();
        reserve_bounded(&mut bufs.sprites, count_a);
        bufs.sprites.resize(count_a, DummyQuad([0.0; 40]));
        pool.finish(bufs, true);
        assert_eq!(pool.trims, [0, 0, 0]);
        assert_eq!(pool.growth_views, [0, 1, 0]);

        // View 2: 95% of lane cap (standard Vec::reserve would double 60% -> 120% and trim!).
        let count_b = (max_quads * 95) / 100;
        let mut bufs = pool.take();
        reserve_bounded(&mut bufs.sprites, count_b);
        assert!(
            bufs.sprites.capacity() <= max_quads,
            "bounded reserve must never overshoot max_elements ({} > {})",
            bufs.sprites.capacity(),
            max_quads
        );
        bufs.sprites.resize(count_b, DummyQuad([0.0; 40]));
        pool.finish(bufs, true);
        assert_eq!(
            pool.trims,
            [0, 0, 0],
            "growing from 60% to 95% of PER_BUFFER_LIMIT must trigger zero trims"
        );

        // View 3: steady-state 95% reuses retained buffer with zero growth and zero trims.
        let retained_cap = pool.buffers.sprites.capacity();
        let mut bufs = pool.take();
        reserve_bounded(&mut bufs.sprites, count_b);
        bufs.sprites.resize(count_b, DummyQuad([0.0; 40]));
        assert_eq!(bufs.sprites.capacity(), retained_cap);
        pool.finish(bufs, true);
        assert_eq!(pool.trims, [0, 0, 0]);
        assert_eq!(pool.growth_views, [0, 2, 0]);

        // View 4: oversized draw (> PER_BUFFER_LIMIT) reserves exact capacity and trims on finish.
        let oversized = max_quads + 128;
        let mut bufs = pool.take();
        reserve_bounded(&mut bufs.sprites, oversized);
        assert!(bufs.sprites.capacity() >= oversized);
        assert!(bufs.sprites.capacity() < oversized * 2);
        bufs.sprites.resize(oversized, DummyQuad([0.0; 40]));
        pool.finish(bufs, true);
        assert_eq!(pool.trims, [0, 1, 0]);
        assert_eq!(pool.buffers.sprites.capacity(), 0);
    }

    #[test]
    fn push_bounded_stops_doubling_at_the_limit() {
        let max_quads = max_elements::<DummyQuad>();
        let mut buffer = Vec::new();
        buffer.reserve_exact((max_quads * 6) / 10);
        buffer.resize(buffer.capacity(), DummyQuad([0.0; 40]));
        push_bounded(&mut buffer, DummyQuad([0.0; 40]));
        assert!(buffer.capacity() <= max_quads);

        buffer.resize(max_quads, DummyQuad([0.0; 40]));
        let mut capacity = buffer.capacity();
        let mut growths = 0;
        for _ in 0..max_quads {
            push_bounded(&mut buffer, DummyQuad([0.0; 40]));
            if buffer.capacity() != capacity {
                capacity = buffer.capacity();
                growths += 1;
            }
        }
        assert!(
            growths <= 2,
            "past the limit growth is geometric: {growths}"
        );
    }
}
