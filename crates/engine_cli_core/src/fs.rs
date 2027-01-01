//! Bounded file reads, atomic durable writes, SHA-256 digests, and confined path resolution.

use crate::error::{CliError, serialization_error};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_EXPORT_BYTES: usize = 256 * 1024 * 1024;

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Stream complete executable bytes. A worker integrity check need not retain
/// a copy of its binary while another process runs.
pub fn file_digest(path: &Path) -> Result<String, CliError> {
    Ok(bounded_file_digest(path, u64::MAX)?.0)
}

/// Return the digest and number of bytes actually read, even if the file's size
/// changes during the scan. Read at most one extra byte to detect overflow.
pub fn bounded_file_digest(path: &Path, maximum: u64) -> Result<(String, u64), CliError> {
    let file = File::open(path).map_err(|error| CliError::io(path, error))?;
    let mut input =
        std::io::BufReader::with_capacity(128 * 1024, file.take(maximum.saturating_add(1)));
    let mut hash = Sha256::new();
    let size = std::io::copy(&mut input, &mut hash).map_err(|error| CliError::io(path, error))?;
    if size > maximum {
        return Err(file_size_limit(path, maximum));
    }
    Ok((format!("{:x}", hash.finalize()), size))
}

/// Measure exact compact JSON byte length without allocating a buffer.
pub fn json_byte_len(value: &impl Serialize) -> Result<usize, CliError> {
    struct CountingWriter(usize);
    impl Write for CountingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = CountingWriter(0);
    serde_json::to_writer(&mut writer, value).map_err(serialization_error)?;
    Ok(writer.0)
}

/// Stack-buffered SHA-256 writer so token-by-token `serde_json::to_writer`
/// calls feed 4 KiB blocks into `Sha256::update` instead of 1-8 byte fragments.
struct BufferedSha256 {
    hash: Sha256,
    buf: [u8; 4096],
    pos: usize,
    len: usize,
}

impl BufferedSha256 {
    fn new() -> Self {
        Self {
            hash: Sha256::new(),
            buf: [0; 4096],
            pos: 0,
            len: 0,
        }
    }

    fn finish(mut self) -> (String, usize) {
        if self.pos > 0 {
            self.hash.update(&self.buf[..self.pos]);
            self.pos = 0;
        }
        (format!("{:x}", self.hash.finalize()), self.len)
    }
}

impl Write for BufferedSha256 {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.len = self.len.saturating_add(data.len());
        if self.pos + data.len() <= self.buf.len() {
            self.buf[self.pos..self.pos + data.len()].copy_from_slice(data);
            self.pos += data.len();
            return Ok(data.len());
        }
        if self.pos > 0 {
            self.hash.update(&self.buf[..self.pos]);
            self.pos = 0;
        }
        if data.len() >= self.buf.len() {
            self.hash.update(data);
        } else {
            self.buf[..data.len()].copy_from_slice(data);
            self.pos = data.len();
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.pos > 0 {
            self.hash.update(&self.buf[..self.pos]);
            self.pos = 0;
        }
        Ok(())
    }
}

/// Stream compact JSON directly into SHA-256 without allocating an intermediate `Vec<u8>`.
pub fn json_digest(value: &impl Serialize) -> Result<String, CliError> {
    Ok(json_digest_and_len(value)?.0)
}

/// Stream compact JSON into SHA-256 while counting exact encoded bytes in one zero-alloc pass.
pub fn json_digest_and_len(value: &impl Serialize) -> Result<(String, usize), CliError> {
    let mut writer = BufferedSha256::new();
    serde_json::to_writer(&mut writer, value).map_err(serialization_error)?;
    Ok(writer.finish())
}

pub fn read_bounded(path: &Path, maximum: u64) -> Result<Vec<u8>, CliError> {
    let file = File::open(path).map_err(|error| CliError::io(path, error))?;
    let capacity = file
        .metadata()
        .ok()
        .map(|meta| meta.len().min(maximum).min(16 * 1024 * 1024) as usize)
        .unwrap_or(0)
        .saturating_add(1);
    let mut bytes = Vec::with_capacity(capacity);
    file.take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| CliError::io(path, error))?;
    if bytes.len() as u64 > maximum {
        return Err(file_size_limit(path, maximum));
    }
    Ok(bytes)
}

fn file_size_limit(path: &Path, maximum: u64) -> CliError {
    CliError::new(
        "size_limit",
        "File exceeds the allowed byte limit",
        json!({ "path": path, "maximum": maximum }),
    )
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    atomic_write_inner(path, bytes, true)
}

/// Publish a complete output only if its destination does not already exist.
/// The final hard-link operation provides the no-clobber check atomically.
pub fn atomic_write_new(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    atomic_write_inner(path, bytes, false)
}

/// Stream-copy `source` into a fresh `destination` in bounded 128 KiB chunks
/// while computing its SHA-256 digest and verifying `expected_sha256` before
/// atomic publication. Avoids buffering large executables in RAM.
pub fn atomic_copy_and_hash_new(
    source: &Path,
    destination: &Path,
    maximum: u64,
    expected_sha256: Option<&str>,
    on_mismatch: impl FnOnce() -> CliError,
) -> Result<(String, u64), CliError> {
    let mut on_mismatch = Some(on_mismatch);
    let mut outcome: Option<(String, u64)> = None;
    atomic_write_with(destination, false, |dst, temporary| {
        let mut src = File::open(source).map_err(|error| CliError::io(source, error))?;
        let mut hash = Sha256::new();
        let mut buf = vec![0_u8; 128 * 1024];
        let mut total = 0_u64;
        loop {
            let n = src
                .read(&mut buf)
                .map_err(|error| CliError::io(source, error))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > maximum {
                return Err(file_size_limit(source, maximum));
            }
            hash.update(&buf[..n]);
            dst.write_all(&buf[..n])
                .map_err(|error| CliError::io(temporary, error))?;
        }
        let actual = format!("{:x}", hash.finalize());
        if let Some(expected) = expected_sha256
            && actual != expected
        {
            return Err(on_mismatch.take().expect("mismatch callback")());
        }
        outcome = Some((actual, total));
        Ok(())
    })?;
    Ok(outcome.expect("atomic copy recorded digest"))
}

/// Stream compact JSON directly into a temporary file, aborting before
/// publication if the encoded stream exceeds `max_bytes`.
pub fn atomic_write_json_bounded(
    path: &Path,
    value: &impl Serialize,
    max_bytes: u64,
    on_limit: impl FnOnce() -> CliError,
) -> Result<(), CliError> {
    struct BoundedFileWriter<'a> {
        inner: &'a mut File,
        written: u64,
        limit: u64,
        exceeded: bool,
    }
    impl Write for BoundedFileWriter<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let next = self.written.saturating_add(buf.len() as u64);
            if next > self.limit {
                self.exceeded = true;
                return Err(std::io::Error::other(
                    "JSON payload exceeds allowed byte limit",
                ));
            }
            let n = self.inner.write(buf)?;
            self.written = self.written.saturating_add(n as u64);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }

    let mut on_limit = Some(on_limit);
    atomic_write_with(path, true, |file, temporary| {
        let mut writer = std::io::BufWriter::with_capacity(
            64 * 1024,
            BoundedFileWriter {
                inner: file,
                written: 0,
                limit: max_bytes,
                exceeded: false,
            },
        );
        let write_result = serde_json::to_writer(&mut writer, value)
            .and_then(|()| writer.flush().map_err(serde_json::Error::io));
        match write_result {
            Ok(()) => Ok(()),
            Err(error) => {
                if writer.get_ref().exceeded {
                    Err(on_limit.take().expect("limit error callback")())
                } else if error.is_io() {
                    Err(CliError::io(
                        temporary,
                        std::io::Error::other(error.to_string()),
                    ))
                } else {
                    Err(serialization_error(error))
                }
            }
        }
    })
}

fn atomic_write_inner(path: &Path, bytes: &[u8], replace: bool) -> Result<(), CliError> {
    atomic_write_with(path, replace, |file, temporary| {
        file.write_all(bytes)
            .map_err(|error| CliError::io(temporary, error))
    })
}

/// Run one file operation on `path`. Windows refuses while another process,
/// commonly a virus scanner or indexer, briefly holds a just-written file open,
/// so retry those refusals for a bounded time. A read-only file never recovers.
fn retry_while_held<T>(
    path: &Path,
    mut operation: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    #[cfg(windows)]
    {
        use std::time::{Duration, Instant};
        // Measured holds on a busy desktop usually end within 1.5 seconds, but
        // one lasted almost six.
        const BUDGET: Duration = Duration::from_secs(10);
        const LONGEST_PAUSE: Duration = Duration::from_millis(100);
        let started = Instant::now();
        let mut pause = Duration::from_millis(5);
        loop {
            match operation() {
                Err(error)
                    if matches!(error.raw_os_error(), Some(5 | 32))
                        && started.elapsed() < BUDGET
                        && !fs::metadata(path).is_ok_and(|m| m.permissions().readonly()) =>
                {
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(LONGEST_PAUSE);
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        operation()
    }
}

pub fn atomic_write_with(
    path: &Path,
    replace: bool,
    write_contents: impl FnOnce(&mut File, &Path) -> Result<(), CliError>,
) -> Result<(), CliError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let permissions = match fs::symlink_metadata(path) {
        Ok(_) if !replace => return Err(output_exists(path)),
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => {
            return Err(CliError::new(
                "invalid_file_type",
                "Refusing to replace a symlink or non-regular file",
                json!({ "path": path }),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(CliError::io(path, error)),
    };
    let temporary = parent.join(format!(".engine-write-{}", Uuid::new_v4()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(&temporary)
            .map_err(|error| CliError::io(&temporary, error))?;
        write_contents(&mut file, &temporary)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)
                .map_err(|error| CliError::io(&temporary, error))?;
        }
        file.sync_all()
            .map_err(|error| CliError::io(&temporary, error))?;
        // Close the temporary file handle before renaming or unlinking it so Windows
        // never sees an active handle during publication.
        drop(file);
        if replace {
            retry_while_held(path, || fs::rename(&temporary, path))
                .map_err(|error| CliError::io(path, error))?;
        } else {
            retry_while_held(path, || fs::hard_link(&temporary, path)).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    output_exists(path)
                } else {
                    CliError::io(path, error)
                }
            })?;
            retry_while_held(&temporary, || fs::remove_file(&temporary))
                .map_err(|error| CliError::io(&temporary, error))?;
        }
        sync_directory(parent)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn output_exists(path: &Path) -> CliError {
    CliError::new(
        "output_exists",
        "Output path already exists; choose a new path",
        json!({ "path": path }),
    )
}

pub fn sync_directory(path: &Path) -> Result<(), CliError> {
    #[cfg(not(windows))]
    {
        File::open(path)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| CliError::io(path, error))
    }
    #[cfg(windows)]
    {
        let metadata = fs::metadata(path).map_err(|error| CliError::io(path, error))?;
        if !metadata.is_dir() {
            return Err(CliError::io(
                path,
                std::io::Error::new(std::io::ErrorKind::NotADirectory, "path is not a directory"),
            ));
        }
        Ok(())
    }
}

pub fn sync_file(path: &Path) -> Result<(), CliError> {
    #[cfg(not(windows))]
    {
        File::open(path)
            .and_then(|file| file.sync_all())
            .map_err(|error| CliError::io(path, error))
    }
    #[cfg(windows)]
    {
        retry_while_held(path, || OpenOptions::new().write(true).open(path))
            .and_then(|file| file.sync_all())
            .map_err(|error| CliError::io(path, error))
    }
}

pub fn create_durable_directory(path: &Path) -> Result<(), CliError> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    match builder.create(path) {
        Ok(()) => sync_directory(path.parent().expect("history directory has parent")),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path).map_err(|error| CliError::io(path, error))?;
            if metadata.is_dir() {
                Ok(())
            } else {
                Err(CliError::new(
                    "invalid_history_path",
                    "History paths must be real directories, not files or symlinks",
                    json!({ "path": path }),
                ))
            }
        }
        Err(error) => Err(CliError::io(path, error)),
    }
}

pub fn history_file_exists(path: &Path) -> Result<bool, CliError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(CliError::new(
            "invalid_history_path",
            "Journal files cannot be symlinks or non-regular files",
            json!({ "path": path }),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(CliError::io(path, error)),
    }
}

pub fn confined_path(
    root: &Path,
    relative: &str,
    allow_missing: bool,
) -> Result<PathBuf, CliError> {
    resolve_path(root, relative, allow_missing, false)
}

/// Only an explicit local CLI argument may name a draft. Never deserialize
/// this choice from project files, nested requests, MCP or HTTP.
#[derive(Clone, Copy)]
pub enum InputScope {
    Project,
    LocalArgument,
}

impl InputScope {
    pub fn resolve(self, root: &Path, relative: &str) -> Result<PathBuf, CliError> {
        let draft = matches!(self, Self::LocalArgument) && relative.starts_with(".engine/scratch/");
        resolve_path(root, relative, false, draft)
    }
}

fn resolve_path(
    root: &Path,
    relative: &str,
    allow_missing: bool,
    draft: bool,
) -> Result<PathBuf, CliError> {
    let path = Path::new(relative);
    if relative.is_empty()
        || relative.contains('\\')
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(CliError::new(
            "path_outside_project",
            "Use a relative path without dot, parent, or absolute components",
            json!({"path":relative}),
        ));
    }
    let mut full = root.to_path_buf();
    for part in path.components() {
        let Component::Normal(name) = part else {
            unreachable!()
        };
        // Even for drafts, inspect both directory entries for symlinks. The
        // exception applies only to the initial .engine component.
        if name.to_string_lossy().starts_with('.') && !(draft && full == root) {
            return Err(CliError::new(
                "reserved_path",
                "Hidden project paths are not exposed",
                json!({"path":relative}),
            ));
        }
        full.push(name);
        match fs::symlink_metadata(&full) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(CliError::new(
                    "path_outside_project",
                    "Symlink paths are not exposed by project services",
                    json!({"path":relative}),
                ));
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && allow_missing => (),
            Err(e) => return Err(CliError::io(&full, e)),
        }
    }
    if !allow_missing {
        let canonical = fs::canonicalize(&full).map_err(|e| CliError::io(&full, e))?;
        if !canonical.starts_with(root) {
            return Err(CliError::new(
                "path_outside_project",
                "Resolved path escapes its root",
                json!({"path":relative}),
            ));
        }
        return Ok(canonical);
    }
    Ok(full)
}

pub fn is_scene_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "scene.json" || n.ends_with(".scene.json"))
}

pub fn relative_string(root: &Path, path: &Path) -> Result<String, CliError> {
    path.strip_prefix(root)
        .ok()
        .and_then(|p| p.to_str())
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| {
            CliError::new(
                "invalid_path",
                "Project path must be Unicode and inside its root",
                json!({"path":path}),
            )
        })
}

/// Strip Windows extended-length verbatim path prefixes (`\\?\`) for human-facing
/// remediation commands. Keep `fs::canonicalize()` paths intact for internal
/// containment and provenance comparisons.
pub fn display_path(path: &Path) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return path.to_path_buf();
    };
    if rest.len() > 4
        && rest
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
    {
        return PathBuf::from(format!(r"\\{}", &rest[4..]));
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};

    #[test]
    fn replacement_waits_for_a_brief_exclusive_reader() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.json");
        fs::write(&path, b"old").unwrap();
        // No sharing, as a scanner would hold it, for longer than the former
        // tenth of a second of retries.
        let reader = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(reader);
        });
        atomic_write(&path, b"new").unwrap();
        release.join().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn replacement_rejects_a_read_only_file_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        let to = dir.path().join("to");
        fs::write(&from, b"new").unwrap();
        fs::write(&to, b"old").unwrap();
        let set = |readonly| {
            let mut permissions = fs::metadata(&to).unwrap().permissions();
            permissions.set_readonly(readonly);
            fs::set_permissions(&to, permissions).unwrap();
        };
        set(true);
        let started = Instant::now();
        let result = retry_while_held(&to, || fs::rename(&from, &to));
        let elapsed = started.elapsed();
        set(false);
        // Newer Windows versions may allow this; neither outcome may stall.
        if result.is_err() {
            assert_eq!(fs::read(&to).unwrap(), b"old");
        }
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }
}
