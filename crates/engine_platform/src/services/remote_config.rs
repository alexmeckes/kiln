//! Remote config: per-key validation of a snapshot, staged activation, typed reads with
//! manifest defaults, and experiment variants.
//!
//! A snapshot **stages**. `Explicit` activation (the default) waits for
//! [`activate_staged_config`]; `NextSession` activation is applied by the `host.session`
//! path of admission, which calls the same function. A value that fails its key's type, an
//! undeclared key and an undeclared experiment or variant are dropped from the snapshot
//! with one `config_invalid` receipt, so reads of that key fall back to its default.
use crate::manifest::{ConfigKey, ConfigType, ConfigValue, PlatformManifest};
use crate::state::{Ctx, PlatformState};
use crate::wire::{ReceiptCode, RemoteConfigSnapshot, text_ok_chars};
use engine_numeric::BigNum;
use serde_json::Value;

/// A `Big` config value: canonical BigNum text only.
fn canonical_big(text: &str) -> Option<BigNum> {
    BigNum::parse_lenient(text)
        .ok()
        .filter(|value| value.to_canonical() == text)
}

/// Whether `value` is a legal value of a key of type `ty`: `Bool` a boolean; `Int` a JSON
/// integer within its bounds; `Number` a finite number within its bounds; `Text` a string
/// of at most `max_len` characters (in `allowed` when listed); `Big` canonical BigNum text
/// within its bounds.
pub fn value_fits(ty: &ConfigType, value: &Value) -> bool {
    match (ty, value) {
        (ConfigType::Bool, Value::Bool(_)) => true,
        (ConfigType::Int { min, max }, Value::Number(number)) => number
            .as_i64()
            .is_some_and(|value| (*min..=*max).contains(&value)),
        (ConfigType::Number { min, max }, Value::Number(number)) => number
            .as_f64()
            .is_some_and(|value| value.is_finite() && *min <= value && value <= *max),
        (ConfigType::Text { max_len, allowed }, Value::String(text)) => {
            text_ok_chars(text, usize::from(*max_len))
                && allowed.as_ref().is_none_or(|list| list.contains(text))
        }
        (ConfigType::Big { min, max }, Value::String(text)) => {
            canonical_big(text).is_some_and(|value| *min <= value && value <= *max)
        }
        _ => false,
    }
}

/// `remote_config.snapshot`: drop what fails the manifest (one `config_invalid` receipt
/// naming the keys) and stage the rest. Never activates.
pub fn apply_remote_config_snapshot(ctx: &mut Ctx, mut data: RemoteConfigSnapshot) {
    let manifest = ctx.manifest;
    let mut invalid: Vec<String> = Vec::new();
    data.values.retain(|key, value| {
        let fits = manifest
            .remote_config
            .iter()
            .find(|declared| &declared.key == key)
            .is_some_and(|declared| value_fits(&declared.ty, value));
        if !fits {
            invalid.push(key.clone());
        }
        fits
    });
    data.experiments.retain(|key, variant| {
        let fits = manifest
            .experiments
            .iter()
            .find(|declared| &declared.key == key)
            .is_some_and(|declared| declared.variants.contains(variant));
        if !fits {
            invalid.push(key.clone());
        }
        fits
    });
    if !invalid.is_empty() {
        let detail = format!("{} invalid: {}", invalid.len(), invalid.join(","));
        ctx.push_receipt(
            "remote_config.snapshot",
            ReceiptCode::ConfigInvalid,
            &detail,
        );
    }
    ctx.state.facts.remote_config.staged = Some(data);
}

/// Read-only typed access to the active remote-config snapshot. Every getter returns the
/// active value when the snapshot holds a valid one for the key, else the manifest default;
/// `None` only for an undeclared key or a getter of the wrong type for the key.
pub struct ConfigView<'a> {
    pub state: &'a PlatformState,
    pub manifest: &'a PlatformManifest,
}
impl<'a> ConfigView<'a> {
    /// The active snapshot's revision, if one is active.
    pub fn revision(&self) -> Option<&str> {
        self.state
            .facts
            .remote_config
            .active
            .as_ref()
            .map(|snapshot| snapshot.revision.as_str())
    }
    /// The declaration and the active value that still fits it. Admission validated the
    /// value, but a restored snapshot may predate the build's manifest.
    fn pick(&self, key: &str) -> Option<(&'a ConfigKey, Option<&'a Value>)> {
        let declared = self
            .manifest
            .remote_config
            .iter()
            .find(|declared| declared.key == key)?;
        let live = self
            .state
            .facts
            .remote_config
            .active
            .as_ref()
            .and_then(|snapshot| snapshot.values.get(key))
            .filter(|value| value_fits(&declared.ty, value));
        Some((declared, live))
    }
    pub fn bool(&self, key: &str) -> Option<bool> {
        match self.pick(key)? {
            (
                ConfigKey {
                    default: ConfigValue::Bool(default),
                    ..
                },
                live,
            ) => Some(live.and_then(Value::as_bool).unwrap_or(*default)),
            _ => None,
        }
    }
    pub fn int(&self, key: &str) -> Option<i64> {
        match self.pick(key)? {
            (
                ConfigKey {
                    default: ConfigValue::Int(default),
                    ..
                },
                live,
            ) => Some(live.and_then(Value::as_i64).unwrap_or(*default)),
            _ => None,
        }
    }
    pub fn number(&self, key: &str) -> Option<f64> {
        match self.pick(key)? {
            (
                ConfigKey {
                    default: ConfigValue::Number(default),
                    ..
                },
                live,
            ) => Some(live.and_then(Value::as_f64).unwrap_or(*default)),
            _ => None,
        }
    }
    pub fn text(&self, key: &str) -> Option<&'a str> {
        match self.pick(key)? {
            (
                ConfigKey {
                    default: ConfigValue::Text(default),
                    ..
                },
                live,
            ) => Some(live.and_then(Value::as_str).unwrap_or(default)),
            _ => None,
        }
    }
    pub fn big(&self, key: &str) -> Option<BigNum> {
        match self.pick(key)? {
            (
                ConfigKey {
                    default: ConfigValue::Big(default),
                    ..
                },
                live,
            ) => Some(
                live.and_then(Value::as_str)
                    .and_then(canonical_big)
                    .unwrap_or(*default),
            ),
            _ => None,
        }
    }
}
pub fn config<'a>(state: &'a PlatformState, manifest: &'a PlatformManifest) -> ConfigView<'a> {
    ConfigView { state, manifest }
}

/// Promote the staged snapshot to active. True when something was activated.
pub fn activate_staged_config(ctx: &mut Ctx) -> bool {
    let facts = &mut ctx.state.facts.remote_config;
    match facts.staged.take() {
        Some(snapshot) => {
            facts.active = Some(snapshot);
            true
        }
        None => false,
    }
}

/// The variant of an experiment: the active snapshot's value for a declared experiment
/// when it names a declared variant, else the experiment's default; `""` for an undeclared
/// key.
pub fn experiment<'a>(
    state: &'a PlatformState,
    manifest: &'a PlatformManifest,
    key: &str,
) -> &'a str {
    let Some(declared) = manifest.experiments.iter().find(|e| e.key == key) else {
        return "";
    };
    state
        .facts
        .remote_config
        .active
        .as_ref()
        .and_then(|snapshot| snapshot.experiments.get(key))
        .filter(|variant| declared.variants.contains(variant))
        .map_or(declared.default.as_str(), String::as_str)
}
