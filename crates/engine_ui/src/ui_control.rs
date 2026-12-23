//! Authored virtual controls map bounded device samples to logical actions.
//! Pointer ownership stays with the browser; deadzones and action semantics are
//! shared by native tools and Wasm. These observations never mutate game state.
use engine_core::{Component, EngineBuilder, EngineWorld, InputState};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

use crate::ui_source::UiSource;
use crate::{UI, UI_LAYOUT, UI_STATE, UiElement, UiLayout, UiState};

pub const UI_CONTROL: &str = "engine.ui_control@1";

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiControl {
    Hold {
        action: String,
        #[serde(default = "unit")]
        value: f32,
    },
    Stick {
        x_action: String,
        y_action: String,
        #[serde(default = "unit")]
        x_scale: f32,
        #[serde(default = "unit")]
        y_scale: f32,
        #[serde(default = "default_deadzone")]
        deadzone: f32,
    },
}

fn unit() -> f32 {
    1.0
}
fn default_deadzone() -> f32 {
    0.15
}

impl UiControl {
    pub fn actions(&self) -> Vec<&str> {
        match self {
            Self::Hold { action, .. } => vec![action],
            Self::Stick {
                x_action, y_action, ..
            } => vec![x_action, y_action],
        }
    }
}

pub fn validate_ui_control(control: &UiControl) -> Result<(), String> {
    if control
        .actions()
        .iter()
        .any(|name| name.is_empty() || name.len() > 96 || name.chars().any(char::is_control))
    {
        return Err("UI controls require bounded nonempty action names".into());
    }
    match control {
        UiControl::Hold { value, .. } if !value.is_finite() || !(-1.0..=1.0).contains(value) => Err("UI hold value must be finite within [-1,1]".into()),
        UiControl::Stick { x_action, y_action, x_scale, y_scale, deadzone } if x_action == y_action || !deadzone.is_finite() || !(0.0..=0.95).contains(deadzone) || [x_scale, y_scale].iter().any(|scale| !scale.is_finite() || !(-1.0..=1.0).contains(*scale)) => Err("UI stick requires distinct actions, scales within [-1,1] and a deadzone within [0,0.95]".into()),
        _ => Ok(()),
    }
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiControl>(UI_CONTROL, json!({
        "requires":[UI],
        "description":"Virtual hold button or two-axis stick. Samples are device-owned; Rust applies radial deadzone and merges logical actions. Stick axes are right/up. At most ten simultaneous samples; hidden UI is inactive.",
        "fields":{"kind":{"enum":["hold","stick"]},"variants":{
            "hold":{"action":"registered logical action","value":{"type":"number","minimum":-1,"maximum":1,"default":1}},
            "stick":{"x_action":"registered right action","y_action":"registered up action","x_scale":{"type":"number","minimum":-1,"maximum":1,"default":1},"y_scale":{"type":"number","minimum":-1,"maximum":1,"default":1},"deadzone":{"type":"number","minimum":0,"maximum":0.95,"default":0.15}}
        }}
    }), validate_ui_control)?;
    Ok(())
}

pub(crate) fn validate_actions(world: &EngineWorld) -> Result<(), String> {
    for id in world.query::<UiControl>() {
        for action in world.get::<UiControl>(&id).unwrap().actions() {
            if !world.has_action(action) {
                return Err(format!(
                    "UI control {id} references unregistered action {action}"
                ));
            }
        }
        if world
            .get::<UiElement>(&id)
            .is_some_and(|ui| ui.action.is_some())
        {
            return Err(format!(
                "UI control {id} cannot also declare a click action"
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiInputSample {
    pub controls: Vec<UiControlSample>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiControlSample {
    pub entity: String,
    /// Hold uses [pressure,0]; stick uses [right,up].
    pub value: [f32; 2],
}

/// Map a sample against current UI data. No browser coordinates or layout math
/// enter the simulation; only the returned named actions may be submitted.
pub fn map_ui_input(scene: &Scene, sample: &UiInputSample) -> Result<InputState, String> {
    map_from_source(UiSource::Scene(scene), sample)
}

/// Map controls from live typed components without serializing all UI entities.
/// Only the same sampled controls and ancestors as the Scene adapter are read.
/// No result survives this immutable call, so restore/replacement needs no cache
/// invalidation and same-tick visibility or binding edits are observed directly.
pub fn map_world_ui_input(
    world: &EngineWorld,
    sample: &UiInputSample,
) -> Result<InputState, String> {
    map_from_source(UiSource::World(world), sample)
}

fn map_from_source(source: UiSource<'_>, sample: &UiInputSample) -> Result<InputState, String> {
    if sample.controls.len() > 10 {
        return Err("At most ten virtual controls may be sampled at once".into());
    }
    let routing = crate::ui_focus::routing(source)?;
    let mut seen = BTreeSet::new();
    let mut actions = BTreeMap::<String, f32>::new();
    for sampled in &sample.controls {
        if !seen.insert(&sampled.entity)
            || sampled
                .value
                .iter()
                .any(|value| !value.is_finite() || !(-1.0..=1.0).contains(value))
        {
            return Err("UI input has duplicate entities or values outside [-1,1]".into());
        }
        if !source.contains(&sampled.entity) {
            return Err("UI input entity is absent".into());
        }
        let control = source
            .component::<UiControl>(&sampled.entity, UI_CONTROL)?
            .ok_or("UI input entity has no control")?;
        validate_ui_control(&control)?;
        let visible = crate::ui_focus::eligible(source, &sampled.entity, &routing)?
            && visible_in_tree(source, &sampled.entity)?
            && !source
                .component::<crate::UiStyle>(&sampled.entity, crate::UI_STYLE)?
                .is_some_and(|s| s.disabled);
        match control.as_ref() {
            UiControl::Hold { action, value } => {
                if sampled.value[0] < 0.0 || sampled.value[1] != 0.0 {
                    return Err(
                        "Hold samples require [pressure,0] with pressure within [0,1]".into(),
                    );
                }
                *actions.entry(action.clone()).or_default() += if visible {
                    value * sampled.value[0]
                } else {
                    0.0
                };
            }
            UiControl::Stick {
                x_action,
                y_action,
                x_scale,
                y_scale,
                deadzone,
            } => {
                let [x, y] = sampled.value;
                let length = (x * x + y * y).sqrt();
                let scale = if !visible || length <= *deadzone {
                    0.0
                } else {
                    (length.min(1.0) - deadzone) / ((1.0 - deadzone) * length)
                };
                *actions.entry(x_action.clone()).or_default() += x * scale * x_scale;
                *actions.entry(y_action.clone()).or_default() += y * scale * y_scale;
            }
        }
    }
    for value in actions.values_mut() {
        *value = value.clamp(-1.0, 1.0);
    }
    let input = InputState {
        actions,
        messages: Vec::new(),
    };
    input.validate()?;
    Ok(input)
}

pub(crate) fn visible_in_tree(source: UiSource<'_>, id: &str) -> Result<bool, String> {
    let mut current = Some(id.to_owned());
    let mut visited = BTreeSet::new();
    while let Some(id) = current {
        if visited.len() >= 32 || !visited.insert(id.clone()) {
            return Err("UI ancestry is cyclic or exceeds 32 levels".into());
        }
        if !source.contains(&id) {
            return Err("UI ancestor is absent".into());
        }
        let ui = source
            .component::<UiElement>(&id, UI)?
            .ok_or("UI control ancestry requires UI elements")?;
        let state = source.component::<UiState>(&id, UI_STATE)?;
        // A same-tick hide must stop input before the later presentation system
        // refreshes UiState. Resolved state may further hide an authored element.
        if !ui.visible || state.is_some_and(|state| !state.visible) {
            return Ok(false);
        }
        let layout = source.component::<UiLayout>(&id, UI_LAYOUT)?;
        current = layout.and_then(|layout| layout.parent.clone());
    }
    Ok(true)
}

pub(crate) fn visible_in_tree_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
) -> Result<bool, String> {
    let mut current = Some(id.to_owned());
    let mut visited = BTreeSet::new();
    while let Some(id) = current {
        if visited.len() >= 32 || !visited.insert(id.clone()) {
            return Err("UI ancestry is cyclic or exceeds 32 levels".into());
        }
        if world.get::<UiElement>(&id)?.is_none() {
            return Err("UI ancestor is absent".into());
        }
        let ui = crate::ui_source::read_world_component::<UiElement>(world, &id)?
            .ok_or("UI control ancestry requires UI elements")?;
        let state = crate::ui_source::read_world_component::<UiState>(world, &id)?;
        if !ui.visible || state.is_some_and(|state| !state.visible) {
            return Ok(false);
        }
        let layout = crate::ui_source::read_world_component::<UiLayout>(world, &id)?;
        current = layout.and_then(|layout| layout.parent.clone());
    }
    Ok(true)
}

/// A bounded projection for UI queries, retaining current resolved visibility
/// while avoiding unrelated animation/physics payloads. Not an authored scene.
pub fn ui_scene(world: &EngineWorld) -> Result<Scene, String> {
    fn copy<T: Component + Serialize>(
        world: &EngineWorld,
        id: &str,
        name: &str,
        components: &mut BTreeMap<String, serde_json::Value>,
    ) -> Result<(), String> {
        if let Some(value) = world.get::<T>(id) {
            components.insert(
                name.into(),
                serde_json::to_value(value).map_err(|error| error.to_string())?,
            );
        }
        Ok(())
    }
    let mut entities = BTreeMap::new();
    let mut catalogs = BTreeSet::new();
    let mut anchor_targets = BTreeSet::new();
    for id in world.query::<UiElement>() {
        let mut components = BTreeMap::new();
        copy::<UiElement>(world, &id, UI, &mut components)?;
        copy::<UiLayout>(world, &id, UI_LAYOUT, &mut components)?;
        copy::<crate::UiMask>(world, &id, crate::UI_MASK, &mut components)?;
        copy::<crate::UiViewport>(world, &id, crate::UI_VIEWPORT, &mut components)?;
        copy::<crate::UiPopup>(world, &id, crate::UI_POPUP, &mut components)?;
        copy::<crate::UiFocusScope>(world, &id, crate::UI_FOCUS_SCOPE, &mut components)?;
        copy::<crate::UiDragSource>(world, &id, crate::UI_DRAG_SOURCE, &mut components)?;
        copy::<crate::UiDropTarget>(world, &id, crate::UI_DROP_TARGET, &mut components)?;
        copy::<crate::UiDragSourceState>(world, &id, crate::UI_DRAG_SOURCE_STATE, &mut components)?;
        copy::<crate::UiProgress>(world, &id, crate::UI_PROGRESS, &mut components)?;
        copy::<crate::UiWorldAnchor>(world, &id, crate::UI_WORLD_ANCHOR, &mut components)?;
        copy::<UiState>(world, &id, UI_STATE, &mut components)?;
        copy::<UiControl>(world, &id, UI_CONTROL, &mut components)?;
        copy::<crate::UiText>(world, &id, crate::UI_TEXT, &mut components)?;
        copy::<crate::UiWidget>(world, &id, crate::UI_WIDGET, &mut components)?;
        copy::<crate::UiWidgetState>(world, &id, crate::UI_WIDGET_STATE, &mut components)?;
        copy::<crate::UiLocalized>(world, &id, crate::UI_LOCALIZED, &mut components)?;
        if let Some(anchor) = world.get::<crate::UiWorldAnchor>(&id) {
            anchor_targets.insert(anchor.target.clone());
        }
        if let Some(shaping) = world
            .get::<crate::UiText>(&id)
            .and_then(|t| t.shaping.as_ref())
        {
            catalogs.insert(shaping.font.clone());
        }
        if let Some(localized) = world.get::<crate::UiLocalized>(&id) {
            catalogs.insert(localized.catalog.clone());
        }
        entities.insert(
            id.clone(),
            EntityDef {
                label: world.label(&id).unwrap_or_default().into(),
                parent: None,
                components,
            },
        );
    }
    // World-anchor targets need an identity in the compatibility Scene view,
    // without dragging transform ancestry or gameplay/physics payloads into UI.
    // Live world sampling supplies their actual composed positions separately.
    for target in anchor_targets {
        if world.contains(&target) {
            entities.entry(target.clone()).or_insert_with(|| EntityDef {
                label: world.label(&target).unwrap_or_default().into(),
                parent: None,
                components: BTreeMap::new(),
            });
        }
    }
    if !world.query::<crate::UiViewport>().is_empty() {
        for id in world.query::<engine_core::RenderPipeline>() {
            let entity = entities.entry(id.clone()).or_insert_with(|| EntityDef {
                label: world.label(&id).unwrap_or_default().into(),
                parent: None,
                components: BTreeMap::new(),
            });
            copy::<engine_core::RenderPipeline>(
                world,
                &id,
                "engine.render_pipeline@1",
                &mut entity.components,
            )?;
        }
    }
    // Locale dependencies need not have UI themselves. Retain only the catalogs
    // consumed by projected labels, never unrelated authored/game components.
    for id in catalogs {
        let entity = entities.entry(id.clone()).or_insert_with(|| EntityDef {
            label: world.label(&id).unwrap_or_default().into(),
            parent: None,
            components: BTreeMap::new(),
        });
        copy::<crate::UiFont>(world, &id, crate::UI_FONT, &mut entity.components)?;
        copy::<crate::UiLocale>(world, &id, crate::UI_LOCALE, &mut entity.components)?;
        copy::<crate::UiLocaleState>(world, &id, crate::UI_LOCALE_STATE, &mut entity.components)?;
    }
    Ok(Scene {
        schema_version: 1,
        id: world.scene_id().into(),
        label: "UI device projection".into(),
        entities,
    })
}
