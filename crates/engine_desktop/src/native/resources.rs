//! Host-only immutable resource residency. Workers never touch simulation or GPU
//! state. Tickets retain their reservations until joined, even after cancellation.
use super::presentation_faults::{self, Shared as Faults};
use crate::{
    Result, VerifiedPackage,
    native_audio::{NativeAudio, NativeAudioAssets, PreparedClip},
};
use engine_assets::resource_loading::{Budget, Request, ResourceLedger, Ticket};
use engine_core::Engine;
use engine_render::{PreparedMesh, PreparedTexture, RenderAssetRefs, RenderStatus, SceneRenderer};
use serde::Deserialize;
#[cfg(all(test, feature = "mobile"))]
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
};

#[derive(Clone, Deserialize)]
struct Asset {
    asset_id: String,
    kind: String,
    path: String,
    bytes: u64,
    #[serde(default)]
    decoded_bytes: Option<u64>,
    #[serde(skip)]
    verified_immutable: bool,
}
enum Payload {
    Mesh(PreparedMesh),
    Texture {
        texture: PreparedTexture,
        ui_image: Option<Arc<crate::native_ui::NativeUiImage>>,
    },
    Audio(PreparedClip),
    Program(Arc<[u8]>),
    InstanceTable(Arc<[u8]>),
    Vat(Arc<[u8]>),
    RigV2(Arc<engine_features::rig::RigClipsAsset>),
}
struct WorkItem {
    ticket: Ticket,
    asset: Asset,
    package: Arc<VerifiedPackage>,
    cancel: Arc<AtomicBool>,
    needs_ui_image: bool,
    bc_supported: bool,
    etc2_supported: bool,
}
struct CompletedJob {
    ticket: Ticket,
    result: Result<Payload>,
}

fn decode_work_item(item: &WorkItem) -> Result<Payload> {
    let check = || {
        if item.cancel.load(Ordering::Relaxed) {
            Err("Cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check()?;
    let bytes = item.package.read_payload(&item.asset.path)?;
    if bytes.len() as u64 != item.asset.bytes
        || (!item.asset.verified_immutable && crate::digest(&bytes) != item.asset.asset_id)
    {
        return Err("Resource content changed".into());
    }
    check()?;
    let payload = match item.asset.kind.as_str() {
        "mesh" => Payload::Mesh(PreparedMesh::decode(&bytes)?),
        "moldpack_asset" => {
            let loaded = engine_assets::moldpack::load_moldpack_bytes(&bytes)?;
            let pack_asset = loaded
                .pack
                .assets
                .first()
                .ok_or_else(|| "MOLDPAK1 archive contains no assets".to_owned())?;
            Payload::Mesh(PreparedMesh::from_moldpack_asset_with_features(
                pack_asset,
                0,
                &loaded.compressed_textures,
                item.bc_supported,
                item.etc2_supported,
            )?)
        }
        "texture" | "ktx2" => {
            let texture = PreparedTexture::decode_base_only(&bytes)?;
            let ui_image = if item.needs_ui_image {
                let (width, height, rgba) = texture.rgba();
                Some(Arc::new(crate::native_ui::NativeUiImage {
                    width,
                    height,
                    rgba: rgba.to_vec(),
                }))
            } else {
                None
            };
            Payload::Texture { texture, ui_image }
        }
        "audio" => Payload::Audio(PreparedClip::decode(&item.asset.asset_id, &bytes)?),
        "instance_table" => Payload::InstanceTable(bytes),
        "material_program" => Payload::Program(bytes),
        "vat" => Payload::Vat(bytes),
        "rig_v2" => Payload::RigV2(Arc::new(engine_features::rig::parse_rig_clips_asset(
            &bytes,
        )?)),
        _ => return Err("Unsupported resource kind".into()),
    };
    check()?;
    Ok(payload)
}

fn estimate_texture_decoded_bytes(
    package: &VerifiedPackage,
    asset: &Asset,
    is_ui_texture: bool,
) -> u64 {
    const MAX_TEX_BYTES: u64 = 64 * 1024 * 1024;
    if let Some(explicit) = asset.decoded_bytes.filter(|&b| b > 0) {
        return explicit.min(MAX_TEX_BYTES);
    }
    if asset.kind == "ktx2" {
        let mult = if is_ui_texture { 8 } else { 4 };
        return asset
            .bytes
            .saturating_mul(mult)
            .clamp(256 * 1024, MAX_TEX_BYTES);
    }
    // Lightweight 32-byte header sniff for PNG/KTX2 gives exact decoded dimensions without
    // reading or hashing the full payload.
    if let Ok(Some(prefix)) = package.read_payload_prefix(&asset.path, 32) {
        if engine_assets::moldpack::is_ktx2(&prefix) {
            let mult = if is_ui_texture { 8 } else { 4 };
            return asset
                .bytes
                .saturating_mul(mult)
                .clamp(256 * 1024, MAX_TEX_BYTES);
        }
        // PNG signature (8 bytes) + IHDR length/type (8 bytes) + width (4) + height (4).
        if prefix.len() >= 24 && prefix.starts_with(b"\x89PNG\r\n\x1a\n") {
            let w = u32::from_be_bytes([prefix[16], prefix[17], prefix[18], prefix[19]]) as u64;
            let h = u32::from_be_bytes([prefix[20], prefix[21], prefix[22], prefix[23]]) as u64;
            if w > 0 && h > 0 && w <= 4096 && h <= 4096 {
                let base_rgba = w.saturating_mul(h).saturating_mul(4);
                // Mip pyramid (~4/3x) + optional UI host copy (1x) + small headroom.
                let total = if is_ui_texture {
                    base_rgba.saturating_mul(3)
                } else {
                    base_rgba.saturating_mul(2)
                };
                return total.clamp(256 * 1024, MAX_TEX_BYTES);
            }
        }
    }
    asset
        .bytes
        .saturating_mul(16)
        .clamp(8 * 1024 * 1024, MAX_TEX_BYTES)
}

pub(super) struct Resources {
    package: Arc<VerifiedPackage>,
    assets: BTreeMap<String, Asset>,
    dependencies: BTreeMap<String, BTreeSet<String>>,
    #[cfg_attr(not(any(feature = "native", feature = "mobile")), allow(dead_code))]
    audio_metadata: NativeAudioAssets,
    audio_reservations: BTreeMap<String, u64>,
    decoded_reservations: BTreeMap<String, u64>,
    pub ledger: ResourceLedger,
    pub ui_images: BTreeMap<String, Arc<crate::native_ui::NativeUiImage>>,
    pub rig_clips: BTreeMap<String, Arc<engine_features::rig::RigClipsAsset>>,
    /// Texture IDs referenced by UI (`UiImage` / `face_image` / `UiBitmapFont` / `UiCollection`).
    /// Non-UI PBR textures skip CPU `texture.rgba()` decompression and host copies completely.
    ui_texture_ids: BTreeSet<String>,
    /// Persistent bounded decode worker pool (spawned lazily on first `start()`).
    worker_count: usize,
    pool_tx: Option<mpsc::Sender<WorkItem>>,
    done_rx: mpsc::Receiver<CompletedJob>,
    done_tx: mpsc::Sender<CompletedJob>,
    pool_workers: Vec<JoinHandle<()>>,
    /// In-flight tickets currently queued or executing on the worker pool (`serial -> cancel`).
    in_flight_jobs: BTreeMap<u64, (Ticket, Arc<AtomicBool>)>,
    /// Completed Mesh/Texture jobs waiting for the single active GPU transfer slot.
    pending_uploads: VecDeque<CompletedJob>,
    upload: Option<Ticket>,
    pub upload_turns: u64,
    pub max_upload_bytes: usize,
    pub upload_bytes: usize,
    pub max_transfer_ms: f64,
    pub cancelled_uploads: u64,
    retained: BTreeSet<String>,
    reported_audio_failures: BTreeSet<String>,
    pub max_upload_ms: f64,
    pub loads: BTreeMap<String, u64>,
    /// F5: with a fault set, a presentation fault degrades the resource instead of failing the
    /// caller. Without one (the desktop window) every error stays fatal.
    degrade: Option<Faults>,
    /// Kinds of ids a frame referenced, for the log line of an id the package does not hold.
    hints: BTreeMap<String, &'static str>,
    /// Cached component names declaring asset references for the current engine catalog hash.
    asset_ref_components: Option<(String, Vec<String>)>,
    declared_assets: crate::native_capture::DeclaredAssets,
    /// Per-owner O(1) cache key `(world_instance_id, world_swap_epoch, asset_ref_epoch)` for `own_engine`.
    owned_engine_cache: BTreeMap<String, (u64, u64, u64)>,
    #[cfg(test)]
    pub(super) own_engine_cache_hits: u64,
    #[cfg(test)]
    pub(super) own_engine_scans: u64,
    #[cfg(test)]
    pub(super) pool_threads_spawned: u64,
    #[cfg(test)]
    pub(super) settled_per_poll_max: usize,
    /// Whether any admitted package audio entry is a rolling multi-segment stream.
    has_audio_streams: bool,
    /// Cached `(world_instance_id, world_swap_epoch, audio_mutation_epoch)` for `own_audio`.
    owned_audio_cache: Option<(u64, u64, u64)>,
    owned_audio_ready: bool,
    /// Incremented whenever `settle_device` settles an upload or worker result.
    settlement_epoch: u64,
}
enum PreparedAssetEntry {
    Plain,
    Audio {
        clip: crate::native_audio::PreparedMetadataClip,
        reserved: u64,
    },
    MaterialProgram {
        dependencies: BTreeSet<String>,
    },
}

fn prepare_asset_entry_bytes(asset: &Asset, bytes: &[u8]) -> Result<PreparedAssetEntry> {
    if asset.kind == "audio" {
        crate::capabilities::audio_bytes(bytes)?;
        let clip = NativeAudioAssets::prepare_metadata_clip(&asset.asset_id, bytes)?;
        let reserved = if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
            bytes.len() as u64
        } else {
            engine_assets::audio::inspect_audio(bytes)
                .map_err(|error| error.message)?
                .resident_bytes()
        };
        return Ok(PreparedAssetEntry::Audio { clip, reserved });
    }
    if asset.kind == "material_program" {
        let program = engine_assets::MaterialProgram::parse(bytes).map_err(|e| format!("{e:?}"))?;
        return Ok(PreparedAssetEntry::MaterialProgram {
            dependencies: program.texture_dependencies().into_iter().collect(),
        });
    }
    Ok(PreparedAssetEntry::Plain)
}

fn prepare_asset_entry(package: &VerifiedPackage, asset: &Asset) -> Result<PreparedAssetEntry> {
    if asset.kind == "audio" || asset.kind == "material_program" {
        let bytes = package.read_payload(&asset.path)?;
        return prepare_asset_entry_bytes(asset, &bytes);
    }
    Ok(PreparedAssetEntry::Plain)
}

fn hot_reload_asset_kind(ext: &str, bytes: &[u8], id: &str) -> Result<&'static str> {
    if !ext.is_empty() {
        return match ext {
            "glb" => Ok("mesh"),
            "moldpack" => Ok("moldpack_asset"),
            "png" | "jpg" | "jpeg" => Ok("texture"),
            "ktx2" => Ok("ktx2"),
            "wav" | "flac" | "mp3" | "aac" | "opus" | "audio" => Ok("audio"),
            "material" => Ok("material_program"),
            "tile" => Ok("tile_chunk"),
            "terrain" => Ok("terrain_page"),
            "instances" => Ok("instance_table"),
            "vat" => Ok("vat"),
            "krig" => Ok("rig_v2"),
            "rig" => {
                if bytes.starts_with(b"KRIG2") {
                    Ok("rig_v2")
                } else {
                    Ok("rig_clips")
                }
            }
            _ => Err(format!(
                "Unsupported hot-reload asset extension '.{ext}' for {id}"
            )),
        };
    }
    if bytes.starts_with(b"glTF") {
        return Ok("mesh");
    }
    if bytes.starts_with(b"MOLDPAK1") {
        return Ok("moldpack_asset");
    }
    if engine_assets::moldpack::is_ktx2(bytes) {
        return Ok("ktx2");
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[0xff, 0xd8]) {
        return Ok("texture");
    }
    if bytes.starts_with(b"KVAT1") {
        return Ok("vat");
    }
    if bytes.starts_with(b"KRIG2") {
        return Ok("rig_v2");
    }
    if bytes.starts_with(b"EINS") {
        return Ok("instance_table");
    }
    if bytes.starts_with(b"RIFF")
        || bytes.starts_with(b"fLaC")
        || engine_assets::audio::is_compressed_audio(bytes)
    {
        return Ok("audio");
    }
    if bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        == Some(b'{')
    {
        #[derive(Deserialize)]
        struct FormatProbe<'a> {
            #[serde(default, borrow)]
            format: Option<std::borrow::Cow<'a, str>>,
        }
        let format = serde_json::from_slice::<FormatProbe<'_>>(bytes)
            .ok()
            .and_then(|probe| probe.format);
        return match format.as_deref() {
            Some("engine-audio-stream") => Ok("audio"),
            Some("engine-tile-chunk") => Ok("tile_chunk"),
            Some("engine-terrain-page") => Ok("terrain_page"),
            Some("engine-rig-clips") => Ok("rig_clips"),
            _ => Ok("material_program"),
        };
    }
    Err(format!("Unrecognized hot-reload asset format for {id}"))
}

/// Concurrent decode worker budget: multi-core desktop uses up to 8 workers
/// (clamped to `2..=8`), while mobile and degrade-mode hosts stay at 2.
pub(super) fn desktop_concurrent_budget(degrade: bool) -> usize {
    if cfg!(feature = "native") && !degrade {
        engine_model::parallel::worker_count().clamp(2, 8)
    } else {
        2
    }
}

impl Resources {
    #[cfg(feature = "native")]
    pub fn new(package: VerifiedPackage) -> Result<Self> {
        Self::build(package, None)
    }
    /// F5: resources in degrade mode (MobileCore). The fault set outlives them, so a device loss
    /// neither forgets a fault nor logs it again.
    #[cfg(feature = "mobile")]
    pub fn new_degrading(package: VerifiedPackage, faults: Faults) -> Result<Self> {
        Self::build(package, Some(faults))
    }
    fn build(package: VerifiedPackage, degrade: Option<Faults>) -> Result<Self> {
        let mut entries: Vec<Asset> = serde_json::from_slice(package.file("assets.index.json")?)
            .map_err(|e| e.to_string())?;
        if entries.len() > 4096 {
            return Err("Native asset index exceeds 4096 entries".into());
        }
        // Check once against `desktop.json` payload manifests so workers can skip redundant
        // second SHA-256 passes on already-verified immutable packages.
        let payload_hashes: BTreeMap<&str, (&str, u64)> = package
            .config
            .payloads
            .iter()
            .map(|p| (p.path.as_str(), (p.sha256.as_str(), p.bytes)))
            .collect();
        for asset in &mut entries {
            asset.verified_immutable = payload_hashes
                .get(asset.path.as_str())
                .is_some_and(|&(sha, bytes)| sha == asset.asset_id && bytes == asset.bytes);
        }
        let mut assets = BTreeMap::new();
        let mut dependencies = BTreeMap::new();
        let mut audio_metadata = NativeAudioAssets::default();
        let mut audio_reservations = BTreeMap::new();
        let mut has_audio_streams = false;
        if entries.len() >= 4 && degrade.is_none() {
            // Parallel multi-core startup inspection: chunks return strictly in
            // ascending entry order and propagate the exact first error.
            let chunk_results =
                engine_model::parallel::try_map_chunks(entries.len(), 2, |range| {
                    let mut out = Vec::with_capacity(range.len());
                    for idx in range {
                        out.push(prepare_asset_entry(&package, &entries[idx])?);
                    }
                    Ok::<Vec<PreparedAssetEntry>, String>(out)
                })?;
            for (asset, prepared) in entries.into_iter().zip(chunk_results.into_iter().flatten()) {
                match prepared {
                    PreparedAssetEntry::Audio { clip, reserved } => {
                        has_audio_streams |= clip.is_stream();
                        audio_metadata.insert_prepared_metadata(&asset.asset_id, clip)?;
                        audio_reservations.insert(asset.asset_id.clone(), reserved);
                    }
                    PreparedAssetEntry::MaterialProgram { dependencies: deps } => {
                        dependencies.insert(asset.asset_id.clone(), deps);
                    }
                    PreparedAssetEntry::Plain => {}
                }
                if assets.insert(asset.asset_id.clone(), asset).is_some() {
                    return Err("Duplicate resource ID".into());
                }
            }
        } else {
            for asset in entries {
                // A payload that changed on disk after prepare fails here. In degrade mode the asset
                // stays in `assets` (later lookups must not panic) and `own_ids` drops it.
                let admitted = prepare_asset_entry(&package, &asset).and_then(|prepared| {
                    match prepared {
                        PreparedAssetEntry::Audio { clip, reserved } => {
                            has_audio_streams |= clip.is_stream();
                            audio_metadata.insert_prepared_metadata(&asset.asset_id, clip)?;
                            audio_reservations.insert(asset.asset_id.clone(), reserved);
                        }
                        PreparedAssetEntry::MaterialProgram { dependencies: deps } => {
                            dependencies.insert(asset.asset_id.clone(), deps);
                        }
                        PreparedAssetEntry::Plain => {}
                    }
                    Ok(())
                });
                if let Err(error) = admitted {
                    let Some(faults) = &degrade else {
                        return Err(error);
                    };
                    presentation_faults::lock(faults).record(&asset.asset_id, &asset.kind, &error);
                }
                if assets.insert(asset.asset_id.clone(), asset).is_some() {
                    return Err("Duplicate resource ID".into());
                }
            }
        }
        let concurrent = desktop_concurrent_budget(degrade.is_some());
        let (done_tx, done_rx) = mpsc::channel();
        Ok(Self {
            package: Arc::new(package),
            assets,
            dependencies,
            audio_metadata,
            audio_reservations,
            decoded_reservations: BTreeMap::new(),
            ledger: ResourceLedger::new(Budget {
                encoded: 64 * 1024 * 1024,
                decoded: 512 * 1024 * 1024,
                concurrent,
            })?,
            ui_images: BTreeMap::new(),
            rig_clips: BTreeMap::new(),
            ui_texture_ids: BTreeSet::new(),
            worker_count: concurrent,
            pool_tx: None,
            done_rx,
            done_tx,
            pool_workers: Vec::new(),
            in_flight_jobs: BTreeMap::new(),
            pending_uploads: VecDeque::new(),
            upload: None,
            upload_turns: 0,
            max_upload_bytes: 0,
            upload_bytes: 0,
            max_transfer_ms: 0.,
            cancelled_uploads: 0,
            retained: BTreeSet::new(),
            reported_audio_failures: BTreeSet::new(),
            max_upload_ms: 0.,
            loads: BTreeMap::new(),
            degrade,
            hints: BTreeMap::new(),
            asset_ref_components: None,
            declared_assets: Default::default(),
            owned_engine_cache: BTreeMap::new(),
            #[cfg(test)]
            own_engine_cache_hits: 0,
            #[cfg(test)]
            own_engine_scans: 0,
            #[cfg(test)]
            pool_threads_spawned: 0,
            #[cfg(test)]
            settled_per_poll_max: 0,
            has_audio_streams,
            owned_audio_cache: None,
            owned_audio_ready: false,
            settlement_epoch: 0,
        })
    }
    #[cfg(feature = "mobile")]
    pub fn settlement_epoch(&self) -> u64 {
        self.settlement_epoch
    }
    /// Degrade `id` (F5): record it once, then drop it from every ledger owner so no failed entry
    /// holds readiness false and `ready` cannot fall through to the budget error.
    fn degrade(&mut self, id: &str, kind: &str, reason: &str) -> Result<()> {
        self.owned_engine_cache.clear();
        self.owned_audio_cache = None;
        self.owned_audio_ready = false;
        if let Some(faults) = &self.degrade {
            presentation_faults::lock(faults).record(id, kind, reason);
        }
        for owner in ["active", "candidate", "audio-output"] {
            let owned = self.ledger.ids(owner);
            if owned.contains(id) {
                let requests = owned
                    .iter()
                    .filter(|other| other.as_str() != id)
                    .map(|other| self.request(other))
                    .collect::<Result<Vec<_>>>()?;
                self.ledger.own(owner, requests, 0)?;
            }
        }
        self.ledger.trim();
        Ok(())
    }
    fn request(&mut self, id: &str) -> Result<Request> {
        let asset = self
            .assets
            .get(id)
            .ok_or_else(|| format!("Resource missing from package: {id}"))?;
        let encoded = asset.bytes;
        if let Some(&cached) = self.decoded_reservations.get(id) {
            return Ok(Request {
                id: id.into(),
                encoded,
                decoded: cached,
            });
        }
        // Accurate bounded decoded byte estimate (avoiding 256 MiB / 64 MiB worst-case
        // reservations that collapse 8-worker concurrency to 1–2 jobs in the 512 MiB budget).
        let is_ui = self.ui_texture_ids.contains(id);
        let decoded = match asset.kind.as_str() {
            "mesh" => asset
                .decoded_bytes
                .filter(|&b| b > 0)
                .unwrap_or_else(|| {
                    asset
                        .bytes
                        .saturating_mul(16)
                        .clamp(16 * 1024 * 1024, 256 * 1024 * 1024)
                })
                .min(256 * 1024 * 1024),
            "moldpack_asset" => asset
                .decoded_bytes
                .filter(|&b| b > 0)
                .unwrap_or_else(|| {
                    asset
                        .bytes
                        .saturating_mul(4)
                        .clamp(512 * 1024, 256 * 1024 * 1024)
                })
                .min(256 * 1024 * 1024),
            "texture" | "ktx2" => estimate_texture_decoded_bytes(&self.package, asset, is_ui),
            "audio" => self.audio_reservations[id],
            "material_program" => asset
                .decoded_bytes
                .filter(|&b| b > 0)
                .unwrap_or_else(|| asset.bytes.saturating_mul(4).clamp(64 * 1024, 1024 * 1024))
                .min(1024 * 1024),
            "instance_table" => asset
                .decoded_bytes
                .filter(|&b| b > 0)
                .unwrap_or_else(|| {
                    asset
                        .bytes
                        .saturating_mul(4)
                        .clamp(256 * 1024, 68 * 1024 * 1024)
                })
                .min(68 * 1024 * 1024),
            "vat" => asset
                .decoded_bytes
                .filter(|&b| b > 0)
                .unwrap_or_else(|| {
                    asset
                        .bytes
                        .saturating_mul(2)
                        .clamp(256 * 1024, 64 * 1024 * 1024)
                })
                .min(64 * 1024 * 1024),
            "rig_v2" => asset
                .decoded_bytes
                .filter(|&b| b > 0)
                .unwrap_or_else(|| {
                    asset
                        .bytes
                        .saturating_mul(4)
                        .clamp(64 * 1024, 16 * 1024 * 1024)
                })
                .min(16 * 1024 * 1024),
            _ => return Err("Unsupported native resource kind".into()),
        };
        self.decoded_reservations.insert(id.to_owned(), decoded);
        Ok(Request {
            id: id.into(),
            encoded,
            decoded,
        })
    }
    #[cfg(all(test, feature = "native"))]
    pub fn read_payload(&self, path: &str) -> Result<Arc<[u8]>> {
        self.package.read_payload(path)
    }

    #[cfg(feature = "native")]
    pub fn read_rig_payload(&self, id: &str) -> Result<Arc<[u8]>> {
        if let Some(asset) = self.assets.get(id) {
            return self.package.read_payload(&asset.path);
        }
        self.package
            .read_payload(&format!("assets/{id}.krig"))
            .or_else(|_| self.package.read_payload(&format!("assets/{id}.rig")))
    }

    fn admit_hot_reload_asset(&mut self, id: &str) -> Result<()> {
        if self.assets.contains_key(id) {
            return Ok(());
        }
        if self.assets.len() >= 4096 {
            return Err("Native asset index exceeds 4096 entries".into());
        }
        let (bytes, rel_path, ext) = self.package.read_hot_reload_asset(id)?;
        let kind = hot_reload_asset_kind(&ext, &bytes, id)?;
        if !matches!(
            kind,
            "mesh"
                | "moldpack_asset"
                | "texture"
                | "ktx2"
                | "audio"
                | "material_program"
                | "instance_table"
                | "vat"
                | "rig_v2"
        ) {
            return Err(format!(
                "Unsupported hot-reload resource kind '{kind}' for {id}"
            ));
        }
        let asset = Asset {
            asset_id: id.to_owned(),
            kind: kind.to_owned(),
            path: rel_path,
            bytes: bytes.len() as u64,
            decoded_bytes: None,
            // Hot-reload `read_payload` re-checks digest(&bytes) == id on every read.
            verified_immutable: true,
        };
        match prepare_asset_entry_bytes(&asset, &bytes)? {
            PreparedAssetEntry::Audio { clip, reserved } => {
                self.has_audio_streams |= clip.is_stream();
                self.owned_audio_cache = None;
                self.owned_audio_ready = false;
                self.audio_metadata
                    .insert_prepared_metadata(&asset.asset_id, clip)?;
                self.audio_reservations
                    .insert(asset.asset_id.clone(), reserved);
            }
            PreparedAssetEntry::MaterialProgram { dependencies } => {
                self.dependencies
                    .insert(asset.asset_id.clone(), dependencies);
            }
            PreparedAssetEntry::Plain => {}
        }
        self.assets.insert(asset.asset_id.clone(), asset);
        Ok(())
    }

    pub fn own_ids(&mut self, owner: &str, mut ids: BTreeSet<String>, priority: u8) -> Result<()> {
        self.owned_engine_cache.remove(owner);
        if owner == "audio-output" {
            self.owned_audio_cache = None;
            self.owned_audio_ready = false;
        }
        if self.package.hot_reload_assets().is_some() {
            let missing: Vec<String> = ids
                .iter()
                .filter(|id| !self.assets.contains_key(id.as_str()))
                .cloned()
                .collect();
            for id in missing {
                self.admit_hot_reload_asset(&id)?;
            }
        }
        self.drop_unavailable(&mut ids);
        if !self.dependencies.is_empty() {
            let mut extra = Vec::new();
            for id in &ids {
                if let Some(textures) = self.dependencies.get(id) {
                    extra.extend(textures.iter().cloned());
                }
            }
            if !extra.is_empty() {
                if self.package.hot_reload_assets().is_some() {
                    for id in &extra {
                        if !self.assets.contains_key(id.as_str()) {
                            self.admit_hot_reload_asset(id)?;
                        }
                    }
                }
                ids.extend(extra);
                self.drop_unavailable(&mut ids);
            }
        }
        let requests = ids
            .iter()
            .map(|id| self.request(id))
            .collect::<Result<Vec<_>>>()?;
        self.ledger.own(owner, requests, priority)
    }
    /// F5: leave out ids that already degraded, and record those the package does not hold.
    fn drop_unavailable(&mut self, ids: &mut BTreeSet<String>) {
        let Some(faults) = &self.degrade else {
            return;
        };
        let mut faults = presentation_faults::lock(faults);
        ids.retain(|id| {
            if faults.contains(id) {
                return false;
            }
            if self.assets.contains_key(id) {
                return true;
            }
            let kind = self.hints.get(id).copied().unwrap_or("unknown");
            faults.record(id, kind, "missing_from_package");
            false
        });
    }
    pub fn own_engine(
        &mut self,
        owner: &str,
        engine: &Engine,
        renderer: &SceneRenderer,
    ) -> Result<()> {
        let world = engine.world();
        let cache_key = (
            world.world_instance_id(),
            world.world_swap_epoch(),
            world.asset_ref_epoch(),
        );
        if owner != "candidate" && self.owned_engine_cache.get(owner) == Some(&cache_key) {
            #[cfg(test)]
            {
                self.own_engine_cache_hits += 1;
            }
            return Ok(());
        }
        #[cfg(test)]
        {
            self.own_engine_scans += 1;
        }
        let catalog_hash = engine.catalog_hash();
        let cache_hit = self
            .asset_ref_components
            .as_ref()
            .is_some_and(|(hash, _)| hash == catalog_hash);
        if !cache_hit {
            self.asset_ref_components = Some((
                catalog_hash.to_owned(),
                crate::native_capture::asset_ref_component_names(engine),
            ));
        }
        let components = self
            .asset_ref_components
            .as_ref()
            .map_or(&[][..], |(_, names)| names.as_slice());
        let mut ids = crate::native_capture::declared_assets_for_components(
            engine,
            components,
            &mut self.declared_assets,
        )?;
        let mut textures = engine_features::particle_texture_ids(world);
        textures.extend(engine_features::trail_texture_ids(world));
        let ui_textures = engine_features::ui_texture_ids(world);
        for tex_id in &ui_textures {
            self.ui_texture_ids.insert(tex_id.clone());
            // If this texture was previously loaded strictly as a non-UI PBR texture (without
            // populating `ui_images`), lazily decode its RGBA8 copy now that UI references it.
            if self.retained.contains(tex_id)
                && !self.ui_images.contains_key(tex_id)
                && let Some(asset) = self.assets.get(tex_id)
                && matches!(asset.kind.as_str(), "texture" | "ktx2")
            {
                let bytes = self.package.read_payload(&asset.path)?;
                let decoded = PreparedTexture::decode_base_only(&bytes)?;
                let (width, height, rgba) = decoded.rgba();
                self.ui_images.insert(
                    tex_id.clone(),
                    Arc::new(crate::native_ui::NativeUiImage {
                        width,
                        height,
                        rgba: rgba.to_vec(),
                    }),
                );
            }
        }
        textures.extend(ui_textures);
        textures.extend(super::sprite_batch_texture_ids(engine));
        let references = renderer.render_asset_refs(engine.presentation_ref(), textures);
        if self.degrade.is_some() {
            self.hints.clear();
            for (set, kind) in [
                (&references.meshes, "mesh"),
                (&references.textures, "texture"),
                (&references.programs, "material_program"),
                (&references.instance_tables, "instance_table"),
            ] {
                for id in set {
                    self.hints.insert(id.clone(), kind);
                }
            }
        }
        ids.extend(references.meshes);
        ids.extend(references.textures);
        ids.extend(references.programs);
        ids.extend(references.instance_tables);
        for entity in engine.presentation_ref() {
            if let Some(vat) = entity.vat_crowd.as_deref() {
                if self.degrade.is_some() {
                    self.hints.insert(vat.atlas_asset.clone(), "vat");
                }
                ids.insert(vat.atlas_asset.clone());
            }
        }
        if world.has_component_type::<engine_features::AudioMixer>()
            && let Some(mix) = engine_features::extract_audio_mix(world)?
        {
            if self.degrade.is_some() {
                for voice in &mix.voices {
                    self.hints.insert(voice.asset.clone(), "audio");
                }
            }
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
        } else {
            self.owned_engine_cache.insert(owner.to_owned(), cache_key);
        }
        Ok(())
    }
    /// Add the first bounded stream window to a candidate's admission pins.
    #[cfg(any(feature = "native", feature = "mobile"))]
    pub fn own_initial_audio(&mut self, owner: &str, engine: &Engine) -> Result<()> {
        let mut ids = self.ledger.ids(owner);
        ids.extend(self.required_audio(engine)?);
        self.own_ids(owner, ids, 0)
    }
    /// Callback phase can lag simulation phase. Pin both windows until the
    /// callback has moved on; cancellation settles workers before reclaiming bytes.
    #[cfg(any(feature = "native", feature = "mobile"))]
    pub fn own_audio(&mut self, engine: &Engine, audio: &NativeAudio) -> Result<()> {
        if self.audio_reservations.is_empty()
            && !audio.has_voices()
            && self.ledger.ids("audio-output").is_empty()
        {
            return Ok(());
        }
        let world = engine.world();
        let audio_key = (
            world.world_instance_id(),
            world.world_swap_epoch(),
            world.audio_mutation_epoch(),
        );
        if (!self.has_audio_streams || !audio.has_voices())
            && self.owned_audio_ready
            && self.owned_audio_cache == Some(audio_key)
        {
            return Ok(());
        }
        let mut ids = self.required_audio(engine)?;
        ids.extend(audio.callback_assets()?);
        self.own_ids("audio-output", ids, 0)?;
        self.ledger.trim();
        self.cancel_unowned();
        if self.audio_reservations.is_empty() {
            self.owned_audio_cache = Some(audio_key);
            self.owned_audio_ready = self.ledger.ready("audio-output");
            return Ok(());
        }
        // A decoder may finish while an old callback snapshot still occupies
        // the audio budget. Retry only capacity failures after actual residency
        // plus every already queued/in-flight audio reservation leaves room.
        // Charging each retry immediately prevents competing retries from
        // repeatedly decoding into the same available capacity.
        let entries = self.ledger.status().entries;
        let has_capacity_retry = entries.iter().any(|entry| {
            entry.error.as_deref() == Some(crate::native_audio::AUDIO_CAPACITY_ERROR)
                && self.assets[&entry.id].kind == "audio"
        });
        if !has_capacity_retry {
            self.owned_audio_cache = Some(audio_key);
            self.owned_audio_ready = self.ledger.ready("audio-output");
            return Ok(());
        }
        let mut available = (crate::native_audio::MAX_NATIVE_AUDIO_BYTES as u64)
            .saturating_sub(audio.resident_bytes()? as u64);
        for entry in &entries {
            if self.assets[&entry.id].kind == "audio"
                && matches!(entry.phase, "queued" | "loading" | "cancelling")
            {
                available = available.saturating_sub(self.request(&entry.id)?.decoded);
            }
        }
        let wanted = self.ledger.ids("audio-output");
        for entry in entries {
            if wanted.contains(&entry.id) && self.assets[&entry.id].kind == "audio" {
                let decoded = self.request(&entry.id)?.decoded;
                if reserve_audio_retry(entry.error.as_deref(), decoded, &mut available) {
                    self.ledger.retry(&entry.id)?;
                }
            }
        }
        self.owned_audio_cache = Some(audio_key);
        self.owned_audio_ready = false;
        Ok(())
    }
    /// The clips the world needs. In degrade mode a voice whose clip has no metadata (it degraded at
    /// construction) is skipped instead of failing.
    #[cfg(any(feature = "native", feature = "mobile"))]
    fn required_audio(&self, engine: &Engine) -> Result<BTreeSet<String>> {
        if self.degrade.is_some() {
            self.audio_metadata
                .required_assets_lenient(engine.world(), 1. / 60.)
        } else {
            self.audio_metadata
                .required_assets(engine.world(), 1. / 60.)
        }
    }
    #[cfg(feature = "native")]
    pub fn promote(&mut self) -> Result<()> {
        self.owned_engine_cache.clear();
        self.own_ids("active", self.ledger.ids("candidate"), 0)?;
        self.ledger.release("candidate");
        self.ledger.trim();
        Ok(())
    }
    #[cfg(feature = "native")]
    pub fn release(&mut self, owner: &str) {
        self.owned_engine_cache.remove(owner);
        if owner == "audio-output" {
            self.owned_audio_cache = None;
            self.owned_audio_ready = false;
        }
        self.ledger.release(owner);
        self.cancel_unowned();
    }
    fn ensure_worker_pool(&mut self) {
        if self.pool_tx.is_some() {
            return;
        }
        let (work_tx, work_rx) = mpsc::channel::<WorkItem>();
        let shared_rx = Arc::new(Mutex::new(work_rx));
        let count = self.worker_count.max(1);
        for idx in 0..count {
            let rx = Arc::clone(&shared_rx);
            let done_tx = self.done_tx.clone();
            let builder = std::thread::Builder::new().name(format!("engine-resource-{idx}"));
            let handle = builder
                .spawn(move || {
                    loop {
                        let item = {
                            let Ok(guard) = rx.lock() else {
                                break;
                            };
                            match guard.recv() {
                                Ok(item) => item,
                                Err(_) => break,
                            }
                        };
                        let result = decode_work_item(&item);
                        if done_tx
                            .send(CompletedJob {
                                ticket: item.ticket,
                                result,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .expect("spawn resource worker pool thread");
            self.pool_workers.push(handle);
            #[cfg(test)]
            {
                self.pool_threads_spawned = self.pool_threads_spawned.saturating_add(1);
            }
        }
        self.pool_tx = Some(work_tx);
    }

    fn cancel_unowned(&self) {
        for (ticket, cancel) in self.in_flight_jobs.values() {
            if self.ledger.cancelled(ticket) {
                cancel.store(true, Ordering::Relaxed);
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
        if self.in_flight_jobs.is_empty()
            && self.pending_uploads.is_empty()
            && self.upload.is_none()
        {
            return Err("Resource budget cannot admit the complete active/candidate set".into());
        }
        Ok(false)
    }

    fn admit_upload_job(
        &mut self,
        job: CompletedJob,
        renderer: &mut SceneRenderer,
        audio: &mut NativeAudio,
    ) -> Result<bool> {
        if self.ledger.cancelled(&job.ticket) {
            self.ledger.settle(&job.ticket, Err("Cancelled".into()))?;
            return Ok(false);
        }
        let id = job.ticket.request.id.clone();
        let admission = job.result.and_then(|payload| match payload {
            Payload::Mesh(mesh) => {
                renderer.begin_mesh_upload(&id, mesh)?;
                Ok(true)
            }
            Payload::Texture { texture, ui_image } => {
                renderer.begin_texture_upload(&id, texture)?;
                if let Some(image) = ui_image {
                    self.ui_images.insert(id.clone(), image);
                }
                Ok(true)
            }
            _ => Ok(false),
        });
        match admission {
            Ok(true) => {
                self.upload = Some(job.ticket);
                Ok(true)
            }
            result => {
                self.settle_device(job.ticket, result.map(|_| ()), renderer, audio)?;
                Ok(false)
            }
        }
    }

    /// Transfers use at most 2 MiB / 32 steps per host turn and yield after
    /// 2 ms between steps. Multiple completed small assets settle within one
    /// frame budget. A ticket stays reserved until publication or cancellation.
    pub fn poll(&mut self, renderer: &mut SceneRenderer, audio: &mut NativeAudio) -> Result<()> {
        self.cancel_unowned();
        let start = std::time::Instant::now();
        #[cfg(test)]
        let mut settled_this_poll = 0usize;

        if let Some(ticket) = &self.upload
            && self.ledger.cancelled(ticket)
        {
            renderer.cancel_upload();
            let ticket = self.upload.take().unwrap();
            self.ledger.settle(&ticket, Err("Cancelled".into()))?;
            self.cancelled_uploads += 1;
        }

        // Drop any cancelled queued uploads before draining new completions.
        let mut kept_uploads = VecDeque::with_capacity(self.pending_uploads.len());
        while let Some(job) = self.pending_uploads.pop_front() {
            if self.ledger.cancelled(&job.ticket) {
                self.ledger.settle(&job.ticket, Err("Cancelled".into()))?;
            } else {
                kept_uploads.push_back(job);
            }
        }
        self.pending_uploads = kept_uploads;

        // Drain completed worker results within the 2 ms frame budget so multiple small
        // assets (audio, programs, instance tables, VATs, KRIG2 rigs, small textures/meshes)
        // settle in the same host turn.
        while let Ok(done) = self.done_rx.try_recv() {
            self.in_flight_jobs.remove(&done.ticket.serial);
            if self.ledger.cancelled(&done.ticket) {
                drop(done.result);
                self.ledger.settle(&done.ticket, Err("Cancelled".into()))?;
                continue;
            }
            let id = done.ticket.request.id.clone();
            let result = self.lab_injection(&id, done.result);
            match result {
                Ok(payload @ (Payload::Mesh(_) | Payload::Texture { .. })) => {
                    self.pending_uploads.push_back(CompletedJob {
                        ticket: done.ticket,
                        result: Ok(payload),
                    });
                }
                Ok(Payload::Audio(clip)) => {
                    let res = audio.insert_prepared(clip);
                    self.settle_device(done.ticket, res, renderer, audio)?;
                    #[cfg(test)]
                    {
                        settled_this_poll += 1;
                    }
                }
                Ok(Payload::InstanceTable(bytes)) => {
                    let res = renderer
                        .import_instance_table(&id, &bytes)
                        .map(|_| ())
                        .map_err(|e| e.to_string());
                    self.settle_device(done.ticket, res, renderer, audio)?;
                    #[cfg(test)]
                    {
                        settled_this_poll += 1;
                    }
                }
                Ok(Payload::Program(bytes)) => {
                    let res = renderer
                        .import_material_program(&id, &bytes)
                        .and_then(pollster::block_on)
                        .map(|_| ())
                        .map_err(|e| e.to_string());
                    self.settle_device(done.ticket, res, renderer, audio)?;
                    #[cfg(test)]
                    {
                        settled_this_poll += 1;
                    }
                }
                Ok(Payload::Vat(bytes)) => {
                    let res = renderer.load_vat_atlas(&id, &bytes);
                    self.settle_device(done.ticket, res, renderer, audio)?;
                    #[cfg(test)]
                    {
                        settled_this_poll += 1;
                    }
                }
                Ok(Payload::RigV2(clips)) => {
                    self.rig_clips.insert(id, clips);
                    self.settle_device(done.ticket, Ok(()), renderer, audio)?;
                    #[cfg(test)]
                    {
                        settled_this_poll += 1;
                    }
                }
                Err(error) => {
                    self.settle_device(done.ticket, Err(error), renderer, audio)?;
                    #[cfg(test)]
                    {
                        settled_this_poll += 1;
                    }
                }
            }
            if start.elapsed().as_secs_f64() >= 0.002 {
                break;
            }
        }

        if self.upload.is_none() {
            while let Some(job) = self.pending_uploads.pop_front() {
                if self.admit_upload_job(job, renderer, audio)? {
                    break;
                }
            }
        }

        if self.upload.is_some() {
            let transfer_start = std::time::Instant::now();
            let mut bytes = 0usize;
            for _ in 0..32 {
                // One compressed mip can be larger than the whole budget.
                let remaining = (2 * 1024 * 1024usize).saturating_sub(bytes);
                if remaining < 16 * 1024 || start.elapsed().as_secs_f64() >= 0.002 {
                    break;
                }
                if self.upload.is_none() {
                    while let Some(job) = self.pending_uploads.pop_front() {
                        if self.admit_upload_job(job, renderer, audio)? {
                            break;
                        }
                    }
                    if self.upload.is_none() {
                        break;
                    }
                }
                match renderer.advance_upload(remaining.min(256 * 1024)) {
                    Ok(progress) => {
                        bytes += progress.bytes;
                        if progress.metadata.is_some() {
                            let ticket = self.upload.take().unwrap();
                            self.settle_device(ticket, Ok(()), renderer, audio)?;
                            #[cfg(test)]
                            {
                                settled_this_poll += 1;
                            }
                        }
                    }
                    Err(error) => {
                        renderer.cancel_upload();
                        let ticket = self.upload.take().unwrap();
                        self.settle_device(ticket, Err(error), renderer, audio)?;
                        #[cfg(test)]
                        {
                            settled_this_poll += 1;
                        }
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
        #[cfg(test)]
        {
            self.settled_per_poll_max = self.settled_per_poll_max.max(settled_this_poll);
        }
        self.max_upload_ms = self
            .max_upload_ms
            .max(start.elapsed().as_secs_f64() * 1000.);
        self.start(renderer, audio)
    }
    /// D1 (lab builds only): the first worker result of each requested kind becomes an error, so
    /// the fault takes the real degrade path.
    fn lab_injection<T>(&self, id: &str, result: Result<T>) -> Result<T> {
        let Some(faults) = &self.degrade else {
            return result;
        };
        if result.is_ok()
            && presentation_faults::lock(faults).take_injection(&self.assets[id].kind, id)
        {
            return Err("lab_injected".into());
        }
        result
    }
    fn settle_device(
        &mut self,
        ticket: Ticket,
        result: Result<()>,
        renderer: &mut SceneRenderer,
        audio: &mut NativeAudio,
    ) -> Result<()> {
        self.settlement_epoch = self.settlement_epoch.wrapping_add(1);
        self.owned_audio_cache = None;
        self.owned_audio_ready = false;
        let id = &ticket.request.id;
        let kind = &self.assets[id].kind;
        if result.is_err() {
            self.ui_images.remove(id);
            self.rig_clips.remove(id);
        }
        if self.degrade.is_some()
            && let Err(error) = &result
        {
            let transient =
                error == "Cancelled" || error == crate::native_audio::AUDIO_CAPACITY_ERROR;
            if !transient && matches!(renderer.status(), RenderStatus::Lost { .. }) {
                // A loss is not the resource's fault: queue it again; the host re-admits (L8).
                self.ledger.settle(&ticket, Err(error.clone()))?;
                // A cancelled or released ticket is no longer failed: nothing to queue again.
                let _ = self.ledger.retry(&ticket.request.id);
                return self.reconcile(renderer, audio, true);
            }
            if !transient {
                let (id, kind, error) = (id.clone(), kind.clone(), error.clone());
                self.ledger.settle(&ticket, Err(error.clone()))?;
                self.degrade(&id, &kind, &error)?;
                return self.reconcile(renderer, audio, true);
            }
        }
        let (id, kind) = (&ticket.request.id, &self.assets[&ticket.request.id].kind);
        let result = result.map(|()| {
            let decoded_bytes = match kind.as_str() {
                "audio" => audio.resource_bytes(id),
                "mesh" | "moldpack_asset" => renderer.resource_bytes("mesh", id),
                "texture" | "ktx2" => {
                    renderer.resource_bytes("texture", id)
                        + self.ui_images.get(id).map_or(0, |image| image.rgba.len())
                }
                "vat" | "rig_v2" => self.assets[id].bytes as usize,
                _ => renderer.resource_bytes(kind, id),
            };
            (0, decoded_bytes as u64)
        });
        if let Err(error) = &result
            && kind == "audio"
            && self.reported_audio_failures.insert(id.clone())
        {
            eprintln!(
                "Native audio resource {id} failed: {error}; output remains silent until an available playback window"
            );
        }
        self.ledger.settle(&ticket, result)?;
        // Failed admission can have populated a partial cache. Reconcile even
        // when the set of successfully retained IDs has not changed.
        self.reconcile(renderer, audio, true)
    }
    /// Reserve and dispatch jobs onto the persistent bounded worker pool.
    pub fn start(&mut self, renderer: &mut SceneRenderer, audio: &mut NativeAudio) -> Result<()> {
        self.cancel_unowned();
        let bc_supported = renderer.bc_textures_supported();
        let etc2_supported = renderer.etc2_textures_supported();
        while let Some(ticket) = self.ledger.reserve_next()? {
            self.reconcile(renderer, audio, false)?;
            self.ensure_worker_pool();
            *self.loads.entry(ticket.request.id.clone()).or_default() += 1;
            let asset = self.assets[&ticket.request.id].clone();
            let package = self.package.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            let needs_ui_image = self.ui_texture_ids.contains(&ticket.request.id);
            let serial = ticket.serial;
            let item = WorkItem {
                ticket: ticket.clone(),
                asset,
                package,
                cancel: Arc::clone(&cancel),
                needs_ui_image,
                bc_supported,
                etc2_supported,
            };
            if let Some(tx) = &self.pool_tx
                && tx.send(item).is_ok()
            {
                self.in_flight_jobs.insert(serial, (ticket, cancel));
            } else {
                self.ledger
                    .settle(&ticket, Err("Resource worker pool closed".into()))?;
            }
        }
        self.reconcile(renderer, audio, false)
    }
    /// Replay only retained GPU content into an isolated replacement device.
    /// Ledger ownership, pending workers and audio residency stay unchanged.
    #[cfg(feature = "native")]
    pub fn reconstruct_gpu(&mut self, renderer: &mut SceneRenderer) -> Result<()> {
        self.owned_engine_cache.clear();
        if let Some(ticket) = self.upload.take() {
            self.ledger
                .settle(&ticket, Err("GPU lost during upload".into()))?;
            self.ledger.retry(&ticket.request.id)?;
        }
        // A loss may have arrived while poll() was settling an upload, before
        // the host observed it. Retry only device-backed entries; audio and
        // simulation ownership are independent of this reconstruction.
        for entry in self.ledger.status().entries {
            if entry.phase == "failed"
                && !matches!(self.assets[&entry.id].kind.as_str(), "audio" | "rig_v2")
            {
                self.ledger.retry(&entry.id)?;
            }
        }
        let retained = self.ledger.retained();
        let bc_supported = renderer.bc_textures_supported();
        let etc2_supported = renderer.etc2_textures_supported();
        for kind in [
            "mesh",
            "moldpack_asset",
            "material_program",
            "texture",
            "ktx2",
            "instance_table",
            "vat",
        ] {
            for id in &retained {
                let asset = &self.assets[id];
                if asset.kind != kind {
                    continue;
                }
                let bytes = self.package.read_payload(&asset.path)?;
                if bytes.len() as u64 != asset.bytes
                    || (!asset.verified_immutable && crate::digest(&bytes) != *id)
                {
                    return Err("Resource content changed during GPU recovery".into());
                }
                match kind {
                    "mesh" => {
                        renderer.import_glb(id, &bytes)?;
                    }
                    "moldpack_asset" => {
                        let loaded = engine_assets::moldpack::load_moldpack_bytes(&bytes)?;
                        let pack_asset = loaded
                            .pack
                            .assets
                            .first()
                            .ok_or_else(|| "MOLDPAK1 archive contains no assets".to_owned())?;
                        let prepared = PreparedMesh::from_moldpack_asset_with_features(
                            pack_asset,
                            0,
                            &loaded.compressed_textures,
                            bc_supported,
                            etc2_supported,
                        )?;
                        renderer.import_prepared_mesh(id, prepared)?;
                    }
                    "instance_table" => {
                        renderer.import_instance_table(id, &bytes)?;
                    }
                    "texture" | "ktx2" => {
                        renderer.import_texture(id, &bytes)?;
                    }
                    "vat" => {
                        renderer.load_vat_atlas(id, &bytes)?;
                    }
                    _ => {
                        pollster::block_on(renderer.import_material_program(id, &bytes)?)?;
                    }
                }
            }
        }
        Ok(())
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
        let mut render_refs = RenderAssetRefs::default();
        let mut audio_ids = BTreeSet::new();
        for id in &retained {
            match self.assets[id].kind.as_str() {
                "mesh" | "moldpack_asset" => {
                    render_refs.meshes.insert(id.clone());
                }
                "texture" | "ktx2" => {
                    render_refs.textures.insert(id.clone());
                }
                "material_program" => {
                    render_refs.programs.insert(id.clone());
                }
                "instance_table" => {
                    render_refs.instance_tables.insert(id.clone());
                }
                "audio" => {
                    audio_ids.insert(id.clone());
                }
                _ => {}
            }
        }
        renderer.retain_render_asset_refs(&render_refs)?;
        audio.retain_assets(&audio_ids);
        self.ui_images.retain(|id, _| retained.contains(id));
        self.rig_clips.retain(|id, _| retained.contains(id));
        self.retained = retained;
        Ok(())
    }
}
/// Only an explicit capacity rejection is recoverable without new content.
#[cfg(any(feature = "native", feature = "mobile", test))]
fn reserve_audio_retry(error: Option<&str>, decoded: u64, available: &mut u64) -> bool {
    if error != Some(crate::native_audio::AUDIO_CAPACITY_ERROR) || decoded > *available {
        return false;
    }
    *available -= decoded;
    true
}

#[cfg(test)]
fn declared_assets(engine: &Engine) -> Result<BTreeSet<String>> {
    crate::native_capture::declared_assets(engine)
}

impl Drop for Resources {
    fn drop(&mut self) {
        // Never detach decode workers when a window/proof exits. Cancellation
        // is cooperative between bounded operations, not an unsafe thread kill.
        for (_, cancel) in self.in_flight_jobs.values() {
            cancel.store(true, Ordering::Relaxed);
        }
        drop(self.pool_tx.take());
        for worker in self.pool_workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    #[test]
    fn audio_retry_waits_for_capacity_and_charges_competing_work() {
        let capacity_error = Some(crate::native_audio::AUDIO_CAPACITY_ERROR);
        let mut available = 0;
        assert!(!reserve_audio_retry(capacity_error, 16, &mut available));
        available = 16; // Prior callback snapshot has now retired.
        assert!(!reserve_audio_retry(
            Some("Resource content changed"),
            16,
            &mut available
        ));
        assert_eq!(available, 16);
        assert!(reserve_audio_retry(capacity_error, 16, &mut available));
        assert_eq!(available, 0);
        assert!(!reserve_audio_retry(capacity_error, 16, &mut available));
        // Queued/in-flight work keeps its charge until settlement; a second
        // candidate cannot use the same capacity on the following host turn.
        let resident = 0_u64;
        let queued = 16_u64;
        available = 16_u64.saturating_sub(resident).saturating_sub(queued);
        assert!(!reserve_audio_retry(capacity_error, 16, &mut available));
    }
    #[test]
    fn rolling_stream_pins_cancel_late_decode_without_losing_shared_chunks() {
        let mut ledger = ResourceLedger::new(Budget {
            encoded: 64,
            decoded: 128,
            concurrent: 2,
        })
        .unwrap();
        let chunk = |digit: &str| Request {
            id: digit.repeat(64),
            encoded: 8,
            decoded: 16,
        };
        let first = chunk("a");
        let shared = chunk("b");
        ledger
            .own("audio-output", vec![first.clone(), shared.clone()], 0)
            .unwrap();
        ledger.own("candidate", vec![shared.clone()], 0).unwrap();
        let obsolete = ledger.reserve_next().unwrap().unwrap();
        let retained = ledger.reserve_next().unwrap().unwrap();
        assert_eq!(obsolete.request.id, first.id);
        ledger.own("audio-output", vec![shared.clone()], 0).unwrap();
        assert!(ledger.cancelled(&obsolete));
        assert!(!ledger.cancelled(&retained));
        // A successful decode arriving after cancellation cannot resurrect PCM.
        ledger.settle(&obsolete, Ok((0, 16))).unwrap();
        ledger.settle(&retained, Ok((0, 16))).unwrap();
        ledger.trim();
        assert_eq!(ledger.retained(), BTreeSet::from([shared.id.clone()]));
        ledger.release("audio-output");
        ledger.trim();
        assert!(ledger.ready("candidate"));
        ledger.release("candidate");
        ledger.trim();
        assert!(ledger.retained().is_empty());
        assert_eq!(ledger.status().resident_decoded, 0);
        assert_eq!(ledger.status().reserved_decoded, 0);
    }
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

/// A mixer cue clip that is not sounding must be owned and loaded by the mobile
/// host's ownership order (own_engine, own_initial_audio, own_audio, poll) and stay resident, so
/// a cue played later has its clip.
#[cfg(all(test, feature = "mobile"))]
mod mobile_audio_ownership_tests {
    use super::*;
    use engine_core::EngineBuilder;
    use engine_features::{AudioPlayOptions, FeaturesPlugin, play_cue};
    use presentation_faults::Shared as Faults;
    use sha2::{Digest, Sha256};

    const MIXER: &str = "ca000000-0000-4000-8000-000000000001";

    fn wav() -> Vec<u8> {
        let samples = vec![0_i16; 8000];
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + samples.len() as u32 * 2).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(8000_u32.to_le_bytes());
        bytes.extend(16000_u32.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((samples.len() as u32 * 2).to_le_bytes());
        bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        bytes
    }
    fn package(root: &std::path::Path, clip: &[u8], id: &str) -> VerifiedPackage {
        let player = root.join("player");
        std::fs::create_dir_all(player.join("assets")).unwrap();
        let sha = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let path = format!("assets/{id}.wav");
        let index = serde_json::to_vec(
            &json!([{"asset_id":id,"kind":"audio","path":path,"bytes":clip.len()}]),
        )
        .unwrap();
        let files = [
            ("scene.json", b"{}".to_vec()),
            ("export-manifest.json", b"{}".to_vec()),
            ("assets.index.json", index),
            (path.as_str(), clip.to_vec()),
        ];
        let mut payloads = Vec::new();
        for (name, bytes) in &files {
            std::fs::write(player.join(name), bytes).unwrap();
            payloads.push(json!({"path":name,"bytes":bytes.len(),"sha256":sha(bytes)}));
        }
        std::fs::write(
            root.join("desktop.json"),
            serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.audio-own","app_name":"Audio Own","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads})).unwrap(),
        )
        .unwrap();
        crate::verify_native_package(&root.join("desktop.json"), &player).unwrap()
    }
    fn settle(resources: &mut Resources, renderer: &mut SceneRenderer, audio: &mut NativeAudio) {
        for _ in 0..5000 {
            resources.poll(renderer, audio).unwrap();
            if resources.ready("active").unwrap() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("resources never became ready");
    }

    /// A package of arbitrary indexed payloads: `(kind, bytes)`; each id is its payload's digest.
    fn package_of(root: &std::path::Path, assets: &[(&str, &[u8])]) -> VerifiedPackage {
        let player = root.join("player");
        std::fs::create_dir_all(player.join("assets")).unwrap();
        let sha = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let mut index = Vec::new();
        let mut files = vec![
            ("scene.json".to_string(), b"{}".to_vec()),
            ("export-manifest.json".to_string(), b"{}".to_vec()),
        ];
        for (kind, bytes) in assets {
            let id = sha(bytes);
            let extension = match *kind {
                "mesh" => "glb",
                "texture" => "png",
                "audio" => "wav",
                "material_program" => "material",
                _ => "instances",
            };
            let path = format!("assets/{id}.{extension}");
            index.push(json!({"asset_id":id,"kind":kind,"path":path,"bytes":bytes.len()}));
            files.push((path, bytes.to_vec()));
        }
        files.push((
            "assets.index.json".to_string(),
            serde_json::to_vec(&index).unwrap(),
        ));
        let mut payloads = Vec::new();
        for (name, bytes) in &files {
            std::fs::write(player.join(name), bytes).unwrap();
            payloads.push(json!({"path":name,"bytes":bytes.len(),"sha256":sha(bytes)}));
        }
        std::fs::write(
            root.join("desktop.json"),
            serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.degrade","app_name":"Degrade","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads})).unwrap(),
        )
        .unwrap();
        crate::verify_native_package(&root.join("desktop.json"), &player).unwrap()
    }
    fn id_of(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }
    fn faults_of(faults: &Faults) -> Vec<(String, String, String)> {
        presentation_faults::lock(faults).report_json()["presentation_faults"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let text = |key: &str| e[key].as_str().unwrap().to_owned();
                (text("id"), text("kind"), text("reason"))
            })
            .collect()
    }
    fn mixer_engine(clip: &str) -> Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let mut scene = engine_legacy::sample_scene();
        scene.entities.clear();
        scene.entities.insert(
            MIXER.into(),
            serde_json::from_value(json!({
                "label":"Mixer","parent":null,"components":{"engine.audio_mixer@1":{
                    "buses":{"master":{"gain":1.0}},
                    "cues":{"ping":{"bus":"master","variants":[{"asset":clip,"duration_ticks":60}]}}
                }}
            }))
            .unwrap(),
        );
        builder.build(scene, 1).unwrap()
    }

    #[test]
    fn degrade_mode_records_missing_and_corrupt_assets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let clip = wav();
        let (mesh, table) = (b"not a glb".as_slice(), b"not a table".as_slice());
        let package = package_of(
            &root,
            &[("mesh", mesh), ("instance_table", table), ("audio", &clip)],
        );
        let faults = presentation_faults::shared();
        let mut resources = Resources::new_degrading(package, faults.clone()).unwrap();
        let mut renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
        let mut audio = NativeAudio::open().unwrap();
        let absent = "f".repeat(64);
        let ids = [id_of(mesh), id_of(table), id_of(&clip), absent.clone()];
        resources
            .own_ids("active", ids.iter().cloned().collect(), 0)
            .unwrap();
        // The id the package does not hold is recorded at ownership; the clip still loads.
        assert_eq!(resources.ledger.ids("active").len(), 3);
        settle(&mut resources, &mut renderer, &mut audio);
        let recorded = faults_of(&faults);
        assert_eq!(recorded.len(), 3, "{recorded:?}");
        for (id, kind) in [
            (&ids[0], "mesh"),
            (&ids[1], "instance_table"),
            (&absent, "unknown"),
        ] {
            let hits: Vec<_> = recorded.iter().filter(|r| &r.0 == id).collect();
            assert_eq!(hits.len(), 1, "{id} recorded once");
            assert_eq!(hits[0].1, kind);
        }
        assert!(recorded.iter().any(|r| r.2 == "missing_from_package"));
        assert_eq!(
            resources.ledger.ids("active"),
            BTreeSet::from([ids[2].clone()])
        );
        // Nothing records twice, and the degraded ids are never requested again.
        resources
            .own_ids("active", ids.iter().cloned().collect(), 0)
            .unwrap();
        settle(&mut resources, &mut renderer, &mut audio);
        assert_eq!(faults_of(&faults).len(), 3);
        assert!(resources.loads.get(&ids[0]).copied().unwrap_or(0) <= 1);
    }

    #[test]
    fn degrade_mode_constructor_records_bad_audio_and_program() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (bad_clip, bad_program) = (b"not audio".as_slice(), b"not a program".as_slice());
        let package = package_of(
            &root,
            &[("audio", bad_clip), ("material_program", bad_program)],
        );
        let faults = presentation_faults::shared();
        let mut resources = Resources::new_degrading(package, faults.clone()).unwrap();
        let ids = [id_of(bad_clip), id_of(bad_program)];
        let recorded = faults_of(&faults);
        assert_eq!(recorded.len(), 2, "{recorded:?}");
        assert!(recorded.iter().any(|r| r.0 == ids[0] && r.1 == "audio"));
        assert!(
            recorded
                .iter()
                .any(|r| r.0 == ids[1] && r.1 == "material_program")
        );
        // The assets stay indexed but are never owned: no panic on `audio_reservations[id]`.
        resources
            .own_ids("active", ids.iter().cloned().collect(), 0)
            .unwrap();
        assert!(resources.ledger.ids("active").is_empty());
        // A voice whose clip degraded at construction is skipped by the lenient required set.
        let engine = mixer_engine(&ids[0]);
        let renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
        let audio = NativeAudio::open().unwrap();
        resources.own_engine("active", &engine, &renderer).unwrap();
        resources.own_initial_audio("active", &engine).unwrap();
        resources.own_audio(&engine, &audio).unwrap();
        assert!(resources.ledger.ids("active").is_empty());
        assert_eq!(faults_of(&faults).len(), 2);
    }

    #[test]
    fn fail_closed_mode_keeps_todays_errors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (bad_clip, mesh) = (b"not audio".as_slice(), b"not a glb".as_slice());
        let package = package_of(&root.join("a"), &[("audio", bad_clip)]);
        let closed = Resources::new(package)
            .err()
            .expect("a bad audio header fails the constructor");
        let faults = presentation_faults::shared();
        let package = package_of(&root.join("b"), &[("audio", bad_clip)]);
        Resources::new_degrading(package, faults.clone()).unwrap();
        assert_eq!(
            faults_of(&faults)[0].2,
            closed,
            "the same error, now recorded"
        );
        // A missing id and a payload that fails decode stay fatal without degrade mode.
        let package = package_of(&root.join("c"), &[("mesh", mesh)]);
        let mut resources = Resources::new(package).unwrap();
        let absent = "f".repeat(64);
        assert_eq!(
            resources
                .own_ids("active", BTreeSet::from([absent.clone()]), 0)
                .unwrap_err(),
            format!("Resource missing from package: {absent}")
        );
        let mut renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
        let mut audio = NativeAudio::open().unwrap();
        resources
            .own_ids("active", BTreeSet::from([id_of(mesh)]), 0)
            .unwrap();
        let mut error = None;
        for _ in 0..5000 {
            resources.poll(&mut renderer, &mut audio).unwrap();
            if let Err(e) = resources.ready("active") {
                error = Some(e);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(
            error.as_deref(),
            Some("glb_size_or_header at : Expected a self-contained GLB of at most 64 MiB"),
            "a mesh that fails decode faults the closed host with today's decoder error"
        );
    }

    #[test]
    fn transients_are_not_faults() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let clip = wav();
        let package = package_of(&root, &[("audio", &clip)]);
        let faults = presentation_faults::shared();
        let mut resources = Resources::new_degrading(package, faults.clone()).unwrap();
        let mut renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
        let mut audio = NativeAudio::open().unwrap();
        let id = id_of(&clip);
        resources
            .own_ids("active", BTreeSet::from([id.clone()]), 0)
            .unwrap();
        for error in ["Cancelled", crate::native_audio::AUDIO_CAPACITY_ERROR] {
            let ticket = resources.ledger.reserve_next().unwrap().unwrap();
            resources
                .settle_device(ticket, Err(error.into()), &mut renderer, &mut audio)
                .unwrap();
            assert!(faults_of(&faults).is_empty(), "{error} is not a fault");
            assert!(resources.ledger.ids("active").contains(&id), "still owned");
            resources.ledger.retry(&id).unwrap();
        }
    }

    #[test]
    fn idle_cue_variants_are_owned_and_a_later_cue_plays() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let clip = wav();
        let id = format!("{:x}", Sha256::digest(&clip));
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let mut scene = engine_legacy::sample_scene();
        scene.entities.clear();
        scene.entities.insert(
            MIXER.into(),
            serde_json::from_value(json!({
                "label":"Mixer","parent":null,"components":{"engine.audio_mixer@1":{
                    "buses":{"master":{"gain":1.0}},
                    "cues":{"ping":{"bus":"master","variants":[{"asset":id,"duration_ticks":60}]}}
                }}
            }))
            .unwrap(),
        );
        let engine = builder.build(scene, 1).unwrap();
        let mut renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
        let mut audio = NativeAudio::open().unwrap();

        // The mobile order: own_engine, own_initial_audio, then readiness waits for the clip.
        let mut resources = Resources::new(package(&root.join("own"), &clip, &id)).unwrap();
        resources.own_engine("active", &engine, &renderer).unwrap();
        resources.own_initial_audio("active", &engine).unwrap();
        settle(&mut resources, &mut renderer, &mut audio);
        audio.validate_world(engine.world(), 1. / 60.).unwrap();

        // Later turns: own_engine re-owns "active" without the cue; own_audio keeps it resident.
        resources.own_engine("active", &engine, &renderer).unwrap();
        resources.own_audio(&engine, &audio).unwrap();
        resources.start(&mut renderer, &mut audio).unwrap();
        settle(&mut resources, &mut renderer, &mut audio);
        let playing = engine
            .edited_candidate(|world| {
                play_cue(world, MIXER, "ping", AudioPlayOptions::default()).map(|_| ())
            })
            .unwrap();
        resources.own_engine("active", &playing, &renderer).unwrap();
        resources.own_audio(&playing, &audio).unwrap();
        resources.start(&mut renderer, &mut audio).unwrap();
        settle(&mut resources, &mut renderer, &mut audio);
        audio.sync(playing.world(), 1. / 60., false).unwrap();
    }
}

#[cfg(all(test, feature = "native"))]
mod desktop_resource_tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    fn synth_wav(sample_value: i16) -> Vec<u8> {
        let samples = vec![sample_value; 800];
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + samples.len() as u32 * 2).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(8000_u32.to_le_bytes());
        bytes.extend(16000_u32.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((samples.len() as u32 * 2).to_le_bytes());
        bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        bytes
    }

    fn desktop_package(root: &std::path::Path, assets: &[(&str, &[u8])]) -> VerifiedPackage {
        let player = root.join("player");
        std::fs::create_dir_all(player.join("assets")).unwrap();
        let sha = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let mut index = Vec::new();
        let mut files = vec![
            ("scene.json".to_string(), b"{}".to_vec()),
            ("export-manifest.json".to_string(), b"{}".to_vec()),
        ];
        for (kind, bytes) in assets {
            let id = sha(bytes);
            let ext = match *kind {
                "mesh" => "glb",
                "texture" => "png",
                "audio" => "wav",
                "material_program" => "material",
                _ => "bin",
            };
            let path = format!("assets/{id}.{ext}");
            index.push(json!({"asset_id":id,"kind":kind,"path":path,"bytes":bytes.len()}));
            files.push((path, bytes.to_vec()));
        }
        files.push((
            "assets.index.json".to_string(),
            serde_json::to_vec(&index).unwrap(),
        ));
        let mut payloads = Vec::new();
        for (name, bytes) in &files {
            std::fs::write(player.join(name), bytes).unwrap();
            payloads.push(json!({"path":name,"bytes":bytes.len(),"sha256":sha(bytes)}));
        }
        std::fs::write(
            root.join("desktop.json"),
            serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.desktop-perf","app_name":"Desktop Perf","app_version":"1.0.0","backend":"native","width":1280,"height":720,"payloads":payloads})).unwrap(),
        )
        .unwrap();
        crate::verify_native_package(&root.join("desktop.json"), &player).unwrap()
    }

    #[test]
    fn desktop_concurrent_budget_scales_and_parallel_build_is_deterministic() {
        assert_eq!(desktop_concurrent_budget(true), 2);
        let expected_concurrent = engine_model::parallel::worker_count().clamp(2, 8);
        assert_eq!(desktop_concurrent_budget(false), expected_concurrent);

        // 6 distinct audio clips trigger the parallel `entries.len() >= 4` startup path.
        let clips: Vec<Vec<u8>> = (1..=6i16).map(|v| synth_wav(v * 100)).collect();
        let entries: Vec<(&str, &[u8])> = clips.iter().map(|c| ("audio", c.as_slice())).collect();

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let pkg_a = desktop_package(&root.join("run_a"), &entries);
        let pkg_b = desktop_package(&root.join("run_b"), &entries);

        let res_a = Resources::new(pkg_a).unwrap();
        let res_b = Resources::new(pkg_b).unwrap();
        assert_eq!(res_a.ledger.status().budget.concurrent, expected_concurrent);
        assert_eq!(res_a.assets.len(), 6);
        assert_eq!(res_a.audio_reservations, res_b.audio_reservations);
        // Each clip reserves the decoded PCM it keeps: 800 mono frames x 2 bytes.
        assert!(res_a.audio_reservations.values().all(|&b| b == 800 * 2));
        assert_eq!(
            res_a.assets.keys().collect::<Vec<_>>(),
            res_b.assets.keys().collect::<Vec<_>>()
        );

        // Corrupt audio entry among >= 4 entries still fails closed deterministically.
        let mut bad_entries = entries;
        let corrupt = b"not-a-valid-wav-file".to_vec();
        bad_entries[3] = ("audio", corrupt.as_slice());
        let bad_pkg = desktop_package(&root.join("bad"), &bad_entries);
        assert!(Resources::new(bad_pkg).is_err());
    }

    #[test]
    fn hot_reload_assets_admit_new_post_startup_assets_and_reject_corrupt_symlink_or_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        // Start with an empty initial package (placeholder-only startup).
        let mut pkg = desktop_package(&root.join("pkg"), &[]);
        let live_assets = root.join("live_assets");
        std::fs::create_dir(&live_assets).unwrap();
        pkg.set_hot_reload_assets(live_assets.clone()).unwrap();

        let mut resources = Resources::new(pkg).unwrap();
        assert!(resources.assets.is_empty());

        // Write a brand-new WAV audio clip into live_assets AFTER startup.
        let wav_bytes = synth_wav(420);
        let wav_id = format!("{:x}", Sha256::digest(&wav_bytes));
        std::fs::write(live_assets.join(format!("{wav_id}.wav")), &wav_bytes).unwrap();

        // Also write a brand-new extensionless WAV asset to prove bare `<sha256>` works.
        let bare_wav = synth_wav(777);
        let bare_id = format!("{:x}", Sha256::digest(&bare_wav));
        std::fs::write(live_assets.join(&bare_id), &bare_wav).unwrap();

        resources
            .own_ids(
                "candidate",
                BTreeSet::from([wav_id.clone(), bare_id.clone()]),
                0,
            )
            .unwrap();
        assert_eq!(resources.assets[&wav_id].kind, "audio");
        assert_eq!(resources.assets[&bare_id].kind, "audio");
        assert!(resources.audio_reservations.contains_key(&wav_id));
        assert!(resources.audio_reservations.contains_key(&bare_id));
        assert_eq!(
            &*resources
                .read_payload(&format!("assets/{wav_id}.wav"))
                .unwrap(),
            wav_bytes.as_slice()
        );
        assert_eq!(
            &*resources
                .read_payload(&format!("assets/{bare_id}"))
                .unwrap(),
            bare_wav.as_slice()
        );

        // Corrupt digest file is strictly rejected and never enters self.assets.
        let corrupt_id = "d".repeat(64);
        std::fs::write(
            live_assets.join(format!("{corrupt_id}.wav")),
            b"corrupt audio payload",
        )
        .unwrap();
        assert!(
            resources
                .own_ids("candidate", BTreeSet::from([corrupt_id.clone()]), 0)
                .unwrap_err()
                .contains("digest mismatch")
        );
        assert!(!resources.assets.contains_key(&corrupt_id));

        // Path traversal ID is strictly rejected.
        std::fs::write(root.join("secret"), b"secret").unwrap();
        assert!(
            resources
                .own_ids("candidate", BTreeSet::from(["../secret".to_owned()]), 0)
                .is_err()
        );

        // Symlink asset inside live_assets is strictly rejected.
        #[cfg(unix)]
        {
            let linked_wav = synth_wav(999);
            let linked_id = format!("{:x}", Sha256::digest(&linked_wav));
            let outside = root.join("outside.wav");
            std::fs::write(&outside, &linked_wav).unwrap();
            std::os::unix::fs::symlink(&outside, live_assets.join(format!("{linked_id}.wav")))
                .unwrap();
            assert!(
                resources
                    .own_ids("candidate", BTreeSet::from([linked_id.clone()]), 0)
                    .unwrap_err()
                    .contains("symlink")
            );
            assert!(!resources.assets.contains_key(&linked_id));
        }
    }

    #[test]
    fn own_engine_hits_cache_on_unchanged_ticks_and_invalidates_on_asset_mutation_or_topology() {
        use engine_core::{EngineBuilder, InputState, Mesh, SystemDescriptor, Transform};

        const HERO: &str = "e1000000-0000-4000-8000-000000000001";
        const SPAWNED: &str = "e1000000-0000-4000-8000-000000000002";

        let mesh_a_bytes = b"mesh-a-payload".to_vec();
        let mesh_b_bytes = b"mesh-b-payload".to_vec();
        let mesh_c_bytes = b"mesh-c-payload".to_vec();
        let mesh_a = format!("{:x}", Sha256::digest(&mesh_a_bytes));
        let mesh_b = format!("{:x}", Sha256::digest(&mesh_b_bytes));
        let mesh_c = format!("{:x}", Sha256::digest(&mesh_c_bytes));

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let pkg = desktop_package(
            &root,
            &[
                ("mesh", &mesh_a_bytes),
                ("mesh", &mesh_b_bytes),
                ("mesh", &mesh_c_bytes),
            ],
        );
        let mut resources = Resources::new(pkg).unwrap();
        let renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();

        let mesh_b_for_sys = mesh_b.clone();
        let mut builder = EngineBuilder::new();
        builder
            .add_system(
                SystemDescriptor::new("move_hero").writes(engine_model::TRANSFORM),
                |world, _| {
                    if let Some(t) = world.get_mut::<Transform>(HERO) {
                        t.translation[0] += 0.25;
                    }
                    Ok(())
                },
            )
            .unwrap();
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "e1000000-0000-4000-8000-000000000099",
            "label": "OwnEngine cache fixture",
            "entities": {
                HERO: {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        "engine.mesh@1": {"asset": mesh_a}
                    }
                }
            }
        }))
        .unwrap();
        let mut engine = builder.build(scene, 1).unwrap();

        // First call scans and owns mesh_a.
        resources.own_engine("active", &engine, &renderer).unwrap();
        assert_eq!(resources.own_engine_scans, 1);
        assert_eq!(resources.own_engine_cache_hits, 0);
        assert_eq!(
            resources.ledger.ids("active"),
            BTreeSet::from([mesh_a.clone()])
        );

        // Stepping 5 ticks that only mutate Transform hits the O(1) cache every tick!
        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
            resources.own_engine("active", &engine, &renderer).unwrap();
        }
        assert_eq!(resources.own_engine_scans, 1);
        assert_eq!(resources.own_engine_cache_hits, 5);

        // Mutating an asset-ref component (`Mesh`) invalidates immediately.
        let mutated = engine
            .edited_candidate(|world| {
                world.get_mut::<Mesh>(HERO).unwrap().asset = mesh_b_for_sys.clone();
                Ok(())
            })
            .unwrap();
        resources.own_engine("active", &mutated, &renderer).unwrap();
        assert_eq!(resources.own_engine_scans, 2);
        assert_eq!(
            resources.ledger.ids("active"),
            BTreeSet::from([mesh_b.clone()])
        );

        // Unchanged call on `mutated` hits cache again.
        resources.own_engine("active", &mutated, &renderer).unwrap();
        assert_eq!(resources.own_engine_scans, 2);
        assert_eq!(resources.own_engine_cache_hits, 6);

        // Spawning a new entity with mesh_c invalidates immediately.
        let spawned = mutated
            .edited_candidate(|world| {
                world.spawn(
                    SPAWNED,
                    serde_json::from_value(json!({
                        "label": "Extra",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": {"translation": [1, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                            "engine.mesh@1": {"asset": mesh_c}
                        }
                    }))
                    .unwrap(),
                )
            })
            .unwrap();
        resources.own_engine("active", &spawned, &renderer).unwrap();
        assert_eq!(resources.own_engine_scans, 3);
        assert_eq!(
            resources.ledger.ids("active"),
            BTreeSet::from([mesh_b.clone(), mesh_c.clone()])
        );

        // Despawning the entity invalidates immediately and drops mesh_c.
        let despawned = spawned
            .edited_candidate(|world| world.despawn(SPAWNED).map(|_| ()))
            .unwrap();
        resources
            .own_engine("active", &despawned, &renderer)
            .unwrap();
        assert_eq!(resources.own_engine_scans, 4);
        assert_eq!(resources.ledger.ids("active"), BTreeSet::from([mesh_b]));
    }

    #[test]
    #[ignore = "measurement: run with --release --nocapture"]
    fn own_engine_scan_cost() {
        use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};

        const RIG: &str = "e2000000-0000-4000-8000-000000000001";
        const JOINT: &str = "e2000000-0000-4000-8000-000000000002";
        const FIRST: &str = "e2000000-0000-4000-8000-000000001000";

        let meshes: Vec<Vec<u8>> = (0..4).map(|i| format!("mesh-{i}").into_bytes()).collect();
        let ids: Vec<String> = meshes
            .iter()
            .map(|b| format!("{:x}", Sha256::digest(b)))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let entries: Vec<(&str, &[u8])> = meshes.iter().map(|b| ("mesh", b.as_slice())).collect();
        let mut resources = Resources::new(desktop_package(&root, &entries)).unwrap();
        let renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();

        let identity =
            json!({"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]});
        let keys = |value: &[f32]| -> Vec<serde_json::Value> {
            (0..4000)
                .map(|tick| json!({"tick": tick, "value": value}))
                .collect()
        };
        let clips = json!({"walk": {"duration_ticks": 3999, "looped": true, "tracks": [
            {"joint": "bone", "property": "translation", "keys": keys(&[0.125, 0.25, 0.5])},
            {"joint": "bone", "property": "rotation", "keys": keys(&[0.0, 0.0, 0.0, 1.0])},
            {"joint": "bone", "property": "scale", "keys": keys(&[1.0, 1.0, 1.0])}
        ]}});
        println!(
            "own_engine_scan_cost: clip JSON {} bytes",
            clips.to_string().len()
        );
        let mut entities = json!({
            RIG: {"label": "Rig", "parent": null, "components": {
                "engine.transform3d@1": identity,
                "engine.rig@1": {"clips": clips}
            }},
            JOINT: {"label": "Bone", "parent": RIG, "components": {
                "engine.transform3d@1": identity,
                "engine.joint@1": {"rig": RIG, "name": "bone", "rest": identity}
            }}
        });
        for i in 0..400 {
            entities[format!("e2000000-0000-4000-8000-000000001{i:03}")] = json!({
                "label": format!("Mesh {i}"), "parent": null, "components": {
                    "engine.transform3d@1": identity,
                    "engine.mesh@1": {"asset": ids[i % 4]}
                }
            });
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        builder
            .add_presentation_modifier("test.noop@1", |_, _| Ok(()))
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("move_one").writes(engine_model::TRANSFORM),
                |world, _| {
                    if let Some(t) = world.get_mut::<Transform>(FIRST) {
                        t.translation[0] += 0.25;
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder
            .build(
                serde_json::from_value(json!({"schema_version": 1, "id": "e2000000-0000-4000-8000-000000000000", "label": "Scan cost fixture", "entities": entities})).unwrap(),
                1,
            )
            .unwrap();
        resources.own_engine("active", &engine, &renderer).unwrap();
        let mut spent = std::time::Duration::ZERO;
        for _ in 0..200 {
            engine.step(InputState::default()).unwrap();
            let started = std::time::Instant::now();
            resources.own_engine("active", &engine, &renderer).unwrap();
            spent += started.elapsed();
        }
        println!(
            "own_engine_scan_cost: {:.1} us/own_engine, own_engine_scans {}",
            spent.as_secs_f64() * 1e6 / 200.,
            resources.own_engine_scans
        );
    }

    const SCANNED: [&str; 4] = [
        "e3000000-0000-4000-8000-000000000001",
        "e3000000-0000-4000-8000-000000000002",
        "e3000000-0000-4000-8000-000000000003",
        "e3000000-0000-4000-8000-000000000004",
    ];
    const SCANNED_MESHES: [&[u8]; 5] = [b"mesh-a", b"mesh-b", b"mesh-c", b"mesh-d", b"mesh-e"];

    fn mesh_id(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn scanned_entity(mesh: &[u8]) -> serde_json::Value {
        json!({"label": "Mesh", "parent": null, "components": {
            "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
            "engine.mesh@1": {"asset": mesh_id(mesh)}
        }})
    }

    /// Four mesh entities; every write moves the asset epoch. The first entity moves
    /// every tick and from tick 3 also alternates between two meshes.
    fn scanned_fixture(root: &std::path::Path) -> (Resources, SceneRenderer, Engine) {
        use engine_core::{EngineBuilder, Mesh, SystemDescriptor, Transform};
        let entries = SCANNED_MESHES.map(|bytes| ("mesh", bytes));
        let resources = Resources::new(desktop_package(root, &entries)).unwrap();
        let renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
        let mut builder = EngineBuilder::new();
        builder
            .add_presentation_modifier("test.noop@1", |_, _| Ok(()))
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("drive")
                    .writes(engine_model::TRANSFORM)
                    .writes("engine.mesh@1"),
                |world, ctx| {
                    if let Some(t) = world.get_mut::<Transform>(SCANNED[0]) {
                        t.translation[0] += 0.25;
                    }
                    if ctx.tick >= 3
                        && let Some(mesh) = world.get_mut::<Mesh>(SCANNED[0])
                    {
                        mesh.asset = mesh_id(SCANNED_MESHES[(ctx.tick % 2) as usize]);
                    }
                    Ok(())
                },
            )
            .unwrap();
        let entities = SCANNED
            .iter()
            .zip([
                SCANNED_MESHES[0],
                SCANNED_MESHES[2],
                SCANNED_MESHES[3],
                SCANNED_MESHES[3],
            ])
            .map(|(id, mesh)| ((*id).to_owned(), scanned_entity(mesh)))
            .collect::<serde_json::Map<_, _>>();
        let engine = builder
            .build(
                serde_json::from_value(json!({"schema_version": 1, "id": "e3000000-0000-4000-8000-000000000000", "label": "Declared asset fixture", "entities": entities})).unwrap(),
                1,
            )
            .unwrap();
        (resources, renderer, engine)
    }

    /// Own the engine and compare with a full scan.
    fn own_and_check(
        resources: &mut Resources,
        renderer: &SceneRenderer,
        engine: &Engine,
    ) -> BTreeSet<String> {
        resources.own_engine("active", engine, renderer).unwrap();
        let oracle = crate::native_capture::declared_assets(engine).unwrap();
        assert_eq!(resources.declared_assets.ids, oracle);
        assert_eq!(resources.ledger.ids("active"), oracle);
        oracle
    }

    #[test]
    fn own_engine_encodes_only_entities_whose_asset_components_were_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (mut resources, renderer, mut engine) = scanned_fixture(&root);

        // Admission loads one unstepped world several times.
        for _ in 0..4 {
            own_and_check(&mut resources, &renderer, &engine);
            resources.own_initial_audio("active", &engine).unwrap();
        }
        assert_eq!(resources.own_engine_scans, 4);
        assert_eq!(resources.declared_assets.encoded_entities, 4);

        let encoded = [(); 8].map(|_| {
            engine.step(Default::default()).unwrap();
            own_and_check(&mut resources, &renderer, &engine);
            resources.declared_assets.encoded_entities
        });
        assert_eq!(encoded, [8, 8, 8, 9, 10, 11, 12, 13]);
    }

    #[test]
    fn declared_assets_follow_restore_candidates_and_respawn() {
        use engine_core::Mesh;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (mut resources, renderer, mut engine) = scanned_fixture(&root);

        let original = own_and_check(&mut resources, &renderer, &engine);
        let saved = engine.checkpoint().unwrap();
        for _ in 0..4 {
            engine.step(Default::default()).unwrap();
            own_and_check(&mut resources, &renderer, &engine);
        }
        assert_ne!(resources.declared_assets.ids, original);
        engine.restore(saved).unwrap();
        assert_eq!(own_and_check(&mut resources, &renderer, &engine), original);

        // Once settled, a tick that writes no asset component encodes nothing.
        engine.step(Default::default()).unwrap();
        own_and_check(&mut resources, &renderer, &engine);
        let before = resources.declared_assets.encoded_entities;
        engine.step(Default::default()).unwrap();
        own_and_check(&mut resources, &renderer, &engine);
        assert_eq!(resources.declared_assets.encoded_entities, before);

        let respawned = engine
            .edited_candidate(|world| {
                world.despawn(SCANNED[1])?;
                world.spawn(
                    SCANNED[1],
                    serde_json::from_value(scanned_entity(SCANNED_MESHES[4])).unwrap(),
                )
            })
            .unwrap();
        let replaced = own_and_check(&mut resources, &renderer, &respawned);
        assert!(replaced.contains(&mesh_id(SCANNED_MESHES[4])));
        assert!(!replaced.contains(&mesh_id(SCANNED_MESHES[2])));
        assert_eq!(own_and_check(&mut resources, &renderer, &engine), original);

        // A stepped candidate can carry the stamps of the world it was cloned from.
        let mut edited = engine
            .edited_candidate(|world| {
                world.get_mut::<Mesh>(SCANNED[1]).unwrap().asset = mesh_id(SCANNED_MESHES[4]);
                Ok(())
            })
            .unwrap();
        edited.step(Default::default()).unwrap();
        assert_eq!(own_and_check(&mut resources, &renderer, &edited), replaced);
        assert_eq!(own_and_check(&mut resources, &renderer, &engine), original);

        let removed = engine
            .edited_candidate(|world| world.remove_component::<Mesh>(SCANNED[1]).map(|_| ()))
            .unwrap();
        assert!(
            !own_and_check(&mut resources, &renderer, &removed)
                .contains(&mesh_id(SCANNED_MESHES[2]))
        );
    }

    fn build_test_ktx2_bc1(width: u32, height: u32, mips: &[Vec<u8>]) -> Vec<u8> {
        use engine_assets::moldpack::{KTX2_IDENTIFIER, VK_FORMAT_BC1_RGB_SRGB_BLOCK};
        let level_count = mips.len();
        let mut cursor = 80 + level_count * 24;
        let mut offsets = vec![0u64; level_count];
        for lvl in (0..level_count).rev() {
            let rem = cursor % 16;
            if rem != 0 {
                cursor += 16 - rem;
            }
            offsets[lvl] = cursor as u64;
            cursor += mips[lvl].len();
        }
        let mut out = Vec::with_capacity(cursor);
        out.extend_from_slice(&KTX2_IDENTIFIER);
        out.extend_from_slice(&VK_FORMAT_BC1_RGB_SRGB_BLOCK.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(level_count as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        for lvl in 0..level_count {
            let len = mips[lvl].len() as u64;
            out.extend_from_slice(&offsets[lvl].to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
        }
        for lvl in (0..level_count).rev() {
            if out.len() < offsets[lvl] as usize {
                out.resize(offsets[lvl] as usize, 0);
            }
            out.extend_from_slice(&mips[lvl]);
        }
        out
    }

    fn build_test_moldpack() -> Vec<u8> {
        use engine_assets::moldpack::{MoldPack, PackAsset, PackMaterial, PackMesh, PackSubMesh};
        let pack = MoldPack {
            assets: vec![PackAsset {
                name: "cooked_tri".into(),
                materials: vec![PackMaterial::default()],
                textures: Vec::new(),
                lods: vec![PackMesh {
                    name: "cooked_tri_lod0".into(),
                    lod_level: 0,
                    positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                    normals: vec![[0.0, 0.0, 1.0]; 3],
                    uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                    tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3],
                    colors: Vec::new(),
                    indices: vec![0, 1, 2],
                    submeshes: vec![PackSubMesh {
                        material_index: 0,
                        material_slot: 0,
                        index_offset: 0,
                        index_count: 3,
                    }],
                    bounds: ([0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
                    max_distance_error: 0.0,
                    max_normal_error_deg: 0.0,
                }],
                colliders: Vec::new(),
                skin: None,
            }],
            scenes: Vec::new(),
        };
        pack.to_bytes().unwrap()
    }

    fn build_test_kvat1() -> Vec<u8> {
        let verts = vec![
            engine_render::VatGpuVertex {
                position: [0.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
            },
            engine_render::VatGpuVertex {
                position: [1.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
            },
            engine_render::VatGpuVertex {
                position: [0.0, 1.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
            },
        ];
        let indices = vec![0u32, 1, 2];
        let atlas = engine_render::VatBakedAtlas {
            width: 4,
            height: 2,
            vertex_count: 3,
            rows_per_frame: 2,
            total_frames: 1,
            precision: engine_render::VatPrecision::Rgba32Float,
            clips: vec![engine_render::VatPackedClip {
                name: "idle".into(),
                row_offset: 0,
                frame_count: 1,
                fps: 30.0,
                looping: true,
            }],
            texels_f32: vec![[0.0, 0.0, 0.0, 1.0]; 8],
        };
        engine_render::encode_vat_atlas_v1(&verts, &indices, &atlas).unwrap()
    }

    fn build_test_krig2() -> Vec<u8> {
        use engine_features::rig::{RigClipsAsset, RigCompressConfig, encode_rig_clips_v2};
        let asset: RigClipsAsset = serde_json::from_value(json!({
            "format": "engine-rig-clips",
            "version": 1,
            "clips": {
                "walk": {
                    "duration_ticks": 60,
                    "looped": true,
                    "tracks": [{
                        "joint": "root",
                        "property": "translation",
                        "keys": [
                            {"tick": 0, "value": [0.0, 0.0, 0.0]},
                            {"tick": 60, "value": [1.0, 0.0, 0.0]}
                        ]
                    }]
                }
            }
        }))
        .unwrap();
        encode_rig_clips_v2(&asset, RigCompressConfig::default()).unwrap()
    }

    fn cooked_package(root: &std::path::Path, assets: &[(&str, &str, &[u8])]) -> VerifiedPackage {
        let player = root.join("player");
        std::fs::create_dir_all(player.join("assets")).unwrap();
        let sha = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let mut index = Vec::new();
        let mut files = vec![
            ("scene.json".to_string(), b"{}".to_vec()),
            ("export-manifest.json".to_string(), b"{}".to_vec()),
        ];
        for (kind, ext, bytes) in assets {
            let id = sha(bytes);
            let path = format!("assets/{id}.{ext}");
            index.push(json!({"asset_id":id,"kind":kind,"path":path,"bytes":bytes.len()}));
            files.push((path, bytes.to_vec()));
        }
        files.push((
            "assets.index.json".to_string(),
            serde_json::to_vec(&index).unwrap(),
        ));
        let mut payloads = Vec::new();
        for (name, bytes) in &files {
            std::fs::write(player.join(name), bytes).unwrap();
            payloads.push(json!({"path":name,"bytes":bytes.len(),"sha256":sha(bytes)}));
        }
        std::fs::write(
            root.join("desktop.json"),
            serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.cooked-perf","app_name":"Cooked Perf","app_version":"1.0.0","backend":"native","width":1280,"height":720,"payloads":payloads})).unwrap(),
        )
        .unwrap();
        crate::verify_native_package(&root.join("desktop.json"), &player).unwrap()
    }

    #[test]
    fn resources_skips_rgba_for_non_ui_ktx2_reuses_worker_pool_and_loads_cooked_assets() {
        let mut bc1 = [0u8; 8];
        bc1[0..2].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let ktx2_bytes = build_test_ktx2_bc1(4, 4, &[bc1.to_vec(), bc1.to_vec(), bc1.to_vec()]);
        let moldpack_bytes = build_test_moldpack();
        let vat_bytes = build_test_kvat1();
        let krig2_bytes = build_test_krig2();
        let clips: Vec<Vec<u8>> = (1..=6i16).map(|i| synth_wav(i * 111)).collect();

        let id_of = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let ktx2_id = id_of(&ktx2_bytes);
        let moldpack_id = id_of(&moldpack_bytes);
        let vat_id = id_of(&vat_bytes);
        let krig2_id = id_of(&krig2_bytes);

        let mut asset_entries: Vec<(&str, &str, &[u8])> = vec![
            ("ktx2", "ktx2", &ktx2_bytes),
            ("moldpack_asset", "moldpack", &moldpack_bytes),
            ("vat", "vat", &vat_bytes),
            ("rig_v2", "krig", &krig2_bytes),
        ];
        for c in &clips {
            asset_entries.push(("audio", "wav", c.as_slice()));
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let pkg = cooked_package(&root, &asset_entries);
        let mut resources = Resources::new(pkg).unwrap();
        let mut renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
        let mut audio = NativeAudio::open().unwrap();

        let mut all_ids = BTreeSet::from([
            ktx2_id.clone(),
            moldpack_id.clone(),
            vat_id.clone(),
            krig2_id.clone(),
        ]);
        for c in &clips {
            all_ids.insert(id_of(c));
        }

        resources.own_ids("active", all_ids.clone(), 0).unwrap();
        resources.start(&mut renderer, &mut audio).unwrap();
        // Verify concurrency did not collapse to 1-2 jobs!
        let expected_concurrent = desktop_concurrent_budget(false);
        assert_eq!(
            resources.ledger.in_flight(),
            expected_concurrent,
            "accurate decoded reservations must saturate all {} workers simultaneously",
            expected_concurrent
        );

        // Give workers a moment so multiple small jobs are ready to settle in a single poll().
        std::thread::sleep(std::time::Duration::from_millis(15));
        for _ in 0..2000 {
            resources.poll(&mut renderer, &mut audio).unwrap();
            if resources.ready("active").unwrap() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(resources.ready("active").unwrap());

        // 1) Persistent worker pool spawned exactly `expected_concurrent` threads total (NOT 10!).
        assert_eq!(
            resources.pool_threads_spawned, expected_concurrent as u64,
            "persistent worker pool must never spawn per-asset threads"
        );
        // 2) Multiple small completed jobs settled within a single `poll()` turn!
        assert!(
            resources.settled_per_poll_max >= 2,
            "poll() must settle multiple small assets per frame turn (got max {})",
            resources.settled_per_poll_max
        );
        // 3) Non-UI KTX2 texture uploaded to GPU WITHOUT populating `ui_images` (zero CPU BC7/BC1 RGBA copy)!
        assert!(
            renderer.has_render_asset("texture", &ktx2_id).unwrap(),
            "KTX2 texture must be uploaded to GPU"
        );
        assert!(
            !resources.ui_images.contains_key(&ktx2_id),
            "non-UI KTX2 texture must NOT populate ui_images or run CPU RGBA decompression"
        );
        // 4) Cooked MOLDPAK1 mesh, KVAT1 crowd atlas, and KRIG2 rig clips loaded cleanly!
        assert!(renderer.has_render_asset("mesh", &moldpack_id).unwrap());
        assert!(renderer.has_render_asset("vat_atlas", &vat_id).unwrap());
        assert!(resources.rig_clips.contains_key(&krig2_id));
        assert!(resources.rig_clips[&krig2_id].clips.contains_key("walk"));
    }
}
