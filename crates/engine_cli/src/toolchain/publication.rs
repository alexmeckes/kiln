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
    let mut files = BTreeMap::new();
    let mut total_bytes = 0;
    hash_directory(web, web, normalize_build, &mut files, &mut total_bytes)?;
    Ok(digest(
        &serde_json::to_vec(&files).map_err(crate::serialization_error)?,
    ))
}

fn hash_directory(
    root: &Path,
    directory: &Path,
    normalize_build: Option<&str>,
    files: &mut BTreeMap<String, String>,
    total_bytes: &mut u64,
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
            hash_directory(root, &path, normalize_build, files, total_bytes)?;
        } else if kind.is_file() {
            let mut bytes = read_bounded(&path, MAX_PACKAGE_BYTES)?;
            *total_bytes += bytes.len() as u64;
            if *total_bytes > MAX_PACKAGE_BYTES || files.len() >= 10_000 {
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
            if relative == "app.js"
                && let Some(build_id) = normalize_build
            {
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
                bytes = source.replacen(&stamp, STUDIO_MARKER, 1).into_bytes();
            }
            files.insert(relative, digest(&bytes));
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
