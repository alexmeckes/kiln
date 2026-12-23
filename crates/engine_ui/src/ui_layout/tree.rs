//! UI layout tree construction, validation, and intrinsic container sizing.
use super::*;

pub(super) struct Node<'a> {
    pub(super) id: &'a str,
    pub(super) memo_index: usize,
    pub(super) motion: [f32; 2],
    pub(super) bitmap_font: Option<Rc<PreparedBitmapFont<'a>>>,
    pub(super) progress: Option<crate::UiProgress>,
    pub(super) world_anchor: Option<crate::UiWorldAnchor>,
    pub(super) popup: Option<crate::UiPopup>,
    pub(super) visual: Option<crate::UiVisualReport>,
    pub(super) has_face_geometry: bool,
    pub(super) image: Option<crate::UiImage>,
    pub(super) widget: Option<Cow<'a, UiWidget>>,
    pub(super) widget_state: Option<UiWidgetState>,
    pub(super) localization: Option<UiLocalizationReport>,
    pub(super) ui: Cow<'a, UiElement>,
    pub(super) layout: Cow<'a, UiLayout>,
    pub(super) has_layout: bool,
    pub(super) visible: bool,
    pub(super) control: Option<Cow<'a, UiControl>>,
    pub(super) drag_source_enabled: bool,
    pub(super) children: Vec<usize>,
    pub(super) text: Option<Cow<'a, UiText>>,
    pub(super) plain_text: Cow<'a, str>,
    pub(super) font: Option<(String, std::sync::Arc<Vec<u8>>)>,
    pub(super) intrinsic: [f32; 2],
}
pub(super) struct Tree<'a> {
    /// Dense nodes in canonical ascending entity-ID order (index == `node.memo_index`).
    pub(super) nodes: Vec<Node<'a>>,
    pub(super) id_to_index: HashMap<&'a str, usize>,
    pub(super) roots: Vec<usize>,
}
impl<'a> Tree<'a> {
    #[inline]
    pub(super) fn node_index(&self, id: &str) -> Option<usize> {
        self.id_to_index.get(id).copied()
    }
    #[cfg(test)]
    pub(super) fn node_by_id(&self, id: &str) -> &Node<'a> {
        &self.nodes[self.id_to_index[id]]
    }
    pub(super) fn read<'scene: 'a>(
        source: impl Into<UiReadSource<'a, 'scene>>,
        scratch: &mut UiLayoutScratch,
    ) -> Result<Self, String> {
        let source = source.into();
        let mut bound_json = Vec::new();
        Self::read_preview(
            source,
            &source.ui_ids(),
            &BTreeMap::new(),
            scratch,
            None,
            &mut bound_json,
        )
    }
    pub(super) fn read_preview<'scene: 'a>(
        source: impl Into<UiReadSource<'a, 'scene>>,
        ui_ids: &[&'a str],
        overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
        scratch: &mut UiLayoutScratch,
        typed_bindings: Option<&UiTypedBindings>,
        bound_resources: &mut Vec<(String, serde_json::Value)>,
    ) -> Result<Self, String> {
        let source = source.into();
        let has_layout_comp = source.may_have(UI_LAYOUT);
        let has_style = source.may_have(crate::UI_STYLE);
        let has_world_anchor = source.may_have(crate::UI_WORLD_ANCHOR);
        let has_popup = source.may_have(crate::UI_POPUP);
        let has_progress = source.may_have(crate::UI_PROGRESS);
        let has_image = source.may_have(crate::UI_IMAGE);
        let has_widget = source.may_have(UI_WIDGET);
        let has_widget_state = source.may_have(UI_WIDGET_STATE);
        let has_state = source.may_have(UI_STATE);
        let has_locale = source.may_have(crate::UI_LOCALIZED);
        let has_text = source.may_have(UI_TEXT);
        let has_control = source.may_have(UI_CONTROL);
        let has_drag = source.may_have(crate::UI_DRAG_SOURCE);
        let has_motion = source.may_have(crate::UI_MOTION);
        // The popup validator also owns the first capacity diagnostic.
        if ui_ids.len() > MAX_UI_ELEMENTS || has_popup {
            crate::ui_popup::validate_source(source.ui_source(), ui_ids)?;
        }
        let mut nodes: Vec<Node<'a>> = Vec::with_capacity(ui_ids.len().min(MAX_UI_ELEMENTS));
        let mut id_to_index: HashMap<&'a str, usize> =
            HashMap::with_capacity(ui_ids.len().min(MAX_UI_ELEMENTS));
        #[cfg(feature = "text-shaping")]
        type LoadedFontEntry = (String, (String, std::sync::Arc<Vec<u8>>));
        #[cfg(feature = "text-shaping")]
        let mut fonts: Vec<LoadedFontEntry> = Vec::new();
        let mut themes = crate::ui_visual::UiThemes::new();
        let mut bitmap_fonts: Vec<(String, Rc<PreparedBitmapFont<'a>>)> = Vec::new();
        let mut image_sizes: Vec<(String, [u32; 2])> = Vec::new();
        let mut image_bytes = 0u64;
        #[cfg(feature = "text-shaping")]
        let mut shaped_labels = 0;
        #[cfg(feature = "text-shaping")]
        let mut shaped_bytes = 0;
        let register_image_size = |image_sizes: &mut Vec<(String, [u32; 2])>,
                                   image_bytes: &mut u64,
                                   texture: &str,
                                   img_size: [u32; 2],
                                   conflict_msg: &'static str|
         -> Result<(), String> {
            if let Some((_, existing)) = image_sizes.iter().find(|(k, _)| k == texture) {
                if *existing != img_size {
                    return Err(conflict_msg.into());
                }
            } else {
                image_sizes.push((texture.to_owned(), img_size));
                *image_bytes += u64::from(img_size[0]) * u64::from(img_size[1]) * 4;
            }
            if image_sizes.len() > 128 || *image_bytes > 32 * 1024 * 1024 {
                return Err("UI images exceed 128 textures or 32 MiB decoded pixels".into());
            }
            Ok(())
        };
        for node in source.layout_nodes(ui_ids) {
            let id = node?;
            if nodes.len() == MAX_UI_ELEMENTS {
                return Err(format!("UI tree exceeds {MAX_UI_ELEMENTS} elements"));
            }
            let mut ui = source
                .component::<UiElement>(id, UI)
                .map_err(|error| format!("UI element {id}: {error}"))?
                .expect("UI presence was checked on an immutable source");
            crate::validate_ui(&ui).map_err(|e| format!("UI element {id}: {e}"))?;
            let layout = if has_layout_comp {
                source
                    .component::<UiLayout>(id, UI_LAYOUT)
                    .map_err(|e| format!("UI layout {id}: {e}"))?
            } else {
                None
            };
            let has_layout = layout.is_some();
            let mut layout = layout.unwrap_or_else(|| Cow::Owned(UiLayout::default()));
            let mut visual = if has_style {
                crate::ui_visual::resolve_style(source, id, &mut ui, &mut layout, &mut themes)?
            } else {
                None
            };
            let preview = overrides.get(id);
            if let Some(patch) = preview {
                patch.apply(ui.to_mut(), layout.to_mut())?;
                // Explicit preview paint wins over themed interaction paints.
                if let Some(visual) = &mut visual {
                    visual.font_size = ui.font_size;
                    for paint in [
                        &mut visual.normal,
                        &mut visual.hover,
                        &mut visual.pressed,
                        &mut visual.focused,
                        &mut visual.disabled_paint,
                    ] {
                        if let Some(color) = patch.color {
                            paint.color = Some(color);
                        }
                        if let Some(background) = patch.background {
                            paint.background = Some(background);
                        }
                    }
                }
            }
            let world_anchor = if has_world_anchor {
                crate::ui_world_anchor::read(source.ui_source(), id)?
            } else {
                None
            };
            let popup = if has_popup {
                source
                    .component::<crate::UiPopup>(id, crate::UI_POPUP)?
                    .map(Cow::into_owned)
            } else {
                None
            };
            let progress = if has_progress {
                crate::ui_progress::resolve_with_bindings(
                    source.ui_source(),
                    id,
                    typed_bindings,
                    bound_resources,
                )?
            } else {
                None
            };
            let widget = if has_widget {
                source.component::<UiWidget>(id, UI_WIDGET)?
            } else {
                None
            };
            if progress.is_some() && widget.is_some() {
                return Err("UI progress requires a separate element behind typed widgets".into());
            }
            let image = if has_image {
                source
                    .component::<crate::UiImage>(id, crate::UI_IMAGE)?
                    .map(Cow::into_owned)
            } else {
                None
            };
            if let Some(image) = &image {
                if widget.is_some() {
                    return Err("UI images require a separate element behind typed widgets".into());
                }
                crate::validate_ui_image(image)?;
                for (texture, img_size) in image.texture_declarations() {
                    register_image_size(
                        &mut image_sizes,
                        &mut image_bytes,
                        texture,
                        img_size,
                        "Conflicting UI image dimensions",
                    )?;
                }
            }
            if let Some(visual) = &visual {
                for image in visual.paints().filter_map(|p| p.face_image.as_ref()) {
                    if widget.is_some() {
                        return Err(
                            "UI face images require a separate element behind typed widgets".into(),
                        );
                    }
                    for (texture, img_size) in image.texture_declarations() {
                        register_image_size(
                            &mut image_sizes,
                            &mut image_bytes,
                            texture,
                            img_size,
                            "Conflicting UI image dimensions",
                        )?;
                    }
                }
            }
            if let Some(widget_ref) = widget.as_ref()
                && let crate::UiWidgetKind::Collection { collection } = &widget_ref.control
            {
                collection.validate()?;
                for (texture, size) in collection.image_declarations()? {
                    register_image_size(
                        &mut image_sizes,
                        &mut image_bytes,
                        &texture,
                        size,
                        "Conflicting UI image dimensions",
                    )?;
                }
            }
            if has_layout || visual.is_some() || preview.is_some() {
                validate_ui_layout(&layout).map_err(|e| format!("UI layout {id}: {e}"))?;
            }
            let state = if has_state {
                source
                    .component::<UiState>(id, UI_STATE)
                    .map_err(|e| format!("UI state {id}: {e}"))?
            } else {
                None
            };
            if let Some(state) = &state {
                crate::validate_ui_state(state)?;
            }
            let visible = state.as_ref().map_or(ui.visible, |state| state.visible);
            let localization = if has_locale {
                match source.ui_source() {
                    UiSource::Scene(scene) => crate::ui_locale::scene_localization(scene, id)?,
                    UiSource::World(world) => crate::ui_locale::world_localization(world, id)?,
                }
            } else {
                None
            };
            let plain_text: Cow<'a, str> = if let Some(text) = preview.and_then(|p| p.text.as_ref())
            {
                Cow::Owned(text.clone())
            } else if let Some(report) = localization.as_ref() {
                Cow::Owned(report.text.clone())
            } else if let Some(state) = state.as_ref() {
                match state {
                    Cow::Borrowed(s) => Cow::Borrowed(s.text.as_str()),
                    Cow::Owned(s) => Cow::Owned(s.text.clone()),
                }
            } else {
                match &ui {
                    Cow::Borrowed(u) => Cow::Borrowed(u.text.as_str()),
                    Cow::Owned(u) => {
                        if u.text.is_empty() {
                            Cow::Borrowed("")
                        } else {
                            Cow::Owned(u.text.clone())
                        }
                    }
                }
            };
            let mut text = if has_text {
                source.component::<UiText>(id, UI_TEXT)?
            } else {
                None
            };
            if let Some(ui_text) = text.as_ref()
                && ui_text.spans.iter().any(|s| s.binding.is_some())
            {
                crate::validate_ui_text(ui_text)?;
                if let UiSource::World(world) = source.ui_source() {
                    let resolved = text.as_mut().unwrap().to_mut();
                    let mut total_bytes = 0usize;
                    for span in &mut resolved.spans {
                        if let Some(binding) = span.binding.take() {
                            let typed = typed_bindings
                                .and_then(|tb| {
                                    tb.resolve(world, &binding.resource, &binding.pointer)
                                        .transpose()
                                })
                                .transpose()?;
                            if let Some(bound_value) = typed {
                                span.text =
                                    crate::ui::resolve_ui_binding_typed(&binding, &bound_value)?;
                            } else {
                                let resource = if let Some((_, cached)) = bound_resources
                                    .iter()
                                    .find(|(name, _)| name == &binding.resource)
                                {
                                    cached
                                } else {
                                    let json = world.resource_json(&binding.resource)?;
                                    bound_resources.push((binding.resource.clone(), json));
                                    &bound_resources.last().unwrap().1
                                };
                                span.text =
                                    crate::ui::resolve_ui_binding(&binding, Some(resource))?;
                            }
                        }
                        total_bytes = total_bytes.saturating_add(span.text.len());
                    }
                    if total_bytes > 8192 {
                        return Err("Resolved UI text exceeds 8192 bytes".into());
                    }
                }
            }
            let bitmap_font = match text.as_ref().and_then(|t| t.bitmap.as_ref()) {
                Some(b) => {
                    if let Some((_, existing)) = bitmap_fonts.iter().find(|(k, _)| k == &b.font) {
                        Some(existing.clone())
                    } else {
                        let prepared = Rc::new(PreparedBitmapFont::read(source, &b.font)?);
                        bitmap_fonts.push((b.font.clone(), prepared.clone()));
                        Some(prepared)
                    }
                }
                None => None,
            };
            if let Some(font) = bitmap_font.as_deref().map(PreparedBitmapFont::font) {
                register_image_size(
                    &mut image_sizes,
                    &mut image_bytes,
                    &font.texture,
                    font.size,
                    "Conflicting bitmap atlas dimensions",
                )?;
            }
            #[cfg(feature = "text-shaping")]
            let font = if let Some(options) = text.as_ref().and_then(|t| t.shaping.as_ref()) {
                shaped_labels += 1;
                shaped_bytes += if text.as_ref().unwrap().spans.is_empty() {
                    plain_text.len()
                } else {
                    text.as_ref()
                        .unwrap()
                        .spans
                        .iter()
                        .map(|s| s.text.len())
                        .sum()
                };
                if shaped_labels > 16 || shaped_bytes > 32768 {
                    return Err("Shaped UI exceeds16 labels or32KiB combined logical text".into());
                }

                if let Some((_, existing)) = fonts.iter().find(|(k, _)| k == &options.font) {
                    Some(existing.clone())
                } else {
                    let packet: crate::UiFont = match source.ui_source() {
                        UiSource::Scene(scene) => serde_json::from_value(
                            scene
                                .entities
                                .get(&options.font)
                                .and_then(|e| e.components.get(crate::UI_FONT))
                                .ok_or("Shaped font entity missing")?
                                .clone(),
                        )
                        .map_err(|e| e.to_string())?,
                        UiSource::World(world) => world
                            .get::<crate::UiFont>(&options.font)
                            .ok_or("Shaped font entity missing")?
                            .clone(),
                    };
                    let decoded = (packet.sha256.clone(), crate::decode_font(&packet)?);
                    fonts.push((options.font.clone(), decoded.clone()));
                    Some(decoded)
                }
            } else {
                None
            };
            #[cfg(not(feature = "text-shaping"))]
            let font: Option<(String, std::sync::Arc<Vec<u8>>)> =
                if text.as_ref().and_then(|t| t.shaping.as_ref()).is_some() {
                    return Err(crate::ui_shaping::TEXT_SHAPING_DISABLED_ERROR.into());
                } else {
                    None
                };

            if text.as_ref().is_some_and(|text| !text.spans.is_empty()) && ui.binding.is_some() {
                return Err(format!(
                    "UI text {id} cannot combine explicit spans and resource binding"
                ));
            }
            let intrinsic = text
                .as_ref()
                .map(|text| {
                    measure_text_metrics(
                        text,
                        &plain_text,
                        ui.font_size,
                        ui.color,
                        MAX_SIZE,
                        font.as_ref(),
                        bitmap_font.as_deref(),
                    )
                    .map(|r| [r.unwrapped_width, r.size[1]])
                })
                .transpose()?
                .unwrap_or([ui.rect[2], ui.rect[3]]);
            let control = if has_control {
                source
                    .component::<UiControl>(id, UI_CONTROL)
                    .map_err(|e| format!("UI control {id}: {e}"))?
            } else {
                None
            };
            if let Some(control) = &control {
                crate::validate_ui_control(control)?;
                if ui.action.is_some() {
                    return Err(format!(
                        "UI control {id} cannot also declare a click action"
                    ));
                }
            }
            let drag_source_enabled = if has_drag {
                source
                    .component::<crate::UiDragSource>(id, crate::UI_DRAG_SOURCE)?
                    .map(|drag| {
                        crate::validate_ui_drag_source(&drag)?;
                        Ok::<_, String>(!drag.disabled)
                    })
                    .transpose()?
                    .unwrap_or(false)
            } else {
                false
            };
            let widget_state = widget
                .as_ref()
                .map(|widget| -> Result<UiWidgetState, String> {
                    crate::validate_ui_widget(widget)?;
                    if control.is_some() || ui.action.is_some() {
                        return Err("Widget conflicts with click/virtual control".into());
                    }
                    let state = if has_widget_state {
                        source
                            .component::<UiWidgetState>(id, UI_WIDGET_STATE)?
                            .map_or_else(|| widget.initial_state(), |state| state.into_owned())
                    } else {
                        widget.initial_state()
                    };
                    crate::validate_widget_value(widget, &state.value, false)?;
                    Ok(state)
                })
                .transpose()?;
            let memo_index = nodes.len();
            let motion = if has_motion {
                source
                    .component::<crate::UiMotion>(id, crate::UI_MOTION)?
                    .map(|m| {
                        crate::validate_ui_motion(&m)?;
                        Ok::<_, String>(m.offset)
                    })
                    .transpose()?
                    .unwrap_or([0.; 2])
            } else {
                [0.; 2]
            };
            let has_face_geometry = visual
                .as_ref()
                .is_some_and(|v| v.paints().any(|p| p.has_face_geometry()));
            nodes.push(Node {
                id,
                memo_index,
                bitmap_font,
                motion,
                world_anchor,
                popup,
                progress,
                visual,
                has_face_geometry,
                image,
                widget,
                widget_state,
                localization,
                ui,
                layout,
                has_layout,
                visible,
                control,
                drag_source_enabled,
                children: Vec::new(),
                text,
                plain_text,
                font,
                intrinsic,
            });
        }
        // Keep canonical ascending entity-ID order (usually already sorted from BTreeMap/EntityTable).
        if !nodes.windows(2).all(|w| w[0].id < w[1].id) {
            nodes.sort_unstable_by(|a, b| a.id.cmp(b.id));
        }
        for (rank, node) in nodes.iter_mut().enumerate() {
            node.memo_index = rank;
            id_to_index.insert(node.id, rank);
        }
        // Each chain is bounded to 32 ancestors. Reuse scratch ranks across nodes,
        // preserving the exact first invalid path and diagnostic precedence.
        for rank in 0..nodes.len() {
            let id = nodes[rank].id;
            scratch.ancestor_ranks.clear();
            let mut next = Some(id);
            while let Some(current) = next {
                let current_idx = id_to_index.get(current).copied();
                if let Some(idx) = current_idx
                    && scratch.ancestor_ranks.contains(&idx)
                {
                    return Err(format!("UI parent cycle at {current}"));
                }
                if scratch.ancestor_ranks.len() == MAX_UI_DEPTH {
                    return Err(format!("UI ancestry for {id} exceeds32 levels"));
                }
                let idx = current_idx.ok_or_else(|| {
                    format!(
                        "UI parent {current} referenced by {id} is missing or has no UI element"
                    )
                })?;
                scratch.ancestor_ranks.push(idx);
                next = nodes[idx].layout.parent.as_deref();
            }
        }
        // Sorting `(order, rank)` once leaves each parent's children and the render
        // roots in the exact `(layout order, entity ID)` order using pooled scratch.
        scratch.edge_ranks.clear();
        for (rank, node) in nodes.iter().enumerate() {
            let parent_rank = if node.popup.is_some() {
                None
            } else {
                node.layout
                    .parent
                    .as_deref()
                    .and_then(|p| id_to_index.get(p).copied())
            };
            scratch
                .edge_ranks
                .push((node.layout.order, rank, parent_rank));
        }
        scratch
            .edge_ranks
            .sort_unstable_by(|(a_order, a_rank, _), (b_order, b_rank, _)| {
                (a_order, a_rank).cmp(&(b_order, b_rank))
            });
        let mut roots = Vec::new();
        for &(_, rank, parent_rank) in &scratch.edge_ranks {
            if let Some(p_rank) = parent_rank {
                nodes[p_rank].children.push(rank);
            } else {
                roots.push(rank);
            }
        }
        let mut tree = Self {
            nodes,
            id_to_index,
            roots,
        };
        tree.measure_containers()?;
        if source.may_have(crate::UI_MASK) {
            crate::ui_mask::validate_source(source.ui_source(), ui_ids)?;
        }
        if source.may_have(crate::UI_VIEWPORT) {
            crate::ui_viewport::validate_source(source.ui_source(), ui_ids)?;
        }
        Ok(tree)
    }
    fn measure_containers(&mut self) -> Result<(), String> {
        // A bounded postorder pass supplies natural widths before top-down allocation.
        // Reject parent-dependent lengths instead of iterating a circular equation.
        fn visit(tree: &mut Tree<'_>, idx: usize) -> Result<(), String> {
            let children = std::mem::take(&mut tree.nodes[idx].children);
            let result = (|| -> Result<(), String> {
                for &child in &children {
                    visit(tree, child)?;
                }
                let node = &tree.nodes[idx];
                let id = node.id;
                for axis in 0..2 {
                    if ![node.layout.width, node.layout.height][axis]
                        .is_some_and(|l| l.kind == UiLengthKind::Auto)
                    {
                        continue;
                    }
                    if node.layout.direction == UiDirection::Column && node.layout.wrap {
                        return Err(format!(
                            "UI intrinsic sizing {id}: wrapped column requires explicit width and height"
                        ));
                    }
                    for &child_idx in &children {
                        let child = &tree.nodes[child_idx];
                        let length = [child.layout.width, child.layout.height][axis];
                        let stretched = length.is_none()
                            && node.layout.align == UiAlign::Stretch
                            && match node.layout.direction {
                                // Horizontal rows with auto height + stretch resolve in two passes:
                                // measure each child's natural height, compute the row's max height,
                                // then stretch children to it.
                                UiDirection::Row => false,
                                UiDirection::Column => axis == 0 && !node.layout.wrap,
                                UiDirection::Grid => axis == 0,
                                UiDirection::Overlay => false,
                            };
                        if length.is_some_and(|l| {
                            matches!(l.kind, UiLengthKind::Percent | UiLengthKind::Fill)
                        }) || stretched
                        {
                            let child_id = child.id;
                            return Err(format!(
                                "UI intrinsic sizing cycle: parent {id} auto axis {axis} depends on child {child_id} percent/fill/stretch"
                            ));
                        }
                    }
                }
                let mut content = if node.text.is_some() {
                    node.intrinsic
                } else {
                    [0.; 2]
                };
                let natural_width = match node.layout.direction {
                    UiDirection::Row => {
                        let mut cursor: f32 = 0.;
                        let mut extent: f32 = 0.;
                        for &child_idx in &children {
                            let child = &tree.nodes[child_idx];
                            let width = dimension(child, 0, 0., false);
                            extent = extent.max(cursor + child.ui.rect[0] + width);
                            cursor += width + node.layout.gap;
                        }
                        extent
                    }
                    UiDirection::Grid if !children.is_empty() => {
                        let columns = node.layout.columns.len();
                        let mut unit: f32 = 0.;
                        for (i, &child_idx) in children.iter().enumerate() {
                            let child = &tree.nodes[child_idx];
                            let width = dimension(child, 0, 0., false) + child.ui.rect[0].max(0.);
                            unit = unit.max(width / node.layout.columns[i % columns]);
                        }
                        unit * node.layout.columns.iter().sum::<f32>()
                            + node.layout.gap * columns.saturating_sub(1) as f32
                    }
                    _ => {
                        let mut extent: f32 = 0.;
                        for &child_idx in &children {
                            let child = &tree.nodes[child_idx];
                            let width = dimension(child, 0, 0., false) + child.ui.rect[0].max(0.);
                            extent = extent.max(width);
                        }
                        extent
                    }
                };
                content[0] = content[0].max(natural_width);
                tree.nodes[idx].intrinsic = content;
                Ok(())
            })();
            tree.nodes[idx].children = children;
            result
        }
        let roots = std::mem::take(&mut self.roots);
        let mut result = Ok(());
        for &idx in &roots {
            if let Err(err) = visit(self, idx) {
                result = Err(err);
                break;
            }
        }
        self.roots = roots;
        result
    }
}
