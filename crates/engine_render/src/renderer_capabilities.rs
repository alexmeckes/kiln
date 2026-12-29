//! Renderer capability reporting JSON and preview draw entrypoints.
use super::*;

impl SceneRenderer {
    /// Zero-allocation snapshot of the latest frame's draw counts, indirect draws,
    /// culled instances, meshlets drawn, and resolved GPU pass timings.
    pub fn gpu_frame_stats(&self) -> crate::gpu_profiler::GpuFrameStats {
        let indirect_batches = self
            .gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::last_view_gpu_culled_batches);
        let mdi_calls = self
            .gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::last_view_mdi_calls);
        let mdi_coalesced = self
            .gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::last_view_mdi_coalesced_draws);
        let meshlet_tasks = self
            .gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::last_view_meshlet_tasks);
        let meshlet_batches = self
            .gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::last_view_meshlet_batches);

        let indirect_draws = if mdi_calls > 0 {
            mdi_calls.saturating_add(indirect_batches.saturating_sub(mdi_coalesced))
        } else {
            indirect_batches.saturating_add(meshlet_batches)
        };

        let effective_mesh_draws = if mdi_coalesced > mdi_calls {
            (self.mesh_batch_count as u32).saturating_sub(mdi_coalesced - mdi_calls)
        } else {
            self.mesh_batch_count as u32
        };
        let draw_calls = effective_mesh_draws
            .saturating_add(self.sprite_batch_count)
            .saturating_add(self.particle_batch_count as u32)
            .saturating_add(self.trail_batch_count as u32)
            .saturating_add(self.vat_last_draws);

        let culled_instances = self
            .main_culled_instances
            .saturating_add(self.lod_culled as u32)
            .saturating_add(self.sprite_culled_quads)
            .saturating_add(self.culled_particles);

        crate::gpu_profiler::GpuFrameStats {
            draw_calls,
            indirect_draws,
            culled_instances,
            meshlets_drawn: meshlet_tasks,
            pass_timings: self.gpu_profiler.timings(),
        }
    }

    pub fn capabilities_json(&self) -> String {
        const _: () = assert!(engine_model::MAX_DEBUG_SEGMENTS == 4096);
        const _: () = assert!(engine_model::DEBUG_CIRCLE_SEGMENTS == 32);
        const _: () = assert!(engine_assets::MAX_JOINTS == 256);
        const _: () = assert!(skin::MAX_SKIN_BINDINGS == 512);
        const _: () = assert!(skin::MAX_DEFORMED_VERTICES == 2_000_000);
        const _: () = assert!(local_shadows::MAX_FACES == 12);
        const _: () = assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_MESHES == 128);
        const _: () = assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_VERTICES == 65_536);
        const _: () = assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_INDICES == 196_608);
        const _: () =
            assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_SCENE_VERTICES == 262_144);
        const _: () =
            assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_SCENE_INDICES == 786_432);
        const _: () = assert!(engine_model::MAX_TERRAINS == 16);
        const _: () = assert!(engine_model::MAX_TERRAIN_SAMPLES == 266_256);
        const _: () = assert!(lighting::MAX_LIGHTS == 16);
        const _: () = assert!(engine_features::MAX_WORLD_PARTICLES == 8192);
        const _: () = assert!(trails::MAX_EMITTERS == 32);
        const _: () = assert!(trails::MAX_POINTS_PER_EMITTER == 128);
        const _: () = assert!(trails::MAX_POINTS == 4096);
        const _: () = assert!(trails::MAX_VERTICES == 24_384);
        const _: () = assert!(engine_model::MAX_LIGHTS2D == 32);
        const _: () = assert!(engine_model::MAX_OCCLUDERS2D == 32);
        const _: () = assert!(engine_model::MAX_OCCLUDER_EDGES2D == 128);
        const _: () = assert!(outline::MAX_OWNERS == 512);
        const _: () = assert!(engine_model::MAX_2D_QUADS == 65_536);
        const _: () = assert!(
            engine_model::MAX_2D_QUADS + engine_features::MAX_WORLD_PARTICLES as usize == 73_728
        );
        const _: () = assert!(post::MAX_TARGET_BYTES == 268_435_456);
        const _: () = assert!(program_gpu::MAX_PROGRAMS == 32);
        const _: () = assert!(program_gpu::MAX_PROGRAM_BYTES == 524_288);
        #[cfg(not(target_arch = "wasm32"))]
        const _: () = assert!(MAX_CAPTURE_SIDE == 2048 && MAX_CAPTURE_PIXELS == 4_194_304);

        const CAPABILITIES_STATIC_JSON: &str = r#"{
            "debug_draw":{"component":"engine.debug_draw@1","max_segments":4096,"circle_segments":32,"lifetime":"explicit replacement/clear/destruction","picking":false,"depth_test":true},
            "skinning":{"gpu":true,"influences":4,"joints_per_skin":256,"passes":["color","shadow"],"palette":"compact dynamic-offset shared uniform buffer","normal_transform":"inverse-transpose of blended skin linear transform, then mesh inverse-transpose","minimum_absolute_blend_determinant":1e-12,"max_palette_bindings":512,"max_deformed_vertices":2000000,"last_draws":0,"last_vertices":0,"skin_palettes_uploaded":0,"skin_palettes_skipped_unchanged":0,"skin_palettes_skipped_culled":0,"skin_bytes_uploaded":0,"picking":"CPU deformed triangles","bounds":"CPU deformed vertices"},
            "morphs":{"gpu":true,"max_targets":32,"last_vertices":0,"last_uploads":0,"last_upload_bytes":0,"gpu_morph_draws":0,"gpu_morph_textures":0,"gpu_morph_bytes":0,"gpu_weight_upload_bytes":0,"max_deformed_vertices":2000000,"order":"mesh-local morph before skinning","passes":["color","directional_shadow","local_shadow","bounds","picking"],"upload":"immutable per-mesh GPU delta texture with compact dynamic-offset weight uniforms; lazy CPU picking/bounds"},
            "local_shadows":{"supported":true,"max_faces":12,"active_faces":0,"point_faces":6,"spot_faces":1,"rect_faces":4,"rect_samples":4,"atlas_size":0,"face_size":0,"filter":"four-tap comparison PCF; clamped per-face","caster_alpha":"opaque and mask only"},
            "environment_lighting":{"draws":null,"max_probes":8,"diffuse":"nine image-derived SH coefficients","reflection":"16 GGX importance samples with mip filtering","probes":"static sphere selected at owner origin by priority/distance/UUID","lightmaps":"explicit sRGB irradiance replaces diffuse ambient"},
            "effects_expansion":{"decal_input_triangles":0,"receiver_lookup_entity_visits":0,"decal_output_triangles":0,"mesh_particle_triangles":0,"soft_depth":"opaque prepass, view-space metres","decals":"explicit receiver clipping, read-only"},
            "gpu_particles":{"supported":false,"compute":true,"max_emitters":32,"max_particles":65536,"instance_stride":48,"max_output_bytes":3145728,"draws":null,"soft_distance_max":100,"transparency":"legacy owner/slot alpha or shared weighted accumulation; additive after resolve","weighted_triangle_limit":4096,"fallback":"none; WebGL2 explicitly unsupported"},
            "procedural_geometry":{"max_meshes":128,"max_vertices_per_mesh":65536,"max_indices_per_mesh":196608,"max_scene_vertices":262144,"max_scene_indices":786432,"cached_content_count":0,"cached_vertices":0,"cached_indices":0,"cached_gpu_buffer_bytes":0,"bounds":"current component vertices; composed world matrices","picking":"current indexed triangles before or after GPU drawing","cache":"transient content-addressed geometry shared across color and shadow passes"},
            "terrain":{"max_owners":16,"max_samples":266256,"cache_sources":0,"draws":null,"materials":"four weighted PBR layers with optional local XZ/triplanar color textures","lod":"edge-preserving distance tiers and opt-in continuous geometric transitions; holes retain full detail"},
            "mesh_lod":{"draws":null,"transition":"complementary 4x4 screen dithering","picking":"dominant resident representation","streaming":"immutable static GLBs; base mesh remains resident"},
            "mesh_batches":{"instances":0,"draw_batches":0,"lod_culled_entities":0,"sharing":"opaque/masked geometry + material + skin palette; transforms and colors instanced","transparent":"stable depth-sorted primitive draws","picking":"stable entity UUID, same selected LOD"},
            "materials":{"shading":["pbr","unlit","toon"],"unlit":"linear base-color factors and decoded color textures plus emission, followed by fog and shared post; ignores 3D lighting","maps":["base_color_srgb","normal_linear","metallic_roughness_linear_gb","emissive_srgb","occlusion_linear_r"],"uv_sets":[0,1],"uv_transforms":"per-map offset + rotation * (UV * scale)","alpha":["opaque","mask","blend"],"transparent_order":"sorted center depth by default; opt-in weighted OIT with additive effects after resolve","normal_basis":"authored tangent or world/UV derivatives","active_bindings":0,"max_bindings":2048,"active_punctual_lights":0,"max_punctual_lights":16},
            "render_work":{"material_binding_creations":0,"material_buffer_creations":0,"material_binding_reuses":0,"material_uniform_upload_bytes":0,"copied_view_entities":0,"skin_palettes_uploaded":0,"skin_palettes_skipped_unchanged":0,"skin_palettes_skipped_culled":0,"skin_bytes_uploaded":0,"scope":"cumulative renderer-local work; excludes driver allocations and simulation"},
            "particles":{"active_count":0,"culled_count":0,"hidden_count":0,"billboard_batch_count":0,"maximum_particles":8192,"billboard_instance_capacity":0,"billboard_instance_buffer_bytes":0,"shared_xy_instance_capacity":0,"shared_xy_instance_buffer_bytes":0,"clock":"fixed simulation tick; drawing, culling and asset loading never advance it","material":"unlit linear RGBA; optional emitter surface fragment program and sRGB atlas; fixed linear clamp, mip zero","blend":"straight alpha or source-alpha additive with destination alpha preserved","xy_order":"shared sprite layer, world Z, emitter UUID, particle serial","billboard_order":"shared blended-mesh camera depth far-to-near, entity UUID, primitive/particle serial","depth":"billboards test opaque depth and never write depth; XY shares 2D overlay composition","limits":"default center sorting or opt-in weighted OIT for intersecting transparency; no particle shadows or picking"},
            "trails":{"strip_count":0,"point_count":0,"visible_strips":0,"hidden_strips":0,"culled_segments":0,"degenerate_segments":0,"split_joins":0,"vertex_count":0,"draw_count":0,"vertex_capacity":0,"vertex_buffer_bytes":0,"maximum_emitters":32,"maximum_points_per_emitter":128,"maximum_points":4096,"maximum_vertices":24384,"soft_distance_max":100,"soft_depth":"billboard-only; shared opaque depth","maximum_particle_emitters":64,"maximum_histories_per_particle_emitter":256,"maximum_points_per_particle_history":64,"geometry":"shared-edge clamped miter, at most twice local half-width; short corners narrow; butt caps","clock":"immutable completed fixed-tick projection; extrusion never samples history","material":"unlit linear RGBA, whole sRGB texture, linear clamp mip zero; alpha or additive","xy_order":"shared sprite layer, world Z, emitter UUID, primitive kind, point serial","billboard_order":"shared mesh/particle depth far-to-near, UUID, primitive kind, point serial","limits":"view-degenerate segments split; intersecting transparency uses center sorting or opt-in weighted OIT; no lights, shadows or picking"},
            "lighting2d":{"maximum_lights":32,"maximum_occluders":32,"maximum_edges":128,"active_lights":0,"active_occluders":0,"active_edges":0,"shadow_algorithm":"hard XY segment visibility or fixed8-tap source-disc visibility","normal_maps":"linear tangent-space atlas; +Y points against increasing V; explicit height","soft_shadow_taps":8,"receiver_contract":"opted-in sprites and tilemaps; linear base color lit, emission unlit","uniform_bytes":0},
            "outlines":{"supported":true,"maximum_owners":512,"active_owners":0,"pass_count":0,"width_internal_pixels":[1,4],"shape":"outward square/Chebyshev dilation; cross/square kernel under pixel.outlines","strength":"outline.strength draws DstColor x strength on linear light instead of the flat color","crease":"outline.crease adds linear light on convex interior edges of one owner (1 - dot(n_p, n_q) > pixel.outlines.normal_threshold); pixel mode with pixel.outlines.enabled only","identity":"exact sorted entity owner and 16-bit instance index; no hashes","source":"opaque/mask 3D geometry; blend styles dormant","instances":"entity, instance and none; burst indices aligned across mesh parts","order":"after opaque before transparency, sprites and post","fog":"outline color is linear unlit; no additional fog","prepass":"RGBA8 packed24 depth plus RGBA8 exact32 identity, plus RGBA8 octahedral normal (RG) when crease lines are active; MRT","outline_prepass":"mrt","extra_target_bytes_per_pixel":0,"style_uniform_bytes_per_view":0,"pipeline_preparation":"eager renderer/program admission; no optional targets/style buffers/passes without eligible source","batching":"outlined automatic batches split by owner; explicit instance tables retain buffers across style edits"},
            "toon_shading":{"supported":true,"bands":[2,8],"palette":"sRGB atlas, integer mip-zero fetch; alpha ignored","row":"clamp(base row + row offset + instance palette row, 0, atlas height - 1)","inline":"linear RGB; row selection ignored","lighting":"Lambert luminance directional + bounded local lights with shadows; ambient hemisphere; no image/specular/lightmap contribution","max_fragment_textures":14,"row_variation":"instance lane; no material batch split or static table upload","parts":"GLB material name -> base row for meshes with an authored material","texture_modes":["none","multiply","row_index"],"row_index":"base-color red byte, integer mip-zero fetch from the undecoded view; replaces row and parts","glint":"Blinn light_scale*lum(sun)*max(N.H,0)^shininess*shadow at or above threshold replaces the ramp colour","dither":"boundary slides by (bayer-0.5)*dither times the band width below (down) or above (up; the top boundary uses below), internal 4x4 Bayer grid; at most one band from the plain step","row_clamped":0,"row_clamped_scope":"last view; one per toon-shaded draw or mesh part whose authored row + offset lies past the atlas; dormant PBR/unlit toon settings, instance-lane and texel rows are not counted"},
            "sprites":{"quad_count":0,"batch_count":0,"maximum_quads":73728,"maximum_sprite_tile_quads":65536,"maximum_particle_quads":8192,"blend":"straight alpha in linear scene accumulation before shared post","atlas_sampling":"clamp to frame, mip zero; nearest or linear","order":"layer, world Z, UUID, tile index","picking":"sprite rectangle, deformed skin triangles or occupied tile; no alpha mask","compositing":"2D layer after 3D transparent content, before bloom/tone/FXAA","visibility":null,"visibility_scope":"last view; sprite/tile cells only; skipped tile cells include empty slots; picking and asset residency are unculled","instance_upload_bytes":0,"instance_buffer_bytes":0},
            "render_targets":{"target_allocations":0,"pipeline_prepares":0,"allocation_bytes":0},
            "material_programs":{"accepted_count":0,"accepted_source_bytes":0,"pending_count":0,"pending_source_bytes":0,"max_programs":32,"max_source_bytes":524288,"parameters":16,"textures":4,"stages":["mesh","shadow","sprite","tilemap","post"],"post_effects":{"max_passes":4,"domain":"post","input":"preceding linear color and original normalized opaque depth; background1","order":"after scene, before bloom/tone/FXAA/UI","targets_per_view":2,"time":"fixed-tick presentation seconds","history":false},"vertex_deformation":{"supported":true,"static_meshes":true,"skinning":false,"morphs":false,"bounds":"enforced_local_radius","picking":"undeformed_geometry"},"immutable_source_sha256":true},
            "camera_snapping":{"field":"engine.render_pipeline@1.resolution.snap_camera","default":false,"projections":["orthographic","2d"],"perspective":"unsupported_projection; unchanged","scope":"primary camera only; camera_json retains unsnapped source; viewport_mapping.camera_snap reports effective offset and step","objects":"unsnapped","compensation":"optional resolution.subpixel_compensation with overscan1..4; fractional internal crop; precision_limit source-camera fallback"},
            "camera_modes":["perspective","orthographic","2d"]
        }"#;
        const CAPABILITIES_RENDER_PIPELINE_JSON: &str = r#"{
            "resolution":null,"resolved_resolution":null,"transparency":null,
            "weighted_transparency_supported":false,"weighted_triangle_limit":4096,"weighted_radiance_limit":64,
            "hdr_requested":null,"hdr_selected":"rgba8unorm","hdr_supported":false,"hdr_active":false,"fallback":null,
            "active_target_bytes":0,"retained_target_bytes":0,"pending_target_bytes":0,
            "max_active_target_bytes":268435456,"max_resident_target_bytes":536870912,"max_secondary_views":4,
            "views":null,"post":null,"bloom_active":false,
            "post_pass_count":0,"composition_pass_count":0,"scene_pass_count":0,"total_pass_count":0,
            "scene_passes":["directional_shadow","local_shadow_atlas","linear_scene_3d_and_2d","editor_overlay"],
            "presentation_time_seconds":0,
            "picking":"primary view geometry; fragment effects do not change picking",
            "view_sampling":"read-only same entities and presentation time; each view submission precedes the next camera upload"
        }"#;

        let mut value = self.capabilities.clone();
        if let Some(base) =
            engine_model::parse_static_json(CAPABILITIES_STATIC_JSON).as_object_mut()
        {
            value
                .as_object_mut()
                .expect("capabilities object")
                .append(base);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut offscreen = engine_model::parse_static_json(
                r#"{"headless":false,"max_side":2048,"max_pixels":4194304,"format":"top-left packed RGBA8 sRGB","shared_native_ui":true,"gpu_wait_seconds":10,"surface_required":false}"#,
            );
            // A phone in BACKGROUND has no surface either, and is not headless.
            offscreen["headless"] =
                (self.config.format == post::DISPLAY_FORMAT && self.surface.is_none()).into();
            value["offscreen_capture"] = offscreen;
        }

        value["skinning"]["last_draws"] = self.skin_draws.into();
        value["skinning"]["last_vertices"] = self.skin_vertices.into();
        value["skinning"]["skin_palettes_uploaded"] = self.skin_palettes_uploaded.into();
        value["skinning"]["skin_palettes_skipped_unchanged"] =
            self.skin_palettes_skipped_unchanged.into();
        value["skinning"]["skin_palettes_skipped_culled"] =
            self.skin_palettes_skipped_culled.into();
        value["skinning"]["skin_bytes_uploaded"] = self.skin_bytes_uploaded.into();
        value["morphs"]["last_vertices"] = self.morph_vertices.into();
        value["morphs"]["last_uploads"] = self.morph_uploads.into();
        value["morphs"]["last_upload_bytes"] =
            (self.cpu_morph_vertices * std::mem::size_of::<Vertex>()).into();
        value["morphs"]["gpu_morph_draws"] = self.morph_gpu.last_draws().into();
        let (gpu_morph_textures, gpu_morph_bytes) =
            self.assets
                .values()
                .fold((0usize, 0usize), |(textures, bytes), asset| {
                    asset.parts.iter().fold((textures, bytes), |(t, b), part| {
                        if let Some(table) = &part.gpu_morph {
                            (t + 1, b + table.gpu_bytes())
                        } else {
                            (t, b)
                        }
                    })
                });
        value["morphs"]["gpu_morph_textures"] = gpu_morph_textures.into();
        value["morphs"]["gpu_morph_bytes"] = gpu_morph_bytes.into();
        value["morphs"]["gpu_weight_upload_bytes"] = self.morph_gpu.last_upload_bytes().into();
        value["cached_meshes"] = self.assets.len().into();
        value["cached_textures"] = self.textures.len().into();
        value["textures"]["max_dimension"] = self
            .max_dimension
            .min(self.resource_limits.max_texture_dimension)
            .into();
        value["textures"]["max_decoded_bytes"] =
            self.resource_limits.max_decoded_texture_bytes().into();
        value["textures"]["cache_budget_bytes"] = self.resource_limits.texture_cache_bytes().into();
        value["textures"]["lru_evictions"] = self.texture_lru_evictions.into();
        value["limits"] = serde_json::to_value(self.resource_limits).unwrap_or_default();
        value["texture_resident_bytes"] = (self
            .textures
            .values()
            .map(|asset| asset.bytes)
            .sum::<usize>()
            + self
                .assets
                .values()
                .map(|asset| asset.texture_bytes)
                .sum::<usize>())
        .into();
        value["mesh_resident_bytes"] = self
            .assets
            .values()
            .map(|a| a.resident_bytes)
            .sum::<usize>()
            .into();
        value["desired_maximum_frame_latency"] = self.config.desired_maximum_frame_latency.into();
        value["anisotropy_clamp"] = self.anisotropy_clamp.into();
        value["gpu_timings_ms"] =
            serde_json::to_value(self.gpu_profiler.timings()).expect("gpu timings");
        value["gpu_frame_stats"] =
            serde_json::to_value(self.gpu_frame_stats()).expect("gpu frame stats");
        value["dynamic_resolution"] = serde_json::to_value(self.dynamic_resolution.stats())
            .expect("dynamic resolution stats");
        value["culling"] = serde_json::json!({
            "main_culled_draws": self.main_culled_draws,
            "main_culled_instances": self.main_culled_instances,
            "shadow_culled_draws": self.shadow_culled_draws,
            "shadow_culled_instances": self.shadow_culled_instances,
            "local_shadow_culled_draws": self.local_shadow_culled_draws,
            "local_shadow_culled_instances": self.local_shadow_culled_instances,
            "sprite_culled_quads": self.sprite_culled_quads,
            "decal_culled_draws": self.culled_decals,
            "trail_culled_strips": self.culled_trails,
            "particle_culled_instances": self.culled_particles,
            "opaque_front_to_back": true,
            "opaque_sorted_draws": self.opaque_front_to_back_draws,
            "gpu_culling_supported": self.gpu_cull_caps.supported,
            "gpu_culling_active": self.gpu_cull.as_ref().is_some_and(|c| c.enabled),
            "indirect_first_instance": self.gpu_cull_caps.indirect_first_instance,
            "multi_draw_indirect": self.gpu_cull_caps.multi_draw_indirect,
            "multi_draw_indirect_active": self.gpu_cull_caps.multi_draw_indirect
                && self.gpu_cull.as_ref().is_some_and(|c| c.enabled && c.mdi_enabled),
            "mdi_draw_calls": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::mdi_draw_calls),
            "mdi_coalesced_draws": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::mdi_coalesced_draws),
            "mdi_last_view_draw_calls": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::last_view_mdi_calls),
            "mdi_last_view_coalesced_draws": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::last_view_mdi_coalesced_draws),
            "shadow_mdi_draw_calls": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::shadow_mdi_draw_calls),
            "shadow_mdi_coalesced_draws": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::shadow_mdi_coalesced_draws),
            "gpu_lod_batches": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::last_view_lod_batches),
            "gpu_lod_instances": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::last_view_lod_instances),
            "gpu_cull_dispatches": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::dispatches),
            "gpu_cull_skipped_dispatches": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::skipped_dispatches),
            "gpu_indirect_draws": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::indirect_draws_prepared),
            "gpu_culled_batches": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::last_view_gpu_culled_batches),
            "gpu_culled_input_instances": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::last_view_gpu_culled_input_instances),
            "shadow_gpu_cull_dispatches": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::shadow_dispatches),
            "shadow_gpu_cull_skipped_dispatches": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::shadow_skipped_dispatches),
            "shadow_gpu_indirect_draws": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::shadow_indirect_draws_prepared),
            "shadow_gpu_culled_batches": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::last_view_shadow_gpu_culled_batches),
            "shadow_gpu_culled_input_instances": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::last_view_shadow_gpu_culled_input_instances),
            "dirty_aabb_upload_bytes": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::dirty_aabb_upload_bytes),
            "dirty_aabb_upload_ranges": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::dirty_aabb_upload_ranges),
            "full_aabb_uploads": self.gpu_cull.as_ref().map_or(0, gpu_cull::GpuCuller::full_aabb_uploads),
        });
        if let Some(culling) = value["culling"].as_object_mut() {
            culling.insert(
                "multi_draw_indirect_count".into(),
                self.gpu_cull_caps.multi_draw_indirect_count.into(),
            );
            culling.insert(
                "mdi_count_draw_calls".into(),
                self.gpu_cull
                    .as_ref()
                    .map_or(0, gpu_cull::GpuCuller::mdi_count_draw_calls)
                    .into(),
            );
            culling.insert(
                "visible_object_id_bytes_allocated".into(),
                self.gpu_cull
                    .as_ref()
                    .map_or(0, gpu_cull::GpuCuller::visible_object_id_bytes_allocated)
                    .into(),
            );
            culling.insert(
                "meshlet_cull_dispatches".into(),
                self.gpu_cull
                    .as_ref()
                    .map_or(0, gpu_cull::GpuCuller::meshlet_cull_dispatches)
                    .into(),
            );
            culling.insert(
                "meshlet_cull_skipped_dispatches".into(),
                self.gpu_cull
                    .as_ref()
                    .map_or(0, gpu_cull::GpuCuller::meshlet_cull_skipped_dispatches)
                    .into(),
            );
            culling.insert(
                "meshlet_last_view_batches".into(),
                self.gpu_cull
                    .as_ref()
                    .map_or(0, gpu_cull::GpuCuller::last_view_meshlet_batches)
                    .into(),
            );
            culling.insert(
                "meshlet_last_view_tasks".into(),
                self.gpu_cull
                    .as_ref()
                    .map_or(0, gpu_cull::GpuCuller::last_view_meshlet_tasks)
                    .into(),
            );
            culling.insert(
                "mega_buffer_meshlets".into(),
                self.mega_buffer.meshlet_count().into(),
            );
            culling.insert(
                "mega_buffer_meshlet_meshes".into(),
                self.mega_buffer.meshlet_mesh_count().into(),
            );
        }
        value["z_prepass"] = serde_json::json!({
            "enabled": self.z_prepass.enabled,
            "draws": self.z_prepass.draws,
            "frames": self.z_prepass.frames,
        });
        value["hi_z_occlusion"] = serde_json::json!({
            "supported": self.hi_z.supported(),
            "enabled": self.hi_z.enabled(),
            "pyramid_mips": self.hi_z.pyramid_mips(),
            "pyramid_ready": self.hi_z.pyramid_ready(),
            "frames_built": self.hi_z.frames_built(),
            "spd_active": self.hi_z.spd_active(),
            "last_dispatches": self.hi_z.last_dispatches(),
        });
        value["render_bundles"] = serde_json::json!({
            "supported": true,
            "enabled": self.opaque_bundles.enabled,
            "cached": self.opaque_bundles.cached_count(),
            "hits": self.opaque_bundles.hits,
            "misses": self.opaque_bundles.misses,
            "invalidations": self.opaque_bundles.invalidations,
            "shadow_cached": self.opaque_bundles.shadow_cached_count(),
            "shadow_hits": self.opaque_bundles.shadow_hits,
            "shadow_misses": self.opaque_bundles.shadow_misses,
            "shadow_invalidations": self.opaque_bundles.shadow_invalidations,
        });
        value["shadow_enabled"] = self.shadows.into();
        value["shadow_culled_draws"] = self.shadow_culled_draws.into();
        value["shadows"] = {
            let mut receipt = self.shadow_receipt();
            receipt["shadow_culled_draws"] = self.shadow_culled_draws.into();
            receipt["shadow_culled_instances"] = self.shadow_culled_instances.into();
            receipt["local_shadow_culled_draws"] = self.local_shadow_culled_draws.into();
            receipt["local_shadow_culled_instances"] = self.local_shadow_culled_instances.into();
            receipt["shadow_cache_enabled"] = self.shadow_cache.enabled.into();
            receipt["shadow_passes_rendered"] = self.shadow_cache.shadow_passes_rendered.into();
            receipt["shadow_passes_skipped_cached"] =
                self.shadow_cache.shadow_passes_skipped_cached.into();
            receipt["directional_cascades_rendered"] =
                self.shadow_cache.directional_cascades_rendered.into();
            receipt["directional_cascades_skipped_cached"] =
                self.shadow_cache.directional_cascades_skipped_cached.into();
            receipt["local_shadow_faces_rendered"] =
                self.shadow_cache.local_shadow_faces_rendered.into();
            receipt["local_shadow_faces_skipped_cached"] =
                self.shadow_cache.local_shadow_faces_skipped_cached.into();
            receipt["static_shadow_faces_preserved"] =
                self.shadow_cache.static_shadow_faces_preserved.into();
            receipt["static_shadow_copy_supported"] =
                self.shadow_cache.static_copy_supported.into();
            receipt["static_shadow_copy_reuses"] =
                self.shadow_cache.static_shadow_copy_reuses.into();
            receipt["static_shadow_bakes"] = self.shadow_cache.static_shadow_bakes.into();
            receipt["shadow_uniform_uploads"] = self.shadow_cache.shadow_uniform_uploads.into();
            receipt["shadow_uniform_uploads_skipped"] =
                self.shadow_cache.shadow_uniform_uploads_skipped.into();
            receipt["depth_only_shadow_pipeline"] = true.into();
            receipt["depth_only_shadow_draws"] = self.depth_only_shadow_draws.into();
            receipt
        };
        value["stability"] = {
            let mut receipt = self.snap_receipt.json();
            receipt["dither_fade_skipped"] = self.dither_skipped.into();
            receipt
        };
        value["pixel_sprites"] = self.pixel_sprite_receipt.json();
        value["local_shadows"]["active_faces"] = self.local_shadow_faces.into();
        value["local_shadows"]["atlas_size"] = self.shadow_size.into();
        value["local_shadows"]["face_size"] =
            (self.shadow_size / local_shadows::ATLAS_COLUMNS).into();
        value["local_shadows"]["local_shadow_faces_rendered"] =
            self.shadow_cache.local_shadow_faces_rendered.into();
        value["local_shadows"]["local_shadow_faces_skipped_cached"] =
            self.shadow_cache.local_shadow_faces_skipped_cached.into();
        value["local_shadows"]["static_shadow_faces_preserved"] =
            self.shadow_cache.static_shadow_faces_preserved.into();
        value["retained_scene"] =
            serde_json::to_value(self.retained_scene.stats()).expect("retained scene stats");
        value["environment_lighting"]["draws"] =
            serde_json::to_value(&self.environment_receipts).expect("environment receipts");
        value["environment_lighting"]["gpu_prefilter_supported"] =
            self.gpu_ibl.is_supported().into();
        value["environment_lighting"]["prefilters_executed"] = self.ibl_prefilters_executed.into();
        value["environment_lighting"]["gpu_prefilters"] = self.gpu_ibl_prefilters.into();
        value["environment_lighting"]["cpu_prefilters"] = self.cpu_ibl_prefilters.into();
        value["effects_expansion"]["decal_input_triangles"] = self.effects_receipts[0].into();
        value["effects_expansion"]["receiver_lookup_entity_visits"] =
            self.decal_receiver_visits.into();
        value["effects_expansion"]["decal_output_triangles"] = self.effects_receipts[1].into();
        value["effects_expansion"]["mesh_particle_triangles"] = self.effects_receipts[2].into();
        let auto_compact = self.auto_and_compact_particle_telemetry();
        value["gpu_particles"]["supported"] = self.gpu_particles_supported.into();
        value["gpu_particles"]["auto_offloaded_gpu_emitters"] =
            auto_compact.auto_offloaded_gpu_emitters.into();
        value["gpu_particles"]["auto_offloaded_gpu_particles"] =
            auto_compact.auto_offloaded_gpu_particles.into();
        value["gpu_particles"]["auto_offload_fallback_emitters"] =
            auto_compact.auto_offload_fallback_emitters.into();
        value["gpu_particles"]["auto_offload_dispatches"] =
            auto_compact.auto_offload_dispatches.into();
        value["gpu_particles"]["draws"] =
            serde_json::to_value(&self.gpu_particle_receipts).expect("gpu particle receipts");
        value["gpu_particles"]["resources"] = self.gpu_particle_resource_receipts();
        value["procedural_geometry"]["cached_content_count"] = self.procedural_meshes.len().into();
        value["procedural_geometry"]["cached_vertices"] = self
            .procedural_meshes
            .values()
            .map(Mesh::vertex_count)
            .sum::<usize>()
            .into();
        value["procedural_geometry"]["cached_indices"] = self
            .procedural_meshes
            .values()
            .map(|mesh| mesh.triangles.len())
            .sum::<usize>()
            .into();
        value["procedural_geometry"]["cached_gpu_buffer_bytes"] = self
            .procedural_meshes
            .values()
            .map(|mesh| {
                mesh.vertex_count() * std::mem::size_of::<Vertex>()
                    + mesh.triangles.len() * std::mem::size_of::<u32>()
            })
            .sum::<usize>()
            .into();
        value["terrain"]["cache_sources"] = self.terrain_meshes.len().into();
        value["terrain"]["draws"] =
            serde_json::to_value(&self.terrain_receipts).expect("terrain receipts");
        value["mesh_lod"]["draws"] =
            serde_json::to_value(&self.mesh_lod_receipts).expect("mesh lod receipts");
        value["instance_set_uploads"] = self.instance_set_uploads.into();
        #[cfg(not(target_arch = "wasm32"))]
        {
            value["ui_overlay_filter"] = (if self.ui_overlay.nearest() {
                "nearest"
            } else {
                "linear"
            })
            .into();
        }
        value["instance_sets"] =
            serde_json::to_value(&self.instance_set_receipts).expect("instance set receipts");
        value["instance_bursts"] =
            serde_json::to_value(&self.burst_receipts).expect("burst receipts");
        value["vat_crowds"] = serde_json::json!({
            "supported": true,
            "format": "KVAT1",
            "loaded_atlases": self.vat_atlases.len(),
            "last_draws": self.vat_last_draws,
            "last_instances": self.vat_last_instances,
            "last_shadow_draws": self.vat_last_shadow_draws,
            "last_shadow_instances": self.vat_last_shadow_instances,
        });
        value["mesh_batches"]["instances"] = self.mesh_instance_count.into();
        value["mesh_batches"]["draw_batches"] = self.mesh_batch_count.into();
        value["mesh_batches"]["lod_culled_entities"] = self.lod_culled.into();
        value["materials"]["active_bindings"] = self.materials.len().into();
        value["materials"]["active_punctual_lights"] = self.light_count.into();
        value["materials"]["max_punctual_lights"] = (if self.tiled_lighting_enabled() {
            crate::tiled_lighting::MAX_TILED_LIGHTS
        } else {
            lighting::MAX_LIGHTS
        })
        .into();
        value["tiled_lighting"] =
            serde_json::to_value(self.tiled_lighting_stats()).expect("tiled lighting stats");
        value["material_cache"] = serde_json::json!({
            "active_bindings": self.materials.len(),
            "surgical_invalidations": self.material_cache_surgical_invalidations,
            "retained_on_update": self.material_cache_retained_on_update,
        });
        let shader_cache_stats = self.shader_cache.stats();
        value["shader_module_cache"] = serde_json::json!({
            "hits": shader_cache_stats.hits,
            "misses": shader_cache_stats.misses,
            "entries": shader_cache_stats.entries,
            "capacity": shader_cache_stats.capacity,
            "evictions": shader_cache_stats.evictions,
        });
        value["pipeline_cache"] =
            serde_json::to_value(self.pipeline_cache_status()).expect("pipeline cache status");
        value["gpu_mipmaps"] =
            serde_json::to_value(self.gpu_mipmaps.stats()).expect("gpu mipmap stats");
        value["gpu_pre_skinning"] =
            serde_json::to_value(self.gpu_pre_skinning.stats()).expect("gpu pre-skinning stats");
        value["mega_buffer"] =
            serde_json::to_value(self.mega_buffer.stats()).expect("mega buffer stats");
        let material_table_stats = self.material_table.stats();
        value["material_table"] = serde_json::json!({
            "supported": material_table_stats.supported,
            "entries": material_table_stats.entries,
            "capacity": material_table_stats.capacity,
            "dedup_hits": material_table_stats.dedup_hits,
            "uploads": material_table_stats.uploads,
            "uploaded_bytes": material_table_stats.uploaded_bytes,
            "skipped_unchanged_frames": material_table_stats.skipped_unchanged_frames,
            "gpu_bytes": material_table_stats.gpu_bytes,
        });
        value["bindless_textures"] =
            serde_json::to_value(self.bindless_textures.stats()).expect("bindless texture stats");
        value["cpu_staging"] = self.cpu_staging.receipt();
        value["cpu_particle_scratch"] = self.particle_scratch.receipt();
        value["render_work"]["material_binding_creations"] = self.material_binding_creations.into();
        value["render_work"]["material_buffer_creations"] =
            self.material_binding_creations.saturating_mul(4).into();
        value["render_work"]["material_binding_reuses"] = self.material_binding_reuses.into();
        value["render_work"]["material_uniform_upload_bytes"] =
            self.material_uniform_upload_bytes.into();
        value["render_work"]["copied_view_entities"] = self.copied_view_entities.into();
        value["render_work"]["skin_palettes_uploaded"] = self.total_skin_palettes_uploaded.into();
        value["render_work"]["skin_palettes_skipped_unchanged"] =
            self.total_skin_palettes_skipped_unchanged.into();
        value["render_work"]["skin_palettes_skipped_culled"] =
            self.total_skin_palettes_skipped_culled.into();
        value["render_work"]["skin_bytes_uploaded"] = self.total_skin_bytes_uploaded.into();
        value["particles"]["active_count"] = self.particle_count.into();
        value["particles"]["culled_count"] = self.particle_culled.into();
        value["particles"]["hidden_count"] = self.particle_hidden.into();
        value["particles"]["billboard_batch_count"] = self.particle_batch_count.into();
        value["particles"]["billboard_instance_capacity"] = self.particle_capacity.into();
        value["particles"]["billboard_instance_buffer_bytes"] =
            (self.particle_capacity * std::mem::size_of::<sprites::Instance>()).into();
        value["particles"]["shared_xy_instance_capacity"] = self.sprite_capacity.into();
        value["particles"]["shared_xy_instance_buffer_bytes"] =
            (self.sprite_capacity * std::mem::size_of::<sprites::Instance>()).into();
        value["particles"]["compact_instance_stride"] =
            std::mem::size_of::<particles::CompactParticleGpu>().into();
        value["particles"]["compact_cpu_particle_count"] =
            auto_compact.compact_cpu_particle_count.into();
        value["particles"]["compact_cpu_batch_count"] = auto_compact.compact_cpu_batch_count.into();
        value["particles"]["compact_cpu_buffer_bytes"] = (auto_compact.compact_cpu_capacity
            * std::mem::size_of::<particles::CompactParticleGpu>())
        .into();
        value["particles"]["auto_offloaded_gpu_emitters"] =
            auto_compact.auto_offloaded_gpu_emitters.into();
        value["trails"]["strip_count"] = self.trail_statistics.strips.into();
        value["trails"]["point_count"] = self.trail_statistics.points.into();
        value["trails"]["visible_strips"] = self.trail_statistics.visible_strips.into();
        value["trails"]["culled_strips"] = self.trail_statistics.culled_strips.into();
        value["trails"]["hidden_strips"] = self.trail_statistics.hidden_strips.into();
        value["trails"]["culled_segments"] = self.trail_statistics.culled_segments.into();
        value["trails"]["degenerate_segments"] = self.trail_statistics.degenerate_segments.into();
        value["trails"]["split_joins"] = self.trail_statistics.split_joins.into();
        value["trails"]["vertex_count"] = self.trail_vertex_count.into();
        value["trails"]["draw_count"] = self.trail_batch_count.into();
        value["trails"]["vertex_capacity"] = self.trail_capacity.into();
        value["trails"]["vertex_buffer_bytes"] =
            (self.trail_capacity * std::mem::size_of::<trails::Vertex>()).into();
        value["lighting2d"]["active_lights"] = self.lighting2d_counts[0].into();
        value["lighting2d"]["active_occluders"] = self.lighting2d_counts[1].into();
        value["lighting2d"]["active_edges"] = self.lighting2d_counts[2].into();
        value["lighting2d"]["uniform_bytes"] = std::mem::size_of::<lighting2d::Uniforms>().into();
        let outline_normals = {
            let cache = self.render_cache.borrow();
            cache
                .prepared
                .iter()
                .find(|entry| entry.key == cache.active_key)
                .is_some_and(|active| active.key.outline_normals)
        };
        value["outlines"]["active_owners"] = self.outline_frame.count().into();
        value["outlines"]["pass_count"] = self.outline_pass_count.into();
        value["outlines"]["extra_target_bytes_per_pixel"] = (outline::ID_BYTES_PER_PIXEL
            + if outline_normals {
                outline::NORMAL_BYTES_PER_PIXEL
            } else {
                0
            })
        .into();
        value["outlines"]["style_uniform_bytes_per_view"] = outline::STYLE_BYTES.into();
        value["toon_shading"]["row_clamped"] = self.toon_row_clamped.get().into();
        value["sprites"]["quad_count"] = self.sprite_count.into();
        value["sprites"]["batch_count"] = self.sprite_batch_count.into();
        value["sprites"]["visibility"] =
            serde_json::to_value(self.sprite_visibility).expect("sprite visibility");
        value["sprites"]["instance_upload_bytes"] =
            (self.sprite_count as usize * std::mem::size_of::<sprites::Instance>()).into();
        value["sprites"]["instance_buffer_bytes"] =
            (self.sprite_capacity * std::mem::size_of::<sprites::Instance>()).into();
        let cache = self.render_cache.borrow();
        if let Some(active) = cache
            .prepared
            .iter()
            .find(|entry| entry.key == cache.active_key)
        {
            let live = &cache.active_config;
            let hdr_fallback = matches!(live.hdr, engine_model::HdrMode::Auto) && !active.key.hdr;
            let resolved =
                self.apply_dynamic_resolution(live, post::resolved(live, active.key.surface));
            // Without pixel mode: 0 passes when the final post pass rendered directly to
            // the swapchain/offscreen target; 1 pass when the primary view fills the surface
            // with no secondary views; otherwise blend into the composition target and encode
            // it (2 passes). Pixel mode: pixel views, compose pass, then `rect` views.
            let composition_passes = if live.pixel.is_some() {
                1 + usize::from(live.views.iter().any(|view| view.pixel_rect.is_some()))
                    + usize::from(live.views.iter().any(|view| view.rect.is_some()))
            } else if self.direct_swapchain_composed
                && live.views.is_empty()
                && resolved.viewport == [0, 0, active.key.surface[0], active.key.surface[1]]
            {
                0
            } else if live.views.is_empty()
                && resolved.viewport == [0, 0, active.key.surface[0], active.key.surface[1]]
            {
                1
            } else {
                2
            };
            let scene_passes = (active.views.len() + 1) * 4;
            let mut pipeline = engine_model::parse_static_json(CAPABILITIES_RENDER_PIPELINE_JSON);
            pipeline["resolution"] = serde_json::to_value(&live.resolution).expect("resolution");
            pipeline["resolved_resolution"] =
                serde_json::to_value(resolved).expect("resolved resolution");
            pipeline["transparency"] =
                serde_json::to_value(live.transparency).expect("transparency");
            pipeline["weighted_transparency_supported"] = self.hdr_supported.into();
            pipeline["hdr_requested"] = serde_json::to_value(live.hdr).expect("hdr mode");
            pipeline["hdr_selected"] = (if active.key.hdr {
                "rgba16float"
            } else {
                "rgba8unorm"
            })
            .into();
            pipeline["hdr_supported"] = self.hdr_supported.into();
            pipeline["hdr_active"] = active.key.hdr.into();
            pipeline["msaa_requested"] = live.msaa.into();
            pipeline["msaa_samples"] = active.key.msaa_samples.into();
            pipeline["msaa_x4_supported"] = self.msaa_x4_supported(active.key.accumulation).into();
            pipeline["soft_depth_blit_supported"] = self.post_passes.depth_pack.is_some().into();
            pipeline["soft_depth_geometry_passes"] = self.soft_depth_geometry_passes.into();
            pipeline["soft_depth_blit_passes"] = self.soft_depth_blit_passes.into();
            pipeline["fallback"] = if hdr_fallback {
                "RGBA16Float render/blend unavailable; linear LDR clamps scene radiance before tone mapping, bloom disabled".into()
            } else {
                serde_json::Value::Null
            };
            pipeline["active_target_bytes"] = active.bytes.into();
            pipeline["retained_target_bytes"] = cache
                .prepared
                .iter()
                .map(|entry| entry.bytes)
                .sum::<u64>()
                .into();
            pipeline["pending_target_bytes"] = cache.pending_bytes.into();
            pipeline["views"] = serde_json::to_value(&self.view_receipts).expect("view receipts");
            pipeline["post"] = serde_json::to_value(&live.post).expect("post settings");
            pipeline["bloom_active"] = (live.post.bloom.enabled && active.key.hdr).into();
            pipeline["post_pass_count"] = self.post_pass_count.into();
            pipeline["composition_pass_count"] = composition_passes.into();
            pipeline["direct_swapchain_compose"] = self.direct_swapchain_composed.into();
            pipeline["post_linear_filtering"] = self.post_passes.tone.linear_filtering().into();
            pipeline["compute_post_supported"] =
                self.post_passes.tone.compute_post_supported().into();
            pipeline["lut_3d_hardware"] = self.post_passes.tone.uses_3d_lut().into();
            pipeline["uber_ssao_compute"] = self.post_passes.tone.last_uber_ssao_compute().into();
            pipeline["bloom_compute"] = self.post_passes.tone.last_bloom_compute().into();
            pipeline["fused_tone_fxaa_compute"] =
                self.post_passes.tone.last_fused_tone_fxaa_compute().into();
            pipeline["scene_pass_count"] = scene_passes.into();
            pipeline["total_pass_count"] = (self.post_pass_count
                + self.outline_pass_count
                + scene_passes
                + composition_passes)
                .into();
            pipeline["presentation_time_seconds"] = self.presentation_time.into();
            value["render_pipeline"] = pipeline;
            value["scene_color_bytes"] = (u64::from(active.key.target[0])
                * u64::from(active.key.target[1])
                * if active.key.hdr { 8 } else { 4 })
            .into();
            value["msaa_samples"] = active.key.msaa_samples.into();
            value["tone"] = lut::receipt(
                &live.post,
                live.environment
                    .as_ref()
                    .map_or(self.exposure, |environment| environment.exposure as f32),
                active.key.accumulation,
            );
            value["tone"]["msaa_samples"] = active.key.msaa_samples.into();
            value["pixel"] = pixel::receipt(
                [self.config.width, self.config.height],
                live.pixel.as_ref(),
                self.pixel_ortho,
                active.bytes,
                &self.pixel_snap().1,
                active.key.outline_targets,
                active.key.outline_normals,
            );
        }
        // Counters since the renderer was created: a frame that only edits live
        // configuration must leave all three unchanged.
        value["render_targets"]["target_allocations"] = cache.allocations.into();
        value["render_targets"]["pipeline_prepares"] = self.pipeline_prepares.into();
        value["render_targets"]["allocation_bytes"] =
            (cache.allocation_bytes + self.shadow_alloc.total_bytes()).into();
        let programs = self.programs.borrow();
        value["material_programs"]["accepted_count"] = programs.programs.len().into();
        value["material_programs"]["accepted_source_bytes"] = programs
            .programs
            .values()
            .map(|program| program.bytes)
            .sum::<usize>()
            .into();
        value["material_programs"]["pending_count"] = programs.tickets.len().into();
        value["material_programs"]["pending_source_bytes"] = programs
            .tickets
            .values()
            .map(|pending| pending.bytes)
            .sum::<usize>()
            .into();
        value.to_string()
    }
    /// Draw a detached, bounded authoring preview through the game quad path.
    /// A dedicated renderer/canvas keeps its camera and GPU cache independent.
    /// This method has no simulation reference and cannot advance effect clocks.
    /// Detached projection only: this method has no simulation or source authority.
    pub fn draw_trails_preview_json(&mut self, json: &str) -> Result<(), RenderError> {
        if json.len() > 2_000_000 {
            return Err(error("Trail preview JSON exceeds 2 MB"));
        }
        let strips: Vec<engine_features::TrailRenderStrip> =
            serde_json::from_str(json).map_err(error)?;
        self.draw_entities_with_trails(&[], &[], &strips)
    }
    pub fn draw_particles_preview_json(&mut self, json: &str) -> Result<(), RenderError> {
        if json.len() > 2 * 1024 * 1024 {
            return Err(error("Particle preview exceeds 2 MiB"));
        }
        let particles: Vec<engine_features::ParticleRenderInstance> =
            serde_json::from_str(json).map_err(error)?;
        if particles.len() > 2048 {
            return Err(error("Particle preview supports at most 2048 particles"));
        }
        self.draw_entities(&[], &particles)
    }
}
