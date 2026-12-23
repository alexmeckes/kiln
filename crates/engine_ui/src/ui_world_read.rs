//! Read-only world and source abstractions shared by serial (`EngineWorld` / `Scene`)
//! and parallel (`ReadWorld`) UI focus, control, widget, drag/drop, and locale helpers.
use crate::UiElement;
use crate::ui_source::{UiComponent, UiSource, checked_live_component};
use engine_core::{Component, EngineWorld, ReadWorld};
use std::borrow::Cow;

/// Read-only world access shared by serial (`EngineWorld`) and parallel (`ReadWorld`)
/// UI systems.
pub(crate) trait UiWorldRead: UiReadView {
    fn tick(&self) -> u64;
    fn has_component_type<T: Component>(&self) -> bool;
    fn get<T: Component>(&self, id: &str) -> Result<Option<&T>, String>;
    fn resource<T: 'static>(&self) -> Result<Option<&T>, String>;
    fn entity_generation(&self, id: &str) -> Result<Option<u64>, String>;
    fn for_each<T: Component>(&self, f: impl FnMut(&str, &T)) -> Result<(), String>;
}

/// Read-only UI element/component view shared across authored `Scene`, live
/// `EngineWorld`, and parallel `ReadWorld` callers.
pub(crate) trait UiReadView {
    fn contains_entity(&self, id: &str) -> Result<bool, String>;
    fn has_ui_entity(&self, id: &str) -> Result<bool, String>;
    fn may_have_component_type<T: Component>(&self) -> bool;
    fn ui_ids_bounded(&self) -> Result<Vec<&str>, String>;
    fn component_checked<T: UiComponent>(
        &self,
        id: &str,
        name: &str,
    ) -> Result<Option<Cow<'_, T>>, String>;
}

impl UiReadView for UiSource<'_> {
    #[inline]
    fn contains_entity(&self, id: &str) -> Result<bool, String> {
        Ok(self.contains(id))
    }

    #[inline]
    fn has_ui_entity(&self, id: &str) -> Result<bool, String> {
        Ok(self.has_ui(id))
    }

    #[inline]
    fn may_have_component_type<T: Component>(&self) -> bool {
        match self {
            UiSource::Scene(_) => true,
            UiSource::World(world) => world.has_component_type::<T>(),
        }
    }

    #[inline]
    fn ui_ids_bounded(&self) -> Result<Vec<&str>, String> {
        Ok(self.ui_ids())
    }

    #[inline]
    fn component_checked<T: UiComponent>(
        &self,
        id: &str,
        name: &str,
    ) -> Result<Option<Cow<'_, T>>, String> {
        self.component::<T>(id, name)
    }
}

impl UiReadView for EngineWorld {
    #[inline]
    fn contains_entity(&self, id: &str) -> Result<bool, String> {
        Ok(EngineWorld::get::<UiElement>(self, id).is_some())
    }

    #[inline]
    fn has_ui_entity(&self, id: &str) -> Result<bool, String> {
        Ok(EngineWorld::get::<UiElement>(self, id).is_some())
    }

    #[inline]
    fn may_have_component_type<T: Component>(&self) -> bool {
        EngineWorld::has_component_type::<T>(self)
    }

    #[inline]
    fn ui_ids_bounded(&self) -> Result<Vec<&str>, String> {
        Ok(EngineWorld::iter::<UiElement>(self)
            .map(|(id, _)| id)
            .take(crate::MAX_UI_ELEMENTS + 1)
            .collect())
    }

    #[inline]
    fn component_checked<T: UiComponent>(
        &self,
        id: &str,
        _name: &str,
    ) -> Result<Option<Cow<'_, T>>, String> {
        if EngineWorld::get::<UiElement>(self, id).is_none() {
            return Ok(None);
        }
        EngineWorld::get::<T>(self, id)
            .map(checked_live_component)
            .transpose()
    }
}

impl UiReadView for ReadWorld<'_> {
    #[inline]
    fn contains_entity(&self, id: &str) -> Result<bool, String> {
        Ok(ReadWorld::get::<UiElement>(self, id)?.is_some())
    }

    #[inline]
    fn has_ui_entity(&self, id: &str) -> Result<bool, String> {
        Ok(ReadWorld::get::<UiElement>(self, id)?.is_some())
    }

    #[inline]
    fn may_have_component_type<T: Component>(&self) -> bool {
        ReadWorld::has_component_type::<T>(self)
    }

    #[inline]
    fn ui_ids_bounded(&self) -> Result<Vec<&str>, String> {
        Ok(ReadWorld::iter::<UiElement>(self)?
            .map(|(id, _)| id)
            .take(crate::MAX_UI_ELEMENTS + 1)
            .collect())
    }

    #[inline]
    fn component_checked<T: UiComponent>(
        &self,
        id: &str,
        _name: &str,
    ) -> Result<Option<Cow<'_, T>>, String> {
        if ReadWorld::get::<UiElement>(self, id)?.is_none() {
            return Ok(None);
        }
        ReadWorld::get::<T>(self, id)?
            .map(checked_live_component)
            .transpose()
    }
}

impl UiWorldRead for EngineWorld {
    #[inline]
    fn tick(&self) -> u64 {
        EngineWorld::tick(self)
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
    fn resource<T: 'static>(&self) -> Result<Option<&T>, String> {
        Ok(EngineWorld::resource::<T>(self))
    }

    #[inline]
    fn entity_generation(&self, id: &str) -> Result<Option<u64>, String> {
        Ok(EngineWorld::entity_lifetime(self, id).map(|l| l.generation))
    }

    #[inline]
    fn for_each<T: Component>(&self, mut f: impl FnMut(&str, &T)) -> Result<(), String> {
        for (id, value) in EngineWorld::iter::<T>(self) {
            f(id, value);
        }
        Ok(())
    }
}

impl UiWorldRead for ReadWorld<'_> {
    #[inline]
    fn tick(&self) -> u64 {
        ReadWorld::tick(self)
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
    fn resource<T: 'static>(&self) -> Result<Option<&T>, String> {
        ReadWorld::resource::<T>(self)
    }

    #[inline]
    fn entity_generation(&self, id: &str) -> Result<Option<u64>, String> {
        Ok(ReadWorld::entity_lifetime(self, id)?.map(|l| l.generation))
    }

    #[inline]
    fn for_each<T: Component>(&self, mut f: impl FnMut(&str, &T)) -> Result<(), String> {
        for (id, value) in ReadWorld::iter::<T>(self)? {
            f(id, value);
        }
        Ok(())
    }
}
