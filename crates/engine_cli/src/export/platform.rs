//! `platform.toml`: the one loader shared by the browser ship export, the Android export and
//! the doctor's `platform` stage, the narrowing of the bindings an Android player carries, the
//! flat `platform.json` writer and the `${PLATFORM_ATT_*}` placeholder source.
//!
//! `platform.json` has one shape on every host: the [`Bindings`] fields plus `profile` and
//! `channel`, and nothing else (`engine_web`'s `parse_bindings` refuses any other key).
use super::{ReleaseChannel, modules::PlaceholderSource};
use crate::{CliError, project::confined_path, store::read_bounded};
use engine_platform_host::bindings::{
    AttBindings, BindingIssue, Bindings, Channel, PlacementBinding, PlatformUnits, ProductBinding,
    Profile, Severity, Target, TestDevices,
};
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, path::Path};

pub(crate) const SOURCE: &str = "platform.toml";
const MAX_BYTES: u64 = 256 * 1024;
const MANIFEST: &str = "/extensions/engine.platform_manifest@1";

pub(crate) fn invalid(message: impl Into<String>) -> CliError {
    CliError::new(
        "invalid_platform_bindings",
        message.into(),
        json!({"path":SOURCE}),
    )
}

/// The bytes of `ROOT/platform.toml`; `None` when the project has none.
pub(crate) fn read(root: &Path) -> Result<Option<Vec<u8>>, CliError> {
    match fs::symlink_metadata(root.join(SOURCE)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CliError::io(&root.join(SOURCE), e)),
        Ok(_) => read_bounded(&confined_path(root, SOURCE, false)?, MAX_BYTES).map(Some),
    }
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Bindings, CliError> {
    let source = std::str::from_utf8(bytes).map_err(|e| invalid(e.to_string()))?;
    toml::from_str(source).map_err(|e| invalid(e.message().to_owned()))
}

/// The parsed file and its bytes, or `None` for a project without one.
pub(crate) struct Loaded {
    pub bindings: Bindings,
    pub bytes: Vec<u8>,
}

pub(crate) fn load(root: &Path) -> Result<Option<Loaded>, CliError> {
    read(root)?
        .map(|bytes| {
            Ok(Loaded {
                bindings: parse(&bytes)?,
                bytes,
            })
        })
        .transpose()
}

/// The registered `engine.platform_manifest@1`, as the catalog holds it.
pub(crate) fn manifest(catalog: &Value) -> Option<&Value> {
    catalog.pointer(MANIFEST)
}

/// `Bindings::validate` against the manifest JSON of the catalog.
pub(crate) fn validate(
    bindings: &Bindings,
    manifest: &Value,
    target: Target,
) -> Result<Vec<BindingIssue>, CliError> {
    let manifest = serde_json::from_value(manifest.clone()).map_err(|e| invalid(e.to_string()))?;
    Ok(bindings.validate(&manifest, target))
}

pub(crate) fn errors(issues: Vec<BindingIssue>) -> Vec<BindingIssue> {
    issues
        .into_iter()
        .filter(|issue| issue.severity == Severity::Error)
        .collect()
}

pub(crate) fn channel_of(channel: ReleaseChannel) -> Channel {
    match channel {
        ReleaseChannel::Lab => Channel::Lab,
        ReleaseChannel::Panel => Channel::Panel,
        ReleaseChannel::Internal => Channel::Internal,
        ReleaseChannel::Store => Channel::Store,
    }
}

/// What an Android player of `profile` and `channel` carries: its own store ids and the one
/// ad unit per placement that `resolve_unit` picks, so a `lab` file holds no live id and no
/// other channel's test devices. The iOS keys stay out; `play_license_key` is Play's public key.
pub(crate) fn narrow(bindings: &Bindings, profile: Profile, channel: Channel) -> Bindings {
    let platform = Target::Android.platform();
    let mut narrowed = bindings.clone();
    narrowed.products = bindings
        .products
        .iter()
        .map(|(key, product)| {
            (
                key.clone(),
                ProductBinding {
                    ios: None,
                    android: product.android.clone(),
                    purchase_option_id: product.purchase_option_id.clone(),
                },
            )
        })
        .collect();
    narrowed.placements = bindings
        .placements
        .keys()
        .map(|key| {
            let unit = bindings.resolve_unit(key, platform, profile, channel);
            let mut units = PlatformUnits::default();
            let slot = match (profile, channel) {
                (Profile::Dev, _) => &mut units.dev,
                (Profile::Release, Channel::Lab) => &mut units.lab,
                (Profile::Release, Channel::Panel) => &mut units.panel,
                (Profile::Release, Channel::Internal) => &mut units.internal,
                (Profile::Release, Channel::Store) => &mut units.store,
            };
            *slot = unit;
            (
                key.clone(),
                PlacementBinding {
                    android: units,
                    ..PlacementBinding::default()
                },
            )
        })
        .collect();
    let devices = bindings.test_devices(channel).to_vec();
    narrowed.test_device_ids = TestDevices {
        internal: if channel == Channel::Internal {
            devices.clone()
        } else {
            Vec::new()
        },
        store: if channel == Channel::Store {
            devices
        } else {
            Vec::new()
        },
    };
    narrowed.att = AttBindings::default();
    narrowed.app_store_id = None;
    narrowed
}

/// The flat `platform.json`: the bindings plus the `profile` and `channel` of the build.
pub(crate) fn platform_json(
    bindings: &Bindings,
    profile: Profile,
    channel: Channel,
) -> Result<Vec<u8>, CliError> {
    let mut value = serde_json::to_value(bindings).map_err(crate::serialization_error)?;
    let object = value.as_object_mut().expect("Bindings serializes as a map");
    object.insert("profile".into(), json!(profile.name()));
    object.insert("channel".into(), json!(channel.name()));
    serde_json::to_vec_pretty(&value).map_err(crate::serialization_error)
}

/// `${PLATFORM_ATT_USAGE}` and `${PLATFORM_ATT_MARKDOWN_USAGE}` from `att.*`; the markdown text
/// falls back to the plain usage string. Nothing else resolves here.
pub(crate) struct BindingsPlaceholders<'a>(pub &'a AttBindings);

impl PlaceholderSource for BindingsPlaceholders<'_> {
    fn get(&self, _: &str, name: &str) -> Option<String> {
        let usage = self.0.usage.clone();
        match name {
            "PLATFORM_ATT_USAGE" => usage,
            "PLATFORM_ATT_MARKDOWN_USAGE" => self.0.markdown_usage.clone().or(usage),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{
        DesktopBackend, ExportOptions, ExportTarget, desktop_config,
        modules::{self, Environment},
        payload_index, prepare_native_content,
    };
    use engine_platform_host::bindings::{AnalyticsBindings, AnalyticsProvider};

    fn sample() -> Bindings {
        let mut bindings = Bindings::default();
        bindings.products.insert(
            "gems".into(),
            ProductBinding {
                ios: Some("com.example.ios.gems".into()),
                android: Some("gems_android".into()),
                purchase_option_id: Some("buy".into()),
            },
        );
        let units = |tag: &str| PlatformUnits {
            dev: Some("ca-app-pub-3940256099942544/dev".into()),
            lab: Some("ca-app-pub-3940256099942544/lab".into()),
            panel: Some("ca-app-pub-3940256099942544/panel".into()),
            internal: Some(format!("ca-app-pub-1/{tag}-internal")),
            store: Some(format!("ca-app-pub-1/{tag}-store")),
        };
        bindings.placements.insert(
            "feast".into(),
            PlacementBinding {
                ios: units("ios"),
                android: units("and"),
            },
        );
        bindings.test_device_ids = TestDevices {
            internal: vec!["I-1".into()],
            store: vec!["S-1".into()],
        };
        bindings.att = AttBindings {
            usage: Some("usage".into()),
            markdown_usage: Some("markdown".into()),
        };
        bindings.app_store_id = Some("123".into());
        bindings.play_license_key = Some("public-key".into());
        bindings.analytics = AnalyticsBindings {
            provider: AnalyticsProvider::Firebase,
            ..AnalyticsBindings::default()
        };
        bindings
    }

    #[test]
    fn narrow_lab_carries_no_live_ids() {
        let lab = narrow(&sample(), Profile::Release, Channel::Lab);
        let unit = &lab.placements["feast"].android;
        assert_eq!(unit.lab.as_deref(), Some("ca-app-pub-3940256099942544/lab"));
        assert!(unit.dev.is_none() && unit.internal.is_none() && unit.store.is_none());
        assert!(unit.panel.is_none());
        assert_eq!(lab.placements["feast"].ios, PlatformUnits::default());
        assert!(lab.test_device_ids.internal.is_empty() && lab.test_device_ids.store.is_empty());
        let text = String::from_utf8(platform_json(&lab, Profile::Release, Channel::Lab).unwrap())
            .unwrap();
        assert!(!text.contains("ca-app-pub-1/") && !text.contains("I-1") && !text.contains("S-1"));
        assert!(!text.contains("com.example.ios") && !text.contains("\"markdown\""));
        assert!(lab.app_store_id.is_none() && lab.att == AttBindings::default());
        assert_eq!(lab.products["gems"].ios, None);
        assert_eq!(
            lab.products["gems"].android.as_deref(),
            Some("gems_android")
        );
        assert_eq!(lab.play_license_key.as_deref(), Some("public-key"));

        let internal = narrow(&sample(), Profile::Release, Channel::Internal);
        let unit = &internal.placements["feast"].android;
        assert_eq!(unit.internal.as_deref(), Some("ca-app-pub-1/and-internal"));
        assert!(unit.store.is_none() && unit.lab.is_none());
        assert_eq!(internal.test_device_ids.internal, ["I-1"]);
        assert!(internal.test_device_ids.store.is_empty());
        let store = narrow(&sample(), Profile::Release, Channel::Store);
        assert_eq!(store.test_device_ids.store, ["S-1"]);
        assert!(store.test_device_ids.internal.is_empty());
    }

    #[test]
    fn platform_json_round_trips_as_the_web_reader() {
        // The rules of `engine_web::platform::parse_bindings`: take `profile` and `channel`,
        // deserialize the rest as `Bindings` with `deny_unknown_fields`.
        for channel in [Channel::Lab, Channel::Internal, Channel::Store] {
            let narrowed = narrow(&sample(), Profile::Release, channel);
            let bytes = platform_json(&narrowed, Profile::Release, channel).unwrap();
            let mut value: Value = serde_json::from_slice(&bytes).unwrap();
            let object = value.as_object_mut().unwrap();
            let profile: Profile =
                serde_json::from_value(object.remove("profile").unwrap()).unwrap();
            let read: Channel = serde_json::from_value(object.remove("channel").unwrap()).unwrap();
            let parsed: Bindings = serde_json::from_value(value).unwrap();
            assert_eq!((profile, read), (Profile::Release, channel));
            assert_eq!(parsed, narrowed);
        }
    }

    #[test]
    fn native_content_keeps_platform_json() {
        let dir = tempfile::tempdir().unwrap();
        let player = dir.path().join("player");
        fs::create_dir_all(player.join("assets")).unwrap();
        fs::write(player.join("scene.json"), b"{}").unwrap();
        fs::write(player.join("assets.index.json"), b"{}").unwrap();
        fs::write(player.join("index.html"), b"dropped").unwrap();
        let bytes = platform_json(&Bindings::default(), Profile::Release, Channel::Lab).unwrap();
        fs::write(player.join("platform.json"), &bytes).unwrap();
        let export = json!({"manifest":{"format_version":1,"entry_kind":"scene"}});
        prepare_native_content(&player, &export).unwrap();
        assert!(!player.join("index.html").exists());
        let payloads = payload_index(&player).unwrap();
        let row = payloads.iter().find(|p| p.path == "platform.json").unwrap();
        assert_eq!(row.sha256, crate::store::digest(&bytes));
        // `build_content` validates the same payload index on a native config.
        let project = crate::project::Project::open(dir.path()).unwrap();
        let mut config = desktop_config(
            &project,
            &ExportOptions {
                target: ExportTarget::Android,
                backend: Some(DesktopBackend::Native),
                app_id: Some("com.example.game".into()),
                app_name: Some("Game".into()),
                ..ExportOptions::default()
            },
        )
        .unwrap();
        config.payloads = payloads;
        config.validate().unwrap();
    }

    #[test]
    fn placeholder_source_resolves_att_usage() {
        let tree = tempfile::tempdir().unwrap();
        let module = tree.path().join("att.fixture");
        fs::create_dir_all(module.join("android")).unwrap();
        fs::write(
            module.join("module.toml"),
            "format = \"engine.module@1\"\nid = \"att.fixture\"\nversion = 1\nhosts = [\"android\"]\nchannels = [\"internal\"]\n",
        )
        .unwrap();
        fs::write(
            module.join("android/fragment.toml"),
            "manifest_application = ['<meta-data android:name=\"usage\" android:value=\"${PLATFORM_ATT_USAGE}\"/>', '<meta-data android:name=\"markdown\" android:value=\"${PLATFORM_ATT_MARKDOWN_USAGE}\"/>']\n",
        )
        .unwrap();
        let merge = |att: &AttBindings| {
            modules::merge(
                tree.path(),
                ReleaseChannel::Internal,
                &["att.fixture".into()],
                &[&BindingsPlaceholders(att), &Environment],
            )
        };
        let both = merge(&AttBindings {
            usage: Some("plain".into()),
            markdown_usage: Some("rich".into()),
        })
        .unwrap();
        assert!(
            both.manifest_application
                .iter()
                .any(|e| e.contains("\"plain\""))
        );
        assert!(
            both.manifest_application
                .iter()
                .any(|e| e.contains("\"rich\""))
        );
        let plain_only = merge(&AttBindings {
            usage: Some("plain".into()),
            markdown_usage: None,
        })
        .unwrap();
        assert_eq!(
            plain_only
                .manifest_application
                .iter()
                .filter(|e| e.contains("\"plain\""))
                .count(),
            2
        );
        assert_eq!(
            merge(&AttBindings::default()).unwrap_err().code,
            "placeholder_unresolved"
        );
        assert_eq!(
            BindingsPlaceholders(&AttBindings::default()).get("m", "OTHER"),
            None
        );
    }
}
