//! `share.image` capture (H14, MH-15 with PX-21). Stub: nothing is pending.
use super::services::Services;
use engine_render::SceneRenderer;

pub(crate) struct Share;
impl Share {
    pub fn new() -> Self {
        Self
    }
    /// H14: when a `share.image` request is pending, capture it and attach the PNG path.
    pub fn capture(&mut self, _renderer: &mut SceneRenderer, _services: &mut Services) {}
}
