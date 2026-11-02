//! Owned upload data only; never retain scene references or draw-list identities.
use serde_json::{Value, json};
pub(super) const PER_BUFFER_LIMIT: usize = 2 * 1024 * 1024;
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
    pub fn finish(&mut self, mut buffers: Buffers<M, Q>, success: bool) {
        for (index, capacity) in buffers.capacities().into_iter().enumerate() {
            if capacity > self.leased_capacities[index] {
                self.growth_views[index] = self.growth_views[index].saturating_add(1);
            }
        }
        self.last_lengths = buffers.lengths();
        self.last_success = success;
        let trimmed = [
            recycle(&mut buffers.meshes),
            recycle(&mut buffers.sprites),
            recycle(&mut buffers.billboards),
        ];
        for (index, trimmed) in trimmed.into_iter().enumerate() {
            self.trims[index] = self.trims[index].saturating_add(u64::from(trimmed));
        }
        self.buffers = buffers;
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
