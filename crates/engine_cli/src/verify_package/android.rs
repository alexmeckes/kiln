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

/// Every `LOAD` segment of a native library must be aligned to at least 16 KB.
const MIN_LOAD_ALIGN: u64 = 0x4000;
/// The compiled value of `android:appCategory="game"`: `ApplicationInfo.CATEGORY_GAME` is 0.
const CATEGORY_GAME: &str = "0";

/// The exported symbols of ABI v1 (rule W5): `hosts/abi/abi_symbols.txt`, the file `check_abi.py`
/// reads. Lines for another platform (`ios:`) do not apply.
const ABI_SYMBOLS: &str = include_str!("../../../../hosts/abi/abi_symbols.txt");
/// `hosts/abi/engine_host.h`, whose digest the export manifest records as `abi.header_sha256`.
pub(crate) const ABI_HEADER: &[u8] = include_bytes!("../../../../hosts/abi/engine_host.h");

struct Tools {
    nm: PathBuf,
    aapt2: PathBuf,
    apksigner: PathBuf,
    readelf: PathBuf,
    jarsigner: PathBuf,
    /// `bundletool` jar or executable, when one is found.
    bundletool: Option<PathBuf>,
    java: PathBuf,
}

fn env_path(name: &str) -> Result<PathBuf, String> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| format!("{name} is not set"))
}

/// `ENGINE_ANDROID_BUILD_TOOLS` or the highest installed build-tools with `aapt2`.
fn build_tools_dir() -> Result<PathBuf, String> {
    let root = env_path("ANDROID_HOME")?.join("build-tools");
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

/// A tool of the NDK's LLVM toolchain (`ANDROID_NDK_HOME`).
fn ndk_tool(name: &str) -> Result<PathBuf, String> {
    let host = if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else {
        "linux-x86_64"
    };
    Ok(env_path("ANDROID_NDK_HOME")?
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
pub(crate) fn library_abi_check(library: &Path) -> Result<String, String> {
    let nm = ndk_tool("llvm-nm")?;
    run(Command::new(nm).args(["-D", "--defined-only"]).arg(library))
        .and_then(|listing| check_abi_symbols(&listing))
}

fn tools() -> Result<Tools, String> {
    let build_tools = build_tools_dir()?;
    let java_home = env_path("JAVA_HOME")?;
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
        readelf: ndk_tool("llvm-readelf")?,
        jarsigner: java_home.join("bin/jarsigner"),
        java: java_home.join("bin/java"),
        bundletool,
    };
    for required in [
        &tools.nm,
        &tools.aapt2,
        &tools.apksigner,
        &tools.readelf,
        &tools.jarsigner,
    ] {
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
    std::fs::read(path)
        .map(|bytes| digest(&bytes))
        .map_err(|e| format!("{}: {e}", path.display()))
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
    debuggable: bool,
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

/// `llvm-readelf -lW`: every `LOAD` segment must have `Align` of at least 16 KB.
fn check_load_alignment(readelf: &str) -> Result<String, String> {
    let aligns: Vec<u64> = readelf
        .lines()
        .filter(|l| l.trim_start().starts_with("LOAD"))
        .filter_map(|l| l.split_whitespace().last())
        .filter_map(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok())
        .collect();
    if aligns.is_empty() {
        return Err("no LOAD segments".into());
    }
    match aligns.iter().find(|a| **a < MIN_LOAD_ALIGN) {
        Some(bad) => Err(format!(
            "LOAD segment aligned to {bad:#x}, need {MIN_LOAD_ALIGN:#x}"
        )),
        None => Ok(format!(
            "{} LOAD segments, all aligned to at least {MIN_LOAD_ALIGN:#x}",
            aligns.len()
        )),
    }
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

/// 16 KB alignment of every native library in `archive` (an APK or an AAB).
fn alignment_check(id: String, archive: &Path, readelf: &Path) -> Check {
    Check::from(
        id,
        (|| {
            let mut file = File::open(archive).map_err(|e| e.to_string())?;
            let libraries: Vec<_> = zip::entries(&mut file)?
                .into_iter()
                .filter(|e| is_native_library(&e.name))
                .collect();
            if libraries.is_empty() {
                return Err("no native library".into());
            }
            let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
            let mut problems = Vec::new();
            for (index, entry) in libraries.iter().enumerate() {
                let path = scratch.path().join(format!("{index}.so"));
                std::fs::write(&path, entry_bytes(archive, &mut file, entry)?)
                    .map_err(|e| e.to_string())?;
                let listing = run(Command::new(readelf).arg("-lW").arg(&path))?;
                if let Err(problem) = check_load_alignment(&listing) {
                    problems.push(format!("{}: {problem}", entry.name));
                }
            }
            if problems.is_empty() {
                Ok(format!("{} native libraries aligned", libraries.len()))
            } else {
                Err(problems.join("; "))
            }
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

pub(super) fn verify(
    package: &Path,
    manifest: &Value,
    expect_channel: Option<ReleaseChannel>,
) -> Vec<Check> {
    let mut checks = Vec::new();
    let channel = string(manifest, "channel").unwrap_or_default();
    let lab = channel == "lab";
    let version = manifest["format_version"].as_u64().unwrap_or(1);
    // Version 2 (REL-4) names the lab package `android_apk`; version 1 keeps `android_player`.
    let kind_ok = matches!(
        (version, channel, string(manifest, "package_kind")),
        (1, "lab", Some("android_player"))
            | (2, "lab", Some("android_apk"))
            | (_, "internal", Some("android_bundle"))
    );
    let certificate = string(manifest, "certificate_sha256")
        .is_some_and(|c| c.len() == 64 && c.bytes().all(|b| b.is_ascii_hexdigit()));
    checks.push(Check::from("manifest", if string(manifest, "packaging") == Some("gradle") && kind_ok && certificate {
        Ok(format!("gradle package, channel {channel}, kind {}", manifest["package_kind"]))
    } else {
        Err(format!(
            "need packaging gradle, channel lab with android_player (version 1) or android_apk (version 2) or internal with android_bundle, and a certificate_sha256 (found packaging {}, channel '{channel}', kind {}, certificate {certificate})",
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
            bundle.clone(),
            manifest["bundle_sha256"].clone(),
        ),
        ("symbols", symbols, manifest["build"]["sha256"].clone()),
    ];
    if let Some(apk) = &apk {
        hashes.push(("game.apk", apk.clone(), manifest["sha256"].clone()));
    }
    let mismatched: Vec<_> = hashes
        .iter()
        .filter(|(_, path, recorded)| file_digest(path).ok().as_deref() != recorded.as_str())
        .map(|(name, ..)| *name)
        .collect();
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
        debuggable: lab,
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
        checks.push(Check::from(
            "app_category",
            run(Command::new(&tools.aapt2)
                .args(["dump", "xmltree", "--file", "AndroidManifest.xml"])
                .arg(apk))
            .and_then(|text| check_game_category(&text)),
        ));
        checks.push(storage_check("apk_storage", apk));
        checks.push(alignment_check("apk_alignment".into(), apk, &tools.readelf));
        checks.push(Check::from(
            "apk_signature",
            run(Command::new(&tools.apksigner).arg("verify").arg(apk))
                .map(|_| "apksigner verified".to_string()),
        ));
    }
    checks.push(alignment_check(
        "bundle_alignment".into(),
        &bundle,
        &tools.readelf,
    ));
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
    let run_bundletool = tools.bundletool.as_ref().map(|path| {
        let (java, bundle) = (&tools.java, &bundle);
        move |args: &[&str]| {
            let mut command = if path.extension().is_some_and(|e| e == "jar") {
                let mut c = Command::new(java);
                c.arg("-jar").arg(path);
                c
            } else {
                Command::new(path)
            };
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
    checks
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
    const READELF: &str = "Program Headers:
  Type           Offset   VirtAddr           PhysAddr           FileSiz  MemSiz   Flg Align
  PHDR           0x000040 0x0000000000000040 0x0000000000000040 0x0001f8 0x0001f8 R   0x8
  LOAD           0x000000 0x0000000000000000 0x0000000000000000 0x1c7dfe0 0x1c7dfe0 R E 0x4000
  LOAD           0x1c7dfe0 0x0000000001c81fe0 0x0000000001c81fe0 0x0aa278 0x0ab020 RW  0x4000
  DYNAMIC        0x1d25650 0x0000000001d29650 0x0000000001d29650 0x0001b0 0x0001b0 RW  0x8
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

    #[test]
    fn load_segments_below_sixteen_kilobytes_fail() {
        assert!(check_load_alignment(READELF).is_ok());
        let misaligned = READELF.replacen("RW  0x4000", "RW  0x1000", 1);
        assert!(
            check_load_alignment(&misaligned)
                .unwrap_err()
                .contains("0x1000")
        );
        assert!(check_load_alignment("no segments").is_err());
    }

    #[test]
    fn bundle_manifest_attributes_are_checked() {
        let xml = r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/><application android:appCategory="game" android:hasCode="true"/></manifest>"#;
        assert!(check_bundle_manifest(xml, &expected(false)).is_ok());
        assert!(check_bundle_manifest(xml, &expected(true)).is_err());
        assert!(check_bundle_manifest(&xml.replace("game", "audio"), &expected(false)).is_err());
    }

    #[test]
    fn bundle_manifest_accepts_the_compiled_game_category() {
        // `bundletool dump manifest` on a built AAB prints `appCategory` as the enum integer (EI-625).
        let xml = r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/><application android:appCategory="0" android:hasCode="true"/></manifest>"#;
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
        let xml = r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/><application android:appCategory="game"/></manifest>"#;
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

    /// EI-658: the bundle manifest applies the same name-based rule as the APK badging.
    #[test]
    fn bundle_manifest_permissions_are_checked_by_name() {
        let with = |permissions: &str| {
            format!(
                r#"<manifest package="com.engine.mobilefixture" android:versionCode="7" android:versionName="0.1.0"><uses-sdk android:minSdkVersion="26" android:targetSdkVersion="36"/>{permissions}<application android:appCategory="0"/></manifest>"#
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
    fn a_dev_package_is_not_a_template_package() {
        let manifest = serde_json::json!({"package_kind":"android_player","target":"android"});
        let checks = verify(Path::new("."), &manifest, Some(ReleaseChannel::Lab));
        assert!(!checks[0].passed && checks[0].id == "manifest");
        assert!(!checks.iter().all(|c| c.passed));
    }
}
