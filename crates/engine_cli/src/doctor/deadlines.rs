//! Pinned SDK and store policy deadlines (`hosts/sdk-deadlines.toml`).
//!
//! `engine doctor --target` warns within `warn_days` (default 90) before an
//! unsatisfied deadline affecting the project and fails after `effective_date`.
//! Embedded from the repository so read-only checks stay offline and never
//! spawn external tools.
use super::{DoctorRequest, report::Report};
use crate::{export::ExportTarget, store::read_bounded};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const FORMAT: &str = "engine.sdk-deadlines@1";
const MAX_CONFIG_BYTES: u64 = 256 * 1024;
const DEADLINES_TOML: &str = include_str!("../../../../hosts/sdk-deadlines.toml");
const ANDROID_VERSIONS_TOML: &str = include_str!("../../../../hosts/native-android/versions.toml");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct CivilDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl CivilDate {
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let mut parts = text.split('-');
        let (Some(y), Some(m), Some(d), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("invalid ISO date {text:?}"));
        };
        if y.len() != 4
            || m.len() != 2
            || d.len() != 2
            || !y.bytes().all(|b| b.is_ascii_digit())
            || !m.bytes().all(|b| b.is_ascii_digit())
            || !d.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(format!("date must be YYYY-MM-DD, got {text:?}"));
        }
        let year: i32 = y.parse().map_err(|_| format!("invalid year in {text:?}"))?;
        let month: u8 = m
            .parse()
            .map_err(|_| format!("invalid month in {text:?}"))?;
        let day: u8 = d.parse().map_err(|_| format!("invalid day in {text:?}"))?;
        if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
            return Err(format!("out-of-range date {text:?}"));
        }
        Ok(Self { year, month, day })
    }

    /// Days since 1970-01-01 (Howard Hinnant's civil-from-days inverse).
    pub(super) fn days_since_epoch(self) -> i64 {
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = i64::from(self.month);
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub(super) fn from_days_since_epoch(days: i64) -> Self {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = mp + if mp < 10 { 3 } else { -9 };
        let year = (y + i64::from(m <= 2)) as i32;
        Self {
            year,
            month: m as u8,
            day: d as u8,
        }
    }

    pub(super) fn today_utc() -> Self {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Self::from_days_since_epoch(secs.div_euclid(86_400))
    }
}

impl fmt::Display for CivilDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DeadlineTarget {
    Android,
    Ios,
}

impl DeadlineTarget {
    fn matches(self, target: ExportTarget) -> bool {
        matches!(
            (self, target),
            (Self::Android, ExportTarget::Android) | (Self::Ios, ExportTarget::Ios)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(super) enum Subject {
    #[serde(rename = "android.target_sdk")]
    AndroidTargetSdk,
    #[serde(rename = "android.min_sdk")]
    AndroidMinSdk,
    #[serde(rename = "android.gradle_dependency")]
    AndroidGradleDependency,
    #[serde(rename = "android.deprecated_gradle_dependency")]
    AndroidDeprecatedGradleDependency,
    #[serde(rename = "ios.minimum_os")]
    IosMinimumOs,
    #[serde(rename = "ios.xcode_floor")]
    IosXcodeFloor,
}

impl Subject {
    fn as_str(self) -> &'static str {
        match self {
            Self::AndroidTargetSdk => "android.target_sdk",
            Self::AndroidMinSdk => "android.min_sdk",
            Self::AndroidGradleDependency => "android.gradle_dependency",
            Self::AndroidDeprecatedGradleDependency => "android.deprecated_gradle_dependency",
            Self::IosMinimumOs => "ios.minimum_os",
            Self::IosXcodeFloor => "ios.xcode_floor",
        }
    }

    fn target(self) -> DeadlineTarget {
        match self {
            Self::AndroidTargetSdk
            | Self::AndroidMinSdk
            | Self::AndroidGradleDependency
            | Self::AndroidDeprecatedGradleDependency => DeadlineTarget::Android,
            Self::IosMinimumOs | Self::IosXcodeFloor => DeadlineTarget::Ios,
        }
    }

    fn requires_coordinate(self) -> bool {
        matches!(
            self,
            Self::AndroidGradleDependency | Self::AndroidDeprecatedGradleDependency
        )
    }

    fn requires_numeric_version(self) -> bool {
        !matches!(self, Self::AndroidDeprecatedGradleDependency)
    }
}

fn is_valid_coordinate(text: &str) -> bool {
    let mut parts = text.split(':');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(group), Some(artifact), None)
            if !group.trim().is_empty() && !artifact.trim().is_empty()
    )
}

fn is_valid_module_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.split('.').all(|segment| {
            segment.starts_with(|c: char| c.is_ascii_lowercase())
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeadlinesFile {
    pub format: String,
    #[serde(default = "default_warn_days")]
    pub warn_days: u16,
    #[serde(default)]
    pub deadlines: Vec<Deadline>,
}

fn default_warn_days() -> u16 {
    90
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Deadline {
    pub id: String,
    pub target: DeadlineTarget,
    pub subject: Subject,
    #[serde(default)]
    pub coordinate: Option<String>,
    #[serde(default)]
    pub coordinate_aliases: Vec<String>,
    pub minimum_version: String,
    pub effective_date: String,
    pub source_url: String,
    pub summary: String,
}

impl DeadlinesFile {
    pub(super) fn parse(source: &str) -> Result<Self, String> {
        let file: Self = toml::from_str(source).map_err(|e| format!("sdk-deadlines.toml: {e}"))?;
        if file.format != FORMAT {
            return Err(format!(
                "sdk-deadlines.toml format must be {FORMAT}, got {:?}",
                file.format
            ));
        }
        if !(1..=365).contains(&file.warn_days) {
            return Err(format!(
                "sdk-deadlines.toml warn_days must be 1..=365, got {}",
                file.warn_days
            ));
        }
        let mut ids = BTreeSet::new();
        for entry in &file.deadlines {
            if entry.id.is_empty()
                || !entry
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            {
                return Err(format!("invalid deadline id {:?}", entry.id));
            }
            if !ids.insert(entry.id.clone()) {
                return Err(format!("duplicate deadline id {:?}", entry.id));
            }
            if entry.subject.target() != entry.target {
                return Err(format!(
                    "deadline {} target does not match subject {}",
                    entry.id,
                    entry.subject.as_str()
                ));
            }
            CivilDate::parse(&entry.effective_date)?;
            if !entry.source_url.starts_with("https://") {
                return Err(format!("deadline {} source_url must be https://", entry.id));
            }
            if entry.minimum_version.trim().is_empty() || entry.summary.trim().is_empty() {
                return Err(format!(
                    "deadline {} requires minimum_version and summary",
                    entry.id
                ));
            }
            if entry.subject.requires_numeric_version()
                && parse_numeric_version(&entry.minimum_version).is_none()
            {
                return Err(format!(
                    "deadline {} minimum_version {:?} must be dot-separated digits",
                    entry.id, entry.minimum_version
                ));
            }
            if entry.subject.requires_coordinate() {
                if entry
                    .coordinate
                    .as_deref()
                    .is_none_or(|c| !is_valid_coordinate(c))
                {
                    return Err(format!(
                        "deadline {} requires group:artifact coordinate",
                        entry.id
                    ));
                }
                if entry
                    .coordinate_aliases
                    .iter()
                    .any(|alias| !is_valid_coordinate(alias))
                {
                    return Err(format!(
                        "deadline {} coordinate_aliases must use group:artifact",
                        entry.id
                    ));
                }
            } else if entry.coordinate.is_some() || !entry.coordinate_aliases.is_empty() {
                return Err(format!(
                    "deadline {} must not set coordinate fields for {}",
                    entry.id,
                    entry.subject.as_str()
                ));
            }
        }
        Ok(file)
    }
}

/// Effective pinned versions for a project evaluated against `hosts/sdk-deadlines.toml`.
#[derive(Clone, Debug, Default)]
pub(super) struct ProjectVersions {
    pub android_target_sdk: Option<String>,
    pub android_min_sdk: Option<String>,
    /// Gradle coordinates (`group:artifact` -> version) from enabled Android modules.
    pub android_gradle: BTreeMap<String, String>,
    pub ios_minimum_os: Option<String>,
    pub ios_xcode_floor: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeadlineSeverity {
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub(super) struct DeadlineFinding {
    pub severity: DeadlineSeverity,
    pub code: &'static str,
    pub pointer: String,
    pub message: String,
    pub details: Value,
}

#[derive(Deserialize)]
struct AndroidTemplateVersions {
    target_sdk: u32,
    min_sdk: u32,
}

#[derive(Deserialize)]
struct PartialRelease {
    #[serde(default)]
    android: Option<PartialAndroid>,
    #[serde(default)]
    ios: Option<PartialIos>,
    #[serde(default)]
    modules: Option<PartialModules>,
}

#[derive(Deserialize)]
struct PartialAndroid {
    target_sdk: Option<u32>,
    min_sdk: Option<u32>,
}

#[derive(Deserialize)]
struct PartialIos {
    minimum_os: Option<String>,
}

#[derive(Deserialize)]
struct PartialModules {
    #[serde(default)]
    enabled: Vec<String>,
}

#[derive(Deserialize)]
struct PartialAndroidFragment {
    #[serde(default)]
    gradle: Vec<String>,
}

fn parse_numeric_version(text: &str) -> Option<Vec<u64>> {
    let mut parts = Vec::new();
    for segment in text.split('.') {
        if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(segment.parse().ok()?);
    }
    (!parts.is_empty()).then_some(parts)
}

fn version_meets_minimum(actual: &str, minimum: &str) -> bool {
    let (Some(a), Some(m)) = (
        parse_numeric_version(actual),
        parse_numeric_version(minimum),
    ) else {
        return false;
    };
    let len = a.len().max(m.len());
    for i in 0..len {
        let av = a.get(i).copied().unwrap_or(0);
        let mv = m.get(i).copied().unwrap_or(0);
        if av != mv {
            return av > mv;
        }
    }
    true
}

fn collect_project_versions(root: &Path, modules_dir: Option<&Path>) -> ProjectVersions {
    let template: Option<AndroidTemplateVersions> = toml::from_str(ANDROID_VERSIONS_TOML).ok();
    let mut versions = ProjectVersions {
        android_target_sdk: template.as_ref().map(|v| v.target_sdk.to_string()),
        android_min_sdk: template.as_ref().map(|v| v.min_sdk.to_string()),
        android_gradle: BTreeMap::new(),
        ios_minimum_os: Some("16.0".to_owned()),
        ios_xcode_floor: None,
    };
    let release_path = root.join("release").join("release.toml");
    let Ok(bytes) = read_bounded(&release_path, MAX_CONFIG_BYTES) else {
        return versions;
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return versions;
    };
    let Ok(release) = toml::from_str::<PartialRelease>(text) else {
        return versions;
    };
    if let Some(android) = release.android {
        if let Some(sdk) = android.target_sdk {
            versions.android_target_sdk = Some(sdk.to_string());
        }
        if let Some(sdk) = android.min_sdk {
            versions.android_min_sdk = Some(sdk.to_string());
        }
    }
    if let Some(ios) = release.ios
        && let Some(min_os) = ios.minimum_os
    {
        versions.ios_minimum_os = Some(min_os);
    }
    if let (Some(modules), Some(modules_root)) = (release.modules, modules_dir) {
        for id in modules.enabled {
            if !is_valid_module_id(&id) {
                continue;
            }
            let fragment = modules_root.join(&id).join("android").join("fragment.toml");
            let Ok(bytes) = read_bounded(&fragment, MAX_CONFIG_BYTES) else {
                continue;
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            let Ok(parsed) = toml::from_str::<PartialAndroidFragment>(text) else {
                continue;
            };
            for coord in parsed.gradle {
                let mut parts = coord.splitn(3, ':');
                if let (Some(group), Some(artifact), Some(version)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    versions
                        .android_gradle
                        .insert(format!("{group}:{artifact}"), version.to_owned());
                }
            }
        }
    }
    versions
}

fn find_gradle_coordinate<'a>(
    gradle: &'a BTreeMap<String, String>,
    entry: &Deadline,
) -> Option<(&'a str, &'a str)> {
    let primary = entry.coordinate.as_deref()?;
    for candidate in
        std::iter::once(primary).chain(entry.coordinate_aliases.iter().map(String::as_str))
    {
        if let Some((key, version)) = gradle.get_key_value(candidate) {
            return Some((key.as_str(), version.as_str()));
        }
    }
    None
}

/// Pure evaluation of pinned deadlines against one target, project versions and civil date.
/// Returns `(checked_count, findings)`.
pub(super) fn evaluate(
    spec: &DeadlinesFile,
    target: ExportTarget,
    project: &ProjectVersions,
    today: CivilDate,
) -> (usize, Vec<DeadlineFinding>) {
    let mut checked = 0usize;
    let mut findings = Vec::new();
    let today_days = today.days_since_epoch();

    for entry in &spec.deadlines {
        if !entry.target.matches(target) {
            continue;
        }
        // Determine whether this deadline affects the project and whether it is satisfied.
        let (actual, satisfied) = match entry.subject {
            Subject::AndroidTargetSdk => {
                let actual = project.android_target_sdk.as_deref();
                let ok = actual.is_some_and(|v| version_meets_minimum(v, &entry.minimum_version));
                (actual.map(str::to_owned), ok)
            }
            Subject::AndroidMinSdk => {
                let actual = project.android_min_sdk.as_deref();
                let ok = actual.is_some_and(|v| version_meets_minimum(v, &entry.minimum_version));
                (actual.map(str::to_owned), ok)
            }
            Subject::AndroidGradleDependency => {
                let Some((coord, version)) = find_gradle_coordinate(&project.android_gradle, entry)
                else {
                    // Project does not enable a module referencing this dependency.
                    continue;
                };
                let ok = version_meets_minimum(version, &entry.minimum_version);
                (Some(format!("{coord}:{version}")), ok)
            }
            Subject::AndroidDeprecatedGradleDependency => {
                let Some((coord, version)) = find_gradle_coordinate(&project.android_gradle, entry)
                else {
                    // Deprecated dependency is absent from this project.
                    continue;
                };
                (Some(format!("{coord}:{version}")), false)
            }
            Subject::IosMinimumOs => {
                let actual = project.ios_minimum_os.as_deref();
                let ok = actual.is_some_and(|v| version_meets_minimum(v, &entry.minimum_version));
                (actual.map(str::to_owned), ok)
            }
            Subject::IosXcodeFloor => {
                let actual = project.ios_xcode_floor.as_deref();
                let ok = actual.is_some_and(|v| version_meets_minimum(v, &entry.minimum_version));
                (actual.map(str::to_owned), ok)
            }
        };
        checked += 1;
        if satisfied {
            continue;
        }
        let Ok(effective) = CivilDate::parse(&entry.effective_date) else {
            continue;
        };
        let days_remaining = effective.days_since_epoch() - today_days;
        let warn_days = i64::from(spec.warn_days);
        if days_remaining > warn_days {
            continue;
        }
        let (severity, code, prefix) = if days_remaining < 0 {
            (
                DeadlineSeverity::Error,
                "sdk_deadline_expired",
                format!(
                    "SDK/store deadline {} passed {} day(s) ago ({})",
                    entry.id, -days_remaining, entry.effective_date
                ),
            )
        } else {
            (
                DeadlineSeverity::Warning,
                "sdk_deadline_approaching",
                format!(
                    "SDK/store deadline {} takes effect in {} day(s) ({})",
                    entry.id, days_remaining, entry.effective_date
                ),
            )
        };
        let message = format!("{prefix}: {}", entry.summary);
        let pointer = format!("/hosts/sdk-deadlines.toml/{}", entry.id);
        let details = json!({
            "id": entry.id,
            "subject": entry.subject.as_str(),
            "effective_date": entry.effective_date,
            "days_remaining": days_remaining,
            "expected": entry.minimum_version,
            "actual": actual,
            "source_url": entry.source_url,
        });
        findings.push(DeadlineFinding {
            severity,
            code,
            pointer,
            message,
            details,
        });
    }

    (checked, findings)
}

fn default_modules_dir(root: &Path) -> Option<std::path::PathBuf> {
    let local = root.join("hosts").join("modules");
    if local.is_dir() {
        return Some(local);
    }
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("hosts")
        .join("modules");
    sdk.is_dir().then_some(sdk)
}

pub(super) fn check(root: &Path, request: &DoctorRequest, report: &mut Report) {
    let spec = match DeadlinesFile::parse(DEADLINES_TOML) {
        Ok(spec) => spec,
        Err(error) => {
            report.finding(
                "prerequisites",
                None,
                "sdk_deadlines_invalid",
                "/hosts/sdk-deadlines.toml",
                &error,
                json!({}),
            );
            return;
        }
    };
    let today = CivilDate::today_utc();
    let modules_dir = default_modules_dir(root);
    let project = collect_project_versions(root, modules_dir.as_deref());
    let (checked, findings) = evaluate(&spec, request.target, &project, today);
    report.observations.insert(
        "sdk_deadlines".into(),
        json!({
            "checked": checked,
            "date": today.to_string(),
            "warn_days": spec.warn_days,
        }),
    );
    for finding in findings {
        match finding.severity {
            DeadlineSeverity::Warning => report.warning(
                "prerequisites",
                finding.code,
                &finding.pointer,
                &finding.message,
                finding.details,
            ),
            DeadlineSeverity::Error => report.finding(
                "prerequisites",
                None,
                finding.code,
                &finding.pointer,
                &finding.message,
                finding.details,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn embedded_spec() -> DeadlinesFile {
        DeadlinesFile::parse(DEADLINES_TOML).expect("embedded hosts/sdk-deadlines.toml must parse")
    }

    fn default_project() -> ProjectVersions {
        collect_project_versions(Path::new("nonexistent-project-root"), None)
    }

    #[test]
    fn embedded_deadlines_file_is_valid_and_quiet_on_2026_12_03() {
        let spec = embedded_spec();
        assert_eq!(spec.warn_days, 90);
        assert!(spec.deadlines.len() >= 4);
        let today = CivilDate::parse("2026-12-03").unwrap();
        let project = default_project();
        for target in [
            ExportTarget::Web,
            ExportTarget::Macos,
            ExportTarget::Windows,
            ExportTarget::Linux,
            ExportTarget::Android,
            ExportTarget::Ios,
        ] {
            let (checked, findings) = evaluate(&spec, target, &project, today);
            assert!(
                findings.is_empty(),
                "expected no findings on 2026-12-03 for {target:?}, got {findings:?}"
            );
            if matches!(
                target,
                ExportTarget::Web
                    | ExportTarget::Macos
                    | ExportTarget::Windows
                    | ExportTarget::Linux
            ) {
                assert_eq!(checked, 0);
            } else {
                assert!(checked > 0);
            }
        }
    }

    #[test]
    fn civil_date_roundtrips_leap_and_epoch_boundaries() {
        for text in [
            "1970-01-01",
            "2000-02-29",
            "2024-02-29",
            "2026-08-31",
            "2026-12-03",
            "2027-04-28",
            "2027-08-31",
            "2100-03-01",
        ] {
            let d = CivilDate::parse(text).unwrap();
            assert_eq!(
                CivilDate::from_days_since_epoch(d.days_since_epoch()),
                d,
                "roundtrip failed for {text}"
            );
            assert_eq!(d.to_string(), text);
        }
        assert!(
            CivilDate::parse("2026-02-29").is_err(),
            "2026 is not a leap year"
        );
        assert!(CivilDate::parse("2026-13-01").is_err());
        assert!(CivilDate::parse("2026-04-31").is_err());
        assert!(CivilDate::parse("+202-01-01").is_err());
        assert!(CivilDate::parse("2026-+1-+2").is_err());
    }

    #[test]
    fn schema_validation_rejects_mismatched_targets_bad_versions_and_coordinates() {
        assert!(!is_valid_module_id("../escape"));
        assert!(!is_valid_module_id("/abs"));
        assert!(!is_valid_module_id("Core.Router"));
        assert!(is_valid_module_id("core.router"));
        assert!(is_valid_module_id("ads.gma_v2"));

        let bad_target = r#"
format = "engine.sdk-deadlines@1"
[[deadlines]]
id = "mismatch"
target = "ios"
subject = "android.target_sdk"
minimum_version = "37"
effective_date = "2027-08-31"
source_url = "https://example.com"
summary = "Mismatch"
"#;
        assert!(DeadlinesFile::parse(bad_target).is_err());

        let bad_version = r#"
format = "engine.sdk-deadlines@1"
[[deadlines]]
id = "bad_ver"
target = "android"
subject = "android.target_sdk"
minimum_version = "v37"
effective_date = "2027-08-31"
source_url = "https://example.com"
summary = "Bad version"
"#;
        assert!(DeadlinesFile::parse(bad_version).is_err());

        let bad_coord = r#"
format = "engine.sdk-deadlines@1"
[[deadlines]]
id = "bad_coord"
target = "android"
subject = "android.gradle_dependency"
coordinate = "com.example:lib"
coordinate_aliases = [":"]
minimum_version = "8.0.0"
effective_date = "2027-08-31"
source_url = "https://example.com"
summary = "Bad alias"
"#;
        assert!(DeadlinesFile::parse(bad_coord).is_err());
    }

    #[test]
    fn warns_90_days_before_and_fails_after_effective_date() {
        let spec = embedded_spec();
        let project = default_project();
        let effective = CivilDate::parse("2027-08-31").unwrap();

        // 91 days before: silent.
        let before_window = CivilDate::from_days_since_epoch(effective.days_since_epoch() - 91);
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &project, before_window);
        assert!(findings.is_empty());

        // 90 days before: warning (does not fail passed).
        let warn_start = CivilDate::from_days_since_epoch(effective.days_since_epoch() - 90);
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &project, warn_start);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, DeadlineSeverity::Warning);
        assert_eq!(findings[0].code, "sdk_deadline_approaching");
        assert_eq!(findings[0].details["days_remaining"], 90);
        assert_eq!(findings[0].details["expected"], "37");
        assert_eq!(findings[0].details["actual"], "36");

        // On effective date (0 days remaining): still warning.
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &project, effective);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, DeadlineSeverity::Warning);
        assert_eq!(findings[0].details["days_remaining"], 0);

        // 1 day after effective date: error (fails passed).
        let expired = CivilDate::from_days_since_epoch(effective.days_since_epoch() + 1);
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &project, expired);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, DeadlineSeverity::Error);
        assert_eq!(findings[0].code, "sdk_deadline_expired");
        assert_eq!(findings[0].details["days_remaining"], -1);

        // Raising target_sdk to 37 satisfies the deadline.
        let mut upgraded = project;
        upgraded.android_target_sdk = Some("37".to_owned());
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &upgraded, expired);
        assert!(findings.is_empty());
    }

    #[test]
    fn gradle_dependency_and_deprecated_sdk_deadlines_affect_only_linked_projects() {
        let spec = embedded_spec();
        let today = CivilDate::parse("2026-12-03").unwrap();

        // Play Billing 7.1.1 fails immediately (deadline 2026-08-31 passed); 8.3.0 passes.
        let mut with_old_billing = default_project();
        with_old_billing.android_gradle.insert(
            "com.android.billingclient:billing-ktx".into(),
            "7.1.1".into(),
        );
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &with_old_billing, today);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].code, "sdk_deadline_expired");
        assert_eq!(findings[0].details["id"], "android_play_billing_major_8");

        let mut with_billing_8 = default_project();
        with_billing_8
            .android_gradle
            .insert("com.android.billingclient:billing".into(), "8.3.0".into());
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &with_billing_8, today);
        assert!(findings.is_empty());

        // Legacy GMA triggers warning within 90 days of 2027-06-30 and error after.
        let mut with_legacy_gma = default_project();
        with_legacy_gma.android_gradle.insert(
            "com.google.android.gms:play-services-ads".into(),
            "23.6.0".into(),
        );
        let warn_day = CivilDate::parse("2027-04-15").unwrap();
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &with_legacy_gma, warn_day);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, DeadlineSeverity::Warning);
        assert_eq!(findings[0].details["id"], "android_gma_legacy_sunset");

        let expired_day = CivilDate::parse("2027-07-01").unwrap();
        let (_, findings) = evaluate(&spec, ExportTarget::Android, &with_legacy_gma, expired_day);
        assert!(
            findings
                .iter()
                .any(|f| f.details["id"] == "android_gma_legacy_sunset"
                    && f.severity == DeadlineSeverity::Error)
        );
    }
}
