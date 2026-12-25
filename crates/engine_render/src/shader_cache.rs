//! Pure-safe content-hashed (`Sha256`) bounded LRU cache for compiled `wgpu::ShaderModule`s.
//!
//! Custom material programs, post effects, sprite programs, and lazy MSAA pipeline
//! rebuilds share already-compiled `Arc<wgpu::ShaderModule>` handles whenever identical
//! WGSL source is requested, avoiding redundant driver shader compilation.

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

/// Default bounded capacity of cached compiled shader modules.
pub const DEFAULT_SHADER_CACHE_CAPACITY: usize = 64;

/// Telemetry snapshot for [`ShaderModuleCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderModuleCacheStats {
    pub entries: usize,
    pub capacity: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// Stable content hash (`SHA-256`) of a WGSL source payload.
pub fn wgsl_content_hash(wgsl: &str) -> [u8; 32] {
    let digest = Sha256::digest(wgsl.as_bytes());
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&digest);
    hash
}

#[derive(Debug)]
struct CacheEntry<V> {
    value: Arc<V>,
    last_used: u64,
}

/// Deterministic bounded LRU cache keyed by WGSL `SHA-256` content digest.
#[derive(Debug)]
pub struct BoundedContentCache<V> {
    capacity: usize,
    clock: u64,
    entries: HashMap<[u8; 32], CacheEntry<V>>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl<V> Default for BoundedContentCache<V> {
    fn default() -> Self {
        Self::new(DEFAULT_SHADER_CACHE_CAPACITY)
    }
}

impl<V> BoundedContentCache<V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            clock: 0,
            entries: HashMap::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn stats(&self) -> ShaderModuleCacheStats {
        ShaderModuleCacheStats {
            entries: self.entries.len(),
            capacity: self.capacity,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    /// Look up `wgsl` by `SHA-256` hash; on miss compile via `compile` and insert,
    /// evicting the least-recently-used entry when at capacity.
    pub fn get_or_compile_with<F: FnOnce() -> V>(&mut self, wgsl: &str, compile: F) -> Arc<V> {
        let key = wgsl_content_hash(wgsl);
        if self.entries.contains_key(&key) {
            let tick = self.next_tick();
            let entry = self
                .entries
                .get_mut(&key)
                .expect("checked shader cache entry exists");
            entry.last_used = tick;
            self.hits = self.hits.saturating_add(1);
            return Arc::clone(&entry.value);
        }
        self.misses = self.misses.saturating_add(1);
        let value = Arc::new(compile());
        if self.entries.len() >= self.capacity
            && let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(&k, _)| k)
        {
            self.entries.remove(&lru_key);
            self.evictions = self.evictions.saturating_add(1);
        }
        let tick = self.next_tick();
        self.entries.insert(
            key,
            CacheEntry {
                value: Arc::clone(&value),
                last_used: tick,
            },
        );
        value
    }
}

/// Content-hashed bounded LRU cache of compiled `wgpu::ShaderModule`s.
pub struct ShaderModuleCache {
    inner: BoundedContentCache<wgpu::ShaderModule>,
}

impl Default for ShaderModuleCache {
    fn default() -> Self {
        Self::new(DEFAULT_SHADER_CACHE_CAPACITY)
    }
}

impl ShaderModuleCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: BoundedContentCache::new(capacity),
        }
    }

    /// Return a cached `Arc<wgpu::ShaderModule>` for `wgsl` or compile and cache it.
    pub fn get_or_compile(
        &mut self,
        device: &wgpu::Device,
        label: Option<&str>,
        wgsl: &str,
    ) -> Arc<wgpu::ShaderModule> {
        self.inner.get_or_compile_with(wgsl, || {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label,
                source: wgpu::ShaderSource::Wgsl(wgsl.into()),
            })
        })
    }

    #[inline]
    pub fn stats(&self) -> ShaderModuleCacheStats {
        self.inner.stats()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_cache_hit_miss_accounting_and_lru_eviction() {
        let mut cache: BoundedContentCache<u32> = BoundedContentCache::new(3);
        let mut compiles = 0u32;

        let wgsl_a = "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4(0.0); }";
        let wgsl_b = "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4(1.0); }";
        let wgsl_c = "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4(2.0); }";
        let wgsl_d = "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4(3.0); }";

        // Three initial misses populate capacity=3.
        let a1 = cache.get_or_compile_with(wgsl_a, || {
            compiles += 1;
            compiles
        });
        let b1 = cache.get_or_compile_with(wgsl_b, || {
            compiles += 1;
            compiles
        });
        let c1 = cache.get_or_compile_with(wgsl_c, || {
            compiles += 1;
            compiles
        });
        assert_eq!((*a1, *b1, *c1), (1, 2, 3));
        assert_eq!(cache.len(), 3);
        assert_eq!(
            cache.stats(),
            ShaderModuleCacheStats {
                entries: 3,
                capacity: 3,
                hits: 0,
                misses: 3,
                evictions: 0,
            }
        );

        // Re-fetching A returns the exact same Arc without recompiling and promotes A past B.
        let a2 = cache.get_or_compile_with(wgsl_a, || {
            compiles += 1;
            compiles
        });
        assert!(Arc::ptr_eq(&a1, &a2));
        assert_eq!(compiles, 3);
        assert_eq!(cache.stats().hits, 1);

        // Inserting D at capacity evicts B (the LRU entry), preserving A and C.
        let d1 = cache.get_or_compile_with(wgsl_d, || {
            compiles += 1;
            compiles
        });
        assert_eq!(*d1, 4);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.stats().evictions, 1);

        // A and C are still resident hits.
        let a3 = cache.get_or_compile_with(wgsl_a, || {
            compiles += 1;
            compiles
        });
        let c2 = cache.get_or_compile_with(wgsl_c, || {
            compiles += 1;
            compiles
        });
        assert!(Arc::ptr_eq(&a1, &a3));
        assert!(Arc::ptr_eq(&c1, &c2));
        assert_eq!(compiles, 4);

        // B was evicted, so fetching B again is a miss and evicts D (LRU among A, C, D).
        let b2 = cache.get_or_compile_with(wgsl_b, || {
            compiles += 1;
            compiles
        });
        assert_eq!(*b2, 5);
        assert!(!Arc::ptr_eq(&b1, &b2));
        assert_eq!(
            cache.stats(),
            ShaderModuleCacheStats {
                entries: 3,
                capacity: 3,
                hits: 3,
                misses: 5,
                evictions: 2,
            }
        );

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn shader_cache_content_hash_is_deterministic_and_distinct() {
        let h1 = wgsl_content_hash("fn f() -> f32 { return 1.0; }");
        let h2 = wgsl_content_hash("fn f() -> f32 { return 1.0; }");
        let h3 = wgsl_content_hash("fn f() -> f32 { return 2.0; }");
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }
}
