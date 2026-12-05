//! Read bounded groups of SDK crate files concurrently within a single observation.
use super::{
    CliError, MAX_SOURCE_BYTES, digest, may_have_rust_include, parse_rust_includes, read_bounded,
};
use crate::toolchain::{check_source_count, source_file_key, walk_source_files};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    thread,
};

pub(super) fn has_no_directives(extension: &str, bytes: &[u8]) -> bool {
    extension == "rs" && !may_have_rust_include(&String::from_utf8_lossy(bytes))
}

/// Parsed paths are relative to the consumer. This index lives for one source
/// observation and never substitutes for a required content read.
pub(super) enum Directives {
    Absent,
    Parsed(Box<[Option<String>]>),
}
pub(super) type DirectiveIndex = BTreeMap<String, Directives>;

fn index_rust(bytes: &[u8]) -> Option<Directives> {
    let source = String::from_utf8_lossy(bytes);
    if !may_have_rust_include(&source) {
        return Some(Directives::Absent);
    }
    // Bound both parallel lexer scratch and the retained entries. Larger
    // files or results use the same parser when the closure visits them.
    if bytes.len() > 256 * 1024 {
        return None;
    }
    let paths = parse_rust_includes(&source);
    if paths.len() > 8 || paths.iter().flatten().map(String::capacity).sum::<usize>() > 512 {
        return None;
    }
    Some(Directives::Parsed(paths.into_boxed_slice()))
}

struct FileHash {
    key: String,
    hash: String,
    directives: Option<Directives>,
}

fn hash_files(sdk: &Path, paths: &[PathBuf], inspect: bool) -> Result<Vec<FileHash>, CliError> {
    paths
        .iter()
        .map(|path| {
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            let (hash, directives) = if inspect && extension == "rs" {
                let bytes = read_bounded(path, MAX_SOURCE_BYTES)?;
                let hash = digest(&bytes);
                let directives = index_rust(&bytes);
                (hash, directives)
            } else {
                let (hash, _) = crate::store::bounded_file_digest(path, MAX_SOURCE_BYTES)?;
                (hash, None)
            };
            Ok(FileHash {
                key: source_file_key(sdk, path, "sdk"),
                hash,
                directives,
            })
        })
        .collect()
}

pub(super) fn sdk_crates(
    sdk: &Path,
    directory: &Path,
    inventory: &mut BTreeMap<String, String>,
    mut directives: Option<&mut DirectiveIndex>,
) -> Result<(), CliError> {
    let mut files = Vec::new();
    walk_source_files(directory, false, &mut |path, _| {
        check_source_count(inventory.len() + files.len() + 1)?;
        files.push(path.to_owned());
        Ok(())
    })?;
    let inspect = directives.is_some();
    let mut record = |results: Vec<FileHash>| {
        for FileHash {
            key,
            hash,
            directives: scanned,
        } in results
        {
            if let (Some(index), Some(scanned)) = (directives.as_deref_mut(), scanned) {
                index.insert(hash.clone(), scanned);
            }
            inventory.insert(key, hash);
        }
    };
    // Each reader holds at most one bounded file payload. Merge in traversal
    // order so scheduling cannot affect the published inventory.
    let readers = thread::available_parallelism().map_or(1, |n| n.get().min(8));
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
