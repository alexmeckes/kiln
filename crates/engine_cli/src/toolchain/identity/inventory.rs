//! Read bounded groups of SDK crate files concurrently within a single observation.
use super::{CliError, MAX_SOURCE_BYTES, digest, may_have_rust_include, read_bounded};
use crate::toolchain::{check_source_count, source_file_key, walk_source_files};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    thread,
};

pub(super) fn has_no_directives(extension: &str, bytes: &[u8]) -> bool {
    extension == "rs" && !may_have_rust_include(&String::from_utf8_lossy(bytes))
}

struct FileHash {
    key: String,
    hash: String,
    no_directives: bool,
}

fn hash_files(sdk: &Path, paths: &[PathBuf], inspect: bool) -> Result<Vec<FileHash>, CliError> {
    paths
        .iter()
        .map(|path| {
            let bytes = read_bounded(path, MAX_SOURCE_BYTES)?;
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            Ok(FileHash {
                key: source_file_key(sdk, path, "sdk"),
                hash: digest(&bytes),
                no_directives: inspect && has_no_directives(extension, &bytes),
            })
        })
        .collect()
}

pub(super) fn sdk_crates(
    sdk: &Path,
    directory: &Path,
    inventory: &mut BTreeMap<String, String>,
    mut without_directives: Option<&mut BTreeSet<String>>,
) -> Result<(), CliError> {
    let mut files = Vec::new();
    walk_source_files(directory, false, &mut |path, _| {
        check_source_count(inventory.len() + files.len() + 1)?;
        files.push(path.to_owned());
        Ok(())
    })?;
    let inspect = without_directives.is_some();
    let mut record = |results: Vec<FileHash>| {
        for FileHash {
            key,
            hash,
            no_directives,
        } in results
        {
            if no_directives && let Some(set) = without_directives.as_deref_mut() {
                set.insert(hash.clone());
            }
            inventory.insert(key, hash);
        }
    };
    // Each reader holds at most one bounded file payload. Merge in traversal
    // order so scheduling cannot affect the published inventory.
    let readers = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    if readers == 1 || files.len() < 128 {
        record(hash_files(sdk, &files, inspect)?);
        return Ok(());
    }
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for chunk in files.chunks(files.len().div_ceil(readers)) {
            let worker = thread::Builder::new()
                .name("sdk-source-reader".into())
                .spawn_scoped(scope, move || hash_files(sdk, chunk, inspect))
                .map_err(|error| CliError::io(directory, error))?;
            workers.push(worker);
        }
        for worker in workers {
            let hashes = worker.join().map_err(|_| {
                CliError::new(
                    "source_scan_failed",
                    "SDK source reader panicked",
                    serde_json::json!({"path": directory}),
                )
            })??;
            record(hashes);
        }
        Ok(())
    })
}
