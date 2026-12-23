//! Typed UI values are simulation state. DOM edits enter through ordered input
//! messages and are admitted once at a fixed tick, with optimistic value guards.
use engine_core::{Component, EngineBuilder, EngineWorld, InputMessage, TickContext};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

use crate::{UI, UI_CONTROL, UiElement};

pub const UI_WIDGET: &str = "engine.ui_widget@1";
pub const UI_WIDGET_STATE: &str = "engine.ui_widget_state@1";
pub const UI_EDIT_CHANNEL: &str = "engine.ui.edit@1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiWidgetKind {
    Collection {
        collection: crate::UiCollection,
    },
    TextEntry {
        initial: String,
        max_bytes: usize,
        #[serde(default)]
        multiline: bool,
    },
    Toggle {
        initial: bool,
    },
    Slider {
        initial: f64,
        min: f64,
        max: f64,
        step: f64,
    },
    Select {
        initial: String,
        options: Vec<UiOption>,
    },
    List {
        initial: Vec<String>,
        options: Vec<UiOption>,
        max_selected: usize,
    },
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiWidget {
    pub control: UiWidgetKind,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum UiValue {
    Collection(crate::UiCollectionValue),
    Text(String),
    Toggle(bool),
    Number(f64),
    Selection(String),
    Selections(Vec<String>),
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiWidgetState {
    pub value: UiValue,
    pub revision: u64,
    pub last_edit: Option<UiEditReceipt>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiEditReceipt {
    pub tick: u64,
    pub accepted: bool,
    pub reason: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiEdit {
    pub expected_revision: u64,
    pub value: UiValue,
}

impl UiWidget {
    /// Device drafts survive presentation changes, but never structural changes.
    pub fn input_compatible(&self, other: &Self) -> bool {
        if self.disabled != other.disabled || self.read_only != other.read_only {
            return false;
        }
        match (&self.control, &other.control) {
            (
                UiWidgetKind::Collection { collection: a },
                UiWidgetKind::Collection { collection: b },
            ) => a.source() == b.source(),
            _ => self == other,
        }
    }

    pub fn initial_value(&self) -> UiValue {
        match &self.control {
            UiWidgetKind::Collection { collection } => {
                UiValue::Collection(collection.initial_value())
            }
            UiWidgetKind::TextEntry { initial, .. } => UiValue::Text(initial.clone()),
            UiWidgetKind::Toggle { initial } => UiValue::Toggle(*initial),
            UiWidgetKind::Slider { initial, .. } => UiValue::Number(*initial),
            UiWidgetKind::Select { initial, .. } => UiValue::Selection(initial.clone()),
            UiWidgetKind::List { initial, .. } => UiValue::Selections(initial.clone()),
        }
    }
    pub fn initial_state(&self) -> UiWidgetState {
        UiWidgetState {
            value: self.initial_value(),
            revision: 0,
            last_edit: None,
        }
    }
}

fn options_valid(options: &[UiOption]) -> bool {
    let mut seen = BTreeSet::new();
    !options.is_empty()
        && options.len() <= 128
        && options.iter().all(|option| {
            !option.id.is_empty()
                && option.id.len() <= 96
                && !option.id.chars().any(char::is_control)
                && option.label.len() <= 1024
                && seen.insert(&option.id)
        })
}

pub fn validate_ui_widget(widget: &UiWidget) -> Result<(), String> {
    match &widget.control {
        UiWidgetKind::Collection { collection } => collection.validate()?,
        UiWidgetKind::TextEntry { max_bytes, .. } if !(1..=4096).contains(max_bytes) => {
            return Err("Text entry max_bytes must be 1..4096".into());
        }
        UiWidgetKind::Slider { min, max, step, .. }
            if ![min, max, step].iter().all(|v| v.is_finite())
                || min >= max
                || min.abs() > 1e9
                || max.abs() > 1e9
                || *step <= 0.
                || *step > max - min
                || (max - min) / step > 1e6 =>
        {
            return Err(
                "Slider requires finite ordered bounds within 1e9 and 1..1000000 steps".into(),
            );
        }
        UiWidgetKind::Select { options, .. } if !options_valid(options) => {
            return Err("Select requires 1..128 uniquely named bounded options".into());
        }
        UiWidgetKind::List {
            options,
            max_selected,
            ..
        } if !options_valid(options) || *max_selected == 0 || *max_selected > options.len() => {
            return Err("List requires 1..128 unique options and a bounded selection count".into());
        }
        _ => (),
    }
    validate_widget_value(widget, &widget.initial_value(), false)
}

/// No clamping or silent coercion: rejected input retains the prior value.
pub fn validate_widget_value(
    widget: &UiWidget,
    value: &UiValue,
    editing: bool,
) -> Result<(), String> {
    let valid = match (&widget.control, value) {
        (UiWidgetKind::Collection { collection }, UiValue::Collection(value)) => {
            collection.validate_value(value).is_ok()
        }
        (
            UiWidgetKind::TextEntry {
                max_bytes,
                multiline,
                ..
            },
            UiValue::Text(text),
        ) => {
            text.len() <= *max_bytes
                && !text
                    .chars()
                    .any(|c| c.is_control() && !(*multiline && c == '\n'))
        }
        (UiWidgetKind::Toggle { .. }, UiValue::Toggle(_)) => true,
        (UiWidgetKind::Slider { min, max, step, .. }, UiValue::Number(number)) => {
            let increments = (number - min) / step;
            number.is_finite()
                && number >= min
                && number <= max
                && (increments - increments.round()).abs() <= 1e-7
        }
        (UiWidgetKind::Select { options, .. }, UiValue::Selection(id)) => options
            .iter()
            .any(|option| &option.id == id && (!editing || !option.disabled)),
        (
            UiWidgetKind::List {
                options,
                max_selected,
                ..
            },
            UiValue::Selections(ids),
        ) => {
            ids.len() <= *max_selected
                && ids.iter().collect::<BTreeSet<_>>().len() == ids.len()
                && ids.iter().all(|id| {
                    options
                        .iter()
                        .any(|option| &option.id == id && (!editing || !option.disabled))
                })
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err("Value has the wrong type or exceeds the widget's declared constraints".into())
    }
}

fn json_exceeds_limit<T: Serialize>(value: &T, limit: usize) -> Result<bool, String> {
    struct ByteLimit {
        written: usize,
        limit: usize,
        exceeded: bool,
    }
    impl std::io::Write for ByteLimit {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written = self.written.saturating_add(buf.len());
            if self.written > self.limit {
                self.exceeded = true;
                return Err(std::io::Error::other("json byte limit exceeded"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = ByteLimit {
        written: 0,
        limit,
        exceeded: false,
    };
    match serde_json::to_writer(&mut counter, value) {
        Ok(()) => Ok(false),
        Err(_) if counter.exceeded => Ok(true),
        Err(err) => Err(err.to_string()),
    }
}

pub fn validate_ui_widget_state(state: &UiWidgetState) -> Result<(), String> {
    if state.revision > engine_core::MAX_TICK
        || (state.revision > 0 && state.last_edit.is_none())
        || (state.revision == 0
            && state
                .last_edit
                .as_ref()
                .is_some_and(|receipt| receipt.accepted))
        || json_exceeds_limit(&state.value, 16384)?
        || state.last_edit.as_ref().is_some_and(|r| {
            r.tick > engine_core::MAX_TICK
                || r.reason.as_ref().is_some_and(|reason| reason.len() > 512)
                || r.accepted == r.reason.is_some()
        })
    {
        Err("Invalid UI value revision or edit receipt".into())
    } else {
        Ok(())
    }
}

pub fn ui_edit_message(entity: &str, edit: UiEdit) -> Result<InputMessage, String> {
    Ok(InputMessage {
        channel: UI_EDIT_CHANNEL.into(),
        entity: entity.into(),
        payload: serde_json::to_value(edit).map_err(|e| e.to_string())?,
    })
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    crate::ui_collection_events::register(builder)?;
    builder.register_component::<UiWidget>(UI_WIDGET, json!({
        "requires":[UI],"description":"Typed native UI control. Mutually exclusive with click actions and virtual controls. Input messages use engine.ui.edit@1 with expected_revision and tagged value. Values commit at features.ui_widgets, before features.ui.",
        "fields":{"disabled":{"type":"boolean","default":false},"read_only":{"type":"boolean","default":false},
        "control":{"tag":"kind","variants":{
            "collection":{"collection":"{items:0..4096 unique {id,label,disabled:false} / 1 MiB, columns:1..8, row_height:16..1024, max_selected:0..64}; at most 128 visible cells; fixed-height list/grid; saved stable selection, focus and anchor; optional presentation:{items:{ID:{secondary,badge,image:UiImage}},style:UiStyleRule}; images include dormant cells; structural source excludes labels/presentation paint; update_ui_collection_presentation preserves value revision; presentation.buttons supports up to 3 {id,width,inset,style} templates and items.ID.buttons maps labels/badges/images/disabled/style; engine.ui.collection_activate@1 pins owner_generation/source/item/button and delivers UiCollectionEvents at features.ui_widgets"},
            "text_entry":{"initial":"string","max_bytes":"integer 1..4096","multiline":"boolean default false"},
            "toggle":{"initial":"boolean"},
            "slider":{"initial":"number on step grid","min":"number","max":"number","step":"positive number; at most 1000000 steps"},
            "select":{"initial":"option id","options":"1..128 unique {id,label,disabled:false}"},
            "list":{"initial":"unique option ids","options":"1..128 unique {id,label,disabled:false}","max_selected":"1..options.length"}
        }}}}), validate_ui_widget)?;
    use engine_model::{AssetKind, AssetPathSegment as P, AssetReferenceDeclaration};
    let mut image_references = vec![
        AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![
                P::field("control"),
                P::optional_field("collection"),
                P::optional_field("presentation"),
                P::optional_field("items"),
                P::object_values(4096),
                P::optional_field("image"),
                P::field("texture"),
            ],
        ),
        AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![
                P::field("control"),
                P::optional_field("collection"),
                P::optional_field("presentation"),
                P::optional_field("items"),
                P::object_values(4096),
                P::optional_field("buttons"),
                P::object_values(3),
                P::optional_field("image"),
                P::field("texture"),
            ],
        ),
    ];
    for state in [
        "normal",
        "hover",
        "pressed",
        "focused",
        "disabled",
        "selected",
        "attention",
        "released",
    ] {
        for suffix in [
            vec![P::optional_field("style")],
            vec![
                P::optional_field("buttons"),
                P::array_items(3),
                P::optional_field("style"),
            ],
            vec![
                P::optional_field("items"),
                P::object_values(4096),
                P::optional_field("buttons"),
                P::object_values(3),
                P::optional_field("style"),
            ],
        ] {
            let mut path = vec![
                P::field("control"),
                P::optional_field("collection"),
                P::optional_field("presentation"),
            ];
            path.extend(suffix);
            path.extend([
                P::optional_field(state),
                P::optional_field("face_image"),
                P::field("texture"),
            ]);
            image_references.push(AssetReferenceDeclaration::new(AssetKind::Texture, path));
        }
    }
    builder.register_component_asset_references(UI_WIDGET, image_references)?;
    builder.register_component::<UiWidgetState>(UI_WIDGET_STATE,json!({"scope":"runtime","requires":[UI_WIDGET],
        "fields":{"value":{"tag":"kind","variants":{"collection":"{owner_generation,source,selected,focused,anchor,offset}","text":"string","toggle":"boolean","number":"number","selection":"string","selections":"string array"}},
        "revision":"integer 0..MAX_TICK","last_edit":"null or {tick,accepted,reason}"}}),validate_ui_widget_state)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.ui_widgets.scene@1", validate_scene)?;
    Ok(())
}

pub(crate) fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    for (id, entity) in &scene.entities {
        if let Some(raw) = entity.components.get(UI_WIDGET)
            && let Ok(widget) = UiWidget::deserialize(raw)
        {
            let conflict = !entity.components.contains_key(UI)
                || entity.components.contains_key(UI_CONTROL)
                || entity
                    .components
                    .get(UI)
                    .and_then(|ui| ui.get("action"))
                    .is_some_and(|v| !v.is_null());
            if conflict {
                errors.push(Diagnostic::new(
                    "ui_widget_owner",
                    format!("/entities/{id}/components/{UI_WIDGET}"),
                    "Widgets require UI and cannot share click/hold/stick ownership",
                ));
            }
            if let Some(raw) = entity.components.get(UI_WIDGET_STATE)
                && let Ok(state) = UiWidgetState::deserialize(raw)
                && let Err(error) = validate_widget_value(&widget, &state.value, false)
            {
                errors.push(Diagnostic::new(
                    "ui_widget_value",
                    format!("/entities/{id}/components/{UI_WIDGET_STATE}"),
                    error,
                ));
            }
        }
    }
    errors
}

pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if world.has_component_type::<UiWidget>() {
        let missing: Vec<String> = world
            .iter_views_with::<UiWidget>()
            .filter(|(view, _)| view.get::<UiWidgetState>().is_none())
            .map(|(view, _)| view.id().to_owned())
            .collect();
        for id in missing {
            let mut state = world.get::<UiWidget>(&id).unwrap().initial_state();
            if let UiValue::Collection(value) = &mut state.value {
                value.owner_generation = world
                    .entity_lifetime(&id)
                    .ok_or("Missing collection owner")?
                    .generation;
            }
            world.insert(&id, state)?;
        }
    }
    validate_world(world)
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    crate::ui_collection_events::validate_world(world)?;
    if !world.has_component_type::<UiWidget>() {
        return Ok(());
    }
    let world_tick = world.tick();
    for (view, widget) in world.iter_views_with::<UiWidget>() {
        let id = view.id();
        validate_ui_widget(widget)?;
        if view.get::<UiElement>().is_none_or(|ui| ui.action.is_some())
            || view.get::<crate::UiControl>().is_some()
        {
            return Err(format!("UI widget {id} has conflicting ownership"));
        }
        let state = view
            .get::<UiWidgetState>()
            .ok_or("UI widget state is missing")?;
        validate_ui_widget_state(state)?;
        validate_widget_value(widget, &state.value, false)?;
        if let UiValue::Collection(value) = &state.value
            && world
                .entity_lifetime(id)
                .is_none_or(|owner| owner.generation != value.owner_generation)
        {
            return Err("Collection value belongs to another owner incarnation".into());
        }

        if state
            .last_edit
            .as_ref()
            .is_some_and(|receipt| receipt.tick > world_tick)
        {
            return Err("UI receipt is from a future tick".into());
        }
    }
    Ok(())
}

pub(crate) fn is_active(world: &EngineWorld, context: &TickContext) -> bool {
    world.has_component_type::<UiWidget>()
        || world.has_component_type::<UiWidgetState>()
        || context.input.messages.iter().any(|message| {
            message.channel == UI_EDIT_CHANNEL
                || message.channel == crate::UI_COLLECTION_ACTIVATE_CHANNEL
        })
        || world
            .resource::<crate::UiCollectionEvents>()
            .is_some_and(|events| !events.events.is_empty())
}

pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let has_widget_components =
        world.has_component_type::<UiWidget>() || world.has_component_type::<UiWidgetState>();
    let has_widget_messages = context.input.messages.iter().any(|message| {
        message.channel == UI_EDIT_CHANNEL
            || message.channel == crate::UI_COLLECTION_ACTIVATE_CHANNEL
    });
    if !has_widget_components
        && !has_widget_messages
        && world
            .resource::<crate::UiCollectionEvents>()
            .is_some_and(|events| events.events.is_empty())
    {
        return Ok(());
    }
    if has_widget_components {
        initialize(world)?;
    }
    crate::ui_collection_events::begin_frame(world, context);
    for message in &context.input.messages {
        if message.channel == crate::UI_COLLECTION_ACTIVATE_CHANNEL {
            crate::ui_collection_events::admit(world, message);
            continue;
        }
        if message.channel != UI_EDIT_CHANNEL {
            continue;
        }
        let Some(widget) = world.get::<UiWidget>(&message.entity).cloned() else {
            world.emit(
                "ui.edit_rejected",
                &message.entity,
                None,
                "UI widget is absent",
            );
            continue;
        };
        let result: Result<UiValue, String> = (|| {
            let source = crate::ui_source::UiSource::World(world);
            if !crate::ui_focus::eligible(
                source,
                &message.entity,
                &crate::ui_focus::routing(source)?,
            )? {
                return Err("UI widget is outside the active modal scope".into());
            }
            if widget.disabled
                || widget.read_only
                || world
                    .get::<crate::UiStyle>(&message.entity)
                    .is_some_and(|s| s.disabled)
            {
                return Err("UI widget is disabled or read-only".into());
            }
            if !crate::ui_control::visible_in_tree(
                crate::ui_source::UiSource::World(world),
                &message.entity,
            )? {
                return Err("UI widget is hidden".into());
            }
            let edit = UiEdit::deserialize(&message.payload)
                .map_err(|e| format!("Invalid UI edit: {e}"))?;
            let state = world.get::<UiWidgetState>(&message.entity).unwrap();
            if state.revision != edit.expected_revision {
                return Err("UI value revision conflict".into());
            }
            if state.revision == engine_core::MAX_TICK {
                return Err("UI revision exhausted".into());
            }
            validate_widget_value(&widget, &edit.value, true)?;
            if let (
                UiWidgetKind::Collection { collection },
                UiValue::Collection(next),
                UiValue::Collection(prior),
            ) = (&widget.control, &edit.value, &state.value)
            {
                if next.owner_generation != prior.owner_generation {
                    return Err("Collection owner incarnation conflict".into());
                }
                if next.selected.iter().any(|id| {
                    !prior.selected.contains(id)
                        && collection
                            .items
                            .iter()
                            .any(|item| item.id == *id && item.disabled)
                }) {
                    return Err("Cannot select a disabled collection item".into());
                }
            }

            Ok(edit.value)
        })();
        let state = world.get_mut::<UiWidgetState>(&message.entity).unwrap();
        let accepted = result.is_ok();
        let reason = match result {
            Ok(value) => {
                state.value = value;
                state.revision += 1;
                None
            }
            Err(message) => Some(message.chars().take(128).collect::<String>()),
        };
        state.last_edit = Some(UiEditReceipt {
            tick: context.tick,
            accepted,
            reason: reason.clone(),
        });
        world.emit(
            if accepted {
                "ui.changed"
            } else {
                "ui.edit_rejected"
            },
            &message.entity,
            None,
            reason.as_deref().unwrap_or("UI value committed"),
        );
    }
    Ok(())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let has_widget_components =
        world.has_component_type::<UiWidget>() || world.has_component_type::<UiWidgetState>();
    let has_widget_messages = context.input.messages.iter().any(|message| {
        message.channel == UI_EDIT_CHANNEL
            || message.channel == crate::UI_COLLECTION_ACTIVATE_CHANNEL
    });
    let current_events = world
        .resource::<crate::UiCollectionEvents>()?
        .ok_or("Missing collection events")?;
    if !has_widget_components && !has_widget_messages && current_events.events.is_empty() {
        return Ok(());
    }

    let mut updated_states: std::collections::BTreeMap<String, UiWidgetState> =
        std::collections::BTreeMap::new();
    if has_widget_components {
        if world.has_component_type::<UiWidget>() {
            for (id, widget) in world.iter::<UiWidget>()? {
                if world.get::<UiWidgetState>(id)?.is_none() {
                    let mut state = widget.initial_state();
                    if let UiValue::Collection(value) = &mut state.value {
                        value.owner_generation = world
                            .entity_lifetime(id)?
                            .ok_or("Missing collection owner")?
                            .generation;
                    }
                    updated_states.insert(id.to_owned(), state);
                }
            }
        }
        crate::ui_collection_events::validate_world_read(world)?;
        if world.has_component_type::<UiWidget>() {
            let world_tick = world.tick();
            for (id, widget) in world.iter::<UiWidget>()? {
                validate_ui_widget(widget)?;
                if world
                    .get::<UiElement>(id)?
                    .is_none_or(|ui| ui.action.is_some())
                    || world.get::<crate::UiControl>(id)?.is_some()
                {
                    return Err(format!("UI widget {id} has conflicting ownership"));
                }
                let state = updated_states
                    .get(id)
                    .or(world.get::<UiWidgetState>(id)?)
                    .ok_or("UI widget state is missing")?;
                validate_ui_widget_state(state)?;
                validate_widget_value(widget, &state.value, false)?;
                if let UiValue::Collection(value) = &state.value
                    && world
                        .entity_lifetime(id)?
                        .is_none_or(|owner| owner.generation != value.owner_generation)
                {
                    return Err("Collection value belongs to another owner incarnation".into());
                }
                if state
                    .last_edit
                    .as_ref()
                    .is_some_and(|receipt| receipt.tick > world_tick)
                {
                    return Err("UI receipt is from a future tick".into());
                }
            }
        }
    }

    let mut next_events = crate::UiCollectionEvents {
        tick: context.tick,
        events: vec![],
    };
    for message in &context.input.messages {
        if message.channel == crate::UI_COLLECTION_ACTIVATE_CHANNEL {
            crate::ui_collection_events::admit_read(world, message, &mut next_events, out);
            continue;
        }
        if message.channel != UI_EDIT_CHANNEL {
            continue;
        }
        let Some(widget) = world.get::<UiWidget>(&message.entity)? else {
            out.emit(
                "ui.edit_rejected",
                &message.entity,
                None,
                "UI widget is absent",
            );
            continue;
        };
        let result: Result<UiValue, String> = (|| {
            if !crate::ui_focus::eligible_read(
                world,
                &message.entity,
                &crate::ui_focus::routing_read(world)?,
            )? {
                return Err("UI widget is outside the active modal scope".into());
            }
            if widget.disabled
                || widget.read_only
                || world
                    .get::<crate::UiStyle>(&message.entity)?
                    .is_some_and(|s| s.disabled)
            {
                return Err("UI widget is disabled or read-only".into());
            }
            if !crate::ui_control::visible_in_tree_read(world, &message.entity)? {
                return Err("UI widget is hidden".into());
            }
            let edit = UiEdit::deserialize(&message.payload)
                .map_err(|e| format!("Invalid UI edit: {e}"))?;
            let state = updated_states
                .get(&message.entity)
                .or(world.get::<UiWidgetState>(&message.entity)?)
                .unwrap();
            if state.revision != edit.expected_revision {
                return Err("UI value revision conflict".into());
            }
            if state.revision == engine_core::MAX_TICK {
                return Err("UI revision exhausted".into());
            }
            validate_widget_value(widget, &edit.value, true)?;
            if let (
                UiWidgetKind::Collection { collection },
                UiValue::Collection(next),
                UiValue::Collection(prior),
            ) = (&widget.control, &edit.value, &state.value)
            {
                if next.owner_generation != prior.owner_generation {
                    return Err("Collection owner incarnation conflict".into());
                }
                if next.selected.iter().any(|id| {
                    !prior.selected.contains(id)
                        && collection
                            .items
                            .iter()
                            .any(|item| item.id == *id && item.disabled)
                }) {
                    return Err("Cannot select a disabled collection item".into());
                }
            }
            Ok(edit.value)
        })();
        let mut state = updated_states
            .get(&message.entity)
            .or(world.get::<UiWidgetState>(&message.entity)?)
            .unwrap()
            .clone();
        let accepted = result.is_ok();
        let reason = match result {
            Ok(value) => {
                state.value = value;
                state.revision += 1;
                None
            }
            Err(message) => Some(message.chars().take(128).collect::<String>()),
        };
        state.last_edit = Some(UiEditReceipt {
            tick: context.tick,
            accepted,
            reason: reason.clone(),
        });
        updated_states.insert(message.entity.clone(), state);
        out.emit(
            if accepted {
                "ui.changed"
            } else {
                "ui.edit_rejected"
            },
            &message.entity,
            None,
            reason.as_deref().unwrap_or("UI value committed"),
        );
    }

    if !updated_states.is_empty() {
        out.set_components(updated_states.into_iter().collect())?;
    }
    if current_events != &next_events {
        out.set_resource(next_events)?;
    }
    Ok(())
}

/// Detached UI exercise retains registered contracts but strips all application
/// callbacks, including startup. The resulting checkpoint identity is distinct.
pub fn ui_preview_builder(builder: EngineBuilder) -> Result<EngineBuilder, String> {
    use engine_core::SystemDescriptor;
    let mut builder = builder.for_preview();
    builder.add_startup_system(
        SystemDescriptor::new("ui_preview.initialize"),
        |world, context| {
            initialize(world)?;
            crate::ui_drag::initialize(world)?;
            crate::ui_locale::initialize(world)?;
            crate::ui::update(world, context)
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("ui_preview.drag").before("ui_preview.resolve"),
        crate::ui_drag::update,
    )?;
    builder.add_system(SystemDescriptor::new("ui_preview.widgets"), update)?;
    builder.add_system(
        SystemDescriptor::new("ui_preview.locale"),
        crate::ui_locale::update,
    )?;
    builder.add_system(
        SystemDescriptor::new("ui_preview.resolve")
            .after("ui_preview.widgets")
            .after("ui_preview.locale"),
        crate::ui::update,
    )?;
    builder.add_restore_validator(validate_world);
    builder.add_restore_validator(crate::ui_drag::validate_world);
    builder.add_restore_validator(crate::ui_locale::validate_world);
    Ok(builder)
}
