//! Launcher icon directory of `--icon DIR`. The engine never resizes: each PNG
//! must already be square and inside its size bounds, so a bad directory is
//! refused before any build starts.
use crate::{CliError, store::read_bounded};
use serde_json::json;
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Legacy `icon.png` of the dev route, in pixels.
const LEGACY: (u32, u32) = (192, 1024);

/// The validated icon of one route.
pub(super) enum Icon {
    /// Dev route: the `icon.png` path, copied to `mipmap-xxxhdpi/ic_launcher.png`.
    Legacy(PathBuf),
}

fn refuse(file: &str, message: &str, details: serde_json::Value) -> CliError {
    CliError::new("android_icon", format!("{file}: {message}"), details)
}

/// Reads `file` of `dir` as a square PNG whose side is within `bounds`.
fn png(dir: &Path, file: &str, bounds: (u32, u32)) -> Result<Vec<u8>, CliError> {
    let path = dir.join(file);
    if !path.is_file() {
        return Err(refuse(
            file,
            "missing from the icon directory",
            json!({"path":path}),
        ));
    }
    let bytes = read_bounded(&path, MAX_BYTES)?;
    if bytes.len() < 24 || bytes[..8] != *b"\x89PNG\r\n\x1a\n" || bytes[12..16] != *b"IHDR" {
        return Err(refuse(file, "not a PNG", json!({"path":path})));
    }
    let side = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    let (width, height) = (side(16), side(20));
    if width != height {
        return Err(refuse(
            file,
            "must be square",
            json!({"path":path,"width":width,"height":height}),
        ));
    }
    if !(bounds.0..=bounds.1).contains(&width) {
        return Err(refuse(
            file,
            &format!("must be {} to {} px", bounds.0, bounds.1),
            json!({"path":path,"width":width}),
        ));
    }
    Ok(bytes)
}

/// Reads only the files the dev route needs from `dir`.
pub(super) fn read(dir: &Path) -> Result<Icon, CliError> {
    png(dir, "icon.png", LEGACY)?;
    Ok(Icon::Legacy(dir.join("icon.png")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG header of `width` x `height`; decoders never see it.
    pub(super) fn header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes
    }

    #[test]
    fn icon_dir_refuses_each_bad_file_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let error = |dir: &Path| match read(dir) {
            Err(e) => {
                assert_eq!(e.code, "android_icon");
                e.message
            }
            Ok(_) => panic!("accepted"),
        };
        assert!(error(dir.path()).contains("icon.png"));
        let file = dir.path().join("icon.png");
        std::fs::write(&file, b"GIF89a not a png at all.....").unwrap();
        assert!(error(dir.path()).contains("not a PNG"));
        for (width, height, what) in [
            (192, 256, "square"),
            (191, 191, "192 to 1024"),
            (1025, 1025, "192 to 1024"),
        ] {
            std::fs::write(&file, header(width, height)).unwrap();
            let message = error(dir.path());
            assert!(
                message.contains("icon.png") && message.contains(what),
                "{message}"
            );
        }
        std::fs::write(&file, header(192, 192)).unwrap();
        assert!(matches!(read(dir.path()), Ok(Icon::Legacy(p)) if p == file));
    }
}
