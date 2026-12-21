//! Ephemeral UI visual preview overrides used by host overlays without mutating ECS state.
use crate::{UiElement, UiLayout, UiLength, validate_ui, validate_ui_layout};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiPreviewPatch {
    pub text: Option<String>,
    pub color: Option<[f32; 4]>,
    pub background: Option<[f32; 4]>,
    pub font_size: Option<f32>,
    pub rect: Option<[f32; 4]>,
    pub width: Option<UiLength>,
    pub height: Option<UiLength>,
}

impl UiPreviewPatch {
    #[doc(hidden)]
    pub fn apply(&self, ui: &mut UiElement, layout: &mut UiLayout) -> Result<(), String> {
        if let Some(text) = &self.text {
            ui.text.clone_from(text);
        }
        if let Some(color) = self.color {
            ui.color = color;
        }
        if let Some(background) = self.background {
            ui.background = background;
        }
        if let Some(font_size) = self.font_size {
            ui.font_size = font_size;
        }
        if let Some(rect) = self.rect {
            ui.rect = rect;
        }
        if let Some(width) = self.width {
            layout.width = Some(width);
        }
        if let Some(height) = self.height {
            layout.height = Some(height);
        }
        validate_ui(ui)?;
        validate_ui_layout(layout)
    }
}
