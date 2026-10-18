//! A bounded native device/painter adapter for the shared Rust UI report.
//! Layout, visibility, text measurement and virtual-control mapping are owned by
//! engine_features. This module only observes them and paints RGBA pixels.
use engine_core::{EngineWorld, InputState};
use engine_features::{
    UiControl, UiControlSample, UiElement, UiInputSample, UiLayout, UiLayoutReport,
    UiLayoutRequest, UiResolvedElement, UiState, UiText, UiTextReport, UiWidget,
    map_world_ui_input, measure_ui_text, resolve_world_ui_layout, ui_font_bytes,
};
use std::collections::{BTreeMap, BTreeSet};
use ttf_parser::{Face, OutlineBuilder, Tag};

const MAX_DIMENSION: u32 = 4096;
const MAX_PIXELS: usize = 8 * 1024 * 1024;
const MAX_GLYPHS: usize = 32768;
const MAX_GLYPH_EDGES: usize = 8192;

#[derive(Clone, Debug)]
pub struct NativeUiFrame {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha sRGB pixels, row-major, for the renderer overlay.
    pub rgba: Vec<u8>,
    pub layout: UiLayoutReport,
}

#[derive(Clone, PartialEq)]
struct Node {
    lifetime: engine_core::deferred_commands::EntityLifetime,
    ui: UiElement,
    resolved: UiResolvedElement,
    control: Option<UiControl>,
    parent: Option<String>,
    text: UiTextReport,
}

/// Device touch phases; cancellation never produces a button click.
#[derive(Clone, Copy)]
pub enum TouchPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

pub struct NativeUi {
    nodes: BTreeMap<String, Node>,
    frame: NativeUiFrame,
    scroll: BTreeMap<String, [f32; 2]>,
    focused: Option<String>,
    painted_focus: Option<String>,
    pointer: [f32; 2],
    pointer_owner: Option<String>,
    touches: BTreeMap<u64, (String, [f32; 2])>,
    key_owner: Option<(String, String)>,
    pending_controls: BTreeMap<String, [f32; 2]>,
    pulses: BTreeSet<String>,
}

impl Default for NativeUi {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeUi {
    pub fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
            frame: NativeUiFrame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                layout: UiLayoutReport {
                    viewport: [1., 1.],
                    elements: BTreeMap::new(),
                    focus_order: Vec::new(),
                    diagnostics: Vec::new(),
                },
            },
            scroll: BTreeMap::new(),
            focused: None,
            painted_focus: None,
            pointer: [0.; 2],
            pointer_owner: None,
            touches: BTreeMap::new(),
            key_owner: None,
            pending_controls: BTreeMap::new(),
            pulses: BTreeSet::new(),
        }
    }

    pub fn capabilities() -> serde_json::Value {
        serde_json::json!({
            "layout":"shared Rust solver", "text":"embedded Roboto scalar/rich text",
            "controls":["button", "hold", "stick"], "keyboard_focus":true,
            "scroll":true, "max_dimension":MAX_DIMENSION, "max_rgba_bytes":MAX_PIXELS*4,
            "max_glyphs":MAX_GLYPHS,
            "unsupported":["typed form widgets", "authored-font shaping", "accessibility tree", "touch"]
        })
    }

    /// Preflight candidates before replacing the active runtime or device state.
    /// Unsupported content is rejected even when currently invisible.
    pub fn validate(world: &EngineWorld) -> Result<(), String> {
        if !world.query::<UiWidget>().is_empty() {
            return Err("Native UI does not yet support typed form widgets".into());
        }
        for id in world.query::<UiText>() {
            if world
                .get::<UiText>(&id)
                .is_some_and(|text| text.shaping.is_some())
            {
                return Err(format!(
                    "Native UI does not yet support authored-font shaping ({id})"
                ));
            }
        }
        // Both exact shared font packets must be usable; never substitute a
        // platform font whose advances would disagree with the layout report.
        for italic in [false, true] {
            Face::parse(ui_font_bytes(italic), 0).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub fn focused(&self) -> Option<&str> {
        self.focused.as_deref()
    }

    /// While true, the host must keep pointer motion out of gameplay bindings.
    pub fn pointer_captured(&self) -> bool {
        self.pointer_owner.is_some()
    }

    pub fn clear_input(&mut self) {
        self.focused = None;
        self.pointer_owner = None;
        self.touches.clear();
        self.key_owner = None;
        self.pending_controls.clear();
        self.pulses.clear();
    }

    pub fn render(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
    ) -> Result<&NativeUiFrame, String> {
        Self::validate(world)?;
        if width == 0
            || height == 0
            || width > MAX_DIMENSION
            || height > MAX_DIMENSION
            || width as usize * height as usize > MAX_PIXELS
        {
            return Err("Native UI viewport exceeds 4096 pixels per side or 32 MiB overlay".into());
        }
        self.scroll.retain(|id, _| {
            world
                .get::<UiLayout>(id)
                .is_some_and(|layout| layout.overflow == engine_features::UiOverflow::Scroll)
        });
        let report = resolve_world_ui_layout(
            world,
            &UiLayoutRequest {
                viewport: [width as f32, height as f32],
                scroll: self.scroll.clone(),
            },
        )?;
        // The solver can clamp offsets after a resize or content change. Keep
        // the event accumulator aligned with the last admitted layout.
        for (id, offset) in &mut self.scroll {
            if let Some(node) = report.elements.get(id) {
                *offset = node.scroll;
            }
        }
        let mut nodes = BTreeMap::new();
        let mut glyph_count = 0usize;
        for (id, resolved) in &report.elements {
            let ui = world
                .get::<UiElement>(id)
                .ok_or("Resolved UI entity disappeared")?
                .clone();
            let text = match &resolved.text {
                Some(text) => text.clone(),
                None => measure_ui_text(
                    &UiText::default(),
                    world
                        .get::<UiState>(id)
                        .map_or(ui.text.as_str(), |state| state.text.as_str()),
                    ui.font_size,
                    ui.color,
                    resolved.rect[2],
                )?,
            };
            glyph_count += text
                .fragments
                .iter()
                .map(|f| f.text.chars().count())
                .sum::<usize>();
            if glyph_count > MAX_GLYPHS {
                return Err("Native UI exceeds 32768 total glyphs".into());
            }
            nodes.insert(
                id.clone(),
                Node {
                    lifetime: world
                        .entity_lifetime(id)
                        .ok_or("UI entity has no lifetime")?,
                    ui,
                    resolved: resolved.clone(),
                    text,
                    control: world.get::<UiControl>(id).cloned(),
                    parent: world
                        .get::<UiLayout>(id)
                        .and_then(|layout| layout.parent.clone()),
                },
            );
        }
        // Capture belongs to the observed control declaration. Reusing an ID
        // for a changed control must not deliver old pointer/key observations.
        let eligible = |id: &String| {
            nodes.get(id).is_some_and(|node| {
                node.resolved.interactive
                    && self.nodes.get(id).is_some_and(|old| {
                        old.control == node.control
                            && old.ui.action == node.ui.action
                            && old.lifetime == node.lifetime
                    })
            })
        };
        self.touches.retain(|_, (id, _)| eligible(id));
        self.pending_controls.retain(|id, _| eligible(id));
        self.pulses.retain(&eligible);
        if self.pointer_owner.as_ref().is_some_and(|id| !eligible(id)) {
            self.pointer_owner = None;
        }
        if self.key_owner.as_ref().is_some_and(|(_, id)| !eligible(id)) {
            self.key_owner = None;
        }
        if self
            .focused
            .as_ref()
            .is_some_and(|id| !report.focus_order.contains(id))
        {
            self.focused = None;
        }
        let changed = self.nodes != nodes
            || self.frame.width != width
            || self.frame.height != height
            || self.painted_focus != self.focused;
        self.nodes = nodes;
        self.frame.layout = report;
        if changed {
            let mut pixels = vec![0; width as usize * height as usize * 4];
            let mut ordered: Vec<_> = self.nodes.iter().collect();
            ordered.sort_by_key(|(id, node)| (node.resolved.z_index, *id));
            let mut canvas = Canvas {
                width,
                height,
                pixels: &mut pixels,
            };
            for (id, node) in ordered {
                if !node.resolved.visible {
                    continue;
                }
                canvas.rect(node.resolved.rect, node.resolved.clip, node.ui.background);
                canvas.text(
                    &node.text,
                    [node.resolved.rect[0], node.resolved.rect[1]],
                    node.resolved.clip,
                )?;
                if self.focused.as_ref() == Some(id) {
                    let [x, y, w, h] = node.resolved.rect;
                    for rect in [
                        [x, y, w, 2.],
                        [x, y + h - 2., w, 2.],
                        [x, y, 2., h],
                        [x + w - 2., y, 2., h],
                    ] {
                        canvas.rect(rect, node.resolved.clip, [0.3, 0.8, 1., 1.]);
                    }
                }
            }
            self.frame.width = width;
            self.frame.height = height;
            self.frame.rgba = pixels;
            self.painted_focus = self.focused.clone();
        }
        Ok(&self.frame)
    }

    fn hit(&self, point: [f32; 2], interactive: bool) -> Option<String> {
        self.nodes
            .iter()
            .filter(|(_, node)| {
                node.resolved.visible
                    && (!interactive || node.resolved.interactive)
                    && contains(node.resolved.clip, point)
            })
            .max_by_key(|(id, node)| (node.resolved.z_index, *id))
            .map(|(id, _)| id.clone())
    }

    pub fn pointer_move(&mut self, point: [f32; 2]) {
        if point.iter().all(|value| value.is_finite()) {
            self.pointer = point;
        }
    }

    /// One primary pointer is supported. Returns whether authored UI owns it.
    pub fn pointer_button(&mut self, down: bool) -> bool {
        if down {
            self.pointer_owner = self.hit(self.pointer, true);
            self.focused = self
                .pointer_owner
                .as_ref()
                .filter(|id| self.frame.layout.focus_order.contains(id))
                .cloned();
            if let Some(id) = &self.pointer_owner {
                if let Some(value) = self.control_value(id, self.pointer) {
                    self.pending_controls.insert(id.clone(), value);
                }
                return true;
            }
            false
        } else if let Some(id) = self.pointer_owner.take() {
            if self.nodes.get(&id).is_some_and(|node| {
                node.control.is_none() && contains(node.resolved.clip, self.pointer)
            }) {
                self.pulses.insert(id);
            }
            true
        } else {
            false
        }
    }

    /// At most ten independently captured controls. Ownership begins on touch
    /// down and never jumps to another control while a finger is held.
    pub fn touch(&mut self, finger: u64, phase: TouchPhase, point: [f32; 2]) -> bool {
        if point.iter().any(|value| !value.is_finite()) {
            return false;
        }
        match phase {
            TouchPhase::Started => {
                if self.touches.len() >= 10 || self.touches.contains_key(&finger) {
                    return false;
                }
                let Some(id) = self.hit(point, true) else {
                    return false;
                };
                if self.touches.values().any(|(owner, _)| owner == &id)
                    || self.pointer_owner.as_ref() == Some(&id)
                {
                    return false;
                }
                if let Some(value) = self.control_value(&id, point) {
                    self.pending_controls.insert(id.clone(), value);
                }
                self.touches.insert(finger, (id, point));
                true
            }
            TouchPhase::Moved => {
                if let Some((_, position)) = self.touches.get_mut(&finger) {
                    *position = point;
                    true
                } else {
                    false
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some((id, _)) = self.touches.remove(&finger) else {
                    return false;
                };
                if matches!(phase, TouchPhase::Cancelled) {
                    self.pending_controls.remove(&id);
                } else if self.nodes.get(&id).is_some_and(|node| {
                    node.control.is_none() && contains(node.resolved.clip, point)
                }) {
                    self.pulses.insert(id);
                }
                true
            }
        }
    }

    fn control_value(&self, id: &str, point: [f32; 2]) -> Option<[f32; 2]> {
        let node = self.nodes.get(id)?;
        match node.control.as_ref()? {
            UiControl::Hold { .. } => Some([1., 0.]),
            UiControl::Stick { .. } => {
                let [x, y, w, h] = node.resolved.rect;
                Some([
                    ((point[0] - x - w / 2.) / (w / 2.).max(1.)).clamp(-1., 1.),
                    ((y + h / 2. - point[1]) / (h / 2.).max(1.)).clamp(-1., 1.),
                ])
            }
        }
    }

    pub fn key(&mut self, code: &str, down: bool, repeat: bool, shift: bool) -> bool {
        if code == "Tab" {
            if down && !repeat {
                self.move_focus(if shift { -1 } else { 1 });
            }
            return true;
        }
        if self
            .key_owner
            .as_ref()
            .is_some_and(|(owner, _)| owner == code)
            && !down
        {
            self.key_owner = None;
            return true;
        }
        let Some(id) = self.focused.clone() else {
            return false;
        };
        match code {
            "Escape" => {
                if down {
                    self.focused = None;
                    self.key_owner = None;
                }
                true
            }
            "ArrowDown" | "ArrowRight" | "ArrowUp" | "ArrowLeft" => {
                if down && !repeat {
                    self.move_focus(if matches!(code, "ArrowUp" | "ArrowLeft") {
                        -1
                    } else {
                        1
                    });
                }
                true
            }
            "Enter" | "Space" => {
                if down
                    && !repeat
                    && let Some(node) = self.nodes.get(&id)
                {
                    if matches!(node.control, Some(UiControl::Hold { .. })) {
                        self.key_owner = Some((code.into(), id.clone()));
                        self.pending_controls.insert(id, [1., 0.]);
                    } else if node.control.is_none() {
                        self.pulses.insert(id);
                    }
                }
                true
            }
            "PageUp" | "PageDown" | "Home" | "End" => {
                if down {
                    self.scroll_focused(code);
                }
                true
            }
            _ => false,
        }
    }

    fn move_focus(&mut self, direction: isize) {
        let order = &self.frame.layout.focus_order;
        if order.is_empty() {
            self.focused = None;
            return;
        }
        let current = self
            .focused
            .as_ref()
            .and_then(|id| order.iter().position(|item| item == id));
        let next = current.map_or(if direction > 0 { 0 } else { order.len() - 1 }, |index| {
            (index as isize + direction).rem_euclid(order.len() as isize) as usize
        });
        self.focused = Some(order[next].clone());
        self.key_owner = None;
    }

    pub fn scroll(&mut self, delta: [f32; 2]) -> bool {
        if delta.iter().any(|v| !v.is_finite()) {
            return false;
        }
        let mut id = self.hit(self.pointer, false);
        while let Some(current) = id {
            let Some(node) = self.nodes.get(&current) else {
                break;
            };
            if node.resolved.scrollable {
                let offset = self
                    .scroll
                    .get(&current)
                    .copied()
                    .unwrap_or(node.resolved.scroll);
                self.scroll.insert(
                    current,
                    [
                        (offset[0] + delta[0]).clamp(0., node.resolved.scroll_max[0]),
                        (offset[1] + delta[1]).clamp(0., node.resolved.scroll_max[1]),
                    ],
                );
                return true;
            }
            id = node.parent.clone();
        }
        false
    }

    fn scroll_focused(&mut self, code: &str) {
        let mut id = self.focused.clone();
        while let Some(current) = id {
            let Some(node) = self.nodes.get(&current) else {
                break;
            };
            if node.resolved.scrollable {
                let offset = self
                    .scroll
                    .get(&current)
                    .copied()
                    .unwrap_or(node.resolved.scroll);
                let y = match code {
                    "Home" => 0.,
                    "End" => node.resolved.scroll_max[1],
                    "PageUp" => offset[1] - node.resolved.rect[3] * 0.8,
                    _ => offset[1] + node.resolved.rect[3] * 0.8,
                };
                self.scroll.insert(
                    current,
                    [offset[0], y.clamp(0., node.resolved.scroll_max[1])],
                );
                break;
            }
            id = node.parent.clone();
        }
    }

    pub fn take_input(&mut self, world: &EngineWorld) -> Result<InputState, String> {
        // Several fixed ticks may run between device paints. Reconcile against
        // current source and visibility before consuming an observation, so a
        // destroyed/recreated or rebound control cannot inherit old capture.
        if !self.pending_controls.is_empty()
            || !self.pulses.is_empty()
            || self.pointer_owner.is_some()
            || self.key_owner.is_some()
            || !self.touches.is_empty()
        {
            let current = resolve_world_ui_layout(
                world,
                &UiLayoutRequest {
                    viewport: self.frame.layout.viewport,
                    scroll: self
                        .scroll
                        .iter()
                        .filter(|(id, _)| {
                            world.get::<UiLayout>(id).is_some_and(|layout| {
                                layout.overflow == engine_features::UiOverflow::Scroll
                            })
                        })
                        .map(|(id, offset)| (id.clone(), *offset))
                        .collect(),
                },
            )?;
            let eligible = |id: &String| {
                self.nodes.get(id).is_some_and(|old| {
                    world.entity_lifetime(id).as_ref() == Some(&old.lifetime)
                        && world.get::<UiControl>(id) == old.control.as_ref()
                        && world
                            .get::<UiElement>(id)
                            .is_some_and(|ui| ui.action == old.ui.action)
                        && current
                            .elements
                            .get(id)
                            .is_some_and(|node| node.interactive)
                })
            };
            self.touches.retain(|_, (id, _)| eligible(id));
            self.pending_controls.retain(|id, _| eligible(id));
            self.pulses.retain(&eligible);
            if self.pointer_owner.as_ref().is_some_and(|id| !eligible(id)) {
                self.pointer_owner = None;
            }
            if self.key_owner.as_ref().is_some_and(|(_, id)| !eligible(id)) {
                self.key_owner = None;
            }
        }
        let mut controls = self.pending_controls.clone();
        if let Some(id) = &self.pointer_owner
            && let Some(value) = self.control_value(id, self.pointer)
        {
            controls.insert(id.clone(), value);
        }
        for (id, point) in self.touches.values() {
            if let Some(value) = self.control_value(id, *point) {
                controls.insert(id.clone(), value);
            }
        }
        if let Some((_, id)) = &self.key_owner {
            controls.insert(id.clone(), [1., 0.]);
        }
        let mut input = map_world_ui_input(
            world,
            &UiInputSample {
                controls: controls
                    .into_iter()
                    .map(|(entity, value)| UiControlSample { entity, value })
                    .collect(),
            },
        )?;
        for id in &self.pulses {
            if let Some(node) = self.nodes.get(id)
                && node.resolved.interactive
                && let Some(action) = &node.ui.action
            {
                input.actions.insert(action.clone(), 1.);
            }
        }
        input.validate()?;
        self.pending_controls.clear();
        self.pulses.clear();
        Ok(input)
    }
}

fn contains(rect: [f32; 4], point: [f32; 2]) -> bool {
    point[0] >= rect[0]
        && point[1] >= rect[1]
        && point[0] < rect[0] + rect[2]
        && point[1] < rect[1] + rect[3]
}

struct Canvas<'a> {
    width: u32,
    height: u32,
    pixels: &'a mut [u8],
}
impl Canvas<'_> {
    fn pixel(&mut self, x: u32, y: u32, color: [f32; 4], coverage: f32) {
        let offset = ((y * self.width + x) * 4) as usize;
        let dest = &mut self.pixels[offset..offset + 4];
        let alpha = color[3] * coverage;
        let old = dest[3] as f32 / 255.;
        let combined = alpha + old * (1. - alpha);
        if combined <= 0. {
            return;
        }
        for channel in 0..3 {
            dest[channel] = (((color[channel] * alpha
                + dest[channel] as f32 / 255. * old * (1. - alpha))
                / combined)
                * 255.)
                .round() as u8;
        }
        dest[3] = (combined * 255.).round() as u8;
    }

    fn bounds(&self, rect: [f32; 4], clip: [f32; 4]) -> [u32; 4] {
        let x = rect[0].max(clip[0]).max(0.).floor().min(self.width as f32) as u32;
        let y = rect[1].max(clip[1]).max(0.).floor().min(self.height as f32) as u32;
        let end_x = (rect[0] + rect[2])
            .min(clip[0] + clip[2])
            .max(0.)
            .ceil()
            .min(self.width as f32) as u32;
        let end_y = (rect[1] + rect[3])
            .min(clip[1] + clip[3])
            .max(0.)
            .ceil()
            .min(self.height as f32) as u32;
        [x, y, end_x.max(x), end_y.max(y)]
    }

    fn rect(&mut self, rect: [f32; 4], clip: [f32; 4], color: [f32; 4]) {
        if color[3] == 0. {
            return;
        }
        let [x, y, end_x, end_y] = self.bounds(rect, clip);
        for py in y..end_y {
            for px in x..end_x {
                let horizontal = ((px as f32 + 1.)
                    .min(rect[0] + rect[2])
                    .min(clip[0] + clip[2])
                    - (px as f32).max(rect[0]).max(clip[0]))
                .clamp(0., 1.);
                let vertical = ((py as f32 + 1.)
                    .min(rect[1] + rect[3])
                    .min(clip[1] + clip[3])
                    - (py as f32).max(rect[1]).max(clip[1]))
                .clamp(0., 1.);
                self.pixel(px, py, color, horizontal * vertical);
            }
        }
    }

    fn text(
        &mut self,
        report: &UiTextReport,
        origin: [f32; 2],
        clip: [f32; 4],
    ) -> Result<(), String> {
        for fragment in &report.fragments {
            let mut face =
                Face::parse(ui_font_bytes(fragment.italic), 0).map_err(|e| e.to_string())?;
            face.set_variation(
                Tag::from_bytes(b"wght"),
                if fragment.bold { 700. } else { 400. },
            );
            let scale = fragment.font_size / f32::from(face.units_per_em());
            let natural = f32::from(face.ascender() - face.descender()) * scale;
            let baseline = origin[1]
                + fragment.position[1]
                + (fragment.size[1] - natural) / 2.
                + f32::from(face.ascender()) * scale;
            let mut x = origin[0] + fragment.position[0];
            for character in fragment.text.chars() {
                let glyph = face
                    .glyph_index(character)
                    .or_else(|| face.glyph_index('\u{fffd}'))
                    .ok_or("Native font has no replacement glyph")?;
                let mut outline = Outline::new([x, baseline], scale);
                face.outline_glyph(glyph, &mut outline);
                if outline.overflow {
                    return Err("Native font glyph exceeds 8192 outline edges".into());
                }
                self.outline(&outline, clip, fragment.color);
                x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * scale
                    + report.letter_spacing;
            }
            if fragment.underline {
                self.rect(
                    [
                        origin[0] + fragment.position[0],
                        baseline + fragment.font_size * 0.1,
                        fragment.size[0],
                        (fragment.font_size / 16.).max(1.),
                    ],
                    clip,
                    fragment.color,
                );
            }
        }
        Ok(())
    }

    fn outline(&mut self, outline: &Outline, clip: [f32; 4], color: [f32; 4]) {
        if outline.edges.is_empty() || color[3] == 0. {
            return;
        }
        let [min, max] = outline.bounds;
        let [x, y, end_x, end_y] =
            self.bounds([min[0], min[1], max[0] - min[0], max[1] - min[1]], clip);
        let mut coverage = vec![0f32; (end_x - x) as usize];
        let mut crossings = Vec::with_capacity(outline.edges.len());
        for py in y..end_y {
            coverage.fill(0.);
            for sample in 0..4 {
                let sy = py as f32 + (sample as f32 + 0.5) / 4.;
                if sy < clip[1] || sy >= clip[1] + clip[3] {
                    continue;
                }
                crossings.clear();
                for (a, b) in &outline.edges {
                    if (a[1] <= sy && b[1] > sy) || (b[1] <= sy && a[1] > sy) {
                        crossings.push((
                            a[0] + (sy - a[1]) * (b[0] - a[0]) / (b[1] - a[1]),
                            if b[1] > a[1] { 1i32 } else { -1 },
                        ));
                    }
                }
                crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut winding = 0;
                let mut start = 0.;
                for (position, direction) in &crossings {
                    let previous = winding;
                    winding += direction;
                    if previous == 0 && winding != 0 {
                        start = *position;
                    }
                    if previous != 0 && winding == 0 {
                        let left = start.max(clip[0]).max(x as f32);
                        let right = position.min(clip[0] + clip[2]).min(end_x as f32);
                        if right <= left {
                            continue;
                        }
                        for px in left.floor() as u32..right.ceil() as u32 {
                            coverage[(px - x) as usize] +=
                                ((px as f32 + 1.).min(right) - (px as f32).max(left)).max(0.) / 4.;
                        }
                    }
                }
            }
            for (column, coverage) in coverage.iter().enumerate() {
                if *coverage > 0. {
                    self.pixel(x + column as u32, py, color, coverage.min(1.));
                }
            }
        }
    }
}

/// Font curves are flattened only for painting, never measurement. Fixed
/// subdivisions and edge limits keep device work bounded independently of text.
struct Outline {
    origin: [f32; 2],
    scale: f32,
    start: [f32; 2],
    last: [f32; 2],
    edges: Vec<([f32; 2], [f32; 2])>,
    bounds: [[f32; 2]; 2],
    overflow: bool,
}
impl Outline {
    fn new(origin: [f32; 2], scale: f32) -> Self {
        Self {
            origin,
            scale,
            start: [0.; 2],
            last: [0.; 2],
            edges: Vec::new(),
            bounds: [[f32::INFINITY; 2], [f32::NEG_INFINITY; 2]],
            overflow: false,
        }
    }
    fn point(&self, x: f32, y: f32) -> [f32; 2] {
        [
            self.origin[0] + x * self.scale,
            self.origin[1] - y * self.scale,
        ]
    }
    fn edge(&mut self, p: [f32; 2]) {
        if self.edges.len() >= MAX_GLYPH_EDGES {
            self.overflow = true;
            return;
        }
        for point in [self.last, p] {
            for (axis, value) in point.into_iter().enumerate() {
                self.bounds[0][axis] = self.bounds[0][axis].min(value);
                self.bounds[1][axis] = self.bounds[1][axis].max(value);
            }
        }
        self.edges.push((self.last, p));
        self.last = p;
    }
}
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.last = self.point(x, y);
        self.start = self.last;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.edge(self.point(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let start = self.last;
        let control = self.point(x1, y1);
        let end = self.point(x, y);
        for step in 1..=12 {
            let t = step as f32 / 12.;
            let u = 1. - t;
            self.edge([
                u * u * start[0] + 2. * u * t * control[0] + t * t * end[0],
                u * u * start[1] + 2. * u * t * control[1] + t * t * end[1],
            ]);
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let start = self.last;
        let a = self.point(x1, y1);
        let b = self.point(x2, y2);
        let end = self.point(x, y);
        for step in 1..=16 {
            let t = step as f32 / 16.;
            let u = 1. - t;
            self.edge([
                u * u * u * start[0]
                    + 3. * u * u * t * a[0]
                    + 3. * u * t * t * b[0]
                    + t * t * t * end[0],
                u * u * u * start[1]
                    + 3. * u * u * t * a[1]
                    + 3. * u * t * t * b[1]
                    + t * t * t * end[1],
            ]);
        }
    }
    fn close(&mut self) {
        self.edge(self.start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::EngineBuilder;
    use engine_features::{FeaturesPlugin, UI, UI_LAYOUT, UI_TEXT};
    use serde_json::json;
    const BUTTON: &str = "d2000000-0000-4000-8000-000000000001";
    fn engine() -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder
            .register_action("confirm", "Confirm", 0., 1.)
            .unwrap();
        builder.build(serde_json::from_value(json!({"schema_version":1,"id":"d2000000-0000-4000-8000-000000000099","label":"Native UI fixture","entities":{
            BUTTON:{"label":"Button","parent":null,"components":{
                UI:{"kind":"button","text":"Native button","rect":[8,8,180,48],"background":[0.1,0.2,0.3,0.8],"action":"confirm"},
                UI_LAYOUT:{"padding":[4,4,4,4]},UI_TEXT:{}
            }}
        }})).unwrap(),1).unwrap()
    }
    #[test]
    fn touch_cancel_reset_and_release_do_not_retarget_or_replay_clicks() {
        let engine = engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        assert!(ui.touch(1, TouchPhase::Started, [20., 20.]));
        assert!(!ui.touch(2, TouchPhase::Started, [20., 20.]));
        assert!(ui.touch(1, TouchPhase::Cancelled, [20., 20.]));
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        assert!(!ui.touch(1, TouchPhase::Ended, [20., 20.]));
        ui.touch(3, TouchPhase::Started, [20., 20.]);
        ui.clear_input();
        assert!(!ui.touch(3, TouchPhase::Moved, [30., 20.]));
        assert!(!ui.touch(3, TouchPhase::Ended, [30., 20.]));
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        ui.touch(4, TouchPhase::Started, [20., 20.]);
        ui.touch(4, TouchPhase::Ended, [20., 20.]);
        assert_eq!(
            ui.take_input(engine.world()).unwrap().actions["confirm"],
            1.
        );
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
    }

    #[test]
    fn simultaneous_touch_controls_keep_independent_ownership() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.register_action("left", "Left", 0., 1.).unwrap();
        builder.register_action("right", "Right", 0., 1.).unwrap();
        let second = "d2000000-0000-4000-8000-000000000002";
        let scene = serde_json::from_value(json!({"schema_version":1,
            "id":"d2000000-0000-4000-8000-000000000099","label":"Touch fixture","entities":{
            BUTTON:{"label":"Left","parent":null,"components":{
                UI:{"kind":"button","rect":[0,0,100,100]},
                engine_features::UI_CONTROL:{"kind":"hold","action":"left"}}},
            second:{"label":"Right","parent":null,"components":{
                UI:{"kind":"button","rect":[120,0,100,100]},
                engine_features::UI_CONTROL:{"kind":"hold","action":"right"}}}
        }}))
        .unwrap();
        let engine = builder.build(scene, 1).unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        assert!(ui.touch(1, TouchPhase::Started, [20., 20.]));
        assert!(ui.touch(2, TouchPhase::Started, [140., 20.]));
        let sample = ui.take_input(engine.world()).unwrap();
        assert_eq!(sample.actions["left"], 1.);
        assert_eq!(sample.actions["right"], 1.);
        ui.touch(1, TouchPhase::Cancelled, [20., 20.]);
        let sample = ui.take_input(engine.world()).unwrap();
        assert_eq!(sample.actions.get("left").copied().unwrap_or(0.), 0.);
        assert_eq!(sample.actions["right"], 1.);
        ui.touch(2, TouchPhase::Ended, [20., 20.]);
        assert!(
            ui.take_input(engine.world())
                .unwrap()
                .actions
                .values()
                .all(|v| *v == 0.)
        );
    }

    #[test]
    fn shared_report_pixels_focus_and_one_sample_click_are_read_only() {
        let engine = engine();
        let checkpoint = engine.checkpoint().unwrap();
        let mut ui = NativeUi::new();
        let frame = ui.render(engine.world(), 320, 180).unwrap();
        assert_eq!(
            frame.layout,
            resolve_world_ui_layout(
                engine.world(),
                &UiLayoutRequest {
                    viewport: [320., 180.],
                    scroll: BTreeMap::new()
                }
            )
            .unwrap()
        );
        assert!(
            frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] > 200 && pixel[3] > 200)
        );
        assert!(ui.key("Tab", true, false, false));
        assert_eq!(ui.focused(), Some(BUTTON));
        ui.key("Enter", true, false, false);
        ui.key("Enter", true, true, false);
        assert_eq!(
            ui.take_input(engine.world()).unwrap().actions["confirm"],
            1.
        );
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        ui.pointer_move([30., 20.]);
        assert!(ui.pointer_button(true));
        assert!(ui.pointer_button(false));
        assert_eq!(
            ui.take_input(engine.world()).unwrap().actions["confirm"],
            1.
        );
        ui.clear_input();
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    }
    #[test]
    fn pixels_and_hits_share_clipping_and_overlay_has_hard_bounds() {
        let engine = engine();
        let mut ui = NativeUi::new();
        let frame = ui.render(engine.world(), 80, 40).unwrap();
        assert_eq!(frame.layout.elements[BUTTON].clip, [8., 8., 72., 32.]);
        assert_eq!(&frame.rgba[..4], &[0, 0, 0, 0]);
        ui.pointer_move([100., 20.]);
        assert!(!ui.pointer_button(true));
        assert!(ui.render(engine.world(), 4097, 10).is_err());
        assert!(ui.render(engine.world(), 4096, 4096).is_err());
    }

    #[test]
    fn wheel_and_page_events_accumulate_before_repainting() {
        let engine = engine()
            .edited_candidate(|world| {
                *world.get_mut::<UiLayout>(BUTTON).unwrap() = serde_json::from_value(json!({
                    "direction":"column","overflow":"scroll"
                }))
                .unwrap();
                world.spawn(
                    "d2000000-0000-4000-8000-000000000002",
                    engine_model::EntityDef {
                        label: "Tall scroll content".into(),
                        parent: None,
                        components: [
                            (UI.into(), json!({"kind":"panel","rect":[0,0,160,400]})),
                            (UI_LAYOUT.into(), json!({"parent":BUTTON})),
                        ]
                        .into(),
                    },
                )?;
                Ok(())
            })
            .unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([30., 20.]);
        assert!(ui.scroll([0., 10.]));
        assert!(ui.scroll([0., 15.]));
        assert_eq!(ui.scroll[BUTTON], [0., 25.]);
        assert_eq!(
            ui.render(engine.world(), 320, 180).unwrap().layout.elements[BUTTON].scroll,
            [0., 25.]
        );
        assert!(ui.key("Tab", true, false, false));
        assert!(ui.key("PageDown", true, false, false));
        assert!(ui.key("PageDown", true, true, false));
        let expected = 25. + ui.nodes[BUTTON].resolved.rect[3] * 1.6;
        assert!((ui.scroll[BUTTON][1] - expected).abs() < 0.001);
        ui.render(engine.world(), 320, 180).unwrap();
        assert!((ui.frame.layout.elements[BUTTON].scroll[1] - expected).abs() < 0.001);
        assert!(ui.key("Home", true, false, false));
        assert_eq!(ui.scroll[BUTTON], [0., 0.]);
    }

    #[test]
    fn stale_click_does_not_reach_recreated_entity_before_next_paint() {
        let engine = engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([30., 20.]);
        ui.pointer_button(true);
        ui.pointer_button(false);
        let replacement = engine_model::EntityDef {
            label:"Replacement button".into(), parent:None,
            components:[(UI.into(),json!({"kind":"button","text":"Replacement","rect":[8,8,180,48],"action":"confirm"}))].into(),
        };
        let changed = engine
            .edited_candidate(|world| {
                world.despawn(BUTTON)?;
                world.spawn(BUTTON, replacement)?;
                Ok(())
            })
            .unwrap();
        assert!(ui.take_input(changed.world()).unwrap().actions.is_empty());
        assert!(!ui.pointer_captured());
    }

    #[test]
    fn hidden_control_cancels_a_queued_click_without_redraw() {
        let engine = engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([30., 20.]);
        ui.pointer_button(true);
        ui.pointer_button(false);
        let changed = engine
            .edited_candidate(|world| {
                world.get_mut::<UiState>(BUTTON).unwrap().visible = false;
                Ok(())
            })
            .unwrap();
        assert!(ui.take_input(changed.world()).unwrap().actions.is_empty());
    }
}
