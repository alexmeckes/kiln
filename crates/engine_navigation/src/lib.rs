//! Deterministic 3D navigation meshes, 2D weighted grid navigation, off-mesh links,
//! mold-runtime navmesh adapters, and bounded routing jobs.
#![forbid(unsafe_code)]

pub mod crowd_avoidance;
pub mod flow_field;
pub mod grid;
pub mod moldpack_nav;
pub mod navigation;
pub mod navigation2d;
mod navigation_links;
mod navigation_mesh_prepare;
pub mod navigation_prepare;
pub mod navmesh_bake;

pub use crowd_avoidance::{
    CrowdAgent, CrowdAvoidanceConfig, CrowdAvoidanceSolver, CrowdAvoidanceWorkspace,
    PARALLEL_CROWD_AVOIDANCE_THRESHOLD,
};
pub use flow_field::{FlowField2d, FlowField3d, quantize_goal_2d, quantize_goal_3d};
pub use grid::*;
pub use moldpack_nav::{MoldNavQuery, navmesh_to_kiln_navigation_mesh};
pub use navigation::*;
pub use navigation_links::{
    MAX_NAVIGATION_LINKS, NavigationLink, NavigationLinkKind, NavigationTraversalCapabilities,
    navigation_link_flight,
};
pub use navigation_mesh_prepare::{
    NavigationMeshBlocker, NavigationTriangleRecipe, PreparedTriangleNavigation,
    prepare_triangle_navigation,
};
pub use navigation_prepare::*;
pub use navigation2d::*;
pub use navmesh_bake::{
    BakedNavMesh, BakedNavPortal, BakedNavRegion, NavMeshBakeConfig, bake_navmesh_from_triangles,
};

struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn json_byte_len<T: serde::Serialize>(value: &T) -> Result<usize, String> {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value).map_err(|e| e.to_string())?;
    Ok(counter.0)
}

type SourceHashEntry<K> = (Box<K>, String);

pub(crate) struct SourceHashCache<K> {
    entries: std::sync::OnceLock<std::sync::Mutex<Vec<SourceHashEntry<K>>>>,
}

impl<K> SourceHashCache<K> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn get_or_compute<Q: ?Sized>(
        &self,
        key: &Q,
        matches: impl Fn(&K, &Q) -> bool,
        to_owned: impl FnOnce(&Q) -> K,
        compute: impl FnOnce(&Q) -> Result<String, String>,
    ) -> Result<String, String> {
        const CAPACITY: usize = 64;
        let cache = self
            .entries
            .get_or_init(|| std::sync::Mutex::new(Vec::new()));
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
                let last = entries.len() - 1;
                if pos != last {
                    let entry = entries.remove(pos);
                    entries.push(entry);
                }
                return Ok(entries[last].1.clone());
            }
        }
        let hash = compute(key)?;
        let owned = Box::new(to_owned(key));
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
            let last = entries.len() - 1;
            if pos != last {
                let entry = entries.remove(pos);
                entries.push(entry);
            }
            return Ok(entries[last].1.clone());
        }
        if entries.len() == CAPACITY {
            entries.remove(0);
        }
        entries.push((owned, hash.clone()));
        Ok(hash)
    }
}

#[doc(hidden)]
pub mod __navigation_internal {
    use engine_core::EngineBuilder;
    use engine_model::{Diagnostic, Scene};

    pub fn navigation_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::navigation::register(builder)
    }

    pub fn navigation2d_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::navigation2d::register(builder)
    }

    pub fn grid_validate_scene(scene: &Scene) -> Vec<Diagnostic> {
        crate::grid::validate_scene(scene)
    }
}
