//! Content-addressed local images. A baseline is an explicit reference to
//! reviewed bytes. Never overwrite it or substitute a new "golden" on failure.
use super::*;
use crate::image_diff::{self, ImageDiffOptions, MAX_PNG_FILE_BYTES};
use engine_cli_core::{
    atomic_write_new, confined_path, create_durable_directory, digest, read_bounded,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const DIR: &str = ".engine/evidence/visual";
const MAX_MANIFEST: u64 = (MAX_REQUEST + 128 * 1024) as u64;

/// Compare replay inputs independently of assertions and revision-specific
/// state hashes. Retain the actual tape in the manifest for later replay.
pub(super) fn tape_id(scenario: &ScenarioRequest) -> Result<String, CliError> {
    let mut control = scenario.playtest.clone();
    if let Some(t) = &mut control {
        t.hashes = None;
    }
    json_digest(&(
        &scenario.path,
        scenario.mode,
        scenario.ticks,
        scenario.seed,
        &scenario.actions,
        &scenario.device_inputs,
        control,
        &scenario.platform,
    ))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame {
    pub at: u32,
    pub tick: u64,
    pub camera: Value,
    pub png_sha256: String,
    pub pixel_sha256: String,
    pub state_hash: String,
    pub snapshot_sha256: String,
    pub checkpoint_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub schema: String,
    pub path: String,
    pub seed: u64,
    pub tape_id: String,
    pub scenario: ScenarioRequest,
    pub source_id: String,
    pub document_revision: Option<String>,
    pub runtime: String,
    pub viewport: [u32; 2],
    pub renderer: Value,
    pub checkpoints: BTreeMap<String, u32>,
    pub frames: Vec<Frame>,
}

pub(super) fn conflict(id: &str) -> CliError {
    CliError::new(
        "visual_evidence_conflict",
        "Visual evidence is missing, invalid or changed. Restore the reviewed files or inspect a fresh capture.",
        json!({"id":id}),
    )
}

pub(super) fn relative(id: &str, ext: &str) -> String {
    format!("{DIR}/{id}.{ext}")
}

fn local(root: &Path, id: &str, ext: &str, create: bool) -> Result<PathBuf, CliError> {
    if !valid_id(id) {
        return Err(invalid("Expected a 64-character lowercase evidence digest"));
    }
    let mut path = root.to_path_buf();
    for part in DIR.split('/') {
        path.push(part);
        if create {
            create_durable_directory(&path)?;
        }
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            return Err(conflict(id));
        }
    }
    path.push(format!("{id}.{ext}"));
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => (),
        Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => (),
        _ => return Err(conflict(id)),
    }
    Ok(path)
}

pub(super) fn store(root: &Path, bytes: &[u8], ext: &str) -> Result<String, CliError> {
    if bytes.len() > limit(ext) as usize {
        return Err(invalid("Visual artifact exceeds its size budget"));
    }
    let id = digest(bytes);
    let path = local(root, &id, ext, true)?;
    if !path.exists()
        && let Err(e) = atomic_write_new(&path, bytes)
        && !path.exists()
    {
        return Err(e);
    }
    // Another observer may have won the race. Check its bytes too.
    if read_bounded(&local(root, &id, ext, false)?, limit(ext))? != bytes {
        return Err(conflict(&id));
    }
    Ok(id)
}

fn limit(ext: &str) -> u64 {
    if ext == "png" {
        MAX_PNG_FILE_BYTES as u64
    } else if ext == "review.json" {
        MAX_REPORT as u64
    } else {
        MAX_MANIFEST
    }
}

fn read(root: &Path, id: &str, ext: &str) -> Result<Vec<u8>, CliError> {
    if !valid_id(id) {
        return Err(conflict(id));
    }
    // Reviewed baseline sets may be checked in and reused by clean CI clones.
    let pinned = confined_path(root, &format!("checks/visual/{id}.{ext}"), true)?;
    let path = if pinned.exists() {
        pinned
    } else {
        local(root, id, ext, false)?
    };
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return Err(conflict(id));
    }
    let bytes = read_bounded(&path, limit(ext))?;
    if digest(&bytes) != id {
        return Err(conflict(id));
    }
    Ok(bytes)
}

pub(crate) fn png(root: &Path, id: &str) -> Result<Vec<u8>, CliError> {
    let bytes = read(root, id, "png")?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(conflict(id));
    }
    Ok(bytes)
}

/// Studio gets the actual review from project storage, never a frame list
/// supplied by the imported (and potentially edited) preview JSON.
pub(crate) fn review(root: &Path, id: &str) -> Result<Value, CliError> {
    let mut record: Value =
        serde_json::from_slice(&read(root, id, "review.json")?).map_err(|_| conflict(id))?;
    if record["schema"] != "kiln.visual.review@1" || !record["visual"].is_object() {
        return Err(conflict(id));
    }
    Ok(record["visual"].take())
}

impl Record {
    pub fn load(root: &Path, id: &str) -> Result<Self, CliError> {
        let record: Self =
            serde_json::from_slice(&read(root, id, "json")?).map_err(|_| conflict(id))?;
        if record.schema != "kiln.visual.frames@1"
            || record.scenario.path != record.path
            || record.scenario.seed != record.seed
            || record.tape_id != tape_id(&record.scenario)?
            || record.frames.is_empty()
            || record.frames.len() > MAX_FRAMES
            || !record.frames.windows(2).all(|w| w[0].at < w[1].at)
        {
            return Err(conflict(id));
        }
        for f in &record.frames {
            png(root, &f.png_sha256)?;
        }
        Ok(record)
    }

    #[cfg(feature = "native-capture")]
    pub fn save(&self, root: &Path) -> Result<String, CliError> {
        store(
            root,
            &serde_json::to_vec(self).map_err(crate::serialization_error)?,
            "json",
        )
    }

    #[cfg(feature = "native-capture")]
    pub fn public_frames(&self) -> Vec<Value> {
        self.frames
            .iter()
            .map(|f| {
                json!({
                    "at":f.at,"tick":f.tick,"png_sha256":f.png_sha256,"pixel_sha256":f.pixel_sha256,
                    "state_hash":f.state_hash,"state_unchanged":true,
                    "output":relative(&f.png_sha256,"png")
                })
            })
            .collect()
    }

    pub fn compare(
        &self,
        root: &Path,
        prior: &Self,
        options: &ImageDiffOptions,
    ) -> Result<Value, CliError> {
        let incompatible = if self.path != prior.path
            || self.tape_id != prior.tape_id
            || self.seed != prior.seed
        {
            Some("different_inputs")
        } else if self.viewport != prior.viewport {
            Some("different_viewport")
        } else if self.renderer != prior.renderer {
            Some("different_renderer")
        } else if self.checkpoints != prior.checkpoints
            || self
                .frames
                .iter()
                .map(|f| (f.at, f.tick))
                .ne(prior.frames.iter().map(|f| (f.at, f.tick)))
        {
            Some("different_boundaries")
        } else {
            None
        };
        if let Some(reason) = incompatible {
            return Ok(json!({"passed":false,"comparable":false,"reason":reason}));
        }
        let mut comparisons = vec![];
        let mut passed = true;
        for (original, frame) in prior.frames.iter().zip(&self.frames) {
            let decode = |f: &Frame| -> Result<_, CliError> {
                let image = image_diff::decode_png_rgba(&png(root, &f.png_sha256)?)
                    .map_err(|_| conflict(&f.png_sha256))?;
                if [image.width, image.height] != self.viewport
                    || digest(&image.rgba) != f.pixel_sha256
                {
                    return Err(conflict(&f.png_sha256));
                }
                Ok(image)
            };
            let (report, heat) =
                image_diff::diff_rgba_images(&decode(original)?, &decode(frame)?, options, true)?;
            passed &= report.matched;
            let mut row = json!({"at":frame.at,"tick":frame.tick,"baseline":original.png_sha256,
                "current":frame.png_sha256,"diff":report});
            if report.changed_pixels > 0
                && let Some(heat) = heat
            {
                // The stored-block diff codec can exceed the file limit at
                // 2048². Use the same compressed encoder as native frames.
                #[cfg(feature = "native-capture")]
                let bytes = engine_desktop::native_capture::CapturedFrame {
                    width: heat.width,
                    height: heat.height,
                    rgba: heat.rgba,
                }
                .png_bytes()
                .map_err(crate::runtime_error)?;
                #[cfg(not(feature = "native-capture"))]
                let bytes = image_diff::encode_png_rgba(heat.width, heat.height, &heat.rgba)
                    .map_err(crate::runtime_error)?;
                let id = store(root, &bytes, "png")?;
                row["heatmap"] = json!({"png_sha256":id,"output":relative(&id,"png")});
            }
            comparisons.push(row);
        }
        Ok(json!({"passed":passed,"comparable":true,"frames":comparisons}))
    }
}
