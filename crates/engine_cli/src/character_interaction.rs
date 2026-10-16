//! Guarded recipe attachment to an existing character and target entities.
use super::*;
use engine_features::{InputBinding, InputMap, UiBinding, UiElement};
use engine_runtime::recipes::*;
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionRecipeOptions {
    pub actor: String,
    pub hud: String,
    pub key: String,
    pub targets: BTreeMap<String, InteractionTarget2d>,
}
fn available() -> Result<(), CliError> {
    let c = engine_runtime::application_catalog().map_err(crate::runtime_error)?;
    let descriptor = interaction_recipe_descriptor(&c);
    if descriptor["available"] != true {
        return Err(CliError::new(
            "interaction_recipe_unavailable",
            "Install InteractionRecipePlugin after the character recipe and explicitly rebuild",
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
        .any(|e| e.components.contains_key(INTERACTOR))
    {
        diagnostics.push(engine_model::Diagnostic::new("interaction_missing","/entities","No interaction recipe is authored; prepare it against an existing controllable character"));
    }
    let mut result = loaded.response(scene, "interaction_wiring_without_startup");
    result["passed"] = json!(diagnostics.is_empty());
    result["diagnostics"] = json!(diagnostics);
    Ok(result)
}
pub(super) fn prepare(
    project: &Project,
    scene: &str,
    revision: &str,
    catalog: &str,
    options: InteractionRecipeOptions,
) -> Result<Value, CliError> {
    available()?;
    if serde_json::to_vec(&options)
        .map_err(crate::serialization_error)?
        .len()
        > 256 * 1024
        || options.targets.is_empty()
        || options.targets.len() > MAX_TARGETS
    {
        return Err(invalid(
            "Interaction preparation requires 1..64 targets and at most 256 KiB",
            json!({}),
        ));
    }
    let loaded = project.observe_authoring_scene(scene)?;
    if let Some(details) = loaded.guard_conflict(Some(revision), Some(catalog)) {
        return Err(CliError::new(
            "interaction_recipe_conflict",
            "Original destination/catalog guards changed; inspect and reconsider",
            details,
        ));
    }
    let mut candidate = loaded.model.clone();
    if candidate.entities.contains_key(&options.hud) {
        return Err(invalid(
            "Interaction HUD must have a fresh UUID",
            json!({"hud":options.hud}),
        ));
    }
    let actor = candidate
        .entities
        .get_mut(&options.actor)
        .ok_or_else(|| invalid("Actor does not exist", json!({"actor":options.actor})))?;
    if !actor.components.contains_key(CHARACTER) || actor.components.contains_key(INTERACTOR) {
        return Err(invalid(
            "Select an existing controllable character without an interaction recipe",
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
        b.action() == INTERACT || matches!(b,InputBinding::Keyboard{code,..} if code==&options.key)
    }) {
        return Err(invalid(
            "Interaction action or key already bound; choose an unbound key",
            json!({"key":options.key}),
        ));
    }
    map.bindings.push(InputBinding::Keyboard {
        code: options.key,
        action: INTERACT.into(),
        value: 1.,
    });
    let interactor = json!(Interactor2d {
        hud: options.hud.clone(),
        targets: options.targets.keys().cloned().collect()
    });
    actor
        .components
        .insert(INTERACTOR.into(), interactor.clone());
    actor
        .components
        .insert("engine.input_map@1".into(), json!(map));
    let mut operations = vec![
        json!({"op":"component.add","document_id":loaded.document_id,"entity_id":options.actor,"component":INTERACTOR,"value":interactor}),
        json!({"op":"component.set","document_id":loaded.document_id,"entity_id":options.actor,"component":"engine.input_map@1","pointer":"/bindings","expected":original_map["bindings"],"value":map.bindings}),
    ];
    for (id, source) in options.targets {
        let target = candidate
            .entities
            .get_mut(&id)
            .ok_or_else(|| invalid("Target entity does not exist", json!({"target":id})))?;
        if target.components.contains_key(INTERACTION_TARGET) {
            return Err(invalid(
                "Preparation does not overwrite existing target configuration",
                json!({"target":id}),
            ));
        }
        target
            .components
            .insert(INTERACTION_TARGET.into(), json!(source));
        operations.push(json!({"op":"component.add","document_id":loaded.document_id,"entity_id":id,"component":INTERACTION_TARGET,"value":source}));
    }
    let hud = engine_model::EntityDef {
        label: "Interaction prompt".into(),
        parent: None,
        components: BTreeMap::from([(
            engine_features::UI.into(),
            json!(UiElement {
                rect: [12., 52., 420., 36.],
                fit_viewport: true,
                binding: Some(UiBinding {
                    resource: INTERACTION_STATE.into(),
                    pointer: "/prompt".into(),
                    format: "{value}".into()
                }),
                ..Default::default()
            }),
        )]),
    };
    candidate.entities.insert(options.hud.clone(), hud.clone());
    operations.push(json!({"op":"entity.create","document_id":loaded.document_id,"entity_id":options.hud,"entity":hud}));
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let diagnostics = candidate.validate_with_registry(&registry);
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "interaction_recipe_wiring",
            "Complete candidate has invalid interaction wiring",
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
    let mut result = loaded.response(scene, "interaction_preparation_without_startup");
    result["recipe"] = json!(INTERACTION_RECIPE);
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
    let call = bound_call_schema();
    let target = json!({"type":"object","additionalProperties":false,"required":["radius","prompt","unavailable_prompt","hold","completion"],"properties":{
        "radius":{"type":"number","minimum":0.01,"maximum":100},"prompt":{"type":"string","minLength":1,"maxLength":128},"unavailable_prompt":{"type":"string","minLength":1,"maxLength":128},
        "hold":{"type":"object","additionalProperties":false,"required":["duration_ticks","on_release","on_ineligible"],"properties":{"duration_ticks":{"type":"integer","minimum":1,"maximum":216000},"on_release":{"enum":["retain","reset"]},"on_ineligible":{"enum":["retain","reset"]}}},
        "completion":call,"eligibility":{"anyOf":[call,{"type":"null"}]}}});
    vec![
        json!({"type":"object","additionalProperties":false,"required":["operation","scene"],"properties":{"operation":{"const":"validate_interaction"},"scene":{"type":"string"}}}),
        json!({"type":"object","additionalProperties":false,"required":["operation","scene","document_revision","validation_catalog","options"],"properties":{
        "operation":{"const":"prepare_interaction"},"scene":{"type":"string"},"document_revision":{"type":"string"},"validation_catalog":{"type":"string"},
        "options":{"type":"object","additionalProperties":false,"required":["actor","hud","key","targets"],"properties":{"actor":uuid,"hud":uuid,"key":{"type":"string","description":"Unbound keyboard code, e.g. KeyE"},"targets":{"type":"object","minProperties":1,"maxProperties":64,"additionalProperties":target}}}}}),
    ]
}

pub(super) fn bound_call_schema() -> Value {
    let uuid = json!({"type":"string","format":"uuid"});
    json!({"type":"object","additionalProperties":false,"required":["call"],"properties":{
        "bindings":{"type":"array","maxItems":32,"items":{"type":"object","additionalProperties":false,"required":["name","entity_id"],"properties":{"name":{"type":"string"},"entity_id":uuid}}},
        "call":{"type":"object","additionalProperties":false,"required":["capability"],"properties":{"capability":{"type":"string"},"target":{"type":["string","null"],"description":"Explicit binding name, omitted means target owner"},"arguments":{"type":"object","description":"Typed BehaviorArgument values: literal {kind:literal,value:{type:integer,value:1}} or {kind:binding,name:binding}. No parameter arguments."}}}}})
}
