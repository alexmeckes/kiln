//! Native device drafts. Only revision-guarded InputMessages reach simulation.
//! No device callback writes a component or invents an authoritative revision.
use engine_core::{EngineWorld, InputMessage};
use engine_features::{
    UI_EDIT_CHANNEL, UiLayoutReport, UiValue, UiWidget, UiWidgetKind, UiWidgetState,
};
use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;

struct Draft {
    lifetime: engine_core::deferred_commands::EntityLifetime,
    definition: UiWidget,
    revision: u64,
    value: UiValue,
    cursor: usize,
    anchor: usize,
    option: usize,
    first_row: usize,
    pending: bool,
    size: [f32; 2],
    pressed_item: Option<(String, u64)>,
}
#[derive(Default)]
pub(super) struct Widgets {
    drafts: BTreeMap<String, Draft>,
    pub rejected: u64,
}
impl Widgets {
    pub fn clear(&mut self) {
        self.drafts.clear();
    }
    pub fn cancel(&mut self, id: &str) {
        self.drafts.remove(id);
    }
    pub fn reconcile(&mut self, world: &EngineWorld, layout: &UiLayoutReport) {
        self.drafts.retain(|id, draft| {
            world.entity_lifetime(id).as_ref() == Some(&draft.lifetime)
                && world.get::<UiWidget>(id) == Some(&draft.definition)
                && layout
                    .elements
                    .get(id)
                    .is_some_and(|e| e.visible && e.interactive)
        });
        for (id, element) in &layout.elements {
            let Some(definition) = world.get::<UiWidget>(id) else {
                continue;
            };
            if !element.visible || !element.interactive {
                continue;
            }
            let Some(lifetime) = world.entity_lifetime(id) else {
                continue;
            };
            let state = world
                .get::<UiWidgetState>(id)
                .cloned()
                .unwrap_or_else(|| definition.initial_state());
            let draft = self.drafts.entry(id.clone()).or_insert_with(|| Draft {
                lifetime,
                definition: definition.clone(),
                revision: state.revision,
                value: state.value.clone(),
                cursor: match &state.value {
                    UiValue::Text(v) => v.len(),
                    _ => 0,
                },
                anchor: match &state.value {
                    UiValue::Text(v) => v.len(),
                    _ => 0,
                },
                option: 0,
                first_row: 0,
                pending: false,
                size: [element.rect[2], element.rect[3]],
                pressed_item: None,
            });
            draft.size = [element.rect[2], element.rect[3]];
            if state.revision != draft.revision {
                draft.pressed_item = None;
                // A completed external edit wins. Never silently retarget an old
                // pending edit to the newer revision.
                if draft.value != state.value {
                    draft.cursor = 0;
                    draft.anchor = 0;
                }
                draft.value = state.value;
                draft.revision = state.revision;
                draft.pending = false;
            }
        }
    }
    /// Hit testing and painting must observe the same uncommitted scroll draft.
    pub fn project_collections(&self, layout: &mut UiLayoutReport) {
        for (id, draft) in &self.drafts {
            let (UiWidgetKind::Collection { collection }, UiValue::Collection(value)) =
                (&draft.definition.control, &draft.value)
            else {
                continue;
            };
            let Some(element) = layout.elements.get_mut(id) else {
                continue;
            };
            if element
                .widget
                .as_ref()
                .is_some_and(|widget| widget.value == draft.value)
            {
                continue;
            }
            if let Ok(view) = collection.view(value, [element.rect[2], element.rect[3]]) {
                element.collection = Some(view);
                if let Some(widget) = &mut element.widget {
                    widget.value = draft.value.clone();
                }
            }
        }
    }
    pub fn value(&self, id: &str) -> Option<&UiValue> {
        self.drafts.get(id).map(|d| &d.value)
    }
    pub fn selection(&self, id: &str) -> Option<(usize, usize)> {
        self.drafts
            .get(id)
            .filter(|d| matches!(d.value, UiValue::Text(_)))
            .map(|d| (d.cursor, d.anchor))
    }
    pub fn option(&self, id: &str) -> Option<usize> {
        self.drafts
            .get(id)
            .filter(|d| matches!(d.definition.control, UiWidgetKind::List { .. }))
            .map(|d| d.option.saturating_sub(d.first_row))
    }
    pub fn is_widget(&self, id: &str) -> bool {
        self.drafts.contains_key(id)
    }
    pub fn is_text(&self, id: &str) -> bool {
        self.drafts
            .get(id)
            .is_some_and(|d| matches!(d.value, UiValue::Text(_)))
    }
    pub fn text(&mut self, id: &str, text: &str) -> bool {
        let Some(d) = self.drafts.get_mut(id) else {
            return false;
        };
        let UiWidgetKind::TextEntry {
            max_bytes,
            multiline,
            ..
        } = d.definition.control
        else {
            return false;
        };
        if d.definition.read_only {
            return true;
        }
        let UiValue::Text(value) = &d.value else {
            return true;
        };
        let insertion: String = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|c| !c.is_control() || (multiline && *c == '\n'))
            .collect();
        if insertion.is_empty() {
            return true;
        }
        let (start, end) = (d.cursor.min(d.anchor), d.cursor.max(d.anchor));
        if value.len() - (end - start) + insertion.len() > max_bytes {
            self.rejected += 1;
            return true;
        }
        let mut next = value.clone();
        next.replace_range(start..end, &insertion);
        d.cursor = start + insertion.len();
        d.anchor = d.cursor;
        d.value = UiValue::Text(next);
        d.pending = true;
        true
    }
    pub fn collection_command(
        &mut self,
        id: &str,
        command: engine_features::UiCollectionCommand,
    ) -> bool {
        let Some(d) = self.drafts.get_mut(id) else {
            return false;
        };
        let (UiWidgetKind::Collection { collection }, UiValue::Collection(value)) =
            (&d.definition.control, &d.value)
        else {
            return false;
        };
        if d.definition.read_only {
            return true;
        }
        match collection.command(value, d.size, command) {
            Ok(next) if &next != value => {
                d.value = UiValue::Collection(next);
                d.pending = true;
            }
            Ok(_) => (),
            Err(_) => self.rejected += 1,
        }
        true
    }
    pub fn pointer_down(&mut self, id: &str, point: [f32; 2], rect: [f32; 4]) {
        let Some(d) = self.drafts.get_mut(id) else {
            return;
        };
        let (UiWidgetKind::Collection { collection }, UiValue::Collection(value)) =
            (&d.definition.control, &d.value)
        else {
            return;
        };
        d.pressed_item = collection
            .view(value, d.size)
            .ok()
            .and_then(|view| {
                view.cells.into_iter().find(|cell| {
                    let r = cell.rect;
                    point[0] >= rect[0] + r[0]
                        && point[0] < rect[0] + r[0] + r[2]
                        && point[1] >= rect[1] + r[1]
                        && point[1] < rect[1] + r[1] + r[3]
                })
            })
            .map(|cell| (cell.id, d.revision));
    }
    pub fn key(&mut self, id: &str, code: &str, down: bool, shift: bool, shortcut: bool) -> bool {
        if down
            && self.collection_command(
                id,
                engine_features::UiCollectionCommand::Key { code: code.into() },
            )
        {
            return true;
        }

        let Some(d) = self.drafts.get_mut(id) else {
            return false;
        };
        if !down {
            return true;
        }
        if let UiValue::Text(value) = &mut d.value {
            let boundaries: Vec<_> = value
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain(std::iter::once(value.len()))
                .collect();
            let prior = |at| boundaries.iter().copied().rfind(|i| *i < at).unwrap_or(0);
            let next = |at| {
                boundaries
                    .iter()
                    .copied()
                    .find(|i| *i > at)
                    .unwrap_or(value.len())
            };
            match code {
                "KeyA" if shortcut => {
                    d.anchor = 0;
                    d.cursor = value.len();
                }
                "ArrowLeft" => {
                    d.cursor = if !shift && d.cursor != d.anchor {
                        d.cursor.min(d.anchor)
                    } else {
                        prior(d.cursor)
                    };
                    if !shift {
                        d.anchor = d.cursor;
                    }
                }
                "ArrowRight" => {
                    d.cursor = if !shift && d.cursor != d.anchor {
                        d.cursor.max(d.anchor)
                    } else {
                        next(d.cursor)
                    };
                    if !shift {
                        d.anchor = d.cursor;
                    }
                }
                "Home" => {
                    d.cursor = 0;
                    if !shift {
                        d.anchor = 0;
                    }
                }
                "End" => {
                    d.cursor = value.len();
                    if !shift {
                        d.anchor = d.cursor;
                    }
                }
                "Backspace" | "Delete" if !d.definition.read_only => {
                    let (mut start, mut end) = (d.cursor.min(d.anchor), d.cursor.max(d.anchor));
                    if start == end {
                        if code == "Backspace" {
                            start = prior(start);
                        } else {
                            end = next(end);
                        }
                    }
                    if start != end {
                        value.replace_range(start..end, "");
                        d.cursor = start;
                        d.anchor = start;
                        d.pending = true;
                    }
                }
                _ => {}
            }
            return true;
        }
        if d.definition.read_only {
            return true;
        }
        let previous = d.value.clone();
        match (&d.definition.control, &mut d.value) {
            (UiWidgetKind::Toggle { .. }, UiValue::Toggle(value))
                if matches!(code, "Space" | "Enter") =>
            {
                *value = !*value
            }
            (UiWidgetKind::Slider { min, max, step, .. }, UiValue::Number(value)) => {
                *value = match code {
                    "ArrowLeft" | "ArrowDown" => (*value - step).max(*min),
                    "ArrowRight" | "ArrowUp" => (*value + step).min(*max),
                    "Home" => *min,
                    "End" => *max,
                    _ => *value,
                };
                *value = (*min + ((*value - min) / step).round() * step).clamp(*min, *max);
            }
            (UiWidgetKind::Select { options, .. }, UiValue::Selection(value)) => {
                let valid: Vec<_> = options.iter().filter(|o| !o.disabled).collect();
                if !valid.is_empty() {
                    let index = valid.iter().position(|o| o.id == *value).unwrap_or(0);
                    let target = match code {
                        "ArrowUp" | "ArrowLeft" => index.saturating_sub(1),
                        "ArrowDown" | "ArrowRight" => (index + 1).min(valid.len() - 1),
                        "Home" => 0,
                        "End" => valid.len() - 1,
                        _ => index,
                    };
                    *value = valid[target].id.clone();
                }
            }
            (
                UiWidgetKind::List {
                    options,
                    max_selected,
                    ..
                },
                UiValue::Selections(values),
            ) => {
                let valid: Vec<_> = options
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| !o.disabled)
                    .map(|(i, _)| i)
                    .collect();
                if !valid.is_empty() {
                    let index = valid.iter().position(|i| *i == d.option).unwrap_or(0);
                    let next = match code {
                        "ArrowUp" => index.saturating_sub(1),
                        "ArrowDown" => (index + 1).min(valid.len() - 1),
                        "Home" => 0,
                        "End" => valid.len() - 1,
                        _ => index,
                    };
                    d.option = valid[next];
                    if matches!(code, "Space" | "Enter") {
                        let id = &options[d.option].id;
                        if values.contains(id) {
                            values.retain(|v| v != id);
                        } else if values.len() < *max_selected {
                            values.push(id.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        if d.value != previous {
            d.pending = true;
        }
        true
    }
    pub fn click(&mut self, id: &str, point: [f32; 2], rect: [f32; 4], row_height: f32) {
        let Some(d) = self.drafts.get_mut(id) else {
            return;
        };
        if d.definition.read_only {
            return;
        }
        if let (UiWidgetKind::Collection { collection }, UiValue::Collection(value)) =
            (&d.definition.control, &d.value)
        {
            let current = collection.view(value, d.size).ok().and_then(|view| {
                view.cells.into_iter().find(|cell| {
                    let r = cell.rect;
                    point[0] >= rect[0] + r[0]
                        && point[0] < rect[0] + r[0] + r[2]
                        && point[1] >= rect[1] + r[1]
                        && point[1] < rect[1] + r[1] + r[3]
                })
            });
            if let (Some((pressed, revision)), Some(cell)) = (d.pressed_item.take(), current)
                && revision == d.revision
                && pressed == cell.id
            {
                self.collection_command(
                    id,
                    engine_features::UiCollectionCommand::Select { id: pressed },
                );
            }
            return;
        }
        match (&d.definition.control, &mut d.value) {
            (UiWidgetKind::Slider { min, max, step, .. }, UiValue::Number(value)) => {
                let ratio = f64::from(((point[0] - rect[0]) / rect[2]).clamp(0., 1.));
                *value = (*min + ((ratio * (max - min)) / step).round() * step).clamp(*min, *max);
                d.pending = true;
            }
            (
                UiWidgetKind::List {
                    options,
                    max_selected,
                    ..
                },
                UiValue::Selections(values),
            ) => {
                let row =
                    d.first_row + ((point[1] - rect[1]) / row_height.max(1.)).floor() as usize;
                if let Some(option) = options.get(row).filter(|o| !o.disabled) {
                    d.option = row;
                    if values.contains(&option.id) {
                        values.retain(|v| v != &option.id);
                    } else if values.len() < *max_selected {
                        values.push(option.id.clone());
                    }
                    d.pending = true;
                }
            }
            (UiWidgetKind::TextEntry { .. }, UiValue::Text(v)) => {
                d.cursor = v.len();
                d.anchor = d.cursor;
            }
            (UiWidgetKind::Select { .. }, _) => {
                self.key(id, "ArrowDown", true, false, false);
            }
            _ => {
                self.key(id, "Space", true, false, false);
            }
        }
    }
    pub fn label(&mut self, id: &str, widget: &UiWidget, value: &UiValue, rows: usize) -> String {
        if let (UiWidgetKind::List { options, .. }, UiValue::Selections(selected)) =
            (&widget.control, value)
        {
            // Keep even 128 maximum-sized labels inside the text painter's byte
            // budget. The focused row stays visible without changing list values.
            let rows = rows.clamp(1, 7);
            let first = if let Some(d) = self.drafts.get_mut(id) {
                if d.option < d.first_row {
                    d.first_row = d.option;
                }
                if d.option >= d.first_row + rows {
                    d.first_row = d.option + 1 - rows;
                }
                d.first_row = d.first_row.min(options.len().saturating_sub(rows));
                d.first_row
            } else {
                0
            };
            return options
                .iter()
                .skip(first)
                .take(rows)
                .map(|o| {
                    let text: String = o
                        .label
                        .chars()
                        .map(|c| if c.is_control() { ' ' } else { c })
                        .collect();
                    format!(
                        "{} {}",
                        if selected.contains(&o.id) {
                            "[x]"
                        } else {
                            "[ ]"
                        },
                        text
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        label(widget, value)
    }
    pub fn messages(
        &mut self,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<Vec<InputMessage>, String> {
        let mut messages = Vec::new();
        let mut bytes = 0;
        for (id, d) in &mut self.drafts {
            if !d.pending {
                continue;
            }
            let message = InputMessage {
                channel: UI_EDIT_CHANNEL.into(),
                entity: id.clone(),
                payload: serde_json::json!({"expected_revision":d.revision,"value":d.value}),
            };
            let size = serde_json::to_vec(&message)
                .map_err(|e| e.to_string())?
                .len();
            // The caller reserves transport space for ordered drag observations
            // and NativeInput's capture-reset message. Keep remaining drafts.
            if messages.len() == max_messages || bytes + size > max_bytes {
                break;
            }
            bytes += size;
            messages.push(message);
            d.pending = false;
        }
        Ok(messages)
    }
}

pub(super) fn label(widget: &UiWidget, value: &UiValue) -> String {
    match (&widget.control, value) {
        (_, UiValue::Text(text)) => text.clone(),
        (_, UiValue::Toggle(v)) => if *v { "[x]" } else { "[ ]" }.into(),
        (_, UiValue::Number(v)) => format!("{v:.2}"),
        (UiWidgetKind::Select { options, .. }, UiValue::Selection(v)) => options
            .iter()
            .find(|o| &o.id == v)
            .map(|o| o.label.clone())
            .unwrap_or_default(),
        (UiWidgetKind::List { options, .. }, UiValue::Selections(v)) => options
            .iter()
            .map(|o| {
                format!(
                    "{} {}",
                    if v.contains(&o.id) { "[x]" } else { "[ ]" },
                    o.label
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}
