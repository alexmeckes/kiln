//! The game's manifest of keys (simulation identity) and its registration-time validation.
//!
//! The manifest registers as the `engine.platform_manifest@1` extension, so it is part of
//! catalog identity. Store product ids and ad unit ids are host bindings, never here.
use crate::wire::{
    AdFormat, Envelope, MAX_CONFIG_TEXT_CHARS, MAX_ENVELOPE_BYTES, MAX_INT, key_ok, text_ok,
    text_ok_chars,
};
use engine_numeric::BigNum;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductKind {
    Consumable,
    NonConsumable,
    AutoRenewable,
    NonRenewing,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Product {
    pub key: String,
    pub kind: ProductKind,
    pub max_quantity: u8,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub key: String,
    pub format: AdFormat,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ConfigType {
    Bool,
    Int {
        min: i64,
        max: i64,
    },
    Number {
        min: f64,
        max: f64,
    },
    Text {
        max_len: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed: Option<Vec<String>>,
    },
    Big {
        min: BigNum,
        max: BigNum,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ConfigValue {
    Bool(bool),
    Int(i64),
    Number(f64),
    Text(String),
    Big(BigNum),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigKey {
    pub key: String,
    pub ty: ConfigType,
    pub default: ConfigValue,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activation {
    /// The game activates a staged snapshot at a safe moment.
    #[default]
    Explicit,
    /// A staged snapshot activates at the next `host.session`.
    NextSession,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Experiment {
    pub key: String,
    pub variants: Vec<String>,
    pub default: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamType {
    Bool,
    Int,
    Number,
    Enum(Vec<String>),
    Text { max: u8 },
    Big,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsParam {
    pub name: String,
    pub ty: ParamType,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsEvent {
    pub name: String,
    pub params: Vec<AnalyticsParam>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PropertyType {
    Enum(Vec<String>),
    Text { max: u8 },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropertyDecl {
    pub name: String,
    pub ty: PropertyType,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Importance {
    Low,
    Default,
    High,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub key: String,
    pub importance: Importance,
}
/// A URL key (`privacy_policy`, `terms`, `support`, ...); the HTTPS URL is a host binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UrlKey(pub String);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentPolicy {
    /// Whether the consent form may show at launch.
    pub gather_on_launch: bool,
}

/// The game's keys. Registered by [`crate::install`] after [`PlatformManifest::validate`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformManifest {
    pub products: Vec<Product>,
    pub placements: Vec<Placement>,
    pub remote_config: Vec<ConfigKey>,
    pub config_activation: Activation,
    pub experiments: Vec<Experiment>,
    pub analytics: Vec<AnalyticsEvent>,
    pub user_properties: Vec<PropertyDecl>,
    pub notification_channels: Vec<Channel>,
    pub urls: Vec<UrlKey>,
    pub purchases_require_verification: bool,
    pub consent: ConsentPolicy,
}

const RESERVED_PREFIX: &str = "engine_";
/// The longest spelling of a finite `f64` in serde_json (`-1.2345678901234567e-308`).
const WORST_NUMBER: f64 = -1.2345678901234567e-308;
/// The longest canonical BigNum spelling (the type's schema `maxLength` is 40).
const WORST_BIG_LEN: usize = 37;
/// A four-byte code point: the worst per-character cost of control-free text.
const WORST_CHAR: char = '\u{1F600}';

impl PlatformManifest {
    /// Check every pattern, count and cross-reference, then the worst-case encodings.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_keys()?;
        self.validate_config()?;
        self.validate_analytics()?;
        self.check_fact_sizes()
    }

    fn validate_keys(&self) -> Result<(), String> {
        count("products", self.products.len(), 64)?;
        count("placements", self.placements.len(), 32)?;
        count("remote_config", self.remote_config.len(), 128)?;
        count("experiments", self.experiments.len(), 16)?;
        count("analytics", self.analytics.len(), 64)?;
        count("user_properties", self.user_properties.len(), 16)?;
        count("notification_channels", self.notification_channels.len(), 8)?;
        count("urls", self.urls.len(), 8)?;
        let mut seen = BTreeSet::new();
        for product in &self.products {
            key("product", &product.key, 48, &mut seen)?;
            if !(1..=10).contains(&product.max_quantity) {
                return Err(format!(
                    "product {}: max_quantity must be 1..=10",
                    product.key
                ));
            }
        }
        let mut seen = BTreeSet::new();
        for placement in &self.placements {
            key("placement", &placement.key, 48, &mut seen)?;
        }
        let mut seen = BTreeSet::new();
        for channel in &self.notification_channels {
            key("notification channel", &channel.key, 48, &mut seen)?;
        }
        let mut seen = BTreeSet::new();
        for url in &self.urls {
            key("url", &url.0, 48, &mut seen)?;
        }
        let mut seen = BTreeSet::new();
        for experiment in &self.experiments {
            key("experiment", &experiment.key, 48, &mut seen)?;
            if !(2..=8).contains(&experiment.variants.len()) {
                return Err(format!(
                    "experiment {}: 2..=8 variants required",
                    experiment.key
                ));
            }
            let mut variants = BTreeSet::new();
            for variant in &experiment.variants {
                if variant.is_empty() || !text_ok(variant, 48) || !variants.insert(variant) {
                    return Err(format!(
                        "experiment {}: variants are unique, non-empty and at most 48 bytes",
                        experiment.key
                    ));
                }
            }
            if !experiment.variants.contains(&experiment.default) {
                return Err(format!(
                    "experiment {}: default must be a variant",
                    experiment.key
                ));
            }
        }
        Ok(())
    }

    fn validate_config(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for entry in &self.remote_config {
            key("remote config key", &entry.key, 48, &mut seen)?;
            let bad = |why: &str| Err(format!("remote config {}: {why}", entry.key));
            match (&entry.ty, &entry.default) {
                (ConfigType::Bool, ConfigValue::Bool(_)) => {}
                (ConfigType::Int { min, max }, ConfigValue::Int(value)) => {
                    let limit = MAX_INT as i64;
                    if min > max || min.abs() > limit || max.abs() > limit {
                        return bad("Int bounds must satisfy min <= max within +-(2^53-1)");
                    }
                    if value < min || value > max {
                        return bad("default outside its bounds");
                    }
                }
                (ConfigType::Number { min, max }, ConfigValue::Number(value)) => {
                    let limit = MAX_INT as f64;
                    if !(min.is_finite() && max.is_finite() && value.is_finite())
                        || min > max
                        || min.abs() > limit
                        || max.abs() > limit
                        || value.abs() > limit
                    {
                        return bad("Number bounds must be finite, ordered and within 2^53-1");
                    }
                    if value < min || value > max {
                        return bad("default outside its bounds");
                    }
                }
                (ConfigType::Text { max_len, allowed }, ConfigValue::Text(value)) => {
                    if !(1..=MAX_CONFIG_TEXT_CHARS).contains(&usize::from(*max_len))
                        || !text_ok_chars(value, *max_len as usize)
                    {
                        return bad("Text max_len must be 1..=256 and the default must fit it");
                    }
                    if let Some(allowed) = allowed {
                        if allowed.is_empty() || allowed.len() > 16 {
                            return bad("allowed lists hold 1..=16 values");
                        }
                        let mut unique = BTreeSet::new();
                        for item in allowed {
                            if !text_ok(item, 64)
                                || !text_ok_chars(item, *max_len as usize)
                                || !unique.insert(item)
                            {
                                return bad(
                                    "allowed values are unique, at most 64 bytes and within max_len",
                                );
                            }
                        }
                        if !allowed.contains(value) {
                            return bad("default must be an allowed value");
                        }
                    }
                }
                (ConfigType::Big { min, max }, ConfigValue::Big(value)) => {
                    if min > max {
                        return bad("Big bounds must satisfy min <= max");
                    }
                    if value < min || value > max {
                        return bad("default outside its bounds");
                    }
                }
                _ => return bad("default does not match its type"),
            }
        }
        Ok(())
    }

    fn validate_analytics(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for event in &self.analytics {
            key("analytics event", &event.name, 40, &mut seen)?;
            count(
                &format!("analytics event {} params", event.name),
                event.params.len(),
                25,
            )?;
            let mut params = BTreeSet::new();
            for param in &event.params {
                key("analytics param", &param.name, 40, &mut params)?;
                match &param.ty {
                    ParamType::Enum(values) => values_ok(&param.name, values, 36)?,
                    ParamType::Text { max } if !(1..=64).contains(max) => {
                        return Err(format!(
                            "analytics param {}: Text max is 1..=64",
                            param.name
                        ));
                    }
                    _ => {}
                }
            }
        }
        let mut seen = BTreeSet::new();
        for property in &self.user_properties {
            key("user property", &property.name, 24, &mut seen)?;
            match &property.ty {
                PropertyType::Enum(values) => values_ok(&property.name, values, 36)?,
                PropertyType::Text { max } if !(1..=36).contains(max) => {
                    return Err(format!(
                        "user property {}: Text max is 1..=36",
                        property.name
                    ));
                }
                PropertyType::Text { .. } => {}
            }
        }
        Ok(())
    }

    /// Worst-case serialized envelope sizes of the three facts the manifest can inflate.
    pub fn worst_case_fact_sizes(&self) -> [(&'static str, usize); 3] {
        [
            ("remote_config.snapshot", self.worst_config_snapshot()),
            ("purchases.catalog", self.worst_catalog()),
            ("purchases.entitlements", self.worst_entitlements()),
        ]
    }

    fn check_fact_sizes(&self) -> Result<(), String> {
        for (fact, size) in self.worst_case_fact_sizes() {
            if size > MAX_ENVELOPE_BYTES {
                return Err(format!(
                    "{fact}: worst-case encoding is {size} bytes, over the {MAX_ENVELOPE_BYTES}-byte envelope"
                ));
            }
        }
        Ok(())
    }

    /// Over the declared value space: each key's longest value of its type (a `Text` key's
    /// longest allowed value, or `max_len` four-byte characters) and each experiment's
    /// declared variant with the longest JSON encoding. A host value outside that space is
    /// invalid for its key, so it never needs to fit.
    fn worst_config_snapshot(&self) -> usize {
        let mut values = serde_json::Map::new();
        for entry in &self.remote_config {
            values.insert(entry.key.clone(), worst_config_value(&entry.ty));
        }
        let experiments: BTreeMap<&str, &str> = self
            .experiments
            .iter()
            .map(|experiment| {
                let longest = experiment
                    .variants
                    .iter()
                    .max_by_key(|variant| json_len(variant))
                    .map_or("", String::as_str);
                (experiment.key.as_str(), longest)
            })
            .collect();
        envelope_size(
            "remote_config.snapshot",
            json!({
                "revision": "\"".repeat(64),
                "fetched_utc_ms": MAX_INT,
                "source": "network",
                "values": values,
                "experiments": experiments,
            }),
        )
    }

    fn worst_catalog(&self) -> usize {
        let products: Vec<Value> = self
            .products
            .iter()
            .map(|product| {
                json!({
                    "product": product.key,
                    "available": false,
                    "display_price": "\"".repeat(32),
                    "currency": "USD",
                    "price_micros": MAX_INT,
                    "title": "\"".repeat(96),
                })
            })
            .collect();
        envelope_size("purchases.catalog", json!({ "products": products }))
    }

    fn worst_entitlements(&self) -> usize {
        let items: Vec<Value> = self
            .products
            .iter()
            .map(|product| {
                json!({
                    "product": product.key,
                    "state": "billing_retry",
                    "original_transaction_id": "a".repeat(128),
                    "expires_utc_ms": MAX_INT,
                    "ownership": "family_shared",
                })
            })
            .collect();
        envelope_size(
            "purchases.entitlements",
            json!({
                "complete": false,
                "basis_serial": MAX_INT,
                "as_of_utc_ms": MAX_INT,
                "items": items,
            }),
        )
    }
}

fn count(what: &str, len: usize, max: usize) -> Result<(), String> {
    if len > max {
        Err(format!("{what}: {len} exceeds the bound of {max}"))
    } else {
        Ok(())
    }
}

/// A manifest key: pattern, `engine_` refusal and uniqueness.
fn key(what: &str, value: &str, max_len: usize, seen: &mut BTreeSet<String>) -> Result<(), String> {
    if !key_ok(value, max_len) {
        return Err(format!(
            "{what} {value:?} must match ^[a-z][a-z0-9_]{{0,{}}}$",
            max_len - 1
        ));
    }
    if value.starts_with(RESERVED_PREFIX) {
        return Err(format!(
            "{what} {value:?}: keys starting {RESERVED_PREFIX} are reserved for the engine"
        ));
    }
    if !seen.insert(value.to_owned()) {
        return Err(format!("{what} {value:?} is declared twice"));
    }
    Ok(())
}

fn values_ok(name: &str, values: &[String], max_bytes: usize) -> Result<(), String> {
    let mut unique = BTreeSet::new();
    if values.is_empty()
        || values.len() > 16
        || values
            .iter()
            .any(|value| value.is_empty() || !text_ok(value, max_bytes) || !unique.insert(value))
    {
        return Err(format!(
            "{name}: Enum holds 1..=16 unique values of 1..={max_bytes} bytes"
        ));
    }
    Ok(())
}

/// The longest value a key of this type can take on the wire, as serde_json spells it.
fn worst_config_value(ty: &ConfigType) -> Value {
    match ty {
        ConfigType::Bool => json!(false),
        ConfigType::Int { min, max } => {
            let longest = if min.to_string().len() >= max.to_string().len() {
                min
            } else {
                max
            };
            json!(longest)
        }
        ConfigType::Number { .. } => json!(WORST_NUMBER),
        ConfigType::Text { max_len, allowed } => match allowed {
            Some(values) => json!(
                values
                    .iter()
                    .max_by_key(|value| json_len(value))
                    .cloned()
                    .unwrap_or_default()
            ),
            None => json!(WORST_CHAR.to_string().repeat(*max_len as usize)),
        },
        ConfigType::Big { .. } => json!("9".repeat(WORST_BIG_LEN)),
    }
}
fn json_len(text: &str) -> usize {
    serde_json::to_string(text).map_or(0, |encoded| encoded.len())
}

/// Serialized size of an envelope carrying `data`, exactly as the wire encodes it.
fn envelope_size(kind: &str, data: Value) -> usize {
    let envelope = Envelope {
        v: 1,
        session: Uuid::nil(),
        kind: kind.to_owned(),
        instance: None,
        seq: None,
        data,
    };
    serde_json::to_vec(&envelope).map_or(usize::MAX, |bytes| bytes.len())
}

/// Sorted key lists of a manifest, for the per-tick membership merges.
#[derive(Clone, Debug, Default)]
pub struct ManifestIndex {
    pub products: Vec<String>,
    pub placements: Vec<String>,
    pub config_keys: Vec<String>,
    pub experiments: Vec<String>,
    pub user_properties: Vec<String>,
    pub channels: Vec<String>,
    pub urls: Vec<String>,
}
impl ManifestIndex {
    pub fn new(manifest: &PlatformManifest) -> Self {
        fn sorted<'a>(keys: impl Iterator<Item = &'a String>) -> Vec<String> {
            let mut keys: Vec<String> = keys.cloned().collect();
            keys.sort();
            keys
        }
        Self {
            products: sorted(manifest.products.iter().map(|p| &p.key)),
            placements: sorted(manifest.placements.iter().map(|p| &p.key)),
            config_keys: sorted(manifest.remote_config.iter().map(|k| &k.key)),
            experiments: sorted(manifest.experiments.iter().map(|e| &e.key)),
            user_properties: sorted(manifest.user_properties.iter().map(|p| &p.name)),
            channels: sorted(manifest.notification_channels.iter().map(|c| &c.key)),
            urls: sorted(manifest.urls.iter().map(|u| &u.0)),
        }
    }
}
