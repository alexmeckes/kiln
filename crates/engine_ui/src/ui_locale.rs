//! Explicit, bounded locale dictionaries. Resolution reports retain the selected
//! and used locale so fallback and missing-key failures are inspectable by agents.
use engine_core::{Component, EngineBuilder, EngineWorld, InputMessage, TickContext};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

use crate::{UI, UI_TEXT, UiElement, UiText};

pub const UI_LOCALE: &str = "engine.ui_locale@1";
pub const UI_LOCALE_STATE: &str = "engine.ui_locale_state@1";
pub const UI_LOCALIZED: &str = "engine.ui_localized@1";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum UiMessage {
    Text(String),
    Plural(UiPluralTemplate),
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiPluralTemplate {
    pub count: String,
    pub forms: BTreeMap<String, String>,
}
impl From<String> for UiMessage {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}
impl From<&str> for UiMessage {
    fn from(value: &str) -> Self {
        Self::Text(value.into())
    }
}
fn plural_rules(language: &str) -> Result<intl_pluralrules::PluralRules, String> {
    let locale: unic_langid::LanguageIdentifier =
        language.parse().map_err(|_| "Invalid plural locale")?;
    intl_pluralrules::PluralRules::create(
        locale.clone(),
        intl_pluralrules::PluralRuleType::CARDINAL,
    )
    .or_else(|_| {
        intl_pluralrules::PluralRules::create(
            unic_langid::LanguageIdentifier::from_parts(locale.language, None, None, &[]),
            intl_pluralrules::PluralRuleType::CARDINAL,
        )
    })
    .map_err(|_| format!("No pinned cardinal plural rules for {language}"))
}
pub const UI_LOCALE_CHANNEL: &str = "engine.ui.locale@1";

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiLocale {
    pub initial: String,
    #[serde(default)]
    pub fallbacks: Vec<String>,
    pub dictionaries: BTreeMap<String, BTreeMap<String, UiMessage>>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiLocaleState {
    pub selected: String,
    pub revision: u64,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiLocalized {
    pub catalog: String,
    pub key: String,
    #[serde(default)]
    pub arguments: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiLocalizationReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plural_category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plural_form: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plural_rules_locale: Option<String>,
    pub catalog: String,
    pub key: String,
    pub selected: String,
    pub resolved: String,
    pub used_fallback: bool,
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiLocaleEdit {
    pub expected_revision: u64,
    pub selected: String,
}

fn name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn template_arguments(template: &str) -> Result<BTreeSet<String>, String> {
    let mut keys = BTreeSet::new();
    let mut remaining = template;
    while let Some(open) = remaining.find('{') {
        if remaining[..open].contains('}') {
            return Err("Unmatched localization brace".into());
        }
        let tail = &remaining[open + 1..];
        let end = tail.find('}').ok_or("Unmatched localization brace")?;
        if !name(&tail[..end]) {
            return Err("Interpolation requires a bounded named argument".into());
        }
        keys.insert(tail[..end].into());
        remaining = &tail[end + 1..];
    }
    if remaining.contains('}') {
        return Err("Unmatched localization brace".into());
    }
    Ok(keys)
}

pub fn validate_ui_locale(locale: &UiLocale) -> Result<(), String> {
    if locale.dictionaries.is_empty()
        || locale.dictionaries.len() > 16
        || locale.fallbacks.len() > 4
        || !locale.dictionaries.contains_key(&locale.initial)
        || locale
            .fallbacks
            .iter()
            .any(|key| !locale.dictionaries.contains_key(key))
        || locale.fallbacks.iter().collect::<BTreeSet<_>>().len() != locale.fallbacks.len()
    {
        return Err("Locale catalog requires 1..16 dictionaries, known initial locale and at most 4 unique fallbacks".into());
    }
    let mut bytes = 0;
    for (language, dictionary) in &locale.dictionaries {
        if !name(language) || dictionary.len() > 512 {
            return Err("Invalid locale name or dictionary exceeds 512 keys".into());
        }
        for (key, value) in dictionary {
            let templates: Vec<&str> = match value {
                UiMessage::Text(text) => vec![text],
                UiMessage::Plural(plural) => {
                    plural_rules(language)?;
                    if !name(&plural.count)
                        || !plural.forms.contains_key("other")
                        || plural.forms.keys().any(|k| {
                            !["zero", "one", "two", "few", "many", "other"].contains(&k.as_str())
                        })
                    {
                        return Err("Plural template needs named count, required other and known cardinal categories".into());
                    }
                    let mut expected = None;
                    for template in plural.forms.values() {
                        let mut args = template_arguments(template)?;
                        args.insert(plural.count.clone());
                        if expected.as_ref().is_some_and(|old| old != &args) {
                            return Err("Plural forms must use the same named arguments (count may be implicit)".into());
                        }
                        expected = Some(args);
                    }
                    plural.forms.values().map(String::as_str).collect()
                }
            };
            for template in templates {
                bytes += key.len() + template.len();
                if !name(key) || template.len() > 4096 || bytes > 256 * 1024 {
                    return Err("Locale catalog key,template or256KiB budget exceeded".into());
                }
                template_arguments(template)?;
            }
        }
    }
    Ok(())
}
pub fn validate_ui_localized(localized: &UiLocalized) -> Result<(), String> {
    if !name(&localized.key)
        || localized.catalog.len() != 36
        || localized.arguments.len() > 16
        || localized
            .arguments
            .iter()
            .any(|(key, value)| !name(key) || value.len() > 1024)
    {
        Err(
            "Localized text needs a catalog UUID, bounded key and at most 16 bounded arguments"
                .into(),
        )
    } else {
        Ok(())
    }
}
pub fn resolve_localized_text(
    catalog: &UiLocale,
    selected: &str,
    localized: &UiLocalized,
) -> Result<UiLocalizationReport, String> {
    validate_ui_locale(catalog)?;
    validate_ui_localized(localized)?;
    if !catalog.dictionaries.contains_key(selected) {
        return Err("Selected locale is absent".into());
    }
    let (resolved, template) = std::iter::once(selected)
        .chain(catalog.fallbacks.iter().map(String::as_str))
        .find_map(|language| {
            catalog.dictionaries[language]
                .get(&localized.key)
                .map(|value| (language, value))
        })
        .ok_or_else(|| {
            format!(
                "Localization key {} is absent from selected locale and fallbacks",
                localized.key
            )
        })?;
    let (template, plural_category, plural_form, count) = match template {
        UiMessage::Text(text) => (text, None, None, None),
        UiMessage::Plural(plural) => {
            let count = localized
                .arguments
                .get(&plural.count)
                .ok_or("Plural count argument missing")?;
            let n: u64 = count
                .parse()
                .map_err(|_| "Plural count must be a canonical unsigned integer string")?;
            if n > 9_007_199_254_740_991 || n.to_string() != *count {
                return Err("Plural count must be canonical and <=2^53-1".into());
            }
            let category = format!(
                "{:?}",
                plural_rules(resolved)?.select(n).map_err(str::to_string)?
            )
            .to_lowercase();
            let form = if plural.forms.contains_key(&category) {
                category.clone()
            } else {
                "other".into()
            };
            (
                &plural.forms[&form],
                Some(category),
                Some(form),
                Some(&plural.count),
            )
        }
    };
    let mut expected = template_arguments(template)?;
    if let Some(count) = count {
        expected.insert(count.clone());
    }
    if expected != localized.arguments.keys().cloned().collect() {
        return Err("Localization arguments must exactly match template placeholders".into());
    }
    // Expand one pass. Inserted arguments are literal text, never reparsed as templates.
    let mut text = String::new();
    let mut remaining = template.as_str();
    while let Some(open) = remaining.find('{') {
        let tail = &remaining[open + 1..];
        let close = tail.find('}').expect("Validated template");
        text.push_str(&remaining[..open]);
        text.push_str(&localized.arguments[&tail[..close]]);
        if text.len() > 8192 {
            return Err("Localized output exceeds 8192 bytes".into());
        }
        remaining = &tail[close + 1..];
    }
    text.push_str(remaining);
    if text.len() > 8192 {
        return Err("Localized output exceeds 8192 bytes".into());
    }
    let plural_rules_locale = if plural_category.is_some() {
        Some(plural_rules(resolved)?.get_locale().to_string())
    } else {
        None
    };
    Ok(UiLocalizationReport {
        plural_rules_locale,
        plural_category,
        plural_form,
        catalog: localized.catalog.clone(),
        key: localized.key.clone(),
        selected: selected.into(),
        resolved: resolved.into(),
        used_fallback: selected != resolved,
        text,
    })
}

pub fn scene_localization(scene: &Scene, id: &str) -> Result<Option<UiLocalizationReport>, String> {
    let Some(raw) = scene
        .entities
        .get(id)
        .and_then(|e| e.components.get(UI_LOCALIZED))
    else {
        return Ok(None);
    };
    let localized: UiLocalized = UiLocalized::deserialize(raw).map_err(|e| e.to_string())?;
    let entity = scene
        .entities
        .get(&localized.catalog)
        .ok_or("Localization catalog entity is absent")?;
    let catalog: UiLocale = UiLocale::deserialize(
        entity
            .components
            .get(UI_LOCALE)
            .ok_or("Localization catalog component is absent")?,
    )
    .map_err(|e| e.to_string())?;
    let state: Option<UiLocaleState> = entity
        .components
        .get(UI_LOCALE_STATE)
        .map(|value| UiLocaleState::deserialize(value).map_err(|e| e.to_string()))
        .transpose()?;
    resolve_localized_text(
        &catalog,
        state.as_ref().map_or(&catalog.initial, |s| &s.selected),
        &localized,
    )
    .map(Some)
}
pub fn world_localization(
    world: &EngineWorld,
    id: &str,
) -> Result<Option<UiLocalizationReport>, String> {
    world_localization_read(world, id)
}

pub(crate) fn world_localization_read<W: crate::ui_world_read::UiWorldRead>(
    world: &W,
    id: &str,
) -> Result<Option<UiLocalizationReport>, String> {
    let Some(localized) = world.get::<UiLocalized>(id)? else {
        return Ok(None);
    };
    let catalog = world
        .get::<UiLocale>(&localized.catalog)?
        .ok_or("Localization catalog is absent")?;
    let state = world.get::<UiLocaleState>(&localized.catalog)?;
    resolve_localized_text(
        catalog,
        state.map_or(&catalog.initial, |state| &state.selected),
        localized,
    )
    .map(Some)
}

pub fn ui_locale_message(entity: &str, edit: UiLocaleEdit) -> Result<InputMessage, String> {
    Ok(InputMessage {
        channel: UI_LOCALE_CHANNEL.into(),
        entity: entity.into(),
        payload: serde_json::to_value(edit).map_err(|e| e.to_string())?,
    })
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiLocale>(UI_LOCALE,json!({"description":"Explicit locale catalog. No implicit browser locale; ordered fallback, literal named interpolation and cardinal plural messages with pinned CLDR rules.","fields":{"initial":"known locale id","fallbacks":"up to 4 distinct known locale ids","dictionaries":"up to16 locale -> (up to512 key -> string or {count,forms:{one?,other,...}}) maps;256KiB total; cardinal CLDR37, exact locale then language rules; required other"}}),validate_ui_locale)?;
    builder.register_component::<UiLocaleState>(UI_LOCALE_STATE,json!({"scope":"runtime","requires":[UI_LOCALE],"fields":{"selected":"known locale id","revision":"integer 0..MAX_TICK"}}),|state|if name(&state.selected)&&state.revision<=engine_core::MAX_TICK{Ok(())}else{Err("Invalid locale state".into())})?;
    builder.register_component::<UiLocalized>(UI_LOCALIZED,json!({"requires":[UI],"entity_references":["/catalog"],"description":"Replaces plain UI label. Cannot coexist with resource binding or explicit rich text spans. {name} interpolations are literal strings.","fields":{"catalog":{"type":"string","format":"uuid"},"key":"bounded dictionary key","arguments":"up to 16 named literal string arguments"}}),validate_ui_localized)?;
    builder.enable_runtime_component_validation::<UiLocale>(UI_LOCALE, |_| true)?;
    builder.enable_runtime_component_hash::<UiLocale>(UI_LOCALE)?;
    builder.enable_runtime_component_validation::<UiLocaleState>(UI_LOCALE_STATE, |s| {
        crate::wire_u64(s.revision)
    })?;
    builder.enable_runtime_component_hash::<UiLocaleState>(UI_LOCALE_STATE)?;
    builder.enable_runtime_component_validation::<UiLocalized>(UI_LOCALIZED, |_| true)?;
    builder.enable_runtime_component_hash::<UiLocalized>(UI_LOCALIZED)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.ui_locale.scene@1", |scene| {
            scene
                .entities
                .iter()
                .filter_map(|(id, entity)| {
                    if !entity.components.contains_key(UI_LOCALIZED) {
                        return None;
                    }
                    let outcome = (|| {
                        let ui: UiElement = UiElement::deserialize(
                            entity
                                .components
                                .get(UI)
                                .ok_or("Localized label requires UI")?,
                        )
                        .map_err(|e| e.to_string())?;
                        let text: Option<UiText> = entity
                            .components
                            .get(UI_TEXT)
                            .map(|value| UiText::deserialize(value).map_err(|e| e.to_string()))
                            .transpose()?;
                        if ui.binding.is_some() || text.is_some_and(|text| !text.spans.is_empty()) {
                            return Err(
                                "Localized labels cannot combine bindings or explicit text spans"
                                    .into(),
                            );
                        }
                        // Every selectable locale must resolve before the scene is admitted.
                        let localized: UiLocalized =
                            UiLocalized::deserialize(&entity.components[UI_LOCALIZED])
                                .map_err(|e| e.to_string())?;
                        let catalog: UiLocale = UiLocale::deserialize(
                            scene
                                .entities
                                .get(&localized.catalog)
                                .and_then(|entity| entity.components.get(UI_LOCALE))
                                .ok_or("Localization catalog is absent")?,
                        )
                        .map_err(|e| e.to_string())?;
                        for selected in catalog.dictionaries.keys() {
                            resolve_localized_text(&catalog, selected, &localized)?;
                        }
                        scene_localization(scene, id)?;
                        Ok(())
                    })();
                    outcome.err().map(|error: String| {
                        Diagnostic::new(
                            "ui_localization",
                            format!("/entities/{id}/components/{UI_LOCALIZED}"),
                            error,
                        )
                    })
                })
                .collect()
        })?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_watch(
            "engine.ui_locale.scene@1",
            &[UI_LOCALIZED, UI_LOCALE, UI_LOCALE_STATE, UI, UI_TEXT],
            &[],
            false,
            false,
        )?;
    Ok(())
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<UiLocale>() {
        return Ok(());
    }
    for id in world.query::<UiLocale>() {
        if world.get::<UiLocaleState>(&id).is_none() {
            let selected = world.get::<UiLocale>(&id).unwrap().initial.clone();
            world.insert(
                &id,
                UiLocaleState {
                    selected,
                    revision: 0,
                },
            )?;
        }
    }
    validate_world(world)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    for id in world.query::<UiLocale>() {
        let catalog = world.get::<UiLocale>(&id).unwrap();
        validate_ui_locale(catalog)?;
        let state = world
            .get::<UiLocaleState>(&id)
            .ok_or("Locale state missing")?;
        if state.revision > engine_core::MAX_TICK
            || !catalog.dictionaries.contains_key(&state.selected)
        {
            return Err("Invalid selected locale/revision".into());
        }
    }
    for id in world.query::<UiLocalized>() {
        world_localization(world, &id)?;
    }
    Ok(())
}
fn validate_locale_change<W: crate::ui_world_read::UiWorldRead>(
    world: &W,
    entity: &str,
    expected_revision: u64,
    selected: &str,
    state_overrides: Option<&BTreeMap<String, UiLocaleState>>,
) -> Result<u64, String> {
    let catalog = world
        .get::<UiLocale>(entity)?
        .ok_or("Locale catalog absent")?;
    let state = state_overrides
        .and_then(|map| map.get(entity))
        .or(world.get::<UiLocaleState>(entity)?)
        .ok_or("Locale state absent")?;
    if state.revision != expected_revision || state.revision == engine_core::MAX_TICK {
        return Err("Locale revision conflict".into());
    }
    if !catalog.dictionaries.contains_key(selected) {
        return Err("Unknown selected locale".into());
    }
    if world.has_component_type::<UiLocalized>() {
        let mut err: Option<String> = None;
        world.for_each::<UiLocalized>(|_, label| {
            if err.is_none()
                && label.catalog == entity
                && let Err(e) = resolve_localized_text(catalog, selected, label)
            {
                err = Some(e);
            }
        })?;
        if let Some(e) = err {
            return Err(e);
        }
    }
    Ok(state.revision + 1)
}

/// Set a locale through the same guarded contract used by device input.
/// Validation precedes mutation; labels are resolved by features.ui afterward.
pub fn set_ui_locale(
    world: &mut EngineWorld,
    entity: &str,
    expected_revision: u64,
    selected: &str,
) -> Result<(), String> {
    let next_revision = validate_locale_change(world, entity, expected_revision, selected, None)?;
    let state = world.get_mut::<UiLocaleState>(entity).unwrap();
    state.selected = selected.into();
    state.revision = next_revision;
    world.emit("ui.locale_changed", entity, None, "Locale committed");
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if world.has_component_type::<UiLocale>()
        || world.has_component_type::<UiLocaleState>()
        || world.has_component_type::<UiLocalized>()
    {
        initialize(world)?;
    }
    for message in &context.input.messages {
        if message.channel != UI_LOCALE_CHANNEL {
            continue;
        }
        let outcome = <UiLocaleEdit as serde::Deserialize>::deserialize(&message.payload)
            .map_err(|_| "Invalid locale edit".to_string())
            .and_then(|edit| {
                set_ui_locale(
                    world,
                    &message.entity,
                    edit.expected_revision,
                    &edit.selected,
                )
            });
        if let Err(error) = outcome {
            world.emit("ui.locale_rejected", &message.entity, None, &error);
        }
    }
    Ok(())
}

pub(crate) fn is_active(world: &EngineWorld, context: &TickContext) -> bool {
    world.has_component_type::<UiLocale>()
        || world.has_component_type::<UiLocaleState>()
        || world.has_component_type::<UiLocalized>()
        || context
            .input
            .messages
            .iter()
            .any(|message| message.channel == UI_LOCALE_CHANNEL)
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let mut updated_states: BTreeMap<String, UiLocaleState> = BTreeMap::new();
    if world.has_component_type::<UiLocale>() {
        for (id, catalog) in world.iter::<UiLocale>()? {
            if world.get::<UiLocaleState>(id)?.is_none() {
                updated_states.insert(
                    id.to_owned(),
                    UiLocaleState {
                        selected: catalog.initial.clone(),
                        revision: 0,
                    },
                );
            }
        }
        for (id, catalog) in world.iter::<UiLocale>()? {
            validate_ui_locale(catalog)?;
            let state = updated_states
                .get(id)
                .or(world.get::<UiLocaleState>(id)?)
                .ok_or("Locale state missing")?;
            if state.revision > engine_core::MAX_TICK
                || !catalog.dictionaries.contains_key(&state.selected)
            {
                return Err("Invalid selected locale/revision".into());
            }
        }
        if world.has_component_type::<UiLocalized>() {
            for (_, localized) in world.iter::<UiLocalized>()? {
                let catalog = world
                    .get::<UiLocale>(&localized.catalog)?
                    .ok_or("Localization catalog is absent")?;
                let state = updated_states
                    .get(&localized.catalog)
                    .or(world.get::<UiLocaleState>(&localized.catalog)?);
                resolve_localized_text(
                    catalog,
                    state.map_or(&catalog.initial, |state| &state.selected),
                    localized,
                )?;
            }
        }
    }
    for message in &context.input.messages {
        if message.channel != UI_LOCALE_CHANNEL {
            continue;
        }
        let outcome = <UiLocaleEdit as serde::Deserialize>::deserialize(&message.payload)
            .map_err(|_| "Invalid locale edit".to_string())
            .and_then(|edit| {
                let next_revision = validate_locale_change(
                    world,
                    &message.entity,
                    edit.expected_revision,
                    &edit.selected,
                    Some(&updated_states),
                )?;
                updated_states.insert(
                    message.entity.clone(),
                    UiLocaleState {
                        selected: edit.selected,
                        revision: next_revision,
                    },
                );
                out.emit(
                    "ui.locale_changed",
                    &message.entity,
                    None,
                    "Locale committed",
                );
                Ok(())
            });
        if let Err(error) = outcome {
            out.emit("ui.locale_rejected", &message.entity, None, error);
        }
    }
    if !updated_states.is_empty() {
        out.set_components(updated_states.into_iter().collect())?;
    }
    Ok(())
}
