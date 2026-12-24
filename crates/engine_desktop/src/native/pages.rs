//! Bounded host page I/O. Simulation owns selection, edited pages and collision;
//! this cache owns only immutable delivery bytes and cancellable worker tickets.
use crate::{Result, VerifiedPackage};
use engine_assets::resource_loading::{Budget, Request, ResourceLedger, Ticket};
use engine_features::ChunkPagePlan;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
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
struct Job {
    ticket: Ticket,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<Result<String>>,
}
/// Host-only delivery pool shared by terrain and tile pages. It never steps or
/// mutates a runtime; callers must prepare and admit the original guarded plan.
pub struct PageLoader {
    package: Arc<VerifiedPackage>,
    assets: BTreeMap<String, Asset>,
    ledger: ResourceLedger,
    jobs: Vec<Job>,
    pages: BTreeMap<String, String>,
    plan: Option<ChunkPagePlan>,
}
impl PageLoader {
    pub fn new(package: VerifiedPackage) -> Result<Self> {
        let entries: Vec<Asset> = serde_json::from_slice(package.file("assets.index.json")?)
            .map_err(|e| e.to_string())?;
        if entries.len() > 4096 {
            return Err("Native asset index exceeds 4096 entries".into());
        }
        let mut assets = BTreeMap::new();
        for asset in entries {
            if assets.insert(asset.asset_id.clone(), asset).is_some() {
                return Err("Duplicate resource ID".into());
            }
        }
        assets.retain(|_, asset| matches!(asset.kind.as_str(), "terrain_page" | "tile_chunk"));
        Ok(Self {
            package: Arc::new(package),
            assets,
            ledger: ResourceLedger::new(Budget {
                encoded: 8 * 1024 * 1024,
                decoded: 8 * 1024 * 1024,
                concurrent: 2,
            })?,
            jobs: Vec::new(),
            pages: BTreeMap::new(),
            plan: None,
        })
    }
    pub fn status(&self) -> engine_assets::resource_loading::Status {
        self.ledger.status()
    }
    pub fn cancel(&mut self) {
        self.plan = None;
        self.ledger.release("selection");
        self.ledger.trim();
        self.reconcile();
    }
    fn reconcile(&mut self) {
        for job in &self.jobs {
            if self.ledger.cancelled(&job.ticket) {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        let retained = self.ledger.retained();
        self.pages.retain(|id, _| retained.contains(id));
    }
    /// Reconsider the complete selection when its original observation changes.
    /// Shared immutable bytes can be reused; no old runtime candidate is reused.
    pub fn select(&mut self, plan: &ChunkPagePlan) -> Result<()> {
        if self.plan.as_ref() == Some(plan) {
            return Ok(());
        }
        let mut selected = BTreeMap::new();
        for (ids, kind, limit) in plan
            .owners
            .iter()
            .map(|p| (&p.assets, "tile_chunk", 64 * 1024))
            .chain(
                plan.terrain
                    .iter()
                    .map(|p| (&p.assets, "terrain_page", 2 * 1024 * 1024)),
            )
        {
            for id in ids {
                if !self.assets.contains_key(id) && self.package.hot_reload_assets().is_some() {
                    if self.assets.len() >= 4096 {
                        return Err("Native asset index exceeds 4096 entries".into());
                    }
                    let (bytes, rel_path, ext) = self.package.read_hot_reload_asset(id)?;
                    let detected = match ext.as_str() {
                        "tile" => "tile_chunk",
                        "terrain" => "terrain_page",
                        "" => {
                            if engine_features::parse_tile_chunk_page(&bytes).is_ok() {
                                "tile_chunk"
                            } else if engine_features::terrain::stream::parse_terrain_page(&bytes)
                                .is_ok()
                            {
                                "terrain_page"
                            } else {
                                return Err(format!("Unsupported hot-reload page asset: {id}"));
                            }
                        }
                        _ => return Err("Page kind or byte bound differs from selection".into()),
                    };
                    self.assets.insert(
                        id.clone(),
                        Asset {
                            asset_id: id.clone(),
                            kind: detected.to_owned(),
                            path: rel_path,
                            bytes: bytes.len() as u64,
                        },
                    );
                }
                let asset = self
                    .assets
                    .get(id)
                    .ok_or_else(|| format!("Page missing from native index: {id}"))?;
                if asset.kind != kind || asset.bytes > limit {
                    return Err("Page kind or byte bound differs from selection".into());
                }
                selected.insert(
                    id.clone(),
                    Request {
                        id: id.clone(),
                        encoded: asset.bytes,
                        decoded: asset.bytes,
                    },
                );
            }
        }
        if selected.len() > 512
            || selected.values().map(|r| r.encoded).sum::<u64>() > 8 * 1024 * 1024
        {
            return Err("Complete page delivery exceeds 512 pages or 8 MiB".into());
        }
        self.ledger
            .own("selection", selected.into_values().collect(), 0)?;
        self.ledger.trim();
        self.plan = Some(plan.clone());
        self.reconcile();
        Ok(())
    }
    /// Drain finished producers even after cancellation. Reservations outlive
    /// cancellation until each worker has actually returned and been joined.
    pub fn poll(&mut self) -> Result<()> {
        self.reconcile();
        let mut index = 0;
        while index < self.jobs.len() {
            if !self.jobs[index].worker.is_finished() {
                index += 1;
                continue;
            }
            let job = self.jobs.swap_remove(index);
            let result = job
                .worker
                .join()
                .unwrap_or_else(|_| Err("Page worker panicked".into()));
            match result {
                Ok(text) => {
                    if self
                        .ledger
                        .settle(&job.ticket, Ok((0, text.len() as u64)))?
                    {
                        self.pages.insert(job.ticket.request.id, text);
                    }
                }
                Err(error) => {
                    self.ledger.settle(&job.ticket, Err(error))?;
                }
            }
        }
        while let Some(ticket) = self.ledger.reserve_next()? {
            self.reconcile();
            let asset = self.assets[&ticket.request.id].clone();
            let package = self.package.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            let worker = std::thread::Builder::new()
                .name("engine-page".into())
                .spawn(move || {
                    if flag.load(Ordering::Relaxed) {
                        return Err("Cancelled".into());
                    }
                    let bytes = package.read_payload(&asset.path)?;
                    if bytes.len() as u64 != asset.bytes || crate::digest(&bytes) != asset.asset_id
                    {
                        return Err("Page content changed".into());
                    }
                    match asset.kind.as_str() {
                        "terrain_page" => {
                            engine_features::terrain::stream::parse_terrain_page(&bytes)?;
                        }
                        "tile_chunk" => {
                            engine_features::parse_tile_chunk_page(&bytes)?;
                        }
                        _ => return Err("Invalid page kind".into()),
                    }
                    if flag.load(Ordering::Relaxed) {
                        return Err("Cancelled".into());
                    }
                    String::from_utf8(bytes.to_vec()).map_err(|e| e.to_string())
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
        self.reconcile();
        Ok(())
    }
    pub fn delivery(&self, plan: &ChunkPagePlan) -> Result<Option<BTreeMap<String, String>>> {
        if self.plan.as_ref() != Some(plan) {
            return Err("Page delivery observation is stale".into());
        }
        let ids = self.ledger.ids("selection");
        for entry in self.ledger.status().entries {
            if ids.contains(&entry.id)
                && let Some(error) = entry.error
            {
                return Err(error);
            }
        }
        if !self.ledger.ready("selection") {
            return Ok(None);
        }
        Ok(Some(
            ids.into_iter()
                .map(|id| (id.clone(), self.pages[&id].clone()))
                .collect(),
        ))
    }
}
impl Drop for PageLoader {
    fn drop(&mut self) {
        for job in &self.jobs {
            job.cancel.store(true, Ordering::Relaxed);
        }
        for job in self.jobs.drain(..) {
            let _ = job.worker.join();
        }
    }
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod tests;
