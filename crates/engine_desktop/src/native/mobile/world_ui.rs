//! World-anchored UI projections (H9, MH-05). Stub: no anchors.
use super::core::UiViewport;
use crate::Result;
use engine_core::EngineWorld;
use engine_render::SceneRenderer;

/// Screen positions of `UiWorldAnchor` targets, observations only (never saved).
#[derive(Default)]
pub(crate) struct UiWorldProjections;

/// H9: runs after the scene camera is set.
pub(crate) fn project(
    _renderer: &SceneRenderer,
    _world: &EngineWorld,
    _view: &UiViewport,
) -> Result<UiWorldProjections> {
    Ok(UiWorldProjections)
}
