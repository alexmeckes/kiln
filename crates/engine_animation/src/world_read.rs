//! Read-only world abstraction shared by serial (`EngineWorld`) and parallel
//! (`ReadWorld`) animation, IK, root-motion, and observation helpers.
use engine_core::{Component, EngineWorld, EntityHandle, ReadWorld, Transform};
use glam::Mat4;

pub(crate) trait AnimWorldRead {
    fn tick(&self) -> u64;
    fn world_instance_id(&self) -> u64;
    fn world_swap_epoch(&self) -> u64;
    fn topology_epoch(&self) -> u64;
    fn persistent_epoch(&self) -> u64;
    fn asset_ref_epoch(&self) -> u64;
    fn has_component_type<T: Component>(&self) -> bool;
    fn get<T: Component>(&self, id: &str) -> Result<Option<&T>, String>;
    fn get_by_handle<T: Component>(&self, handle: EntityHandle) -> Result<Option<&T>, String>;
    fn entity_handle(&self, id: &str) -> Result<Option<EntityHandle>, String>;
    fn entity_id(&self, handle: EntityHandle) -> Result<Option<&str>, String>;
    fn parent(&self, id: &str) -> Result<Option<&str>, String>;
    fn parent_handle(&self, handle: EntityHandle) -> Result<Option<EntityHandle>, String>;
    fn contains(&self, id: &str) -> Result<bool, String>;
    fn ids(&self) -> Result<Vec<String>, String>;
    fn query<T: Component>(&self) -> Result<Vec<String>, String>;
    fn world_matrix(&self, id: &str) -> Result<Mat4, String>;
    fn world_transform(&self, id: &str) -> Result<Transform, String>;
    fn for_each<T: Component>(&self, f: impl FnMut(&str, &T)) -> Result<(), String>;
    fn for_each_handle<T: Component>(&self, f: impl FnMut(EntityHandle, &T)) -> Result<(), String>;
}

impl AnimWorldRead for EngineWorld {
    #[inline]
    fn tick(&self) -> u64 {
        EngineWorld::tick(self)
    }
    #[inline]
    fn world_instance_id(&self) -> u64 {
        EngineWorld::world_instance_id(self)
    }
    #[inline]
    fn world_swap_epoch(&self) -> u64 {
        EngineWorld::world_swap_epoch(self)
    }
    #[inline]
    fn topology_epoch(&self) -> u64 {
        EngineWorld::topology_epoch(self)
    }
    #[inline]
    fn persistent_epoch(&self) -> u64 {
        EngineWorld::persistent_epoch(self)
    }
    #[inline]
    fn asset_ref_epoch(&self) -> u64 {
        EngineWorld::asset_ref_epoch(self)
    }
    #[inline]
    fn has_component_type<T: Component>(&self) -> bool {
        EngineWorld::has_component_type::<T>(self)
    }
    #[inline]
    fn get<T: Component>(&self, id: &str) -> Result<Option<&T>, String> {
        Ok(EngineWorld::get::<T>(self, id))
    }
    #[inline]
    fn get_by_handle<T: Component>(&self, handle: EntityHandle) -> Result<Option<&T>, String> {
        Ok(EngineWorld::get_by_handle::<T>(self, handle))
    }
    #[inline]
    fn entity_handle(&self, id: &str) -> Result<Option<EntityHandle>, String> {
        Ok(EngineWorld::entity_handle(self, id))
    }
    #[inline]
    fn entity_id(&self, handle: EntityHandle) -> Result<Option<&str>, String> {
        Ok(EngineWorld::entity_id(self, handle))
    }
    #[inline]
    fn parent(&self, id: &str) -> Result<Option<&str>, String> {
        Ok(EngineWorld::parent(self, id))
    }
    #[inline]
    fn parent_handle(&self, handle: EntityHandle) -> Result<Option<EntityHandle>, String> {
        Ok(EngineWorld::parent_handle(self, handle))
    }
    #[inline]
    fn contains(&self, id: &str) -> Result<bool, String> {
        Ok(EngineWorld::contains(self, id))
    }
    #[inline]
    fn ids(&self) -> Result<Vec<String>, String> {
        Ok(EngineWorld::ids(self))
    }
    #[inline]
    fn query<T: Component>(&self) -> Result<Vec<String>, String> {
        Ok(EngineWorld::query::<T>(self))
    }
    #[inline]
    fn world_matrix(&self, id: &str) -> Result<Mat4, String> {
        EngineWorld::world_matrix(self, id)
    }
    #[inline]
    fn world_transform(&self, id: &str) -> Result<Transform, String> {
        EngineWorld::world_transform(self, id)
    }
    #[inline]
    fn for_each<T: Component>(&self, mut f: impl FnMut(&str, &T)) -> Result<(), String> {
        for (id, value) in EngineWorld::iter::<T>(self) {
            f(id, value);
        }
        Ok(())
    }
    #[inline]
    fn for_each_handle<T: Component>(
        &self,
        mut f: impl FnMut(EntityHandle, &T),
    ) -> Result<(), String> {
        for (handle, value) in EngineWorld::iter_handles::<T>(self) {
            f(handle, value);
        }
        Ok(())
    }
}

impl AnimWorldRead for ReadWorld<'_> {
    #[inline]
    fn tick(&self) -> u64 {
        ReadWorld::tick(self)
    }
    #[inline]
    fn world_instance_id(&self) -> u64 {
        ReadWorld::world_instance_id(self)
    }
    #[inline]
    fn world_swap_epoch(&self) -> u64 {
        ReadWorld::world_swap_epoch(self)
    }
    #[inline]
    fn topology_epoch(&self) -> u64 {
        ReadWorld::topology_epoch(self)
    }
    #[inline]
    fn persistent_epoch(&self) -> u64 {
        ReadWorld::persistent_epoch(self)
    }
    #[inline]
    fn asset_ref_epoch(&self) -> u64 {
        ReadWorld::asset_ref_epoch(self)
    }
    #[inline]
    fn has_component_type<T: Component>(&self) -> bool {
        ReadWorld::has_component_type::<T>(self)
    }
    #[inline]
    fn get<T: Component>(&self, id: &str) -> Result<Option<&T>, String> {
        ReadWorld::get::<T>(self, id)
    }
    #[inline]
    fn get_by_handle<T: Component>(&self, handle: EntityHandle) -> Result<Option<&T>, String> {
        ReadWorld::get_by_handle::<T>(self, handle)
    }
    #[inline]
    fn entity_handle(&self, id: &str) -> Result<Option<EntityHandle>, String> {
        ReadWorld::entity_handle(self, id)
    }
    #[inline]
    fn entity_id(&self, handle: EntityHandle) -> Result<Option<&str>, String> {
        ReadWorld::entity_id(self, handle)
    }
    #[inline]
    fn parent(&self, id: &str) -> Result<Option<&str>, String> {
        ReadWorld::parent(self, id)
    }
    #[inline]
    fn parent_handle(&self, handle: EntityHandle) -> Result<Option<EntityHandle>, String> {
        let Some(id) = ReadWorld::entity_id(self, handle)? else {
            return Ok(None);
        };
        let Some(parent_id) = ReadWorld::parent(self, id)? else {
            return Ok(None);
        };
        ReadWorld::entity_handle(self, parent_id)
    }
    #[inline]
    fn contains(&self, id: &str) -> Result<bool, String> {
        ReadWorld::contains(self, id)
    }
    #[inline]
    fn ids(&self) -> Result<Vec<String>, String> {
        ReadWorld::ids(self)
    }
    #[inline]
    fn query<T: Component>(&self) -> Result<Vec<String>, String> {
        ReadWorld::query::<T>(self)
    }
    #[inline]
    fn world_matrix(&self, id: &str) -> Result<Mat4, String> {
        ReadWorld::world_matrix(self, id)
    }
    #[inline]
    fn world_transform(&self, id: &str) -> Result<Transform, String> {
        ReadWorld::world_transform(self, id)
    }
    #[inline]
    fn for_each<T: Component>(&self, mut f: impl FnMut(&str, &T)) -> Result<(), String> {
        for (id, value) in ReadWorld::iter::<T>(self)? {
            f(id, value);
        }
        Ok(())
    }
    #[inline]
    fn for_each_handle<T: Component>(
        &self,
        mut f: impl FnMut(EntityHandle, &T),
    ) -> Result<(), String> {
        for (handle, value) in ReadWorld::iter_handles::<T>(self)? {
            f(handle, value);
        }
        Ok(())
    }
}
