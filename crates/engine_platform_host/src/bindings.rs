//! The `platform.toml` model: host configuration that maps the game's manifest keys to
//! store product ids, ad unit ids, URLs and policy (D8).
//!
//! Bindings participate in `source_hash`, never in `identities.simulation`. The model is
//! plain serde data with `deny_unknown_fields`: `engine_cli` parses `platform.toml` with the `toml`
//! crate the CLI already has, and export ships the same model as JSON. This crate takes no
//! `toml` dependency.
//!
//! Ad unit ids are stored per platform and per slot: the `dev` slot serves the `dev`
//! profile, and the `lab`, `panel`, `internal` and `store` slots serve a `release` profile
//! on that channel. `dev`, `lab` and `panel` always use Google's published test units;
//! `internal` and `store` never do.
use engine_platform::manifest::PlatformManifest;
use engine_platform::wire::{AdFormat, AdsPolicy, AgeTreatment, Platform, Rating};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Google's published test publisher: every Google test ad unit id starts with it.
pub const GOOGLE_TEST_PUBLISHER: &str = "ca-app-pub-3940256099942544";
/// The mock provider's unit ids (`mock/<placement>`) are test units too.
pub const MOCK_UNIT_PREFIX: &str = "mock/";
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_TEST_DEVICES: usize = 32;
pub const MAX_TEST_DEVICE_BYTES: usize = 64;
pub const MAX_URL_BYTES: usize = 512;
pub const MAX_USAGE_BYTES: usize = 1024;
pub const MAX_SHEET_TEXT_BYTES: usize = 4096;
pub const MAX_LICENSE_KEY_BYTES: usize = 1024;
pub const MAX_APP_STORE_ID_BYTES: usize = 16;
pub const DEFAULT_MINIMUM_FETCH_INTERVAL_S: u32 = 43_200;
pub const MIN_RELEASE_FETCH_INTERVAL_S: u32 = 3_600;
/// The ad unit slots of a placement.
const SLOTS: [&str; 5] = ["dev", "lab", "panel", "internal", "store"];

macro_rules! lower_enum {
    ($(#[$meta:meta])* $vis:vis enum $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        $vis enum $name { $($(#[$vmeta])* $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn name(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
        }
    };
}

lower_enum! {
    /// The distribution channel of a build.
    pub enum Channel { Lab = "lab", Panel = "panel", Internal = "internal", Store = "store" }
}
lower_enum! {
    pub enum Profile { Dev = "dev", Release = "release" }
}
lower_enum! {
    /// The target a doctor run validates bindings for.
    pub enum Target { Ios = "ios", Android = "android", Web = "web", Desktop = "desktop" }
}
lower_enum! {
    pub enum AnalyticsProvider { Firebase = "firebase", Gameanalytics = "gameanalytics", FirstParty = "first_party" }
}
lower_enum! {
    pub enum ConsentModeSetting { Advanced = "advanced", Basic = "basic" }
}
lower_enum! {
    pub enum CrashConsent { LegitimateInterest = "legitimate_interest", Consent = "consent" }
}
lower_enum! {
    pub enum DebugGeography { Eea = "eea", RegulatedUsState = "regulated_us_state", Other = "other", Disabled = "disabled" }
}
lower_enum! {
    pub enum SheetRegime { Gdpr = "gdpr", UsState = "us_state", None = "none" }
}

impl Target {
    /// The platform whose store ids a target uses.
    pub fn platform(self) -> Platform {
        match self {
            Target::Ios => Platform::Ios,
            Target::Android => Platform::Android,
            Target::Web => Platform::Web,
            Target::Desktop => Platform::Desktop,
        }
    }
}

/// Store product ids of one manifest product.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ProductBinding {
    pub ios: Option<String>,
    pub android: Option<String>,
    /// The Play purchase option of a one-time product (at most 128 bytes).
    pub purchase_option_id: Option<String>,
}

/// Ad unit ids of one placement on one platform, by slot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PlatformUnits {
    pub dev: Option<String>,
    pub lab: Option<String>,
    pub panel: Option<String>,
    pub internal: Option<String>,
    pub store: Option<String>,
}
impl PlatformUnits {
    fn slot(&self, profile: Profile, channel: Channel) -> Option<&str> {
        let slot = match (profile, channel) {
            (Profile::Dev, _) => &self.dev,
            (Profile::Release, Channel::Lab) => &self.lab,
            (Profile::Release, Channel::Panel) => &self.panel,
            (Profile::Release, Channel::Internal) => &self.internal,
            (Profile::Release, Channel::Store) => &self.store,
        };
        slot.as_deref()
    }
    fn get(&self, slot: &str) -> Option<&str> {
        match slot {
            "dev" => &self.dev,
            "lab" => &self.lab,
            "panel" => &self.panel,
            "internal" => &self.internal,
            "store" => &self.store,
            _ => &None,
        }
        .as_deref()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PlacementBinding {
    pub ios: PlatformUnits,
    pub android: PlatformUnits,
}

/// Registered test devices per channel (the developer's and testers' devices).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TestDevices {
    pub internal: Vec<String>,
    pub store: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AdsPolicyBinding {
    pub max_ad_content_rating: Rating,
    pub age_treatment: AgeTreatment,
}
impl Default for AdsPolicyBinding {
    /// No content filter and no age treatment: the launch default of a general audience.
    fn default() -> Self {
        Self {
            max_ad_content_rating: Rating::Ma,
            age_treatment: AgeTreatment::Unspecified,
        }
    }
}
impl AdsPolicyBinding {
    pub fn policy(self) -> AdsPolicy {
        AdsPolicy {
            max_ad_content_rating: self.max_ad_content_rating,
            age_treatment: self.age_treatment,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ConsentBindings {
    /// TCF purposes that must be consented before analytics is `allowed` under GDPR.
    pub analytics_purposes: Vec<u8>,
    /// Honored only by the `dev` profile and the `lab` channel.
    pub debug_geography: DebugGeography,
    /// The browser host's first-party consent sheet text, already localized.
    pub sheet_text: Option<String>,
    pub sheet_regime: Option<SheetRegime>,
}
impl Default for ConsentBindings {
    fn default() -> Self {
        Self {
            analytics_purposes: vec![1, 8, 9, 10],
            debug_geography: DebugGeography::Disabled,
            sheet_text: None,
            sheet_regime: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AnalyticsBindings {
    pub provider: AnalyticsProvider,
    pub consent_mode: ConsentModeSetting,
    /// HTTPS endpoint of the browser-only `first_party` provider.
    pub endpoint: Option<String>,
}
impl Default for AnalyticsBindings {
    fn default() -> Self {
        Self {
            provider: AnalyticsProvider::Firebase,
            consent_mode: ConsentModeSetting::Advanced,
            endpoint: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CrashBindings {
    pub consent: CrashConsent,
}
impl Default for CrashBindings {
    fn default() -> Self {
        Self {
            consent: CrashConsent::LegitimateInterest,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RemoteConfigBindings {
    pub minimum_fetch_interval_s: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AttBindings {
    /// Exported as `NSUserTrackingUsageDescription`.
    pub usage: Option<String>,
    /// Exported as `NSUserTrackingMarkdownUsageDescription`.
    pub markdown_usage: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NotificationBindings {
    /// Channel key to its display name.
    pub channels: BTreeMap<String, String>,
}

/// Everything `platform.toml` maps.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Bindings {
    pub products: BTreeMap<String, ProductBinding>,
    pub placements: BTreeMap<String, PlacementBinding>,
    pub test_device_ids: TestDevices,
    pub ads_policy: AdsPolicyBinding,
    pub consent: ConsentBindings,
    pub analytics: AnalyticsBindings,
    pub crash: CrashBindings,
    pub remote_config: RemoteConfigBindings,
    /// URL key to an HTTPS URL (at most 512 bytes).
    pub urls: BTreeMap<String, String>,
    /// Absent by default: network time is off at launch.
    pub time_url: Option<String>,
    pub att: AttBindings,
    pub notifications: NotificationBindings,
    /// The base64 RSA public key from Play Console for local purchase-signature checks.
    pub play_license_key: Option<String>,
    /// The numeric App Store id (digits only, at most 16 bytes).
    pub app_store_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}
/// One finding of [`Bindings::validate`], for `engine doctor`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BindingIssue {
    pub severity: Severity,
    /// A dotted path into the model, for example `placements.feast.ios.store`.
    pub path: String,
    pub message: String,
}

// ------------------------------------------------------------ reserved names

/// Firebase reserved event-name prefixes.
pub const FIREBASE_RESERVED_PREFIXES: &[&str] = &["firebase_", "google_", "ga_"];
/// Firebase's published reserved event names.
pub const FIREBASE_RESERVED_EVENTS: &[&str] = &[
    "ad_activeview",
    "ad_click",
    "ad_exposure",
    "ad_impression",
    "ad_query",
    "ad_reward",
    "adunit_exposure",
    "app_background",
    "app_clear_data",
    "app_exception",
    "app_remove",
    "app_store_refund",
    "app_store_subscription_cancel",
    "app_store_subscription_convert",
    "app_store_subscription_renew",
    "app_update",
    "app_upgrade",
    "dynamic_link_app_open",
    "dynamic_link_app_update",
    "dynamic_link_first_open",
    "error",
    "first_open",
    "first_visit",
    "in_app_purchase",
    "notification_dismiss",
    "notification_foreground",
    "notification_open",
    "notification_receive",
    "os_update",
    "screen_view",
    "session_start",
    "user_engagement",
];
/// Firebase's published reserved user-property names.
pub const FIREBASE_RESERVED_USER_PROPERTIES: &[&str] = &[
    "first_open_time",
    "first_open_after_install",
    "last_deep_link_referrer",
    "user_id",
    "first_open",
];

/// Whether `name` is an event name Firebase reserves.
pub fn is_reserved_firebase_event(name: &str) -> bool {
    FIREBASE_RESERVED_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || FIREBASE_RESERVED_EVENTS.contains(&name)
}
/// Whether `name` is a user-property name Firebase reserves.
pub fn is_reserved_firebase_property(name: &str) -> bool {
    FIREBASE_RESERVED_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || FIREBASE_RESERVED_USER_PROPERTIES.contains(&name)
}

/// Whether `unit_id` belongs to Google's published test publisher.
pub fn is_published_test_unit(unit_id: &str) -> bool {
    unit_id
        .strip_prefix(GOOGLE_TEST_PUBLISHER)
        .is_some_and(|rest| rest.starts_with('/'))
}
/// Published test units and the mock provider's units: ids that serve no live demand.
pub fn is_test_unit(unit_id: &str) -> bool {
    is_published_test_unit(unit_id) || unit_id.starts_with(MOCK_UNIT_PREFIX)
}

impl Bindings {
    fn units(&self, placement: &str, platform: Platform) -> Option<&PlatformUnits> {
        let binding = self.placements.get(placement)?;
        match platform {
            Platform::Ios => Some(&binding.ios),
            Platform::Android => Some(&binding.android),
            _ => None,
        }
    }

    /// The store product id of a manifest product on `platform`. The mock platform maps
    /// every key to `mock.<key>`.
    pub fn resolve_product(&self, product: &str, platform: Platform) -> Option<String> {
        match platform {
            Platform::Mock => Some(format!("mock.{product}")),
            Platform::Ios => self.products.get(product)?.ios.clone(),
            Platform::Android => self.products.get(product)?.android.clone(),
            Platform::Desktop | Platform::Web => None,
        }
    }

    /// The manifest key of a store product id; the inverse of [`Self::resolve_product`].
    pub fn product_for_store(&self, store_product: &str, platform: Platform) -> Option<String> {
        match platform {
            Platform::Mock => store_product.strip_prefix("mock.").map(str::to_owned),
            Platform::Ios | Platform::Android => self.products.iter().find_map(|(key, binding)| {
                let id = if platform == Platform::Ios {
                    &binding.ios
                } else {
                    &binding.android
                };
                (id.as_deref() == Some(store_product)).then(|| key.clone())
            }),
            Platform::Desktop | Platform::Web => None,
        }
    }

    /// The ad unit id a placement uses on `platform` in `profile` and `channel`. The mock
    /// platform maps every placement to `mock/<placement>`.
    pub fn resolve_unit(
        &self,
        placement: &str,
        platform: Platform,
        profile: Profile,
        channel: Channel,
    ) -> Option<String> {
        if platform == Platform::Mock {
            return Some(format!("{MOCK_UNIT_PREFIX}{placement}"));
        }
        self.units(placement, platform)?
            .slot(profile, channel)
            .map(str::to_owned)
    }

    /// Every placement that resolves to `unit_id` (several placements may share a unit).
    pub fn placements_for_unit(
        &self,
        unit_id: &str,
        platform: Platform,
        profile: Profile,
        channel: Channel,
    ) -> Vec<String> {
        if platform == Platform::Mock {
            return unit_id
                .strip_prefix(MOCK_UNIT_PREFIX)
                .map(|placement| vec![placement.to_owned()])
                .unwrap_or_default();
        }
        self.placements
            .keys()
            .filter(|placement| {
                self.resolve_unit(placement, platform, profile, channel)
                    .as_deref()
                    == Some(unit_id)
            })
            .cloned()
            .collect()
    }

    /// The registered test devices of a channel (`lab` and `panel` use test units and
    /// register none).
    pub fn test_devices(&self, channel: Channel) -> &[String] {
        match channel {
            Channel::Internal => &self.test_device_ids.internal,
            Channel::Store => &self.test_device_ids.store,
            Channel::Lab | Channel::Panel => &[],
        }
    }

    /// The remote-config minimum fetch interval for a build, in seconds.
    pub fn minimum_fetch_interval_s(&self, profile: Profile, channel: Channel) -> u32 {
        let value = self
            .remote_config
            .minimum_fetch_interval_s
            .unwrap_or(DEFAULT_MINIMUM_FETCH_INTERVAL_S);
        if profile == Profile::Release
            && matches!(channel, Channel::Panel | Channel::Internal | Channel::Store)
        {
            value.max(MIN_RELEASE_FETCH_INTERVAL_S)
        } else {
            value
        }
    }

    /// Validate the bindings against the game's manifest for one target. Missing mappings
    /// are errors for that target only.
    pub fn validate(&self, manifest: &PlatformManifest, target: Target) -> Vec<BindingIssue> {
        let mut issues = Vec::new();
        let mut error = |path: String, message: String| {
            issues.push(BindingIssue {
                severity: Severity::Error,
                path,
                message,
            });
        };
        let store_target = matches!(target, Target::Ios | Target::Android);

        // Products and placements.
        if store_target {
            for product in &manifest.products {
                let binding = self.products.get(&product.key);
                let id = binding.and_then(|b| match target {
                    Target::Ios => b.ios.as_deref(),
                    _ => b.android.as_deref(),
                });
                match id {
                    None => error(
                        format!("products.{}.{}", product.key, target.name()),
                        format!("product {} has no {} store id", product.key, target.name()),
                    ),
                    Some(id) if id.is_empty() || id.len() > MAX_ID_BYTES => error(
                        format!("products.{}.{}", product.key, target.name()),
                        "store product ids are 1 to 128 bytes".into(),
                    ),
                    Some(_) => {}
                }
                if let Some(option) = binding.and_then(|b| b.purchase_option_id.as_deref())
                    && (option.is_empty() || option.len() > MAX_ID_BYTES)
                {
                    error(
                        format!("products.{}.purchase_option_id", product.key),
                        "purchase_option_id is at most 128 bytes".into(),
                    );
                }
            }
            for placement in &manifest.placements {
                let units = self.units(&placement.key, target.platform());
                for slot in SLOTS {
                    let id = units.and_then(|u| u.get(slot));
                    let path = format!("placements.{}.{}.{}", placement.key, target.name(), slot);
                    let must_test = matches!(slot, "dev" | "lab" | "panel");
                    match id {
                        None => error(
                            path,
                            format!("placement {} has no {slot} unit", placement.key),
                        ),
                        Some(id) if id.is_empty() || id.len() > MAX_ID_BYTES => {
                            error(path, "ad unit ids are 1 to 128 bytes".into());
                        }
                        Some(id) if must_test && !is_published_test_unit(id) => error(
                            path,
                            format!(
                                "the {slot} slot must use Google's published test units, not a live id"
                            ),
                        ),
                        Some(id) if !must_test && is_published_test_unit(id) => error(
                            path,
                            format!(
                                "the {slot} slot must use a live unit, not a published test unit"
                            ),
                        ),
                        Some(_) => {}
                    }
                }
            }
        }

        // Test devices.
        for (channel, ids) in [
            ("internal", &self.test_device_ids.internal),
            ("store", &self.test_device_ids.store),
        ] {
            if ids.len() > MAX_TEST_DEVICES
                || ids
                    .iter()
                    .any(|id| id.is_empty() || id.len() > MAX_TEST_DEVICE_BYTES)
            {
                error(
                    format!("test_device_ids.{channel}"),
                    "at most 32 test device ids of 1 to 64 bytes".into(),
                );
            }
        }

        // URLs.
        for url in &manifest.urls {
            if !self.urls.contains_key(&url.0) {
                error(
                    format!("urls.{}", url.0),
                    format!("url key {} is not mapped", url.0),
                );
            }
        }
        for (key, url) in self
            .urls
            .iter()
            .map(|(k, v)| (format!("urls.{k}"), v))
            .chain(self.time_url.iter().map(|v| ("time_url".to_owned(), v)))
            .chain(
                self.analytics
                    .endpoint
                    .iter()
                    .map(|v| ("analytics.endpoint".to_owned(), v)),
            )
        {
            if !url.starts_with("https://") || url.len() > MAX_URL_BYTES {
                error(key, "URLs are HTTPS and at most 512 bytes".into());
            }
        }

        // Notification channels.
        for channel in &manifest.notification_channels {
            if self
                .notifications
                .channels
                .get(&channel.key)
                .is_none_or(|n| n.is_empty())
            {
                error(
                    format!("notifications.channels.{}", channel.key),
                    format!("notification channel {} has no display name", channel.key),
                );
            }
        }

        // Policy inputs.
        if let Some(purposes) = Some(&self.consent.analytics_purposes)
            && (purposes.is_empty() || purposes.iter().any(|p| !(1..=10).contains(p)))
        {
            error(
                "consent.analytics_purposes".into(),
                "TCF purposes are numbers 1 to 10".into(),
            );
        }
        if self
            .consent
            .sheet_text
            .as_ref()
            .is_some_and(|t| t.len() > MAX_SHEET_TEXT_BYTES)
        {
            error("consent.sheet_text".into(), "at most 4 KiB".into());
        }
        if target == Target::Web
            && self
                .consent
                .sheet_text
                .as_ref()
                .is_none_or(|t| t.is_empty())
        {
            error(
                "consent.sheet_text".into(),
                "the browser host's consent sheet needs its text".into(),
            );
        }
        if target == Target::Web && self.consent.sheet_regime.is_none() {
            error(
                "consent.sheet_regime".into(),
                "the browser host's consent sheet needs its regime".into(),
            );
        }
        if self.analytics.provider == AnalyticsProvider::FirstParty {
            if target != Target::Web {
                error(
                    "analytics.provider".into(),
                    "first_party analytics is for the browser host only".into(),
                );
            }
            if self.analytics.endpoint.is_none() {
                error(
                    "analytics.endpoint".into(),
                    "first_party analytics needs an endpoint".into(),
                );
            }
        }
        if target == Target::Ios {
            if self.att.usage.as_ref().is_none_or(|u| u.is_empty()) {
                error("att.usage".into(), "iOS needs the ATT usage string".into());
            }
            if self
                .att
                .usage
                .as_ref()
                .is_some_and(|u| u.len() > MAX_USAGE_BYTES)
                || self
                    .att
                    .markdown_usage
                    .as_ref()
                    .is_some_and(|u| u.len() > MAX_USAGE_BYTES)
            {
                error("att".into(), "ATT strings are at most 1 KiB".into());
            }
        }
        if let Some(id) = &self.app_store_id
            && (id.is_empty()
                || id.len() > MAX_APP_STORE_ID_BYTES
                || !id.bytes().all(|b| b.is_ascii_digit()))
        {
            error(
                "app_store_id".into(),
                "digits only, at most 16 bytes".into(),
            );
        }
        if self
            .play_license_key
            .as_ref()
            .is_some_and(|k| k.len() > MAX_LICENSE_KEY_BYTES)
        {
            error("play_license_key".into(), "at most 1 KiB".into());
        }

        // Reserved analytics names (Firebase only).
        if self.analytics.provider == AnalyticsProvider::Firebase {
            for event in &manifest.analytics {
                if is_reserved_firebase_event(&event.name) {
                    error(
                        format!("analytics.{}", event.name),
                        format!("event name {} is reserved by Firebase", event.name),
                    );
                }
                for param in &event.params {
                    if FIREBASE_RESERVED_PREFIXES
                        .iter()
                        .any(|p| param.name.starts_with(p))
                    {
                        error(
                            format!("analytics.{}.{}", event.name, param.name),
                            format!("parameter name {} is reserved by Firebase", param.name),
                        );
                    }
                }
            }
            for property in &manifest.user_properties {
                if is_reserved_firebase_property(&property.name) {
                    error(
                        format!("user_properties.{}", property.name),
                        format!("user property {} is reserved by Firebase", property.name),
                    );
                }
            }
        }

        // Warnings the doctor reports without failing.
        let mut push_warning = |path: &str, message: &str| {
            issues.push(BindingIssue {
                severity: Severity::Warning,
                path: path.into(),
                message: message.into(),
            });
        };
        if target == Target::Ios && self.att.markdown_usage.is_none() {
            push_warning(
                "att.markdown_usage",
                "iOS shows the full-page ATT sheet in some EU countries; add att.markdown_usage",
            );
        }
        if target == Target::Android && manifest.purchases_require_verification {
            push_warning(
                "purchases_require_verification",
                "Play signature verification is unproven until MH-13's licenceTesterPurchaseVerifies passes on a phone",
            );
        }
        if self
            .remote_config
            .minimum_fetch_interval_s
            .is_some_and(|s| s < MIN_RELEASE_FETCH_INTERVAL_S)
        {
            push_warning(
                "remote_config.minimum_fetch_interval_s",
                "below 3,600 s is allowed on dev and lab only; panel, internal and store builds raise it",
            );
        }
        issues
    }

    /// Whether the manifest's rewarded placements all resolve on `platform` for a build.
    pub fn ads_configured(
        &self,
        manifest: &PlatformManifest,
        platform: Platform,
        profile: Profile,
        channel: Channel,
    ) -> bool {
        let mut rewarded = manifest
            .placements
            .iter()
            .filter(|p| p.format == AdFormat::Rewarded)
            .peekable();
        rewarded.peek().is_none()
            || rewarded.any(|p| {
                self.resolve_unit(&p.key, platform, profile, channel)
                    .is_some()
            })
    }
}
