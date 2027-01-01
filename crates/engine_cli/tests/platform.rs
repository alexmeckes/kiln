//! The doctor's `platform` stage and the Android export's bindings refusals. An
//! in-process application registers `engine.platform_manifest@1` as raw JSON; no game, compiler
//! or device is needed. Android and iOS assertions look at the `platform` stage only, because the
//! prerequisites stage reports a missing SDK of the machine the test runs on.
use engine_cli::{
    doctor::DoctorRequest,
    export::{DesktopBackend, ExportOptions, ExportTarget, PackageKind, ReleaseChannel},
    project::Project,
};
use engine_core::EngineBuilder;
use serde_json::{Value, json};
use std::{cell::RefCell, fs, path::Path};

thread_local! { static MANIFEST: RefCell<Option<Value>> = const { RefCell::new(None) }; }

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    if let Some(manifest) = MANIFEST.with(|m| m.borrow().clone()) {
        builder.register_extension("engine.platform_manifest@1", manifest, ())?;
    }
    Ok(builder)
}

/// Runs `body` on a fresh thread whose application registers `manifest` (or none), because an
/// application factory is installed once per thread.
fn with_manifest(manifest: Option<Value>, body: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        MANIFEST.with(|m| *m.borrow_mut() = manifest);
        engine_runtime::install_application(application).unwrap();
        body();
    })
    .join()
    .unwrap();
}

fn manifest(events: &[&str], verification: bool) -> Value {
    json!({
        "products":[{"key":"gems","kind":"consumable","max_quantity":9},
                    {"key":"remove_ads","kind":"non_consumable","max_quantity":1}],
        "placements":[{"key":"feast","format":"rewarded"},{"key":"bonus","format":"rewarded"}],
        "remote_config":[],"config_activation":"explicit","experiments":[],
        "analytics":events.iter().map(|name| json!({"name":name,"params":[
            {"name":"level","ty":"int"}]})).collect::<Vec<_>>(),
        "user_properties":[{"name":"player_tier","ty":{"enum":["a","b"]}}],
        "notification_channels":[],"urls":[],
        "purchases_require_verification":verification,"consent":{"gather_on_launch":true}
    })
}
fn plain_manifest() -> Value {
    manifest(&["level_start", "level_end", "shop_open"], false)
}
fn empty_manifest() -> Value {
    json!({
        "products":[],"placements":[],"remote_config":[],"config_activation":"explicit",
        "experiments":[],"analytics":[],"user_properties":[],"notification_channels":[],
        "urls":[],"purchases_require_verification":false,"consent":{"gather_on_launch":true}
    })
}

const TEST_UNIT: &str = "ca-app-pub-3940256099942544/1033173712";
/// Bindings that validate clean for the manifest above on Android and iOS.
fn good() -> Value {
    let units = |tag: &str| {
        json!({"dev":TEST_UNIT,"lab":TEST_UNIT,"panel":TEST_UNIT,
            "internal":format!("ca-app-pub-1111111111111111/{tag}1"),
            "store":format!("ca-app-pub-1111111111111111/{tag}2")})
    };
    json!({
        "products":{"gems":{"ios":"ios.gems","android":"gems"},
                    "remove_ads":{"ios":"ios.ads","android":"remove_ads"}},
        "placements":{"feast":{"ios":units("i"),"android":units("a")},
                      "bonus":{"ios":units("j"),"android":units("b")}},
        "att":{"usage":"Used to measure ads","markdown_usage":"**Used** to measure ads"},
        "analytics":{"provider":"firebase"}
    })
}

fn project(dir: &Path, bindings: Option<&Value>) -> Project {
    let project = Project::open(dir).unwrap();
    project.create_scene("main.scene.json", "empty").unwrap();
    if let Some(bindings) = bindings {
        fs::write(
            dir.join("platform.toml"),
            toml::to_string(bindings).unwrap(),
        )
        .unwrap();
    }
    project
}

fn doctor(project: &Project, target: ExportTarget) -> Value {
    project
        .doctor(DoctorRequest {
            target,
            ..DoctorRequest::default()
        })
        .unwrap()
}
/// `(code, severity, pointer)` of the `platform` stage's findings.
fn stage(report: &Value) -> Vec<(String, String, String)> {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["stage"] == "platform")
        .map(|f| {
            let text = |key: &str| f[key].as_str().unwrap().to_owned();
            (text("code"), text("severity"), text("pointer"))
        })
        .collect()
}
fn has(found: &[(String, String, String)], code: &str, pointer: &str) -> bool {
    found.iter().any(|(c, _, p)| c == code && p == pointer)
}

fn run(manifest: Value, bindings: Value, target: ExportTarget, check: fn(&Value)) {
    with_manifest(Some(manifest), move || {
        let dir = tempfile::tempdir().unwrap();
        let report = doctor(&project(dir.path(), Some(&bindings)), target);
        check(&report);
    });
}

#[test]
fn doctor_rejects_reserved_analytics_name() {
    let mut manifest = manifest(&["level_start", "session_start", "firebase_boot"], false);
    manifest["analytics"][0]["params"][0]["name"] = json!("google_level");
    manifest["user_properties"][0]["name"] = json!("user_id");
    run(manifest, good(), ExportTarget::Android, |report| {
        let found = stage(report);
        for pointer in [
            "/platform.toml/analytics/session_start",
            "/platform.toml/analytics/firebase_boot",
            "/platform.toml/analytics/level_start/google_level",
            "/platform.toml/user_properties/user_id",
        ] {
            assert!(
                has(&found, "platform_reserved_analytics_name", pointer),
                "{pointer}: {found:?}"
            );
        }
        assert_eq!(found.len(), 4, "{found:?}");
        assert_eq!(report["coverage"]["platform"], "blocked");
        assert_eq!(report["passed"], false);
    });
}

#[test]
fn doctor_rejects_real_unit_on_lab_and_panel() {
    let mut bindings = good();
    bindings["placements"]["feast"]["android"]["lab"] = json!("ca-app-pub-1111111111111111/9");
    bindings["placements"]["feast"]["android"]["panel"] = json!("ca-app-pub-2222222222222222/9");
    bindings["placements"]["bonus"]["android"]["lab"] = json!("");
    run(
        plain_manifest(),
        bindings,
        ExportTarget::Android,
        |report| {
            let found = stage(report);
            for slot in ["lab", "panel"] {
                let pointer = format!("/platform.toml/placements/feast/android/{slot}");
                assert!(
                    has(&found, "platform_real_unit_on_test_channel", &pointer),
                    "{found:?}"
                );
            }
            // An empty id is a malformed binding, not a live id.
            assert!(has(
                &found,
                "platform_binding_invalid",
                "/platform.toml/placements/bonus/android/lab"
            ));
            assert_eq!(found.len(), 3, "{found:?}");
        },
    );
}

#[test]
fn doctor_rejects_test_unit_on_store() {
    let mut bindings = good();
    bindings["placements"]["feast"]["android"]["store"] = json!(TEST_UNIT);
    bindings["placements"]["feast"]["android"]["internal"] = json!(TEST_UNIT);
    run(
        plain_manifest(),
        bindings,
        ExportTarget::Android,
        |report| {
            let found = stage(report);
            for slot in ["internal", "store"] {
                let pointer = format!("/platform.toml/placements/feast/android/{slot}");
                assert!(
                    has(&found, "platform_test_unit_on_live_channel", &pointer),
                    "{found:?}"
                );
            }
            assert_eq!(found.len(), 2, "{found:?}");
        },
    );
}

#[test]
fn doctor_warns_missing_att_markdown() {
    let mut bindings = good();
    bindings["att"] = json!({"usage":"Used to measure ads"});
    run(plain_manifest(), bindings, ExportTarget::Ios, |report| {
        let found = stage(report);
        assert_eq!(
            found,
            [(
                "platform_att_markdown_missing".to_owned(),
                "warning".to_owned(),
                "/platform.toml/att/markdown_usage".to_owned()
            )]
        );
        // A warning blocks neither the stage nor the report.
        assert_eq!(report["coverage"]["platform"], "passed");
    });
}

#[test]
fn doctor_warns_android_verification() {
    let manifest = manifest(&["level_start"], true);
    run(manifest, good(), ExportTarget::Android, |report| {
        let found = stage(report);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "platform_android_verification");
        assert_eq!(found[0].1, "warning");
        let finding = report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["stage"] == "platform")
            .unwrap();
        assert!(
            finding["message"]
                .as_str()
                .unwrap()
                .contains("licenceTesterPurchaseVerifies")
        );
        assert_eq!(report["coverage"]["platform"], "passed");
        assert_eq!(report["observations"]["platform"]["bindings"], "present");
        assert_eq!(
            report["observations"]["platform"]["manual_release_checks"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
    });
}

#[test]
fn doctor_reports_unmapped_product_per_target() {
    let mut bindings = good();
    bindings["products"]["gems"] = json!({"ios":"ios.gems"});
    // `passed` is not asserted: the manifest's products give `platform_service_unsupported`
    // on web and desktop by design.
    run(
        plain_manifest(),
        bindings,
        ExportTarget::Android,
        |report| {
            let found = stage(report);
            assert!(has(
                &found,
                "platform_unmapped_key",
                "/platform.toml/products/gems/android"
            ));
            assert_eq!(found.len(), 1, "{found:?}");
        },
    );
    let mut bindings = good();
    bindings["products"]["gems"] = json!({"ios":"ios.gems"});
    run(plain_manifest(), bindings, ExportTarget::Ios, |report| {
        assert!(
            !stage(report)
                .iter()
                .any(|(code, ..)| code == "platform_unmapped_key")
        );
    });
    let mut web = good();
    web["consent"] = json!({"sheet_text":"Consent","sheet_regime":"gdpr"});
    run(plain_manifest(), web, ExportTarget::Web, |report| {
        let found = stage(report);
        assert!(
            found
                .iter()
                .all(|(code, ..)| code == "platform_service_unsupported")
        );
        assert_eq!(found.len(), 2, "{found:?}");
    });
}

#[test]
fn doctor_warns_notifications_off_device() {
    let mut manifest = empty_manifest();
    manifest["notification_channels"] = json!([{"key":"reminders","importance":"default"}]);
    let bindings = json!({
        "notifications":{"channels":{"reminders":"Reminders"}},
        "consent":{"sheet_text":"Consent","sheet_regime":"gdpr"}
    });
    for target in [ExportTarget::Web, ExportTarget::Macos] {
        run(manifest.clone(), bindings.clone(), target, |report| {
            let found = stage(report);
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[0].0, "platform_service_unsupported");
            assert_eq!(found[0].1, "warning");
            assert!(found[0].2.ends_with("notification_channels"), "{found:?}");
            assert_eq!(report["coverage"]["platform"], "passed");
        });
    }
    run(manifest, bindings, ExportTarget::Android, |report| {
        assert_eq!(stage(report), []);
    });
}

#[test]
fn doctor_without_manifest_is_not_applicable() {
    with_manifest(None, || {
        let dir = tempfile::tempdir().unwrap();
        // Even a file that would not validate is not read when the game has no manifest.
        let report = doctor(
            &project(dir.path(), Some(&json!({"urls":{"x":"http://plain"}}))),
            ExportTarget::Android,
        );
        assert_eq!(report["coverage"]["platform"], "not_applicable");
        assert!(stage(&report).is_empty());
    });
}

#[test]
fn doctor_absent_bindings_follow_the_export() {
    with_manifest(Some(empty_manifest()), || {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path(), None);
        for target in [ExportTarget::Web, ExportTarget::Ios, ExportTarget::Android] {
            let report = doctor(&project, target);
            assert!(stage(&report).is_empty(), "{target:?}: {report}");
            assert_eq!(report["coverage"]["platform"], "passed");
            assert_eq!(report["observations"]["platform"]["bindings"], "absent");
        }
    });
    with_manifest(Some(plain_manifest()), || {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path(), None);
        let android = stage(&doctor(&project, ExportTarget::Android));
        assert!(has(
            &android,
            "platform_unmapped_key",
            "/platform.toml/products/gems/android"
        ));
        // iOS packages nothing without the file: the missing ATT string is not reported.
        let ios = stage(&doctor(&project, ExportTarget::Ios));
        assert!(has(
            &ios,
            "platform_unmapped_key",
            "/platform.toml/products/gems/ios"
        ));
        assert!(
            !ios.iter()
                .any(|(code, ..)| code == "platform_binding_invalid"),
            "{ios:?}"
        );
    });
}

#[test]
fn stale_build_leaves_platform_not_checked() {
    for stale in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("game")).unwrap();
        fs::create_dir_all(root.join("sdk/crates")).unwrap();
        fs::create_dir_all(root.join("sdk/web")).unwrap();
        fs::write(root.join("platform.toml"), "").unwrap();
        fs::write(root.join("engine.toml"), "format_version = 1\nname = \"Doctor fixture\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
        fs::write(root.join("main.scene.json"), "{}").unwrap();
        let project = Project::open(root).unwrap();
        if stale {
            fs::create_dir(root.join(".engine")).unwrap();
            fs::write(
                root.join(".engine/build-status.json"),
                json!({"status":"ready","profile":"dev","source_hash":"old","build_id":"old","native":"must-not-launch","web":"must-not-build"}).to_string(),
            )
            .unwrap();
        }
        let report = doctor(&project, ExportTarget::Web);
        assert_eq!(report["coverage"]["platform"], "not_checked");
        assert_eq!(report["coverage"]["scenes"], "not_checked");
        assert!(stage(&report).is_empty());
    }
}

/// An Android export that must be refused before anything is staged or compiled.
fn refused(bindings: Value, channel: ReleaseChannel) {
    with_manifest(Some(plain_manifest()), move || {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path(), Some(&bindings));
        let output = dir.path().join("exports/android");
        let error = project
            .export_with_options(
                "main.scene.json",
                &dir.path().join("web"),
                &output,
                ExportOptions {
                    target: ExportTarget::Android,
                    backend: Some(DesktopBackend::Native),
                    package: PackageKind::Project,
                    channel,
                    app_id: Some("com.example.platformtest".into()),
                    app_name: Some("Platform test".into()),
                    ..ExportOptions::default()
                },
            )
            .unwrap_err();
        assert_eq!(error.details["target"], "android");
        if ExportTarget::Android.validate_host().is_ok() {
            assert_eq!(error.code, "invalid_platform_bindings", "{error:?}");
            assert!(!error.details["issues"].as_array().unwrap().is_empty());
        } else {
            // A host that cannot build Android refuses before reading bindings.
            assert_eq!(error.code, "export_target_unavailable", "{error:?}");
        }
        assert!(!output.exists());
        // `stage` creates its directory beside the output; nothing may have been staged.
        assert!(!dir.path().join("exports").exists());
    });
}

#[test]
fn android_export_refuses_real_unit_on_lab() {
    let mut bindings = good();
    bindings["placements"]["feast"]["android"]["lab"] = json!("ca-app-pub-1111111111111111/9");
    refused(bindings, ReleaseChannel::Lab);
}

#[test]
fn android_export_refuses_test_unit_on_internal() {
    let mut bindings = good();
    bindings["placements"]["bonus"]["android"]["internal"] = json!(TEST_UNIT);
    refused(bindings, ReleaseChannel::Internal);
}

#[test]
fn android_export_refuses_first_party_provider() {
    let mut bindings = good();
    bindings["analytics"] =
        json!({"provider":"first_party","endpoint":"https://t.example.invalid/e"});
    refused(bindings, ReleaseChannel::Lab);
}
