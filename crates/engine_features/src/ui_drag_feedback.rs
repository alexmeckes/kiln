//! Read-only device presentation derived from the same hit test as release.
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiDragFeedback {
    pub source: String,
    pub source_generation: u64,
    pub payload: UiDragPayload,
    pub item: Option<UiDragItem>,
    pub point: [f32; 2],
    /// Bounded stable identity caption, not a resampled/recycled cell label.
    pub caption: String,
    pub ghost: [f32; 4],
    /// Type-compatible sampled destination, never game-policy authorization.
    pub target: Option<UiDragTargetFeedback>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiDragTargetFeedback {
    pub entity: String,
    pub generation: u64,
    pub destination: Option<UiDropDestination>,
    /// Viewport CSS pixels, already clipped to the target's visible region.
    pub marker: [f32; 4],
}

pub(super) fn sample(report: &UiDragObservation, state: &UiDragState) -> Option<UiDragFeedback> {
    if !state.dragging {
        return None;
    }
    let source = state.source.as_ref()?;
    let declaration = state.declaration.as_ref()?;
    let payload = UiDragPayload {
        kind: declaration.payload.kind.clone(),
        value: state
            .item
            .as_ref()
            .map_or_else(|| declaration.payload.value.clone(), |i| i.id.clone()),
    };
    let target = drop::target_at(
        report,
        source,
        state.item.as_ref(),
        &payload.kind,
        state.point,
    )
    .and_then(|(entity, destination)| {
        let element = &report.elements[&entity];
        let mut rect = element.rect;
        if let Some(d) = &destination {
            let cell = element
                .collection
                .as_ref()?
                .cells
                .iter()
                .find(|c| c.id == d.item.id)?;
            rect = [
                element.rect[0] + cell.rect[0],
                element.rect[1] + cell.rect[1],
                cell.rect[2],
                cell.rect[3],
            ];
            let lane = match d.axis {
                UiDropAxis::Horizontal => 0,
                UiDropAxis::Vertical => 1,
            };
            match d.placement {
                UiDropPlacement::Before => rect[lane + 2] = rect[lane + 2].min(3.),
                UiDropPlacement::After => {
                    let size = rect[lane + 2].min(3.);
                    rect[lane] += rect[lane + 2] - size;
                    rect[lane + 2] = size;
                }
                UiDropPlacement::Onto => {}
            }
        }
        let x = rect[0].max(element.clip[0]);
        let y = rect[1].max(element.clip[1]);
        let right = (rect[0] + rect[2]).min(element.clip[0] + element.clip[2]);
        let bottom = (rect[1] + rect[3]).min(element.clip[1] + element.clip[3]);
        Some(UiDragTargetFeedback {
            entity,
            generation: element.generation,
            destination,
            marker: [x, y, (right - x).max(0.), (bottom - y).max(0.)],
        })
    });
    let caption = if payload.value.is_empty() {
        &payload.kind
    } else {
        &payload.value
    }
    .chars()
    .take(32)
    .collect();
    Some(UiDragFeedback {
        source: source.clone(),
        source_generation: state.generation,
        payload,
        item: state.item.clone(),
        point: state.point,
        caption,
        ghost: [state.point[0] + 12., state.point[1] + 12., 240., 32.],
        target,
    })
}
