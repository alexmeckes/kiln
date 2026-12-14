//! Explicit entity-reference selectors shared by runtime edits and prefab expansion.
use crate::{ComponentRegistry, Diagnostic, EntityDef};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
const MAX_REFERENCES: usize = 65536;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityReference {
    pub component: String,
    /// Concrete JSON pointer (wildcards have been expanded).
    pub pointer: String,
    pub entity_id: String,
}
fn segment(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
fn visit(
    value: &Value,
    tokens: &[String],
    path: String,
    out: &mut BTreeSet<(String, String)>,
    budget: &mut usize,
) -> Result<(), String> {
    if *budget == 0 || out.len() >= MAX_REFERENCES {
        return Err("Entity reference budget exceeded".into());
    }
    *budget -= 1;
    if tokens.is_empty() {
        match value {
            Value::Null => {}
            Value::String(id) => {
                out.insert((path, id.clone()));
            }
            Value::Array(values) => {
                for (index, value) in values.iter().enumerate() {
                    if *budget == 0 {
                        return Err("Entity reference budget exceeded".into());
                    }
                    *budget -= 1;
                    let id = value
                        .as_str()
                        .ok_or("Entity reference arrays must contain UUID strings")?;
                    out.insert((format!("{path}/{index}"), id.into()));
                    if out.len() > MAX_REFERENCES {
                        return Err("Entity reference budget exceeded".into());
                    }
                }
            }
            _ => {
                return Err(
                    "Entity references must be strings, nullable scalars or flat string arrays"
                        .into(),
                );
            }
        }
    } else if tokens[0] == "*" {
        match value {
            Value::Array(values) => {
                for (i, v) in values.iter().enumerate() {
                    visit(v, &tokens[1..], format!("{path}/{i}"), out, budget)?;
                }
            }
            Value::Object(values) => {
                for (k, v) in values {
                    visit(
                        v,
                        &tokens[1..],
                        format!("{path}/{}", segment(k)),
                        out,
                        budget,
                    )?;
                }
            }
            Value::Null => {}
            _ => return Err("Entity reference wildcard requires an object or array".into()),
        }
    } else {
        let token = &tokens[0];
        let child = match value {
            Value::Object(o) => o.get(token),
            Value::Array(a) => token
                .parse::<usize>()
                .ok()
                .filter(|i| i.to_string() == *token)
                .and_then(|i| a.get(i)),
            _ => None,
        };
        if let Some(v) = child {
            visit(
                v,
                &tokens[1..],
                format!("{path}/{}", segment(token)),
                out,
                budget,
            )?;
        }
    }
    Ok(())
}
impl ComponentRegistry {
    /// Whether this enumerated reference may survive checked deletion of its
    /// target. Components opt in with the exact descriptor boolean
    /// `retain_entity_references_on_delete: true` and remain responsible for
    /// validating and settling missing-target history. All other values fail
    /// closed. This does not remove the edge from enumeration, prefab remapping
    /// or incarnation guards for newly submitted work.
    pub fn retain_entity_reference_on_delete(&self, reference: &EntityReference) -> bool {
        self.components
            .get(&reference.component)
            .is_some_and(|spec| {
                spec.descriptor
                    .get("retain_entity_references_on_delete")
                    .and_then(Value::as_bool)
                    == Some(true)
            })
    }

    /// Whether `name` declares an `entity_references` key in its descriptor
    /// (including malformed selectors so error reporting stays fail-closed).
    #[doc(hidden)]
    pub fn component_has_entity_references(&self, name: &str) -> bool {
        self.components
            .get(name)
            .is_some_and(|spec| spec.descriptor.get("entity_references").is_some())
    }

    /// Enumerate declared entity references for one component into `references`,
    /// sharing the per-entity reference budget across components.
    #[doc(hidden)]
    pub fn component_entity_references_into(
        &self,
        name: &str,
        value: &Value,
        references: &mut Vec<EntityReference>,
        budget: &mut usize,
    ) -> Result<(), Vec<Diagnostic>> {
        let Some(spec) = self.components.get(name) else {
            return Ok(());
        };
        let Some(paths) = spec.descriptor.get("entity_references") else {
            return Ok(());
        };
        let path = format!("/components/{}", segment(name));
        let fail =
            |message: String| vec![Diagnostic::new("invalid_entity_reference", &path, message)];
        let paths = paths
            .as_array()
            .ok_or_else(|| fail("entity_references must be a selector array".into()))?;
        if paths.len() > MAX_REFERENCES {
            return Err(fail("Too many entity reference selectors".into()));
        }
        let mut resolved = BTreeSet::new();
        for selector in paths {
            let selector = selector
                .as_str()
                .ok_or_else(|| fail("Reference selector must be a string".into()))?;
            if !selector.starts_with('/')
                || selector.len() > 1024
                || selector.split('/').count() > 33
            {
                return Err(fail(
                    "Reference selector requires a bounded JSON pointer".into(),
                ));
            }
            let tokens = selector[1..]
                .split('/')
                .map(|s| s.replace("~1", "/").replace("~0", "~"))
                .collect::<Vec<_>>();
            visit(value, &tokens, String::new(), &mut resolved, budget).map_err(fail)?;
        }
        for (pointer, entity_id) in resolved {
            if references.len() >= MAX_REFERENCES {
                return Err(fail("Entity reference budget exceeded".into()));
            }
            references.push(EntityReference {
                component: name.to_owned(),
                pointer,
                entity_id,
            });
        }
        Ok(())
    }

    /// Enumerate declared fields only. This describes identity edges, not delete
    /// policy: owners decide whether a missing target is invalid or historical.
    /// Optional missing paths/nulls are skipped. `*` selects object/array children.
    pub fn entity_references(
        &self,
        entity: &EntityDef,
    ) -> Result<Vec<EntityReference>, Vec<Diagnostic>> {
        let mut references = Vec::new();
        let mut budget = MAX_REFERENCES;
        for (name, value) in &entity.components {
            self.component_entity_references_into(name, value, &mut references, &mut budget)?;
        }
        Ok(references)
    }
}
