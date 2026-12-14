//! Immutable browser package integrity and an identity stamped into the script
//! that actually executes. A query parameter cannot establish that identity.
use super::{CliError, digest, read_bounded};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};

const STUDIO_MARKER: &str = "const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID";
const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;

fn studio_stamp(build_id: &str) -> String {
    format!("const loadedBuildId = \"{build_id}\"; // ENGINE_PACKAGED_BUILD_ID")
}

pub(super) fn stamp_studio(web: &Path, build_id: &str) -> Result<(), CliError> {
    let path = web.join("app.js");
    let source = fs::read_to_string(&path).map_err(|error| CliError::io(&path, error))?;
    if source.matches(STUDIO_MARKER).count() != 1 {
        return Err(CliError::new(
            "web_bundle_invalid",
            "Studio must expose exactly one packaged build identity marker",
            json!({"path":path}),
        ));
    }
    fs::write(
        &path,
        source.replacen(STUDIO_MARKER, &studio_stamp(build_id), 1),
    )
    .map_err(|error| CliError::io(&path, error))
}

/// Hash every packaged file, including generated JS, Wasm and non-code assets.
/// Normalization removes only our own exact stamp to avoid a hash fixed point.
pub(super) fn web_hash(web: &Path, normalize_build: Option<&str>) -> Result<String, CliError> {
    let hashes = observe_web(web, normalize_build)?;
    Ok(if normalize_build.is_some() {
        hashes.source
    } else {
        hashes.payload
    })
}

/// Digests from one bounded read of the complete package. This observation is
/// local to one integrity check: never retain it across operations or freshness
/// boundaries. The Wasm digest and both tree hashes use the same observed bytes.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct WebHashes {
    pub payload: String,
    pub source: String,
    pub wasm: Option<String>,
}

pub(super) fn observe_web(
    web: &Path,
    normalize_build: Option<&str>,
) -> Result<WebHashes, CliError> {
    let mut files = BTreeMap::new();
    let mut total_bytes = 0;
    let mut normalized_app = None;
    hash_directory(
        web,
        web,
        normalize_build,
        &mut files,
        &mut total_bytes,
        &mut normalized_app,
    )?;
    let payload = crate::store::json_digest(&files)?;
    let wasm = files.get("pkg/engine_web_bg.wasm").cloned();
    let source = if let Some(hash) = normalized_app {
        files.insert("app.js".into(), hash);
        crate::store::json_digest(&files)?
    } else {
        payload.clone()
    };
    Ok(WebHashes {
        payload,
        source,
        wasm,
    })
}

fn hash_directory(
    root: &Path,
    directory: &Path,
    normalize_build: Option<&str>,
    files: &mut BTreeMap<String, String>,
    total_bytes: &mut u64,
    normalized_app: &mut Option<String>,
) -> Result<(), CliError> {
    fn collect(
        root: &Path,
        directory: &Path,
        pending: &mut Vec<(std::path::PathBuf, String)>,
    ) -> Result<(), CliError> {
        if directory
            .strip_prefix(root)
            .expect("package directory")
            .components()
            .count()
            > 64
        {
            return Err(CliError::new(
                "size_limit",
                "Browser package exceeds its directory depth bound",
                json!({"maximum_depth":64}),
            ));
        }
        for entry in fs::read_dir(directory).map_err(|error| CliError::io(directory, error))? {
            let entry = entry.map_err(|error| CliError::io(directory, error))?;
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|error| CliError::io(&path, error))?;
            if kind.is_symlink() {
                return Err(CliError::new(
                    "build_corrupt",
                    "Browser packages cannot contain symlinks",
                    json!({"path":path}),
                ));
            }
            if kind.is_dir() {
                collect(root, &path, pending)?;
            } else if kind.is_file() {
                if pending.len() >= 10_000 {
                    return Err(CliError::new(
                        "size_limit",
                        "Browser package exceeds its integrity scan bound",
                        json!({"maximum_bytes":MAX_PACKAGE_BYTES,"maximum_files":10000}),
                    ));
                }
                let relative = path
                    .strip_prefix(root)
                    .expect("package child")
                    .to_string_lossy()
                    .replace('\\', "/");
                pending.push((path, relative));
            } else {
                return Err(CliError::new(
                    "build_corrupt",
                    "Browser packages require ordinary files and directories",
                    json!({"path":path}),
                ));
            }
        }
        Ok(())
    }

    let mut pending = Vec::new();
    collect(root, directory, &mut pending)?;

    type HashedEntry = Result<(String, String, u64, Option<String>), CliError>;
    let hash_one = |(path, relative): &(std::path::PathBuf, String)| -> HashedEntry {
        // Only stamped Studio source needs its bytes for normalization.
        if let Some(build_id) = normalize_build.filter(|_| relative == "app.js") {
            let bytes = read_bounded(path, MAX_PACKAGE_BYTES)?;
            let hash = digest(&bytes);
            let size = bytes.len() as u64;
            let source = String::from_utf8(bytes).map_err(|error| {
                CliError::new("build_corrupt", error.to_string(), json!({"path":path}))
            })?;
            let stamp = studio_stamp(build_id);
            if source.matches(&stamp).count() != 1 {
                return Err(CliError::new(
                    "build_corrupt",
                    "Studio script identity differs from its publication",
                    json!({"path":path}),
                ));
            }
            let normalized = digest(source.replacen(&stamp, STUDIO_MARKER, 1).as_bytes());
            return Ok((relative.clone(), hash, size, Some(normalized)));
        }
        let (hash, size) = crate::store::bounded_file_digest(path, MAX_PACKAGE_BYTES)?;
        Ok((relative.clone(), hash, size, None))
    };

    let results: Vec<HashedEntry> = if pending.len() >= 16 {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(8)
            .min(pending.len());
        if workers <= 1 {
            pending.iter().map(hash_one).collect()
        } else {
            let chunk_size = pending.len().div_ceil(workers);
            std::thread::scope(|scope| {
                let handles: Vec<_> = pending
                    .chunks(chunk_size)
                    .map(|chunk| {
                        scope.spawn(move || chunk.iter().map(hash_one).collect::<Vec<_>>())
                    })
                    .collect();
                let mut out = Vec::with_capacity(pending.len());
                for handle in handles {
                    out.extend(handle.join().expect("publication hash worker panicked"));
                }
                out
            })
        }
    } else {
        pending.iter().map(hash_one).collect()
    };

    for item in results {
        let (relative, hash, size, normalized) = item?;
        *total_bytes += size;
        if *total_bytes > MAX_PACKAGE_BYTES || files.len() >= 10_000 {
            return Err(CliError::new(
                "size_limit",
                "Browser package exceeds its integrity scan bound",
                json!({"maximum_bytes":MAX_PACKAGE_BYTES,"maximum_files":10000}),
            ));
        }
        if let Some(norm) = normalized {
            *normalized_app = Some(norm);
        }
        files.insert(relative, hash);
    }
    Ok(())
}

/// Reuse the complete verified bindgen package, not an unhashed Cargo rlib.
pub(super) fn copy_package(source: &Path, target: &Path) -> Result<(), CliError> {
    fs::create_dir_all(target).map_err(|error| CliError::io(target, error))?;
    for entry in fs::read_dir(source).map_err(|error| CliError::io(source, error))? {
        let entry = entry.map_err(|error| CliError::io(source, error))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| CliError::io(&path, error))?;
        if kind.is_symlink() {
            return Err(CliError::new(
                "build_corrupt",
                "Reused payload cannot contain symlinks",
                json!({"path":path}),
            ));
        }
        if kind.is_dir() {
            copy_package(&path, &target.join(entry.file_name()))?;
        } else if kind.is_file() {
            fs::copy(&path, target.join(entry.file_name()))
                .map_err(|error| CliError::io(&path, error))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paired hashing-only measurement on an already published package. No build,
    /// source mutation or persistent cache; never substitutes for full verification.
    #[test]
    #[ignore = "requires ENGINE_PUBLICATION_BENCH_WEB and ENGINE_PUBLICATION_BENCH_ID"]
    fn publication_scan_benchmark() {
        use std::time::Instant;
        let web = std::path::PathBuf::from(
            std::env::var_os("ENGINE_PUBLICATION_BENCH_WEB").expect("published web directory"),
        );
        let id = std::env::var("ENGINE_PUBLICATION_BENCH_ID").expect("publication ID");
        let separate = || WebHashes {
            wasm: Some(digest(
                &read_bounded(&web.join("pkg/engine_web_bg.wasm"), MAX_PACKAGE_BYTES).unwrap(),
            )),
            payload: web_hash(&web, None).unwrap(),
            source: web_hash(&web, Some(&id)).unwrap(),
        };
        let combined = || observe_web(&web, Some(&id)).unwrap();
        let expected = separate();
        assert_eq!(combined(), expected);
        let mut samples = Vec::new();
        for index in 0..6 {
            let mut timings = [0.0; 2];
            for variant in if index % 2 == 0 { [0, 1] } else { [1, 0] } {
                let start = Instant::now();
                let result = if variant == 0 { separate() } else { combined() };
                timings[variant] = start.elapsed().as_secs_f64();
                assert_eq!(result, expected);
            }
            samples.push(json!({"separate_seconds":timings[0],"combined_seconds":timings[1]}));
        }
        println!(
            "{}",
            json!({"scope":"package hashes only; excludes native payload, source freshness and all gameplay checks", "hashes_equal":true,"samples":samples})
        );
    }

    #[test]
    fn one_scan_preserves_raw_normalized_and_wasm_hashes() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("pkg")).unwrap();
        fs::write(dir.path().join("app.js"), format!("{STUDIO_MARKER}\n")).unwrap();
        fs::write(dir.path().join("pkg/engine_web_bg.wasm"), b"wasm\0bytes").unwrap();
        fs::write(dir.path().join("texture.bin"), [0, 255, 23]).unwrap();
        let source_files = BTreeMap::from([
            ("app.js", digest(format!("{STUDIO_MARKER}\n").as_bytes())),
            ("pkg/engine_web_bg.wasm", digest(b"wasm\0bytes")),
            ("texture.bin", digest(&[0, 255, 23])),
        ]);
        let expected_source = digest(&serde_json::to_vec(&source_files).unwrap());
        let id = "a".repeat(64);
        stamp_studio(dir.path(), &id).unwrap();
        let mut published_files = source_files;
        published_files.insert(
            "app.js",
            digest(format!("{}\n", studio_stamp(&id)).as_bytes()),
        );
        let hashes = observe_web(dir.path(), Some(&id)).unwrap();
        assert_eq!(
            hashes.payload,
            digest(&serde_json::to_vec(&published_files).unwrap())
        );
        assert_eq!(hashes.source, expected_source);
        assert_eq!(hashes.wasm, Some(digest(b"wasm\0bytes")));
        assert_eq!(web_hash(dir.path(), None).unwrap(), hashes.payload);
        assert_eq!(web_hash(dir.path(), Some(&id)).unwrap(), hashes.source);

        // Every new observation rereads non-code files and inventory too.
        fs::write(dir.path().join("texture.bin"), [0, 255, 24]).unwrap();
        assert_ne!(
            observe_web(dir.path(), Some(&id)).unwrap().payload,
            hashes.payload
        );
        fs::remove_file(dir.path().join("pkg/engine_web_bg.wasm")).unwrap();
        assert!(observe_web(dir.path(), Some(&id)).unwrap().wasm.is_none());
        fs::write(
            dir.path().join("app.js"),
            format!("{}\n{}", studio_stamp(&id), studio_stamp(&id)),
        )
        .unwrap();
        assert!(observe_web(dir.path(), Some(&id)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn package_observation_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("asset"), b"bytes").unwrap();
        std::os::unix::fs::symlink("asset", dir.path().join("link")).unwrap();
        assert!(observe_web(dir.path(), None).is_err());
    }

    #[test]
    fn script_stamp_is_part_of_verified_payload_but_not_its_own_build_id() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("app.js"), format!("{STUDIO_MARKER}\n")).unwrap();
        fs::write(dir.path().join("style.css"), "body {}").unwrap();
        let source = web_hash(dir.path(), None).unwrap();
        let id = "a".repeat(64);
        stamp_studio(dir.path(), &id).unwrap();
        assert_eq!(web_hash(dir.path(), Some(&id)).unwrap(), source);
        assert_ne!(web_hash(dir.path(), None).unwrap(), source);
        assert!(web_hash(dir.path(), Some(&"b".repeat(64))).is_err());
        fs::write(dir.path().join("style.css"), "body { color: red }").unwrap();
        assert_ne!(web_hash(dir.path(), Some(&id)).unwrap(), source);
    }
}
