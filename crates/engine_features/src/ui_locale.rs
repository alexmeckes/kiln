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
pub const UI_LOCALE_CHANNEL: &str = "engine.ui.locale@1";

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiLocale {
    pub initial: String,
    #[serde(default)]
    pub fallbacks: Vec<String>,
    pub dictionaries: BTreeMap<String, BTreeMap<String, String>>,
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
            bytes += key.len() + value.len();
            if !name(key) || value.len() > 4096 || bytes > 256 * 1024 {
                return Err("Locale catalog key, template or 256 KiB budget exceeded".into());
            }
            template_arguments(value)?;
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
    let expected = template_arguments(template)?;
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
    Ok(UiLocalizationReport {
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
    let localized: UiLocalized = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
    let entity = scene
        .entities
        .get(&localized.catalog)
        .ok_or("Localization catalog entity is absent")?;
    let catalog: UiLocale = serde_json::from_value(
        entity
            .components
            .get(UI_LOCALE)
            .ok_or("Localization catalog component is absent")?
            .clone(),
    )
    .map_err(|e| e.to_string())?;
    let state: Option<UiLocaleState> = entity
        .components
        .get(UI_LOCALE_STATE)
        .map(|value| serde_json::from_value(value.clone()).map_err(|e| e.to_string()))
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
    let Some(localized) = world.get::<UiLocalized>(id) else {
        return Ok(None);
    };
    let catalog = world
        .get::<UiLocale>(&localized.catalog)
        .ok_or("Localization catalog is absent")?;
    let state = world.get::<UiLocaleState>(&localized.catalog);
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
    builder.register_component::<UiLocale>(UI_LOCALE,json!({"description":"Explicit locale catalog. No implicit browser locale; ordered fallback, literal named interpolation, no plural/shaping rules.","fields":{"initial":"known locale id","fallbacks":"up to 4 distinct known locale ids","dictionaries":"up to 16 locale -> (up to 512 key -> template) maps, 256 KiB total"}}),validate_ui_locale)?;
    builder.register_component::<UiLocaleState>(UI_LOCALE_STATE,json!({"scope":"runtime","requires":[UI_LOCALE],"fields":{"selected":"known locale id","revision":"integer 0..MAX_TICK"}}),|state|if name(&state.selected)&&state.revision<=engine_core::MAX_TICK{Ok(())}else{Err("Invalid locale state".into())})?;
    builder.register_component::<UiLocalized>(UI_LOCALIZED,json!({"requires":[UI],"entity_references":["/catalog"],"description":"Replaces plain UI label. Cannot coexist with resource binding or explicit rich text spans. {name} interpolations are literal strings.","fields":{"catalog":{"type":"string","format":"uuid"},"key":"bounded dictionary key","arguments":"up to 16 named literal string arguments"}}),validate_ui_localized)?;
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
                        let ui: UiElement = serde_json::from_value(
                            entity
                                .components
                                .get(UI)
                                .ok_or("Localized label requires UI")?
                                .clone(),
                        )
                        .map_err(|e| e.to_string())?;
                        let text: Option<UiText> = entity
                            .components
                            .get(UI_TEXT)
                            .map(|value| {
                                serde_json::from_value(value.clone()).map_err(|e| e.to_string())
                            })
                            .transpose()?;
                        if ui.binding.is_some() || text.is_some_and(|text| !text.spans.is_empty()) {
                            return Err(
                                "Localized labels cannot combine bindings or explicit text spans"
                                    .into(),
                            );
                        }
                        // Every selectable locale must resolve before the scene is admitted.
                        let localized: UiLocalized =
                            serde_json::from_value(entity.components[UI_LOCALIZED].clone())
                                .map_err(|e| e.to_string())?;
                        let catalog: UiLocale = serde_json::from_value(
                            scene
                                .entities
                                .get(&localized.catalog)
                                .and_then(|entity| entity.components.get(UI_LOCALE))
                                .ok_or("Localization catalog is absent")?
                                .clone(),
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
    Ok(())
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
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
/// Set a locale through the same guarded contract used by device input.
/// Validation precedes mutation; labels are resolved by features.ui afterward.
pub fn set_ui_locale(
    world: &mut EngineWorld,
    entity: &str,
    expected_revision: u64,
    selected: &str,
) -> Result<(), String> {
    let catalog = world
        .get::<UiLocale>(entity)
        .ok_or("Locale catalog absent")?;
    let state = world
        .get::<UiLocaleState>(entity)
        .ok_or("Locale state absent")?;
    if state.revision != expected_revision || state.revision == engine_core::MAX_TICK {
        return Err("Locale revision conflict".into());
    }
    if !catalog.dictionaries.contains_key(selected) {
        return Err("Unknown selected locale".into());
    }
    for id in world.query::<UiLocalized>() {
        let label = world.get::<UiLocalized>(&id).unwrap();
        if label.catalog == entity {
            resolve_localized_text(catalog, selected, label)?;
        }
    }
    let state = world.get_mut::<UiLocaleState>(entity).unwrap();
    state.selected = selected.into();
    state.revision += 1;
    world.emit("ui.locale_changed", entity, None, "Locale committed");
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    initialize(world)?;
    for message in &context.input.messages {
        if message.channel != UI_LOCALE_CHANNEL {
            continue;
        }
        let outcome = serde_json::from_value::<UiLocaleEdit>(message.payload.clone())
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
