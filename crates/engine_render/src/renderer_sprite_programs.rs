//! Bounded deterministic LRU pipeline cache for compiled `ProgramDomain::Sprite` shaders.
//!
//! Two sprite shader assets that compile to the same WGSL (e.g. different labels or
//! parameter defaults) share one cached pipeline set without duplicating GPU shader
//! module or render pipeline compilation. Eviction is strictly LRU and bounded.

#[cfg(any(target_arch = "wasm32", feature = "native", test))]
use sha2::{Digest, Sha256};

pub const DEFAULT_SPRITE_PIPELINE_CACHE_CAPACITY: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpritePipelineCacheStats {
    pub entries: usize,
    pub capacity: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

#[cfg(any(target_arch = "wasm32", feature = "native", test))]
#[derive(Clone, Debug)]
struct CacheEntry<K, V> {
    key: K,
    value: V,
    last_used: u64,
}

/// Deterministic bounded LRU cache keyed by immutable compiled shader identity.
#[cfg(any(target_arch = "wasm32", feature = "native", test))]
pub struct BoundedPipelineCache<K, V> {
    capacity: usize,
    clock: u64,
    entries: Vec<CacheEntry<K, V>>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

#[cfg(any(target_arch = "wasm32", feature = "native", test))]
impl<K, V> Default for BoundedPipelineCache<K, V> {
    fn default() -> Self {
        Self::new(DEFAULT_SPRITE_PIPELINE_CACHE_CAPACITY)
    }
}

#[cfg(any(target_arch = "wasm32", feature = "native", test))]
impl<K, V> BoundedPipelineCache<K, V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            clock: 0,
            entries: Vec::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn stats(&self) -> SpritePipelineCacheStats {
        SpritePipelineCacheStats {
            entries: self.entries.len(),
            capacity: self.capacity,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }
}

#[cfg(any(target_arch = "wasm32", feature = "native", test))]
impl<K: PartialEq, V> BoundedPipelineCache<K, V> {
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let index = self.entries.iter().position(|entry| &entry.key == key)?;
        let tick = self.next_tick();
        self.entries[index].last_used = tick;
        self.hits = self.hits.saturating_add(1);
        Some(&self.entries[index].value)
    }

    #[cfg(any(target_arch = "wasm32", feature = "native"))]
    pub fn record_miss(&mut self) {
        self.misses = self.misses.saturating_add(1);
    }

    pub fn insert(&mut self, key: K, value: V) {
        let tick = self.next_tick();
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.key == key) {
            entry.value = value;
            entry.last_used = tick;
            return;
        }
        if self.entries.len() >= self.capacity
            && let Some((lru_index, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.last_used)
        {
            self.entries.swap_remove(lru_index);
            self.evictions = self.evictions.saturating_add(1);
        }
        self.entries.push(CacheEntry {
            key,
            value,
            last_used: tick,
        });
    }

    #[cfg(test)]
    pub fn get_or_insert_with<F: FnOnce() -> V>(&mut self, key: K, build: F) -> (&V, bool) {
        if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
            let tick = self.next_tick();
            self.entries[index].last_used = tick;
            self.hits = self.hits.saturating_add(1);
            return (&self.entries[index].value, true);
        }
        self.misses = self.misses.saturating_add(1);
        let value = build();
        self.insert(key, value);
        let entry = self
            .entries
            .last()
            .expect("inserted sprite pipeline cache entry");
        (&entry.value, false)
    }
}

/// Stable content key for a compiled `ProgramDomain::Sprite` WGSL payload + HDR flag.
#[cfg(any(target_arch = "wasm32", feature = "native", test))]
pub fn wgsl_cache_key(wgsl: &str, hdr: bool) -> ([u8; 32], bool) {
    let digest = Sha256::digest(wgsl.as_bytes());
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&digest);
    (hash, hdr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_pipeline_cache_reuses_hits_and_evicts_lru_deterministically() {
        let mut cache = BoundedPipelineCache::new(2);
        let mut compiled = 0u32;

        let (v, hit) = cache.get_or_insert_with("dissolve", || {
            compiled += 1;
            compiled
        });
        assert_eq!((*v, hit), (1, false));

        let (v, hit) = cache.get_or_insert_with("hit_flash", || {
            compiled += 1;
            compiled
        });
        assert_eq!((*v, hit), (2, false));

        // Re-access dissolve so hit_flash becomes the least-recently-used entry.
        let (v, hit) = cache.get_or_insert_with("dissolve", || {
            compiled += 1;
            compiled
        });
        assert_eq!((*v, hit), (1, true));
        assert_eq!(compiled, 2);

        // Inserting holo_foil must evict hit_flash (LRU) and retain dissolve.
        let (v, hit) = cache.get_or_insert_with("holo_foil", || {
            compiled += 1;
            compiled
        });
        assert_eq!((*v, hit), (3, false));
        assert_eq!(cache.stats().entries, 2);
        assert_eq!(cache.stats().evictions, 1);

        // dissolve is still resident (hit), hit_flash was evicted (miss).
        assert_eq!(cache.get(&"dissolve").copied(), Some(1));
        assert_eq!(cache.get(&"hit_flash"), None);

        let stats = cache.stats();
        assert_eq!(
            stats,
            SpritePipelineCacheStats {
                entries: 2,
                capacity: 2,
                hits: 2,
                misses: 3,
                evictions: 1,
            }
        );

        cache.clear();
        assert_eq!(cache.stats().entries, 0);
    }

    #[test]
    fn wgsl_cache_key_distinguishes_wgsl_and_hdr_mode() {
        let a_ldr = wgsl_cache_key("fn sprite_effect(i: SpriteInput) -> SpriteOutput {}", false);
        let a_ldr_2 = wgsl_cache_key("fn sprite_effect(i: SpriteInput) -> SpriteOutput {}", false);
        let a_hdr = wgsl_cache_key("fn sprite_effect(i: SpriteInput) -> SpriteOutput {}", true);
        let b_ldr = wgsl_cache_key(
            "fn sprite_effect(i: SpriteInput) -> SpriteOutput { }",
            false,
        );
        assert_eq!(a_ldr, a_ldr_2);
        assert_ne!(a_ldr, a_hdr);
        assert_ne!(a_ldr, b_ldr);
    }
}
