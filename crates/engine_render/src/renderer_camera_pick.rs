//! Camera controls, viewport mapping, bounds queries, picking, gizmo hit-testing, and editor overlays.
use super::*;

impl SceneRenderer {
    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }
    pub fn select(&mut self, id: &str) {
        self.selected = id.to_owned();
    }
    pub fn set_grid(&mut self, enabled: bool) {
        if self.grid != enabled {
            self.grid = enabled;
            self.opaque_bundles.invalidate();
        }
    }
    pub fn set_gizmos(&mut self, enabled: bool) {
        if self.gizmos != enabled {
            self.gizmos = enabled;
            self.opaque_bundles.invalidate();
        }
    }
    pub fn camera_json(&self) -> String {
        self.camera.json()
    }
    /// Whether the active presentation camera uses the flat world-XY contract.
    /// A general 3D orthographic camera is not a 2D pointer plane.
    pub fn is_camera_2d(&self) -> bool {
        self.camera.flat_2d
    }
    /// Bounded world-to-canvas debug projection. Returned X/Y are normalized
    /// Typed projection of world points to surface-normalized top-left coordinates;
    /// Z is clip depth. `None` means behind or depth-clipped.
    /// This observes the render camera only and never reads or writes gameplay.
    pub fn project_world_points_slice(
        &self,
        points: &[[f64; 3]],
    ) -> Result<Vec<Option<[f32; 3]>>, RenderError> {
        let mut projected = self
            .effective_camera()
            .project_points_slice(self.aspect(), points)
            .map_err(error)?;
        let pixel = self.pixel_state();
        if pixel.is_none()
            && self.primary_resolution().viewport == [0, 0, self.config.width, self.config.height]
        {
            return Ok(projected);
        }
        let [x, y, width, height] = self.primary_resolution().viewport;
        let compose = self.primary_compensation();
        for point in projected.iter_mut().flatten() {
            let [sx, sy] = if let Some((_, fit)) = &pixel {
                fit.surface_coordinate(
                    [self.config.width, self.config.height],
                    [f64::from(point[0]), f64::from(point[1])],
                    compose,
                )
            } else {
                [
                    (x as f64 + f64::from(point[0]) * width as f64) / self.config.width as f64,
                    (y as f64 + f64::from(point[1]) * height as f64) / self.config.height as f64,
                ]
            };
            point[0] = sx as f32;
            point[1] = sy as f32;
        }
        Ok(projected)
    }
    /// Project world points through the current camera into normalized surface
    /// top-left coordinates; Z is clip depth. Null means behind or depth-clipped.
    /// This observes the render camera only and never reads or writes gameplay.
    pub fn project_world_points(&self, json: &str) -> Result<String, RenderError> {
        if json.len() > 128 * 1024 {
            return Err(error("Point projection request exceeds 128 KiB"));
        }
        let input: Vec<[f64; 3]> = serde_json::from_str(json).map_err(error)?;
        let projected = self
            .effective_camera()
            .project_points_slice(self.aspect(), &input)
            .map_err(error)?;
        let pixel = self.pixel_state();
        if pixel.is_none()
            && self.primary_resolution().viewport == [0, 0, self.config.width, self.config.height]
        {
            return serde_json::to_string(&projected).map_err(error);
        }
        let [x, y, width, height] = self.primary_resolution().viewport;
        let compose = self.primary_compensation();
        let remapped: Vec<Option<[f64; 3]>> = projected
            .into_iter()
            .map(|point| {
                point.map(|[px, py, pz]| {
                    let (px, py) = (f64::from(px), f64::from(py));
                    let [sx, sy] = if let Some((_, fit)) = &pixel {
                        // The target frame, including overscan, to the displayed surface.
                        fit.surface_coordinate(
                            [self.config.width, self.config.height],
                            [px, py],
                            compose,
                        )
                    } else {
                        [
                            (x as f64 + px * width as f64) / self.config.width as f64,
                            (y as f64 + py * height as f64) / self.config.height as f64,
                        ]
                    };
                    [sx, sy, f64::from(pz)]
                })
            })
            .collect();
        serde_json::to_string(&remapped).map_err(error)
    }
    pub fn set_camera(&mut self, json: &str) -> Result<(), RenderError> {
        self.camera = Camera::parse(json).map_err(error)?;
        self.update_camera();
        Ok(())
    }
    pub fn set_projection(&mut self, projection: &str) -> Result<(), RenderError> {
        self.camera.perspective = match projection {
            "perspective" => true,
            "orthographic" => false,
            "2d" => false,
            _ => return Err(error("Projection must be perspective, orthographic, or 2d")),
        };
        self.camera.flat_2d = projection == "2d";
        if self.camera.flat_2d {
            self.camera.yaw = 0.;
            self.camera.pitch = 0.;
        }
        self.update_camera();
        Ok(())
    }
    pub fn orbit(&mut self, dx: f32, dy: f32) -> Result<(), RenderError> {
        finite_pair(dx, dy)?;
        if self.camera.flat_2d {
            return Ok(());
        }
        self.camera.yaw = (self.camera.yaw + dx).rem_euclid(std::f32::consts::TAU);
        self.camera.pitch = (self.camera.pitch + dy).clamp(-1.54, 1.54);
        self.update_camera();
        Ok(())
    }
    /// Flat XY camera; height is the visible world-space vertical span.
    pub fn set_camera_2d(
        &mut self,
        center_x: f32,
        center_y: f32,
        height: f32,
    ) -> Result<(), RenderError> {
        finite_pair(center_x, center_y)?;
        if center_x.abs() > 100_000.
            || center_y.abs() > 100_000.
            || !height.is_finite()
            || !(0.1..=4000.).contains(&height)
        {
            return Err(error(
                "2D camera center or height is outside supported bounds",
            ));
        }
        self.camera = Camera {
            target: Vec3::new(center_x, center_y, 0.),
            yaw: 0.,
            pitch: 0.,
            perspective: false,
            flat_2d: true,
            ortho_height: height,
            ..Camera::default()
        };
        self.update_camera();
        Ok(())
    }
    /// Normalized canvas coordinates have top-left origin. Intersect the world XY plane at Z.
    pub fn screen_to_world_2d(&self, nx: f32, ny: f32, z: f32) -> Result<String, RenderError> {
        finite_pair(nx, ny)?;
        if !z.is_finite() || z.abs() > 100_000. {
            return Err(error("2D plane Z must be finite and bounded"));
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return Ok("null".into());
        };
        let (origin, direction) = self.effective_camera().ray(self.aspect(), nx, ny);
        if direction.z.abs() < 1e-7 {
            return Err(error("Camera ray is parallel to the requested XY plane"));
        }
        let distance = (z - origin.z) / direction.z;
        if distance < 0. {
            return Err(error("XY plane is behind the camera"));
        }
        Ok(serde_json::json!((origin + direction * distance).to_array()).to_string())
    }
    pub fn pan(&mut self, dx: f32, dy: f32) -> Result<(), RenderError> {
        finite_pair(dx, dy)?;
        self.camera
            .pan(dx.clamp(-2., 2.), dy.clamp(-2., 2.), self.aspect());
        self.camera.target = self
            .camera
            .target
            .clamp(Vec3::splat(-100_000.), Vec3::splat(100_000.));
        self.update_camera();
        Ok(())
    }
    pub fn zoom(&mut self, delta: f32) -> Result<(), RenderError> {
        if !delta.is_finite() {
            return Err(error("Zoom delta must be finite"));
        }
        let factor = delta.clamp(-2., 2.).exp();
        self.camera.distance = (self.camera.distance * factor).clamp(0.1, 1800.);
        self.camera.ortho_height = (self.camera.ortho_height * factor).clamp(0.1, 4000.);
        self.update_camera();
        Ok(())
    }
    pub fn frame_bounds(&mut self, min_json: &str, max_json: &str) -> Result<(), RenderError> {
        let min = parse_vector(min_json)?;
        let max = parse_vector(max_json)?;
        if min.cmpgt(max).any() {
            return Err(error("Bounds minimum exceeds maximum"));
        }
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
        Ok(())
    }
    pub fn frame_scene(
        &mut self,
        entities: &[RenderEntity],
        follow_camera: Option<engine_features::FollowCameraView>,
    ) {
        if self.set_scene_camera(entities, follow_camera) {
            return;
        }
        if entities
            .iter()
            .any(|e| e.active && (e.sprite.is_some() || e.tilemap.is_some()))
            && !entities.iter().any(|e| {
                e.active
                    && (e.mesh_id.is_some()
                        || e.procedural_mesh.is_some()
                        || ["box", "sphere", "capsule", "cylinder", "ring"]
                            .contains(&e.kind.as_str()))
            })
        {
            self.camera.perspective = false;
            self.camera.flat_2d = true;
            self.camera.yaw = 0.;
            self.camera.pitch = 0.;
        } else if self.camera.flat_2d {
            self.camera = Camera::default();
        }
        let (min, max) = self.scene_bounds(entities);
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
    }
    /// Follow an already sampled camera without observing authoritative world state.
    pub fn set_scene_camera(
        &mut self,
        entities: &[RenderEntity],
        follow_camera: Option<engine_features::FollowCameraView>,
    ) -> bool {
        if let Ok(config) = self.selected_render_config(entities)
            && let Ok(key) = self.scene_allocation_key(&config, entities)
        {
            let mut cache = self.render_cache.borrow_mut();
            if cache.prepared.iter().any(|prepared| prepared.key == key) {
                if *cache.presentation_config != *config {
                    cache.presentation_config = config.to_rc();
                }
                self.active_view_size =
                    post::resolved(&config, [self.config.width, self.config.height]).internal;
            }
        }
        if let Some(view) = follow_camera {
            self.apply_follow_view(view);
            true
        } else {
            self.apply_scene_camera(entities)
        }
    }

    /// The host resolves hierarchy membership; the renderer receives presentation only.
    pub fn frame_entity(&mut self, entity: &RenderEntity, descendants: &[RenderEntity]) -> bool {
        let (min, max) = if descendants.iter().any(|e| self.bounds(e).is_some()) {
            self.scene_bounds(descendants)
        } else {
            let position = Vec3::from_array(entity.translation);
            (position - Vec3::ONE, position + Vec3::ONE)
        };
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
        true
    }
    /// Tight world-space mesh bounds for the current deformed pose. Read-only; no ticking.
    pub fn entity_bounds_json(
        &self,
        entities: &[RenderEntity],
        id: &str,
    ) -> Result<String, RenderError> {
        let entities = self.snapped_for_queries(entities);
        let entity = entities
            .iter()
            .find(|e| e.id == id)
            .ok_or_else(|| error("Unknown entity"))?;
        let has_vertex = entity.surface.as_ref().is_some_and(|surface| {
            self.programs
                .borrow()
                .programs
                .get(&surface.program)
                .is_some_and(|p| p.source.vertex.is_some())
        });
        let bounds = if has_vertex {
            let (min, max) = self
                .bounds(entity)
                .ok_or_else(|| error("No vertex program bounds"))?;
            let matrix = entity_matrix(entity);
            skin::bounds(
                corners(min, max)
                    .into_iter()
                    .map(|p| matrix.transform_point3(p)),
            )
        } else if let Some(source) = &entity.procedural_mesh {
            source.validate().map_err(error)?;
            let matrix = entity_matrix(entity);
            skin::bounds(
                source
                    .vertices
                    .iter()
                    .map(|v| matrix.transform_point3(Vec3::from_array(v.position))),
            )
        } else if entity.mesh_id.is_some() {
            self.mesh_bounds(entity).map_err(error)?
        } else if let Some((min, max)) = self.bounds(entity) {
            let matrix = entity_matrix(entity);
            skin::bounds(
                corners(min, max)
                    .into_iter()
                    .map(|p| matrix.transform_point3(p)),
            )
        } else {
            return Ok("null".into());
        };
        Ok(bounds
            .map(|(min, max)| {
                serde_json::json!({
                    "min": min.to_array(),
                    "max": max.to_array(),
                    "space": "world",
                    "deformed": entity.skin.is_some()
                        || entity.sprite_skin.is_some()
                        || entity.morph_weights.is_some()
                })
            })
            .unwrap_or(serde_json::Value::Null)
            .to_string())
    }
    /// Read-only camera ray for a normalized viewport coordinate. Hosts sample
    /// it at their input boundary; replay retains the resulting device observation.
    pub fn pointer_ray(
        &self,
        nx: f32,
        ny: f32,
    ) -> Result<Option<engine_features::PointerRay>, RenderError> {
        finite_pair(nx, ny)?;
        if !(0. ..1.).contains(&nx) || !(0. ..1.).contains(&ny) {
            return Ok(None);
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return Ok(None);
        };
        let (origin, direction) = self.effective_camera().ray(self.aspect(), nx, ny);
        let ray = engine_features::PointerRay {
            origin: origin.to_array(),
            direction: direction.to_array(),
        };
        ray.validate().map_err(error)?;
        Ok(Some(ray))
    }
    pub fn ground_point(&self, nx: f32, ny: f32, plane_y: f32) -> Result<String, RenderError> {
        finite_pair(nx, ny)?;
        if !plane_y.is_finite() {
            return Err(error("Ground plane must be finite"));
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return Ok("null".into());
        };
        let (origin, direction) = self.effective_camera().ray(self.aspect(), nx, ny);
        if direction.y.abs() < 1e-6 {
            return Ok("null".into());
        }
        let distance = (plane_y - origin.y) / direction.y;
        if distance < 0.0 {
            return Ok("null".into());
        }
        Ok(serde_json::json!((origin + direction * distance).to_array()).to_string())
    }
    /// Canvas coordinates are normalized [0,1], origin top left. Equal-distance ties sort by entity ID.
    pub fn pick(&self, entities: &[RenderEntity], nx: f32, ny: f32) -> String {
        if !nx.is_finite() || !ny.is_finite() {
            return String::new();
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return String::new();
        };
        let (origin, direction) = self.effective_camera().ray(self.aspect(), nx, ny);
        // Picking sees the geometry the primary view draws, pixel snap included.
        let entities = self.snapped_for_queries(entities);
        self.pick_ray(&entities, origin, direction, self.raster_observer_camera())
    }
    /// Normalized top-left coordinates within a named view, independently of
    /// its optional screen overlay. Producer filtering and LOD match that view.
    pub fn pick_view(
        &self,
        entities: &[RenderEntity],
        name: &str,
        nx: f32,
        ny: f32,
    ) -> Result<String, RenderError> {
        if !nx.is_finite() || !ny.is_finite() {
            return Err(error("View coordinates must be finite"));
        }
        let config = self.selected_render_config(entities)?;
        let view = config
            .views
            .iter()
            .find(|v| v.id == name)
            .ok_or_else(|| error("Unknown named view"))?;
        if !self.render_pipeline_ready(entities) {
            return Err(error("Named view pipeline is not admitted"));
        }
        if !(0.0..1.0).contains(&nx) || !(0.0..1.0).contains(&ny) {
            return Ok(String::new());
        }
        let camera =
            Camera::parse(&serde_json::to_string(&view.camera).map_err(error)?).map_err(error)?;
        let (origin, direction) = camera.ray(view.size[0] as f32 / view.size[1] as f32, nx, ny);
        let source: Vec<_> = entities
            .iter()
            .filter(|e| e.view_texture.is_none())
            .cloned()
            .collect();
        Ok(self.pick_ray(&source, origin, direction, camera))
    }
    fn pick_ray(
        &self,
        entities: &[RenderEntity],
        origin: Vec3,
        direction: Vec3,
        camera: Camera,
    ) -> String {
        if entities
            .iter()
            .any(|e| e.active && (e.sprite.is_some() || e.tilemap.is_some()))
            && let Ok(quads) = sprites::quads(entities)
            && let Some(id) = sprites::pick(&quads, origin, direction)
        {
            return id.to_owned();
        }
        let eye = camera.eye();
        let mut best: (f32, &str) = (f32::INFINITY, "");
        for authored in entities {
            let selected_owned;
            let entity = if authored.mesh_lod.is_some() {
                let mut selected = self.mesh_level_selection_at(authored, camera);
                let idx = if selected.len() == 2 && selected[0].1 >= 0.5 {
                    1
                } else {
                    0
                };
                selected_owned = selected.swap_remove(idx).0;
                &selected_owned
            } else {
                authored
            };
            if !entity.active {
                continue;
            }
            let world = entity_matrix(entity);
            if !entity
                .lod
                .as_ref()
                .is_none_or(|lod| lod.visible_at(eye.distance(world.transform_point3(Vec3::ZERO))))
            {
                continue;
            }
            let inverse = world.inverse();
            let o = inverse.transform_point3(origin);
            let d = inverse.transform_vector3(direction);
            let distance = if entity.instance_set.is_some() || entity.instance_burst.is_some() {
                self.pick_instance_geometry(entity, origin, direction)
            } else if let Some(asset_id) = &entity.mesh_id {
                self.assets.get(asset_id).and_then(|asset| {
                    let palette = skin::palette(entity, &asset.nodes, &asset.skins).ok()?;
                    asset
                        .parts
                        .iter()
                        .filter(|part| {
                            entity
                                .mesh_node
                                .is_none_or(|node| part.node == Some(node as usize))
                        })
                        .filter_map(|part| {
                            let model = self.part_model(entity, part);
                            if palette.is_none() && part.morph_targets.is_empty() {
                                if entity
                                    .morph_weights
                                    .as_deref()
                                    .is_some_and(|w| !w.weights.is_empty())
                                {
                                    return None;
                                }
                                let inv_part = model.inverse();
                                if inv_part.is_finite() {
                                    let lo = inv_part.transform_point3(origin);
                                    let ld = inv_part.transform_vector3(direction);
                                    ray_bounds(lo, ld, part.local_bounds.0, part.local_bounds.1)?;
                                    return part
                                        .triangles
                                        .as_chunks::<3>()
                                        .0
                                        .iter()
                                        .filter_map(|t| {
                                            skin::ray_triangle(
                                                lo,
                                                ld,
                                                Vec3::from_array(part.position(t[0] as usize)),
                                                Vec3::from_array(part.position(t[1] as usize)),
                                                Vec3::from_array(part.position(t[2] as usize)),
                                            )
                                        })
                                        .min_by(f32::total_cmp);
                                }
                                let points = if !part.cpu_positions.is_empty() {
                                    skin::static_positions(&part.cpu_positions, model).ok()?
                                } else {
                                    skin::positions(&part.cpu_vertices, None, model).ok()?
                                };
                                let (min, max) = skin::bounds(points.iter().copied())?;
                                ray_bounds(origin, direction, min, max)?;
                                return part
                                    .triangles
                                    .as_chunks::<3>()
                                    .0
                                    .iter()
                                    .filter_map(|t| {
                                        skin::ray_triangle(
                                            origin,
                                            direction,
                                            points[t[0] as usize],
                                            points[t[1] as usize],
                                            points[t[2] as usize],
                                        )
                                    })
                                    .min_by(f32::total_cmp);
                            }
                            let sampled = morph::vertices(
                                &part.cpu_vertices,
                                &part.morph_targets,
                                &part.morph_weights,
                                entity.morph_weights.as_deref(),
                            )
                            .ok()?;
                            if palette.is_none() && matches!(sampled, std::borrow::Cow::Borrowed(_))
                            {
                                let inv_part = model.inverse();
                                if inv_part.is_finite() {
                                    let lo = inv_part.transform_point3(origin);
                                    let ld = inv_part.transform_vector3(direction);
                                    ray_bounds(lo, ld, part.local_bounds.0, part.local_bounds.1)?;
                                    return part
                                        .triangles
                                        .as_chunks::<3>()
                                        .0
                                        .iter()
                                        .filter_map(|t| {
                                            skin::ray_triangle(
                                                lo,
                                                ld,
                                                Vec3::from_array(part.position(t[0] as usize)),
                                                Vec3::from_array(part.position(t[1] as usize)),
                                                Vec3::from_array(part.position(t[2] as usize)),
                                            )
                                        })
                                        .min_by(f32::total_cmp);
                                }
                            }
                            let points =
                                skin::positions(&sampled, palette.as_deref(), model).ok()?;
                            let (min, max) = skin::bounds(points.iter().copied())?;
                            ray_bounds(origin, direction, min, max)?;
                            part.triangles
                                .as_chunks::<3>()
                                .0
                                .iter()
                                .filter_map(|t| {
                                    skin::ray_triangle(
                                        origin,
                                        direction,
                                        points[t[0] as usize],
                                        points[t[1] as usize],
                                        points[t[2] as usize],
                                    )
                                })
                                .min_by(f32::total_cmp)
                        })
                        .min_by(f32::total_cmp)
                })
            } else if let Some(source) = &entity.procedural_mesh {
                source.validate().ok().and_then(|()| {
                    source
                        .indices
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .filter_map(|t| {
                            skin::ray_triangle(
                                o,
                                d,
                                Vec3::from_array(source.vertices[t[0] as usize].position),
                                Vec3::from_array(source.vertices[t[1] as usize].position),
                                Vec3::from_array(source.vertices[t[2] as usize].position),
                            )
                        })
                        .min_by(f32::total_cmp)
                })
            } else if let Some(source) = &entity.terrain {
                // Picking can precede first draw: generate the same selected tier
                // on CPU rather than falling back to a box or stale cached mesh.
                let distance = eye.distance(world.transform_point3(Vec3::ZERO));
                source.sampled_mesh(distance).ok().and_then(|mesh| {
                    mesh.indices
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .filter_map(|t| {
                            skin::ray_triangle(
                                o,
                                d,
                                Vec3::from_array(mesh.vertices[t[0] as usize].position),
                                Vec3::from_array(mesh.vertices[t[1] as usize].position),
                                Vec3::from_array(mesh.vertices[t[2] as usize].position),
                            )
                        })
                        .min_by(f32::total_cmp)
                })
            } else if let Some(kind) = CurvedKind::parse(&entity.kind) {
                let geometry = &self.curved[kind as usize];
                geometry
                    .triangles
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .filter_map(|t| {
                        skin::ray_triangle(
                            o,
                            d,
                            Vec3::from_array(geometry.position(t[0] as usize)),
                            Vec3::from_array(geometry.position(t[1] as usize)),
                            Vec3::from_array(geometry.position(t[2] as usize)),
                        )
                    })
                    .min_by(f32::total_cmp)
            } else if entity.kind == "sphere" {
                ray_sphere(o, d)
            } else if entity.kind == "box" {
                ray_bounds(o, d, Vec3::splat(-0.5), Vec3::splat(0.5))
            } else {
                None
            };
            if let Some(distance) = distance
                && (distance < best.0 || (distance == best.0 && authored.id.as_str() < best.1))
            {
                best = (distance, authored.id.as_str());
            }
        }
        best.1.to_owned()
    }
    pub fn gizmo_hit(&self, entities: &[RenderEntity], nx: f32, ny: f32) -> String {
        if !self.gizmos || !nx.is_finite() || !ny.is_finite() {
            return String::new();
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return String::new();
        };
        let Some(entity) = entities.iter().find(|e| e.id == self.selected) else {
            return String::new();
        };
        let origin = Vec3::from_array(entity.translation);
        let scale = self.gizmo_scale(origin);
        let pointer = Vec2::new(nx, ny);
        let mut best = (0.018, String::new());
        for (name, axis) in [("x", Vec3::X), ("y", Vec3::Y), ("z", Vec3::Z)] {
            let Some(a) = self.project(origin + axis * scale * 0.16) else {
                continue;
            };
            let Some(b) = self.project(origin + axis * scale) else {
                continue;
            };
            let delta = b - a;
            let t = ((pointer - a).dot(delta) / delta.length_squared().max(1e-10)).clamp(0., 1.);
            let distance = ((pointer - (a + delta * t)) * Vec2::new(self.aspect(), 1.0)).length();
            if distance < best.0 {
                best = (distance, name.into());
            }
        }
        best.1
    }
    /// World-space axis translation from two normalized canvas points; caller owns scene transactions/snapping.
    pub fn axis_drag(
        &self,
        entities: &[RenderEntity],
        axis: &str,
        start_x: f32,
        start_y: f32,
        end_x: f32,
        end_y: f32,
    ) -> Result<String, RenderError> {
        finite_pair(start_x, start_y)?;
        finite_pair(end_x, end_y)?;
        let [start_x, start_y] = self
            .primary_coordinate(start_x, start_y)
            .ok_or_else(|| error("Drag starts outside the world viewport"))?;
        let [end_x, end_y] = self
            .primary_coordinate(end_x, end_y)
            .ok_or_else(|| error("Drag ends outside the world viewport"))?;
        let axis = match axis {
            "x" => Vec3::X,
            "y" => Vec3::Y,
            "z" => Vec3::Z,
            _ => return Err(error("Gizmo axis must be x, y, or z")),
        };
        let entity = entities
            .iter()
            .find(|e| e.id == self.selected)
            .ok_or_else(|| error("No selected entity"))?;
        let origin = Vec3::from_array(entity.translation);
        let measure = |nx, ny| {
            let (ro, rd) = self.effective_camera().ray(self.aspect(), nx, ny);
            let b = axis.dot(rd);
            let denom = 1. - b * b;
            if denom < 0.0001 {
                None
            } else {
                let diff = ro - origin;
                Some((axis.dot(diff) - b * rd.dot(diff)) / denom)
            }
        };
        let distance = match (measure(start_x, start_y), measure(end_x, end_y)) {
            (Some(a), Some(b)) => b - a,
            _ => 0.,
        };
        Ok(serde_json::json!((axis * distance.clamp(-100_000., 100_000.)).to_array()).to_string())
    }
    /// Physical surface pixels and the admitted primary world's presentation rectangle.
    /// UI continues to use the entire surface independently of this mapping.
    pub fn viewport_mapping_json(&self) -> String {
        let mut value =
            serde_json::to_value(self.primary_resolution()).expect("resolution serializes");
        value["surface"] = serde_json::json!([self.config.width, self.config.height]);
        value["crop_offset_internal"] = serde_json::json!(self.primary_compensation());
        value["camera_snap"] =
            serde_json::to_value(self.camera_snap().1).expect("camera snap serializes");
        if let Some((_, fit)) = self.pixel_state() {
            // Additive: the resolution fields above keep their meaning. `internal` is
            // the visible image and `origin` its top-left surface pixel, floored; a
            // sharp-bilinear fit's exact origin is (surface - internal * scale) / 2. A
            // tap maps to internal texels (surface - exact origin) / scale +
            // crop_offset_internal, plus `overscan` for target texels.
            value["pixel"] = serde_json::json!({
                "k": fit.k, "internal": fit.internal, "overscan": fit.overscan,
                "origin": fit.origin, "residual": self.pixel_snap().1.residual,
                "fit": fit.fit.as_str(), "scale": fit.scale, "snap": self.pixel_snap().1.state,
            });
        }
        value.to_string()
    }
    /// The authored pixel block and this surface's fit; None outside pixel mode.
    pub(super) fn pixel_state(&self) -> Option<(engine_model::PixelSettings, pixel::PixelFit)> {
        let cache = self.render_cache.borrow();
        let settings = cache.presentation_config.pixel.as_ref()?;
        let fit = pixel::fit([self.config.width, self.config.height], settings);
        Some((settings.clone(), fit))
    }
    /// The primary camera as the pixel compose displays it: the target-sized
    /// projection snapped to the pixel lattice. Public queries read the live camera;
    /// during a draw the projection height is already the target's.
    pub(super) fn pixel_snap(&self) -> (Camera, camera_snap::PixelSnap) {
        let Some((settings, fit)) = self.pixel_state() else {
            return (
                self.camera,
                camera_snap::PixelSnap {
                    state: "off",
                    residual: [0.; 2],
                },
            );
        };
        let mut camera = self.camera;
        if self.snapping_primary && !camera.perspective {
            camera.ortho_height = (fit.target()[1] as f64 * settings.pixel_world_size) as f32;
        }
        let enabled = self.snapping_primary && settings.snap_camera;
        camera_snap::resolve_pixel(&camera, settings.pixel_world_size, enabled)
    }
    fn camera_snap(&self) -> (Camera, camera_snap::Receipt) {
        if let Some((settings, _)) = self.pixel_state() {
            let (effective, snap) = self.pixel_snap();
            let receipt = camera_snap::Receipt::pixel(
                &self.camera,
                &effective,
                &snap,
                settings.pixel_world_size,
            );
            return (effective, receipt);
        }
        let cache = self.render_cache.borrow();
        let settings = cache.presentation_config.resolution.as_ref();
        let enabled = self.snapping_primary && settings.is_some_and(|r| r.snap_camera);
        let compensate = self.snapping_primary && settings.is_some_and(|r| r.subpixel_compensation);
        let height = post::resolved(
            &cache.presentation_config,
            [self.config.width, self.config.height],
        )
        .internal[1];
        camera_snap::resolve_presentation(&self.camera, height, enabled, compensate)
    }
    pub(super) fn primary_compensation(&self) -> [f32; 2] {
        if let Some((settings, _)) = self.pixel_state() {
            return if settings.subpixel_compensation {
                self.pixel_snap().1.compose_offset()
            } else {
                [0.; 2]
            };
        }
        let cache = self.render_cache.borrow();
        let enabled = cache
            .presentation_config
            .resolution
            .as_ref()
            .is_some_and(|r| r.snap_camera && r.subpixel_compensation);
        let height = post::resolved(
            &cache.presentation_config,
            [self.config.width, self.config.height],
        )
        .internal[1];
        camera_snap::compensation(&self.camera, height, enabled)
    }
    /// Geometry selection observes the raster camera even when compensated input
    /// rays use the source camera. This keeps LOD thresholds stable at picking.
    pub(super) fn raster_observer_camera(&self) -> Camera {
        if self.drawing_views {
            return self.render_camera;
        }
        if self.pixel_state().is_some() {
            return self.pixel_snap().0;
        }
        let enabled = self
            .render_cache
            .borrow()
            .presentation_config
            .resolution
            .as_ref()
            .is_some_and(|r| r.snap_camera);
        if !enabled || self.camera.perspective {
            return self.camera;
        }
        self.camera_snap().0
    }
    pub(super) fn effective_camera(&self) -> Camera {
        // During draws update_camera derives once for each view. Public queries
        // derive live so synchronous policy admission cannot leave stale input.
        if self.drawing_views {
            return self.render_camera;
        }
        // Pixel compose displays the snapped raster shifted by the compensation, and
        // `primary_coordinate` carries that shift, so rays use the raster camera.
        if self.pixel_state().is_some() {
            return self.pixel_snap().0;
        }
        let enabled = self.snapping_primary
            && self
                .render_cache
                .borrow()
                .presentation_config
                .resolution
                .as_ref()
                .is_some_and(|r| r.snap_camera);
        let compensated = self
            .render_cache
            .borrow()
            .presentation_config
            .resolution
            .as_ref()
            .is_some_and(|r| r.subpixel_compensation);
        if !enabled || self.camera.perspective || compensated {
            return self.camera;
        }
        camera_snap::resolve(&self.camera, self.primary_resolution().internal[1], true).0
    }
    pub(super) fn can_apply_dynamic_resolution(
        &self,
        config: &engine_model::RenderPipeline,
    ) -> bool {
        if !self.dynamic_resolution.is_enabled() || config.pixel.is_some() {
            return false;
        }
        if let Some(res) = &config.resolution
            && (res.size.is_some() || res.fit == engine_model::ResolutionFit::Integer)
        {
            return false;
        }
        true
    }
    pub(super) fn apply_dynamic_resolution(
        &self,
        config: &engine_model::RenderPipeline,
        mut resolved: engine_model::ResolvedResolution,
    ) -> engine_model::ResolvedResolution {
        if self.can_apply_dynamic_resolution(config) {
            let scale = f64::from(self.dynamic_resolution.scale());
            if (scale - 1.0).abs() > f64::EPSILON {
                let max_w = resolved.target[0]
                    .saturating_sub(resolved.overscan.saturating_mul(2))
                    .max(1);
                let max_h = resolved.target[1]
                    .saturating_sub(resolved.overscan.saturating_mul(2))
                    .max(1);
                resolved.internal = [
                    ((f64::from(resolved.internal[0]) * scale).round() as u32).clamp(1, max_w),
                    ((f64::from(resolved.internal[1]) * scale).round() as u32).clamp(1, max_h),
                ];
            }
        }
        resolved
    }
    fn is_dynamic_resolution_scaled(&self) -> bool {
        let cache = self.render_cache.borrow();
        self.can_apply_dynamic_resolution(&cache.presentation_config)
            && (f64::from(self.dynamic_resolution.scale()) - 1.0).abs() > f64::EPSILON
    }
    pub(super) fn primary_resolution(&self) -> engine_model::ResolvedResolution {
        if let Some((settings, fit)) = self.pixel_state() {
            return fit.resolved([self.config.width, self.config.height], &settings);
        }
        let cache = self.render_cache.borrow();
        let resolved = post::resolved(
            &cache.presentation_config,
            [self.config.width, self.config.height],
        );
        self.apply_dynamic_resolution(&cache.presentation_config, resolved)
    }
    // Canvas input includes letterbox bars. Those pixels never address world geometry.
    fn primary_coordinate(&self, nx: f32, ny: f32) -> Option<[f32; 2]> {
        // Pixel mode answers in the primary target's frame (see `effective_camera`).
        if let Some((_, fit)) = self.pixel_state() {
            return fit.target_coordinate(
                [self.config.width, self.config.height],
                [nx, ny],
                self.primary_compensation(),
            );
        }
        post::primary_coordinate(
            [self.config.width, self.config.height],
            self.primary_resolution().viewport,
            [nx, ny],
        )
    }
    pub(super) fn aspect(&self) -> f32 {
        let size = if self.drawing_views {
            if self.snapping_primary
                && (self.camera.perspective || self.is_dynamic_resolution_scaled())
                && self
                    .render_cache
                    .borrow()
                    .presentation_config
                    .pixel
                    .is_none()
            {
                self.primary_resolution().internal
            } else {
                self.active_view_size
            }
        } else if self.pixel_state().is_some() {
            self.primary_resolution().target
        } else {
            self.primary_resolution().internal
        };
        size[0] as f32 / size[1] as f32
    }
    pub(super) fn world_viewport(&self, size: [u32; 2]) -> [f32; 4] {
        if self.snapping_primary
            && (self.camera.perspective || self.is_dynamic_resolution_scaled())
            && self
                .render_cache
                .borrow()
                .presentation_config
                .pixel
                .is_none()
        {
            let resolved = self.primary_resolution();
            let guard = resolved.overscan as f32;
            [
                guard,
                guard,
                resolved.internal[0] as f32,
                resolved.internal[1] as f32,
            ]
        } else {
            [0., 0., size[0] as f32, size[1] as f32]
        }
    }
    pub(super) fn set_world_viewport(&self, pass: &mut wgpu::RenderPass<'_>, size: [u32; 2]) {
        let [x, y, w, h] = self.world_viewport(size);
        if x != 0. || y != 0. || w != size[0] as f32 || h != size[1] as f32 {
            pass.set_viewport(x, y, w, h, 0., 1.);
        }
    }
    pub(super) fn soft_depth_projection(&self, size: [u32; 2]) -> Mat4 {
        let [x, y, w, h] = self.world_viewport(size);
        if x == 0. && y == 0. && w == size[0] as f32 && h == size[1] as f32 {
            self.view_projection
        } else {
            let tx = (2.0 * x + w) / size[0] as f32 - 1.0;
            let ty = 1.0 - (2.0 * y + h) / size[1] as f32;
            Mat4::from_translation(Vec3::new(tx, ty, 0.0))
                * Mat4::from_scale(Vec3::new(w / size[0] as f32, h / size[1] as f32, 1.))
                * self.view_projection
        }
    }
    pub(super) fn update_camera(&mut self) {
        let bits = camera_bits(&self.camera);
        if bits != self.last_camera_bits {
            self.last_camera_bits = bits;
            self.camera_revision = self.camera_revision.saturating_add(1);
        }
        self.render_camera = self.camera_snap().0;
        if self.drawing_views && self.snapping_primary && !self.camera.perspective {
            let resolved = self.primary_resolution();
            // Pixel mode sets the overscanned projection height itself.
            if resolved.overscan > 0 && self.pixel_state().is_none() {
                self.render_camera = camera_snap::padded_camera(
                    self.render_camera,
                    resolved.internal,
                    resolved.target,
                );
            }
        }
        self.view_projection = self.render_camera.matrix(self.aspect());
    }
    fn project(&self, point: Vec3) -> Option<Vec2> {
        // Admission may change the primary aspect before another frame updates
        // GPU uniforms. CPU gizmo hit tests must observe the admitted mapping.
        let p = self.effective_camera().matrix(self.aspect()) * point.extend(1.0);
        if p.w <= 0.0 {
            return None;
        }
        let ndc = p.truncate() / p.w;
        Some(Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5))
    }
    fn gizmo_scale(&self, origin: Vec3) -> f32 {
        if self.camera.perspective {
            (self.effective_camera().eye().distance(origin) * 0.13).max(0.05)
        } else {
            self.pixel_snap().0.ortho_height * 0.14
        }
    }
    fn bounds(&self, entity: &RenderEntity) -> Option<(Vec3, Vec3)> {
        let (min, max) = self.undeformed_bounds(entity)?;
        let radius = entity
            .surface
            .as_ref()
            .and_then(|surface| {
                self.programs
                    .borrow()
                    .programs
                    .get(&surface.program)
                    .and_then(|p| p.source.vertex.as_ref().map(|v| v.max_displacement))
            })
            .unwrap_or(0.);
        // The shader deforms in each part's coordinates. Enclose its displacement
        // sphere after the authored source transform, including nonuniform scale.
        let factor = entity
            .mesh_id
            .as_ref()
            .and_then(|id| self.assets.get(id))
            .filter(|_| entity.mesh_node.is_none())
            .map_or(Vec3::ONE, |asset| {
                asset.parts.iter().fold(Vec3::ONE, |factor, part| {
                    let m = part.source_world;
                    factor.max(
                        m.x_axis.truncate().abs()
                            + m.y_axis.truncate().abs()
                            + m.z_axis.truncate().abs(),
                    )
                })
            });
        let extent = factor * radius;
        Some((min - extent, max + extent))
    }
    fn undeformed_bounds(&self, entity: &RenderEntity) -> Option<(Vec3, Vec3)> {
        if entity.instance_set.is_some() {
            return self.instance_set_local_bounds(entity);
        }
        if entity.instance_burst.is_some() {
            return self.burst_local_bounds(entity);
        }
        if let Some(source) = &entity.procedural_mesh {
            source.validate().ok()?;
            let (lo, hi) = source.bounds();
            return Some((Vec3::from_array(lo), Vec3::from_array(hi)));
        }
        if let Some(t) = &entity.terrain {
            let (lo, hi) = t.bounds();
            return Some((Vec3::from_array(lo), Vec3::from_array(hi)));
        }

        if let Some(bounds) = sprites::local_bounds(entity) {
            return Some(bounds);
        }
        if let Some(id) = &entity.mesh_id {
            let asset = self.assets.get(id)?;
            if entity.skin.is_some()
                || entity.morph_weights.is_some()
                || asset
                    .parts
                    .iter()
                    .any(|part| !part.morph_targets.is_empty())
            {
                let inverse = entity_matrix(entity).inverse();
                self.mesh_bounds_transformed(entity, Some(inverse)).ok()?
            } else if let Some(node) = entity.mesh_node {
                skin::bounds(
                    asset
                        .parts
                        .iter()
                        .filter(|p| p.node == Some(node as usize))
                        .flat_map(|p| corners(p.local_bounds.0, p.local_bounds.1)),
                )
            } else {
                Some((asset.min, asset.max))
            }
        } else if let Some(kind) = CurvedKind::parse(&entity.kind) {
            Some(self.curved[kind as usize].local_bounds)
        } else if ["box", "sphere"].contains(&entity.kind.as_str()) {
            Some((Vec3::splat(-0.5), Vec3::splat(0.5)))
        } else {
            None
        }
    }
    fn apply_follow_view(&mut self, view: engine_features::FollowCameraView) {
        self.camera = Camera {
            target: Vec3::from_array(view.target),
            yaw: view.yaw,
            pitch: view.pitch,
            distance: view.distance,
            perspective: view.projection == engine_features::FollowCameraProjection::Perspective,
            flat_2d: false,
            ortho_height: view.ortho_height,
            fov_y: view.fov_y,
            near: view.near,
            far: view.far,
        };
        self.update_camera();
    }
    fn apply_scene_camera(&mut self, entities: &[RenderEntity]) -> bool {
        let Some(entity) = entities.iter().find(|e| e.active && e.camera2d.is_some()) else {
            return false;
        };
        let settings = entity.camera2d.as_ref().unwrap();
        let resolved = self.primary_resolution();
        let logical = self.logical_viewport();
        let viewport = [
            logical[0] * resolved.viewport[2] as f32 / self.config.width as f32,
            logical[1] * resolved.viewport[3] as f32 / self.config.height as f32,
        ];
        self.camera = Camera::authored_2d(
            entity_matrix(entity).transform_point3(Vec3::ZERO)
                + Vec3::new(settings.offset[0], settings.offset[1], 0.),
            settings.height,
            settings.minimum_width,
            settings.viewport_insets,
            viewport,
            self.aspect(),
        );
        self.update_camera();
        true
    }
    pub(super) fn geometry_visible(&self, entity: &RenderEntity) -> bool {
        entity.lod.as_ref().is_none_or(|lod| {
            lod.visible_at(
                self.raster_observer_camera()
                    .eye()
                    .distance(entity_matrix(entity).transform_point3(Vec3::ZERO)),
            )
        })
    }
    pub(super) fn part_model(&self, entity: &RenderEntity, part: &Mesh) -> Mat4 {
        if entity.mesh_node.is_some() {
            entity_matrix(entity)
        } else {
            entity_matrix(entity) * part.source_world
        }
    }
    fn mesh_bounds(&self, entity: &RenderEntity) -> Result<Option<(Vec3, Vec3)>, String> {
        self.mesh_bounds_transformed(entity, None)
    }
    fn mesh_bounds_transformed(
        &self,
        entity: &RenderEntity,
        post: Option<Mat4>,
    ) -> Result<Option<(Vec3, Vec3)>, String> {
        let asset = self
            .assets
            .get(entity.mesh_id.as_deref().ok_or("Entity is not a mesh")?)
            .ok_or("Mesh is not loaded")?;
        let palette = skin::palette(entity, &asset.nodes, &asset.skins)?;
        let mut vertices = 0usize;
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for part in asset.parts.iter().filter(|p| {
            entity
                .mesh_node
                .is_none_or(|node| p.node == Some(node as usize))
        }) {
            let part_verts = part.vertex_count();
            if vertices + part_verts > skin::MAX_DEFORMED_VERTICES {
                return Err("Deformed vertex budget exceeded".into());
            }
            vertices += part_verts;
            let model = self.part_model(entity, part);
            let transform = match post {
                Some(post) => post * model,
                None => model,
            };
            let bounds = if palette.is_none() && part.morph_targets.is_empty() {
                morph::resolve_weights(
                    &part.morph_targets,
                    &part.morph_weights,
                    entity.morph_weights.as_deref(),
                )?;
                if !part.cpu_positions.is_empty() {
                    skin::static_positions_bounds(&part.cpu_positions, transform)?
                } else {
                    skin::positions_bounds(&part.cpu_vertices, None, transform)?
                }
            } else {
                skin::positions_bounds(
                    &morph::vertices(
                        &part.cpu_vertices,
                        &part.morph_targets,
                        &part.morph_weights,
                        entity.morph_weights.as_deref(),
                    )?,
                    palette.as_deref(),
                    transform,
                )?
            };
            if let Some((lo, hi)) = bounds {
                min = min.min(lo);
                max = max.max(hi);
            }
        }
        Ok(min.is_finite().then_some((min, max)))
    }
    fn scene_bounds(&self, entities: &[RenderEntity]) -> (Vec3, Vec3) {
        self.scene_bounds_iter(entities.iter())
    }
    pub(super) fn scene_bounds_iter<'a>(
        &self,
        entities: impl Iterator<Item = &'a RenderEntity>,
    ) -> (Vec3, Vec3) {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for e in entities.filter(|e| e.active) {
            if e.skin.is_some() {
                if let Ok(Some((lo, hi))) = self.mesh_bounds(e) {
                    min = min.min(lo);
                    max = max.max(hi);
                }
            } else if let Some((lo, hi)) = self.bounds(e) {
                let matrix = entity_matrix(e);
                for point in corners(lo, hi) {
                    let p = matrix.transform_point3(point);
                    min = min.min(p);
                    max = max.max(p);
                }
            }
        }
        if !min.is_finite() {
            (Vec3::splat(-1.), Vec3::splat(1.))
        } else {
            (min, max)
        }
    }
    pub(super) fn fill_editor_lines(
        &self,
        entities: &[RenderEntity],
        exclude_view_textures: bool,
        lines: &mut Vec<LineVertex>,
    ) -> u32 {
        lines.clear();
        if self.grid {
            let height = if self.camera.perspective {
                self.camera.distance
            } else {
                self.camera.ortho_height
            };
            let unit = 10f32.powf((height / 12.).max(0.01).log10().floor());
            let extent = unit * 20.;
            let center = Vec3::new(
                (self.camera.target.x / unit).floor() * unit,
                0.,
                (if self.camera.flat_2d {
                    self.camera.target.y
                } else {
                    self.camera.target.z
                } / unit)
                    .floor()
                    * unit,
            );
            for i in -20..=20 {
                let offset = i as f32 * unit;
                let x = center.x + offset;
                let z = center.z + offset;
                let a = if (x / unit).round() as i32 % 5 == 0 {
                    [0.13, 0.17, 0.22]
                } else {
                    [0.075, 0.10, 0.14]
                };
                let b = if (z / unit).round() as i32 % 5 == 0 {
                    [0.13, 0.17, 0.22]
                } else {
                    [0.075, 0.10, 0.14]
                };
                line(
                    lines,
                    Vec3::new(x, -0.002, center.z - extent),
                    Vec3::new(x, -0.002, center.z + extent),
                    if x.abs() < unit * 0.01 {
                        [0.12, 0.23, 0.38]
                    } else {
                        a
                    },
                );
                line(
                    lines,
                    Vec3::new(center.x - extent, -0.002, z),
                    Vec3::new(center.x + extent, -0.002, z),
                    if z.abs() < unit * 0.01 {
                        [0.38, 0.12, 0.12]
                    } else {
                        b
                    },
                );
            }
        }
        if self.camera.flat_2d {
            for vertex in lines.iter_mut() {
                vertex.position = [vertex.position[0], vertex.position[2], -0.002];
            }
        }
        let grid_count = lines.len() as u32;
        if self.selected.is_empty() {
            return grid_count;
        }
        if let Some(entity) = entities.iter().find(|e| {
            e.id == self.selected
                && e.active
                && !(exclude_view_textures && e.view_texture.is_some())
        }) {
            if let Some((min, max)) = self.bounds(entity) {
                let points = corners(min, max).map(|p| entity_matrix(entity).transform_point3(p));
                for (a, b) in [
                    (0, 1),
                    (0, 2),
                    (0, 4),
                    (1, 3),
                    (1, 5),
                    (2, 3),
                    (2, 6),
                    (3, 7),
                    (4, 5),
                    (4, 6),
                    (5, 7),
                    (6, 7),
                ] {
                    line(lines, points[a], points[b], [1., 0.59, 0.12]);
                }
            }
            if self.gizmos {
                let origin = Vec3::from_array(entity.translation);
                let size = self.gizmo_scale(origin);
                for (axis, color, side) in [
                    (Vec3::X, [1., 0.15, 0.1], Vec3::Y),
                    (Vec3::Y, [0.2, 0.95, 0.3], Vec3::X),
                    (Vec3::Z, [0.2, 0.5, 1.], Vec3::Y),
                ] {
                    let tip = origin + axis * size;
                    line(lines, origin, tip, color);
                    line(
                        lines,
                        tip,
                        tip - axis * size * 0.18 + side * size * 0.07,
                        color,
                    );
                    line(
                        lines,
                        tip,
                        tip - axis * size * 0.18 - side * size * 0.07,
                        color,
                    );
                }
            }
        }
        grid_count
    }
}

pub(super) fn finite_pair(x: f32, y: f32) -> Result<(), RenderError> {
    if !x.is_finite() || !y.is_finite() || x.abs() > 100_000. || y.abs() > 100_000. {
        Err(error("Coordinates must be finite and bounded"))
    } else {
        Ok(())
    }
}
pub(super) fn parse_vector(json: &str) -> Result<Vec3, RenderError> {
    let value = serde_json::from_str(json).map_err(error)?;
    camera::vector(&value).map_err(error)
}

pub(super) fn corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|i| {
        Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        )
    })
}
pub(super) fn line(lines: &mut Vec<LineVertex>, a: Vec3, b: Vec3, color: [f32; 3]) {
    lines.extend([
        LineVertex {
            position: a.to_array(),
            color,
        },
        LineVertex {
            position: b.to_array(),
            color,
        },
    ]);
}
pub(super) fn ray_bounds(o: Vec3, d: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let mut near = 0f32;
    let mut far = f32::INFINITY;
    for axis in 0..3 {
        if d[axis].abs() < 1e-8 {
            if o[axis] < min[axis] || o[axis] > max[axis] {
                return None;
            }
        } else {
            let a = (min[axis] - o[axis]) / d[axis];
            let b = (max[axis] - o[axis]) / d[axis];
            near = near.max(a.min(b));
            far = far.min(a.max(b));
        }
    }
    if far >= near { Some(near) } else { None }
}
pub(super) fn ray_sphere(o: Vec3, d: Vec3) -> Option<f32> {
    let a = d.length_squared();
    let b = o.dot(d);
    let c = o.length_squared() - 0.25;
    let disc = b * b - a * c;
    if disc < 0.0 || a < 1e-12 {
        return None;
    }
    let first = (-b - disc.sqrt()) / a;
    let second = (-b + disc.sqrt()) / a;
    if first >= 0.0 {
        Some(first)
    } else if second >= 0.0 {
        Some(second)
    } else {
        None
    }
}
