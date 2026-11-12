//! F5 (`docs/mobile-hosts.md`, BETA-E5): presentation faults degrade instead of quarantining.
//!
//! A package resource that passed prepare admission and then cannot be had (absent from the index
//! at runtime, unreadable or changed after prepare, failing decode, or refused by the device) is
//! recorded here once per id and left out of the frame. One set lives on the mobile host for the
//! whole process, so a device loss (which rebuilds `Resources`) neither forgets a fault nor logs it
//! again. Everything here reads `&Engine` data or `&[RenderEntity]` and never touches simulation
//! state.
#![cfg_attr(not(feature = "mobile"), allow(dead_code))]
use crate::native_ui::{NativeUiImage, NativeUiImages};
use engine_core::RenderEntity;
use engine_render::SceneRenderer;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
};

/// The report keeps at most this many entries; `presentation_faults_dropped` counts the rest.
const MAX_REPORT_ENTRIES: usize = 64;
/// C1's limit is 50 lines per second, so one frame never flushes more than this.
pub(crate) const MAX_LINES_PER_FRAME: usize = 8;
const MAX_REASON_BYTES: usize = 160;

/// The fault set shared by the host and its `Resources`.
pub(crate) type Shared = Arc<Mutex<PresentationFaults>>;

pub(crate) fn shared() -> Shared {
    Arc::new(Mutex::new(PresentationFaults::default()))
}
/// Lock the set; a poisoned lock still holds a usable set.
pub(crate) fn lock(faults: &Shared) -> MutexGuard<'_, PresentationFaults> {
    faults
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Entry {
    id: String,
    kind: String,
    action: &'static str,
    reason: String,
    frame: u64,
}

/// The lab's `presentation_faults` request (decision 7): the first worker result of each listed
/// kind is replaced by `Err("lab_injected")`.
struct Injection {
    requested: Vec<String>,
    pending: BTreeSet<String>,
    applied: Vec<(String, String)>,
}

pub(crate) struct PresentationFaults {
    /// Degraded ids and their kinds.
    degraded: BTreeMap<String, String>,
    entries: Vec<Entry>,
    dropped: u64,
    queue: VecDeque<String>,
    /// Audio ids already logged as `not_resident`.
    not_resident: BTreeSet<String>,
    injection: Option<Injection>,
    /// The one image every degraded UI texture paints as (shared, so its identity is stable).
    placeholder: Arc<NativeUiImage>,
    frame: u64,
}
impl Default for PresentationFaults {
    fn default() -> Self {
        Self {
            degraded: BTreeMap::new(),
            entries: Vec::new(),
            dropped: 0,
            queue: VecDeque::new(),
            not_resident: BTreeSet::new(),
            injection: None,
            placeholder: Arc::new(NativeUiImage::placeholder()),
            frame: 0,
        }
    }
}

impl PresentationFaults {
    /// The host frame counter, stamped on new entries.
    pub fn set_frame(&mut self, frame: u64) {
        self.frame = frame;
    }
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.degraded.is_empty()
    }
    pub fn contains(&self, id: &str) -> bool {
        self.degraded.contains_key(id)
    }

    /// Degrade `id`. The first record of an id returns its log line (also queued for `take_lines`);
    /// later records return `None`. A clip already listed as `not_resident` is degraded without a
    /// second line, so each id keeps exactly one.
    pub fn record(&mut self, id: &str, kind: &str, reason: &str) -> Option<String> {
        if self.degraded.contains_key(id) {
            return None;
        }
        self.degraded.insert(id.to_owned(), kind.to_owned());
        if self.not_resident.contains(id) {
            return None;
        }
        Some(self.log(id, kind, action_of(kind), reason))
    }
    /// An audio clip that is in the package but was not resident when a sync needed it: logged
    /// once, listed, and not degraded, so it plays once it arrives.
    pub fn record_not_resident(&mut self, id: &str) -> Option<String> {
        if self.degraded.contains_key(id) || !self.not_resident.insert(id.to_owned()) {
            return None;
        }
        Some(self.log(id, "audio", "silent", "not_resident"))
    }
    fn log(&mut self, id: &str, kind: &str, action: &'static str, reason: &str) -> String {
        let reason = bounded_reason(reason);
        let line =
            format!("presentation_fault kind={kind} id={id} action={action} reason={reason}");
        if self.entries.len() < MAX_REPORT_ENTRIES {
            self.entries.push(Entry {
                id: id.to_owned(),
                kind: kind.to_owned(),
                action,
                reason,
                frame: self.frame,
            });
        } else {
            self.dropped += 1;
        }
        self.queue.push_back(line.clone());
        line
    }
    /// Up to `MAX_LINES_PER_FRAME` queued log lines, and no more than `budget` (what C1's window
    /// still allows); the rest stay queued for a later frame.
    pub fn take_lines(&mut self, budget: usize) -> Vec<String> {
        let count = self.queue.len().min(MAX_LINES_PER_FRAME).min(budget);
        self.queue.drain(..count).collect()
    }

    /// Arm the lab injection: one `Err("lab_injected")` per listed kind.
    pub fn inject(&mut self, kinds: &[String]) {
        if !kinds.is_empty() {
            self.injection = Some(Injection {
                requested: kinds.to_vec(),
                pending: kinds.iter().cloned().collect(),
                applied: Vec::new(),
            });
        }
    }
    /// Whether the worker result for `id` (of `kind`) is the injected one.
    pub fn take_injection(&mut self, kind: &str, id: &str) -> bool {
        let Some(injection) = self.injection.as_mut() else {
            return false;
        };
        if !injection.pending.remove(kind) {
            return false;
        }
        injection.applied.push((kind.to_owned(), id.to_owned()));
        true
    }

    /// The development report's keys (D1).
    pub fn report_json(&self) -> Value {
        let mut report = json!({
            "presentation_faults": self.entries.iter().map(|entry| json!({
                "id": entry.id, "kind": entry.kind, "action": entry.action,
                "reason": entry.reason, "frame": entry.frame,
            })).collect::<Vec<_>>(),
            "presentation_faults_dropped": self.dropped,
        });
        if let Some(injection) = &self.injection {
            report["presentation_fault_injection"] = json!({
                "requested": injection.requested,
                "applied": injection.applied.iter()
                    .map(|(kind, id)| json!({"kind": kind, "id": id})).collect::<Vec<_>>(),
            });
        }
        report
    }

    /// The UI images with a placeholder for every degraded texture. Borrowed while none is.
    pub fn ui_images<'a>(&self, images: &'a NativeUiImages) -> Cow<'a, NativeUiImages> {
        let textures: Vec<_> = self
            .degraded
            .iter()
            .filter(|(id, kind)| kind.as_str() == "texture" && !images.contains_key(*id))
            .map(|(id, _)| id.clone())
            .collect();
        if textures.is_empty() {
            return Cow::Borrowed(images);
        }
        let mut images = images.clone();
        for id in textures {
            images.insert(id, self.placeholder.clone());
        }
        Cow::Owned(images)
    }

    /// The rows a frame draws. Borrowed while no degraded id is referenced (decision 10): one
    /// whole-slice `render_asset_ids` call decides, then rows are filtered one by one.
    ///
    /// A row that references a degraded mesh, material program, instance table, sprite or tilemap
    /// atlas, decal, terrain texture or GPU-particle texture is skipped. A degraded material map
    /// is cleared on the row's copy, which then draws with its flat colour. A configuration row
    /// (pipeline, environment, probe, lightmap or light) is never skipped: its degraded textures
    /// and effect programs are cleared, and if it still references one, its drawable parts go.
    pub fn filter_rows<'a>(
        &self,
        rows: &'a [RenderEntity],
        renderer: &SceneRenderer,
    ) -> Cow<'a, [RenderEntity]> {
        if self.degraded.is_empty() || !self.references(renderer, rows) {
            return Cow::Borrowed(rows);
        }
        let mut kept = Vec::with_capacity(rows.len());
        // Rows that no longer draw: a decal aimed at one of them would fail the frame.
        let mut lost = BTreeSet::new();
        for row in rows {
            if !self.references(renderer, std::slice::from_ref(row)) {
                kept.push(row.clone());
                continue;
            }
            let mut copy = row.clone();
            self.clear_maps(&mut copy);
            if is_configuration(&copy) {
                if self.references(renderer, std::slice::from_ref(&copy)) {
                    self.drop_effects(renderer, &mut copy);
                }
                if self.references(renderer, std::slice::from_ref(&copy)) {
                    strip_drawables(&mut copy);
                    lost.insert(copy.id.clone());
                }
                kept.push(copy);
            } else if !self.references(renderer, std::slice::from_ref(&copy)) {
                kept.push(copy);
            } else {
                lost.insert(copy.id.clone());
            }
        }
        if !lost.is_empty() {
            for row in &mut kept {
                if row
                    .decal
                    .as_ref()
                    .is_some_and(|d| lost.contains(&d.receiver))
                {
                    row.decal = None;
                }
            }
        }
        Cow::Owned(kept)
    }
    /// Whether any of `rows` references a degraded id, by the renderer's own reference function.
    fn references(&self, renderer: &SceneRenderer, rows: &[RenderEntity]) -> bool {
        let Ok(sets) = serde_json::from_str::<BTreeMap<String, Vec<String>>>(
            &renderer.render_asset_ids(rows, Vec::new()),
        ) else {
            return false;
        };
        sets.values()
            .flatten()
            .any(|id| self.degraded.contains_key(id))
    }
    /// Drop each post effect whose own references include a degraded id: its program, or a
    /// texture that program binds. Each effect is probed on a copy of the row that carries
    /// nothing but that one effect, so an id the row shares elsewhere cannot hide it.
    fn drop_effects(&self, renderer: &SceneRenderer, row: &mut RenderEntity) {
        let Some(pipeline) = row.render_pipeline.as_mut() else {
            return;
        };
        let effects = std::mem::take(&mut pipeline.post.effects);
        let mut probe = row.clone();
        strip_drawables(&mut probe);
        probe.color_texture = None;
        probe.material_features = None;
        probe.light2d_receiver = None;
        probe.environment_lighting = None;
        probe.reflection_probe = None;
        probe.lightmap = None;
        let mut kept = Vec::with_capacity(effects.len());
        for effect in effects {
            let post = &mut probe
                .render_pipeline
                .as_mut()
                .expect("the probe is a copy of a pipeline row")
                .post;
            post.lut = None;
            post.effects = vec![effect.clone()];
            if !self.references(renderer, std::slice::from_ref(&probe)) {
                kept.push(effect);
            }
        }
        if let Some(pipeline) = row.render_pipeline.as_mut() {
            pipeline.post.effects = kept;
        }
    }
    fn degraded_opt(&self, id: &mut Option<String>) {
        if id.as_ref().is_some_and(|id| self.degraded.contains_key(id)) {
            *id = None;
        }
    }
    /// Clear every degraded material map and configuration texture on a row's copy.
    fn clear_maps(&self, row: &mut RenderEntity) {
        let degraded = |id: &str| self.degraded.contains_key(id);
        let base_degraded = row.color_texture.as_deref().is_some_and(degraded);
        self.degraded_opt(&mut row.color_texture);
        if let Some(features) = row.material_features.as_mut() {
            self.degraded_opt(&mut features.normal_texture);
            self.degraded_opt(&mut features.metallic_roughness_texture);
            self.degraded_opt(&mut features.emissive_texture);
            self.degraded_opt(&mut features.occlusion_texture);
            // A toon row that lost its palette, or its row_index base texture, cannot pass the
            // renderer's toon validation: it becomes a flat unlit colour instead (decision 3).
            if features.toon.as_ref().is_some_and(|toon| {
                toon.palette.as_deref().is_some_and(degraded)
                    || (base_degraded
                        && toon.texture_mode == engine_model::ToonTextureMode::RowIndex)
            }) {
                features.toon = None;
                if features.shading == engine_model::MaterialShading::Toon {
                    features.shading = engine_model::MaterialShading::Unlit;
                }
            }
        }
        if let Some(receiver) = row.light2d_receiver.as_mut() {
            self.degraded_opt(&mut receiver.normal_texture);
        }
        if row
            .environment_lighting
            .as_ref()
            .is_some_and(|v| degraded(&v.texture))
        {
            row.environment_lighting = None;
        }
        if row
            .reflection_probe
            .as_ref()
            .is_some_and(|v| degraded(&v.texture))
        {
            row.reflection_probe = None;
        }
        if row.lightmap.as_ref().is_some_and(|v| degraded(&v.texture)) {
            row.lightmap = None;
        }
        if let Some(pipeline) = row.render_pipeline.as_mut() {
            if pipeline
                .post
                .lut
                .as_ref()
                .is_some_and(|lut| lut.texture_ids().any(degraded))
            {
                pipeline.post.lut = None;
            }
            pipeline
                .post
                .effects
                .retain(|effect| !degraded(&effect.program));
        }
    }

    /// CPU particles whose texture or mesh is degraded are dropped.
    pub fn filter_particles(&self, particles: &mut Vec<engine_features::ParticleRenderInstance>) {
        if self.degraded.is_empty() {
            return;
        }
        particles.retain(|particle| {
            !particle
                .texture
                .as_ref()
                .is_some_and(|id| self.contains(id))
                && !particle.mesh.as_ref().is_some_and(|id| self.contains(id))
        });
    }
    /// Trail strips whose texture is degraded are dropped.
    pub fn filter_trails(&self, trails: &mut Vec<engine_features::TrailRenderStrip>) {
        if self.degraded.is_empty() {
            return;
        }
        trails.retain(|strip| !strip.texture.as_ref().is_some_and(|id| self.contains(id)));
    }
}

fn action_of(kind: &str) -> &'static str {
    match kind {
        "texture" => "placeholder",
        "audio" => "silent",
        _ => "skip",
    }
}

/// At most `MAX_REASON_BYTES`, cut on a character boundary, on one line.
fn bounded_reason(reason: &str) -> String {
    let mut end = reason.len().min(MAX_REASON_BYTES);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    reason[..end]
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// A row the pixel pipeline or lighting reads: skipping it would change framing, the UI grid or
/// touch mapping (decision 6).
fn is_configuration(row: &RenderEntity) -> bool {
    row.render_pipeline.is_some()
        || row.environment_lighting.is_some()
        || row.reflection_probe.is_some()
        || row.lightmap.is_some()
        || row.light.is_some()
}

/// Keep a configuration row, but draw nothing from it. A lightmap is a per-owner material key,
/// and the renderer rejects one left without 3D geometry, so it goes with the geometry.
fn strip_drawables(row: &mut RenderEntity) {
    row.mesh_id = None;
    row.procedural_mesh = None;
    row.instance_set = None;
    row.instance_burst = None;
    row.gpu_particle_emitter = None;
    row.gpu_particle_state = None;
    row.terrain = None;
    row.decal = None;
    row.surface = None;
    row.mesh_lod = None;
    row.sprite = None;
    row.tilemap = None;
    row.light2d_receiver = None;
    row.sprite_skin = None;
    row.lightmap = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    fn row(id: &str, patch: Value) -> RenderEntity {
        let mut value = json!({
            "id": id, "label": id, "kind": "mesh", "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0], "role": "prop", "active": true,
        });
        for (key, field) in patch.as_object().unwrap() {
            value[key] = field.clone();
        }
        serde_json::from_value(value).unwrap()
    }
    fn renderer() -> SceneRenderer {
        pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap()
    }
    fn bytes(rows: &[RenderEntity]) -> Vec<Vec<u8>> {
        rows.iter()
            .map(|r| serde_json::to_vec(r).unwrap())
            .collect()
    }

    #[test]
    fn record_logs_once() {
        let mut faults = PresentationFaults::default();
        let line = faults
            .record(A, "mesh", "Resource content changed")
            .unwrap();
        assert_eq!(
            line,
            format!(
                "presentation_fault kind=mesh id={A} action=skip reason=Resource content changed"
            )
        );
        assert!(faults.record(A, "mesh", "again").is_none());
        assert!(faults.contains(A) && !faults.is_empty());
        assert_eq!(faults.take_lines(50).len(), 1);
        assert!(faults.take_lines(50).is_empty());
        let report = faults.report_json();
        assert_eq!(report["presentation_faults"].as_array().unwrap().len(), 1);
        assert_eq!(report["presentation_faults_dropped"], 0);
        // A clip that is merely not resident is listed once and never degraded.
        assert!(faults.record_not_resident(B).is_some());
        assert!(faults.record_not_resident(B).is_none());
        assert!(!faults.contains(B));
        // If that clip later fails, it is degraded without a second line (EI-771).
        assert!(faults.record(B, "audio", "decode").is_none());
        assert!(faults.contains(B));
        assert_eq!(faults.take_lines(50).len(), 1, "only the not_resident line");
        assert_eq!(
            faults.report_json()["presentation_faults"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // The reason is one bounded line.
        let long = "x\n".repeat(200);
        assert!(faults.record(C, "audio", &long).unwrap().len() < 300);
    }

    #[test]
    fn report_is_capped_and_lines_flush_in_batches() {
        let mut faults = PresentationFaults::default();
        for n in 0..70 {
            faults.record(&format!("{n:064x}"), "texture", "decode");
        }
        let report = faults.report_json();
        assert_eq!(report["presentation_faults"].as_array().unwrap().len(), 64);
        assert_eq!(report["presentation_faults_dropped"], 6);
        assert_eq!(faults.take_lines(50).len(), MAX_LINES_PER_FRAME);
        // A window with little budget left takes only that much and keeps the rest queued.
        assert_eq!(faults.take_lines(3).len(), 3);
        assert!(faults.take_lines(0).is_empty());
        // A burst larger than C1's 50-line window is fully emitted across frames, once each.
        let mut burst = PresentationFaults::default();
        for n in 0..120 {
            burst.record(&format!("{n:064x}"), "texture", "decode");
        }
        let mut seen = BTreeSet::new();
        let mut window = 0;
        for frame in 0..40 {
            if frame % 8 == 0 {
                window = 50; // a new 1 s window
            }
            for line in burst.take_lines(window) {
                window -= 1;
                assert!(seen.insert(line), "each line goes out once");
            }
            assert!(window <= 50);
        }
        assert_eq!(seen.len(), 120);
    }

    #[test]
    fn injection_applies_once_per_kind() {
        let mut faults = PresentationFaults::default();
        assert!(!faults.take_injection("mesh", A));
        faults.inject(&["mesh".into(), "audio".into()]);
        assert!(!faults.take_injection("texture", A));
        assert!(faults.take_injection("mesh", A));
        assert!(!faults.take_injection("mesh", B));
        let report = faults.report_json();
        assert_eq!(
            report["presentation_fault_injection"]["applied"],
            json!([{"kind": "mesh", "id": A}])
        );
    }

    #[test]
    fn empty_set_borrows() {
        let faults = PresentationFaults::default();
        let renderer = renderer();
        let rows = vec![row("a", json!({"mesh_id": A}))];
        let filtered = faults.filter_rows(&rows, &renderer);
        assert!(matches!(filtered, Cow::Borrowed(_)));
        assert!(std::ptr::eq(filtered.as_ptr(), rows.as_ptr()));
        let images = NativeUiImages::new();
        assert!(matches!(faults.ui_images(&images), Cow::Borrowed(_)));
        // A set that none of the rows references borrows as well.
        let mut faults = PresentationFaults::default();
        faults.record(C, "mesh", "decode");
        assert!(matches!(
            faults.filter_rows(&rows, &renderer),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn filter_skips_mesh_rows_and_clears_material_maps() {
        let mut renderer = renderer();
        // Two resident post-domain programs: one binds the texture that degrades, one binds none.
        let mut import = |textures: Value| {
            let bytes = serde_json::to_vec(&json!({
                "format": "engine-material-program", "version": 1, "domain": "post",
                "textures": textures,
                "source": "fn post_effect(input: PostInput) -> vec4<f32> { return screen_color(input.uv); }",
            }))
            .unwrap();
            let id = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&bytes));
            pollster::block_on(renderer.import_material_program(&id, &bytes).unwrap()).unwrap();
            id
        };
        let binds_b = import(json!({"noise": {"asset": B, "role": "data"}}));
        let clean = import(json!({}));
        let mut faults = PresentationFaults::default();
        let program = "e".repeat(64);
        for (id, kind) in [(A, "mesh"), (B, "texture"), (C, "instance_table")] {
            faults.record(id, kind, "decode");
        }
        faults.record(&program, "material_program", "compile");
        let mesh_id = "00000000-0000-4000-8000-000000000001".to_owned();
        let plain_id = "00000000-0000-4000-8000-000000000002".to_owned();
        let decal = |receiver: &str, texture: &str| {
            json!({"receiver": receiver, "texture": texture, "size": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0, 1.0], "normal_cos": 0.5, "offset": 0.001})
        };
        let plain = row(&plain_id, json!({}));
        let lut = serde_json::to_value(
            engine_model::RenderPipeline::parse_value(json!({"post": {
                "lut": {"texture": B, "size": 16},
                "effects": [{"program": binds_b}, {"program": clean}],
            }}))
            .unwrap(),
        )
        .unwrap();
        let rows = vec![
            plain.clone(),
            row(&mesh_id, json!({"mesh_id": A})),
            row("tinted", json!({"color_texture": B})),
            row(
                "table",
                json!({"instance_set": {"mesh": "d".repeat(64), "mesh_node": 0, "table": C, "visible": [0, 4]}}),
            ),
            row("config", json!({"render_pipeline": lut})),
            row("shader", json!({"surface": {"program": program}})),
            // A decal aimed at a skipped mesh row, and one aimed at a kept row.
            row(
                "mesh_decal",
                json!({"decal": decal(&mesh_id, "9".repeat(64).as_str())}),
            ),
            row(
                "plain_decal",
                json!({"decal": decal(&plain_id, "f".repeat(64).as_str())}),
            ),
        ];
        let filtered = faults.filter_rows(&rows, &renderer);
        let ids: Vec<_> = filtered.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                plain_id.as_str(),
                "tinted",
                "config",
                "mesh_decal",
                "plain_decal"
            ],
            "mesh, table and degraded-program rows are skipped"
        );
        assert!(
            filtered[3].decal.is_none(),
            "a decal whose receiver was skipped is dropped, not left to fail the frame"
        );
        assert!(filtered[4].decal.is_some(), "other decals are kept");
        assert_eq!(
            bytes(&filtered[..1]),
            bytes(&rows[..1]),
            "other rows are untouched"
        );
        assert!(filtered[1].color_texture.is_none(), "material map cleared");
        assert!(filtered[1].color == rows[2].color, "flat colour kept");
        let config = &filtered[2];
        let post = &config.render_pipeline.as_ref().unwrap().post;
        assert!(
            post.lut.is_none(),
            "configuration row kept with its LUT cleared"
        );
        assert_eq!(
            post.effects
                .iter()
                .map(|e| e.program.as_str())
                .collect::<Vec<_>>(),
            [clean.as_str()],
            "an effect whose program binds a degraded texture is dropped, the other kept"
        );
        // Without the effect drop (LUT cleared, effects kept, as before F5's fix) the pipeline
        // cannot be prepared and the handle would fault; the filtered row prepares.
        let mut unfixed = config.clone();
        unfixed.render_pipeline.as_mut().unwrap().post.effects = rows[4]
            .render_pipeline
            .as_ref()
            .unwrap()
            .post
            .effects
            .clone();
        let error = renderer
            .prepare_scene_render_pipeline(std::slice::from_ref(&unfixed))
            .err()
            .expect("the degraded texture fails the unfixed pipeline");
        assert!(
            error.contains(&format!("Texture asset {B} is not loaded")),
            "{error}"
        );
        let config_rows = vec![config.clone()];
        pollster::block_on(
            renderer
                .prepare_scene_render_pipeline(&config_rows)
                .expect("the filtered pipeline prepares"),
        )
        .unwrap();
        assert!(renderer.render_pipeline_ready(&config_rows));
        assert!(!renderer.render_pipeline_ready(std::slice::from_ref(&unfixed)));
        // The input is never edited.
        assert!(rows[2].color_texture.is_some());
    }

    /// The renderer's own validation must accept every filtered row, or the handle faults
    /// instead of degrading (F5).
    fn assert_renderer_accepts(faults: &PresentationFaults, rows: &[RenderEntity]) {
        let mut renderer = renderer();
        let filtered = faults.filter_rows(rows, &renderer);
        let owned = filtered.into_owned();
        pollster::block_on(
            renderer
                .prepare_scene_render_pipeline(&owned)
                .expect("the filtered rows prepare"),
        )
        .unwrap();
        renderer
            .draw_entities_with_trails(&owned, &[], &[])
            .expect("the filtered rows draw");
    }

    #[test]
    fn degraded_toon_rows_pass_renderer_validation() {
        let toon = |texture_mode: &str, patch: Value| {
            let mut value = json!({
                "material_features": {"shading": "toon", "toon": {
                    "thresholds": [0.5], "palette": A, "texture_mode": texture_mode,
                }},
            });
            for (key, field) in patch.as_object().unwrap() {
                value[key] = field.clone();
            }
            value
        };
        // (a) the palette itself degrades.
        let mut faults = PresentationFaults::default();
        faults.record(A, "texture", "decode");
        assert_renderer_accepts(&faults, &[row("palette", toon("none", json!({})))]);
        // (b) a row_index row whose base-colour texture degrades.
        let mut faults = PresentationFaults::default();
        faults.record(B, "texture", "decode");
        let rows = [row(
            "indexed",
            toon("row_index", json!({"color_texture": B})),
        )];
        let filtered = faults.filter_rows(&rows, &renderer());
        let features = filtered[0].material_features.as_ref().unwrap();
        assert!(features.toon.is_none() && features.shading != engine_model::MaterialShading::Toon);
        assert_renderer_accepts(&faults, &rows);
    }

    #[test]
    fn degraded_configuration_row_with_receiver_passes_renderer_validation() {
        let mut faults = PresentationFaults::default();
        faults.record(B, "texture", "decode");
        let rows = [row(
            "config",
            json!({
                "render_pipeline": {},
                "sprite": {"texture": B},
                "light2d_receiver": {},
            }),
        )];
        let filtered = faults.filter_rows(&rows, &renderer());
        assert_eq!(filtered.len(), 1, "a configuration row is kept");
        assert!(filtered[0].sprite.is_none() && filtered[0].light2d_receiver.is_none());
        assert_renderer_accepts(&faults, &rows);

        // A lightmapped owner whose geometry degrades keeps no lightmap: the renderer rejects a
        // lightmap without 3D geometry (or UV1 without a mesh) as fatal (EI-786).
        let mut faults = PresentationFaults::default();
        faults.record(A, "mesh", "decode");
        faults.record(B, "texture", "decode");
        let rows = [
            row(
                "lit-mesh",
                json!({"mesh_id": A, "lightmap": {"texture": C, "transform": {"tex_coord": 1}}}),
            ),
            row(
                "lit-terrain",
                json!({
                    "kind": "none",
                    "lightmap": {"texture": C},
                    "terrain": {"samples": [3, 3], "size": [2, 2],
                        "heights": [0, 0, 0, 0, 1, 0, 0, 0, 0],
                        "layers": [{"color": [0, 1, 0], "roughness": 0.8, "metallic": 0,
                            "texture": {"asset": B, "meters_per_repeat": 1.0}}]},
                }),
            ),
        ];
        let filtered = faults.filter_rows(&rows, &renderer());
        assert_eq!(filtered.len(), 2, "lightmap rows are configuration rows");
        assert!(
            filtered
                .iter()
                .all(|r| r.lightmap.is_none() && r.mesh_id.is_none() && r.terrain.is_none())
        );
        assert_renderer_accepts(&faults, &rows);
    }

    #[test]
    fn particles_trails_and_ui_follow_degraded_textures() {
        let mut faults = PresentationFaults::default();
        faults.record(B, "texture", "decode");
        let mut images = NativeUiImages::new();
        images.insert(
            A.to_owned(),
            Arc::new(NativeUiImage {
                width: 1,
                height: 1,
                rgba: vec![255; 4],
            }),
        );
        let painted = faults.ui_images(&images);
        assert!(painted[B].is_placeholder() && !painted[A].is_placeholder());
        let again = faults.ui_images(&images);
        assert!(
            Arc::ptr_eq(&painted[B], &again[B]),
            "stable identity keeps the paint cache"
        );
    }
}
