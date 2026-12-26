//! CPU-only package capability admission shared by verification and real launch.
//! GPU pipeline/surface and OS audio-device admission remain explicit later steps.
use super::PlayerRuntime;
use crate::{Result, VerifiedPackage, native_audio::NativeAudioAssets};
use engine_model::Scene;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct AssetEntry {
    asset_id: String,
    kind: String,
    path: String,
    bytes: usize,
}

pub(super) fn verify_content(package: &VerifiedPackage, runtime: &PlayerRuntime) -> Result<()> {
    let manifest = json(package.file("export-manifest.json")?, 8 * 1024 * 1024)?;
    if manifest["format_version"] != 1 || manifest["package_kind"] != "native_content" {
        return Err("Expected native_content export manifest version 1".into());
    }
    let scenes = match manifest["entry_kind"].as_str() {
        Some("scene") => vec![
            serde_json::from_value::<Scene>(json(package.file("scene.json")?, 8 * 1024 * 1024)?)
                .map_err(|e| e.to_string())?,
        ],
        Some("world") => {
            let bundle = engine_runtime::session::WorldBundle::from_json(
                std::str::from_utf8(package.file("world.json")?).map_err(|e| e.to_string())?,
            )?;
            bundle.scenes.into_values().collect()
        }
        _ => return Err("Native export manifest requires scene or world entry_kind".into()),
    };
    let entries: Vec<AssetEntry> =
        serde_json::from_value(json(package.file("assets.index.json")?, 8 * 1024 * 1024)?)
            .map_err(|e| e.to_string())?;
    if entries.len() > 4096 {
        return Err("Native asset index exceeds 4096 entries".into());
    }
    let mut kinds = BTreeMap::new();
    let mut instance_tables = BTreeMap::new();
    let mut instance_meshes = BTreeMap::new();
    let mut page_paths = BTreeMap::new();
    let mut rig_paths = BTreeMap::new();
    let mut audio = NativeAudioAssets::default();
    let mut programs = Vec::new();
    let mut streams = Vec::new();
    let mut audio_paths = BTreeMap::new();
    for entry in entries {
        if kinds
            .insert(entry.asset_id.clone(), entry.kind.clone())
            .is_some()
        {
            return Err(format!(
                "Duplicate native asset index ID: {}",
                entry.asset_id
            ));
        }
        if !entry.path.starts_with("assets/") {
            return Err("Native asset index path must name an admitted asset payload".into());
        }
        let bytes = package.read_payload(&entry.path)?;
        if entry.bytes != bytes.len() || crate::digest(&bytes) != entry.asset_id {
            return Err(format!(
                "Native asset index hash/size mismatch: {}",
                entry.asset_id
            ));
        }
        if matches!(entry.kind.as_str(), "terrain_page" | "tile_chunk") {
            page_paths.insert(entry.asset_id.clone(), entry.path.clone());
        }
        match entry.kind.as_str() {
            "mesh" => {
                let mesh = engine_assets::CharacterAsset::parse(&bytes).map_err(diagnostics)?;
                let static_ok = mesh.skins.is_empty()
                    && mesh.primitives.iter().all(|p| p.morph_targets.is_empty());
                let mut nodes = BTreeMap::<u32, bool>::new();
                for part in &mesh.primitives {
                    *nodes.entry(part.node as u32).or_insert(static_ok) &=
                        part.material.alpha_mode != engine_assets::AlphaMode::Blend;
                }
                instance_meshes.insert(entry.asset_id.clone(), nodes);
            }
            "moldpack_asset" => {
                let loaded = engine_assets::moldpack::load_moldpack_bytes(&bytes)?;
                if loaded.pack.assets.is_empty() {
                    return Err("MOLDPAK1 archive contains no assets".into());
                }
            }
            "instance_table" => {
                instance_tables.insert(
                    entry.asset_id.clone(),
                    engine_model::instances::InstanceTable::decode(&bytes)?,
                );
            }
            "texture" => {
                engine_assets::inspect_texture(&bytes).map_err(diagnostics)?;
            }
            "ktx2" => {
                engine_assets::moldpack::parse_ktx2(&bytes)?;
            }
            "vat" => {
                engine_render::decode_vat_atlas_v1(&bytes)?;
            }
            "terrain_page" => {
                engine_features::terrain::stream::parse_terrain_page(&bytes)?;
            }
            "tile_chunk" => {
                engine_features::parse_tile_chunk_page(&bytes)?;
            }
            "rig_clips" | "rig_v2" => {
                engine_features::rig::parse_rig_clips_asset(&bytes)?;
                rig_paths.insert(entry.asset_id.clone(), entry.path.clone());
            }
            "audio" => {
                crate::capabilities::audio_bytes(&bytes)?;
                audio.insert_metadata_asset(&entry.asset_id, &bytes)?;
                audio_paths.insert(entry.asset_id.clone(), entry.path.clone());
                if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
                    streams.push(
                        engine_assets::audio::AudioStream::parse(&bytes).map_err(diagnostics)?,
                    );
                }
            }
            "material_program" => {
                let program = engine_assets::MaterialProgram::parse(&bytes).map_err(diagnostics)?;
                programs.push(program);
            }
            kind => return Err(format!("Unsupported native asset kind: {kind}")),
        }
    }
    // Check dormant chunks too, but retain no decoded PCM in this CPU-only pass.
    for stream in streams {
        for (index, segment) in stream.segments.iter().enumerate() {
            let path = audio_paths
                .get(&segment.asset)
                .ok_or_else(|| format!("Missing native audio stream segment {}", segment.asset))?;
            let bytes = package.read_payload(path)?;
            if crate::digest(&bytes) != segment.asset {
                return Err("Native audio stream segment hash mismatch".into());
            }
            stream
                .validate_segment(index, &bytes)
                .map_err(diagnostics)?;
        }
    }
    for program in programs {
        for texture in program.texture_dependencies() {
            if !matches!(
                kinds.get(&texture).map(String::as_str),
                Some("texture" | "ktx2")
            ) {
                return Err(format!(
                    "Native material program texture is missing: {texture}"
                ));
            }
        }
    }
    let registry = engine_runtime::application_registry()?;
    for scene in &scenes {
        validate_pages(scene, |id| {
            package
                .read_payload(
                    page_paths
                        .get(id)
                        .ok_or_else(|| format!("Missing page {id}"))?,
                )
                .map(|bytes| bytes.to_vec())
        })?;
        let mut instance_count = 0usize;
        for entity in scene.entities.values() {
            for name in [
                engine_model::instances::INSTANCE_SET,
                engine_model::instances::INSTANCE_BURST,
            ] {
                let Some(value) = entity.components.get(name) else {
                    continue;
                };
                let (mesh, node) = if name == engine_model::instances::INSTANCE_SET {
                    let source: engine_model::instances::InstanceSet =
                        serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
                    let table = instance_tables
                        .get(&source.table)
                        .ok_or("Instance table missing from package")?;
                    instance_count += table.records.len();
                    if instance_count > engine_model::instances::MAX_INSTANCES
                        || source.visible[0]
                            .checked_add(source.visible[1])
                            .is_none_or(|end| end as usize > table.records.len())
                    {
                        return Err("Invalid instance table scene count or visible range".into());
                    }
                    (source.mesh, source.mesh_node)
                } else {
                    let source: engine_model::instances::InstanceBurst =
                        serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
                    (source.mesh, source.mesh_node)
                };
                if instance_meshes
                    .get(&mesh)
                    .and_then(|nodes| nodes.get(&node))
                    != Some(&true)
                {
                    return Err(
                        "Instance mesh requires an existing opaque/cutout static node".into(),
                    );
                }
            }

            for reference in registry
                .entity_asset_references(entity)
                .map_err(diagnostics)?
            {
                let found = kinds.get(&reference.asset_id).map(String::as_str);
                let kind_ok = found == Some(reference.kind.as_str())
                    || matches!(
                        (reference.kind.as_str(), found),
                        ("mesh", Some("moldpack_asset"))
                            | ("texture", Some("ktx2"))
                            | ("rig_clips", Some("rig_v2"))
                    );
                if !kind_ok {
                    return Err(format!(
                        "Missing or wrongly typed native asset {} at {}{}",
                        reference.asset_id, reference.component, reference.field
                    ));
                }
            }
        }
        let mut preview_scene = scene.clone();
        engine_features::rig::hydrate_scene_rig_clips(&mut preview_scene, |id| {
            package
                .read_payload(
                    rig_paths
                        .get(id)
                        .ok_or_else(|| format!("Missing native rig clips asset {id}"))?,
                )
                .map(|bytes| bytes.to_vec())
        })?;
        // Preview binds the same registered types but runs no gameplay startup.
        // Check dormant destination content without activating it or requiring
        // runtime-only session resources from a future world transition.
        let preview = engine_runtime::Simulation::preview(preview_scene, 1)?;
        crate::native_ui::NativeUi::validate(preview.engine().world())?;
        crate::native_input::NativeInput::validate(preview.engine().world())?;
        audio.validate_scene(scene, 1. / 60.)?;
    }
    audio.validate_world(runtime.engine().world(), 1. / 60.)?;
    Ok(())
}

fn validate_pages(scene: &Scene, read: impl Fn(&str) -> Result<Vec<u8>>) -> Result<()> {
    use engine_features::terrain::stream::{TERRAIN_STREAM, TerrainStream, parse_terrain_page};
    for entity in scene.entities.values() {
        if let Some(value) = entity.components.get(TERRAIN_STREAM) {
            let source: TerrainStream =
                serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            for id in source.pages.values() {
                parse_terrain_page(&read(id)?)?.resolve(&source)?;
            }
        }
        if let Some(value) = entity.components.get(engine_features::CHUNKED_LEVEL_MAP) {
            let source: engine_features::ChunkedLevelMap =
                serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            for (coordinate, id) in &source.chunk_assets {
                let page = engine_features::parse_tile_chunk_page(&read(id)?)?;
                if page.size != source.chunk_size {
                    return Err("Page dimensions differ from source".into());
                }
                let mut resolved = source.clone();
                resolved.chunk_assets.clear();
                resolved.chunks = BTreeMap::from([(coordinate.clone(), page.cells)]);
                engine_features::validate_chunked_level_map(&resolved)?;
            }
        }
    }
    Ok(())
}

fn json(bytes: &[u8], maximum: usize) -> Result<serde_json::Value> {
    engine_model::parse_unique_json(
        std::str::from_utf8(bytes).map_err(|e| e.to_string())?,
        maximum,
    )
}

fn diagnostics(value: impl serde::Serialize) -> String {
    serde_json::to_string(&value).unwrap_or_else(|_| "Native content validation failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    fn fixture() -> (VerifiedPackage, PlayerRuntime) {
        let (_directory, _, mut package) = crate::package::test_package();
        let mut scene = engine_legacy::sample_scene();
        scene.entities.clear();
        package.files.clear();
        package.files.insert(
            "scene.json".into(),
            Arc::from(serde_json::to_vec(&scene).unwrap()),
        );
        package
            .files
            .insert("assets.index.json".into(), Arc::from(b"[]".as_slice()));
        package.files.insert(
            "export-manifest.json".into(),
            Arc::from(
                serde_json::to_vec(&json!({
                    "format_version":1,"package_kind":"native_content","entry_kind":"scene"
                }))
                .unwrap(),
            ),
        );
        let simulation =
            engine_runtime::Simulation::from_builder(engine_core::EngineBuilder::new(), scene, 1)
                .unwrap();
        (package, PlayerRuntime::Scene(Box::new(simulation)))
    }

    fn indexed(package: &mut VerifiedPackage, kind: &str, bytes: &[u8], copies: usize) {
        let id = crate::digest(bytes);
        let path = format!("assets/{id}");
        package.files.insert(path.clone(), Arc::from(bytes));
        package.files.insert(
            "assets.index.json".into(),
            Arc::from(
                serde_json::to_vec(&vec![
                    json!({"asset_id":id,"kind":kind,"path":path,"bytes":bytes.len()});
                    copies
                ])
                .unwrap(),
            ),
        );
    }

    #[test]
    fn complete_cpu_admission_needs_no_window_or_output_device() {
        let (package, runtime) = fixture();
        verify_content(&package, &runtime).unwrap();
    }

    #[test]
    fn unsupported_assets_and_corrupt_pixels_fail_before_device_startup() {
        let (mut package, runtime) = fixture();
        indexed(&mut package, "unsupported_page", b"{}", 1);
        assert!(
            verify_content(&package, &runtime)
                .unwrap_err()
                .contains("Unsupported native asset kind")
        );
        indexed(&mut package, "texture", b"corrupt image", 1);
        assert!(verify_content(&package, &runtime).is_err());
    }

    #[test]
    fn declared_asset_dependencies_cannot_be_omitted_from_native_index() {
        let (mut package, runtime) = fixture();
        let mut scene: Scene = serde_json::from_slice(package.file("scene.json").unwrap()).unwrap();
        scene.entities.insert(
            "ca000000-0000-4000-8000-000000000001".into(),
            serde_json::from_value(json!({
                "label":"Missing audio", "parent":null, "components":{
                    "engine.audio_source@1":{"asset":"a".repeat(64)}
                }
            }))
            .unwrap(),
        );
        package.files.insert(
            "scene.json".into(),
            Arc::from(serde_json::to_vec(&scene).unwrap()),
        );
        assert!(
            verify_content(&package, &runtime)
                .unwrap_err()
                .contains("Missing or wrongly typed")
        );
    }

    #[test]
    fn malformed_audio_stream_manifest_is_rejected_without_an_audio_device() {
        let (mut package, runtime) = fixture();
        indexed(
            &mut package,
            "audio",
            br#"{"format":"engine-audio-stream","version":1}"#,
            1,
        );
        assert!(verify_content(&package, &runtime).is_err());
    }
}
