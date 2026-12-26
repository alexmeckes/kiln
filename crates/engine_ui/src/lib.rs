//! Deterministic UI layout, widgets, controls, collections, drag/drop, focus,
//! localization, bitmap fonts, and optional HarfBuzz/BiDi text shaping.
#![forbid(unsafe_code)]
pub mod ui;
pub mod ui_bitmap_font;
pub mod ui_collection;
mod ui_collection_events;
mod ui_collection_presentation;
pub mod ui_control;
pub mod ui_drag;
pub mod ui_focus;
pub mod ui_grid;
pub mod ui_layout;
pub mod ui_locale;
pub mod ui_mask;
pub mod ui_motion;
mod ui_numeric;
pub mod ui_popup;
pub mod ui_preview;
pub mod ui_progress;
pub mod ui_shaping;
#[doc(hidden)]
pub mod ui_source;
pub mod ui_text;
pub mod ui_viewport;
pub mod ui_visual;
pub mod ui_widgets;
pub mod ui_world_anchor;
pub(crate) mod ui_world_read;

pub use ui::*;
pub use ui_bitmap_font::*;
pub use ui_collection::*;
pub use ui_collection_events::*;
pub use ui_collection_presentation::*;
pub use ui_control::*;
pub use ui_drag::*;
pub use ui_focus::*;
pub use ui_grid::*;
pub use ui_layout::*;
pub use ui_locale::*;
pub use ui_mask::*;
pub use ui_motion::*;
pub use ui_popup::*;
pub use ui_preview::UiPreviewPatch;
pub use ui_progress::*;
pub use ui_shaping::*;
pub use ui_text::*;
pub use ui_viewport::*;
pub use ui_visual::*;
pub use ui_widgets::*;
pub use ui_world_anchor::*;

pub const UI: &str = "engine.ui@1";
pub const UI_STATE: &str = "engine.ui_state@1";

pub(crate) const SAFE_WIRE_F32_LIMIT: f32 = 9_007_199_254_740_992.0_f32;
pub(crate) const SAFE_WIRE_F64_LIMIT: f64 = 9_007_199_254_740_991.0;
pub(crate) const SAFE_WIRE_U64_LIMIT: u64 = 9_007_199_254_740_991;

#[inline]
pub(crate) fn wire_f32(v: f32) -> bool {
    v.abs() < SAFE_WIRE_F32_LIMIT
}

#[inline]
pub(crate) fn wire_f64(v: f64) -> bool {
    v.is_finite() && v.abs() <= SAFE_WIRE_F64_LIMIT
}

#[inline]
pub(crate) fn wire_u64(v: u64) -> bool {
    v <= SAFE_WIRE_U64_LIMIT
}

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

#[doc(hidden)]
pub mod __ui_internal {
    use engine_core::{EngineBuilder, EngineWorld, TickContext};

    pub fn ui_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::ui::update(world, ctx)
    }
    pub fn ui_is_active(world: &EngineWorld, ctx: &TickContext) -> bool {
        crate::ui::is_active(world, ctx)
    }
    pub fn ui_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::ui::update_parallel(world, ctx, out)
    }
    pub fn ui_validate_actions(world: &EngineWorld) -> Result<(), String> {
        crate::ui::validate_actions(world)
    }
    pub fn ui_visual_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_visual::register(builder)
    }
    pub fn ui_motion_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_motion::register(builder)
    }
    pub fn ui_mask_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_mask::register(builder)
    }
    pub fn ui_viewport_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_viewport::register(builder)
    }
    pub fn ui_grid_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_grid::register(builder)
    }
    pub fn ui_bitmap_font_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_bitmap_font::register(builder)
    }
    pub fn ui_progress_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_progress::register(builder)
    }
    pub fn ui_world_anchor_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_world_anchor::register(builder)
    }
    pub fn ui_layout_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_layout::register(builder)
    }
    pub fn ui_focus_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_focus::register(builder)
    }
    pub fn ui_focus_validate_actions(world: &EngineWorld) -> Result<(), String> {
        crate::ui_focus::validate_actions(world)
    }
    pub fn ui_popup_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_popup::register(builder)
    }
    pub fn ui_popup_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::ui_popup::validate_world(world)
    }
    pub fn ui_drag_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_drag::register(builder)
    }
    pub fn ui_drag_initialize(world: &mut EngineWorld) -> Result<(), String> {
        crate::ui_drag::initialize(world)
    }
    pub fn ui_drag_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::ui_drag::update(world, ctx)
    }
    pub fn ui_drag_is_active(world: &EngineWorld, ctx: &TickContext) -> bool {
        crate::ui_drag::is_active(world, ctx)
    }
    pub fn ui_drag_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::ui_drag::update_parallel(world, ctx, out)
    }
    pub fn ui_drag_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::ui_drag::validate_world(world)
    }
    pub fn ui_text_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_text::register(builder)
    }
    pub fn ui_shaping_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_shaping::register(builder)
    }
    pub fn ui_control_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_control::register(builder)
    }
    pub fn ui_control_validate_actions(world: &EngineWorld) -> Result<(), String> {
        crate::ui_control::validate_actions(world)
    }
    pub fn ui_widgets_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_widgets::register(builder)
    }
    pub fn ui_widgets_initialize(world: &mut EngineWorld) -> Result<(), String> {
        crate::ui_widgets::initialize(world)
    }
    pub fn ui_widgets_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::ui_widgets::update(world, ctx)
    }
    pub fn ui_widgets_is_active(world: &EngineWorld, ctx: &TickContext) -> bool {
        crate::ui_widgets::is_active(world, ctx)
    }
    pub fn ui_widgets_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::ui_widgets::update_parallel(world, ctx, out)
    }
    pub fn ui_widgets_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::ui_widgets::validate_world(world)
    }
    pub fn ui_locale_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ui_locale::register(builder)
    }
    pub fn ui_locale_initialize(world: &mut EngineWorld) -> Result<(), String> {
        crate::ui_locale::initialize(world)
    }
    pub fn ui_locale_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::ui_locale::update(world, ctx)
    }
    pub fn ui_locale_is_active(world: &EngineWorld, ctx: &TickContext) -> bool {
        crate::ui_locale::is_active(world, ctx)
    }
    pub fn ui_locale_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::ui_locale::update_parallel(world, ctx, out)
    }
    pub fn ui_locale_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::ui_locale::validate_world(world)
    }
}
