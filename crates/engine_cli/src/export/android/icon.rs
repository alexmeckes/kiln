//! Launcher icon directory of `--icon DIR`. The engine never resizes: each PNG
//! must already be square and inside its size bounds, so a bad directory is
//! refused before any build starts.
use super::super::{PackageKind, release_manifest::AndroidAdaptive};
use crate::{
    CliError,
    store::{atomic_write_new, read_bounded},
};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Legacy `icon.png` of the dev route, in pixels.
const LEGACY: (u32, u32) = (192, 1024);
/// Adaptive `foreground.png` and `monochrome.png` of the aab route, in pixels.
const LAYER: (u32, u32) = (432, 1024);

/// The validated icon of one route.
pub(super) enum Icon {
    /// Dev route: the `icon.png` path, copied to `mipmap-xxxhdpi/ic_launcher.png`.
    Legacy(PathBuf),
    /// Aab route: the layers and a background color. `--icon DIR` always has a monochrome layer;
    /// `[art].android_adaptive` may leave it out.
    Adaptive {
        foreground: Vec<u8>,
        monochrome: Option<Vec<u8>>,
        /// `#RRGGBB`.
        background: String,
    },
}

fn refuse(file: &str, message: &str, details: serde_json::Value) -> CliError {
    refuse_as("android_icon", file, message, details)
}

fn refuse_as(
    code: &'static str,
    file: &str,
    message: &str,
    details: serde_json::Value,
) -> CliError {
    CliError::new(code, format!("{file}: {message}"), details)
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
    png_at("android_icon", &path, file, bounds)
}

/// The square PNG at `path`, within `bounds`, refused with `code` naming `name` (a file name or
/// an `art.*` key).
pub(super) fn png_at(
    code: &'static str,
    path: &Path,
    name: &str,
    bounds: (u32, u32),
) -> Result<Vec<u8>, CliError> {
    let refuse =
        |message: &str, details: serde_json::Value| refuse_as(code, name, message, details);
    if !path.is_file() {
        return Err(refuse("missing from the project", json!({"path":path})));
    }
    let bytes = read_bounded(path, MAX_BYTES)?;
    if bytes.len() < 24 || bytes[..8] != *b"\x89PNG\r\n\x1a\n" || bytes[12..16] != *b"IHDR" {
        return Err(refuse("not a PNG", json!({"path":path})));
    }
    let side = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    let (width, height) = (side(16), side(20));
    if width != height {
        return Err(refuse(
            "must be square",
            json!({"path":path,"width":width,"height":height}),
        ));
    }
    if !(bounds.0..=bounds.1).contains(&width) {
        return Err(refuse(
            &format!("must be {} to {} px", bounds.0, bounds.1),
            json!({"path":path,"width":width}),
        ));
    }
    Ok(bytes)
}

/// `#RRGGBB`.
pub(super) fn is_color(color: &str) -> bool {
    color.len() == 7 && color.starts_with('#') && color[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// `background.txt`: `#RRGGBB` and an optional final newline.
fn background(dir: &Path) -> Result<String, CliError> {
    let path = dir.join("background.txt");
    if !path.is_file() {
        return Err(refuse(
            "background.txt",
            "missing from the icon directory",
            json!({"path":path}),
        ));
    }
    let bytes = read_bounded(&path, MAX_BYTES)?;
    let text = String::from_utf8_lossy(&bytes);
    let color = text.strip_suffix('\n').unwrap_or(&text);
    if !is_color(color) {
        return Err(refuse(
            "background.txt",
            "must hold one color as #RRGGBB",
            json!({"path":path}),
        ));
    }
    Ok(color.to_owned())
}

/// Reads only the files `package` needs from `dir`: `icon.png` for the dev
/// route; `foreground.png`, `monochrome.png` and `background.txt` for aab and project.
pub(super) fn read(dir: &Path, package: PackageKind) -> Result<Icon, CliError> {
    if matches!(package, PackageKind::Aab | PackageKind::Project) {
        return Ok(Icon::Adaptive {
            foreground: png(dir, "foreground.png", LAYER)?,
            monochrome: Some(png(dir, "monochrome.png", LAYER)?),
            background: background(dir)?,
        });
    }
    png(dir, "icon.png", LEGACY)?;
    Ok(Icon::Legacy(dir.join("icon.png")))
}

const ADAPTIVE_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@color/ic_launcher_background" />
    <foreground android:drawable="@mipmap/ic_launcher_foreground" />
"#;
const MONOCHROME_LINE: &str =
    "    <monochrome android:drawable=\"@mipmap/ic_launcher_monochrome\" />\n";

impl Icon {
    /// The adaptive icon of `[art].android_adaptive`; `root` is the project and the paths are
    /// project-relative (checked inside the project by `Release::validate`).
    pub(super) fn from_art(root: &Path, art: &AndroidAdaptive) -> Result<Self, CliError> {
        let layer = |key: &str, relative: &str| {
            png_at(
                "android_icon",
                &root.join(relative),
                &format!("art.android_adaptive.{key}"),
                LAYER,
            )
        };
        if !is_color(&art.background) {
            return Err(refuse(
                "art.android_adaptive.background",
                "must hold one color as #RRGGBB",
                json!({"background":art.background}),
            ));
        }
        Ok(Self::Adaptive {
            foreground: layer("foreground", &art.foreground)?,
            monochrome: art
                .monochrome
                .as_deref()
                .map(|path| layer("monochrome", path))
                .transpose()?,
            background: art.background.clone(),
        })
    }

    /// Writes the adaptive icon under the `res` directory of a rendered project.
    /// The dev route's legacy icon is packaged by `package-android.py` instead.
    pub(super) fn write_adaptive(&self, res: &Path) -> Result<(), CliError> {
        let Self::Adaptive {
            foreground,
            monochrome,
            background,
        } = self
        else {
            return Ok(());
        };
        let xml = format!(
            "{ADAPTIVE_XML}{}</adaptive-icon>\n",
            if monochrome.is_some() {
                MONOCHROME_LINE
            } else {
                ""
            }
        );
        let mut files = vec![
            ("mipmap-anydpi-v26/ic_launcher.xml", xml.into_bytes()),
            (
                "mipmap-xxxhdpi/ic_launcher_foreground.png",
                foreground.clone(),
            ),
        ];
        if let Some(monochrome) = monochrome {
            files.push((
                "mipmap-xxxhdpi/ic_launcher_monochrome.png",
                monochrome.clone(),
            ));
        }
        files.push(
            (
                "values/ic_launcher_background.xml",
                format!(
                    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n    <color name=\"ic_launcher_background\">{background}</color>\n</resources>\n"
                )
                .into_bytes(),
            ),
        );
        for (relative, bytes) in files {
            let path = res.join(relative);
            let parent = path.parent().expect("icon files have a parent");
            fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
            atomic_write_new(&path, &bytes)?;
        }
        Ok(())
    }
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
        let error = |dir: &Path, package| match read(dir, package) {
            Err(e) => {
                assert_eq!(e.code, "android_icon");
                e.message
            }
            Ok(_) => panic!("accepted"),
        };
        let dev = |dir: &Path| error(dir, PackageKind::Dev);
        assert!(dev(dir.path()).contains("icon.png"));
        let file = dir.path().join("icon.png");
        std::fs::write(&file, b"GIF89a not a png at all.....").unwrap();
        assert!(dev(dir.path()).contains("not a PNG"));
        for (width, height, what) in [
            (192, 256, "square"),
            (191, 191, "192 to 1024"),
            (1025, 1025, "192 to 1024"),
        ] {
            std::fs::write(&file, header(width, height)).unwrap();
            let message = dev(dir.path());
            assert!(
                message.contains("icon.png") && message.contains(what),
                "{message}"
            );
        }
        std::fs::write(&file, header(192, 192)).unwrap();
        // The dev route reads icon.png alone.
        assert!(matches!(read(dir.path(), PackageKind::Dev), Ok(Icon::Legacy(p)) if p == file));
        let aab = |dir: &Path| error(dir, PackageKind::Aab);
        assert!(aab(dir.path()).contains("foreground.png"));
        let (foreground, monochrome) = (
            dir.path().join("foreground.png"),
            dir.path().join("monochrome.png"),
        );
        std::fs::write(&foreground, header(432, 432)).unwrap();
        assert!(aab(dir.path()).contains("monochrome.png"));
        std::fs::write(&monochrome, header(431, 431)).unwrap();
        assert!(aab(dir.path()).contains("432 to 1024"));
        std::fs::write(&monochrome, header(432, 432)).unwrap();
        assert!(aab(dir.path()).contains("background.txt"));
        for bad in ["#12345", "red", "#12345g\n", "1f1321", "#1f1321\n\n"] {
            std::fs::write(dir.path().join("background.txt"), bad).unwrap();
            assert!(aab(dir.path()).contains("#RRGGBB"), "{bad}");
        }
        for good in ["#1f1321", "#1F1321\n"] {
            std::fs::write(dir.path().join("background.txt"), good).unwrap();
            assert!(read(dir.path(), PackageKind::Aab).is_ok(), "{good}");
        }
    }

    /// `[art].android_adaptive` may leave the monochrome layer out; the XML then has no
    /// `<monochrome>` line and no monochrome PNG is written.
    #[test]
    fn adaptive_icon_without_monochrome_writes_no_monochrome() {
        let res = tempfile::tempdir().unwrap();
        let icon = Icon::Adaptive {
            foreground: header(432, 432),
            monochrome: None,
            background: "#1f1321".into(),
        };
        icon.write_adaptive(res.path()).unwrap();
        let xml =
            std::fs::read_to_string(res.path().join("mipmap-anydpi-v26/ic_launcher.xml")).unwrap();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/export/android/golden/ic_launcher.nomono.xml");
        if std::env::var_os("ENGINE_UPDATE_GOLDEN").is_some() {
            std::fs::write(&path, &xml).unwrap();
        }
        assert_eq!(
            xml.replace("\r\n", "\n"),
            std::fs::read_to_string(&path)
                .unwrap()
                .replace("\r\n", "\n")
        );
        assert!(!xml.contains("monochrome"));
        assert!(
            !res.path()
                .join("mipmap-xxxhdpi/ic_launcher_monochrome.png")
                .exists()
        );
    }

    /// A bad `[art]` master is refused by its key before any build.
    #[test]
    fn art_masters_are_refused_by_key() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("art")).unwrap();
        std::fs::write(root.path().join("art/fg.png"), header(300, 300)).unwrap();
        let art = |foreground: &str| AndroidAdaptive {
            foreground: foreground.into(),
            background: "#21140c".into(),
            monochrome: None,
        };
        let refused = Icon::from_art(root.path(), &art("art/fg.png"))
            .err()
            .unwrap();
        assert_eq!(refused.code, "android_icon");
        assert!(
            refused.message.contains("art.android_adaptive.foreground")
                && refused.message.contains("432 to 1024"),
            "{}",
            refused.message
        );
        std::fs::write(root.path().join("art/fg.png"), header(432, 432)).unwrap();
        assert!(Icon::from_art(root.path(), &art("art/fg.png")).is_ok());
        let mut bad_colour = art("art/fg.png");
        bad_colour.background = "red".into();
        assert!(
            Icon::from_art(root.path(), &bad_colour)
                .err()
                .unwrap()
                .message
                .contains("art.android_adaptive.background")
        );
    }

    #[test]
    fn adaptive_icon_writes_mipmaps_and_color() {
        let dir = tempfile::tempdir().unwrap();
        let (foreground, monochrome) = (header(432, 432), header(500, 500));
        std::fs::write(dir.path().join("foreground.png"), &foreground).unwrap();
        std::fs::write(dir.path().join("monochrome.png"), &monochrome).unwrap();
        std::fs::write(dir.path().join("background.txt"), "#1f1321\n").unwrap();
        let res = tempfile::tempdir().unwrap();
        read(dir.path(), PackageKind::Aab)
            .unwrap()
            .write_adaptive(res.path())
            .unwrap();
        let text = |relative: &str| std::fs::read_to_string(res.path().join(relative)).unwrap();
        assert_eq!(
            text("mipmap-anydpi-v26/ic_launcher.xml"),
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<adaptive-icon xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    <background android:drawable=\"@color/ic_launcher_background\" />\n    <foreground android:drawable=\"@mipmap/ic_launcher_foreground\" />\n    <monochrome android:drawable=\"@mipmap/ic_launcher_monochrome\" />\n</adaptive-icon>\n"
        );
        assert_eq!(
            text("values/ic_launcher_background.xml"),
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n    <color name=\"ic_launcher_background\">#1f1321</color>\n</resources>\n"
        );
        assert_eq!(
            std::fs::read(res.path().join("mipmap-xxxhdpi/ic_launcher_foreground.png")).unwrap(),
            foreground
        );
        assert_eq!(
            std::fs::read(res.path().join("mipmap-xxxhdpi/ic_launcher_monochrome.png")).unwrap(),
            monochrome
        );
    }
}
