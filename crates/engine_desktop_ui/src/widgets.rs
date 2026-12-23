//! Native device drafts. Guarded edits and collection activations reach simulation.
//! No device callback writes a component or invents an authoritative revision.
use engine_core::{EngineWorld, InputMessage};
use engine_features::{
    UI_EDIT_CHANNEL, UiLayoutReport, UiValue, UiWidget, UiWidgetKind, UiWidgetState,
};
use std::collections::{BTreeMap, VecDeque};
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
    pressed_button: Option<(String, String, bool)>,
    button_focus: Option<(String, String)>,
}
impl Draft {
    fn reconcile_button_focus(&mut self) {
        if self.button_focus.as_ref().is_some_and(|(item, _)| {
            !matches!(&self.value, UiValue::Collection(value) if value.focused.as_ref() == Some(item))
        }) {
            self.button_focus = None;
        }
    }
}
#[derive(Default)]
pub(super) struct Widgets {
    drafts: BTreeMap<String, Draft>,
    pub rejected: u64,
    activations: VecDeque<InputMessage>,
    releases: BTreeMap<
        (String, String, String),
        (engine_features::UiCollectionActivation, std::time::Instant),
    >,
}
impl Widgets {
    pub fn clear(&mut self) {
        self.drafts.clear();
        self.activations.clear();
        self.releases.clear();
    }
    pub fn cancel(&mut self, id: &str) {
        self.drafts.remove(id);
    }
    pub fn reconcile(&mut self, world: &EngineWorld, layout: &UiLayoutReport) {
        self.drafts.retain(|id, draft| {
            world.entity_lifetime(id).as_ref() == Some(&draft.lifetime)
                && world
                    .get::<UiWidget>(id)
                    .is_some_and(|widget| widget.input_compatible(&draft.definition))
                && layout
                    .elements
                    .get(id)
                    .is_some_and(|e| e.visible && e.interactive)
        });
        for (id, element) in &layout.elements {
            if !element.visible || !element.interactive {
                continue;
            }
            let Some(definition) = world.get::<UiWidget>(id) else {
                continue;
            };
            let Some(lifetime) = world.entity_lifetime(id) else {
                continue;
            };
            let size = [element.rect[2], element.rect[3]];
            if let Some(draft) = self.drafts.get_mut(id) {
                if draft.definition != *definition {
                    draft.definition = definition.clone();
                }
                draft.size = size;
                if let Some(state) = world.get::<UiWidgetState>(id) {
                    if state.revision != draft.revision {
                        draft.pressed_item = None;
                        // A completed external edit wins. Never silently retarget an old
                        // pending edit to the newer revision.
                        if draft.value != state.value {
                            draft.cursor = 0;
                            draft.anchor = 0;
                        }
                        draft.value = state.value.clone();
                        draft.revision = state.revision;
                        draft.pending = false;
                    }
                } else {
                    let state = definition.initial_state();
                    if state.revision != draft.revision {
                        draft.pressed_item = None;
                        if draft.value != state.value {
                            draft.cursor = 0;
                            draft.anchor = 0;
                        }
                        draft.value = state.value;
                        draft.revision = state.revision;
                        draft.pending = false;
                    }
                }
                draft.reconcile_button_focus();
            } else {
                let state = world
                    .get::<UiWidgetState>(id)
                    .cloned()
                    .unwrap_or_else(|| definition.initial_state());
                let len = match &state.value {
                    UiValue::Text(v) => v.len(),
                    _ => 0,
                };
                let mut draft = Draft {
                    lifetime,
                    definition: definition.clone(),
                    revision: state.revision,
                    value: state.value,
                    cursor: len,
                    anchor: len,
                    option: 0,
                    first_row: 0,
                    pending: false,
                    size,
                    pressed_item: None,
                    pressed_button: None,
                    button_focus: None,
                };
                draft.reconcile_button_focus();
                self.drafts.insert(id.clone(), draft);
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
            if let Ok(mut view) = collection.view(value, [element.rect[2], element.rect[3]]) {
                if layout.grid.is_some() {
                    view.snap_grid();
                }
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
                d.reconcile_button_focus();
                d.pending = true;
            }
            Ok(_) => (),
            Err(_) => self.rejected += 1,
        }
        true
    }
    fn button_hit(d: &Draft, point: [f32; 2], rect: [f32; 4]) -> Option<(String, String, bool)> {
        let (UiWidgetKind::Collection { collection }, UiValue::Collection(value)) =
            (&d.definition.control, &d.value)
        else {
            return None;
        };
        let local = [point[0] - rect[0], point[1] - rect[1]];
        collection
            .view(value, d.size)
            .ok()?
            .cells
            .into_iter()
            .find_map(|cell| {
                if !hit(cell.rect, local) {
                    return None;
                }
                let p = [local[0] - cell.rect[0], local[1] - cell.rect[1]];
                cell.buttons
                    .iter()
                    .find(|button| hit(button.rect, p))
                    .map(|button| {
                        (
                            cell.id.clone(),
                            button.id.clone(),
                            cell.disabled || button.disabled,
                        )
                    })
            })
    }
    pub fn button_released(&self, owner: &str, item: &str, button: &str, duration: u16) -> bool {
        if self.releases.is_empty() {
            return false;
        }
        self.releases
            .iter()
            .find(|((o, i, b), _)| o == owner && i == item && b == button)
            .is_some_and(|(_, (a, time))| {
                time.elapsed().as_millis() < u128::from(duration)
                    && self.drafts.get(owner).is_some_and(|d| {
                        matches!(&d.value, UiValue::Collection(v) if v.source == a.source && v.owner_generation == a.owner_generation)
                    })
            })
    }
    pub fn button_visual(
        &self,
        owner: &str,
        item: &str,
        button: &str,
        _index: usize,
    ) -> (bool, bool) {
        let Some(d) = self.drafts.get(owner) else {
            return (false, false);
        };
        let pressed = d
            .pressed_button
            .as_ref()
            .is_some_and(|(i, b, disabled)| i == item && b == button && !disabled);
        let focused = d
            .button_focus
            .as_ref()
            .is_some_and(|(i, b)| i == item && b == button)
            && matches!(&d.value, UiValue::Collection(value) if value.focused.as_deref() == Some(item));
        (pressed, focused)
    }
    pub fn button_at(&self, id: &str, point: [f32; 2], rect: [f32; 4]) -> bool {
        self.drafts
            .get(id)
            .is_some_and(|d| Self::button_hit(d, point, rect).is_some())
    }
    pub fn pointer_move(&mut self, point: [f32; 2], layout: &UiLayoutReport) {
        for (id, d) in &mut self.drafts {
            if d.pressed_button.is_some()
                && !layout.elements.get(id).is_some_and(|e| {
                    e.contains_point(point)
                        && Self::button_hit(d, point, e.rect).as_ref() == d.pressed_button.as_ref()
                })
            {
                d.pressed_button = None;
                d.pressed_item = None;
            }
        }
    }
    pub fn cancel_button_presses(&mut self) {
        for d in self.drafts.values_mut() {
            if d.pressed_button.take().is_some() {
                d.pressed_item = None;
            }
        }
    }
    pub fn queue_activation(
        &mut self,
        id: &str,
        activation: engine_features::UiCollectionActivation,
    ) {
        if self.activations.len() < 32 {
            self.releases
                .retain(|_, (_, time)| time.elapsed().as_millis() < 500);
            if self.releases.len() < 256 {
                self.releases.insert(
                    (
                        id.into(),
                        activation.item.clone(),
                        activation.button.clone(),
                    ),
                    (activation.clone(), std::time::Instant::now()),
                );
            }
            self.activations.push_back(InputMessage {
                channel: engine_features::UI_COLLECTION_ACTIVATE_CHANNEL.into(),
                entity: id.into(),
                payload: serde_json::to_value(activation).expect("serializable activation"),
            });
        } else {
            self.rejected += 1;
        }
    }
    fn collection_button_key(&mut self, id: &str, code: &str) -> bool {
        let Some(d) = self.drafts.get_mut(id) else {
            return false;
        };
        let (UiWidgetKind::Collection { collection }, UiValue::Collection(value)) =
            (&d.definition.control, &d.value)
        else {
            return false;
        };
        if matches!(code, "ArrowUp" | "ArrowDown" | "Home" | "End") {
            d.button_focus = None;
            return false;
        }
        let Some(cell) = collection
            .view(value, d.size)
            .ok()
            .and_then(|view| view.cells.into_iter().find(|cell| cell.focused))
        else {
            return false;
        };
        if cell.buttons.is_empty() {
            d.button_focus = None;
            return false;
        }
        let focused = d
            .button_focus
            .as_ref()
            .filter(|(item, _)| item == &cell.id)
            .and_then(|(_, id)| cell.buttons.iter().position(|button| &button.id == id));
        if d.button_focus.is_some() && focused.is_none() {
            d.button_focus = None;
        }
        match code {
            "ArrowRight" => {
                let index = focused.map_or(0, |i| (i + 1).min(cell.buttons.len() - 1));
                d.button_focus = Some((cell.id.clone(), cell.buttons[index].id.clone()));
                true
            }
            "ArrowLeft" => {
                d.button_focus = match focused {
                    Some(i) => i.checked_sub(1),
                    None => Some(cell.buttons.len() - 1),
                }
                .map(|index| (cell.id.clone(), cell.buttons[index].id.clone()));
                true
            }
            "Enter" | "Space" if focused.is_some() => {
                let button = &cell.buttons[focused.unwrap()];
                if !d.definition.read_only && !cell.disabled && !button.disabled {
                    d.pressed_button = Some((cell.id.clone(), button.id.clone(), false));
                    let activation = engine_features::UiCollectionActivation {
                        owner_generation: d.lifetime.generation,
                        source: value.source.clone(),
                        item: cell.id,
                        button: button.id.clone(),
                    };
                    self.queue_activation(id, activation);
                }
                true
            }
            _ => false,
        }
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
        d.pressed_button = None;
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
            .map(|cell| {
                let local = [
                    point[0] - rect[0] - cell.rect[0],
                    point[1] - rect[1] - cell.rect[1],
                ];
                if let Some(button) = cell.buttons.iter().find(|b| hit(b.rect, local)) {
                    d.pressed_button = Some((
                        cell.id.clone(),
                        button.id.clone(),
                        cell.disabled || button.disabled,
                    ));
                }
                (cell.id, d.revision)
            });
    }
    pub fn key(&mut self, id: &str, code: &str, down: bool, shift: bool, shortcut: bool) -> bool {
        if !down
            && matches!(code, "Enter" | "Space")
            && let Some(d) = self.drafts.get_mut(id)
            && matches!(d.definition.control, UiWidgetKind::Collection { .. })
        {
            if let Some((item, button, _)) = d.pressed_button.take()
                && let Some((_, (_, time))) = self
                    .releases
                    .iter_mut()
                    .find(|((o, i, b), _)| o == id && i == &item && b == &button)
            {
                *time = std::time::Instant::now();
            }
            return true;
        }
        if down && self.collection_button_key(id, code) {
            return true;
        }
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
        if let Some((item, button, disabled)) = d.pressed_button.take() {
            d.pressed_item = None;
            if !disabled
                && Self::button_hit(d, point, rect).as_ref()
                    == Some(&(item.clone(), button.clone(), false))
            {
                let UiValue::Collection(value) = &d.value else {
                    return;
                };
                let activation = engine_features::UiCollectionActivation {
                    owner_generation: d.lifetime.generation,
                    source: value.source.clone(),
                    item,
                    button,
                };
                self.queue_activation(id, activation);
            }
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
        while let Some(message) = self.activations.front() {
            let size = serialized_len(message)?;
            if messages.len() == max_messages || bytes + size > max_bytes {
                break;
            }
            bytes += size;
            messages.push(self.activations.pop_front().unwrap());
        }
        for (id, d) in &mut self.drafts {
            if !d.pending {
                continue;
            }
            let message = InputMessage {
                channel: UI_EDIT_CHANNEL.into(),
                entity: id.clone(),
                payload: serde_json::json!({"expected_revision":d.revision,"value":d.value}),
            };
            let size = serialized_len(&message)?;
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

fn hit(rect: [f32; 4], point: [f32; 2]) -> bool {
    point[0] >= rect[0]
        && point[1] >= rect[1]
        && point[0] < rect[0] + rect[2]
        && point[1] < rect[1] + rect[3]
}

struct CountingWriter(usize);

impl std::io::Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn serialized_len<T: serde::Serialize>(value: &T) -> Result<usize, String> {
    let mut counter = CountingWriter(0);
    serde_json::to_writer(&mut counter, value).map_err(|e| e.to_string())?;
    Ok(counter.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting_writer_matches_json_vec_len_and_empty_releases_short_circuit() {
        let message = InputMessage {
            channel: UI_EDIT_CHANNEL.into(),
            entity: "widget-1".into(),
            payload: serde_json::json!({"expected_revision": 7, "value": {"kind": "text", "value": "hello"}}),
        };
        assert_eq!(
            serialized_len(&message).unwrap(),
            serde_json::to_vec(&message).unwrap().len()
        );
        let widgets = Widgets::default();
        assert!(!widgets.button_released("owner", "item", "btn", 250));
    }
}
