//! Collection activations are semantic input, not value edits or game purchases.
//! Capture is transient; the admitted current-tick frame is saved verbatim.
use crate::*;
use engine_core::{EngineBuilder, EngineWorld, InputMessage, TickContext};
use serde::{Deserialize, Serialize};

pub const UI_COLLECTION_ACTIVATE_CHANNEL: &str = "engine.ui.collection_activate@1";
pub const UI_COLLECTION_EVENTS: &str = "engine.ui_collection_events@1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiCollectionActivation {
    pub owner_generation: u64,
    pub source: String,
    pub item: String,
    pub button: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiCollectionEvent {
    pub owner: String,
    pub owner_generation: u64,
    pub source: String,
    pub item: String,
    pub button: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiCollectionEvents {
    pub tick: u64,
    pub events: Vec<UiCollectionEvent>,
}
fn validate_activation(v: &UiCollectionActivation) -> Result<(), String> {
    if v.owner_generation > engine_core::MAX_TICK
        || v.source.len() != 64
        || !v
            .source
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || v.item.is_empty()
        || v.item.len() > 96
        || v.item.chars().any(char::is_control)
        || !crate::ui_collection_presentation::button_id(&v.button)
    {
        return Err("Invalid collection activation identity".into());
    }
    Ok(())
}
fn validate_frame(frame: &UiCollectionEvents) -> Result<(), String> {
    if frame.tick > engine_core::MAX_TICK || frame.events.len() > 32 {
        return Err("Invalid collection activation frame".into());
    }
    for event in &frame.events {
        if !uuid::Uuid::parse_str(&event.owner).is_ok_and(|id| id.to_string() == event.owner) {
            return Err("Invalid collection owner".into());
        }
        validate_activation(&UiCollectionActivation {
            owner_generation: event.owner_generation,
            source: event.source.clone(),
            item: event.item.clone(),
            button: event.button.clone(),
        })?;
    }
    Ok(())
}
pub fn ui_collection_activation_message(
    owner: &str,
    activation: UiCollectionActivation,
) -> Result<InputMessage, String> {
    validate_activation(&activation)?;
    Ok(InputMessage {
        channel: UI_COLLECTION_ACTIVATE_CHANNEL.into(),
        entity: owner.into(),
        payload: serde_json::to_value(activation).map_err(|e| e.to_string())?,
    })
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource(
        UI_COLLECTION_EVENTS,
        UiCollectionEvents::default(),
        validate_frame,
    )?;
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let frame = world
        .resource::<UiCollectionEvents>()
        .ok_or("Missing collection events")?;
    validate_frame(frame)?;
    if frame.tick > world.tick() {
        return Err("Collection activation frame from future tick".into());
    }
    // An already admitted event may outlive its owner or button. Restore validates
    // its recorded identity, never resamples eligibility or repeats an effect.
    Ok(())
}
pub(crate) fn validate_world_read(world: &engine_core::ReadWorld<'_>) -> Result<(), String> {
    let frame = world
        .resource::<UiCollectionEvents>()?
        .ok_or("Missing collection events")?;
    validate_frame(frame)?;
    if frame.tick > world.tick() {
        return Err("Collection activation frame from future tick".into());
    }
    Ok(())
}
pub(crate) fn begin_frame(world: &mut EngineWorld, context: &TickContext) {
    *world.resource_mut::<UiCollectionEvents>().unwrap() = UiCollectionEvents {
        tick: context.tick,
        events: vec![],
    };
}
pub(crate) fn admit_read(
    world: &engine_core::ReadWorld<'_>,
    message: &InputMessage,
    events: &mut UiCollectionEvents,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) {
    let result = (|| -> Result<UiCollectionActivation, String> {
        let activation: UiCollectionActivation =
            serde::Deserialize::deserialize(&message.payload).map_err(|e| e.to_string())?;
        validate_activation(&activation)?;
        let widget = world
            .get::<UiWidget>(&message.entity)?
            .ok_or("Collection owner absent")?;
        let UiWidgetKind::Collection { collection } = &widget.control else {
            return Err("Owner is not a collection".into());
        };
        if widget.disabled
            || widget.read_only
            || world
                .get::<UiStyle>(&message.entity)?
                .is_some_and(|s| s.disabled)
            || !crate::ui_focus::eligible_read(
                world,
                &message.entity,
                &crate::ui_focus::routing_read(world)?,
            )?
            || !crate::ui_control::visible_in_tree_read(world, &message.entity)?
        {
            return Err("Collection is not interactive in the active UI scope".into());
        }
        if world
            .entity_lifetime(&message.entity)?
            .is_none_or(|l| l.generation != activation.owner_generation)
            || collection.source() != activation.source
        {
            return Err("Collection activation identity conflict".into());
        }
        let item = collection
            .items
            .iter()
            .find(|i| i.id == activation.item)
            .ok_or("Collection item absent")?;
        let p = collection
            .presentation
            .as_ref()
            .ok_or("Collection buttons absent")?;
        let button = p
            .items
            .get(&activation.item)
            .and_then(|i| i.buttons.get(&activation.button))
            .ok_or("Collection button absent")?;
        if item.disabled || button.disabled || !p.buttons.iter().any(|b| b.id == activation.button)
        {
            return Err("Collection button disabled or absent".into());
        }
        if events.events.len() >= 32 {
            return Err("Collection activation frame exceeds 32 events".into());
        }
        Ok(activation)
    })();
    match result {
        Ok(activation) => events.events.push(UiCollectionEvent {
            owner: message.entity.clone(),
            owner_generation: activation.owner_generation,
            source: activation.source,
            item: activation.item,
            button: activation.button,
        }),
        Err(reason) => out.emit("ui.collection_rejected", &message.entity, None, reason),
    }
}
pub(crate) fn admit(world: &mut EngineWorld, message: &InputMessage) {
    let result = (|| -> Result<UiCollectionActivation, String> {
        let activation: UiCollectionActivation =
            serde::Deserialize::deserialize(&message.payload).map_err(|e| e.to_string())?;
        validate_activation(&activation)?;
        let widget = world
            .get::<UiWidget>(&message.entity)
            .ok_or("Collection owner absent")?;
        let UiWidgetKind::Collection { collection } = &widget.control else {
            return Err("Owner is not a collection".into());
        };
        let source = crate::ui_source::UiSource::World(world);
        if widget.disabled
            || widget.read_only
            || world
                .get::<UiStyle>(&message.entity)
                .is_some_and(|s| s.disabled)
            || !crate::ui_focus::eligible(
                source,
                &message.entity,
                &crate::ui_focus::routing(source)?,
            )?
            || !crate::ui_control::visible_in_tree(source, &message.entity)?
        {
            return Err("Collection is not interactive in the active UI scope".into());
        }
        if world
            .entity_lifetime(&message.entity)
            .is_none_or(|l| l.generation != activation.owner_generation)
            || collection.source() != activation.source
        {
            return Err("Collection activation identity conflict".into());
        }
        let item = collection
            .items
            .iter()
            .find(|i| i.id == activation.item)
            .ok_or("Collection item absent")?;
        let p = collection
            .presentation
            .as_ref()
            .ok_or("Collection buttons absent")?;
        let button = p
            .items
            .get(&activation.item)
            .and_then(|i| i.buttons.get(&activation.button))
            .ok_or("Collection button absent")?;
        if item.disabled || button.disabled || !p.buttons.iter().any(|b| b.id == activation.button)
        {
            return Err("Collection button disabled or absent".into());
        }
        if world.resource::<UiCollectionEvents>().unwrap().events.len() >= 32 {
            return Err("Collection activation frame exceeds 32 events".into());
        }
        Ok(activation)
    })();
    match result {
        Ok(activation) => world
            .resource_mut::<UiCollectionEvents>()
            .unwrap()
            .events
            .push(UiCollectionEvent {
                owner: message.entity.clone(),
                owner_generation: activation.owner_generation,
                source: activation.source,
                item: activation.item,
                button: activation.button,
            }),
        Err(reason) => world.emit("ui.collection_rejected", &message.entity, None, &reason),
    }
}
