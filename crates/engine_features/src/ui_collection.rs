//! Fixed-height virtual lists/grids. Stable item IDs belong to saved values;
//! visible cell slots are disposable presentation and never identify an edit.
use crate::{UiOption, UiValue, UiWidget, UiWidgetKind, UiWidgetState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const MAX_COLLECTION_ITEMS: usize = 4096;
pub const MAX_COLLECTION_CELLS: usize = 128;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiCollectionValue {
    pub owner_generation: u64,
    pub source: String,
    pub selected: Vec<String>,
    pub focused: Option<String>,
    /// First item in the top row; survives a source reorder by identity.
    pub anchor: Option<String>,
    pub offset: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiCollection {
    pub items: Vec<UiOption>,
    pub columns: usize,
    pub row_height: f32,
    pub max_selected: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<Box<crate::UiCollectionPresentation>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiCollectionCell {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<crate::UiCollectionCellPresentation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<crate::UiCollectionButtonReport>,
    pub slot: usize,
    pub index: usize,
    pub id: String,
    pub label: String,
    pub disabled: bool,
    pub selected: bool,
    pub focused: bool,
    /// Local CSS pixels, clipped to the collection viewport by the host.
    pub rect: [f32; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiCollectionView {
    pub cells: Vec<UiCollectionCell>,
    #[serde(default)]
    pub images: std::collections::BTreeMap<String, [u32; 2]>,
    pub total: usize,
    pub scroll: f32,
    pub scroll_max: f32,
}

impl UiCollectionView {
    pub fn snap_grid(&mut self) {
        self.scroll = (self.scroll + 0.5).floor();
        self.scroll_max = (self.scroll_max + 0.5).floor();
        for cell in &mut self.cells {
            cell.rect = crate::ui_grid::snap(cell.rect);
            for button in &mut cell.buttons {
                button.rect = crate::ui_grid::snap(button.rect);
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiCollectionCommand {
    Scroll { delta: f32 },
    ScrollTo { id: String },
    Key { code: String },
    Select { id: String },
}

type CollectionImageDecls = BTreeMap<String, [u32; 2]>;
type CollectionIndex<'a> = HashMap<&'a str, usize>;

impl UiCollection {
    fn validate_with_index(&self) -> Result<(CollectionIndex<'_>, CollectionImageDecls), String> {
        let mut ids = HashMap::with_capacity(self.items.len());
        let mut bytes = 0;
        if self.items.len() > MAX_COLLECTION_ITEMS
            || !(1..=8).contains(&self.columns)
            || !self.row_height.is_finite()
            || !(16.0..=1024.0).contains(&self.row_height)
            || self.max_selected > 64
            || self.items.iter().enumerate().any(|(idx, item)| {
                bytes += item.id.len() + item.label.len();
                item.id.is_empty()
                    || item.id.len() > 96
                    || item.id.chars().any(char::is_control)
                    || item.label.len() > 1024
                    || item.label.chars().any(char::is_control)
                    || ids.insert(item.id.as_str(), idx).is_some()
            })
            || bytes > 1024 * 1024
        {
            return Err("Collection requires <=4096 unique bounded items/1 MiB, 1..8 columns, 16..1024 row height and 0..64 selections".into());
        }
        if let Some(p) = &self.presentation
            && bytes + p.validate(&ids, self.row_height)? > 1024 * 1024
        {
            return Err("Collection exceeds 1 MiB including presentation".into());
        }
        let images = self.image_declarations()?;
        Ok((ids, images))
    }
    pub fn validate(&self) -> Result<(), String> {
        self.validate_with_index().map(|_| ())
    }
    pub fn source(&self) -> String {
        format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&serde_json::json!({
                    "items": self.items.iter().map(|i| (&i.id, i.disabled)).collect::<Vec<_>>(),
                    "columns": self.columns, "row_height": self.row_height,
                    "max_selected": self.max_selected,
                    "buttons": self.presentation.as_ref().map(|p| p.buttons.iter().map(|b|
                        (&b.id, b.width, b.inset, b.style.gap.unwrap_or(4.))
                    ).collect::<Vec<_>>()).unwrap_or_default()
                }))
                .expect("validated collection structure")
            )
        )
    }
    pub fn initial_value(&self) -> UiCollectionValue {
        UiCollectionValue {
            owner_generation: 0,
            source: self.source(),
            selected: vec![],
            focused: self
                .items
                .iter()
                .find(|item| !item.disabled)
                .map(|item| item.id.clone()),
            anchor: self.items.first().map(|item| item.id.clone()),
            offset: 0.,
        }
    }
    fn index(&self, id: &str) -> Option<usize> {
        self.items.iter().position(|item| item.id == id)
    }
    fn validate_value_with_index(
        &self,
        value: &UiCollectionValue,
    ) -> Result<(CollectionIndex<'_>, CollectionImageDecls), String> {
        let (ids, images) = self.validate_with_index()?;
        let has_duplicate_selection = if value.selected.len() > 1 {
            let mut seen = HashSet::with_capacity(value.selected.len());
            value.selected.iter().any(|id| !seen.insert(id.as_str()))
        } else {
            false
        };
        if value.owner_generation > engine_core::MAX_TICK
            || value.source != self.source()
            || !value.offset.is_finite()
            || !(0.0..self.row_height).contains(&value.offset)
            || value.selected.len() > self.max_selected
            || has_duplicate_selection
            || value
                .selected
                .iter()
                .any(|id| !ids.contains_key(id.as_str()))
            || value.focused.as_ref().is_some_and(|id| {
                ids.get(id.as_str())
                    .copied()
                    .is_none_or(|i| self.items[i].disabled)
            })
            || value
                .anchor
                .as_ref()
                .is_some_and(|id| !ids.contains_key(id.as_str()))
            || (value.anchor.is_none() != self.items.is_empty())
            || (self.items.is_empty() && value.offset != 0.)
        {
            return Err(
                "Collection value has stale source identity or invalid selection/focus/anchor"
                    .into(),
            );
        }
        Ok((ids, images))
    }
    pub fn validate_value(&self, value: &UiCollectionValue) -> Result<(), String> {
        self.validate_value_with_index(value).map(|_| ())
    }
    fn geometry_with_images(
        &self,
        value: &UiCollectionValue,
        size: [f32; 2],
    ) -> Result<(f32, f32, CollectionImageDecls), String> {
        let (ids, images) = self.validate_value_with_index(value)?;
        if size
            .iter()
            .any(|v| !v.is_finite() || *v < 0. || *v > 32768.)
        {
            return Err("Collection viewport must be finite and within 0..32768".into());
        }
        // Admit the worst scroll alignment up front, so a one-pixel wheel move
        // cannot turn a valid viewport into an over-budget projection.
        let capacity = ((size[1] / self.row_height).ceil() as usize + 1) * self.columns;
        if size[0] > 0. && size[1] > 0. && capacity.min(self.items.len()) > MAX_COLLECTION_CELLS {
            return Err("Collection viewport exceeds 128 cells including a partial row".into());
        }
        let rows = self.items.len().div_ceil(self.columns);
        let max = (rows as f32 * self.row_height - size[1].max(1.)).max(0.);
        let row = value
            .anchor
            .as_ref()
            .and_then(|id| ids.get(id.as_str()).copied())
            .unwrap_or(0)
            / self.columns;
        Ok((
            (row as f32 * self.row_height + value.offset).min(max),
            max,
            images,
        ))
    }
    pub fn view(
        &self,
        value: &UiCollectionValue,
        size: [f32; 2],
    ) -> Result<UiCollectionView, String> {
        let (scroll, max, images) = self.geometry_with_images(value, size)?;
        let first_row = (scroll / self.row_height).floor() as usize;
        let end_row = ((scroll + size[1]) / self.row_height).ceil() as usize;
        let start = (first_row * self.columns).min(self.items.len());
        let end = (end_row * self.columns).min(self.items.len());
        if end - start > MAX_COLLECTION_CELLS {
            return Err("Collection viewport exceeds 128 visible cells; increase row height or reduce columns/viewport".into());
        }
        let width = size[0] / self.columns as f32;
        if let Some(p) = &self.presentation
            && p.buttons
                .iter()
                .map(|b| b.width + b.style.gap.unwrap_or(4.))
                .sum::<f32>()
                > width
            && !p.buttons.is_empty()
            && size[0] > 0.
        {
            return Err("Collection buttons exceed cell width".into());
        }
        let cells = if size[0] == 0. || size[1] == 0. {
            vec![]
        } else {
            self.items[start..end]
                .iter()
                .enumerate()
                .map(|(slot, item)| {
                    let index = start + slot;
                    UiCollectionCell {
                        presentation: None,
                        buttons: self.button_reports(item, width),
                        slot,
                        index,
                        id: item.id.clone(),
                        label: item.label.clone(),
                        disabled: item.disabled,
                        selected: !value.selected.is_empty() && value.selected.contains(&item.id),
                        focused: value.focused.as_ref() == Some(&item.id),
                        rect: [
                            (index % self.columns) as f32 * width,
                            (index / self.columns) as f32 * self.row_height - scroll,
                            width,
                            self.row_height,
                        ],
                    }
                })
                .collect()
        };
        Ok(UiCollectionView {
            images,
            cells,
            total: self.items.len(),
            scroll,
            scroll_max: max,
        })
    }
    fn set_scroll(&self, value: &mut UiCollectionValue, scroll: f32, max: f32) {
        let scroll = scroll.clamp(0., max);
        let row = (scroll / self.row_height).floor() as usize;
        value.anchor = self
            .items
            .get(row * self.columns)
            .map(|item| item.id.clone());
        value.offset = if value.anchor.is_some() {
            scroll - row as f32 * self.row_height
        } else {
            0.
        };
    }
    fn reveal_index(
        &self,
        value: &mut UiCollectionValue,
        index: usize,
        size: [f32; 2],
        scroll: f32,
        max: f32,
    ) {
        let top = (index / self.columns) as f32 * self.row_height;
        let next = if top < scroll {
            top
        } else if top + self.row_height > scroll + size[1] {
            (top + self.row_height - size[1]).min(top)
        } else {
            scroll
        };
        self.set_scroll(value, next, max);
    }
    /// Device drafts and native scenarios use the same navigation and selection policy.
    /// The returned value still requires the observed widget revision at commit time.
    pub fn command(
        &self,
        value: &UiCollectionValue,
        size: [f32; 2],
        command: UiCollectionCommand,
    ) -> Result<UiCollectionValue, String> {
        let (scroll, max, _) = self.geometry_with_images(value, size)?;
        let mut next = value.clone();
        match command {
            UiCollectionCommand::Scroll { delta } => {
                if !delta.is_finite() || delta.abs() > 1e7 {
                    return Err("Invalid collection scroll delta".into());
                }
                self.set_scroll(&mut next, scroll + delta, max);
            }
            UiCollectionCommand::ScrollTo { id } => {
                let index = self.index(&id).ok_or("Collection item is absent")?;
                self.reveal_index(&mut next, index, size, scroll, max);
            }
            UiCollectionCommand::Select { id } => {
                let index = self.index(&id).ok_or("Collection item is absent")?;
                if self.items[index].disabled {
                    return Err("Collection item is disabled".into());
                }
                if self.max_selected == 0 {
                    next.selected.clear();
                } else if next.selected.contains(&id) {
                    next.selected.retain(|v| v != &id);
                } else if self.max_selected == 1 {
                    next.selected = vec![id.clone()];
                } else if next.selected.len() < self.max_selected {
                    next.selected.push(id.clone());
                } else {
                    return Err("Collection selection capacity exceeded".into());
                }
                next.focused = Some(id);
            }
            UiCollectionCommand::Key { code } => {
                if matches!(code.as_str(), "Space" | "Enter") {
                    return if let Some(id) = &next.focused {
                        self.command(value, size, UiCollectionCommand::Select { id: id.clone() })
                    } else {
                        Ok(next)
                    };
                }
                let current = next
                    .focused
                    .as_ref()
                    .and_then(|id| self.index(id))
                    .unwrap_or(0);
                let page = ((size[1] / self.row_height).floor().max(1.) as usize) * self.columns;
                let (target, forward) = match code.as_str() {
                    "Home" => (0, true),
                    "End" => (self.items.len().saturating_sub(1), false),
                    "ArrowLeft" => (current.saturating_sub(1), false),
                    "ArrowRight" => (current.saturating_add(1), true),
                    "ArrowUp" => (current.saturating_sub(self.columns), false),
                    "ArrowDown" => (current.saturating_add(self.columns), true),
                    "PageUp" => (current.saturating_sub(page), false),
                    "PageDown" => (current.saturating_add(page), true),
                    _ => return Ok(next),
                };
                let target = target.min(self.items.len().saturating_sub(1));
                let found = if forward {
                    (target..self.items.len()).find(|i| !self.items[*i].disabled)
                } else {
                    (0..=target)
                        .rev()
                        .find(|i| self.items.get(*i).is_some_and(|item| !item.disabled))
                };
                if let Some(index) = found {
                    self.reveal_index(&mut next, index, size, scroll, max);
                    next.focused = Some(self.items[index].id.clone());
                }
            }
        }
        self.view(&next, size)?;
        Ok(next)
    }
}

/// Prepare both writes before an edited_candidate publishes a source replacement.
/// Never apply just the declaration or silently rebind an old saved value.
pub fn replace_ui_collection_items(
    widget: &UiWidget,
    state: &UiWidgetState,
    items: Vec<UiOption>,
    tick: u64,
) -> Result<(UiWidget, UiWidgetState), String> {
    let UiWidgetKind::Collection { collection } = &widget.control else {
        return Err("Not a collection widget".into());
    };
    let mut replacement = collection.clone();
    replacement.items = items;
    if let Some(p) = &mut replacement.presentation {
        let live: HashSet<&str> = replacement.items.iter().map(|i| i.id.as_str()).collect();
        p.items.retain(|id, _| live.contains(id.as_str()));
    }
    replace_ui_collection(widget, state, replacement, tick)
}

/// Prepare a complete source/presentation replacement, preserving surviving IDs
/// and retaining the original state guards. Publish both returned components.
pub fn replace_ui_collection(
    widget: &UiWidget,
    state: &UiWidgetState,
    replacement: UiCollection,
    tick: u64,
) -> Result<(UiWidget, UiWidgetState), String> {
    let (UiWidgetKind::Collection { collection }, UiValue::Collection(value)) =
        (&widget.control, &state.value)
    else {
        return Err("Not a collection widget".into());
    };
    collection.validate_value(value)?;
    crate::validate_ui_widget_state(state)?;
    if state
        .last_edit
        .as_ref()
        .is_some_and(|receipt| receipt.tick > tick)
    {
        return Err("Collection source update predates its last edit".into());
    }
    if state.revision >= engine_core::MAX_TICK || tick > engine_core::MAX_TICK {
        return Err("UI revision exhausted".into());
    }
    replacement.validate()?;
    let mut next = replacement.initial_value();
    next.owner_generation = value.owner_generation;
    next.selected = value
        .selected
        .iter()
        .filter(|id| replacement.index(id).is_some())
        .cloned()
        .collect();
    if let Some(id) = &value.focused
        && replacement
            .index(id)
            .is_some_and(|i| !replacement.items[i].disabled)
    {
        next.focused = Some(id.clone());
    }
    if let Some(id) = &value.anchor
        && replacement.index(id).is_some()
    {
        next.anchor = Some(id.clone());
        next.offset = value.offset;
    }
    let mut widget = widget.clone();
    widget.control = UiWidgetKind::Collection {
        collection: replacement,
    };
    let mut state = state.clone();
    state.value = UiValue::Collection(next);
    state.revision += 1;
    // The guarded source replacement advances the same edit revision.
    state.last_edit = Some(crate::UiEditReceipt {
        tick,
        accepted: true,
        reason: None,
    });
    Ok((widget, state))
}

/// Prepare presentation-only changes without advancing value revision or invalidating
/// captured gestures. Labels must name existing items; omitted labels are retained.
pub fn update_ui_collection_presentation(
    widget: &UiWidget,
    labels: &std::collections::BTreeMap<String, String>,
    presentation: Option<Box<crate::UiCollectionPresentation>>,
) -> Result<UiWidget, String> {
    let UiWidgetKind::Collection { collection } = &widget.control else {
        return Err("Not a collection widget".into());
    };
    let mut replacement = collection.clone();
    if !labels.is_empty() {
        let index: HashMap<String, usize> = replacement
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.id.clone(), i))
            .collect();
        for (id, label) in labels {
            let &i = index
                .get(id)
                .ok_or("Presentation label names an absent item")?;
            replacement.items[i].label = label.clone();
        }
    }
    replacement.presentation = presentation;
    replacement.validate()?;
    if replacement.source() != collection.source() {
        return Err(
            "Presentation update changes collection structure; use replace_ui_collection".into(),
        );
    }
    let mut result = widget.clone();
    result.control = UiWidgetKind::Collection {
        collection: replacement,
    };
    Ok(result)
}
