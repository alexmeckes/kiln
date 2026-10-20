//! Host-only immutable resource residency. Workers never touch simulation or GPU
//! state. Tickets retain their reservations until joined, even after cancellation.
use crate::{
    Result, VerifiedPackage,
    native_audio::{NativeAudio, PreparedClip},
};
use engine_assets::resource_loading::{Budget, Request, ResourceLedger, Ticket};
use engine_core::Engine;
use engine_render::{PreparedMesh, PreparedTexture, SceneRenderer};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};

#[derive(Clone, Deserialize)]
struct Asset {
    asset_id: String,
    kind: String,
    path: String,
    bytes: u64,
}
enum Payload {
    Mesh(PreparedMesh),
    Texture(PreparedTexture),
    Audio(PreparedClip),
    Program(Arc<[u8]>),
}
struct Job {
    ticket: Ticket,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<Result<Payload>>,
}

pub(super) struct Resources {
    package: Arc<VerifiedPackage>,
    assets: BTreeMap<String, Asset>,
    dependencies: BTreeMap<String, BTreeSet<String>>,
    pub ledger: ResourceLedger,
    pub ui_images: BTreeMap<String, Arc<crate::native_ui::NativeUiImage>>,
    jobs: Vec<Job>,
    upload: Option<Ticket>,
    pub upload_turns: u64,
    pub max_upload_bytes: usize,
    pub upload_bytes: usize,
    pub max_transfer_ms: f64,
    pub cancelled_uploads: u64,
    retained: BTreeSet<String>,
    pub max_upload_ms: f64,
    pub loads: BTreeMap<String, u64>,
}
impl Resources {
    pub fn new(package: VerifiedPackage) -> Result<Self> {
        let entries: Vec<Asset> = serde_json::from_slice(package.file("assets.index.json")?)
            .map_err(|e| e.to_string())?;
        if entries.len() > 4096 {
            return Err("Native asset index exceeds 4096 entries".into());
        }
        let mut assets = BTreeMap::new();
        let mut dependencies = BTreeMap::new();
        for asset in entries {
            if asset.kind == "material_program" {
                let bytes = package.read_payload(&asset.path)?;
                let program =
                    engine_assets::MaterialProgram::parse(&bytes).map_err(|e| format!("{e:?}"))?;
                dependencies.insert(
                    asset.asset_id.clone(),
                    program.texture_dependencies().into_iter().collect(),
                );
            }
            if assets.insert(asset.asset_id.clone(), asset).is_some() {
                return Err("Duplicate resource ID".into());
            }
        }
        Ok(Self {
            package: Arc::new(package),
            assets,
            dependencies,
            ledger: ResourceLedger::new(Budget {
                encoded: 64 * 1024 * 1024,
                decoded: 512 * 1024 * 1024,
                concurrent: 2,
            })?,
            ui_images: BTreeMap::new(),
            jobs: Vec::new(),
            upload: None,
            upload_turns: 0,
            max_upload_bytes: 0,
            upload_bytes: 0,
            max_transfer_ms: 0.,
            cancelled_uploads: 0,
            retained: BTreeSet::new(),
            max_upload_ms: 0.,
            loads: BTreeMap::new(),
        })
    }
    fn request(&self, id: &str) -> Result<Request> {
        let asset = self
            .assets
            .get(id)
            .ok_or_else(|| format!("Resource missing from package: {id}"))?;
        // Decoder limits bound retained output. Reserve worst-case expansion
        // before reading; settlement charges only retained CPU/GPU/PCM bytes.
        let decoded = match asset.kind.as_str() {
            "mesh" => 256 * 1024 * 1024,
            "texture" => 64 * 1024 * 1024,
            "audio" => 128 * 1024 * 1024,
            "material_program" => 1024 * 1024,
            _ => return Err("Unsupported native resource kind".into()),
        };
        Ok(Request {
            id: id.into(),
            encoded: asset.bytes,
            decoded,
        })
    }
    pub fn own_ids(&mut self, owner: &str, mut ids: BTreeSet<String>, priority: u8) -> Result<()> {
        for id in ids.clone() {
            if let Some(textures) = self.dependencies.get(&id) {
                ids.extend(textures.iter().cloned());
            }
        }
        let requests = ids
            .iter()
            .map(|id| self.request(id))
            .collect::<Result<Vec<_>>>()?;
        self.ledger.own(owner, requests, priority)
    }
    pub fn own_engine(
        &mut self,
        owner: &str,
        engine: &Engine,
        renderer: &SceneRenderer,
    ) -> Result<()> {
        let mut ids = declared_assets(engine)?;
        let mut textures = engine_features::particle_texture_ids(engine.world());
        textures.extend(engine_features::trail_texture_ids(engine.world()));
        textures.extend(engine_features::ui_texture_ids(engine.world()));
        let references: BTreeMap<String, Vec<String>> =
            serde_json::from_str(&renderer.render_asset_ids(engine.presentation_ref(), textures))
                .map_err(|e| e.to_string())?;
        ids.extend(references.into_values().flatten());
        if let Some(mix) = engine_features::extract_audio_mix(engine.world())? {
            ids.extend(mix.voices.into_iter().map(|v| v.asset));
        }
        self.own_ids(owner, ids, 0)?;
        if owner == "candidate" {
            let owned = self.ledger.ids(owner);
            for entry in self.ledger.status().entries {
                if owned.contains(&entry.id) && entry.phase == "failed" {
                    self.ledger.retry(&entry.id)?;
                }
            }
        }
        Ok(())
    }
    #[cfg(feature = "native")]
    pub fn promote(&mut self) -> Result<()> {
        self.own_ids("active", self.ledger.ids("candidate"), 0)?;
        self.ledger.release("candidate");
        self.ledger.trim();
        Ok(())
    }
    #[cfg(feature = "native")]
    pub fn release(&mut self, owner: &str) {
        self.ledger.release(owner);
        self.cancel_unowned();
    }
    fn cancel_unowned(&self) {
        for job in &self.jobs {
            if self.ledger.cancelled(&job.ticket) {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
    pub fn ready(&self, owner: &str) -> Result<bool> {
        let ids = self.ledger.ids(owner);
        for entry in self.ledger.status().entries {
            if ids.contains(&entry.id)
                && let Some(error) = entry.error
            {
                return Err(error);
            }
        }
        if self.ledger.ready(owner) {
            return Ok(true);
        }
        if self.jobs.is_empty() && self.upload.is_none() {
            return Err("Resource budget cannot admit the complete active/candidate set".into());
        }
        Ok(false)
    }
    /// Transfers use at most 2 MiB / 32 steps per host turn and yield after
    /// 2 ms between steps. An individual driver allocation/compile cannot be
    /// preempted. A ticket stays reserved until publication or cancellation.
    pub fn poll(&mut self, renderer: &mut SceneRenderer, audio: &mut NativeAudio) -> Result<()> {
        self.cancel_unowned();
        let start = std::time::Instant::now();
        if let Some(ticket) = &self.upload
            && self.ledger.cancelled(ticket)
        {
            renderer.cancel_upload();
            let ticket = self.upload.take().unwrap();
            self.ledger.settle(&ticket, Err("Cancelled".into()))?;
            self.cancelled_uploads += 1;
        }
        if self.upload.is_none()
            && let Some(index) = self.jobs.iter().position(|job| job.worker.is_finished())
        {
            let job = self.jobs.swap_remove(index);
            let result = job
                .worker
                .join()
                .unwrap_or_else(|_| Err("Resource worker panicked".into()));
            if self.ledger.cancelled(&job.ticket) {
                drop(result);
                self.ledger.settle(&job.ticket, Err("Cancelled".into()))?;
            } else {
                let id = &job.ticket.request.id;
                let admission = result.and_then(|payload| match payload {
                    Payload::Mesh(mesh) => {
                        renderer.begin_mesh_upload(id, mesh)?;
                        Ok(true)
                    }
                    Payload::Texture(texture) => {
                        // The 64 MiB decoded reservation covers both prepared mip
                        // chains and this <=16 MiB host copy until upload settles.
                        let (width, height, rgba) = texture.rgba();
                        let image = Arc::new(crate::native_ui::NativeUiImage {
                            width,
                            height,
                            rgba: rgba.to_vec(),
                        });
                        renderer.begin_texture_upload(id, texture)?;
                        self.ui_images.insert(id.clone(), image);
                        Ok(true)
                    }
                    Payload::Audio(clip) => {
                        audio.insert_prepared(clip)?;
                        Ok(false)
                    }
                    Payload::Program(bytes) => {
                        pollster::block_on(renderer.import_material_program(id, &bytes)?)?;
                        Ok(false)
                    }
                });
                match admission {
                    Ok(true) => self.upload = Some(job.ticket),
                    result => {
                        self.settle_device(job.ticket, result.map(|_| ()), renderer, audio)?
                    }
                }
            }
        }
        if self.upload.is_some() {
            let transfer_start = std::time::Instant::now();
            let mut bytes = 0;
            for _ in 0..32 {
                let remaining = 2 * 1024 * 1024 - bytes;
                if remaining < 16 * 1024 || start.elapsed().as_secs_f64() >= 0.002 {
                    break;
                }
                match renderer.advance_upload(remaining.min(256 * 1024)) {
                    Ok(progress) => {
                        bytes += progress.bytes;
                        if progress.metadata.is_some() {
                            let ticket = self.upload.take().unwrap();
                            self.settle_device(ticket, Ok(()), renderer, audio)?;
                            break;
                        }
                    }
                    Err(error) => {
                        renderer.cancel_upload();
                        let ticket = self.upload.take().unwrap();
                        self.settle_device(ticket, Err(error), renderer, audio)?;
                        break;
                    }
                }
            }
            self.upload_turns += 1;
            self.upload_bytes += bytes;
            self.max_upload_bytes = self.max_upload_bytes.max(bytes);
            self.max_transfer_ms = self
                .max_transfer_ms
                .max(transfer_start.elapsed().as_secs_f64() * 1000.);
        }
        self.max_upload_ms = self
            .max_upload_ms
            .max(start.elapsed().as_secs_f64() * 1000.);
        self.start(renderer, audio)
    }
    fn settle_device(
        &mut self,
        ticket: Ticket,
        result: Result<()>,
        renderer: &mut SceneRenderer,
        audio: &mut NativeAudio,
    ) -> Result<()> {
        let id = &ticket.request.id;
        let kind = &self.assets[id].kind;
        if result.is_err() {
            self.ui_images.remove(id);
        }
        let result = result.map(|()| {
            (
                0,
                if kind == "audio" {
                    audio.resource_bytes(id)
                } else {
                    renderer.resource_bytes(kind, id)
                        + self.ui_images.get(id).map_or(0, |image| image.rgba.len())
                } as u64,
            )
        });
        self.ledger.settle(&ticket, result)?;
        // Failed admission can have populated a partial cache. Reconcile even
        // when the set of successfully retained IDs has not changed.
        self.reconcile(renderer, audio, true)
    }
    /// Reserve/start workers without publishing a second completed payload in
    /// the same host turn (a turn may execute several fixed simulation ticks).
    pub fn start(&mut self, renderer: &mut SceneRenderer, audio: &mut NativeAudio) -> Result<()> {
        self.cancel_unowned();
        while let Some(ticket) = self.ledger.reserve_next()? {
            self.reconcile(renderer, audio, false)?;
            *self.loads.entry(ticket.request.id.clone()).or_default() += 1;
            let asset = self.assets[&ticket.request.id].clone();
            let package = self.package.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            let worker = std::thread::Builder::new()
                .name("engine-resource".into())
                .spawn(move || {
                    let check = || {
                        if flag.load(Ordering::Relaxed) {
                            Err("Cancelled".to_string())
                        } else {
                            Ok(())
                        }
                    };
                    check()?;
                    let bytes = package.read_payload(&asset.path)?;
                    if bytes.len() as u64 != asset.bytes || crate::digest(&bytes) != asset.asset_id
                    {
                        return Err("Resource content changed".into());
                    }
                    check()?;
                    let payload = match asset.kind.as_str() {
                        "mesh" => Payload::Mesh(PreparedMesh::decode(&bytes)?),
                        "texture" => Payload::Texture(PreparedTexture::decode(&bytes)?),
                        "audio" => Payload::Audio(PreparedClip::decode(&asset.asset_id, &bytes)?),
                        "material_program" => {
                            engine_assets::MaterialProgram::parse(&bytes)
                                .map_err(|e| format!("{e:?}"))?;
                            Payload::Program(bytes)
                        }
                        _ => return Err("Unsupported resource kind".into()),
                    };
                    check()?;
                    Ok(payload)
                });
            match worker {
                Ok(worker) => self.jobs.push(Job {
                    ticket,
                    cancel,
                    worker,
                }),
                Err(error) => {
                    self.ledger.settle(&ticket, Err(error.to_string()))?;
                }
            }
        }
        self.reconcile(renderer, audio, false)
    }
    pub fn reconcile(
        &mut self,
        renderer: &mut SceneRenderer,
        audio: &mut NativeAudio,
        force: bool,
    ) -> Result<()> {
        let retained = self.ledger.retained();
        if !force && retained == self.retained {
            return Ok(());
        }
        let ids = |kind: &str| {
            retained
                .iter()
                .filter(|id| self.assets[*id].kind == kind)
                .cloned()
                .collect::<Vec<_>>()
        };
        renderer.retain_render_assets(&json!({"meshes":ids("mesh"),"textures":ids("texture"),"programs":ids("material_program")}).to_string())?;
        audio.retain_assets(&ids("audio").into_iter().collect());
        self.ui_images.retain(|id, _| retained.contains(id));
        self.retained = retained;
        Ok(())
    }
}
fn declared_assets(engine: &Engine) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for entity in engine.world().scene()?.entities.values() {
        for reference in engine
            .model_registry()
            .entity_asset_references(entity)
            .map_err(|e| format!("{e:?}"))?
        {
            if !matches!(reference.kind.as_str(), "terrain_page" | "tile_chunk") {
                ids.insert(reference.asset_id);
            }
        }
    }
    Ok(ids)
}

impl Drop for Resources {
    fn drop(&mut self) {
        // Never detach decode workers when a window/proof exits. Cancellation
        // is cooperative between bounded operations, not an unsafe thread kill.
        for job in &self.jobs {
            job.cancel.store(true, Ordering::Relaxed);
        }
        for job in self.jobs.drain(..) {
            let _ = job.worker.join();
        }
    }
}

/// Synchronous bounded render-only admission for offscreen tools. Uses the same
/// declared asset resolver and decoders as the windowed worker path; opens no
/// audio device and runs no simulation callbacks.
#[cfg(feature = "native")]
pub(super) fn admit_offscreen(
    package: &VerifiedPackage,
    renderer: &mut SceneRenderer,
    engine: &Engine,
) -> Result<crate::native_ui::NativeUiImages> {
    let assets: Vec<Asset> =
        serde_json::from_slice(package.file("assets.index.json")?).map_err(|e| e.to_string())?;
    if assets.len() > 4096 {
        return Err("Native asset index exceeds 4096 entries".into());
    }
    let unique: BTreeSet<_> = assets.iter().map(|asset| &asset.asset_id).collect();
    if unique.len() != assets.len() {
        return Err("Duplicate offscreen resource ID".into());
    }
    let mut ids = declared_assets(engine)?;
    for asset in &assets {
        if ids.contains(&asset.asset_id) && asset.kind == "material_program" {
            let source = package.read_payload(&asset.path)?;
            ids.extend(
                engine_assets::MaterialProgram::parse(&source)
                    .map_err(|e| format!("{e:?}"))?
                    .texture_dependencies(),
            );
        }
    }
    if ids
        .iter()
        .any(|id| !assets.iter().any(|asset| asset.asset_id == *id))
    {
        return Err("Offscreen declared resource is missing from the verified package".into());
    }
    let refs = |kind: &str| {
        assets
            .iter()
            .filter(|asset| asset.kind == kind && ids.contains(&asset.asset_id))
            .map(|asset| asset.asset_id.clone())
            .collect::<BTreeSet<_>>()
    };
    renderer.retain_render_assets(&json!({"meshes":refs("mesh"),"textures":refs("texture"),"programs":refs("material_program")}).to_string())?;
    let ui_ids = engine_features::ui_texture_ids(engine.world());
    let mut images = BTreeMap::new();
    let mut encoded = 0u64;
    let mut ui_bytes = 0usize;
    for kind in ["texture", "mesh", "material_program"] {
        for asset in assets
            .iter()
            .filter(|asset| asset.kind == kind && ids.contains(&asset.asset_id))
        {
            encoded = encoded
                .checked_add(asset.bytes)
                .ok_or("Offscreen source byte overflow")?;
            if encoded > 64 * 1024 * 1024 {
                return Err("Offscreen active encoded resources exceed 64 MiB".into());
            }
            if kind != "texture" && renderer.has_render_asset(kind, &asset.asset_id)? {
                continue;
            }
            if kind == "texture"
                && !ui_ids.contains(&asset.asset_id)
                && renderer.has_render_asset(kind, &asset.asset_id)?
            {
                continue;
            }
            let bytes = package.read_payload(&asset.path)?;
            if bytes.len() as u64 != asset.bytes {
                return Err("Offscreen asset byte count does not match its verified index".into());
            }
            match kind {
                "texture" => {
                    let texture = PreparedTexture::decode(&bytes)?;
                    if ui_ids.contains(&asset.asset_id) {
                        let (width, height, rgba) = texture.rgba();
                        ui_bytes = ui_bytes
                            .checked_add(rgba.len())
                            .ok_or("Offscreen UI byte overflow")?;
                        if ui_bytes > 64 * 1024 * 1024 {
                            return Err("Offscreen UI image residency exceeds 64 MiB".into());
                        }
                        images.insert(
                            asset.asset_id.clone(),
                            Arc::new(crate::native_ui::NativeUiImage {
                                width,
                                height,
                                rgba: rgba.to_vec(),
                            }),
                        );
                    }
                    renderer.import_prepared_texture(&asset.asset_id, texture)?;
                }
                "mesh" => {
                    renderer
                        .import_prepared_mesh(&asset.asset_id, PreparedMesh::decode(&bytes)?)?;
                }
                "material_program" => {
                    pollster::block_on(renderer.import_material_program(&asset.asset_id, &bytes)?)?;
                }
                _ => unreachable!(),
            }
        }
    }
    Ok(images)
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    #[test]
    fn runtime_only_components_do_not_get_validated_against_authoring_types() {
        let simulation = engine_runtime::Simulation::from_json(
            include_str!("../../../../examples/arena.scene.json"),
            1,
            false,
        )
        .unwrap();
        assert!(
            simulation
                .engine()
                .world()
                .scene()
                .unwrap()
                .entities
                .values()
                .any(|entity| entity.components.contains_key("game.arena.actor_state@1"))
        );
        assert!(declared_assets(simulation.engine()).unwrap().is_empty());
    }
}
