//! Top-down UI layout resolution, popup placement, scroll snapshot capture, and public entry points.
use super::*;

struct Resolver<'a, 'data> {
    tree: &'a mut Tree<'data>,
    geometry: &'a mut [Option<Geometry>],
    request: &'a UiLayoutRequest,
    report: UiLayoutReport,
}
impl Resolver<'_, '_> {
    fn diagnostic(&mut self, code: &str, entity: &str, related: Option<&str>, message: &str) {
        if self.report.diagnostics.len() < MAX_UI_DIAGNOSTICS - 1 {
            self.report.diagnostics.push(UiLayoutDiagnostic {
                code: code.into(),
                entity: entity.into(),
                related: related.map(str::to_owned),
                message: message.into(),
            });
        } else if self.report.diagnostics.len() == MAX_UI_DIAGNOSTICS - 1 {
            self.report.diagnostics.push(UiLayoutDiagnostic {
                code: "ui_diagnostics_truncated".into(),
                entity: entity.into(),
                related: None,
                message: "Further layout diagnostics omitted at256 entries".into(),
            });
        }
    }
    fn ancestor_face_chain<'s>(&'s self, mut parent: Option<&'s str>) -> Vec<String> {
        let mut chain = Vec::new();
        while let Some(ancestor_id) = parent {
            let ancestor_idx = self.tree.id_to_index[ancestor_id];
            let ancestor = &self.tree.nodes[ancestor_idx];
            if ancestor.has_face_geometry {
                chain.push(ancestor_id.to_owned());
            }
            parent = ancestor.layout.parent.as_deref();
        }
        chain.reverse();
        chain
    }
    fn resolve(
        &mut self,
        idx: usize,
        offset: [f32; 2],
        ancestor_clip: [f32; 4],
        ancestor_visible: bool,
        face_chain: &mut Vec<String>,
    ) {
        let node = &mut self.tree.nodes[idx];
        let id = node.id;
        let geometry = self.geometry[idx]
            .as_mut()
            .expect("Every resolved UI node has measured geometry");
        let offset = [offset[0] - node.motion[0], offset[1] - node.motion[1]];
        let mut rect = translated(geometry.rect, offset);
        let mut inner = translated(geometry.inner, offset);
        if self.report.grid.is_some() {
            rect = crate::ui_grid::snap(rect);
            inner = crate::ui_grid::snap(inner);
        }
        let clip = intersection(rect, ancestor_clip);
        let visible = ancestor_visible && node.visible && clip[2] > 0. && clip[3] > 0.;
        let actionable = node.ui.kind == UiKind::Button && node.ui.action.is_some();
        let widget_active = node.widget.as_ref().is_some_and(|widget| {
            !widget.disabled
                && (!widget.read_only
                    || matches!(widget.control, crate::UiWidgetKind::TextEntry { .. }))
        });
        let interactive = visible
            && !node.visual.as_ref().is_some_and(|v| v.disabled)
            && (actionable || node.control.is_some() || widget_active || node.drag_source_enabled);
        // Drag owns pointer gestures exclusively, but may still receive device
        // focus. Admit it before scope routing so defaults and restoration use
        // the same visibility, clipping and modal rules as other focus targets.
        let focusable = interactive
            && (actionable
                || widget_active
                || node.drag_source_enabled
                || matches!(node.control.as_deref(), Some(UiControl::Hold { .. })));
        let wanted = self.request.scroll.get(id).copied().unwrap_or([0.; 2]);
        let scrollable = node.layout.overflow == UiOverflow::Scroll;
        let mut scroll_max = if scrollable {
            [
                (geometry.content_size[0] - inner[2]).max(0.),
                (geometry.content_size[1] - inner[3]).max(0.),
            ]
        } else {
            [0.; 2]
        };
        let mut scroll = if scrollable {
            [
                wanted[0].clamp(0., scroll_max[0]),
                wanted[1].clamp(0., scroll_max[1]),
            ]
        } else {
            [0.; 2]
        };
        if self.report.grid.is_some() {
            scroll = scroll.map(|v| (v + 0.5).floor());
            scroll_max = scroll_max.map(|v| (v + 0.5).floor());
        }
        let node_has_face_geometry = node.has_face_geometry;
        let has_paint_clip = !face_chain.is_empty()
            || node_has_face_geometry
            || node
                .visual
                .as_ref()
                .is_some_and(|v| v.paints().any(|p| p.has_text_effects()));
        let widget_disabled = node.widget.as_ref().is_some_and(|w| w.disabled);
        let visual = node.visual.take().map(|mut visual| {
            visual.disabled |= widget_disabled;
            visual
        });
        let widget_state = node.widget_state.take();
        let localization = node.localization.take();
        let node_visible = node.visible;
        let node_overflow = node.layout.overflow;
        let padding = node.layout.padding;
        let vertical_align = node.text.as_ref().map(|options| options.vertical_align);
        let z_index = node.ui.z_index;
        let progress = node
            .progress
            .as_ref()
            .map(|p| p.resolve([rect[2], rect[3]]));
        let image = node
            .image
            .as_ref()
            .map(|image| image.resolve([rect[2], rect[3]]));
        let geometry_overflows = geometry.overflows;
        let content_size = geometry.content_size;
        let text = geometry.text.take().map(|mut text| {
            // Only surplus space aligns. Overflow retains its leading edge and
            // the same scroll extent; measurement and automatic sizing stay unchanged.
            let surplus = (inner[3] - text.size[1]).max(0.);
            let alignment = match vertical_align {
                Some(crate::UiTextAlign::Center) => surplus * 0.5,
                Some(crate::UiTextAlign::End) => surplus,
                _ => 0.,
            };
            let text_top = padding[0] + alignment - scroll[1];
            if let Some(bitmap) = &mut text.bitmap {
                for glyph in &mut bitmap.glyphs {
                    glyph.position[0] += padding[3] - scroll[0];
                    glyph.position[1] += text_top.floor();
                }
            }
            if let Some(shaped) = &mut text.shaped {
                for glyph in &mut shaped.glyphs {
                    glyph.position[0] += padding[3] - scroll[0];
                    glyph.position[1] += text_top;
                }
                for decoration in &mut shaped.decorations {
                    decoration.rect[0] += padding[3] - scroll[0];
                    decoration.rect[1] += text_top;
                }
            }
            for fragment in &mut text.fragments {
                fragment.position[0] += padding[3] - scroll[0];
                fragment.position[1] += text_top;
            }
            text
        });
        let children = std::mem::take(&mut node.children);
        self.report.elements.insert(
            id.into(),
            UiResolvedElement {
                clip_masks: Vec::new(),
                viewport: None,
                face_chain: face_chain.clone(),
                paint_clip: has_paint_clip.then_some(ancestor_clip),
                drag_source: None,
                drop_target: None,
                progress,
                visual_preview: None,
                visual,
                image,
                collection: None,
                widget: widget_state,
                localization,
                // Each node is published once per observation. Move its measured
                // report; popup placement rebuilds its own geometry before publication.
                text,
                rect,
                clip,
                content_size,
                scroll,
                scrollable,
                scroll_max,
                visible,
                interactive,
                z_index,
            },
        );
        if focusable {
            self.report.focus_order.push(id.into());
        }
        if geometry_overflows {
            self.diagnostic(
                "ui_overflow",
                id,
                None,
                "Children exceed the inner content area",
            );
        }
        if ancestor_visible && node_visible && (clip[2] < rect[2] || clip[3] < rect[3]) {
            self.diagnostic(
                "ui_clipped",
                id,
                None,
                "Element is partially or fully clipped by viewport or ancestor",
            );
        }
        let points = self.report.grid.as_ref().map_or(1., |g| g.points_per_unit);
        if interactive && (clip[2] < (44. / points).ceil() || clip[3] < (32. / points).ceil()) {
            self.diagnostic(
                "ui_small_hit_target",
                id,
                None,
                "Visible interactive target is smaller than 44 by 32 CSS pixels",
            );
        }
        let child_clip = if node_overflow == UiOverflow::Visible {
            ancestor_clip
        } else {
            intersection(ancestor_clip, inner)
        };
        // Visibility and clipping are separate: a visible-overflow child can be
        // on-screen while its parent's own rectangle lies outside the viewport.
        let child_visible = ancestor_visible && node_visible;
        let child_offset = [offset[0] + scroll[0], offset[1] + scroll[1]];
        if node_has_face_geometry {
            face_chain.push(id.to_owned());
        }
        for &child_idx in &children {
            self.resolve(
                child_idx,
                child_offset,
                child_clip,
                child_visible,
                face_chain,
            );
        }
        if node_has_face_geometry {
            face_chain.pop();
        }
        self.tree.nodes[idx].children = children;
    }
}

pub fn resolve_ui_layout(
    scene: &Scene,
    request: &UiLayoutRequest,
) -> Result<UiLayoutReport, String> {
    with_thread_scratch(|scratch| resolve_ui_layout_with_scratch(scene, request, scratch))
}

/// Resolve UI layout for an authored [`Scene`] reusing caller-owned [`UiLayoutScratch`].
pub fn resolve_ui_layout_with_scratch(
    scene: &Scene,
    request: &UiLayoutRequest,
    scratch: &mut UiLayoutScratch,
) -> Result<UiLayoutReport, String> {
    resolve_from_source_projected(
        UiSource::Scene(scene),
        request,
        &BTreeMap::new(),
        &BTreeMap::new(),
        scratch,
    )
}

/// Resolve current typed UI without constructing a JSON scene. Components are
/// borrowed only for this call; validation and geometry use the same path as
/// authored scene queries, including current UiState visibility.
pub fn resolve_world_ui_layout(
    world: &EngineWorld,
    request: &UiLayoutRequest,
) -> Result<UiLayoutReport, String> {
    with_thread_scratch(|scratch| resolve_world_ui_layout_with_scratch(world, request, scratch))
}

/// Resolve current typed UI for an [`EngineWorld`] reusing caller-owned [`UiLayoutScratch`].
pub fn resolve_world_ui_layout_with_scratch(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    scratch: &mut UiLayoutScratch,
) -> Result<UiLayoutReport, String> {
    resolve_from_source_projected(
        UiSource::World(world),
        request,
        &BTreeMap::new(),
        &BTreeMap::new(),
        scratch,
    )
}

/// Projected positions belong to this immutable device observation. Missing
/// projections hide world-anchored roots and their descendants.
pub fn resolve_world_ui_layout_projected(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    projections: &crate::UiWorldProjections,
) -> Result<UiLayoutReport, String> {
    with_thread_scratch(|scratch| {
        resolve_from_source_projected(
            UiSource::World(world),
            request,
            &BTreeMap::new(),
            projections,
            scratch,
        )
    })
}

#[doc(hidden)]
pub fn resolve_world_ui_preview(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
) -> Result<UiLayoutReport, String> {
    resolve_world_ui_preview_projected(world, request, overrides, &BTreeMap::new())
}
#[doc(hidden)]
pub fn resolve_world_ui_preview_projected(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
    projections: &crate::UiWorldProjections,
) -> Result<UiLayoutReport, String> {
    let mut report = with_thread_scratch(|scratch| {
        resolve_from_source_projected(
            UiSource::World(world),
            request,
            overrides,
            projections,
            scratch,
        )
    })?;
    for (id, patch) in overrides {
        if let Some(element) = report.elements.get_mut(id) {
            element.visual_preview = Some(patch.clone());
        }
    }
    Ok(report)
}

/// Resolve current typed UI for an [`EngineWorld`] using a persistent [`UiLayoutCache`].
/// Skips full layout recomputation whenever UI inputs, viewport, scroll, and bound values
/// are unchanged, preserving 100% bit-identical layout outputs.
pub fn resolve_world_ui_layout_cached<'c>(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    cache: &'c mut UiLayoutCache,
) -> Result<&'c UiLayoutReport, String> {
    cache.resolve_world(world, request)
}

/// Resolve current projected typed UI for an [`EngineWorld`] using a persistent [`UiLayoutCache`].
pub fn resolve_world_ui_layout_projected_cached<'c>(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    projections: &crate::UiWorldProjections,
    cache: &'c mut UiLayoutCache,
) -> Result<&'c UiLayoutReport, String> {
    cache.resolve_world_projected(world, request, projections)
}

fn resolve_from_source_projected(
    source: UiSource<'_>,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
    projections: &crate::UiWorldProjections,
    scratch: &mut UiLayoutScratch,
) -> Result<UiLayoutReport, String> {
    let mut bound_json = Vec::new();
    resolve_from_source_projected_with_bindings(
        source,
        request,
        overrides,
        projections,
        scratch,
        ResolveBindings {
            typed_bindings: None,
            bound_resources: &mut bound_json,
            scroll_snapshot_out: None,
        },
    )
}

pub(super) struct ResolveBindings<'a> {
    pub(super) typed_bindings: Option<&'a UiTypedBindings>,
    pub(super) bound_resources: &'a mut Vec<(String, serde_json::Value)>,
    pub(super) scroll_snapshot_out: Option<&'a mut Option<cache::CachedScrollLayout>>,
}

pub(super) fn resolve_from_source_projected_with_bindings(
    source: UiSource<'_>,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
    projections: &crate::UiWorldProjections,
    scratch: &mut UiLayoutScratch,
    bindings: ResolveBindings<'_>,
) -> Result<UiLayoutReport, String> {
    let ResolveBindings {
        typed_bindings,
        bound_resources,
        scroll_snapshot_out,
    } = bindings;
    scratch.clear();
    if projections.len() > MAX_UI_ELEMENTS
        || projections
            .values()
            .flatten()
            .flatten()
            .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
    {
        return Err("World UI projections exceed bounded normalized coordinates".into());
    }
    let grid = crate::ui_grid::read(source)?
        .map(|grid| grid.resolve(request.viewport, request.device.as_ref()))
        .transpose()?;
    let effective_request = if let Some(grid) = &grid {
        let mut adjusted = request.clone();
        adjusted.viewport = grid.viewport;
        Cow::Owned(adjusted)
    } else {
        Cow::Borrowed(request)
    };
    let request = effective_request.as_ref();
    request.validate()?;
    let ui_ids = source.ui_ids();
    let mut tree = Tree::read_preview(
        source,
        &ui_ids,
        overrides,
        scratch,
        typed_bindings,
        bound_resources,
    )?;
    if grid.is_some() {
        validate_grid_tree(&tree)?;
    }
    for id in request.scroll.keys() {
        if tree
            .node_index(id.as_str())
            .is_none_or(|idx| tree.nodes[idx].layout.overflow != UiOverflow::Scroll)
        {
            return Err(format!(
                "UI scroll request {id} requires a scroll container and finite bounded offsets"
            ));
        }
    }
    let mut boxes: Vec<Option<Geometry>> = vec![None; tree.nodes.len()];
    for &idx in &tree.roots {
        let node = &tree.nodes[idx];
        let mut rect = if node.has_layout {
            let root_width = dimension(node, 0, request.viewport[0], false);
            let size = [
                root_width,
                height_at_width(&tree, node, request.viewport[1], root_width, false, scratch)?,
            ];
            if node.popup.is_some() {
                // Popup placement owns position. Legacy fit_viewport must not
                // shrink it: oversized subtrees retain size and viewport clip.
                [0., 0., size[0], size[1]]
            } else {
                crate::ui::anchored_rect(&node.ui, request.viewport, size)
            }
        } else {
            layout_ui(&node.ui, request.viewport)?
        };
        if let Some(anchor) = &node.world_anchor {
            let point = projections
                .get(node.id)
                .copied()
                .flatten()
                .unwrap_or([0.; 2]);
            rect[0] = point[0] * request.viewport[0] + node.ui.rect[0] - anchor.pivot[0] * rect[2];
            rect[1] = point[1] * request.viewport[1] + node.ui.rect[1] - anchor.pivot[1] * rect[3];
        }
        geometry(&tree, idx, rect, &mut boxes, scratch)?;
    }
    scratch.regular_roots.clear();
    scratch.popup_roots.clear();
    for (root_idx, &node_idx) in tree.roots.iter().enumerate() {
        if tree.nodes[node_idx].popup.is_none() {
            scratch.regular_roots.push(root_idx);
        } else {
            scratch.popup_roots.push(root_idx);
        }
    }
    let mut resolver = Resolver {
        tree: &mut tree,
        geometry: &mut boxes,
        request,
        report: UiLayoutReport {
            grid,
            popup_hover_surfaces: BTreeMap::new(),
            popups: BTreeMap::new(),
            routing: crate::UiFocusRouting::default(),
            viewport: request.viewport,
            elements: BTreeMap::new(),
            focus_order: Vec::new(),
            diagnostics: Vec::new(),
        },
    };
    scratch.face_chain.clear();
    for &root_idx in &scratch.regular_roots {
        let node_idx = resolver.tree.roots[root_idx];
        let node = &resolver.tree.nodes[node_idx];
        let ancestor_visible =
            node.world_anchor.is_none() || projections.get(node.id).is_some_and(Option::is_some);
        resolver.resolve(
            node_idx,
            [0.; 2],
            [0., 0., request.viewport[0], request.viewport[1]],
            ancestor_visible,
            &mut scratch.face_chain,
        );
    }
    // Popup roots have logical parents but no flow/measurement edges. Resolve
    // their anchor first, then rebuild only their detached subtree at its shared
    // placed rectangle. Local overflow clips remain; ancestor clips do not.
    let Resolver { report, .. } = resolver;
    for idx in 0..scratch.popup_roots.len() {
        let node_idx = tree.roots[scratch.popup_roots[idx]];
        let node = &tree.nodes[node_idx];
        let popup = node.popup.as_ref().unwrap();
        let anchor = &report.elements[&popup.anchor];
        let box_rect = boxes[node_idx].as_ref().expect("popup box").rect;
        let size = [box_rect[2], box_rect[3]];
        let rect = crate::ui_popup::placed_rect(
            popup,
            anchor.rect,
            size,
            [node.ui.rect[0], node.ui.rect[1]],
            request.viewport,
        );
        geometry(&tree, node_idx, rect, &mut boxes, scratch)?;
    }
    let mut resolver = Resolver {
        tree: &mut tree,
        geometry: &mut boxes,
        request,
        report,
    };
    for &root_idx in &scratch.popup_roots {
        let node_idx = resolver.tree.roots[root_idx];
        let popup = resolver.tree.nodes[node_idx].popup.as_ref().unwrap();
        let anchor = &resolver.report.elements[&popup.anchor];
        let anchor_idx = resolver.tree.id_to_index[popup.anchor.as_str()];
        let enabled = !anchor.visual.as_ref().is_some_and(|v| v.disabled)
            && !resolver.tree.nodes[anchor_idx]
                .widget
                .as_ref()
                .is_some_and(|v| v.disabled)
            && !source
                .component::<crate::UiDragSource>(&popup.anchor, crate::UI_DRAG_SOURCE)?
                .is_some_and(|v| v.disabled);
        let visible = anchor.visible && enabled;
        let mut popup_chain =
            resolver.ancestor_face_chain(resolver.tree.nodes[node_idx].layout.parent.as_deref());
        resolver.resolve(
            node_idx,
            [0.; 2],
            [0., 0., request.viewport[0], request.viewport[1]],
            visible,
            &mut popup_chain,
        );
    }
    // Modal-covered controls remain painted, but cannot compete for activation.
    // Diagnose overlap only after shared routing has resolved that eligibility.
    crate::ui_mask::apply(source, &mut resolver.report)?;
    crate::ui_viewport::apply(source, &mut resolver.report)?;
    crate::ui_focus::apply(source, &ui_ids, &mut resolver.report)?;
    let overlaps = {
        let active: Vec<(&str, [f32; 4])> = resolver
            .report
            .elements
            .iter()
            .filter(|(_, element)| element.interactive)
            .map(|(id, element)| (id.as_str(), element.clip))
            .collect();
        let mut found = Vec::new();
        for (index, (a, a_rect)) in active.iter().enumerate() {
            for (b, b_rect) in &active[index + 1..] {
                let overlap = intersection(*a_rect, *b_rect);
                if overlap[2] > 0. && overlap[3] > 0. {
                    found.push(((*a).to_owned(), (*b).to_owned()));
                }
            }
        }
        found
    };
    for (a, b) in &overlaps {
        resolver.diagnostic(
            "ui_interactive_overlap",
            a,
            Some(b),
            "Visible interactive rectangles overlap; check z-order and hit routing",
        );
    }
    let Resolver { mut report, .. } = resolver;
    crate::ui_drag::apply(source, &mut report)?;
    for &root_idx in &scratch.popup_roots {
        let node_idx = tree.roots[root_idx];
        let id = tree.nodes[node_idx].id;
        let popup = tree.nodes[node_idx].popup.as_ref().unwrap();
        let mut members = Vec::new();
        fn collect(tree: &Tree<'_>, idx: usize, members: &mut Vec<String>) {
            members.push(tree.nodes[idx].id.to_owned());
            for &child in &tree.nodes[idx].children {
                collect(tree, child, members);
            }
        }
        collect(&tree, node_idx, &mut members);
        let mut trigger_members = Vec::new();
        let anchor_idx = tree.id_to_index[popup.anchor.as_str()];
        collect(&tree, anchor_idx, &mut trigger_members);
        trigger_members.retain(|member| {
            report.routing.eligible_controls.contains(member) && report.elements[member].visible
        });
        let allowed = crate::ui_focus::eligible(&source, &popup.anchor, &report.routing)?;
        let available = allowed && report.elements[id].visible;
        let visible_members = members
            .iter()
            .filter(|member| allowed && report.elements[*member].visible)
            .cloned()
            .collect();
        for member in &members {
            if !allowed || popup.mode == crate::UiPopupMode::Tooltip {
                let element = report.elements.get_mut(member).unwrap();
                element.visible = false;
                element.interactive = false;
                report.focus_order.retain(|id| id != member);
                report.routing.eligible_controls.retain(|id| id != member);
                report.routing.restorable_controls.retain(|id| id != member);
            }
        }
        let generation = |id: &str| match source {
            UiSource::Scene(_) => 0,
            UiSource::World(world) => world.entity_lifetime(id).map_or(0, |v| v.generation),
        };
        report.popups.insert(
            id.to_owned(),
            crate::UiPopupReport {
                declaration: popup.clone(),
                generation: generation(id),
                anchor_generation: generation(&popup.anchor),
                available,
                trigger_members,
                members,
                visible_members,
            },
        );
    }
    if !report.popups.is_empty() {
        let triggers: BTreeSet<_> = report
            .popups
            .values()
            .flat_map(|popup| popup.trigger_members.iter())
            .collect();
        let tooltip_members: BTreeSet<_> = report
            .popups
            .values()
            .filter(|popup| popup.declaration.mode == crate::UiPopupMode::Tooltip)
            .flat_map(|popup| popup.members.iter())
            .collect();
        report.popup_hover_surfaces = report
            .elements
            .iter()
            .filter(|(id, element)| {
                element.visible
                    && report.routing.eligible_controls.contains(id)
                    && (element.interactive || triggers.contains(id))
                    && !tooltip_members.contains(id)
            })
            .map(|(id, element)| {
                (
                    id.clone(),
                    crate::UiPopupHoverSurface {
                        clip: element.clip,
                        clip_masks: element.clip_masks.clone(),
                        z_index: element.z_index,
                    },
                )
            })
            .collect();
    }
    let bitmap_glyphs = report
        .elements
        .values()
        .filter_map(|e| e.text.as_ref().and_then(|t| t.bitmap.as_ref()))
        .map(|b| b.glyphs.len())
        .sum::<usize>();
    if bitmap_glyphs > 8192 {
        return Err("UI bitmap labels exceed 8192 output glyphs per report".into());
    }
    let mut collection_glyphs = 0usize;
    for (id, resolved) in &mut report.elements {
        let node = &tree.nodes[tree.id_to_index[id.as_str()]];
        if let (
            Some(UiWidget {
                control: crate::UiWidgetKind::Collection { collection },
                ..
            }),
            Some(UiWidgetState {
                value: crate::UiValue::Collection(value),
                ..
            }),
        ) = (node.widget.as_deref(), resolved.widget.as_ref())
        {
            let mut view = collection.view(value, [resolved.rect[2], resolved.rect[3]])?;
            crate::ui_collection_presentation::present(source, id, collection, &mut view)?;
            for part in view
                .cells
                .iter()
                .flat_map(|c| {
                    c.presentation
                        .iter()
                        .chain(c.buttons.iter().filter_map(|b| b.presentation.as_ref()))
                })
                .flat_map(|p| &p.texts)
            {
                collection_glyphs += part.text.shaped.as_ref().map_or_else(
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
            if collection_glyphs > 32768 {
                return Err("UI collections exceed 32768 visible glyphs".into());
            }
            resolved.collection = Some(view);
        }
    }
    if let Some(out) = scroll_snapshot_out {
        let has_masks =
            matches!(source, UiSource::World(w) if w.has_component_type::<crate::UiMask>());
        let scroll_eligible = report.grid.is_none()
            && report.popups.is_empty()
            && scratch.popup_roots.is_empty()
            && matches!(source, UiSource::World(w)
                if !w.has_component_type::<crate::UiFocusScope>()
                    && !w.has_component_type::<crate::UiViewport>()
                    && !w.has_component_type::<crate::UiDragSource>()
                    && !w.has_component_type::<crate::UiDropTarget>())
            && report
                .elements
                .values()
                .all(|e| e.collection.is_none() && e.viewport.is_none());
        if scroll_eligible {
            let mut node_has_mask = Vec::new();
            if has_masks && let UiSource::World(w) = source {
                node_has_mask.reserve(tree.nodes.len());
                for node in &tree.nodes {
                    node_has_mask.push(w.get::<crate::UiMask>(node.id).is_some());
                }
            }
            let mut scrollable_ids = HashMap::new();
            let mut cached_nodes = Vec::with_capacity(tree.nodes.len());
            for (idx, node) in tree.nodes.iter().enumerate() {
                let mut mask_owners = Vec::new();
                if has_masks {
                    let mut cur = Some(idx);
                    while let Some(owner) = cur {
                        if node_has_mask[owner] {
                            mask_owners.push(owner);
                        }
                        cur = tree.nodes[owner]
                            .layout
                            .parent
                            .as_deref()
                            .and_then(|p| tree.id_to_index.get(p).copied());
                    }
                    mask_owners.reverse();
                }
                let geom = boxes[idx].as_ref().expect("box");
                let resolved_el = &report.elements[node.id];
                let scrollable = node.layout.overflow == UiOverflow::Scroll;
                if scrollable {
                    scrollable_ids.insert(node.id.to_owned(), idx);
                }
                let actionable = node.ui.kind == UiKind::Button && node.ui.action.is_some();
                let widget_active = node.widget.as_ref().is_some_and(|widget| {
                    !widget.disabled
                        && (!widget.read_only
                            || matches!(widget.control, crate::UiWidgetKind::TextEntry { .. }))
                });
                let visual_disabled = resolved_el.visual.as_ref().is_some_and(|v| v.disabled);
                let can_be_interactive = !visual_disabled
                    && (actionable
                        || node.control.is_some()
                        || widget_active
                        || node.drag_source_enabled);
                let can_be_focusable = can_be_interactive
                    && (actionable
                        || widget_active
                        || node.drag_source_enabled
                        || matches!(node.control.as_deref(), Some(UiControl::Hold { .. })));
                let root_ancestor_visible = node.world_anchor.is_none()
                    || projections.get(node.id).is_some_and(Option::is_some);
                let base_rect = translated(geom.rect, [-node.motion[0], -node.motion[1]]);
                let base_inner = translated(geom.inner, [-node.motion[0], -node.motion[1]]);
                let unshifted_scroll_text = if scrollable {
                    resolved_el.text.as_ref().map(|t| {
                        let mut unshifted = t.clone();
                        let s = resolved_el.scroll;
                        if let Some(bitmap) = &mut unshifted.bitmap {
                            for glyph in &mut bitmap.glyphs {
                                glyph.position[0] += s[0];
                                glyph.position[1] += s[1];
                            }
                        }
                        if let Some(shaped) = &mut unshifted.shaped {
                            for glyph in &mut shaped.glyphs {
                                glyph.position[0] += s[0];
                                glyph.position[1] += s[1];
                            }
                            for decoration in &mut shaped.decorations {
                                decoration.rect[0] += s[0];
                                decoration.rect[1] += s[1];
                            }
                        }
                        for fragment in &mut unshifted.fragments {
                            fragment.position[0] += s[0];
                            fragment.position[1] += s[1];
                        }
                        unshifted
                    })
                } else {
                    None
                };
                cached_nodes.push(cache::CachedScrollNode {
                    id: node.id.to_owned(),
                    children: node.children.clone(),
                    base_rect,
                    base_inner,
                    scroll_max: resolved_el.scroll_max,
                    scrollable,
                    overflow_visible: node.layout.overflow == UiOverflow::Visible,
                    node_visible: node.visible,
                    root_ancestor_visible,
                    can_be_interactive,
                    can_be_focusable,
                    has_paint_clip: resolved_el.paint_clip.is_some(),
                    geometry_overflows: geom.overflows,
                    unshifted_scroll_text,
                    mask_owners,
                });
            }
            *out = Some(cache::CachedScrollLayout {
                viewport: request.viewport,
                roots: tree.roots.clone(),
                nodes: cached_nodes,
                scrollable_ids,
                interactive_scratch: Vec::new(),
            });
        } else {
            *out = None;
        }
    }
    Ok(report)
}
