//! WebGPU/WebGL2 scene presentation, deliberately independent of game rules.
use crate::{WasmSimulation, error};
use bytemuck::{Pod, Zeroable};
use engine_runtime::RenderEntity;
use glam::{Mat4, Vec2, Vec3};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use wasm_bindgen::prelude::*;
use wgpu::util::DeviceExt;
#[path = "renderer_camera.rs"]
mod camera;
#[path = "renderer_gltf.rs"]
mod glb;
#[path = "renderer_primitives.rs"]
mod primitives;
#[path = "renderer_sprites.rs"]
mod sprites;
#[path = "renderer_sprites_gpu.rs"]
mod sprites_gpu;
#[path = "renderer_texture.rs"]
mod texture;
#[path = "renderer_texture_gpu.rs"]
mod texture_gpu;
use camera::Camera;
#[path = "renderer_transform.rs"]
mod transform;
use transform::entity_matrix;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    model: [[f32; 4]; 4],
    normal: [[f32; 4]; 3],
    color: [f32; 4],
    material: [f32; 4],
}
impl Instance {
    fn new(entity: &RenderEntity, color: [f32; 3], roughness: f32, metallic: f32) -> Self {
        let model = entity_matrix(entity);
        let n = model.inverse().transpose().to_cols_array_2d();
        Self {
            model: model.to_cols_array_2d(),
            normal: [n[0], n[1], n[2]],
            color: [color[0], color[1], color[2], 1.0],
            material: [roughness, metallic, 0., 0.],
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_projection: [[f32; 4]; 4],
    light_projection: [[f32; 4]; 4],
    eye: [f32; 4],
    light_direction: [f32; 4],
    light_color: [f32; 4],
    ambient_exposure: [f32; 4],
    fog_color_density: [f32; 4],
    settings: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LineVertex {
    position: [f32; 3],
    color: [f32; 3],
}
struct Mesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    positions: Vec<Vec3>,
    triangles: Vec<u32>,
    color: [f32; 3],
    roughness: f32,
    metallic: f32,
    color_texture: Option<usize>,
    has_uv: bool,
}
struct Asset {
    parts: Vec<Mesh>,
    min: Vec3,
    max: Vec3,
    bytes: usize,
    resident_bytes: usize,
    textures: BTreeMap<usize, wgpu::BindGroup>,
    texture_bytes: usize,
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Geometry {
    Cube,
    Sphere,
    Asset(String, usize),
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum TextureKey {
    White,
    External(String),
    Embedded(String, usize),
}
struct TextureAsset {
    group: wgpu::BindGroup,
    sprite_nearest: wgpu::BindGroup,
    sprite_linear: wgpu::BindGroup,
    bytes: usize,
}
struct Batch {
    texture: TextureKey,
    geometry: Geometry,
    start: u32,
    end: u32,
}

#[wasm_bindgen]
pub struct ArenaRenderer {
    canvas: web_sys::HtmlCanvasElement,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    sprite_pipeline: wgpu::RenderPipeline,
    sprite_buffer: wgpu::Buffer,
    sprite_capacity: usize,
    sprite_count: u32,
    sprite_batch_count: u32,
    present_pipeline: wgpu::RenderPipeline,
    present_layout: wgpu::BindGroupLayout,
    scene_color: wgpu::TextureView,
    scene_color_group: wgpu::BindGroup,
    camera_buffer: wgpu::Buffer,
    camera_group: wgpu::BindGroup,
    shadow_group: wgpu::BindGroup,
    shadow_depth: wgpu::TextureView,
    texture_layout: wgpu::BindGroupLayout,
    white_texture: wgpu::BindGroup,
    textures: BTreeMap<String, TextureAsset>,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    line_buffer: wgpu::Buffer,
    cube: Mesh,
    sphere: Mesh,
    assets: BTreeMap<String, Asset>,
    depth: wgpu::TextureView,
    camera: Camera,
    view_projection: Mat4,
    capabilities: serde_json::Value,
    selected: String,
    fault: Arc<Mutex<Option<String>>>,
    frame_count: u32,
    max_dimension: u32,
    shadow_size: u32,
    grid: bool,
    gizmos: bool,
    shadows: bool,
    light_direction: Vec3,
    light_color: Vec3,
    ambient: Vec3,
    exposure: f32,
    fog_color: Vec3,
    fog_density: f32,
}

#[wasm_bindgen]
impl ArenaRenderer {
    pub async fn create(
        canvas: web_sys::HtmlCanvasElement,
        backend: &str,
    ) -> Result<ArenaRenderer, JsValue> {
        crate::initialize();
        let requested = match backend {
            "auto" => wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
            "webgpu" => {
                if !cfg!(feature = "webgpu") {
                    return Err(error("WebGPU is not compiled into this build"));
                }
                wgpu::Backends::BROWSER_WEBGPU
            }
            "webgl" => {
                if !cfg!(feature = "webgl") {
                    return Err(error("WebGL2 is not compiled into this build"));
                }
                wgpu::Backends::GL
            }
            _ => return Err(error("Backend must be auto, webgpu, or webgl")),
        };
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = requested;
        let instance = if backend == "auto" {
            wgpu::util::new_instance_with_webgpu_detection(descriptor).await
        } else {
            wgpu::Instance::new(descriptor)
        };
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(error)?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(error)?;
        let info = adapter.get_info();
        let limits = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits());
        let max_dimension = limits.max_texture_dimension_2d;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Scene renderer"),
                required_limits: limits,
                required_features: wgpu::Features::empty(),
                ..Default::default()
            })
            .await
            .map_err(error)?;
        let fault = Arc::new(Mutex::new(None));
        let validation_fault = fault.clone();
        device.on_uncaptured_error(Arc::new(move |gpu_error| {
            let message = format!("GPU validation error: {gpu_error}");
            web_sys::console::error_1(&JsValue::from_str(&message));
            if let Ok(mut slot) = validation_fault.lock() {
                *slot = Some(message);
            }
        }));
        let lost_fault = fault.clone();
        device.set_device_lost_callback(move |reason, message| {
            if let Ok(mut slot) = lost_fault.lock() {
                *slot = Some(format!(
                    "GPU device lost ({reason:?}): {message}. Save scene changes and reload."
                ));
            }
        });
        let width = canvas.width().clamp(1, max_dimension);
        let height = canvas.height().clamp(1, max_dimension);
        let mut config = surface
            .get_default_config(&adapter, width, height)
            .ok_or_else(|| error("No supported surface format"))?;
        if let Some(format) = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(wgpu::TextureFormat::is_srgb)
        {
            config.format = format;
        }
        surface.configure(&device, &config);
        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Scene lighting and camera"),
            contents: bytemuck::bytes_of(&Uniforms::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Scene uniform layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let camera_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Scene uniforms"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });
        let shadow_size = 2048.min(max_dimension);
        let shadow_depth = texture_view(
            &device,
            shadow_size,
            shadow_size,
            wgpu::TextureFormat::Depth32Float,
            true,
            "Directional shadow map",
        );
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("PCF shadow comparison"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shadow sampling layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let shadow_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shadow comparison map"),
            layout: &shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&shadow_depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&shadow_sampler),
                },
            ],
        });
        let texture_layout = texture_gpu::layout(&device);
        let white_image = texture::from_rgba(1, 1, vec![255; 4]);
        let white_view = texture_gpu::upload(&device, &queue, &white_image);
        let white_texture = texture_gpu::bind(
            &device,
            &texture_layout,
            &white_view,
            texture::Sampler::default(),
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Scene PBR and editor overlays"),
            source: wgpu::ShaderSource::Wgsl(include_str!("arena.wgsl").into()),
        });
        let material_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Scene material pipeline"),
            bind_group_layouts: &[
                Some(&camera_layout),
                Some(&shadow_layout),
                Some(&texture_layout),
            ],
            immediate_size: 0,
        });
        let simple_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Shadow and editor pipeline"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });
        let scene_format = sprites_gpu::SCENE_FORMAT;
        let pipeline = geometry_pipeline(&device, &shader, &material_layout, scene_format, false);
        let shadow_pipeline =
            geometry_pipeline(&device, &shader, &simple_layout, config.format, true);
        let line_pipeline = line_pipeline(&device, &shader, &simple_layout, scene_format, false);
        let overlay_pipeline =
            line_pipeline_fn(&device, &shader, &simple_layout, scene_format, true);
        let sprite_pipeline = sprites_gpu::pipeline(&device, &camera_layout, &texture_layout);
        let sprite_capacity = 256;
        let sprite_buffer = sprites_gpu::instance_buffer(&device, sprite_capacity);
        let present_layout = sprites_gpu::present_layout(&device);
        let present_pipeline =
            sprites_gpu::present_pipeline(&device, &present_layout, config.format);
        let (scene_color, scene_color_group) =
            sprites_gpu::scene_target(&device, &present_layout, width, height);
        let cube_geometry = primitives::cube_geometry();
        let sphere_geometry = primitives::sphere_geometry();
        let cube = mesh(
            &device,
            cube_geometry.0,
            cube_geometry.1.into_iter().map(u32::from).collect(),
            [1.; 3],
            0.65,
            0.0,
        );
        let sphere = mesh(
            &device,
            sphere_geometry.0,
            sphere_geometry.1.into_iter().map(u32::from).collect(),
            [1.; 3],
            0.65,
            0.0,
        );
        let instance_capacity = 256;
        let instance_buffer = instance_buffer(&device, instance_capacity);
        let line_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Editor world lines"),
            size: 4096 * std::mem::size_of::<LineVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let depth = texture_view(
            &device,
            width,
            height,
            wgpu::TextureFormat::Depth24Plus,
            false,
            "Scene depth",
        );
        let capabilities = serde_json::json!({"backend":format!("{:?}",info.backend),"adapter":info.name,"requested_backend":backend,"renderer":"Rust / wgpu 30.0.1","profile":"scene renderer","max_texture_dimension":max_dimension,"instancing":true,"depth_buffer":true,"meshes":["box","sphere","GLB static triangle primitives"],"lighting":"GGX metallic/roughness + directional + ambient","shadows":true,"shadow_map_size":shadow_size,"shadow_filter":"four-tap comparison PCF","tone_mapping":"ACES approximation","fog":"exponential squared","camera":["perspective","orthographic","orbit","pan","zoom"],"selection":"ray/triangle mesh picking + world bounds and axis gizmo","mesh_limitations":["base-color PNG/JPEG UV0 textures only","no skins","no morph targets","opaque materials only","static animation pose"],"textures":{"formats":["PNG 8-bit","JPEG 8-bit"],"color_space":"sRGB decoded to linear before filtering and factors","mipmaps":"linear-light box filtering","external_sampler":"repeat / trilinear","max_dimension":texture::MAX_DIMENSION,"max_decoded_bytes":texture::MAX_DECODED_BYTES,"cache_budget_bytes":texture::MAX_TEXTURE_CACHE_BYTES},"persistence":"renderer GPU cache; project asset persistence belongs to host"});
        let mut result = Self {
            canvas,
            surface,
            device,
            queue,
            config,
            pipeline,
            shadow_pipeline,
            line_pipeline,
            overlay_pipeline,
            sprite_pipeline,
            sprite_buffer,
            sprite_capacity,
            sprite_count: 0,
            sprite_batch_count: 0,
            present_pipeline,
            present_layout,
            scene_color,
            scene_color_group,
            camera_buffer,
            camera_group,
            shadow_group,
            shadow_depth,
            texture_layout,
            white_texture,
            textures: BTreeMap::new(),
            instance_buffer,
            instance_capacity,
            line_buffer,
            cube,
            sphere,
            assets: BTreeMap::new(),
            depth,
            camera: Camera::default(),
            view_projection: Mat4::IDENTITY,
            capabilities,
            selected: String::new(),
            fault,
            frame_count: 0,
            max_dimension,
            shadow_size,
            grid: true,
            gizmos: true,
            shadows: true,
            light_direction: Vec3::new(-0.5, 0.8, 0.35).normalize(),
            light_color: Vec3::new(4.8, 4.5, 4.1),
            ambient: Vec3::new(0.25, 0.3, 0.38),
            exposure: 1.0,
            fog_color: Vec3::new(0.08, 0.12, 0.18),
            fog_density: 0.003,
        };
        result.update_camera();
        Ok(result)
    }
    pub fn capabilities_json(&self) -> String {
        let mut value = self.capabilities.clone();
        value["cached_meshes"] = self.assets.len().into();
        value["mesh_resident_bytes"] = self
            .assets
            .values()
            .map(|a| a.resident_bytes)
            .sum::<usize>()
            .into();
        value["shadow_enabled"] = self.shadows.into();
        value["sprites"] = serde_json::json!({"quad_count":self.sprite_count,"batch_count":self.sprite_batch_count,"maximum_quads":engine_model::MAX_2D_QUADS,"blend":"straight alpha in linear-light sRGB render target","atlas_sampling":"clamp to frame, mip zero; nearest or linear","order":"layer, world Z, UUID, tile index","picking":"rectangle or occupied tile, no alpha mask","compositing":"2D overlays after opaque3D"});
        value["scene_color_bytes"] =
            (u64::from(self.config.width) * u64::from(self.config.height) * 4).into();
        value["camera_modes"] = serde_json::json!(["perspective", "orthographic", "2d"]);
        value.to_string()
    }
    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }
    pub fn select(&mut self, id: &str) {
        self.selected = id.to_owned();
    }
    pub fn set_grid(&mut self, enabled: bool) {
        self.grid = enabled;
    }
    pub fn set_gizmos(&mut self, enabled: bool) {
        self.gizmos = enabled;
    }
    pub fn camera_json(&self) -> String {
        self.camera.json()
    }
    pub fn set_camera(&mut self, json: &str) -> Result<(), JsValue> {
        self.camera = Camera::parse(json).map_err(error)?;
        self.update_camera();
        Ok(())
    }
    pub fn set_projection(&mut self, projection: &str) -> Result<(), JsValue> {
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
    pub fn orbit(&mut self, dx: f32, dy: f32) -> Result<(), JsValue> {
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
    ) -> Result<(), JsValue> {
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
    pub fn screen_to_world_2d(&self, nx: f32, ny: f32, z: f32) -> Result<String, JsValue> {
        finite_pair(nx, ny)?;
        if !z.is_finite() || z.abs() > 100_000. {
            return Err(error("2D plane Z must be finite and bounded"));
        }
        let (origin, direction) = self.camera.ray(self.aspect(), nx, ny);
        if direction.z.abs() < 1e-7 {
            return Err(error("Camera ray is parallel to the requested XY plane"));
        }
        let distance = (z - origin.z) / direction.z;
        if distance < 0. {
            return Err(error("XY plane is behind the camera"));
        }
        Ok(serde_json::json!((origin + direction * distance).to_array()).to_string())
    }
    pub fn pan(&mut self, dx: f32, dy: f32) -> Result<(), JsValue> {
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
    pub fn zoom(&mut self, delta: f32) -> Result<(), JsValue> {
        if !delta.is_finite() {
            return Err(error("Zoom delta must be finite"));
        }
        let factor = delta.clamp(-2., 2.).exp();
        self.camera.distance = (self.camera.distance * factor).clamp(0.1, 1800.);
        self.camera.ortho_height = (self.camera.ortho_height * factor).clamp(0.1, 4000.);
        self.update_camera();
        Ok(())
    }
    pub fn frame_bounds(&mut self, min_json: &str, max_json: &str) -> Result<(), JsValue> {
        let min = parse_vector(min_json)?;
        let max = parse_vector(max_json)?;
        if min.cmpgt(max).any() {
            return Err(error("Bounds minimum exceeds maximum"));
        }
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
        Ok(())
    }
    pub fn frame_scene(&mut self, simulation: &WasmSimulation) {
        let entities = simulation.simulation.presentation();
        if self.apply_follow_camera(simulation) || self.apply_scene_camera(&entities) {
            return;
        }
        if entities
            .iter()
            .any(|e| e.active && (e.sprite.is_some() || e.tilemap.is_some()))
            && !entities
                .iter()
                .any(|e| e.active && (e.mesh_id.is_some() || e.kind == "box" || e.kind == "sphere"))
        {
            self.camera.perspective = false;
            self.camera.flat_2d = true;
            self.camera.yaw = 0.;
            self.camera.pitch = 0.;
        } else if self.camera.flat_2d {
            self.camera = Camera::default();
        }
        let (min, max) = self.scene_bounds(&entities);
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
    }
    /// Follow the active authored camera. Hosts call this during play, leaving edit-camera control independent.
    pub fn set_scene_camera(&mut self, simulation: &WasmSimulation) -> bool {
        self.apply_follow_camera(simulation)
            || self.apply_scene_camera(&simulation.simulation.presentation())
    }
    pub fn frame_entity(&mut self, simulation: &WasmSimulation, id: &str) -> bool {
        let entities = simulation.simulation.presentation();
        let Some(entity) = entities.iter().find(|e| e.id == id) else {
            return false;
        };
        let (min, max) = if self.bounds(entity).is_some() {
            self.scene_bounds(std::slice::from_ref(entity))
        } else {
            let position = Vec3::from_array(entity.translation);
            (position - Vec3::ONE, position + Vec3::ONE)
        };
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
        true
    }
    pub fn ground_point(&self, nx: f32, ny: f32, plane_y: f32) -> Result<String, JsValue> {
        finite_pair(nx, ny)?;
        if !plane_y.is_finite() {
            return Err(error("Ground plane must be finite"));
        }
        let (origin, direction) = self.camera.ray(self.aspect(), nx, ny);
        if direction.y.abs() < 1e-6 {
            return Ok("null".into());
        }
        let distance = (plane_y - origin.y) / direction.y;
        if distance < 0.0 {
            return Ok("null".into());
        }
        Ok(serde_json::json!((origin + direction * distance).to_array()).to_string())
    }
    pub fn set_environment(&mut self, json: &str) -> Result<(), JsValue> {
        let value: serde_json::Value = serde_json::from_str(json).map_err(error)?;
        let direction = if value.get("light_direction").is_some() {
            camera::vector(&value["light_direction"]).map_err(error)?
        } else {
            self.light_direction
        };
        let light = if value.get("light_color").is_some() {
            camera::vector(&value["light_color"]).map_err(error)?
        } else {
            self.light_color
        };
        let ambient = if value.get("ambient").is_some() {
            camera::vector(&value["ambient"]).map_err(error)?
        } else {
            self.ambient
        };
        let fog = if value.get("fog_color").is_some() {
            camera::vector(&value["fog_color"]).map_err(error)?
        } else {
            self.fog_color
        };
        let exposure = value
            .get("exposure")
            .map(|v| v.as_f64().unwrap_or(f64::NAN) as f32)
            .unwrap_or(self.exposure);
        let density = value
            .get("fog_density")
            .map(|v| v.as_f64().unwrap_or(f64::NAN) as f32)
            .unwrap_or(self.fog_density);
        if direction.length() < 0.001
            || light.min_element() < 0.
            || ambient.min_element() < 0.
            || fog.min_element() < 0.
            || !(0.01..=20.).contains(&exposure)
            || !(0.0..=1.0).contains(&density)
        {
            return Err(error("Invalid lighting, exposure, or fog values"));
        }
        let shadows = value
            .get("shadows")
            .map(|v| v.as_bool().ok_or_else(|| error("shadows must be boolean")))
            .transpose()?
            .unwrap_or(self.shadows);
        self.light_direction = direction.normalize();
        self.light_color = light;
        self.ambient = ambient;
        self.fog_color = fog;
        self.exposure = exposure;
        self.fog_density = density;
        self.shadows = shadows;
        Ok(())
    }
    pub fn import_glb(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, JsValue> {
        if asset_id.len() != 64
            || !asset_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(error(
                "Asset ID must be a 64-character lowercase SHA-256 identifier",
            ));
        }
        let total: usize = self
            .assets
            .iter()
            .filter(|(id, _)| id.as_str() != asset_id)
            .map(|(_, a)| a.bytes)
            .sum();
        if total + bytes.len() > 128 * 1024 * 1024 {
            return Err(error(
                "Renderer asset cache exceeds 128 MiB of source GLB data; remove unused meshes first",
            ));
        }
        let parsed = glb::parse(bytes).map_err(error)?;
        let texture_bytes: usize = parsed.images.values().map(texture::Image::bytes).sum();
        self.check_texture_budget(texture_bytes, parsed.textures.len())?;
        if parsed.images.values().any(|image| {
            image.levels[0].width > self.max_dimension
                || image.levels[0].height > self.max_dimension
        }) {
            return Err(error(
                "GLB texture exceeds this adapter's maximum dimension",
            ));
        }
        let vertices: usize = parsed.primitives.iter().map(|p| p.vertices.len()).sum();
        let indices: usize = parsed.primitives.iter().map(|p| p.indices.len()).sum();
        let current_parts: usize = self.assets.values().map(|a| a.parts.len()).sum();
        if current_parts.saturating_add(parsed.primitives.len()) > 8192 {
            return Err(error(
                "Mesh cache including staged import exceeds 8,192 primitive parts",
            ));
        }
        // Account for GPU vertex/index data plus retained CPU picking geometry. Source size alone
        // is insufficient: many scene nodes can instance a compact accessor into expanded geometry.
        let resident_bytes =
            vertices * (std::mem::size_of::<Vertex>() + std::mem::size_of::<Vec3>()) + indices * 8;
        let prior_resident: usize = self.assets.values().map(|a| a.resident_bytes).sum();
        if resident_bytes + prior_resident > 128 * 1024 * 1024 {
            return Err(error(
                "Renderer mesh cache exceeds 128 MiB of resident CPU/GPU geometry; remove unused meshes first",
            ));
        }
        let metadata=serde_json::json!({"asset_id":asset_id,"bounds_min":parsed.min.to_array(),"bounds_max":parsed.max.to_array(),"primitives":parsed.primitives.len(),"vertices":vertices,"triangles":indices/3,"textures":parsed.textures.len(),"images":parsed.images.len(),"texture_gpu_bytes":texture_bytes,"warnings":parsed.warnings}).to_string();
        let views: BTreeMap<usize, wgpu::TextureView> = parsed
            .images
            .iter()
            .map(|(id, image)| (*id, texture_gpu::upload(&self.device, &self.queue, image)))
            .collect();
        let textures = parsed
            .textures
            .into_iter()
            .map(|(id, descriptor)| {
                (
                    id,
                    texture_gpu::bind(
                        &self.device,
                        &self.texture_layout,
                        &views[&descriptor.image],
                        descriptor.sampler,
                    ),
                )
            })
            .collect();
        let parts = parsed
            .primitives
            .into_iter()
            .map(|p| {
                let mut part = mesh(
                    &self.device,
                    p.vertices,
                    p.indices,
                    p.color,
                    p.roughness,
                    p.metallic,
                );
                part.color_texture = p.color_texture;
                part.has_uv = p.has_uv;
                part
            })
            .collect();
        self.assets.insert(
            asset_id.into(),
            Asset {
                parts,
                min: parsed.min,
                max: parsed.max,
                bytes: bytes.len(),
                resident_bytes,
                textures,
                texture_bytes,
            },
        );
        Ok(metadata)
    }
    /// Import one PNG/JPEG base-color image. Upload is atomic with respect to the existing cache.
    pub fn import_texture(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, JsValue> {
        if asset_id.len() != 64
            || !asset_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(error(
                "Texture asset ID must be a 64-character lowercase SHA-256 identifier",
            ));
        }
        let image = texture::decode(bytes).map_err(error)?;
        self.check_texture_budget(image.bytes(), 3)?;
        let first = &image.levels[0];
        if first.width > self.max_dimension || first.height > self.max_dimension {
            return Err(error("Texture exceeds this adapter's maximum dimension"));
        }
        let metadata = serde_json::json!({"asset_id":asset_id,"width":first.width,"height":first.height,"mip_levels":image.levels.len(),"gpu_bytes":image.bytes(),"color_space":"sRGB","has_alpha":image.has_alpha,"warnings":if image.has_alpha { vec!["Alpha is ignored by opaque materials"] } else { vec![] }}).to_string();
        let view = texture_gpu::upload(&self.device, &self.queue, &image);
        let group = texture_gpu::bind(
            &self.device,
            &self.texture_layout,
            &view,
            texture::Sampler::default(),
        );
        let sampler = |linear| texture::Sampler {
            u: texture::Wrap::Clamp,
            v: texture::Wrap::Clamp,
            mag_linear: linear,
            min_linear: linear,
            mip_linear: false,
            mipmaps: false,
        };
        let sprite_nearest =
            texture_gpu::bind(&self.device, &self.texture_layout, &view, sampler(false));
        let sprite_linear =
            texture_gpu::bind(&self.device, &self.texture_layout, &view, sampler(true));
        self.textures.insert(
            asset_id.into(),
            TextureAsset {
                group,
                sprite_nearest,
                sprite_linear,
                bytes: image.bytes(),
            },
        );
        Ok(metadata)
    }
    pub fn remove_texture(&mut self, asset_id: &str) {
        self.textures.remove(asset_id);
    }
    pub fn missing_textures(&self, simulation: &WasmSimulation) -> String {
        let missing: BTreeSet<String> = simulation
            .simulation
            .presentation()
            .iter()
            .flat_map(|e| {
                [
                    e.color_texture.as_ref(),
                    e.sprite.as_ref().map(|s| &s.texture),
                    e.tilemap.as_ref().map(|m| &m.texture),
                ]
                .into_iter()
                .flatten()
            })
            .filter(|id| !self.textures.contains_key(*id))
            .cloned()
            .collect();
        serde_json::json!(missing).to_string()
    }
    pub fn remove_mesh(&mut self, asset_id: &str) {
        self.assets.remove(asset_id);
    }
    pub fn missing_assets(&self, simulation: &WasmSimulation) -> String {
        let missing: BTreeSet<String> = simulation
            .simulation
            .presentation()
            .iter()
            .filter_map(|e| e.mesh_id.as_ref())
            .filter(|id| !self.assets.contains_key(*id))
            .cloned()
            .collect();
        serde_json::json!(missing).to_string()
    }
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), JsValue> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        if width > self.max_dimension || height > self.max_dimension {
            return Err(error(format!(
                "Canvas exceeds adapter limit {}",
                self.max_dimension
            )));
        }
        if self.config.width != width || self.config.height != height {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.device, &self.config);
            self.depth = texture_view(
                &self.device,
                width,
                height,
                wgpu::TextureFormat::Depth24Plus,
                false,
                "Scene depth",
            );
            (self.scene_color, self.scene_color_group) =
                sprites_gpu::scene_target(&self.device, &self.present_layout, width, height);
            self.update_camera();
        }
        Ok(())
    }
    /// Canvas coordinates are normalized [0,1], origin top left. Equal-distance ties sort by entity ID.
    pub fn pick(&self, simulation: &WasmSimulation, nx: f32, ny: f32) -> String {
        if !nx.is_finite() || !ny.is_finite() {
            return String::new();
        }
        let (origin, direction) = self.camera.ray(self.aspect(), nx, ny);
        let entities = simulation.simulation.presentation();
        if let Ok(quads) = sprites::quads(&entities)
            && let Some(id) = sprites::pick(&quads, origin, direction)
        {
            return id.to_owned();
        }
        let mut best = (f32::INFINITY, String::new());
        for entity in entities {
            if !entity.active {
                continue;
            }
            let inverse = entity_matrix(&entity).inverse();
            let o = inverse.transform_point3(origin);
            let d = inverse.transform_vector3(direction);
            let distance = if let Some(asset_id) = &entity.mesh_id {
                self.assets.get(asset_id).and_then(|asset| {
                    ray_bounds(o, d, asset.min, asset.max)?;
                    asset
                        .parts
                        .iter()
                        .flat_map(|p| {
                            p.triangles.as_chunks::<3>().0.iter().filter_map(|t| {
                                ray_triangle(
                                    o,
                                    d,
                                    p.positions[t[0] as usize],
                                    p.positions[t[1] as usize],
                                    p.positions[t[2] as usize],
                                )
                            })
                        })
                        .min_by(f32::total_cmp)
                })
            } else if entity.kind == "sphere" {
                ray_sphere(o, d)
            } else if entity.kind == "box" {
                ray_bounds(o, d, Vec3::splat(-0.5), Vec3::splat(0.5))
            } else {
                None
            };
            if let Some(distance) = distance
                && (distance < best.0 || (distance == best.0 && entity.id < best.1))
            {
                best = (distance, entity.id);
            }
        }
        best.1
    }
    pub fn gizmo_hit(&self, simulation: &WasmSimulation, nx: f32, ny: f32) -> String {
        if !self.gizmos || !nx.is_finite() || !ny.is_finite() {
            return String::new();
        }
        let entities = simulation.simulation.presentation();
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
        simulation: &WasmSimulation,
        axis: &str,
        start_x: f32,
        start_y: f32,
        end_x: f32,
        end_y: f32,
    ) -> Result<String, JsValue> {
        finite_pair(start_x, start_y)?;
        finite_pair(end_x, end_y)?;
        let axis = match axis {
            "x" => Vec3::X,
            "y" => Vec3::Y,
            "z" => Vec3::Z,
            _ => return Err(error("Gizmo axis must be x, y, or z")),
        };
        let entities = simulation.simulation.presentation();
        let entity = entities
            .iter()
            .find(|e| e.id == self.selected)
            .ok_or_else(|| error("No selected entity"))?;
        let origin = Vec3::from_array(entity.translation);
        let measure = |nx, ny| {
            let (ro, rd) = self.camera.ray(self.aspect(), nx, ny);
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
    pub fn draw(&mut self, simulation: &WasmSimulation) -> Result<(), JsValue> {
        self.draw_entities(&simulation.simulation.presentation())
    }
}

impl ArenaRenderer {
    fn check_texture_budget(&self, additional: usize, bindings: usize) -> Result<(), JsValue> {
        // Include replaced entries: old resources stay alive until the new import is complete.
        let current: usize = self.textures.values().map(|a| a.bytes).sum::<usize>()
            + self.assets.values().map(|a| a.texture_bytes).sum::<usize>();
        if additional.saturating_add(current) > texture::MAX_TEXTURE_CACHE_BYTES {
            return Err(error(
                "Texture GPU cache including staged replacement exceeds 128 MiB; remove unused assets first",
            ));
        }
        let current_bindings = self.textures.len() * 3
            + self
                .assets
                .values()
                .map(|a| a.textures.len())
                .sum::<usize>();
        if bindings.saturating_add(current_bindings) > 2048 {
            return Err(error(
                "Texture cache including staged import exceeds 2,048 material bindings",
            ));
        }
        Ok(())
    }
    fn external_texture(&self, id: Option<&str>) -> Result<TextureKey, JsValue> {
        match id {
            Some(id) if self.textures.contains_key(id) => Ok(TextureKey::External(id.into())),
            Some(id) => Err(error(format!(
                "Texture asset {id} is not loaded. Import PNG/JPEG bytes before drawing."
            ))),
            None => Ok(TextureKey::White),
        }
    }
    fn texture_group(&self, key: &TextureKey) -> &wgpu::BindGroup {
        match key {
            TextureKey::White => &self.white_texture,
            TextureKey::External(id) => &self.textures[id].group,
            TextureKey::Embedded(id, index) => &self.assets[id].textures[index],
        }
    }

    fn aspect(&self) -> f32 {
        self.config.width as f32 / self.config.height as f32
    }
    fn update_camera(&mut self) {
        self.view_projection = self.camera.matrix(self.aspect());
    }
    fn project(&self, point: Vec3) -> Option<Vec2> {
        let p = self.view_projection * point.extend(1.0);
        if p.w <= 0.0 {
            return None;
        }
        let ndc = p.truncate() / p.w;
        Some(Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5))
    }
    fn gizmo_scale(&self, origin: Vec3) -> f32 {
        if self.camera.perspective {
            (self.camera.eye().distance(origin) * 0.13).max(0.05)
        } else {
            self.camera.ortho_height * 0.14
        }
    }
    fn bounds(&self, entity: &RenderEntity) -> Option<(Vec3, Vec3)> {
        if let Some(bounds) = sprites::local_bounds(entity) {
            return Some(bounds);
        }
        if let Some(id) = &entity.mesh_id {
            self.assets.get(id).map(|a| (a.min, a.max))
        } else if entity.kind == "box" || entity.kind == "sphere" {
            Some((Vec3::splat(-0.5), Vec3::splat(0.5)))
        } else {
            None
        }
    }
    fn apply_follow_camera(&mut self, simulation: &WasmSimulation) -> bool {
        let Ok(Some(view)) =
            engine_features::follow_camera_view(simulation.simulation.engine().world())
        else {
            return false;
        };
        self.camera = Camera {
            target: Vec3::from_array(view.target),
            yaw: view.yaw,
            pitch: view.pitch,
            distance: view.distance,
            perspective: true,
            flat_2d: false,
            fov_y: view.fov_y,
            near: view.near,
            far: view.far,
            ..Camera::default()
        };
        self.update_camera();
        true
    }
    fn apply_scene_camera(&mut self, entities: &[RenderEntity]) -> bool {
        let Some(entity) = entities.iter().find(|e| e.active && e.camera2d.is_some()) else {
            return false;
        };
        let settings = entity.camera2d.as_ref().unwrap();
        self.camera = Camera::authored_2d(
            entity_matrix(entity).transform_point3(Vec3::ZERO),
            settings.height,
            settings.minimum_width,
            settings.viewport_insets,
            [
                self.canvas.client_width().max(1) as f32,
                self.canvas.client_height().max(1) as f32,
            ],
            self.aspect(),
        );
        self.update_camera();
        true
    }
    fn scene_bounds(&self, entities: &[RenderEntity]) -> (Vec3, Vec3) {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for e in entities.iter().filter(|e| e.active) {
            if let Some((lo, hi)) = self.bounds(e) {
                for point in corners(lo, hi) {
                    let p = entity_matrix(e).transform_point3(point);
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
    fn geometry(&self, key: &Geometry) -> &Mesh {
        match key {
            Geometry::Cube => &self.cube,
            Geometry::Sphere => &self.sphere,
            Geometry::Asset(id, index) => &self.assets[id].parts[*index],
        }
    }
    fn draw_entities(&mut self, entities: &[RenderEntity]) -> Result<(), JsValue> {
        if let Ok(slot) = self.fault.lock()
            && let Some(message) = slot.as_ref()
        {
            return Err(error(message));
        }
        let sprite_quads = sprites::quads(entities).map_err(error)?;
        let mut sprite_batches: Vec<(&str, bool, u32, u32)> = Vec::new();
        for (index, quad) in sprite_quads.iter().enumerate() {
            if !self.textures.contains_key(quad.texture) {
                return Err(error(format!(
                    "Sprite texture {} is not loaded",
                    quad.texture
                )));
            }
            if let Some(last) = sprite_batches.last_mut()
                && last.0 == quad.texture
                && last.1 == quad.linear
            {
                last.3 = index as u32 + 1;
                continue;
            }
            sprite_batches.push((quad.texture, quad.linear, index as u32, index as u32 + 1));
        }
        self.sprite_count = sprite_quads.len() as u32;
        self.sprite_batch_count = sprite_batches.len() as u32;
        if sprite_quads.len() > self.sprite_capacity {
            self.sprite_capacity = sprite_quads.len().next_power_of_two();
            self.sprite_buffer = sprites_gpu::instance_buffer(&self.device, self.sprite_capacity);
        }
        if !sprite_quads.is_empty() {
            let instances: Vec<_> = sprite_quads.iter().map(|q| q.instance).collect();
            self.queue
                .write_buffer(&self.sprite_buffer, 0, bytemuck::cast_slice(&instances));
        }
        let mut groups: BTreeMap<(Geometry, TextureKey), Vec<Instance>> = BTreeMap::new();
        for e in entities.iter().filter(|e| e.active) {
            if let Some(id) = &e.mesh_id {
                let asset = self.assets.get(id).ok_or_else(|| {
                    error(format!(
                        "Mesh asset {id} is not loaded. Import its GLB bytes before drawing."
                    ))
                })?;
                for (index, part) in asset.parts.iter().enumerate() {
                    let (color, roughness, metallic) = if e.material_override {
                        (e.color, e.roughness, e.metallic)
                    } else {
                        (part.color, part.roughness, part.metallic)
                    };
                    let texture = if e.material_override {
                        self.external_texture(e.color_texture.as_deref())?
                    } else {
                        part.color_texture
                            .map(|i| TextureKey::Embedded(id.clone(), i))
                            .unwrap_or(TextureKey::White)
                    };
                    if texture != TextureKey::White && !part.has_uv {
                        return Err(error(format!(
                            "Mesh {id} primitive {index} has no UV0 coordinates for the assigned texture"
                        )));
                    }
                    groups
                        .entry((Geometry::Asset(id.clone(), index), texture))
                        .or_default()
                        .push(Instance::new(e, color, roughness, metallic));
                }
            } else {
                let key = match e.kind.as_str() {
                    "box" => Geometry::Cube,
                    "sphere" => Geometry::Sphere,
                    _ => continue,
                };
                groups
                    .entry((key, self.external_texture(e.color_texture.as_deref())?))
                    .or_default()
                    .push(Instance::new(e, e.color, e.roughness, e.metallic));
            }
        }
        let mut instances = Vec::new();
        let mut batches = Vec::new();
        for ((geometry, texture), group) in groups {
            let start = instances.len() as u32;
            instances.extend(group);
            batches.push(Batch {
                texture,
                geometry,
                start,
                end: instances.len() as u32,
            });
        }
        if instances.len() > 50_000 {
            return Err(error(
                "Renderer exceeds the 50,000 primitive-instance budget",
            ));
        }
        if instances.len() > self.instance_capacity {
            self.instance_capacity = instances.len().next_power_of_two();
            self.instance_buffer = instance_buffer(&self.device, self.instance_capacity);
        }
        if !instances.is_empty() {
            self.queue
                .write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&instances));
        }
        let (min, max) = self.scene_bounds(entities);
        let center = (min + max) * 0.5;
        let radius = ((max - min).length() * 0.5).max(2.);
        let light_eye = center + self.light_direction * (radius * 2. + 10.);
        let light_up = if self.light_direction.y.abs() > 0.98 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        let light_projection =
            Mat4::orthographic_rh(-radius, radius, -radius, radius, 0.1, radius * 4. + 20.)
                * Mat4::look_at_rh(light_eye, center, light_up);
        let uniforms = Uniforms {
            view_projection: self.view_projection.to_cols_array_2d(),
            light_projection: light_projection.to_cols_array_2d(),
            eye: self.camera.eye().extend(1.).to_array(),
            light_direction: self.light_direction.extend(0.).to_array(),
            light_color: self.light_color.extend(0.).to_array(),
            ambient_exposure: self.ambient.extend(self.exposure).to_array(),
            fog_color_density: self.fog_color.extend(self.fog_density).to_array(),
            settings: [
                1. / self.shadow_size as f32,
                0., // All scene blending happens in the sRGB offscreen target's linear space.
                if self.shadows { 1. } else { 0. },
                0.,
            ],
        };
        self.queue
            .write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&uniforms));
        let (mut lines, grid_count) = self.editor_lines(entities);
        if lines.len() > 4096 {
            lines.truncate(4096);
        }
        if !lines.is_empty() {
            self.queue
                .write_buffer(&self.line_buffer, 0, bytemuck::cast_slice(&lines));
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                return Err(error("GPU surface lost. Save scene changes and reload."));
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(error("GPU surface validation failed; see browser console"));
            }
        };
        let view = frame.texture.create_view(&Default::default());
        // The scene target decodes/encodes sRGB around blending on both browser backends.
        let clear_channel = |value: f64| {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Scene frame"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Directional shadow depth"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if self.shadows {
                pass.set_pipeline(&self.shadow_pipeline);
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
                for batch in &batches {
                    let mesh = self.geometry(&batch.geometry);
                    pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..mesh.count, 0, batch.start..batch.end);
                }
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Lit scene and editor overlays"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene_color,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear_channel(0.04),
                            g: clear_channel(0.055),
                            b: clear_channel(0.08),
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            // The editor grid is a background reference. Draw it first without depth writes so
            // opaque geometry covers it consistently, including low-precision WebGL depth paths.
            if grid_count > 0 {
                pass.set_pipeline(&self.line_pipeline);
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.set_vertex_buffer(0, self.line_buffer.slice(..));
                pass.draw(0..grid_count, 0..1);
            }
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.camera_group, &[]);
            pass.set_bind_group(1, &self.shadow_group, &[]);
            pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
            for batch in &batches {
                pass.set_bind_group(2, self.texture_group(&batch.texture), &[]);
                let mesh = self.geometry(&batch.geometry);
                pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.count, 0, batch.start..batch.end);
            }
            if !sprite_batches.is_empty() {
                pass.set_pipeline(&self.sprite_pipeline);
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
                for (id, linear, start, end) in sprite_batches {
                    let texture = &self.textures[id];
                    pass.set_bind_group(
                        1,
                        if linear {
                            &texture.sprite_linear
                        } else {
                            &texture.sprite_nearest
                        },
                        &[],
                    );
                    pass.draw(0..6, start..end);
                }
            }
            if lines.len() as u32 > grid_count {
                pass.set_vertex_buffer(0, self.line_buffer.slice(..));
                pass.set_pipeline(&self.overlay_pipeline);
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.draw(grid_count..lines.len() as u32, 0..1);
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Present linear-blended scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.present_pipeline);
            pass.set_bind_group(0, &self.scene_color_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        self.frame_count = self.frame_count.wrapping_add(1);
        Ok(())
    }
    fn editor_lines(&self, entities: &[RenderEntity]) -> (Vec<LineVertex>, u32) {
        let mut lines = Vec::new();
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
                    &mut lines,
                    Vec3::new(x, -0.002, center.z - extent),
                    Vec3::new(x, -0.002, center.z + extent),
                    if x.abs() < unit * 0.01 {
                        [0.12, 0.23, 0.38]
                    } else {
                        a
                    },
                );
                line(
                    &mut lines,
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
            for vertex in &mut lines {
                vertex.position = [vertex.position[0], vertex.position[2], -0.002];
            }
        }
        let grid_count = lines.len() as u32;
        if let Some(entity) = entities.iter().find(|e| e.id == self.selected && e.active) {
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
                    line(&mut lines, points[a], points[b], [1., 0.59, 0.12]);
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
                    line(&mut lines, origin, tip, color);
                    line(
                        &mut lines,
                        tip,
                        tip - axis * size * 0.18 + side * size * 0.07,
                        color,
                    );
                    line(
                        &mut lines,
                        tip,
                        tip - axis * size * 0.18 - side * size * 0.07,
                        color,
                    );
                }
            }
        }
        (lines, grid_count)
    }
}

fn finite_pair(x: f32, y: f32) -> Result<(), JsValue> {
    if !x.is_finite() || !y.is_finite() || x.abs() > 100_000. || y.abs() > 100_000. {
        Err(error("Coordinates must be finite and bounded"))
    } else {
        Ok(())
    }
}
fn parse_vector(json: &str) -> Result<Vec3, JsValue> {
    let value = serde_json::from_str(json).map_err(error)?;
    camera::vector(&value).map_err(error)
}

fn corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|i| {
        Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        )
    })
}
fn line(lines: &mut Vec<LineVertex>, a: Vec3, b: Vec3, color: [f32; 3]) {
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
fn ray_bounds(o: Vec3, d: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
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
fn ray_sphere(o: Vec3, d: Vec3) -> Option<f32> {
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
fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let edge1 = b - a;
    let edge2 = c - a;
    let h = d.cross(edge2);
    let det = edge1.dot(h);
    if det.abs() < 1e-8 {
        return None;
    }
    let inv = 1. / det;
    let s = o - a;
    let u = inv * s.dot(h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(edge1);
    let v = inv * d.dot(q);
    if v < 0. || u + v > 1. {
        return None;
    }
    let t = inv * edge2.dot(q);
    if t >= 0. { Some(t) } else { None }
}
fn instance_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Scene instance transforms and materials"),
        size: (count * std::mem::size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
fn texture_view(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    sampled: bool,
    label: &str,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | if sampled {
                    wgpu::TextureUsages::TEXTURE_BINDING
                } else {
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
        })
        .create_view(&Default::default())
}
fn mesh(
    device: &wgpu::Device,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    color: [f32; 3],
    roughness: f32,
    metallic: f32,
) -> Mesh {
    Mesh {
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mesh vertices"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mesh indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        }),
        count: indices.len() as u32,
        positions: vertices
            .iter()
            .map(|v| Vec3::from_array(v.position))
            .collect(),
        triangles: indices,
        color,
        roughness,
        metallic,
        color_texture: None,
        has_uv: true,
    }
}
fn geometry_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    shadow: bool,
) -> wgpu::RenderPipeline {
    let targets = [Some(wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let vertex_attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,11=>Float32x2];
    let instance_attributes = wgpu::vertex_attr_array![2=>Float32x4,3=>Float32x4,4=>Float32x4,5=>Float32x4,6=>Float32x4,7=>Float32x4,8=>Float32x4,9=>Float32x4,10=>Float32x4];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if shadow {
            "Shadow caster pipeline"
        } else {
            "GGX scene pipeline"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(if shadow {
                "vertex_shadow"
            } else {
                "vertex_main"
            }),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attributes,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attributes,
                }),
            ],
        },
        fragment: if shadow {
            None
        } else {
            Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fragment_main"),
                compilation_options: Default::default(),
                targets: &targets,
            })
        },
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: if shadow {
                wgpu::TextureFormat::Depth32Float
            } else {
                wgpu::TextureFormat::Depth24Plus
            },
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: if shadow {
                wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.,
                    clamp: 0.,
                }
            } else {
                Default::default()
            },
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
fn line_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    overlay: bool,
) -> wgpu::RenderPipeline {
    line_pipeline_fn(device, shader, layout, format, overlay)
}
fn line_pipeline_fn(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    overlay: bool,
) -> wgpu::RenderPipeline {
    let attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if overlay {
            "Selection and transform axes"
        } else {
            "World grid"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex_line"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<LineVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment_line"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_write_enabled: Some(false),
            depth_compare: Some(if overlay {
                wgpu::CompareFunction::Always
            } else {
                // Equal quantized depth belongs to the opaque scene surface, not the editor grid.
                wgpu::CompareFunction::Less
            }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
