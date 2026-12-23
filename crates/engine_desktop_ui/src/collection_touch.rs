//! Device adapter for the shared transient collection gesture policy.
use super::*;
use engine_features::{
    UiCollectionCommand, UiCollectionTouchCommand, UiCollectionTouchObservation,
};
impl NativeUi {
    pub(super) fn collection_touch_command(
        &mut self,
        report: &UiLayoutReport,
        entity: Option<&str>,
        command: UiCollectionTouchCommand,
    ) -> bool {
        let observation = entity
            .or(self.collection_touch.entity.as_deref())
            .and_then(|id| UiCollectionTouchObservation::from_layout(report, id));
        let pointer = self.collection_touch.pointer.clone();
        let output = engine_features::ui_collection_touch_transition(
            observation.as_ref(),
            &mut self.collection_touch,
            command,
        );
        if let Some(id) = output.entity {
            if let Some(activation) = output.activate {
                self.widgets.queue_activation(&id, activation);
            }
            if output.scroll_delta != 0. {
                self.widgets.collection_command(
                    &id,
                    UiCollectionCommand::Scroll {
                        delta: output.scroll_delta,
                    },
                );
            }
            if let Some(item) = output.select {
                self.widgets
                    .collection_command(&id, UiCollectionCommand::Select { id: item });
            }
        }
        for command in output.drag {
            if matches!(command, engine_features::UiDragCommand::Cancel)
                && self.drag.pointer() != pointer.as_deref()
            {
                continue;
            }
            self.drag.command(report, command);
        }
        // The bounded drag queue may cancel a promoted gesture. Never revive it.
        if self.collection_touch.phase == engine_features::UiCollectionTouchPhase::Drag
            && self.drag.pointer() != self.collection_touch.pointer.as_deref()
        {
            self.collection_touch = Default::default();
        }
        output.handled
    }
}
