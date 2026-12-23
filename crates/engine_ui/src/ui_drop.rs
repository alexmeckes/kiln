//! Destination sampling and admission. Geometry is a device observation;
//! IDs/content pins are rechecked at the fixed tick without re-hit-testing.
use super::*;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiDropAxis {
    Horizontal,
    Vertical,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiDropPlacement {
    Before,
    Onto,
    After,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiDropDestination {
    pub item: UiDragItem,
    pub placement: UiDropPlacement,
    pub axis: UiDropAxis,
}

pub(super) fn validate_owner(
    source: UiSource<'_>,
    id: &str,
    target: &UiDropTarget,
) -> Result<(), String> {
    if !source.has_ui(id) {
        return Err("Drop target requires UI".into());
    }
    if target.item_axis.is_some()
        && source
            .component::<crate::UiWidget>(id, crate::UI_WIDGET)?
            .is_none_or(|w| !matches!(w.control, crate::UiWidgetKind::Collection { .. }))
    {
        return Err("Item drop target requires a collection widget".into());
    }
    Ok(())
}

pub(super) fn validate_owner_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    target: &UiDropTarget,
) -> Result<(), String> {
    if world.get::<crate::UiElement>(id)?.is_none() {
        return Err("Drop target requires UI".into());
    }
    if target.item_axis.is_some()
        && crate::ui_source::read_world_component::<crate::UiWidget>(world, id)?
            .is_none_or(|w| !matches!(w.control, crate::UiWidgetKind::Collection { .. }))
    {
        return Err("Item drop target requires a collection widget".into());
    }
    Ok(())
}

pub(super) fn target_at(
    report: &UiDragObservation,
    source: &str,
    source_item: Option<&UiDragItem>,
    kind: &str,
    point: [f32; 2],
) -> Option<(String, Option<UiDropDestination>)> {
    // Top surfaces block lower targets even when incompatible, disabled or on
    // empty space. Only explicit item targets can accept within their own source.
    let (id, element) = report
        .elements
        .iter()
        .filter(|(id, e)| {
            (id.as_str() != source
                || (source_item.is_some()
                    && e.target.as_ref().is_some_and(|t| t.item_axis.is_some())))
                && available(e)
                && contains(e.rect, point)
                && contains(e.clip, point)
                && (e.source.is_some() || e.target.is_some() || e.interactive)
        })
        .max_by(|(a, x), (b, y)| (x.z_index, a).cmp(&(y.z_index, b)))?;
    let target = element
        .target
        .as_ref()
        .filter(|t| !t.disabled && t.accepts.iter().any(|v| v == kind))?;
    let destination = if let Some(axis) = target.item_axis {
        let collection = element.collection.as_ref()?;
        let local = [point[0] - element.rect[0], point[1] - element.rect[1]];
        let cell = collection.cells.iter().find(|c| contains(c.rect, local))?;
        if cell.disabled || (id == source && source_item.is_some_and(|item| item.id == cell.id)) {
            return None;
        }
        let lane = match axis {
            UiDropAxis::Horizontal => 0,
            UiDropAxis::Vertical => 1,
        };
        let fraction = (local[lane] - cell.rect[lane]) / cell.rect[lane + 2];
        let placement = if fraction < 0.25 {
            UiDropPlacement::Before
        } else if fraction >= 0.75 {
            UiDropPlacement::After
        } else {
            UiDropPlacement::Onto
        };
        Some(UiDropDestination {
            item: UiDragItem {
                id: cell.id.clone(),
                source: collection.source.clone(),
            },
            placement,
            axis,
        })
    } else {
        None
    };
    Some((id.clone(), destination))
}

pub(super) fn same_owner_valid(event: &UiDragEvent) -> bool {
    if event.target.as_deref() != Some(&event.source) {
        return true;
    }
    match (&event.item, &event.destination) {
        (Some(source), Some(destination)) => {
            source.id != destination.item.id
                && source.source == destination.item.source
                && event.target_generation == Some(event.source_generation)
        }
        _ => false,
    }
}

pub(super) fn destination_matches(
    world: &EngineWorld,
    event: &UiDragEvent,
    target: &UiDropTarget,
) -> bool {
    match (target.item_axis, &event.destination) {
        (None, None) => true,
        (Some(axis), Some(destination)) if axis == destination.axis => {
            let Some(widget) = event
                .target
                .as_ref()
                .and_then(|id| world.get::<crate::UiWidget>(id))
            else {
                return false;
            };
            let crate::UiWidgetKind::Collection { collection } = &widget.control else {
                return false;
            };
            !widget.disabled
                && !widget.read_only
                && collection.source() == destination.item.source
                && collection
                    .items
                    .iter()
                    .any(|i| i.id == destination.item.id && !i.disabled)
        }
        _ => false,
    }
}

pub(super) fn destination_matches_read(
    world: &engine_core::ReadWorld<'_>,
    event: &UiDragEvent,
    target: &UiDropTarget,
) -> Result<bool, String> {
    match (target.item_axis, &event.destination) {
        (None, None) => Ok(true),
        (Some(axis), Some(destination)) if axis == destination.axis => {
            let Some(target_id) = event.target.as_ref() else {
                return Ok(false);
            };
            let Some(widget) = world.get::<crate::UiWidget>(target_id)? else {
                return Ok(false);
            };
            let crate::UiWidgetKind::Collection { collection } = &widget.control else {
                return Ok(false);
            };
            Ok(!widget.disabled
                && !widget.read_only
                && collection.source() == destination.item.source
                && collection
                    .items
                    .iter()
                    .any(|i| i.id == destination.item.id && !i.disabled))
        }
        _ => Ok(false),
    }
}

pub(super) fn scene_diagnostics(scene: &engine_model::Scene) -> Vec<engine_model::Diagnostic> {
    scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            let target: UiDropTarget =
                serde_json::from_value(entity.components.get(UI_DROP_TARGET)?.clone()).ok()?;
            validate_owner(UiSource::Scene(scene), id, &target)
                .err()
                .map(|message| {
                    engine_model::Diagnostic::new(
                        "ui_drop_owner",
                        format!("/entities/{id}/components/{UI_DROP_TARGET}"),
                        message,
                    )
                })
        })
        .collect()
}
