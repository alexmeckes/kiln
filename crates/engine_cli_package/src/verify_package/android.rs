//! Static checks of an Android template package (`export-manifest.json` with
//! `packaging: "gradle"`): identity, SDK levels, permissions, 16 KB alignment,
//! storage, signatures and payload hashes.
use super::{Check, zip};
use crate::{
    export::{ReleaseChannel, disclosures},
    store::digest,
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs::File,
    path::{Path, PathBuf},
    process::Command,
};

/// `scripts/check-16kb.py`: the static 16 KB rule, run through `python3` on the package's
/// libraries, so the verifier and the script cannot disagree.
const CHECK_16KB: &str = include_str!("../../../../scripts/check-16kb.py");
/// The compiled value of `android:appCategory="game"`: `ApplicationInfo.CATEGORY_GAME` is 0.
const CATEGORY_GAME: &str = "0";

/// The exported symbols of ABI v1 (rule W5): `hosts/abi/abi_symbols.txt`, the file `check_abi.py`
/// reads. Lines for another platform (`ios:`) do not apply.
const ABI_SYMBOLS: &str = include_str!("../../../../hosts/abi/abi_symbols.txt");
/// `hosts/abi/engine_host.h`, whose digest the export manifest records as `abi.header_sha256`.
pub const ABI_HEADER: &[u8] = include_bytes!("../../../../hosts/abi/engine_host.h");

struct Tools {
    nm: PathBuf,
    aapt2: PathBuf,
    apksigner: PathBuf,
    jarsigner: PathBuf,
    /// `bundletool` jar or executable, when one is found.
    bundletool: Option<PathBuf>,
    java: PathBuf,
}

/// `ENGINE_ANDROID_BUILD_TOOLS` or the highest installed build-tools with `aapt2`.
fn build_tools_dir() -> Result<PathBuf, String> {
    let root = crate::export::android::env::android_home()
        .ok_or_else(|| {
            "ANDROID_HOME is not set and no standard Android SDK installation was found".to_owned()
        })?
        .join("build-tools");
    if let Ok(name) = std::env::var("ENGINE_ANDROID_BUILD_TOOLS")
        && !name.is_empty()
    {
        return Ok(root.join(name));
    }
    let key = |name: &str| -> Vec<u64> { name.split('.').filter_map(|p| p.parse().ok()).collect() };
    let mut found: Vec<_> = std::fs::read_dir(&root)
        .map_err(|e| format!("{}: {e}", root.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("aapt2").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    found.sort_by_key(|name| key(name));
    found
        .pop()
        .map(|name| root.join(name))
        .ok_or_else(|| format!("no build-tools with aapt2 under {}", root.display()))
}

/// A tool of the NDK's LLVM toolchain (`ANDROID_NDK_HOME` or auto-discovered SDK NDK).
fn ndk_tool(name: &str) -> Result<PathBuf, String> {
    let host = if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else {
        "linux-x86_64"
    };
    Ok(crate::export::android::env::android_ndk_home()
        .ok_or_else(|| {
            "ANDROID_NDK_HOME is not set and no standard Android NDK installation was found"
                .to_owned()
        })?
        .join("toolchains/llvm/prebuilt")
        .join(host)
        .join("bin")
        .join(name))
}

/// The symbols a built Android library must define: every `engine_host_*` function and
/// `JNI_OnLoad`.
fn expected_abi_symbols() -> BTreeSet<String> {
    ABI_SYMBOLS
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| match line.split_once(':') {
            Some(("android", name)) => Some(name.to_string()),
            Some(_) => None,
            None => Some(line.to_string()),
        })
        .collect()
}

/// W5 on the output of `llvm-nm -D --defined-only`: the defined `engine_host_*` symbols and
/// `JNI_OnLoad` equal the ABI list, no more and no fewer.
fn check_abi_symbols(listing: &str) -> Result<String, String> {
    let defined: BTreeSet<String> = listing
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts.as_slice() {
                [.., kind, name]
                    if matches!(*kind, "T" | "t")
                        && (name.starts_with("engine_host_") || *name == "JNI_OnLoad") =>
                {
                    Some((*name).to_string())
                }
                _ => None,
            }
        })
        .collect();
    let expected = expected_abi_symbols();
    let missing: Vec<_> = expected.difference(&defined).collect();
    let extra: Vec<_> = defined.difference(&expected).collect();
    if missing.is_empty() && extra.is_empty() {
        Ok(format!(
            "exports exactly the {} ABI v1 symbols",
            expected.len()
        ))
    } else {
        Err(format!("missing {missing:?}, extra {extra:?}"))
    }
}

/// W5 on a built library, for the verifier and for export (`abi_symbols`).
pub fn library_abi_check(library: &Path) -> Result<String, String> {
    let nm = ndk_tool("llvm-nm")?;
    run(Command::new(nm).args(["-D", "--defined-only"]).arg(library))
        .and_then(|listing| check_abi_symbols(&listing))
}

fn tools() -> Result<Tools, String> {
    let build_tools = build_tools_dir()?;
    let java_home = crate::export::android::env::java_home().ok_or_else(|| {
        "JAVA_HOME is not set and no standard JDK 17+ installation was found".to_owned()
    })?;
    let bundletool = std::env::var_os("ENGINE_BUNDLETOOL")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("PATH").and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|p| p.join("bundletool"))
                    .find(|p| p.is_file())
            })
        });
    let tools = Tools {
        nm: ndk_tool("llvm-nm")?,
        aapt2: build_tools.join("aapt2"),
        apksigner: build_tools.join("apksigner"),
        jarsigner: java_home.join("bin/jarsigner"),
        java: java_home.join("bin/java"),
        bundletool,
    };
    for required in [&tools.nm, &tools.aapt2, &tools.apksigner, &tools.jarsigner] {
        if !required.is_file() {
            return Err(format!("missing tool {}", required.display()));
        }
    }
    Ok(tools)
}

/// Runs a tool; `Ok` is its stdout, `Err` its exit status and the end of stderr.
fn run(command: &mut Command) -> Result<String, String> {
    let output = command
        .output()
        .map_err(|e| format!("could not start: {e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let end: String = stderr
        .chars()
        .rev()
        .take(300)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Err(format!("exit {:?}: {}", output.status.code(), end.trim()))
}

fn file_digest(path: &Path) -> Result<String, String> {
    crate::store::file_digest(path).map_err(|e| format!("{}: {}", path.display(), e.message))
}

// ---- pure parsers over tool output (unit-tested on recorded outputs) ----

/// The value of `key='...'` on one `aapt2 dump badging` line.
fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(&format!("{key}='"))? + key.len() + 2;
    let end = line[start..].find('\'')?;
    Some(&line[start..start + end])
}

#[derive(Debug, PartialEq)]
struct Identity {
    package: String,
    version_code: String,
    version_name: String,
    min_sdk: String,
    target_sdk: String,
    debuggable: bool,
    permissions: Vec<String>,
}

fn parse_badging(text: &str) -> Option<Identity> {
    let line = |prefix: &str| text.lines().find(|l| l.starts_with(prefix));
    let package = line("package:")?;
    let sdk = |key: &str| {
        line(key)
            .and_then(|l| l.split('\'').nth(1))
            .unwrap_or_default()
            .to_string()
    };
    Some(Identity {
        package: quoted(package, "name")?.into(),
        version_code: quoted(package, "versionCode")?.into(),
        version_name: quoted(package, "versionName")?.into(),
        min_sdk: sdk("minSdkVersion:"),
        target_sdk: sdk("targetSdkVersion:"),
        debuggable: text.lines().any(|l| l.trim() == "application-debuggable"),
        permissions: text
            .lines()
            .filter(|l| l.starts_with("uses-permission"))
            .filter_map(|l| quoted(l, "name").map(String::from))
            .collect(),
    })
}

struct Expected<'a> {
    app_id: &'a str,
    /// The merged module permissions of the export manifest (`android.permissions`).
    permissions: Vec<String>,
    version_code: String,
    version_name: &'a str,
    min_sdk: String,
    target_sdk: String,
    /// The package is `android:debuggable`. Read from the manifest's `debuggable` key;
    /// without it, a lab package is debuggable.
    debuggable: bool,
    /// The lab channel: development diagnostics (`engine.dev_diagnostics`) are on.
    lab: bool,
}

fn check_identity(found: &Identity, expected: &Expected) -> Result<String, String> {
    let mut problems = Vec::new();
    let mut compare = |what: &str, found: &str, expected: &str| {
        if found != expected {
            problems.push(format!("{what} is '{found}', expected '{expected}'"));
        }
    };
    compare("package", &found.package, expected.app_id);
    compare("versionCode", &found.version_code, &expected.version_code);
    compare("versionName", &found.version_name, expected.version_name);
    compare("minSdkVersion", &found.min_sdk, &expected.min_sdk);
    compare("targetSdkVersion", &found.target_sdk, &expected.target_sdk);
    if found.debuggable != expected.debuggable {
        problems.push(format!(
            "application-debuggable is {}, expected {}",
            found.debuggable, expected.debuggable
        ));
    }
    let extra = outside_allowlist(found.permissions.iter().map(String::as_str), expected);
    if !extra.is_empty() {
        problems.push(format!("permissions outside the allowlist: {extra:?}"));
    }
    if problems.is_empty() {
        Ok(format!(
            "{} {} ({}) sdk {}..{}",
            found.package, found.version_name, found.version_code, found.min_sdk, found.target_sdk
        ))
    } else {
        Err(problems.join("; "))
    }
}

/// The permission rule of both identity checks: the merged module permissions plus the signature
/// permission androidx.core merges for non-exported receivers, which grants nothing to other apps.
fn outside_allowlist<'a>(
    found: impl Iterator<Item = &'a str>,
    expected: &Expected,
) -> Vec<&'a str> {
    let receiver = format!(
        "{}.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION",
        expected.app_id
    );
    found
        .filter(|name| *name != receiver && !expected.permissions.iter().any(|p| p == name))
        .collect()
}

/// `(tag, android:name)` of every `<uses-permission...>` element of `bundletool dump manifest`
/// output. The tag decides nothing: `uses-permission-sdk-23` is checked by name like the rest.
fn permission_elements(xml: &str) -> Vec<(&str, &str)> {
    xml.split('<')
        .skip(1)
        .filter(|element| element.starts_with("uses-permission"))
        .map(|element| {
            let element = element.split('>').next().unwrap_or_default();
            let tag = element
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or_default();
            (tag, xml_attr(element, "android:name").unwrap_or(""))
        })
        .collect()
}

/// `appCategory` of `aapt2 dump xmltree` output: the enum value 0 is `game`.
fn check_game_category(xmltree: &str) -> Result<String, String> {
    let line = xmltree
        .lines()
        .find(|l| l.contains(":appCategory("))
        .ok_or("appCategory is absent")?;
    let value = line.split(")=").nth(1).unwrap_or_default().trim();
    if value == CATEGORY_GAME || value.starts_with("0 ") || value.starts_with("\"game\"") {
        Ok("appCategory game".into())
    } else {
        Err(format!("appCategory is {value}, expected game"))
    }
}

/// A boolean attribute value of `aapt2 dump xmltree`: `true`, or the raw `(type 0x12)0xffffffff`.
fn xmltree_bool(value: &str) -> Option<bool> {
    match value.split(" (Raw").next().unwrap_or_default().trim() {
        "true" | "\"true\"" | "(type 0x12)0xffffffff" => Some(true),
        "false" | "\"false\"" | "(type 0x12)0x0" => Some(false),
        _ => None,
    }
}

/// U4 and D1 on `aapt2 dump xmltree` of a built APK: `enableOnBackInvokedCallback` is true on every
/// channel, and the `engine.dev_diagnostics` meta-data is true exactly on the lab channel.
fn check_manifest_flags(xmltree: &str, lab: bool) -> Result<String, String> {
    let attribute = |line: &str| line.split(")=").nth(1).and_then(xmltree_bool);
    let back = xmltree
        .lines()
        .find(|l| l.contains(":enableOnBackInvokedCallback("))
        .and_then(attribute);
    if back != Some(true) {
        return Err(format!(
            "android:enableOnBackInvokedCallback is {back:?}, expected true"
        ));
    }
    let mut lines = xmltree.lines();
    let mut diagnostics = None;
    while let Some(line) = lines.next() {
        if line.contains("\"engine.dev_diagnostics\"") {
            diagnostics = lines
                .by_ref()
                .take_while(|l| !l.trim_start().starts_with("E:"))
                .find(|l| l.contains(":value("))
                .and_then(attribute);
            break;
        }
    }
    if diagnostics != Some(lab) {
        return Err(format!(
            "engine.dev_diagnostics is {diagnostics:?}, expected {lab}"
        ));
    }
    Ok(format!("predictive back on, dev_diagnostics {lab}"))
}

/// An attribute of the manifest element `bundletool dump manifest` prints as XML.
fn xml_attr<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let start = xml.find(&format!("{name}=\""))? + name.len() + 2;
    xml[start..].split('"').next()
}

fn check_bundle_manifest(xml: &str, expected: &Expected) -> Result<String, String> {
    let mut problems = Vec::new();
    for (name, want) in [
        ("package", expected.app_id),
        ("android:versionCode", expected.version_code.as_str()),
        ("android:versionName", expected.version_name),
        ("android:minSdkVersion", expected.min_sdk.as_str()),
        ("android:targetSdkVersion", expected.target_sdk.as_str()),
    ] {
        let got = xml_attr(xml, name).unwrap_or("<absent>");
        if got != want {
            problems.push(format!("{name} is '{got}', expected '{want}'"));
        }
    }
    // bundletool prints the compiled enum as its integer; `ApplicationInfo.CATEGORY_GAME`
    // is 0. A source-form manifest keeps the name.
    let category = xml_attr(xml, "android:appCategory").unwrap_or("<absent>");
    if category != "game" && category != CATEGORY_GAME {
        problems.push(format!(
            "android:appCategory is '{category}', expected 'game' ({CATEGORY_GAME})"
        ));
    }
    if xml_attr(xml, "android:enableOnBackInvokedCallback") != Some("true") {
        problems.push("android:enableOnBackInvokedCallback is not true".to_string());
    }
    let diagnostics = xml
        .split('<')
        .find(|e| e.contains("\"engine.dev_diagnostics\""))
        .and_then(|e| xml_attr(e, "android:value"));
    let want = if expected.lab { "true" } else { "false" };
    if diagnostics != Some(want) {
        problems.push(format!(
            "engine.dev_diagnostics is {diagnostics:?}, expected {want}"
        ));
    }
    let debuggable = xml_attr(xml, "android:debuggable") == Some("true");
    if debuggable != expected.debuggable {
        problems.push(format!(
            "debuggable is {debuggable}, expected {}",
            expected.debuggable
        ));
    }
    let elements = permission_elements(xml);
    let extra = outside_allowlist(elements.iter().map(|(_, name)| *name), expected);
    if !extra.is_empty() {
        problems.push(format!("permissions outside the allowlist: {extra:?}"));
    }
    if problems.is_empty() {
        Ok("bundle manifest matches".into())
    } else {
        Err(problems.join("; "))
    }
}

// ---- archive checks ----

fn is_native_library(name: &str) -> bool {
    name.ends_with(".so") && name.split('/').any(|part| part == "lib")
}
fn is_asset(name: &str) -> bool {
    name.starts_with("assets/") || name.starts_with("base/assets/")
}

/// Bytes of an entry: stored ones are read directly, compressed ones through `unzip -p`.
fn entry_bytes(archive: &Path, file: &mut File, entry: &zip::Entry) -> Result<Vec<u8>, String> {
    if entry.method == 0 {
        return zip::read_stored(file, entry);
    }
    let output = Command::new("unzip")
        .arg("-p")
        .arg(archive)
        .arg(&entry.name)
        .output()
        .map_err(|e| format!("unzip: {e}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("unzip failed for {}", entry.name))
    }
}

/// `check-16kb.py --json` on `file`: `flag` is `--apk`, `--aab` or `--so`.
fn sixteen_kb_check(id: &str, flag: &str, file: &Path) -> Check {
    Check::from(
        id,
        (|| {
            let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
            let script = scratch.path().join("check-16kb.py");
            std::fs::write(&script, CHECK_16KB).map_err(|e| e.to_string())?;
            let output = Command::new("python3")
                .arg("-I")
                .arg(&script)
                .arg(flag)
                .arg(file)
                .arg("--json")
                .output()
                .map_err(|e| format!("python3: {e}"))?;
            let report: Value = serde_json::from_slice(&output.stdout)
                .map_err(|e| format!("check-16kb.py printed no report: {e}"))?;
            let libraries = report["libraries"].as_array().cloned().unwrap_or_default();
            if report["passed"] == true {
                return Ok(format!("{} native libraries aligned", libraries.len()));
            }
            Err(libraries
                .iter()
                .filter(|l| l["passed"] != true)
                .map(|l| format!("{}: {}", l["library"], l["problems"]))
                .collect::<Vec<_>>()
                .join("; "))
        })(),
    )
}

/// Native libraries and assets of an APK must be stored (zip method 0).
fn storage_check(id: &'static str, apk: &Path) -> Check {
    Check::from(
        id,
        (|| {
            let mut file = File::open(apk).map_err(|e| e.to_string())?;
            let entries = zip::entries(&mut file)?;
            let relevant: Vec<_> = entries
                .iter()
                .filter(|e| is_native_library(&e.name) || is_asset(&e.name))
                .collect();
            let compressed: Vec<_> = relevant
                .iter()
                .filter(|e| e.method != 0)
                .map(|e| e.name.as_str())
                .collect();
            if !relevant.iter().any(|e| is_native_library(&e.name)) {
                return Err("no native library".into());
            }
            if compressed.is_empty() {
                Ok(format!(
                    "{} native libraries and assets stored",
                    relevant.len()
                ))
            } else {
                let shown: Vec<_> = compressed.iter().take(5).collect();
                Err(format!(
                    "{} compressed entries, for example {shown:?}",
                    compressed.len()
                ))
            }
        })(),
    )
}

/// Runs bundletool on the package's bundle with the given arguments.
type RunBundletool<'a> = &'a dyn Fn(&[&str]) -> Result<String, String>;

/// `bundletool validate`, and on internal the bundle's identity from `bundletool
/// dump manifest`. Validation is optional on lab, whose identity the universal APK
/// proves. Internal has no APK, so a missing or unrunnable bundletool fails its
/// identity check instead of skipping it.
fn bundletool_checks(
    lab: bool,
    expected: &Expected,
    bundletool: Option<RunBundletool>,
) -> Vec<Check> {
    let Some(bundletool) = bundletool else {
        return vec![if lab {
            Check::pass(
                "bundletool",
                "skipped: bundletool not found (set ENGINE_BUNDLETOOL)",
            )
        } else {
            Check::fail(
                "bundle_manifest",
                "internal identity needs bundletool: set ENGINE_BUNDLETOOL to a runnable bundletool jar or executable",
            )
        }];
    };
    let mut checks = vec![Check::from(
        "bundletool_validate",
        bundletool(&["validate"]).map(|_| "bundletool validate passed".to_string()),
    )];
    if !lab {
        checks.push(Check::from(
            "bundle_manifest",
            bundletool(&["dump", "manifest"])
                .map_err(|e| {
                    format!(
                        "internal identity needs a runnable bundletool (ENGINE_BUNDLETOOL): {e}"
                    )
                })
                .and_then(|xml| check_bundle_manifest(&xml, expected)),
        ));
    }
    checks
}

/// `THIRD_PARTY_NOTICES` of a version 2 package: the file at the root, the copy in the APK's
/// (lab) or the bundle's (internal) assets, and the recorded hash all agree.
fn notices_check(package: &Path, manifest: &Value, apk: Option<&Path>, bundle: &Path) -> Check {
    Check::from(
        "notices",
        (|| {
            let recorded = manifest["notices"]["sha256"]
                .as_str()
                .ok_or("the manifest records no notices hash")?;
            if manifest["notices"]["path"] != "THIRD_PARTY_NOTICES" {
                return Err("notices.path is not THIRD_PARTY_NOTICES".to_string());
            }
            if file_digest(&package.join("THIRD_PARTY_NOTICES"))? != recorded {
                return Err("THIRD_PARTY_NOTICES differs from the recorded hash".into());
            }
            let (archive, entry_name) = match apk {
                Some(apk) => (apk, "assets/THIRD_PARTY_NOTICES"),
                None => (bundle, "base/assets/THIRD_PARTY_NOTICES"),
            };
            let mut file = File::open(archive).map_err(|e| e.to_string())?;
            let entry = zip::entries(&mut file)?
                .into_iter()
                .find(|e| e.name == entry_name)
                .ok_or_else(|| format!("{entry_name} is not in {}", archive.display()))?;
            if digest(&entry_bytes(archive, &mut file, &entry)?) != recorded {
                return Err(format!("{entry_name} differs from the recorded hash"));
            }
            Ok(format!("notices {} match", &recorded[..12]))
        })(),
    )
}

/// The merged disclosures against the game's declared file. Lab reports `not_applicable`; a
/// release channel needs the declared file to cover every merged data type.
fn disclosures_outcome(
    merged: &[u8],
    recorded: Option<&str>,
    declared: Option<&[u8]>,
    lab: bool,
) -> Result<String, String> {
    if recorded != Some(digest(merged).as_str()) {
        return Err("disclosures.json differs from the recorded hash".into());
    }
    if lab {
        return Ok("not_applicable on the lab channel".into());
    }
    let types = disclosures::read_merged(merged)?;
    match declared {
        Some(bytes) => {
            let declared = disclosures::parse(bytes).map_err(|e| e.message)?;
            disclosures::check(&types, &declared).map_err(|e| e.details.to_string())?;
            Ok(format!("declared file covers {} data types", types.len()))
        }
        None if types.is_empty() => Ok("no data types to declare".into()),
        None => Err("declared-disclosures.json is absent but modules collect data".into()),
    }
}

fn disclosures_check(package: &Path, manifest: &Value, lab: bool) -> Check {
    Check::from(
        "disclosures",
        (|| {
            let read = |name: &str| std::fs::read(package.join(name));
            let merged = read("disclosures.json").map_err(|e| format!("disclosures.json: {e}"))?;
            let declared = read("declared-disclosures.json").ok();
            disclosures_outcome(
                &merged,
                manifest["disclosures_sha256"].as_str(),
                declared.as_deref(),
                lab,
            )
        })(),
    )
}

fn string<'a>(manifest: &'a Value, key: &str) -> Option<&'a str> {
    manifest[key].as_str()
}

/// The rendered project of an `android_project` package against the manifest's identity and the
/// shell's U4/D1 contracts: the application id and version, predictive back on, the diagnostics
/// flag chosen per build type, both variants and the lab signing copy.
fn check_project_params(project: &Path, manifest: &Value) -> Result<String, String> {
    let read = |relative: &str| {
        std::fs::read_to_string(project.join(relative)).map_err(|e| format!("{relative}: {e}"))
    };
    let build = read("app/build.gradle")?;
    let android = read("app/src/main/AndroidManifest.xml")?;
    let mut problems = Vec::new();
    let mut need = |what: &str, found: bool| {
        if !found {
            problems.push(what.to_string());
        }
    };
    need(
        "applicationId",
        build.contains(&format!(
            "applicationId '{}'",
            string(manifest, "app_id").unwrap_or_default()
        )),
    );
    need(
        "versionCode",
        build.contains(&format!("versionCode {}", manifest["version"]["build"])),
    );
    need(
        "versionName",
        build.contains(&format!(
            "versionName '{}'",
            string(&manifest["version"], "marketing").unwrap_or_default()
        )),
    );
    need(
        "android:enableOnBackInvokedCallback=\"true\"",
        android.contains("android:enableOnBackInvokedCallback=\"true\""),
    );
    need(
        "the engineDevDiagnostics manifest placeholder",
        android.contains("${engineDevDiagnostics}")
            && build.contains("engineDevDiagnostics: 'true'")
            && build.contains("engineDevDiagnostics: 'false'"),
    );
    need("the lab and internal build types", {
        build.contains("lab {") && build.contains("internal {")
    });
    need("lab.keystore", project.join("lab.keystore").is_file());
    need("gradlew", project.join("gradlew").is_file());
    if problems.is_empty() {
        Ok("project matches the manifest and the shell contracts".into())
    } else {
        Err(format!("missing in the project: {}", problems.join(", ")))
    }
}

/// Static checks of a `--package project` export (`package_kind: "android_project"`): the project
/// stops before Gradle, so there is no archive; the native library, the notices and the project's
/// own files are checked.
fn verify_project(
    package: &Path,
    manifest: &Value,
    expect_channel: Option<ReleaseChannel>,
) -> Vec<Check> {
    let channel = string(manifest, "channel").unwrap_or_default();
    let mut checks = vec![Check::from(
        "manifest",
        if string(manifest, "packaging") == Some("gradle")
            && string(manifest, "package_kind") == Some("android_project")
            && manifest["format_version"] == 2
            && string(manifest, "project") == Some("project")
            && manifest["variants"] == serde_json::json!(["lab", "internal"])
        {
            Ok(format!("gradle project, channel {channel}"))
        } else {
            Err(format!(
                "need packaging gradle, format_version 2, kind android_project, project 'project' and variants lab, internal (found kind {}, project {}, variants {})",
                manifest["package_kind"], manifest["project"], manifest["variants"]
            ))
        },
    )];
    if let Some(expected) = expect_channel {
        checks.push(Check::from(
            "channel",
            if expected.name() == channel {
                Ok(format!("channel {channel}"))
            } else {
                Err(format!(
                    "channel is '{channel}', expected {}",
                    expected.name()
                ))
            },
        ));
    }
    if !checks[0].passed {
        return checks;
    }
    let library = package.join(string(manifest, "library").unwrap_or_default());
    let symbols = package.join("symbols/libengine_android.so");
    let recorded = &manifest["build"]["sha256"];
    let mismatched: Vec<_> = [("library", &library), ("symbols", &symbols)]
        .into_iter()
        .filter(|(_, path)| file_digest(path).ok().as_deref() != recorded.as_str())
        .map(|(name, _)| name)
        .collect();
    checks.push(Check::from(
        "payload_hashes",
        if mismatched.is_empty() {
            Ok("library and symbols hashes match".to_string())
        } else {
            Err(format!("missing or changed: {mismatched:?}"))
        },
    ));
    checks.push(Check::from(
        "notices",
        (|| {
            let recorded = manifest["notices"]["sha256"]
                .as_str()
                .ok_or("the manifest records no notices hash")?;
            for relative in [
                "THIRD_PARTY_NOTICES",
                "project/app/src/main/assets/THIRD_PARTY_NOTICES",
            ] {
                if file_digest(&package.join(relative))? != recorded {
                    return Err(format!("{relative} differs from the recorded hash"));
                }
            }
            Ok(format!("notices {} match", &recorded[..12]))
        })(),
    ));
    checks.push(disclosures_check(package, manifest, channel == "lab"));
    checks.push(Check::from("abi_symbols", library_abi_check(&library)));
    checks.push(sixteen_kb_check("library_alignment", "--so", &library));
    checks.push(Check::from(
        "project_params",
        check_project_params(&package.join("project"), manifest),
    ));
    checks
}

pub fn verify(
    package: &Path,
    manifest: &Value,
    expect_channel: Option<ReleaseChannel>,
) -> Vec<Check> {
    if string(manifest, "package_kind") == Some("android_project") {
        return verify_project(package, manifest, expect_channel);
    }
    let mut checks = Vec::new();
    let channel = string(manifest, "channel").unwrap_or_default();
    let lab = channel == "lab";
    let version = manifest["format_version"].as_u64().unwrap_or(1);
    // Version 2 (REL-4) names the lab package `android_apk`; version 1 keeps `android_player`.
    let kind_ok = matches!(
        (version, channel, string(manifest, "package_kind")),
        (1, "lab", Some("android_player"))
            | (2, "lab", Some("android_apk"))
            | (_, "internal" | "panel" | "store", Some("android_bundle"))
    );
    let certificate = string(manifest, "certificate_sha256")
        .is_some_and(|c| c.len() == 64 && c.bytes().all(|b| b.is_ascii_hexdigit()));
    checks.push(Check::from("manifest", if string(manifest, "packaging") == Some("gradle") && kind_ok && certificate {
        Ok(format!("gradle package, channel {channel}, kind {}", manifest["package_kind"]))
    } else {
        Err(format!(
            "need packaging gradle, channel lab with android_player (version 1) or android_apk (version 2) or internal, panel or store with android_bundle, and a certificate_sha256 (found packaging {}, channel '{channel}', kind {}, certificate {certificate})",
            manifest["packaging"], manifest["package_kind"]
        ))
    }));
    if let Some(expected) = expect_channel {
        checks.push(Check::from(
            "channel",
            if expected.name() == channel {
                Ok(format!("channel {channel}"))
            } else {
                Err(format!(
                    "channel is '{channel}', expected {}",
                    expected.name()
                ))
            },
        ));
    }
    if !checks[0].passed {
        return checks;
    }

    let bundle = package.join(string(manifest, "bundle").unwrap_or("game.aab"));
    let apk = lab.then(|| package.join(string(manifest, "apk").unwrap_or("game.apk")));
    let symbols = package.join("symbols/libengine_android.so");
    let mut hashes = vec![
        (
            "game.aab",
            bundle.as_path(),
            manifest["bundle_sha256"].as_str(),
        ),
        (
            "symbols",
            symbols.as_path(),
            manifest["build"]["sha256"].as_str(),
        ),
    ];
    if let Some(apk) = &apk {
        hashes.push(("game.apk", apk.as_path(), manifest["sha256"].as_str()));
    }
    let mismatched: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = hashes
            .iter()
            .map(|&(name, path, recorded)| {
                scope.spawn(move || (name, file_digest(path).ok().as_deref() != recorded))
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| {
                let (name, bad) = handle.join().unwrap_or(("payload", true));
                bad.then_some(name)
            })
            .collect()
    });
    checks.push(Check::from(
        "payload_hashes",
        if mismatched.is_empty() {
            Ok(format!("{} payload hashes match", hashes.len()))
        } else {
            Err(format!("missing or changed: {mismatched:?}"))
        },
    ));

    if version >= 2 {
        checks.push(notices_check(package, manifest, apk.as_deref(), &bundle));
        checks.push(disclosures_check(package, manifest, lab));
    }

    let tools = match tools() {
        Ok(tools) => tools,
        Err(problem) => {
            checks.push(Check::fail("tools", problem));
            return checks;
        }
    };
    checks.push(Check::from("abi_symbols", {
        let library = package.join("symbols/libengine_android.so");
        run(Command::new(&tools.nm)
            .args(["-D", "--defined-only"])
            .arg(&library))
        .and_then(|listing| check_abi_symbols(&listing))
    }));
    let expected = Expected {
        app_id: string(manifest, "app_id").unwrap_or_default(),
        permissions: manifest["android"]["permissions"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|p| p.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        version_code: manifest["version"]["build"].to_string(),
        version_name: string(&manifest["version"], "marketing").unwrap_or_default(),
        min_sdk: manifest["min_sdk"].to_string(),
        target_sdk: manifest["target_sdk"].to_string(),
        debuggable: manifest["debuggable"].as_bool().unwrap_or(lab),
        lab,
    };
    if let Some(apk) = &apk {
        checks.push(Check::from(
            "badging",
            run(Command::new(&tools.aapt2)
                .args(["dump", "badging"])
                .arg(apk))
            .and_then(|text| parse_badging(&text).ok_or("unreadable badging".to_string()))
            .and_then(|found| check_identity(&found, &expected)),
        ));
        let xmltree = run(Command::new(&tools.aapt2)
            .args(["dump", "xmltree", "--file", "AndroidManifest.xml"])
            .arg(apk));
        checks.push(Check::from(
            "app_category",
            xmltree
                .as_deref()
                .map_err(Clone::clone)
                .and_then(check_game_category),
        ));
        checks.push(storage_check("apk_storage", apk));
        checks.push(sixteen_kb_check("apk_alignment", "--apk", apk));
        checks.push(Check::from(
            "apk_manifest_flags",
            xmltree
                .as_deref()
                .map_err(Clone::clone)
                .and_then(|text| check_manifest_flags(text, expected.lab)),
        ));
        checks.push(Check::from(
            "apk_signature",
            run(Command::new(&tools.apksigner).arg("verify").arg(apk))
                .map(|_| "apksigner verified".to_string()),
        ));
    }
    checks.push(sixteen_kb_check("bundle_alignment", "--aab", &bundle));
    checks.push(Check::from(
        "bundle_signature",
        run(Command::new(&tools.jarsigner).arg("-verify").arg(&bundle)).and_then(|text| {
            if text.contains("jar verified") {
                Ok("jarsigner verified".to_string())
            } else {
                Err(text.trim().to_string())
            }
        }),
    ));
    let bundletool_command = |path: &Path| {
        if path.extension().is_some_and(|e| e == "jar") {
            let mut c = Command::new(&tools.java);
            c.arg("-jar").arg(path);
            c
        } else {
            Command::new(path)
        }
    };
    let run_bundletool = tools.bundletool.as_ref().map(|path| {
        let bundle = &bundle;
        move |args: &[&str]| {
            let mut command = bundletool_command(path);
            command
                .args(args)
                .arg(format!("--bundle={}", bundle.display()));
            run(&mut command)
        }
    });
    checks.extend(bundletool_checks(
        lab,
        &expected,
        run_bundletool.as_ref().map(|f| f as RunBundletool),
    ));
    if version >= 2 {
        checks.push(Check::from(
            "lab_feature",
            lab_feature_outcome(manifest, lab),
        ));
        let mut keytool = Command::new(tools.java.with_file_name("keytool"));
        keytool.args(["-printcert", "-jarfile"]).arg(&bundle);
        let mut printed = vec![("game.aab".to_string(), run(&mut keytool))];
        if let Some(apk) = &apk {
            let mut apksigner = Command::new(&tools.apksigner);
            apksigner.args(["verify", "--print-certs"]).arg(apk);
            printed.push(("game.apk".to_string(), run(&mut apksigner)));
        }
        checks.push(Check::from(
            "signing_kind",
            signing_kind_outcome(manifest, lab, &printed),
        ));
        checks.push(Check::from("symbols_full", symbols_outcome(&bundle)));
        checks.push(Check::from(
            "billing_major",
            billing_outcome(&package.join("project/app/build.gradle")),
        ));
        if let Some(path) = &tools.bundletool {
            checks.push(Check::from(
                "size_budget",
                size_budget(
                    &|args: &[&str]| run(bundletool_command(path).args(args)),
                    &bundle,
                ),
            ));
        }
    }
    checks
}
// ---- production checks (REL-5) ----

/// `toolchain.features` contains `lab` exactly when the channel is lab. A manifest with neither
/// `debuggable` nor `toolchain.features` was exported in earlier exports and passes `not_applicable`.
fn lab_feature_outcome(manifest: &Value, lab: bool) -> Result<String, String> {
    let Some(features) = manifest["toolchain"]["features"].as_array() else {
        return if manifest.get("debuggable").is_some() {
            Err("the manifest has `debuggable` but no toolchain.features".into())
        } else {
            Ok("not_applicable: exported before toolchain.features".into())
        };
    };
    let has_lab = features.iter().any(|f| f == "lab");
    if has_lab == lab {
        Ok(format!(
            "features {} on the {} channel",
            feature_list(features),
            if lab { "lab" } else { "release" }
        ))
    } else {
        Err(format!(
            "toolchain.features {} {} the lab feature, but the channel is {}",
            feature_list(features),
            if has_lab { "contains" } else { "lacks" },
            if lab { "lab" } else { "not lab" }
        ))
    }
}

fn feature_list(features: &[Value]) -> String {
    features
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(",")
}

/// The owner and the SHA-256 digest (lowercase hex) of the first certificate in `keytool
/// -printcert -jarfile` output (the AAB) or `apksigner verify --print-certs` output (the APK,
/// which carries only APK signature scheme v2 and later, so keytool cannot read it).
fn printed_certificate(text: &str) -> Option<(String, String)> {
    let owner = text.lines().find_map(|l| {
        let l = l.trim();
        l.strip_prefix("Owner:")
            .or_else(|| l.strip_prefix("Signer #1 certificate DN:"))
    })?;
    let digest = text.lines().find_map(|l| {
        let l = l.trim();
        l.strip_prefix("SHA256:")
            .or_else(|| l.strip_prefix("Signer #1 certificate SHA-256 digest:"))
    })?;
    let hex: String = digest.chars().filter(char::is_ascii_hexdigit).collect();
    (hex.len() == 64).then(|| (owner.trim().to_string(), hex.to_ascii_lowercase()))
}

/// Every file's certificate digest equals `signing.certificate_sha256`. Lab needs
/// `signing.kind` development (a game may install its own development key, so the owner is
/// recorded, not pinned); any other channel needs `upload` and an owner that is neither of the
/// engine's development identities. Only the digest and the owner are recorded, never a key.
fn signing_kind_outcome(
    manifest: &Value,
    lab: bool,
    printed: &[(String, Result<String, String>)],
) -> Result<String, String> {
    let kind = manifest["signing"]["kind"].as_str().unwrap_or_default();
    let want = if lab { "development" } else { "upload" };
    if kind != want {
        return Err(format!("signing.kind is '{kind}', expected '{want}'"));
    }
    let recorded = manifest["signing"]["certificate_sha256"]
        .as_str()
        .ok_or("the manifest records no signing.certificate_sha256")?
        .to_ascii_lowercase();
    let mut owners = Vec::new();
    for (file, text) in printed {
        let text = text
            .as_ref()
            .map_err(|e| format!("keytool on {file}: {e}"))?;
        let (owner, digest) = printed_certificate(text)
            .ok_or_else(|| format!("keytool printed no certificate for {file}"))?;
        if digest != recorded {
            return Err(format!(
                "{file} is signed with {digest}, the manifest records {recorded}"
            ));
        }
        if !lab && (owner.contains("CN=Engine Development") || owner.contains("CN=Android Debug")) {
            return Err(format!(
                "{file} is signed with a development identity ({owner})"
            ));
        }
        owners.push(owner);
    }
    owners.dedup();
    Ok(format!(
        "{kind} key {}, owner {}",
        &recorded[..12],
        owners.join("; ")
    ))
}

const DEBUG_SYMBOLS: &str = "BUNDLE-METADATA/com.android.tools.build.debugsymbols/arm64-v8a/";

/// The AAB carries the full native debug symbols AGP packs for Play.
fn symbols_outcome(bundle: &Path) -> Result<String, String> {
    let mut file = File::open(bundle).map_err(|e| e.to_string())?;
    let entries = zip::entries(&mut file)?;
    symbols_in(entries.iter().map(|e| e.name.as_str()))
}

fn symbols_in<'a>(mut names: impl Iterator<Item = &'a str>) -> Result<String, String> {
    names
        .find(|name| name.starts_with(DEBUG_SYMBOLS) && !name.ends_with('/'))
        .map(|name| format!("{name} present"))
        .ok_or_else(|| format!("no entry under {DEBUG_SYMBOLS}"))
}

/// The Play Billing Library major version declared in the rendered `build.gradle`: at least 8.
/// A game without billing passes `not_applicable`.
fn billing_major(build_gradle: &str) -> Result<String, String> {
    const COORDINATE: &str = "com.android.billingclient:billing";
    let Some(at) = build_gradle.find(COORDINATE) else {
        return Ok("not_applicable: no Play Billing dependency".into());
    };
    let version = build_gradle[at + COORDINATE.len()..]
        .trim_start_matches("-ktx")
        .strip_prefix(':')
        .and_then(|v| v.split(['\'', '"']).next())
        .ok_or("the Play Billing dependency names no version")?;
    let major: u32 = version
        .split('.')
        .next()
        .and_then(|m| m.parse().ok())
        .ok_or_else(|| format!("unreadable Play Billing version '{version}'"))?;
    if major >= 8 {
        Ok(format!("Play Billing {version}"))
    } else {
        Err(format!("Play Billing {version} is below major 8"))
    }
}

fn billing_outcome(build_gradle: &Path) -> Result<String, String> {
    match std::fs::read_to_string(build_gradle) {
        Ok(text) => billing_major(&text),
        Err(_) => Ok("not_applicable: the package keeps no project/".into()),
    }
}

/// Play's cap on the largest download of an Android game, in decimal bytes (device-lab: 100 MB).
const SIZE_BUDGET: u64 = 100_000_000;

/// The MAX column of `bundletool get-size total` CSV output (`MIN,MAX` then the values).
fn parse_max_size(csv: &str) -> Result<u64, String> {
    let mut lines = csv.lines().map(str::trim).filter(|l| !l.is_empty());
    let header: Vec<_> = lines
        .next()
        .ok_or("empty get-size output")?
        .split(',')
        .collect();
    let values: Vec<_> = lines
        .next()
        .ok_or("get-size printed no values")?
        .split(',')
        .collect();
    let at = header
        .iter()
        .position(|h| h.trim().eq_ignore_ascii_case("MAX"))
        .ok_or("get-size printed no MAX column")?;
    values
        .get(at)
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| format!("unreadable get-size output: {csv}"))
}

/// `build-apks` for every device, then `get-size total`: the largest download must not exceed
/// the budget. The number is recorded in the detail.
fn size_budget(
    bundletool: &dyn Fn(&[&str]) -> Result<String, String>,
    bundle: &Path,
) -> Result<String, String> {
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    let apks = scratch.path().join("size.apks");
    let (bundle_arg, output_arg, apks_arg) = (
        format!("--bundle={}", bundle.display()),
        format!("--output={}", apks.display()),
        format!("--apks={}", apks.display()),
    );
    bundletool(&["build-apks", &bundle_arg, &output_arg])?;
    let max = parse_max_size(&bundletool(&["get-size", "total", &apks_arg])?)?;
    if max <= SIZE_BUDGET {
        Ok(format!(
            "largest download {max} bytes, within {SIZE_BUDGET}"
        ))
    } else {
        Err(format!(
            "largest download {max} bytes exceeds {SIZE_BUDGET}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed from `aapt2 dump badging` of an exported APK (build-tools 36.1.0).
    const BADGING: &str = "package: name='com.engine.mobilefixture' versionCode='7' versionName='0.1.0' platformBuildVersionName='16' platformBuildVersionCode='36' compileSdkVersion='36' compileSdkVersionCodename='16'
minSdkVersion:'26'
targetSdkVersion:'36'
application-label:'Mobile Fixture'
application-debuggable
launchable-activity: name='engine.host.EngineActivity'  label='' icon=''
";
    const XMLTREE: &str = "      E: application (line=4)
        A: http://schemas.android.com/apk/res/android:appCategory(0x010104ed)=0
        A: http://schemas.android.com/apk/res/android:hasCode(0x0101000c)=true
";
    fn expected(debuggable: bool) -> Expected<'static> {
        Expected {
            app_id: "com.engine.mobilefixture",
            permissions: Vec::new(),
            version_code: "7".into(),
            version_name: "0.1.0",
            min_sdk: "26".into(),
            target_sdk: "36".into(),
            debuggable,
            lab: debuggable,
        }
    }

    #[test]
    fn badging_is_compared_with_the_manifest_and_the_empty_allowlist() {
        let found = parse_badging(BADGING).unwrap();
        assert!(check_identity(&found, &expected(true)).is_ok());
        let release = check_identity(&found, &expected(false)).unwrap_err();
        assert!(release.contains("application-debuggable"), "{release}");
        let with_permission =
            format!("{BADGING}uses-permission: name='android.permission.INTERNET'\n");
        let found = parse_badging(&with_permission).unwrap();
        assert!(
            check_identity(&found, &expected(true))
                .unwrap_err()
                .contains("INTERNET")
        );
        let wrong_target = BADGING.replace("targetSdkVersion:'36'", "targetSdkVersion:'35'");
        assert!(
            check_identity(&parse_badging(&wrong_target).unwrap(), &expected(true))
                .unwrap_err()
                .contains("targetSdkVersion")
        );
    }

    #[test]
    fn game_category_is_read_from_the_manifest_tree() {
        assert!(check_game_category(XMLTREE).is_ok());
        assert!(check_game_category(&XMLTREE.replace(")=0", ")=1")).is_err());
        assert!(check_game_category("nothing").is_err());
    }

    /// Trimmed from `aapt2 dump xmltree` of an exported APK.
    const FLAGS: &str = "      E: application (line=4)
        A: http://schemas.android.com/apk/res/android:enableOnBackInvokedCallback(0x01010618)=true
        E: meta-data (line=18)
          A: http://schemas.android.com/apk/res/android:name(0x01010003)=\"engine.dev_diagnostics\" (Raw: \"engine.dev_diagnostics\")
          A: http://schemas.android.com/apk/res/android:value(0x01010024)=true
        E: activity (line=30)
          A: http://schemas.android.com/apk/res/android:name(0x01010003)=\"engine.host.EngineActivity\"
";

    #[test]
    fn predictive_back_and_diagnostics_flags_are_read_from_the_manifest_tree() {
        assert!(check_manifest_flags(FLAGS, true).is_ok());
        // Lab only: an internal package with diagnostics on, or a lab one with them off, fails.
        assert!(check_manifest_flags(FLAGS, false).is_err());
        let off = FLAGS.replace(
            ")=true\n        E: activity",
            ")=false\n        E: activity",
        );
        assert!(check_manifest_flags(&off, false).is_ok());
        assert!(check_manifest_flags(&off, true).is_err());
        let no_back = FLAGS.replace("enableOnBackInvokedCallback", "other");
        assert!(
            check_manifest_flags(&no_back, true)
                .unwrap_err()
                .contains("enableOnBackInvokedCallback")
        );
        assert_eq!(xmltree_bool("(type 0x12)0xffffffff"), Some(true));
    }

    #[test]
    fn bundle_manifest_attributes_are_checked() {
        let xml = r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/><application android:appCategory="game" android:enableOnBackInvokedCallback="true" android:hasCode="true"><meta-data android:name="engine.dev_diagnostics" android:value="false"/></application></manifest>"#;
        assert!(check_bundle_manifest(xml, &expected(false)).is_ok());
        assert!(check_bundle_manifest(xml, &expected(true)).is_err());
        assert!(check_bundle_manifest(&xml.replace("game", "audio"), &expected(false)).is_err());
    }

    #[test]
    fn bundle_manifest_accepts_the_compiled_game_category() {
        // `bundletool dump manifest` on a built AAB prints `appCategory` as the enum integer (EI-625).
        let xml = r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/><application android:appCategory="0" android:enableOnBackInvokedCallback="true" android:hasCode="true"><meta-data android:name="engine.dev_diagnostics" android:value="false"/></application></manifest>"#;
        assert!(check_bundle_manifest(xml, &expected(false)).is_ok());
        // CATEGORY_AUDIO is 1; other categories and an absent attribute still fail.
        let audio = check_bundle_manifest(
            &xml.replace("Category=\"0\"", "Category=\"1\""),
            &expected(false),
        );
        assert!(audio.unwrap_err().contains("appCategory is '1'"));
        assert!(
            check_bundle_manifest(
                &xml.replace(" android:appCategory=\"0\"", ""),
                &expected(false)
            )
            .is_err()
        );
    }

    #[test]
    fn internal_identity_fails_without_a_runnable_bundletool() {
        let absent = bundletool_checks(false, &expected(false), None);
        assert!(
            absent.len() == 1 && !absent[0].passed && absent[0].id == "bundle_manifest",
            "{absent:?}"
        );
        assert!(absent[0].detail.contains("ENGINE_BUNDLETOOL"));
        let broken = |_: &[&str]| -> Result<String, String> {
            Err("exit Some(1): no main manifest attribute".into())
        };
        let unrunnable = bundletool_checks(false, &expected(false), Some(&broken));
        assert!(unrunnable.iter().all(|c| !c.passed), "{unrunnable:?}");
        let identity = unrunnable
            .iter()
            .find(|c| c.id == "bundle_manifest")
            .unwrap();
        assert!(identity.detail.contains("ENGINE_BUNDLETOOL"));
        // Lab proves identity through its universal APK; only validation is skipped.
        assert!(bundletool_checks(true, &expected(true), None)[0].passed);
        let xml = r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/><application android:appCategory="game" android:enableOnBackInvokedCallback="true"><meta-data android:name="engine.dev_diagnostics" android:value="false"/></application></manifest>"#;
        let working = |args: &[&str]| -> Result<String, String> {
            Ok(if args == ["dump", "manifest"] {
                xml.into()
            } else {
                String::new()
            })
        };
        let checked = bundletool_checks(false, &expected(false), Some(&working));
        assert!(
            checked.iter().all(|c| c.passed) && checked.len() == 2,
            "{checked:?}"
        );
    }

    const NM: &str = "0000000000a1b2c0 T JNI_OnLoad
0000000000a1b300 T engine_host_abi_version
0000000000a1b310 T engine_host_attach_surface
0000000000a1b320 T engine_host_audio
0000000000a1b330 T engine_host_back
0000000000a1b340 T engine_host_clock_changed
0000000000a1b350 T engine_host_destroy
0000000000a1b360 T engine_host_detach_surface
0000000000a1b370 T engine_host_environment
0000000000a1b380 T engine_host_frame
0000000000a1b390 T engine_host_insets
0000000000a1b3a0 T engine_host_lab_event
0000000000a1b3b0 T engine_host_last_error
0000000000a1b3c0 T engine_host_lifecycle
0000000000a1b3d0 T engine_host_memory_warning
0000000000a1b3e0 T engine_host_poll
0000000000a1b3f0 T engine_host_prepare
0000000000a1b400 T engine_host_recover
0000000000a1b410 T engine_host_resize
0000000000a1b420 T engine_host_service_event
0000000000a1b430 T engine_host_touch
0000000000a1b440 T android_main
0000000000a1b450 U engine_host_unrelated_import
";

    #[test]
    fn abi_symbols_must_match_the_list_exactly() {
        let found = check_abi_symbols(NM).unwrap();
        assert!(found.contains("21 ABI v1"), "{found}");
        // JNI_OnLoad is part of the Android list; a library without it fails.
        let without_jni = NM.replace("T JNI_OnLoad", "U JNI_OnLoad");
        assert!(
            check_abi_symbols(&without_jni)
                .unwrap_err()
                .contains("JNI_OnLoad")
        );
        let missing = NM.replace("engine_host_poll", "engine_host_polled");
        let problem = check_abi_symbols(&missing).unwrap_err();
        assert!(problem.contains("engine_host_poll\"") && problem.contains("engine_host_polled"));
    }

    #[test]
    fn androidx_receiver_permission_is_the_only_extra_permission() {
        let mut found = parse_badging(BADGING).unwrap();
        found.permissions =
            vec!["com.engine.mobilefixture.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION".into()];
        assert!(check_identity(&found, &expected(true)).is_ok());
        found.permissions.push("android.permission.INTERNET".into());
        assert!(
            check_identity(&found, &expected(true))
                .unwrap_err()
                .contains("INTERNET")
        );
    }

    /// The bundle manifest applies the same name-based rule as the APK badging.
    #[test]
    fn bundle_manifest_permissions_are_checked_by_name() {
        let with = |permissions: &str| {
            format!(
                r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/>{permissions}<application android:appCategory="0" android:enableOnBackInvokedCallback="true"><meta-data android:name="engine.dev_diagnostics" android:value="false"/></application></manifest>"#
            )
        };
        let androidx = r#"<uses-permission android:name="com.engine.mobilefixture.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION"/>"#;
        assert!(check_bundle_manifest(&with(androidx), &expected(false)).is_ok());
        let internet = r#"<uses-permission android:name="android.permission.INTERNET"/>"#;
        let problem =
            check_bundle_manifest(&with(&format!("{androidx}{internet}")), &expected(false))
                .unwrap_err();
        assert!(problem.contains("INTERNET"), "{problem}");
        // The sdk-23 variant is checked by name too, and a merged module permission passes.
        let sdk23 = r#"<uses-permission-sdk-23 android:name="android.permission.CAMERA"/>"#;
        assert!(
            check_bundle_manifest(&with(sdk23), &expected(false))
                .unwrap_err()
                .contains("CAMERA")
        );
        let mut allowed = expected(false);
        allowed.permissions = vec![
            "android.permission.INTERNET".into(),
            "android.permission.CAMERA".into(),
        ];
        assert!(
            check_bundle_manifest(&with(&format!("{androidx}{internet}{sdk23}")), &allowed).is_ok()
        );
        assert_eq!(
            permission_elements(&with(sdk23)),
            [("uses-permission-sdk-23", "android.permission.CAMERA")]
        );
    }

    #[test]
    fn disclosures_are_not_applicable_on_lab_and_must_be_declared_on_release_channels() {
        let merged = br#"{"format":"engine.disclosures@1","host":"android","data_types":[{"type":"device_id","purpose":["analytics"],"linked":false,"tracking":"none"}]}"#;
        let recorded = digest(merged);
        let declared = br#"{"format":"engine.declared-disclosures@1","date":"d","data_types":[{"type":"device_id","purpose":["analytics"],"linked":false,"tracking":"none"}],"ads":false,"account_deletion":false}"#;
        assert!(disclosures_outcome(merged, Some(&recorded), None, true).is_ok());
        assert!(disclosures_outcome(merged, Some(&recorded), Some(declared), false).is_ok());
        assert!(disclosures_outcome(merged, Some(&recorded), None, false).is_err());
        let empty = br#"{"format":"engine.disclosures@1","host":"android","data_types":[]}"#;
        assert!(disclosures_outcome(empty, Some(&digest(empty)), None, false).is_ok());
        let none_declared = br#"{"format":"engine.declared-disclosures@1","date":"d","data_types":[],"ads":false,"account_deletion":false}"#;
        assert!(disclosures_outcome(merged, Some(&recorded), Some(none_declared), false).is_err());
        assert!(disclosures_outcome(merged, Some("0"), Some(declared), false).is_err());
    }

    #[test]
    fn a_bundle_manifest_needs_predictive_back() {
        let xml = r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/><application android:appCategory="0"><meta-data android:name="engine.dev_diagnostics" android:value="false"/></application></manifest>"#;
        let problem = check_bundle_manifest(xml, &expected(false)).unwrap_err();
        assert!(problem.contains("enableOnBackInvokedCallback"), "{problem}");
    }

    #[test]
    fn project_params_follow_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("app/src/main")).unwrap();
        for file in ["gradlew", "lab.keystore"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        std::fs::write(
            root.join("app/build.gradle"),
            "applicationId 'com.engine.mobilefixture'\nversionCode 7\nversionName '0.1.0'\nlab {\n manifestPlaceholders = [engineDevDiagnostics: 'true']\n}\ninternal {\n manifestPlaceholders = [engineDevDiagnostics: 'false']\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("app/src/main/AndroidManifest.xml"),
            r#"<application android:enableOnBackInvokedCallback="true"><meta-data android:value="${engineDevDiagnostics}"/>"#,
        )
        .unwrap();
        let manifest = serde_json::json!({"app_id":"com.engine.mobilefixture","version":{"build":7,"marketing":"0.1.0"}});
        assert!(check_project_params(root, &manifest).is_ok());
        let other = serde_json::json!({"app_id":"com.engine.other","version":{"build":7,"marketing":"0.1.0"}});
        assert!(
            check_project_params(root, &other)
                .unwrap_err()
                .contains("applicationId")
        );
    }

    #[test]
    fn debuggable_and_lab_are_separate_facts() {
        // A `--no-debuggable` lab package: diagnostics on (lab), `android:debuggable` off.
        let mut nodebug = expected(true);
        nodebug.debuggable = false;
        let xml = r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/><application android:appCategory="0" android:enableOnBackInvokedCallback="true"><meta-data android:name="engine.dev_diagnostics" android:value="true"/></application></manifest>"#;
        assert!(check_bundle_manifest(xml, &nodebug).is_ok());
        assert!(check_bundle_manifest(xml, &expected(false)).is_err());
        assert!(check_manifest_flags(FLAGS, nodebug.lab).is_ok());
        let release_badging = BADGING.replace("application-debuggable\n", "");
        assert!(check_identity(&parse_badging(&release_badging).unwrap(), &nodebug).is_ok());
        assert!(check_identity(&parse_badging(BADGING).unwrap(), &nodebug).is_err());
    }

    #[test]
    fn lab_feature_follows_the_channel_and_old_manifests_are_not_applicable() {
        let manifest = |features: serde_json::Value| serde_json::json!({"debuggable":false,"toolchain":{"features":features}});
        assert!(lab_feature_outcome(&manifest(serde_json::json!(["mobile", "lab"])), true).is_ok());
        assert!(lab_feature_outcome(&manifest(serde_json::json!(["mobile"])), false).is_ok());
        assert!(lab_feature_outcome(&manifest(serde_json::json!(["mobile"])), true).is_err());
        assert!(
            lab_feature_outcome(&manifest(serde_json::json!(["mobile", "lab"])), false).is_err()
        );
        // `debuggable` without `toolchain.features` fails; neither key is a pre-REL-5 manifest.
        let half = serde_json::json!({"debuggable":true,"toolchain":{}});
        assert!(lab_feature_outcome(&half, true).is_err());
        let old = serde_json::json!({"toolchain":{}});
        assert!(
            lab_feature_outcome(&old, false)
                .unwrap()
                .contains("not_applicable")
        );
    }

    const DIGEST: &str = "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99";
    fn printed(owner: &str, digest: &str) -> Result<String, String> {
        Ok(format!(
            "Signer #1:\n\nCertificate #1:\nOwner: {owner}\nIssuer: {owner}\nCertificate fingerprints:\n\t SHA1: 00\n\t SHA256: {digest}\n"
        ))
    }

    #[test]
    fn apksigner_output_is_read_like_keytool_output() {
        let text = "Signer #1 certificate DN: CN=Engine Development, O=Development, C=US\nSigner #1 certificate SHA-256 digest: ab1ebbd3efd41a005f668077efed0f4a32bebfd97c1d202bf17db0f678214119\nSigner #1 certificate SHA-1 digest: c99a51fcae74cb23b63a88baceaca84f1ff41341\n";
        let (owner, digest) = printed_certificate(text).unwrap();
        assert!(owner.starts_with("CN=Engine Development"));
        assert_eq!(digest.len(), 64);
        assert!(printed_certificate("Not a signed jar file").is_none());
    }

    #[test]
    fn signing_kind_reads_the_printed_certificate() {
        let lowered = DIGEST.replace(':', "").to_ascii_lowercase();
        let manifest =
            |kind: &str| serde_json::json!({"signing":{"kind":kind,"certificate_sha256":lowered}});
        let files = |owner: &str, digest: &str| {
            vec![
                ("game.aab".to_string(), printed(owner, digest)),
                ("game.apk".to_string(), printed(owner, digest)),
            ]
        };
        // A game's own development key passes on lab; an upload key passes elsewhere.
        assert!(
            signing_kind_outcome(
                &manifest("development"),
                true,
                &files("CN=My Game Dev", DIGEST)
            )
            .is_ok()
        );
        assert!(
            signing_kind_outcome(&manifest("upload"), false, &files("CN=Upload", DIGEST)).is_ok()
        );
        // The engine's development identity on a release channel fails, and so does the wrong kind.
        for owner in [
            "CN=Engine Development, O=Development, C=US",
            "CN=Android Debug, O=Android",
        ] {
            assert!(
                signing_kind_outcome(&manifest("upload"), false, &files(owner, DIGEST)).is_err()
            );
        }
        assert!(
            signing_kind_outcome(&manifest("development"), false, &files("CN=Upload", DIGEST))
                .is_err()
        );
        // A file signed with another certificate than the manifest records fails.
        let other = DIGEST.replace("AA:BB", "11:22");
        let mixed = vec![
            ("game.aab".to_string(), printed("CN=Upload", DIGEST)),
            ("game.apk".to_string(), printed("CN=Upload", &other)),
        ];
        let problem = signing_kind_outcome(&manifest("upload"), false, &mixed).unwrap_err();
        assert!(problem.contains("game.apk"), "{problem}");
    }

    #[test]
    fn symbols_billing_and_size_checks() {
        let listing = [
            "base/lib/arm64-v8a/libengine_android.so",
            "BUNDLE-METADATA/com.android.tools.build.debugsymbols/arm64-v8a/libengine_android.so.sym",
        ];
        assert!(symbols_in(listing.into_iter()).is_ok());
        assert!(symbols_in(listing[..1].iter().copied()).is_err());
        let gradle = |v: &str| {
            format!(
                "dependencies {{\n    implementation 'com.android.billingclient:billing:{v}'\n}}\n"
            )
        };
        assert!(
            billing_major(&gradle("7.1.1"))
                .unwrap_err()
                .contains("below major 8")
        );
        assert!(billing_major(&gradle("8.0.0")).is_ok());
        assert!(
            billing_major("implementation 'androidx.core:core:1.0'")
                .unwrap()
                .contains("not_applicable")
        );
        assert_eq!(
            parse_max_size("MIN,MAX\n41000000,42000000\n"),
            Ok(42_000_000)
        );
        assert!(parse_max_size("nothing").is_err());
        let sized = |max: u64| {
            move |args: &[&str]| -> Result<String, String> {
                Ok(if args[0] == "get-size" {
                    format!("MIN,MAX\n1,{max}\n")
                } else {
                    String::new()
                })
            }
        };
        assert!(
            size_budget(&sized(99_999_999), Path::new("game.aab"))
                .unwrap()
                .contains("99999999")
        );
        assert!(size_budget(&sized(100_000_001), Path::new("game.aab")).is_err());
    }

    #[test]
    fn panel_and_store_bundles_are_template_packages() {
        let manifest = |channel: &str| serde_json::json!({"packaging":"gradle","channel":channel,"package_kind":"android_bundle","format_version":2,"certificate_sha256":"a".repeat(64)});
        for channel in ["panel", "store", "internal"] {
            let checks = verify(Path::new("."), &manifest(channel), None);
            assert!(checks[0].passed, "{channel}: {checks:?}");
        }
        let lab = serde_json::json!({"packaging":"gradle","channel":"lab","package_kind":"android_bundle","format_version":2,"certificate_sha256":"a".repeat(64)});
        assert!(!verify(Path::new("."), &lab, None)[0].passed);
    }

    #[test]
    fn a_dev_package_is_not_a_template_package() {
        let manifest = serde_json::json!({"package_kind":"android_player","target":"android"});
        let checks = verify(Path::new("."), &manifest, Some(ReleaseChannel::Lab));
        assert!(!checks[0].passed && checks[0].id == "manifest");
        assert!(!checks.iter().all(|c| c.passed));
    }
}
