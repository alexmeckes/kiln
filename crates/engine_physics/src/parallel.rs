//! Deterministic data-parallel helpers backed by the shared [`engine_model::parallel`]
//! persistent worker pool (single process-wide pool across all runtime crates), plus
//! the bounded dedicated Rayon thread pool bound to Rapier3D's deterministic parallel
//! solver on native targets.

pub use engine_model::parallel::{
    for_each_chunk_mut, try_for_each_chunk_mut, try_map_indexed, worker_count,
};

#[cfg(not(target_arch = "wasm32"))]
mod rapier_pool {
    use std::sync::{Arc, OnceLock};

    static RAPIER3D_POOL: OnceLock<Arc<rapier3d::rayon::ThreadPool>> = OnceLock::new();

    /// Build a dedicated Rayon thread pool with `num_threads` workers (clamped to `>= 1`).
    pub(crate) fn build_rapier_thread_pool(
        num_threads: usize,
    ) -> Result<Arc<rapier3d::rayon::ThreadPool>, rapier3d::rayon::ThreadPoolBuildError> {
        let threads = num_threads.max(1);
        rapier3d::rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("kiln-rapier3d-{i}"))
            .build()
            .map(Arc::new)
    }

    /// Return the process-wide bounded Rayon thread pool for Rapier3D, sized to
    /// [`super::worker_count()`] (at most `engine_model::parallel::MAX_WORKERS`).
    pub(crate) fn shared_rapier_thread_pool() -> Arc<rapier3d::rayon::ThreadPool> {
        Arc::clone(RAPIER3D_POOL.get_or_init(|| {
            build_rapier_thread_pool(super::worker_count())
                .expect("failed to build shared Rapier3D Rayon thread pool")
        }))
    }

    /// Ensure `world` has a dedicated Rayon pool bound so it never falls back to the
    /// unbounded global Rayon pool. Preserves any pool explicitly configured on `world`.
    #[inline]
    pub(crate) fn ensure_rapier_thread_pool(world: &mut rapier3d::prelude::PhysicsWorld) {
        if world.num_threads().is_none() {
            world.set_thread_pool(Some(shared_rapier_thread_pool()));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use rapier_pool::ensure_rapier_thread_pool;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use rapier_pool::{build_rapier_thread_pool, shared_rapier_thread_pool};

#[cfg(target_arch = "wasm32")]
#[inline]
pub(crate) fn ensure_rapier_thread_pool(_world: &mut rapier3d::prelude::PhysicsWorld) {}
