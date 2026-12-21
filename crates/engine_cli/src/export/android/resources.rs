//! `[art].splash` and `[android].backup` of `release.toml` as resources of the rendered project
//! . The icon is `icon.rs`.
use super::{super::release_manifest, icon};
use crate::{CliError, store::atomic_write_new};
use serde_json::json;
use std::{fs, path::Path};

/// The splash image: square, 432 to 1152 px (Android 12 splash icon).
const SPLASH_IMAGE: (u32, u32) = (432, 1152);

/// The validated `[art].splash`.
pub(super) struct Splash {
    /// `#RRGGBB`.
    pub background: String,
    pub image: Option<Vec<u8>>,
}

impl Splash {
    /// Reads the image after `Release::validate` has checked that the path is inside `root`.
    pub(super) fn read(root: &Path, splash: &release_manifest::Splash) -> Result<Self, CliError> {
        if !icon::is_color(&splash.background) {
            return Err(CliError::new(
                "android_splash",
                "art.splash.background must hold one color as #RRGGBB",
                json!({"background":splash.background}),
            ));
        }
        let image = splash
            .image
            .as_deref()
            .map(|relative| {
                icon::png_at(
                    "android_splash",
                    &root.join(relative),
                    "art.splash.image",
                    SPLASH_IMAGE,
                )
            })
            .transpose()?;
        Ok(Self {
            background: splash.background.clone(),
            image,
        })
    }

    /// Writes the colour resource and, when set, `drawable-xxxhdpi/engine_splash.png`.
    pub(super) fn write(&self, res: &Path) -> Result<(), CliError> {
        let mut files = vec![(
            "values/engine_splash.xml",
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n    <color name=\"engine_splash_background\">{}</color>\n</resources>\n",
                self.background
            )
            .into_bytes(),
        )];
        if let Some(image) = &self.image {
            files.push(("drawable-xxxhdpi/engine_splash.png", image.clone()));
        }
        write_all(res, files)
    }
}

fn write_all(res: &Path, files: Vec<(&str, Vec<u8>)>) -> Result<(), CliError> {
    for (relative, bytes) in files {
        let path = res.join(relative);
        let parent = path.parent().expect("resource files have a parent");
        fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
        atomic_write_new(&path, &bytes)?;
    }
    Ok(())
}

/// The two backup resource files of `[android].backup`: one `<include>` per `include` entry and
/// one `<exclude>` per `exclude` entry (each a directory under `files/`), in the API 23 to 30
/// rules and in the API 31+ `cloud-backup` and `device-transfer` sections. Entries were checked
/// by `Release::validate`.
pub(super) fn backup_rules(backup: &release_manifest::Backup) -> [(&'static str, String); 2] {
    let entries = |indent: &str| {
        let line = |tag: &str, dir: &String| {
            format!("{indent}<{tag} domain=\"file\" path=\"{dir}/\" />\n")
        };
        let mut out = String::new();
        for dir in &backup.include {
            out.push_str(&line("include", dir));
        }
        for dir in &backup.exclude {
            out.push_str(&line("exclude", dir));
        }
        out
    };
    let header = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- Generated from release.toml [android].backup (REL-5). -->\n";
    [
        (
            "xml/engine_backup_rules.xml",
            format!(
                "{header}<full-backup-content>\n{}</full-backup-content>\n",
                entries("    ")
            ),
        ),
        (
            "xml/engine_data_extraction_rules.xml",
            format!(
                "{header}<data-extraction-rules>\n    <cloud-backup>\n{0}    </cloud-backup>\n    <device-transfer>\n{0}    </device-transfer>\n</data-extraction-rules>\n",
                entries("        ")
            ),
        ),
    ]
}

/// Replaces the template's two backup rule files in the rendered `res` directory.
pub(super) fn write_backup(res: &Path, backup: &release_manifest::Backup) -> Result<(), CliError> {
    for (relative, text) in backup_rules(backup) {
        let path = res.join(relative);
        fs::write(&path, text).map_err(|e| CliError::io(&path, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden(name: &str, actual: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/export/android/golden")
            .join(name);
        if std::env::var_os("ENGINE_UPDATE_GOLDEN").is_some() {
            fs::write(&path, actual).unwrap();
        }
        let expected = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .replace("\r\n", "\n");
        assert_eq!(
            actual.replace("\r\n", "\n"),
            expected,
            "{name} differs from its golden (ENGINE_UPDATE_GOLDEN=1 rewrites it)"
        );
    }

    #[test]
    fn backup_rules_follow_the_declared_directories() {
        let backup = release_manifest::Backup {
            include: vec!["saves".into()],
            exclude: vec!["content".into()],
        };
        let [
            (backup_name, backup_text),
            (extraction_name, extraction_text),
        ] = backup_rules(&backup);
        assert_eq!(backup_name, "xml/engine_backup_rules.xml");
        assert_eq!(extraction_name, "xml/engine_data_extraction_rules.xml");
        golden("backup_rules.xml", &backup_text);
        golden("data_extraction_rules.xml", &extraction_text);
    }
}
