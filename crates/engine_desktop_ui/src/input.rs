//! Pointer, touch, keyboard, scroll, focus, popup, and engine-input synthesis for `NativeUi`.
use super::*;

impl NativeUi {
    pub(super) fn reconcile_popups(&mut self, report: &mut UiLayoutReport, elapsed_ms: u64) {
        engine_features::ui_popup_transition(
            report,
            &mut self.popup_state,
            engine_features::UiPopupSample {
                elapsed_ms,
                pointer: self.popup_pointer,
                hovered: None,
                focused: self.focused.clone(),
            },
        );
    }

    pub(super) fn hit(&self, point: [f32; 2], interactive: bool) -> Option<String> {
        self.nodes
            .iter()
            .filter(|(_, node)| {
                node.resolved.visible
                    && (!interactive || node.resolved.interactive)
                    && node.resolved.contains_point(point)
            })
            .max_by_key(|(id, node)| (node.resolved.z_index, *id))
            .map(|(id, _)| id.clone())
    }

    pub fn pointer_move(&mut self, point: [f32; 2]) {
        self.bump_non_scroll_interaction();
        let point = self.layout_point(point);
        if point.iter().all(|value| value.is_finite()) {
            self.widgets.pointer_move(point, &self.frame.layout);
            self.pointer = point;
            self.popup_pointer = Some(point);
            self.drag.command(
                &self.frame.layout,
                engine_features::UiDragCommand::Move {
                    pointer: "mouse".into(),
                    point,
                },
            );
        }
    }

    /// Hover ends at the window boundary without releasing an owned drag/click.
    pub fn pointer_leave(&mut self) {
        self.bump_non_scroll_interaction();
        self.popup_pointer = None;
        self.widgets.cancel_button_presses();
    }

    /// One primary pointer is supported. Returns whether authored UI owns it.
    pub fn pointer_button(&mut self, down: bool) -> bool {
        self.bump_non_scroll_interaction();
        if down {
            self.focus_visible = false;
            if let Some(id) = self.hit(self.pointer, true) {
                self.released.remove(&id);
            }
            if self.drag.pointer() == Some("mouse") {
                return true;
            }
            if let Some(id) = self.hit(self.pointer, true)
                && let Some(node) = self.nodes.get(&id)
                && self
                    .widgets
                    .button_at(&id, self.pointer, node.resolved.rect)
            {
                self.widgets
                    .pointer_down(&id, self.pointer, node.resolved.rect);
                self.pointer_owner = Some(id.clone());
                self.focus_command(engine_features::UiFocusCommand::Set(id));
                return true;
            }
            if let Some(id) = self.hit(self.pointer, true)
                && self.frame.layout.elements[&id].drag_source.is_some()
            {
                self.drag.command(
                    &self.frame.layout,
                    engine_features::UiDragCommand::Down {
                        entity: id.clone(),
                        pointer: "mouse".into(),
                        point: self.pointer,
                    },
                );
                if self.drag.pointer() == Some("mouse") {
                    self.focus_command(engine_features::UiFocusCommand::Set(id.clone()));
                    if let Some(node) = self.nodes.get(&id) {
                        self.widgets
                            .pointer_down(&id, self.pointer, node.resolved.rect);
                    }
                }
                return true;
            }
            self.pointer_owner = self.hit(self.pointer, true);
            if let Some(id) = self.pointer_owner.clone() {
                self.focus_command(engine_features::UiFocusCommand::Set(id));
            } else {
                self.focus_command(engine_features::UiFocusCommand::Clear);
            }
            if let Some(id) = &self.pointer_owner {
                if self.widgets.is_widget(id) {
                    if let Some(node) = self.nodes.get(id) {
                        self.widgets
                            .pointer_down(id, self.pointer, node.resolved.rect);
                    }
                    return true;
                }
                if let Some(value) = self.control_value(id, self.pointer) {
                    self.pending_controls.insert(id.clone(), value);
                }
                return true;
            }
            self.modal_active()
        } else if self.drag.pointer() == Some("mouse") {
            self.drag.command(
                &self.frame.layout,
                engine_features::UiDragCommand::Up {
                    pointer: "mouse".into(),
                    point: self.pointer,
                },
            );
            self.collection_drag_tap(self.pointer);
            true
        } else if let Some(id) = self.pointer_owner.take() {
            if self.widgets.is_widget(&id) {
                if let Some(node) = self.nodes.get(&id)
                    && node.resolved.contains_point(self.pointer)
                {
                    self.widgets.click(
                        &id,
                        self.pointer,
                        node.resolved.rect,
                        node.text.size[1] / node.text.line_count.max(1) as f32,
                    );
                }
                return true;
            }
            if self.nodes.get(&id).is_some_and(|node| {
                node.control.is_none() && node.resolved.contains_point(self.pointer)
            }) {
                self.mark_released(&id);
                self.pulses.insert(id);
            }
            true
        } else {
            self.modal_active()
        }
    }

    /// At most ten independently captured controls. Ownership begins on touch
    /// down and never jumps to another control while a finger is held.
    pub fn touch(&mut self, finger: u64, phase: TouchPhase, point: [f32; 2]) -> bool {
        self.bump_non_scroll_interaction();
        self.touch_at(
            finger,
            phase,
            point,
            self.presentation_started.elapsed().as_millis() as u64,
        )
    }

    pub(super) fn touch_at(
        &mut self,
        finger: u64,
        phase: TouchPhase,
        point: [f32; 2],
        elapsed_ms: u64,
    ) -> bool {
        let point = self.layout_point(point);
        if point.iter().any(|value| !value.is_finite()) {
            return false;
        }
        let pointer = format!("touch:{finger}");
        if !matches!(phase, TouchPhase::Started)
            && self.collection_touch.pointer.as_deref() == Some(&pointer)
        {
            let report = self.frame.layout.clone();
            let command = match phase {
                TouchPhase::Moved => engine_features::UiCollectionTouchCommand::Move {
                    pointer,
                    point,
                    elapsed_ms,
                },
                TouchPhase::Ended => engine_features::UiCollectionTouchCommand::Up {
                    pointer,
                    point,
                    elapsed_ms,
                },
                _ => engine_features::UiCollectionTouchCommand::Cancel,
            };
            self.collection_touch_command(&report, None, command);
            self.widgets.project_collections(&mut self.frame.layout);
            if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.touches.remove(&finger);
            }
            return true;
        }
        // A canceled/replaced collection cannot fall through to legacy click handling.
        if !matches!(phase, TouchPhase::Started)
            && self.touches.get(&finger).is_some_and(|(id, _)| {
                self.frame
                    .layout
                    .elements
                    .get(id)
                    .is_some_and(|e| e.collection.is_some())
            })
        {
            self.touches.remove(&finger);
            return true;
        }
        match phase {
            TouchPhase::Started => {
                self.focus_visible = false;
                if self.collection_touch.phase == engine_features::UiCollectionTouchPhase::Coast {
                    self.collection_touch_command(
                        &self.frame.layout.clone(),
                        None,
                        engine_features::UiCollectionTouchCommand::Cancel,
                    );
                }
                // Touch establishes focus when eligible, never persistent hover.
                // Preserve the mouse position used by its independent capture.
                self.popup_pointer = None;
                if self.touches.len() >= 10 || self.touches.contains_key(&finger) {
                    return self.modal_active();
                }
                let Some(id) = self.hit(point, true) else {
                    return self.modal_active();
                };
                self.released.remove(&id);
                if self.frame.layout.elements[&id].collection.is_some() {
                    if self.drag.captured() {
                        return true;
                    }
                    let report = self.frame.layout.clone();
                    let handled = self.collection_touch_command(
                        &report,
                        Some(&id),
                        engine_features::UiCollectionTouchCommand::Down {
                            pointer: format!("touch:{finger}"),
                            point,
                            elapsed_ms,
                        },
                    );
                    if handled {
                        self.focus_command(engine_features::UiFocusCommand::Set(id.clone()));
                        self.touches.insert(finger, (id, point));
                    }
                    return handled || self.modal_active();
                }
                if self.frame.layout.elements[&id].drag_source.is_some() {
                    let pointer = format!("touch:{finger}");
                    self.drag.command(
                        &self.frame.layout,
                        engine_features::UiDragCommand::Down {
                            entity: id.clone(),
                            pointer: pointer.clone(),
                            point,
                        },
                    );
                    if self.drag.pointer() == Some(pointer.as_str()) {
                        self.focus_command(engine_features::UiFocusCommand::Set(id.clone()));
                        if let Some(node) = self.nodes.get(&id) {
                            self.widgets.pointer_down(&id, point, node.resolved.rect);
                        }
                    }
                    self.touches.insert(finger, (id, point));
                    return true;
                }
                if self.touches.values().any(|(owner, _)| owner == &id)
                    || self.pointer_owner.as_ref() == Some(&id)
                {
                    return self.modal_active();
                }
                if let Some(value) = self.control_value(&id, point) {
                    self.pending_controls.insert(id.clone(), value);
                }
                if self.frame.layout.focus_order.contains(&id) {
                    self.focus_command(engine_features::UiFocusCommand::Set(id.clone()));
                }
                if let Some(node) = self.nodes.get(&id) {
                    self.widgets.pointer_down(&id, point, node.resolved.rect);
                }
                self.touches.insert(finger, (id, point));
                true
            }
            TouchPhase::Moved => {
                if let Some((_, position)) = self.touches.get_mut(&finger) {
                    *position = point;
                    self.drag.command(
                        &self.frame.layout,
                        engine_features::UiDragCommand::Move {
                            pointer: format!("touch:{finger}"),
                            point,
                        },
                    );
                    true
                } else {
                    self.modal_active()
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some((id, _)) = self.touches.remove(&finger) else {
                    return self.modal_active();
                };
                if self
                    .frame
                    .layout
                    .elements
                    .get(&id)
                    .is_some_and(|node| node.drag_source.is_some())
                {
                    let pointer = format!("touch:{finger}");
                    if self.drag.pointer() == Some(pointer.as_str()) {
                        self.drag.command(
                            &self.frame.layout,
                            if matches!(phase, TouchPhase::Cancelled) {
                                engine_features::UiDragCommand::Cancel
                            } else {
                                engine_features::UiDragCommand::Up { pointer, point }
                            },
                        );
                        self.collection_drag_tap(point);
                    }
                    return true;
                }
                if matches!(phase, TouchPhase::Cancelled) {
                    self.pending_controls.remove(&id);
                } else if self.widgets.is_widget(&id) {
                    if let Some(node) = self.nodes.get(&id)
                        && node.resolved.contains_point(point)
                    {
                        self.widgets.click(
                            &id,
                            point,
                            node.resolved.rect,
                            node.text.size[1] / node.text.line_count.max(1) as f32,
                        );
                    }
                } else if self.nodes.get(&id).is_some_and(|node| {
                    node.control.is_none() && node.resolved.contains_point(point)
                }) {
                    self.mark_released(&id);
                    self.pulses.insert(id);
                }
                true
            }
        }
    }

    pub(super) fn collection_drag_tap(&mut self, point: [f32; 2]) {
        if let Some(id) = self.drag.take_tap()
            && let Some(node) = self.nodes.get(&id)
            && node.resolved.collection.is_some()
            && node.resolved.contains_point(point)
        {
            self.widgets.click(&id, point, node.resolved.rect, 0.);
        }
    }

    pub(super) fn control_value(&self, id: &str, point: [f32; 2]) -> Option<[f32; 2]> {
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

    pub fn text_input(&mut self, text: &str) -> bool {
        self.bump_non_scroll_interaction();
        self.focused
            .as_ref()
            .is_some_and(|id| self.widgets.text(id, text))
    }
    pub fn ime_position(&self) -> Option<[f32; 2]> {
        let node = self.nodes.get(self.focused.as_ref()?)?;
        let (cursor, _) = node.selection?;
        let caret = caret_position(&node.text, cursor).ok()?;
        let point = [
            node.resolved.rect[0] + caret[0],
            node.resolved.rect[1] + caret[1] + caret[2],
        ];
        // Hosts take points; a grid scene's rects are UI pixels at `(x·d + o) / scale`.
        let scale = self.device.as_ref().map_or(1., |d| d.scale);
        Some(self.frame.layout.grid.as_ref().map_or(point, |g| {
            std::array::from_fn(|i| (point[i] * g.divisor as f32 + g.origin[i] as f32) / scale)
        }))
    }
    pub fn text_focused(&self) -> bool {
        self.focused
            .as_ref()
            .is_some_and(|id| self.widgets.is_text(id))
    }
    pub fn key(&mut self, code: &str, down: bool, repeat: bool, shift: bool) -> bool {
        self.bump_non_scroll_interaction();
        if down && self.collection_touch.entity.is_some() {
            self.collection_touch_command(
                &self.frame.layout.clone(),
                None,
                engine_features::UiCollectionTouchCommand::Cancel,
            );
        }
        if code == "Escape" && self.drag.captured() {
            if down && !repeat {
                self.drag
                    .command(&self.frame.layout, engine_features::UiDragCommand::Cancel);
            }
            return true;
        }
        if let Some(index) = ["ControlLeft", "ControlRight", "SuperLeft", "SuperRight"]
            .iter()
            .position(|key| *key == code)
        {
            self.shortcut[index] = down;
        }
        // A key that moves or uses focus shows it; other keys leave its paint alone.
        if down
            && (code == "Tab"
                || self.focused.is_some()
                    && matches!(
                        code,
                        "ArrowUp"
                            | "ArrowDown"
                            | "ArrowLeft"
                            | "ArrowRight"
                            | "Enter"
                            | "Space"
                            | "PageUp"
                            | "PageDown"
                            | "Home"
                            | "End"
                    ))
        {
            self.focus_visible = true;
        }
        if let Some(id) = &self.focused {
            if code == "Escape" && down {
                self.widgets.cancel(id);
            }
            if !matches!(code, "Tab" | "Escape")
                && self
                    .widgets
                    .key(id, code, down, shift, self.shortcut.iter().any(|v| *v))
            {
                return true;
            }
        }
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
            if let Some((_, id)) = self.key_owner.take() {
                self.mark_released(&id);
            }
            return true;
        }
        if code == "Escape"
            && let Some(modal) = self.frame.layout.routing.active_modal.clone()
        {
            // Back: the modal consumes Escape and may pulse its back_action.
            if down && !repeat {
                self.back = self
                    .frame
                    .layout
                    .routing
                    .lifetimes
                    .get(&modal)
                    .map(|generation| (modal, *generation));
            }
            if down {
                self.key_owner = None;
            }
            return true;
        }
        let Some(id) = self.focused.clone() else {
            return false;
        };
        match code {
            "Escape" => {
                if down {
                    self.focus_command(engine_features::UiFocusCommand::Clear);
                    self.key_owner = None;
                }
                true
            }
            "ArrowDown" | "ArrowRight" | "ArrowUp" | "ArrowLeft" => {
                if down && !repeat {
                    self.focus_command(engine_features::UiFocusCommand::Direction(match code {
                        "ArrowUp" => [0., -1.],
                        "ArrowDown" => [0., 1.],
                        "ArrowLeft" => [-1., 0.],
                        _ => [1., 0.],
                    }));
                    self.key_owner = None;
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
                    } else if node.control.is_none() && node.ui.action.is_some() {
                        self.released.remove(&id);
                        self.key_owner = Some((code.into(), id.clone()));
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

    pub(super) fn move_focus(&mut self, direction: isize) {
        self.focus_command(if direction > 0 {
            engine_features::UiFocusCommand::Next
        } else {
            engine_features::UiFocusCommand::Previous
        });
        self.key_owner = None;
    }

    pub fn scroll(&mut self, delta: [f32; 2]) -> bool {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        if self.collection_touch.entity.is_some() {
            self.collection_touch_command(
                &self.frame.layout.clone(),
                None,
                engine_features::UiCollectionTouchCommand::Cancel,
            );
        }
        if delta.iter().any(|v| !v.is_finite()) {
            return false;
        }
        let mut id = self.hit(self.pointer, false);
        while let Some(current) = id {
            if let Some(modal) = &self.frame.layout.routing.active_modal {
                let mut ancestor = Some(current.as_str());
                let mut inside = false;
                while let Some(id) = ancestor {
                    if id == modal {
                        inside = true;
                        break;
                    }
                    ancestor = self.nodes.get(id).and_then(|node| node.parent.as_deref());
                }
                if !inside {
                    return true;
                }
            }
            let Some(node) = self.nodes.get(&current) else {
                break;
            };
            if self.widgets.collection_command(
                &current,
                engine_features::UiCollectionCommand::Scroll { delta: delta[1] },
            ) {
                self.widgets.project_collections(&mut self.frame.layout);
                self.drag.command(
                    &self.frame.layout,
                    engine_features::UiDragCommand::Reconcile,
                );
                return true;
            }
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
        self.modal_active()
    }

    pub(super) fn scroll_focused(&mut self, code: &str) {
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

    /// One step's UI input with the whole input lane: 31 messages and 48 KiB.
    pub fn take_input(&mut self, world: &EngineWorld) -> Result<InputState, String> {
        self.take_input_capped(world, 31, 48 * 1024)
    }

    /// `take_input` with an explicit message and byte budget for the drag and widget messages.
    /// MobileCore passes 23 messages and 40 KiB while a host channel is registered (the platform
    /// reserves 8 messages and 16 KiB, `docs/mobile-hosts.md` B4).
    pub fn take_input_capped(
        &mut self,
        world: &EngineWorld,
        messages: usize,
        bytes: usize,
    ) -> Result<InputState, String> {
        if !world.has_component_type::<UiElement>()
            && self.nodes.is_empty()
            && self.frame.layout.elements.is_empty()
            && self.pending_controls.is_empty()
            && self.pulses.is_empty()
            && self.back.is_none()
            && self.touches.is_empty()
            && self.pointer_owner.is_none()
            && self.key_owner.is_none()
            && !self.drag.captured()
        {
            return Ok(InputState::default());
        }
        self.bump_non_scroll_interaction();
        let request = UiLayoutRequest {
            device: self.device.clone(),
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
        };
        // The painter shares this cache, so an unchanged screen is solved once.
        // The copy is ours to change for popups and focus.
        let mut layout = self
            .layout_cache
            .resolve_world_projected(world, &request, &self.world_projections)?
            .clone();
        self.widgets.reconcile(world, &layout);
        self.drag
            .command(&layout, engine_features::UiDragCommand::Reconcile);
        self.focus_state.focused = self.focused.clone();
        self.focused = engine_features::ui_focus_transition(
            &layout,
            &mut self.focus_state,
            engine_features::UiFocusCommand::Reconcile,
        );
        self.reconcile_popups(
            &mut layout,
            self.presentation_started
                .elapsed()
                .as_millis()
                .min(9_007_199_254_740_991) as u64,
        );
        self.frame.layout = layout;
        // Several fixed ticks may run between device paints. Reconcile against
        // current source and visibility before consuming an observation, so a
        // destroyed/recreated or rebound control cannot inherit old capture.
        if !self.pending_controls.is_empty()
            || !self.pulses.is_empty()
            || self.pointer_owner.is_some()
            || self.key_owner.is_some()
            || !self.touches.is_empty()
        {
            let current = &self.frame.layout;
            let eligible = |id: &String| {
                self.nodes.get(id).is_some_and(|old| {
                    world.entity_lifetime(id).as_ref() == Some(&old.lifetime)
                        && world.get::<UiControl>(id) == old.control.as_ref()
                        && world.get::<engine_features::UiDragSource>(id)
                            == old.resolved.drag_source.as_ref().map(|v| &v.source)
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
        if let Some((_, id)) = &self.key_owner
            && self.nodes.get(id).is_some_and(|n| n.control.is_some())
        {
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
        if let Some((modal, generation)) = self.back.take()
            && self.frame.layout.routing.active_modal.as_ref() == Some(&modal)
            && world.entity_lifetime(&modal).map(|l| l.generation) == Some(generation)
            && let Some(action) = world
                .get::<engine_features::UiFocusScope>(&modal)
                .and_then(|scope| scope.back_action.clone())
        {
            input.actions.insert(action, 1.);
        }
        input.messages = self.drag.messages(&self.frame.layout, world.tick());
        let drag_bytes = serde_json::to_vec(&input.messages)
            .map_err(|error| error.to_string())?
            .len();
        input.messages.extend(self.widgets.messages(
            messages.saturating_sub(input.messages.len()),
            bytes.saturating_sub(drag_bytes),
        )?);
        input.validate()?;
        self.pending_controls.clear();
        self.pulses.clear();
        Ok(input)
    }
}
