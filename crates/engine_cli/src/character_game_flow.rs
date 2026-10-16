//! Guarded objective/run wiring for an existing local interactor.
use super::*;
use engine_features::{InputBinding, InputMap, UiBinding, UiElement};
use engine_runtime::recipes::*;
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GameFlowRecipeOptions {
    pub actor: String,
    pub key: String,
    pub flow: ObjectiveGameFlow2d,
}
fn available() -> Result<(), CliError> {
    let c = engine_runtime::application_catalog().map_err(crate::runtime_error)?;
    let descriptor = game_flow_recipe_descriptor(&c);
    if descriptor["available"] != true {
        return Err(CliError::new(
            "game_flow_recipe_unavailable",
            "Install ObjectiveGameFlowPlugin after the interaction recipe and explicitly rebuild",
            descriptor,
        ));
    }
    Ok(())
}
pub(super) fn validate(project: &Project, scene: &str) -> Result<Value, CliError> {
    available()?;
    let loaded = project.observe_authoring_scene(scene)?;
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let mut diagnostics = loaded.model.validate_with_registry(&registry);
    if !loaded
        .model
        .entities
        .values()
        .any(|e| e.components.contains_key(GAME_FLOW))
    {
        diagnostics.push(engine_model::Diagnostic::new(
            "game_flow_missing",
            "/entities",
            "No game flow is authored; prepare it against an existing interactor",
        ));
    }
    let mut result = loaded.response(scene, "game_flow_wiring_without_startup");
    result["passed"] = json!(diagnostics.is_empty());
    result["diagnostics"] = json!(diagnostics);
    Ok(result)
}
pub(super) fn prepare(
    project: &Project,
    scene: &str,
    revision: &str,
    catalog: &str,
    options: GameFlowRecipeOptions,
) -> Result<Value, CliError> {
    available()?;
    if serde_json::to_vec(&options)
        .map_err(crate::serialization_error)?
        .len()
        > 256 * 1024
    {
        return Err(invalid(
            "Game flow preparation accepts at most 256 KiB",
            json!({}),
        ));
    }
    let loaded = project.observe_authoring_scene(scene)?;
    if let Some(details) = loaded.guard_conflict(Some(revision), Some(catalog)) {
        return Err(CliError::new(
            "game_flow_recipe_conflict",
            "Original destination/catalog guards changed; inspect and reconsider",
            details,
        ));
    }
    let mut candidate = loaded.model.clone();
    if candidate.entities.contains_key(&options.flow.hud) {
        return Err(invalid(
            "Game flow HUD must have a fresh UUID",
            json!({"hud":options.flow.hud}),
        ));
    }
    let actor = candidate
        .entities
        .get_mut(&options.actor)
        .ok_or_else(|| invalid("Actor does not exist", json!({"actor":options.actor})))?;
    if !actor.components.contains_key(INTERACTOR) || actor.components.contains_key(GAME_FLOW) {
        return Err(invalid(
            "Select an existing interactor without game flow",
            json!({"actor":options.actor}),
        ));
    }
    let original_map = actor
        .components
        .get("engine.input_map@1")
        .ok_or_else(|| invalid("Actor input map missing", json!({})))?
        .clone();
    let mut map: InputMap =
        serde_json::from_value(original_map.clone()).map_err(crate::serialization_error)?;
    if map.bindings.iter().any(|b| {
        b.action() == RESTART_RUN
            || matches!(b,InputBinding::Keyboard{code,..} if code==&options.key)
    }) {
        return Err(invalid(
            "Restart action or key already bound; choose an unbound key",
            json!({"key":options.key}),
        ));
    }
    map.bindings.push(InputBinding::Keyboard {
        code: options.key,
        action: RESTART_RUN.into(),
        value: 1.,
    });
    let flow = json!(options.flow);
    actor.components.insert(GAME_FLOW.into(), flow.clone());
    actor
        .components
        .insert("engine.input_map@1".into(), json!(map));
    let mut operations = vec![
        json!({"op":"component.add","document_id":loaded.document_id,"entity_id":options.actor,"component":GAME_FLOW,"value":flow}),
        json!({"op":"component.set","document_id":loaded.document_id,"entity_id":options.actor,"component":"engine.input_map@1","pointer":"/bindings","expected":original_map["bindings"],"value":map.bindings}),
    ];
    let hud = engine_model::EntityDef {
        label: "Objective and result HUD".into(),
        parent: None,
        components: BTreeMap::from([(
            engine_features::UI.into(),
            json!(UiElement {
                rect: [12., 96., 600., 160.],
                fit_viewport: true,
                binding: Some(UiBinding {
                    resource: GAME_FLOW_STATE.into(),
                    pointer: "/hud".into(),
                    format: "{value}".into()
                }),
                ..Default::default()
            }),
        )]),
    };
    candidate
        .entities
        .insert(options.flow.hud.clone(), hud.clone());
    operations.push(json!({"op":"entity.create","document_id":loaded.document_id,"entity_id":options.flow.hud,"entity":hud}));
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let diagnostics = candidate.validate_with_registry(&registry);
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "game_flow_recipe_wiring",
            "Complete candidate has invalid game flow wiring",
            json!({"diagnostics":diagnostics}),
        ));
    }
    if serde_json::to_vec(&candidate)
        .map_err(crate::serialization_error)?
        .len()
        > engine_model::MAX_JSON_BYTES
    {
        return Err(invalid("Candidate scene exceeds byte limit", json!({})));
    }
    project.validate_assets(&candidate)?;
    let mut result = loaded.response(scene, "game_flow_preparation_without_startup");
    result["recipe"] = json!(GAME_FLOW_RECIPE);
    result["preparation_hash"] = json!(
        engine_core::canonical_hash(&(
            &loaded.document_revision,
            &loaded.validation_catalog,
            &operations
        ))
        .map_err(crate::runtime_error)?
    );
    result["operations"] = json!(operations);
    result["passed"] = json!(true);
    Ok(result)
}

pub(super) fn schemas() -> Vec<Value> {
    let uuid = json!({"type":"string","format":"uuid"});
    let names = json!({"type":"array","minItems":1,"maxItems":32,"uniqueItems":true,"items":{"type":"string"}});
    let call = super::interaction::bound_call_schema();
    let objective = json!({"type":"object","additionalProperties":false,"required":["label","targets","required_count"],"properties":{"label":{"type":"string","minLength":1,"maxLength":96},"targets":{"type":"array","minItems":1,"maxItems":64,"uniqueItems":true,"items":uuid},"required_count":{"type":"integer","minimum":1,"maximum":64},"prerequisites":{"type":"array","maxItems":32,"uniqueItems":true,"items":{"type":"string"}}}});
    let flow = json!({"type":"object","additionalProperties":false,"required":["hud","objectives","win_objectives","won_text","failed_text","reset"],"properties":{"hud":uuid,"objectives":{"type":"object","minProperties":1,"maxProperties":32,"propertyNames":{"pattern":"^[a-zA-Z0-9_]{1,64}$"},"additionalProperties":objective},"win_objectives":names,"won_text":{"type":"string","minLength":1,"maxLength":128},"failed_text":{"type":"string","minLength":1,"maxLength":128},"reset":call,"failure":{"anyOf":[call,{"type":"null"}]}}});
    vec![
        json!({"type":"object","additionalProperties":false,"required":["operation","scene"],"properties":{"operation":{"const":"validate_game_flow"},"scene":{"type":"string"}}}),
        json!({"type":"object","additionalProperties":false,"required":["operation","scene","document_revision","validation_catalog","options"],"properties":{"operation":{"const":"prepare_game_flow"},"scene":{"type":"string"},"document_revision":{"type":"string"},"validation_catalog":{"type":"string"},"options":{"type":"object","additionalProperties":false,"required":["actor","key","flow"],"properties":{"actor":uuid,"key":{"type":"string","description":"Unbound keyboard code, e.g. KeyN"},"flow":flow}}}}),
    ]
}
