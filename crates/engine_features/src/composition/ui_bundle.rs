//! Shared UI assembly. Registration order and full-bundle system names are stable.
use super::schema::descriptor;
use crate::*;
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use engine_model::Diagnostic;
use serde_json::json;
use std::collections::BTreeSet;

pub(super) struct UiSelection;
pub(super) const MAX_ELEMENTS: usize = crate::MAX_UI_ELEMENTS;

impl Plugin for UiTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.model_registry().contains(UI) {
            return Err("UiTypesPlugin/UiPlugin already provided by this composition; install either the full FeaturesPlugin bundle or focused UI once".into());
        }
        let before = builder
            .model_registry()
            .capture_scene_validator_registrations();
        register_types(builder)?;
        builder
            .model_registry_mut()
            .register_scene_validator("engine.ui.capacity@1", |scene| {
                if scene
                    .entities
                    .values()
                    .filter(|e| e.components.contains_key(UI))
                    .count()
                    > MAX_ELEMENTS
                {
                    vec![Diagnostic::new(
                        "ui_capacity",
                        "/entities",
                        "At most 1024 UI elements",
                    )]
                } else {
                    Vec::new()
                }
            })?;
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(
                &before,
                &runtime_validation::scene_reads(),
                &BTreeSet::new(),
            )?;
        runtime_validation::declare_ui_scene_validator_reads(builder.model_registry_mut(), true)?;
        builder.register_extension("engine.ui.composition@1", json!({
            "provides":"UI types, layout, controls, collections, localization and presentation declarations",
            "requires":["engine_core"],
            "runtime_plugin":"UiPlugin",
            "optional":"InputPlugin for physical input maps; actions and bound resources belong to the application",
        }), UiSelection)?;
        Ok(())
    }
}

impl Plugin for UiPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.add_plugin(UiTypesPlugin)?;
        builder.add_startup_system(SystemDescriptor::new("ui.initialize"), initialize)?;
        install_systems(builder)?;
        builder.add_reconcile_system(SystemDescriptor::new("ui.reconcile"), initialize)?;
        builder.add_named_restore_validator("features.ui", validate_world)?;
        Ok(())
    }
}

pub(super) fn register_types(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiElement>(UI, descriptor(UI), validate_ui)?;
    builder.enable_runtime_component_validation::<UiElement>(
        UI,
        <UiElement as engine_ui::ui_source::UiComponent>::numbers_are_finite,
    )?;
    builder.enable_runtime_component_hash::<UiElement>(UI)?;
    builder.register_component::<UiState>(UI_STATE, descriptor(UI_STATE), validate_ui_state)?;
    builder.enable_runtime_component_validation::<UiState>(UI_STATE, |_| true)?;
    builder.enable_runtime_component_hash::<UiState>(UI_STATE)?;
    engine_ui::__ui_internal::ui_visual_register(builder)?;
    engine_ui::__ui_internal::ui_motion_register(builder)?;
    engine_ui::__ui_internal::ui_mask_register(builder)?;
    engine_ui::__ui_internal::ui_viewport_register(builder)?;
    engine_ui::__ui_internal::ui_grid_register(builder)?;
    engine_ui::__ui_internal::ui_bitmap_font_register(builder)?;
    engine_ui::__ui_internal::ui_progress_register(builder)?;
    engine_ui::__ui_internal::ui_world_anchor_register(builder)?;
    engine_ui::__ui_internal::ui_layout_register(builder)?;
    engine_ui::__ui_internal::ui_focus_register(builder)?;
    engine_ui::__ui_internal::ui_popup_register(builder)?;
    engine_ui::__ui_internal::ui_drag_register(builder)?;
    engine_ui::__ui_internal::ui_text_register(builder)?;
    engine_ui::__ui_internal::ui_shaping_register(builder)?;
    engine_ui::__ui_internal::ui_control_register(builder)?;
    engine_ui::__ui_internal::ui_widgets_register(builder)?;
    engine_ui::__ui_internal::ui_locale_register(builder)?;
    Ok(())
}

pub(super) fn install_systems(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("features.ui_drag")
            .before("features.ui")
            .reads(engine_core::system_access::ENTITIES)
            .reads(UI)
            .reads(UI_LAYOUT)
            .reads(UI_STYLE)
            .reads(UI_WIDGET)
            .reads(UI_CONTROL)
            .reads(UI_FOCUS_SCOPE)
            .reads(UI_DRAG_SOURCE)
            .reads(UI_DROP_TARGET)
            .writes(UI_DRAG_SOURCE_STATE)
            .writes(UI_DRAG_EVENTS),
        engine_ui::__ui_internal::ui_drag_is_active,
        engine_ui::__ui_internal::ui_drag_update_parallel,
    )?;
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("features.ui_widgets")
            .before("features.ui")
            .reads(engine_core::system_access::ENTITIES)
            .reads(UI)
            .reads(UI_STATE)
            .reads(UI_LAYOUT)
            .reads(UI_STYLE)
            .reads(UI_CONTROL)
            .reads(UI_FOCUS_SCOPE)
            .reads(UI_WIDGET)
            .writes(UI_WIDGET_STATE)
            .writes(UI_COLLECTION_EVENTS),
        engine_ui::__ui_internal::ui_widgets_is_active,
        engine_ui::__ui_internal::ui_widgets_update_parallel,
    )?;
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("features.ui_locale")
            .before("features.ui")
            .reads(UI_LOCALE)
            .reads(UI_LOCALIZED)
            .writes(UI_LOCALE_STATE),
        engine_ui::__ui_internal::ui_locale_is_active,
        engine_ui::__ui_internal::ui_locale_update_parallel,
    )?;
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("features.ui")
            .reads(engine_core::system_access::ENTITIES)
            .reads(UI)
            .reads(UI_LOCALIZED)
            .reads(UI_LOCALE)
            .reads(UI_LOCALE_STATE)
            .writes(UI_STATE),
        engine_ui::__ui_internal::ui_is_active,
        engine_ui::__ui_internal::ui_update_parallel,
    )?;
    Ok(())
}

pub(super) fn initialize_controls(world: &mut EngineWorld) -> Result<(), String> {
    engine_ui::__ui_internal::ui_widgets_initialize(world)?;
    engine_ui::__ui_internal::ui_drag_initialize(world)?;
    engine_ui::__ui_internal::ui_locale_initialize(world)
}

pub(super) fn initialize_elements(world: &mut EngineWorld) -> Result<(), String> {
    for id in world.query::<UiElement>() {
        if world.get::<UiState>(&id).is_some() {
            continue;
        }
        let element = world.get::<UiElement>(&id).unwrap().clone();
        let resource = element
            .binding
            .as_ref()
            .map(|binding| world.resource_json(&binding.resource))
            .transpose()?;
        world.insert(
            &id,
            UiState {
                text: ui_locale::world_localization(world, &id)?.map_or_else(
                    || ui::resolve_ui_text(&element, resource.as_ref()),
                    |report| Ok(report.text),
                )?,
                visible: element.visible,
            },
        )?;
    }
    Ok(())
}

pub(super) fn validate_controls(world: &EngineWorld) -> Result<(), String> {
    engine_ui::__ui_internal::ui_widgets_validate_world(world)?;
    engine_ui::__ui_internal::ui_drag_validate_world(world)?;
    engine_ui::__ui_internal::ui_popup_validate_world(world)?;
    engine_ui::__ui_internal::ui_locale_validate_world(world)
}
fn validate_world(world: &EngineWorld) -> Result<(), String> {
    validate_controls(world)?;
    engine_ui::__ui_internal::ui_validate_actions(world)?;
    engine_ui::__ui_internal::ui_focus_validate_actions(world)?;
    engine_ui::__ui_internal::ui_control_validate_actions(world)
}
fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    initialize_controls(world)?;
    engine_ui::__ui_internal::ui_validate_actions(world)?;
    engine_ui::__ui_internal::ui_focus_validate_actions(world)?;
    engine_ui::__ui_internal::ui_control_validate_actions(world)?;
    initialize_elements(world)
}
