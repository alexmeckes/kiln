//! Transient adapters for the shared UI algorithms. Authored JSON is decoded on
//! demand; live components are borrowed for one immutable world observation.
//! There is no retained cache or lifecycle/invalidation state here.
use crate::{UI, UI_CONTROL, UI_LAYOUT, UI_TEXT, UiControl, UiElement, UiLayout, UiState, UiText};
use crate::{UI_WIDGET, UiWidget, UiWidgetState};
use engine_core::{Component, EngineWorld};
use engine_model::{Scene, ValidationContext};
use serde::{Serialize, de::DeserializeOwned};
use std::borrow::Cow;
use std::ops::Deref;
use std::rc::Rc;

pub(crate) enum UiRef<'a, T> {
    Borrowed(&'a T),
    Cached(Rc<T>),
    Owned(T),
}

impl<T> Deref for UiRef<'_, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(value) => value,
            Self::Cached(value) => value,
            Self::Owned(value) => value,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct UiReadSource<'a, 'scene> {
    source: UiSource<'a>,
    context: Option<&'a ValidationContext<'scene>>,
}

impl<'a> From<UiSource<'a>> for UiReadSource<'a, 'a> {
    fn from(source: UiSource<'a>) -> Self {
        Self {
            source,
            context: None,
        }
    }
}

impl<'a, 'scene> UiReadSource<'a, 'scene> {
    pub(crate) fn validation(context: &'a ValidationContext<'scene>) -> Self
    where
        'scene: 'a,
    {
        Self {
            source: UiSource::Scene(context.scene()),
            context: Some(context),
        }
    }

    pub(crate) fn ui_source(self) -> UiSource<'a> {
        self.source
    }

    pub(crate) fn ui_ids(self) -> Vec<&'a str> {
        self.source.ui_ids()
    }

    pub(crate) fn layout_ids(self, ui_ids: &[&'a str]) -> impl Iterator<Item = &'a str> {
        self.source.layout_ids(ui_ids)
    }

    pub(crate) fn has_ui(self, id: &str) -> bool {
        self.source.has_ui(id)
    }

    pub(crate) fn has_layout_or_control(self, id: &str) -> bool {
        self.source.has_layout_or_control(id)
    }

    pub(crate) fn component<T: UiComponent>(
        self,
        id: &str,
        name: &str,
    ) -> Result<Option<Cow<'a, T>>, String> {
        if let Some(context) = self.context {
            if let Some(live) = context.runtime_component::<T>(id, name) {
                return Ok(Some(Cow::Borrowed(live)));
            }
            return context
                .decode::<T>(id, name)
                .map(|opt| opt.map(|rc| Cow::Owned((*rc).clone())));
        }
        self.source.component::<T>(id, name)
    }

    pub(crate) fn cached_component<T: Component + DeserializeOwned + 'static>(
        self,
        id: &str,
        name: &str,
    ) -> Result<Option<UiRef<'a, T>>, String> {
        if let Some(context) = self.context {
            if let Some(live) = context.runtime_component::<T>(id, name) {
                return Ok(Some(UiRef::Borrowed(live)));
            }
            return context
                .decode::<T>(id, name)
                .map(|opt| opt.map(UiRef::Cached));
        }
        match self.source {
            UiSource::World(world) => Ok(world.get::<T>(id).map(UiRef::Borrowed)),
            UiSource::Scene(scene) => scene
                .entities
                .get(id)
                .and_then(|entity| entity.components.get(name))
                .map(|value| {
                    T::deserialize(value)
                        .map(UiRef::Owned)
                        .map_err(|error| error.to_string())
                })
                .transpose(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum UiSource<'a> {
    Scene(&'a Scene),
    World(&'a EngineWorld),
}

impl<'a> UiSource<'a> {
    /// A single immutable observation shares its UI membership across layout,
    /// popups, masks, viewports and focus. One extra ID preserves overflow errors.
    pub(crate) fn ui_ids(self) -> Vec<&'a str> {
        let limit = crate::MAX_UI_ELEMENTS + 1;
        match self {
            Self::Scene(scene) => scene
                .entities
                .iter()
                .filter(|(_, entity)| entity.components.contains_key(UI))
                .map(|(id, _)| id.as_str())
                .take(limit)
                .collect(),
            Self::World(world) => world
                .iter::<UiElement>()
                .map(|(id, _)| id)
                .take(limit)
                .collect(),
        }
    }

    /// Scene validation must also see malformed declarations on non-UI entities.
    pub(crate) fn layout_ids(self, ui_ids: &[&'a str]) -> impl Iterator<Item = &'a str> {
        let (authored, live) = match self {
            Self::Scene(scene) => (scene.entities.keys(), &[][..]),
            Self::World(_) => (Default::default(), ui_ids),
        };
        authored.map(String::as_str).chain(live.iter().copied())
    }

    pub(crate) fn contains(self, id: &str) -> bool {
        match self {
            Self::Scene(scene) => scene.entities.contains_key(id),
            // Match ui_scene's compatibility projection: only UI-bearing
            // entities are present, even when inspecting a faulted world.
            Self::World(world) => world.get::<UiElement>(id).is_some(),
        }
    }

    pub(crate) fn has_ui(self, id: &str) -> bool {
        match self {
            Self::Scene(scene) => scene
                .entities
                .get(id)
                .is_some_and(|entity| entity.components.contains_key(UI)),
            Self::World(world) => world.get::<UiElement>(id).is_some(),
        }
    }

    pub(crate) fn has_layout_or_control(self, id: &str) -> bool {
        match self {
            Self::Scene(scene) => scene.entities.get(id).is_some_and(|entity| {
                entity.components.contains_key(crate::UI_MOTION)
                    || entity.components.contains_key(crate::UI_POPUP)
                    || entity.components.contains_key(crate::UI_DRAG_SOURCE)
                    || entity.components.contains_key(crate::UI_DROP_TARGET)
                    || entity.components.contains_key(crate::UI_FOCUS_SCOPE)
                    || entity.components.contains_key(crate::UI_WORLD_ANCHOR)
                    || entity.components.contains_key(crate::UI_PROGRESS)
                    || entity.components.contains_key(crate::UI_STYLE)
                    || entity.components.contains_key(crate::UI_IMAGE)
                    || entity.components.contains_key(crate::UI_MASK)
                    || entity.components.contains_key(crate::UI_VIEWPORT)
                    || entity.components.contains_key(UI_WIDGET)
                    || entity.components.contains_key(UI_LAYOUT)
                    || entity.components.contains_key(UI_CONTROL)
                    || entity.components.contains_key(UI_TEXT)
            }),
            Self::World(world) => {
                world.get::<crate::UiPopup>(id).is_some()
                    || world.get::<crate::UiMask>(id).is_some()
                    || world.get::<crate::UiViewport>(id).is_some()
                    || world.get::<crate::UiDragSource>(id).is_some()
                    || world.get::<crate::UiDropTarget>(id).is_some()
                    || world.get::<crate::UiFocusScope>(id).is_some()
                    || world.get::<crate::UiWorldAnchor>(id).is_some()
                    || world.get::<crate::UiProgress>(id).is_some()
                    || world.get::<UiWidget>(id).is_some()
                    || world.get::<UiLayout>(id).is_some()
                    || world.get::<UiControl>(id).is_some()
                    || world.get::<UiText>(id).is_some()
            }
        }
    }

    pub(crate) fn component<T: UiComponent>(
        self,
        id: &str,
        name: &str,
    ) -> Result<Option<Cow<'a, T>>, String> {
        match self {
            Self::Scene(scene) => scene
                .entities
                .get(id)
                .and_then(|entity| entity.components.get(name))
                .map(|value| {
                    T::deserialize(value)
                        .map(Cow::Owned)
                        .map_err(|error| error.to_string())
                })
                .transpose(),
            Self::World(world) => {
                if !self.contains(id) {
                    return Ok(None);
                }
                world
                    .get::<T>(id)
                    .map(|value| {
                        if value.numbers_are_finite() {
                            Ok(Cow::Borrowed(value))
                        } else {
                            // The previous world -> JSON -> typed path represented
                            // NaN/Infinity as null and rejected it during decoding.
                            // Preserve that failure, including its error text, when
                            // callers inspect trusted code's invalid intermediate
                            // or faulted state. Valid data never takes this path.
                            let encoded =
                                serde_json::to_value(value).map_err(|error| error.to_string())?;
                            serde_json::from_value(encoded)
                                .map(Cow::Owned)
                                .map_err(|error| error.to_string())
                        }
                    })
                    .transpose()
            }
        }
    }
}

/// These are exactly the UI components formerly carried by ui_scene. The finite
/// check preserves JSON representability; semantic validation remains in the
/// shared solver/input mapper, with its existing order and scope.
pub(crate) trait UiComponent: Component + Clone + Serialize + DeserializeOwned {
    fn numbers_are_finite(&self) -> bool;
}

impl UiComponent for UiElement {
    fn numbers_are_finite(&self) -> bool {
        self.rect
            .iter()
            .chain(&self.color)
            .chain(&self.background)
            .all(|value| value.is_finite())
            && self.font_size.is_finite()
    }
}
impl UiComponent for UiLayout {
    fn numbers_are_finite(&self) -> bool {
        self.min_size
            .iter()
            .chain(&self.max_size)
            .chain(&self.padding)
            .all(|value| value.is_finite())
            && self.gap.is_finite()
            && self.columns.iter().all(|v| v.is_finite())
            && [self.width, self.height]
                .into_iter()
                .flatten()
                .all(|length| length.value.is_finite())
    }
}
impl UiComponent for UiState {
    fn numbers_are_finite(&self) -> bool {
        true
    }
}
impl UiComponent for UiControl {
    fn numbers_are_finite(&self) -> bool {
        match self {
            Self::Hold { value, .. } => value.is_finite(),
            Self::Stick {
                x_scale,
                y_scale,
                deadzone,
                ..
            } => [x_scale, y_scale, deadzone]
                .iter()
                .all(|value| value.is_finite()),
        }
    }
}

impl UiComponent for UiText {
    fn numbers_are_finite(&self) -> bool {
        self.line_height.is_finite()
            && self.letter_spacing.is_finite()
            && self.spans.iter().all(|span| {
                span.font_size.is_none_or(f32::is_finite)
                    && span.color.is_none_or(|c| c.iter().all(|v| v.is_finite()))
            })
    }
}

impl UiComponent for UiWidget {
    fn numbers_are_finite(&self) -> bool {
        true
    }
}
impl UiComponent for UiWidgetState {
    fn numbers_are_finite(&self) -> bool {
        true
    }
}

impl UiComponent for crate::UiStyle {
    fn numbers_are_finite(&self) -> bool {
        crate::validate_ui_style(self).is_ok()
    }
}
impl UiComponent for crate::UiImage {
    fn numbers_are_finite(&self) -> bool {
        self.tint.iter().all(|v| v.is_finite())
            && self
                .overlays
                .iter()
                .all(|o| o.rect.iter().chain(&o.tint).all(|v| v.is_finite()))
    }
}
