//! Cargo can replace its macOS output file even on a fully fresh build. Keep a
//! stable launch name beside it so identical bytes reuse the OS's warm launch.
use crate::store::file_digest;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// The caller holds the private build-selection lock. The supervisor hashes
/// the selected executable again before spawning it. A filesystem that cannot
/// provide the link uses the ordinary Cargo path.
pub(super) fn slot(native: &Path, capture: bool) -> PathBuf {
    native.with_file_name(if capture {
        ".engine-feedback-capture-worker"
    } else {
        ".engine-feedback-worker"
    })
}

pub(super) fn executable_file(slot: &Path) -> bool {
    fs::symlink_metadata(slot)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

pub(super) fn matches(slot: &Path, expected: &str) -> bool {
    executable_file(slot) && file_digest(slot).ok().as_deref() == Some(expected)
}

/// A direct launch must attest Cargo-output verification before we install its
/// link. Older worker binaries therefore continue to launch directly.
pub(super) fn remember(native: &Path, slot: &Path, expected: &str) -> Option<()> {
    let directory = native.parent()?;
    match fs::symlink_metadata(slot) {
        Ok(metadata) if !metadata.is_file() => return None,
        Err(error) if error.kind() != ErrorKind::NotFound => return None,
        _ => {}
    }
    // Switch only after checking the staged bytes. Hard-linking preserves the
    // executable's signature and permissions and needs no copy of its payload.
    let staging = tempfile::tempdir_in(directory).ok()?;
    let link = staging.path().join("worker");
    fs::hard_link(native, &link).ok()?;
    if file_digest(&link).ok().as_deref() != Some(expected) {
        return None;
    }
    fs::rename(link, slot).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::digest;
    use std::os::unix::fs::{MetadataExt, symlink};

    #[test]
    fn fresh_cargo_output_reuses_the_link_only_for_identical_bytes() {
        let root = tempfile::tempdir().unwrap();
        let native = root.path().join("engine_project");
        fs::write(&native, b"old").unwrap();
        let hash = digest(b"old");
        fs::set_permissions(&native, fs::Permissions::from_mode(0o755)).unwrap();
        let slot = slot(&native, false);
        remember(&native, &slot, &hash).unwrap();
        let inode = fs::metadata(&slot).unwrap().ino();
        fs::remove_file(&native).unwrap();
        fs::write(&native, b"old").unwrap();
        assert_ne!(fs::metadata(&native).unwrap().ino(), inode);
        assert!(matches(&slot, &hash));
        assert_eq!(fs::metadata(&slot).unwrap().ino(), inode);
        fs::write(&native, b"new").unwrap();
        assert!(!matches(&slot, &digest(b"new")));
        remember(&native, &slot, &digest(b"new")).unwrap();
        assert_eq!(fs::read(slot).unwrap(), b"new");
    }

    #[test]
    fn unusable_cache_entry_preserves_the_direct_launch_path() {
        let root = tempfile::tempdir().unwrap();
        let native = root.path().join("engine_project");
        fs::write(&native, b"cpu").unwrap();
        let target = root.path().join("keep");
        fs::write(&target, b"keep").unwrap();
        symlink(&target, root.path().join(".engine-feedback-worker")).unwrap();
        assert!(!matches(&slot(&native, false), &digest(b"keep")));
        assert!(remember(&native, &slot(&native, false), &digest(b"cpu")).is_none());
        assert_eq!(fs::read(target).unwrap(), b"keep");
        assert!(remember(&native, &slot(&native, true), &digest(b"cpu")).is_some());
    }
}
