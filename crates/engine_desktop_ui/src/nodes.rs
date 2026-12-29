//! Resolved UI node construction, image/atlas validation, and widget/collection text measurement.
use super::*;

impl NativeUi {
    pub(super) fn build_render_nodes(
        &mut self,
        world: &EngineWorld,
        report: &UiLayoutReport,
        images: &NativeUiImages,
        elapsed_ms: u64,
    ) -> Result<BTreeMap<String, Node>, String> {
        let mut nodes = BTreeMap::new();
        // Reserve the bounded caption before admitting authored glyphs, so
        // starting a drag cannot push a previously admitted overlay over budget.
        let mut glyph_count = if report.elements.values().any(|e| e.drag_source.is_some()) {
            32usize
        } else {
            0
        };
        for (id, resolved) in &report.elements {
            let mut ui = world
                .get::<UiElement>(id)
                .ok_or("Resolved UI entity disappeared")?
                .clone();
            let paint = resolved.visual.as_ref().map(|visual| {
                visual
                    .paint_released(
                        resolved.contains_point(self.pointer),
                        self.pointer_owner.as_deref() == Some(id)
                            || self.drag.source() == Some(id)
                            || self.touches.values().any(|(owner, _)| owner == id)
                            || self
                                .key_owner
                                .as_ref()
                                .is_some_and(|(_, owner)| owner == id),
                        self.released
                            .get(id)
                            .is_some_and(|deadline| *deadline > elapsed_ms),
                        self.painted_focus_id() == Some(id),
                    )
                    .clone()
            });
            if let Some(visual) = &resolved.visual {
                ui.font_size = visual.font_size;
            }
            if let Some(paint) = &paint {
                ui.color = paint.color.unwrap();
                ui.background = paint.background.unwrap();
            }
            if let Some(image) = &resolved.image {
                for layer in std::iter::once(image).chain(image.overlays.iter()) {
                    let pixels = images
                        .get(&layer.texture)
                        .ok_or("UI image was not admitted")?;
                    if !pixels.is_placeholder()
                        && (layer.size != [pixels.width, pixels.height]
                            || pixels.rgba.len()
                                != pixels.width as usize * pixels.height as usize * 4)
                    {
                        return Err("UI image dimensions differ from immutable texture".into());
                    }
                }
            }
            for image in resolved
                .visual
                .iter()
                .flat_map(|v| v.paints())
                .filter_map(|p| p.face_image.as_ref())
            {
                for (texture, size) in image.texture_declarations() {
                    let pixels = images
                        .get(texture)
                        .ok_or("UI face image was not admitted")?;
                    if !pixels.is_placeholder() && size != [pixels.width, pixels.height] {
                        return Err("UI face image dimensions differ".into());
                    }
                }
            }
            if let Some(bitmap) = resolved.text.as_ref().and_then(|t| t.bitmap.as_ref()) {
                let atlas = images
                    .get(&bitmap.texture)
                    .ok_or("Bitmap atlas was not admitted")?;
                if !atlas.is_placeholder() && bitmap.size != [atlas.width, atlas.height] {
                    return Err("Bitmap atlas dimensions differ".into());
                }
            }
            if let Some(view) = &resolved.collection {
                for (id, size) in &view.images {
                    let image = images.get(id).ok_or("Collection image was not admitted")?;
                    if !image.is_placeholder()
                        && (*size != [image.width, image.height]
                            || image.rgba.len() != image.width as usize * image.height as usize * 4)
                    {
                        return Err(
                            "Collection image dimensions differ from immutable texture".into()
                        );
                    }
                }
            }
            let mut collection_cells = Vec::new();
            let mut text = match &resolved.text {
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
            if let Some(paint) = &paint {
                // State color replaces runs matching the base color; other rich-span
                // colors retain their authored emphasis.
                let inherited = resolved.visual.as_ref().unwrap().normal.color.unwrap();
                for fragment in &mut text.fragments {
                    if fragment.color == inherited {
                        fragment.color = paint.color.unwrap();
                    }
                }
                if let Some(bitmap) = &mut text.bitmap {
                    for glyph in &mut bitmap.glyphs {
                        if glyph.color == inherited {
                            glyph.color = paint.color.unwrap();
                        }
                    }
                }
                if let Some(shaped) = &mut text.shaped {
                    for glyph in &mut shaped.glyphs {
                        if glyph.color == inherited {
                            glyph.color = paint.color.unwrap();
                        }
                    }
                    for decoration in &mut shaped.decorations {
                        if decoration.color == inherited {
                            decoration.color = paint.color.unwrap();
                        }
                    }
                }
            }
            if let Some(widget) = world.get::<UiWidget>(id) {
                let value = self
                    .widgets
                    .value(id)
                    .cloned()
                    .or_else(|| resolved.widget.as_ref().map(|s| s.value.clone()))
                    .unwrap_or_else(|| widget.initial_value());
                let mut options = world.get::<UiText>(id).cloned().unwrap_or_default();
                options.spans.clear();
                if matches!(widget.control, engine_features::UiWidgetKind::List { .. }) {
                    options.wrap = engine_features::UiTextWrap::None;
                }
                let font = options
                    .shaping
                    .as_ref()
                    .map(|shaping| {
                        world
                            .get::<engine_features::UiFont>(&shaping.font)
                            .ok_or("Widget font missing")
                    })
                    .transpose()?;
                let bytes = font.map(engine_features::decode_font).transpose()?;
                let measure = |label: &str, width: f32| {
                    if let Some(bitmap) = options.bitmap.as_ref() {
                        engine_features::measure_bitmap_text(
                            &options,
                            label,
                            ui.color,
                            width,
                            world
                                .get::<engine_features::UiBitmapFont>(&bitmap.font)
                                .ok_or("Widget bitmap font missing")?,
                        )
                    } else if let (Some(font), Some(bytes)) = (font, bytes.as_ref()) {
                        engine_features::measure_shaped_text(
                            &options,
                            label,
                            ui.font_size,
                            ui.color,
                            width,
                            bytes,
                            &font.sha256,
                        )
                    } else {
                        measure_ui_text(&options, label, ui.font_size, ui.color, width)
                    }
                };
                // Window list rows using the actual chosen font's metrics;
                // authored scripts may have taller line boxes than Roboto.
                let row_height = measure("M", resolved.rect[2])?.size[1].max(1.);
                let rows = (resolved.rect[3] / row_height).floor().max(1.) as usize;
                let label = self.widgets.label(id, widget, &value, rows);
                text = measure(&label, resolved.rect[2])?;
                if let (
                    engine_features::UiWidgetKind::Collection { .. },
                    engine_features::UiValue::Collection(_),
                ) = (&widget.control, &value)
                {
                    text = measure("", resolved.rect[2])?;
                    let view = resolved
                        .collection
                        .as_ref()
                        .ok_or("Collection view missing")?;
                    for mut cell in view.cells.clone() {
                        // The report keeps real focus. Hidden focus is taken out of the
                        // painted copy, re-presenting just the cell that carried it.
                        if cell.focused && !self.focus_visible {
                            cell.focused = false;
                            if cell.presentation.is_some()
                                && let engine_features::UiWidgetKind::Collection { collection } =
                                    &widget.control
                            {
                                let mut one = engine_features::UiCollectionView {
                                    cells: vec![cell],
                                    images: Default::default(),
                                    ..*view
                                };
                                engine_features::present_world_ui_collection(
                                    world, id, collection, &mut one,
                                )?;
                                cell = one.cells.remove(0);
                            }
                        }
                        let mut measured = measure(
                            if cell.presentation.is_some() {
                                ""
                            } else {
                                &cell.label
                            },
                            cell.rect[2],
                        )?;
                        if cell.disabled {
                            for fragment in &mut measured.fragments {
                                fragment.color[3] *= 0.45;
                            }
                            if let Some(shaped) = &mut measured.shaped {
                                for glyph in &mut shaped.glyphs {
                                    glyph.color[3] *= 0.45;
                                }
                                for decoration in &mut shaped.decorations {
                                    decoration.color[3] *= 0.45;
                                }
                            }
                        }
                        glyph_count += measured.shaped.as_ref().map_or(0, |s| s.glyphs.len());
                        glyph_count += measured
                            .fragments
                            .iter()
                            .map(|f| f.text.chars().count())
                            .sum::<usize>();
                        if let Some(p) = &cell.presentation {
                            for part in &p.texts {
                                glyph_count += part.text.shaped.as_ref().map_or_else(
                                    || {
                                        part.text
                                            .fragments
                                            .iter()
                                            .map(|f| f.text.chars().count())
                                            .sum()
                                    },
                                    |s| s.glyphs.len(),
                                );
                            }
                        }
                        let button_cells = cell
                            .buttons
                            .iter()
                            .enumerate()
                            .map(|(index, button)| {
                                let mut painted = cell.clone();
                                painted.id = format!("{}:{}", cell.id, button.id);
                                painted.rect = [
                                    cell.rect[0] + button.rect[0],
                                    cell.rect[1] + button.rect[1],
                                    button.rect[2],
                                    button.rect[3],
                                ];
                                painted.label = button.id.clone();
                                painted.disabled = cell.disabled || button.disabled;
                                painted.selected = false;
                                painted.focused = false;
                                painted.buttons.clear();
                                painted.presentation = button.presentation.clone();
                                let (pressed, focused) =
                                    self.widgets.button_visual(id, &cell.id, &button.id, index);
                                let touch_pressed = self.collection_touch.entity.as_deref()
                                    == Some(id)
                                    && self.collection_touch.pressed_button()
                                        == Some((cell.id.as_str(), button.id.as_str()));
                                if !painted.disabled
                                    && let Some(presentation) = &mut painted.presentation
                                {
                                    let released = button.visual.as_ref().is_some_and(|v| {
                                        self.widgets.button_released(
                                            id,
                                            &cell.id,
                                            &button.id,
                                            v.release_ms,
                                        )
                                    });
                                    let paint = if let Some(visual) = &button.visual {
                                        Some(visual.paint_released(
                                            false,
                                            pressed || touch_pressed,
                                            released,
                                            focused && self.painted_focus_id() == Some(id),
                                        ))
                                    } else if pressed || touch_pressed {
                                        Some(&button.pressed_paint)
                                    } else if focused && self.painted_focus_id() == Some(id) {
                                        Some(&button.focused_paint)
                                    } else {
                                        None
                                    };
                                    if let Some(paint) = paint {
                                        presentation.paint = paint.clone();
                                        if let Some(color) = paint.color {
                                            for part in &mut presentation.texts {
                                                for fragment in &mut part.text.fragments {
                                                    fragment.color = color;
                                                }
                                                if let Some(bitmap) = &mut part.text.bitmap {
                                                    for glyph in &mut bitmap.glyphs {
                                                        glyph.color = color;
                                                    }
                                                }
                                                if let Some(shaped) = &mut part.text.shaped {
                                                    for glyph in &mut shaped.glyphs {
                                                        glyph.color = color;
                                                    }
                                                    for decoration in &mut shaped.decorations {
                                                        decoration.color = color;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                painted
                            })
                            .collect::<Vec<_>>();
                        collection_cells.push((cell, measured));
                        for button in button_cells {
                            let measured = measure(
                                if button.presentation.is_some() {
                                    ""
                                } else {
                                    &button.label
                                },
                                button.rect[2],
                            )?;
                            glyph_count += measured.shaped.as_ref().map_or(0, |s| s.glyphs.len());
                            glyph_count += measured
                                .fragments
                                .iter()
                                .map(|f| f.text.chars().count())
                                .sum::<usize>();
                            if let Some(p) = &button.presentation {
                                for part in &p.texts {
                                    glyph_count += part.text.shaped.as_ref().map_or_else(
                                        || {
                                            part.text
                                                .fragments
                                                .iter()
                                                .map(|f| f.text.chars().count())
                                                .sum()
                                        },
                                        |s| s.glyphs.len(),
                                    );
                                }
                            }
                            collection_cells.push((button, measured));
                        }
                    }
                }
            }
            glyph_count += text.shaped.as_ref().map_or(0, |s| s.glyphs.len());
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
                    paint,
                    selection: self.widgets.selection(id),
                    option: self.widgets.option(id),
                    collection_cells,
                    control: world.get::<UiControl>(id).cloned(),
                    parent: world
                        .get::<UiLayout>(id)
                        .and_then(|layout| layout.parent.clone()),
                },
            );
        }
        Ok(nodes)
    }
}
