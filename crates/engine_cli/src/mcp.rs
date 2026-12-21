//! MCP stdio adapter pinned to the published 2025-11-25 handshake protocol.
//! No private API implementation is duplicated here: tools call Project methods.
use crate::CliError;
use crate::project::{Project, confined_path};
use crate::store::{MAX_DOCUMENT_BYTES, apply_request_schema};
use crate::toolchain::operation_session::OperationSession;
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};
use std::collections::HashMap;
use std::io::{BufRead, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

struct ToolRegistry {
    definitions: Vec<Value>,
    compact_definitions: Vec<Value>,
    tools_list_raw: Box<RawValue>,
    compact_tools_list_raw: Box<RawValue>,
    tool_names: Vec<String>,
    allowed_fields: Vec<Vec<String>>,
    required_fields: Vec<Vec<String>>,
    index: HashMap<String, usize>,
}

static TOOL_REGISTRY: OnceLock<ToolRegistry> = OnceLock::new();

fn registry() -> &'static ToolRegistry {
    TOOL_REGISTRY.get_or_init(|| {
        let definitions = build_tool_definitions();
        let compact_definitions: Vec<Value> =
            definitions.iter().map(compact_tool_definition).collect();
        #[derive(Serialize)]
        struct ToolsList<'a> {
            tools: &'a [Value],
        }
        let tools_list_raw = RawValue::from_string(
            serde_json::to_string(&ToolsList {
                tools: &definitions,
            })
            .expect("tool definitions JSON"),
        )
        .expect("valid tool list JSON");
        let compact_tools_list_raw = RawValue::from_string(
            serde_json::to_string(&ToolsList {
                tools: &compact_definitions,
            })
            .expect("compact tool definitions JSON"),
        )
        .expect("valid compact tool list JSON");
        let allowed_fields = definitions
            .iter()
            .map(|tool| {
                let mut fields: Vec<String> = tool["inputSchema"]["properties"]
                    .as_object()
                    .expect("tool properties")
                    .keys()
                    .cloned()
                    .collect();
                fields.sort_unstable();
                fields
            })
            .collect();
        let required_fields = definitions
            .iter()
            .map(|tool| {
                tool["inputSchema"]["required"]
                    .as_array()
                    .expect("required fields")
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .collect();
        let mut index: HashMap<String, usize> = HashMap::with_capacity(definitions.len() * 2);
        let mut tool_names: Vec<String> = Vec::with_capacity(definitions.len());
        for (idx, tool) in definitions.iter().enumerate() {
            if let Some(name) = tool["name"].as_str() {
                tool_names.push(name.to_owned());
                index.insert(name.to_owned(), idx);
                if let Some(suffix) = name.strip_prefix("kiln_") {
                    index.insert(format!("engine_{suffix}"), idx);
                }
            }
        }
        tool_names.sort_unstable();
        ToolRegistry {
            definitions,
            compact_definitions,
            tools_list_raw,
            compact_tools_list_raw,
            tool_names,
            allowed_fields,
            required_fields,
            index,
        }
    })
}

fn unknown_tool_error(name: &str) -> (String, Value) {
    let normalized = name
        .strip_prefix("engine_")
        .map(|suffix| format!("kiln_{suffix}"));
    let query = normalized.as_deref().unwrap_or(name);
    let suggestions =
        crate::discovery::suggest_names(query, registry().tool_names.iter().map(String::as_str), 5);
    let message = if suggestions.is_empty() {
        format!("Unknown tool '{name}'; call tools/list to inspect available tools")
    } else {
        format!(
            "Unknown tool '{name}'; did you mean: {}?",
            suggestions.join(", ")
        )
    };
    let data = json!({
        "tool": name,
        "suggestions": suggestions,
        "hint": "Call tools/list to inspect available MCP tool names (kiln_* canonical; engine_* aliases supported)."
    });
    (message, data)
}

fn unknown_method_data(method: &str) -> Value {
    json!({
        "method": method,
        "supported_methods": [
            "initialize",
            "ping",
            "tools/list",
            "tools/call",
            "notifications/initialized"
        ]
    })
}

pub struct McpAdapter {
    project: Project,
    web: PathBuf,
    compact_schemas: bool,
    session: Arc<OperationSession>,
    initialized: bool,
    ready: bool,
}

impl McpAdapter {
    /// Create an MCP adapter with compact tool schemas enabled by default.
    pub fn new(project: &Path, web: &Path) -> Result<Self, CliError> {
        Self::new_with_options(project, web, true)
    }

    pub fn new_with_options(
        project: &Path,
        web: &Path,
        compact_schemas: bool,
    ) -> Result<Self, CliError> {
        let project = Project::open(project)?;
        let web = if web.is_absolute() {
            web.to_path_buf()
        } else {
            project.root().join(web)
        };
        Ok(Self {
            project,
            web,
            compact_schemas,
            session: OperationSession::new(),
            initialized: false,
            ready: false,
        })
    }

    pub fn handle(&mut self, mut message: Value) -> Option<Value> {
        let id = message.as_object_mut().and_then(|map| map.remove("id"));
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || !message.get("method").is_some_and(Value::is_string)
        {
            return Some(rpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid JSON-RPC request",
            ));
        }
        let Some(Value::String(method)) =
            message.as_object_mut().and_then(|map| map.remove("method"))
        else {
            unreachable!("validated string method")
        };
        if id.is_none() {
            if method == "notifications/initialized" && self.initialized {
                self.ready = true;
            }
            return None;
        }
        let id = id.unwrap();
        if !id.is_string() && !id.is_i64() && !id.is_u64() {
            return Some(rpc_error(
                Value::Null,
                -32600,
                "Request ID must be a string or integer",
            ));
        }
        let mut params = message
            .as_object_mut()
            .and_then(|map| map.remove("params"))
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        let result = match method.as_str() {
            "initialize" => match self.handle_initialize(&params) {
                Ok(value) => Ok(value),
                Err((code, msg)) => return Some(rpc_error(id, code, msg)),
            },
            "ping" => Ok(Value::Object(serde_json::Map::new())),
            _ if !self.ready => {
                return Some(rpc_error(
                    id,
                    -32002,
                    "Initialize and send notifications/initialized before using tools",
                ));
            }
            "tools/list" => {
                if params.get("cursor").is_some() {
                    return Some(rpc_error(
                        id,
                        -32602,
                        "This bounded tool list has no pagination cursor",
                    ));
                }
                let tools = if self.compact_schemas {
                    &registry().compact_definitions
                } else {
                    &registry().definitions
                };
                Ok(json!({"tools": tools}))
            }
            "tools/call" => {
                let Some(Value::String(name)) =
                    params.as_object_mut().and_then(|map| map.remove("name"))
                else {
                    return Some(rpc_error_with_data(
                        id,
                        -32602,
                        "Tool name is required",
                        json!({"hint": "Pass params.name from tools/list."}),
                    ));
                };
                let Some(&tool_index) = registry().index.get(&name) else {
                    let (msg, data) = unknown_tool_error(&name);
                    return Some(rpc_error_with_data(id, -32602, &msg, data));
                };
                let arguments = params
                    .as_object_mut()
                    .and_then(|map| map.remove("arguments"))
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
                if !arguments.is_object() {
                    return Some(rpc_error_with_data(
                        id,
                        -32602,
                        "Tool arguments must be an object",
                        json!({"tool": name, "expected": "object"}),
                    ));
                }
                let (content, is_error) = match self
                    .session
                    .with_active(|| self.call(&name, tool_index, arguments))
                {
                    Ok(result) => (json!({"ok":true,"result":result}), false),
                    Err(error) => (json!({"ok":false,"error":error}), true),
                };
                Ok(
                    json!({"content":[{"type":"text","text":serde_json::to_string(&content).expect("tool JSON")}],"structuredContent":content,"isError":is_error}),
                )
            }
            _ => {
                return Some(rpc_error_with_data(
                    id,
                    -32601,
                    "Method not found",
                    unknown_method_data(&method),
                ));
            }
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, message)) => rpc_error(id, code, message),
        })
    }

    fn handle_initialize(&mut self, params: &Value) -> Result<Value, (i32, &'static str)> {
        if self.initialized {
            return Err((-32600, "Already initialized"));
        }
        if !params.get("protocolVersion").is_some_and(Value::is_string) {
            return Err((-32602, "protocolVersion is required"));
        }
        self.initialized = true;
        let instructions = if self.compact_schemas {
            "Compact tool schemas are active (default): call kiln_discover {\"operation\":\"get\",\"kind\":\"operation\",\"name\":\"<op>\"} to fetch full request schemas on demand (legacy engine_* tool aliases are also supported). Start with compact kiln_discover summaries, use kiln_set for ergonomic single-field scene edits, or inspect source scenes and preserve original document/catalog guards and complete query read sets for authoring transactions. Reuse request IDs only for identical retries. Tools are confined to the selected local project."
        } else {
            "Start with compact kiln_discover summaries, then request the exact selected contracts you need (legacy engine_* tool aliases are also supported). Use kiln_set for ergonomic single-field scene edits, or inspect source scenes and preserve original document/catalog guards and complete query read sets for authoring transactions. Reuse request IDs only for identical retries. Tools are confined to the selected local project."
        };
        Ok(json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {
                "tools": {
                    "listChanged": false
                }
            },
            "serverInfo": {
                "name": "kiln",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": instructions
        }))
    }

    /// Streaming stdio variant of [`Self::handle`] that avoids deep-cloning the
    /// static tool registry on `tools/list` and serializes `tools/call` payloads
    /// once (reusing the exact JSON bytes for both `content[0].text` and
    /// `structuredContent`).
    fn handle_to_writer(
        &mut self,
        mut message: Value,
        out: &mut impl Write,
    ) -> Result<bool, CliError> {
        #[derive(Serialize)]
        struct RpcOk<'a, T: Serialize> {
            id: &'a Value,
            jsonrpc: &'static str,
            result: T,
        }
        #[derive(Serialize)]
        struct RpcErrPayload<'a> {
            code: i32,
            #[serde(skip_serializing_if = "Option::is_none")]
            data: Option<&'a Value>,
            message: &'a str,
        }
        #[derive(Serialize)]
        struct RpcErr<'a> {
            error: RpcErrPayload<'a>,
            id: &'a Value,
            jsonrpc: &'static str,
        }
        #[derive(Serialize)]
        struct EmptyObject {}
        #[derive(Serialize)]
        struct OkContent<'a> {
            ok: bool,
            result: &'a Value,
        }
        #[derive(Serialize)]
        struct ErrContent<'a> {
            error: &'a CliError,
            ok: bool,
        }
        #[derive(Serialize)]
        struct TextPart<'a> {
            text: &'a str,
            #[serde(rename = "type")]
            kind: &'static str,
        }
        #[derive(Serialize)]
        struct CallResult<'a> {
            content: [TextPart<'a>; 1],
            #[serde(rename = "isError")]
            is_error: bool,
            #[serde(rename = "structuredContent")]
            structured_content: &'a RawValue,
        }
        let write_err_data = |out: &mut _,
                              id: &Value,
                              code: i32,
                              msg: &str,
                              data: Option<&Value>|
         -> Result<bool, CliError> {
            serde_json::to_writer(
                out,
                &RpcErr {
                    error: RpcErrPayload {
                        code,
                        data,
                        message: msg,
                    },
                    id,
                    jsonrpc: "2.0",
                },
            )
            .map_err(crate::serialization_error)?;
            Ok(true)
        };
        let write_err = |out: &mut _, id: &Value, code: i32, msg: &str| -> Result<bool, CliError> {
            write_err_data(out, id, code, msg, None)
        };

        let id = message.as_object_mut().and_then(|map| map.remove("id"));
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || !message.get("method").is_some_and(Value::is_string)
        {
            let id = id.unwrap_or(Value::Null);
            return write_err(out, &id, -32600, "Invalid JSON-RPC request");
        }
        let Some(Value::String(method)) =
            message.as_object_mut().and_then(|map| map.remove("method"))
        else {
            unreachable!("validated string method")
        };
        if id.is_none() {
            if method == "notifications/initialized" && self.initialized {
                self.ready = true;
            }
            return Ok(false);
        }
        let id = id.unwrap();
        if !id.is_string() && !id.is_i64() && !id.is_u64() {
            return write_err(
                out,
                &Value::Null,
                -32600,
                "Request ID must be a string or integer",
            );
        }
        let mut params = message
            .as_object_mut()
            .and_then(|map| map.remove("params"))
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        match method.as_str() {
            "initialize" => match self.handle_initialize(&params) {
                Ok(result) => {
                    serde_json::to_writer(
                        out,
                        &RpcOk {
                            id: &id,
                            jsonrpc: "2.0",
                            result,
                        },
                    )
                    .map_err(crate::serialization_error)?;
                    Ok(true)
                }
                Err((code, msg)) => write_err(out, &id, code, msg),
            },
            "ping" => {
                serde_json::to_writer(
                    out,
                    &RpcOk {
                        id: &id,
                        jsonrpc: "2.0",
                        result: EmptyObject {},
                    },
                )
                .map_err(crate::serialization_error)?;
                Ok(true)
            }
            _ if !self.ready => write_err(
                out,
                &id,
                -32002,
                "Initialize and send notifications/initialized before using tools",
            ),
            "tools/list" => {
                if params.get("cursor").is_some() {
                    return write_err(
                        out,
                        &id,
                        -32602,
                        "This bounded tool list has no pagination cursor",
                    );
                }
                let raw: &RawValue = if self.compact_schemas {
                    &registry().compact_tools_list_raw
                } else {
                    &registry().tools_list_raw
                };
                serde_json::to_writer(
                    out,
                    &RpcOk {
                        id: &id,
                        jsonrpc: "2.0",
                        result: raw,
                    },
                )
                .map_err(crate::serialization_error)?;
                Ok(true)
            }
            "tools/call" => {
                let Some(Value::String(name)) =
                    params.as_object_mut().and_then(|map| map.remove("name"))
                else {
                    let data = json!({"hint": "Pass params.name from tools/list."});
                    return write_err_data(out, &id, -32602, "Tool name is required", Some(&data));
                };
                let Some(&tool_index) = registry().index.get(&name) else {
                    let (msg, data) = unknown_tool_error(&name);
                    return write_err_data(out, &id, -32602, &msg, Some(&data));
                };
                let arguments = params
                    .as_object_mut()
                    .and_then(|map| map.remove("arguments"))
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
                if !arguments.is_object() {
                    let data = json!({"tool": name, "expected": "object"});
                    return write_err_data(
                        out,
                        &id,
                        -32602,
                        "Tool arguments must be an object",
                        Some(&data),
                    );
                }
                let (content_json, is_error) = match self
                    .session
                    .with_active(|| self.call(&name, tool_index, arguments))
                {
                    Ok(result) => (
                        serde_json::to_string(&OkContent {
                            ok: true,
                            result: &result,
                        })
                        .expect("tool JSON"),
                        false,
                    ),
                    Err(error) => (
                        serde_json::to_string(&ErrContent {
                            error: &error,
                            ok: false,
                        })
                        .expect("tool JSON"),
                        true,
                    ),
                };
                let raw = RawValue::from_string(content_json).expect("valid tool JSON");
                serde_json::to_writer(
                    out,
                    &RpcOk {
                        id: &id,
                        jsonrpc: "2.0",
                        result: CallResult {
                            content: [TextPart {
                                text: raw.get(),
                                kind: "text",
                            }],
                            is_error,
                            structured_content: &raw,
                        },
                    },
                )
                .map_err(crate::serialization_error)?;
                Ok(true)
            }
            _ => {
                let data = unknown_method_data(&method);
                write_err_data(out, &id, -32601, "Method not found", Some(&data))
            }
        }
    }

    fn call(&self, name: &str, tool_index: usize, mut args: Value) -> Result<Value, CliError> {
        let reg = registry();
        let definition = &reg.definitions[tool_index];
        let canonical_name = definition["name"].as_str().expect("tool name");
        let properties = definition["inputSchema"]["properties"]
            .as_object()
            .expect("tool properties");
        let args_map = args.as_object().expect("object arguments");
        if args_map.keys().any(|key| !properties.contains_key(key)) {
            let mut unknown_fields: Vec<&str> = args_map
                .keys()
                .filter(|key| !properties.contains_key(*key))
                .map(String::as_str)
                .collect();
            unknown_fields.sort_unstable();
            let allowed = &reg.allowed_fields[tool_index];
            let mut did_you_mean = serde_json::Map::new();
            for &unknown in &unknown_fields {
                let matches =
                    crate::discovery::suggest_names(unknown, allowed.iter().map(String::as_str), 3);
                if !matches.is_empty() {
                    did_you_mean.insert(unknown.to_owned(), json!(matches));
                }
            }
            let wraps_request = properties.contains_key("request");
            let mut details = json!({
                "tool": name,
                "unknown_fields": unknown_fields,
                "allowed_fields": allowed
            });
            if !did_you_mean.is_empty() {
                details["did_you_mean"] = Value::Object(did_you_mean);
            }
            if wraps_request && let Some(op) = discover_operation_name(canonical_name) {
                details["discover"] = json!({
                    "operation": "get",
                    "kind": "operation",
                    "name": op
                });
                details["hint"] = json!(format!(
                    "Nest operation parameters inside the 'request' object; call kiln_discover {{\"operation\":\"get\",\"kind\":\"operation\",\"name\":\"{op}\"}} for the exact request schema."
                ));
            } else if !allowed.is_empty() {
                details["hint"] =
                    json!(format!("Allowed fields for {name}: {}", allowed.join(", ")));
            }
            return Err(CliError::new(
                "invalid_arguments",
                format!(
                    "Tool arguments contain unknown field(s): {}",
                    unknown_fields.join(", ")
                ),
                details,
            ));
        }
        let required = &reg.required_fields[tool_index];
        if required.iter().any(|field| !args_map.contains_key(field)) {
            let missing_fields: Vec<&str> = required
                .iter()
                .filter(|field| !args_map.contains_key(*field))
                .map(String::as_str)
                .collect();
            let mut details = json!({
                "tool": name,
                "required": required,
                "missing_fields": missing_fields,
                "allowed_fields": &reg.allowed_fields[tool_index]
            });
            if missing_fields.contains(&"request")
                && let Some(op) = discover_operation_name(canonical_name)
            {
                details["discover"] = json!({
                    "operation": "get",
                    "kind": "operation",
                    "name": op
                });
                details["hint"] = json!(format!(
                    "Pass the operation payload under arguments.request; call kiln_discover {{\"operation\":\"get\",\"kind\":\"operation\",\"name\":\"{op}\"}} for the exact request schema."
                ));
            } else {
                details["hint"] = json!(format!(
                    "Provide required field(s) for {name}: {}",
                    missing_fields.join(", ")
                ));
            }
            return Err(CliError::new(
                "invalid_arguments",
                format!(
                    "Required tool argument(s) missing: {}",
                    missing_fields.join(", ")
                ),
                details,
            ));
        }
        fn text_ref<'a>(tool: &str, args: &'a Value, field: &str) -> Result<&'a str, CliError> {
            args.get(field).and_then(Value::as_str).ok_or_else(|| {
                CliError::new(
                    "invalid_arguments",
                    format!("{field} must be a string"),
                    json!({"tool": tool, "field": field}),
                )
            })
        }
        let text = |args: &Value, field: &str| text_ref(name, args, field).map(str::to_owned);
        let take_field =
            |args: &mut Value, field: &str| args.as_object_mut().and_then(|map| map.remove(field));
        let take_request = |args: &mut Value| take_field(args, "request").unwrap_or(Value::Null);
        let req_err = |code: &str, op: &str, err: serde_json::Error| {
            crate::request_deserialization_error_with_tool(code, op, Some(name), err)
        };
        match canonical_name {
            "kiln_change" => self
                .project
                .change(crate::changes::ChangeRequest::from_value(take_request(
                    &mut args,
                ))?),
            "kiln_discover" => {
                self.project
                    .discover(crate::discovery::DiscoveryRequest::from_value(
                        take_request(&mut args),
                    )?)
            }
            "kiln_query" => {
                self.project
                    .query(crate::query::QueryRequest::from_value(take_request(
                        &mut args,
                    ))?)
            }
            "kiln_native_authoring" => self.project.native_authoring(
                crate::toolchain::native_authoring::NativeAuthoringRequest::from_value(
                    take_request(&mut args),
                )?,
            ),
            "kiln_doctor" => self.project.doctor(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "doctor", e))?,
            ),
            "kiln_ui_layout_batch" => self.project.ui_layout_batch(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "ui-layout-batch", e))?,
            ),
            "kiln_ui_layout" => self.project.ui_layout(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "ui-layout", e))?,
            ),
            "kiln_transact" => self.project.transaction(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "transact", e))?,
            ),
            "kiln_world" => self.project.world(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "world", e))?,
            ),
            "kiln_tiles" => self.project.tiles(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "tiles", e))?,
            ),
            "kiln_asset_pipeline" => self.project.asset_pipeline(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "asset-pipeline", e))?,
            ),
            "kiln_progress" => self.project.progress(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "progress", e))?,
            ),
            "kiln_platform" => self.project.platform(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "platform", e))?,
            ),
            "kiln_audio" => self.project.audio(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "audio", e))?,
            ),
            "kiln_behavior" => self.project.behavior(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "behavior", e))?,
            ),
            "kiln_sequence" => self.project.sequence(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "sequence", e))?,
            ),
            "kiln_sprites" => self.project.sprites(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "sprites", e))?,
            ),
            "kiln_effects" => self.project.effects(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "effects", e))?,
            ),
            "kiln_trails" => self.project.trails(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "trails", e))?,
            ),
            "kiln_material" => self.project.material(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "material", e))?,
            ),
            "kiln_collider" => self.project.collider(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "collider", e))?,
            ),
            "kiln_navigation" => self.project.navigation(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "navigation", e))?,
            ),
            "kiln_navigation2d" => self.project.navigation2d(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "navigation2d", e))?,
            ),
            "kiln_character" => self.project.character(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "character", e))?,
            ),
            prefab if prefab.starts_with("kiln_prefab_") => self
                .project
                .prefab_operation(prefab.trim_start_matches("kiln_prefab_"), args),
            "kiln_debug" => self.project.debug(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_debug_request", "debug", e))?,
            ),
            "kiln_project" => {
                let summary = take_field(&mut args, "summary")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                if summary {
                    self.project.describe_summary()
                } else {
                    self.project.describe()
                }
            }
            "kiln_test_suite" => self.project.verification_suite(),
            "kiln_schema" => self.project.schema(),
            "kiln_build" => {
                let request: crate::toolchain::BuildRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                crate::toolchain::build_request(self.project.root(), request)
            }
            "kiln_build_status" => crate::toolchain::status(self.project.root()),
            "kiln_test" => crate::toolchain::test_project_request(self.project.root(), &args),
            "kiln_inspect" => {
                let path = text(&args, "path")?;
                let source_only = take_field(&mut args, "source_only")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let summary = take_field(&mut args, "summary")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let entity_ids: Vec<String> = take_field(&mut args, "entity_ids")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_default();
                if entity_ids.len() > 256 {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "entity_ids may list at most 256 entities",
                        json!({"tool": name, "maximum": 256, "actual": entity_ids.len()}),
                    ));
                }
                self.project
                    .inspect_filtered(&path, source_only, summary, &entity_ids)
            }
            "kiln_scene_diff" => {
                let from = text(&args, "from")?;
                let to = text(&args, "to")?;
                let max_changes = take_field(&mut args, "max_changes")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::scene_diff::DEFAULT_MAX_CHANGES);
                crate::scene_diff::diff_project_scenes(
                    &self.project,
                    &from,
                    &to,
                    crate::scene_diff::SceneDiffOptions { max_changes },
                )
            }
            "kiln_image_diff" => {
                let from = text(&args, "from")?;
                let to = text(&args, "to")?;
                let channel_tolerance = take_field(&mut args, "channel_tolerance")
                    .map(serde_json::from_value::<u8>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(0);
                let max_diff_percent = take_field(&mut args, "max_diff_percent")
                    .map(serde_json::from_value::<f64>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let heatmap = take_field(&mut args, "heatmap")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::image_diff::diff_project_images(
                    &self.project,
                    &from,
                    &to,
                    channel_tolerance,
                    max_diff_percent,
                    heatmap.as_deref(),
                )
            }
            "kiln_script_check" => {
                let file = take_field(&mut args, "file")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let source = take_field(&mut args, "source")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let scene = take_field(&mut args, "scene")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let all_scenes = take_field(&mut args, "all_scenes")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let dry_run_ticks = take_field(&mut args, "dry_run_ticks")
                    .map(serde_json::from_value::<u32>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(0);
                let fuel_limit = take_field(&mut args, "fuel_limit")
                    .map(serde_json::from_value::<u32>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let params = take_field(&mut args, "params")
                    .map(
                        serde_json::from_value::<
                            std::collections::BTreeMap<
                                String,
                                engine_features::script_vm::ScriptValue,
                            >,
                        >,
                    )
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_default();
                crate::script_check::check_project_script_with_all_scenes(
                    &self.project,
                    file.as_deref(),
                    source.as_deref(),
                    scene.as_deref(),
                    all_scenes,
                    dry_run_ticks,
                    fuel_limit,
                    params,
                )
            }
            "kiln_perf_audit" => {
                let audit = crate::doctor::performance::audit(self.project.root());
                serde_json::to_value(audit).map_err(crate::serialization_error)
            }
            "kiln_project_context" => {
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let max_entities = take_field(&mut args, "max_entities")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::context::DEFAULT_MAX_ENTITIES);
                crate::context::build_project_context_with_options(
                    self.project.root(),
                    scene_path.as_deref(),
                    max_entities,
                )
            }
            "kiln_find_entities" => {
                let label = take_field(&mut args, "label")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let component = take_field(&mut args, "component")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let limit = take_field(&mut args, "limit")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::find::DEFAULT_FIND_LIMIT);
                crate::find::find_project_entities(
                    self.project.root(),
                    &crate::find::FindOptions {
                        label: label.as_deref(),
                        component: component.as_deref(),
                        scene: scene_path.as_deref(),
                        limit,
                    },
                )
            }
            "kiln_asset_audit" => {
                let top_largest = take_field(&mut args, "top_largest")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::asset_audit::DEFAULT_TOP_LARGEST);
                crate::asset_audit::audit_project_assets(self.project.root(), top_largest)
            }
            "kiln_project_health" => {
                let dry_run_ticks = take_field(&mut args, "dry_run_ticks")
                    .map(serde_json::from_value::<u32>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::health::DEFAULT_HEALTH_TICKS);
                crate::health::build_project_health(self.project.root(), dry_run_ticks)
            }
            "kiln_scene_tree" => {
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let max_depth = take_field(&mut args, "max_depth")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::scene_tree::DEFAULT_MAX_DEPTH);
                let max_nodes = take_field(&mut args, "max_nodes")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::scene_tree::DEFAULT_MAX_NODES);
                crate::scene_tree::build_scene_tree(
                    self.project.root(),
                    scene_path.as_deref(),
                    max_depth,
                    max_nodes,
                )
            }
            "kiln_scene_budget" => {
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::budget::audit_project_budget(self.project.root(), scene_path.as_deref())
            }
            "kiln_perf_fix" => {
                let dry_run = take_field(&mut args, "dry_run")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                crate::perf_fix::apply_perf_fix(self.project.root(), dry_run)
            }
            "kiln_component_schema" => {
                let component = take_field(&mut args, "component")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let filter = take_field(&mut args, "filter")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::schema::query_component_schema(component.as_deref(), filter.as_deref())
            }
            "kiln_validate_scenes" => {
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::validate_scenes::validate_project_scenes(
                    self.project.root(),
                    scene_path.as_deref(),
                )
            }
            "kiln_see" => {
                let request: crate::see::SeeRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                self.project.see(request)
            }
            "kiln_set" => {
                let request: crate::set::SetRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                self.project.set_field(request)
            }
            "kiln_playtest" => {
                let request = crate::playtest::parse_mcp_request(args)?;
                crate::playtest::run_project_playtest(&self.project, request)
            }
            "kiln_why" => {
                let request: crate::why::WhyRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                self.project.why(request)
            }
            "kiln_apply" => {
                let path = text(&args, "path")?;
                let request = take_field(&mut args, "request").ok_or_else(|| {
                    CliError::new(
                        "invalid_arguments",
                        "request is required",
                        json!({"tool": name}),
                    )
                })?;
                self.project.apply(
                    &path,
                    serde_json::from_value(request)
                        .map_err(|e| req_err("invalid_arguments", "apply", e))?,
                )
            }
            "kiln_undo" => self.project.undo(
                text_ref(name, &args, "path")?,
                text_ref(name, &args, "transaction_id")?,
                text(&args, "request_id")?,
            ),
            "kiln_scene_create" => self.project.create_scene(
                text_ref(name, &args, "path")?,
                text_ref(name, &args, "template")?,
            ),
            "kiln_assets" => Ok(json!({"assets":self.project.assets()?})),
            "kiln_asset_import" => self
                .project
                .import_asset_path(text_ref(name, &args, "path")?),
            "kiln_feedback_batch" => self.project.feedback_batch(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "feedback-batch", e))?,
            ),
            "kiln_feedback" => self.project.feedback(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "feedback", e))?,
            ),
            "kiln_scenario" => self.project.scenario(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "scenario", e))?,
            ),
            "kiln_profile" => self.project.profile_input(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "profile", e))?,
            ),
            "kiln_simulate" => {
                let path = text(&args, "path")?;
                let ticks = args
                    .get("ticks")
                    .and_then(Value::as_u64)
                    .filter(|ticks| *ticks <= 100000)
                    .ok_or_else(|| {
                        CliError::new(
                            "invalid_arguments",
                            "ticks must be an integer between 0 and 100000",
                            json!({}),
                        )
                    })? as u32;
                let seed = args
                    .get("seed")
                    .map(|seed| {
                        seed.as_u64().ok_or_else(|| {
                            CliError::new(
                                "invalid_arguments",
                                "seed must be an unsigned integer",
                                json!({}),
                            )
                        })
                    })
                    .transpose()?
                    .unwrap_or(1);
                let inputs = serde_json::from_value(
                    take_field(&mut args, "inputs").unwrap_or_else(|| json!([])),
                )
                .map_err(|e| CliError::new("invalid_arguments", e.to_string(), json!({})))?;
                let paths: Vec<String> = take_field(&mut args, "paths")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| CliError::new("invalid_arguments", e.to_string(), json!({})))?
                    .unwrap_or_default();
                let no_checkpoint = take_field(&mut args, "no_checkpoint")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(|e| CliError::new("invalid_arguments", e.to_string(), json!({})))?
                    .unwrap_or(false);
                self.project.simulate_with_options(
                    &path,
                    ticks,
                    seed,
                    inputs,
                    &paths,
                    no_checkpoint,
                )
            }
            "kiln_export" => {
                let path = text(&args, "path")?;
                let output = confined_path(self.project.root(), &text(&args, "output")?, true)?;
                if let Some(map) = args.as_object_mut() {
                    map.remove("path");
                    map.remove("output");
                }
                let mut options: crate::export::ExportOptions =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                if let Some(icon) = &options.icon {
                    options.icon = Some(confined_path(
                        self.project.root(),
                        &icon.to_string_lossy(),
                        false,
                    )?);
                }
                self.project
                    .export_with_options(&path, &self.web, &output, options)
            }
            "kiln_replay_release" => {
                let output = take_field(&mut args, "output")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .map(|rel| crate::resolve_replay_evidence_path(self.project.root(), &rel))
                    .transpose()?;
                let gzip_snapshots = take_field(&mut args, "gzip_snapshots")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let node = take_field(&mut args, "node")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_else(|| "node".into());
                crate::run_replay_release(
                    self.project.root(),
                    output.as_deref(),
                    gzip_snapshots,
                    &node,
                )
            }
            _ => Err(CliError::new("unknown_tool", "Unknown tool", json!({}))),
        }
    }
}

pub fn tool_definitions() -> Vec<Value> {
    registry().definitions.clone()
}

pub fn compact_tool_definitions() -> Vec<Value> {
    registry().compact_definitions.clone()
}

fn discover_operation_name(tool_name: &str) -> Option<&'static str> {
    let suffix = tool_name
        .strip_prefix("kiln_")
        .or_else(|| tool_name.strip_prefix("engine_"))?;
    Some(match suffix {
        "change" => "change",
        "discover" => "discover",
        "query" => "query",
        "native_authoring" => "native-authoring",
        "doctor" => "doctor",
        "ui_layout_batch" => "ui-layout-batch",
        "ui_layout" => "ui-layout",
        "transact" => "transact",
        "world" => "world",
        "tiles" => "tiles",
        "asset_pipeline" => "asset-pipeline",
        "progress" => "progress",
        "platform" => "platform",
        "audio" => "audio",
        "behavior" => "behavior",
        "sequence" => "sequence",
        "sprites" => "sprites",
        "effects" => "effects",
        "trails" => "trails",
        "material" => "material",
        "collider" => "collider",
        "navigation" => "navigation",
        "navigation2d" => "navigation2d",
        "character" => "character",
        "debug" => "debug",
        "apply" => "apply",
        "scenario" => "scenario",
        "feedback" => "feedback",
        "feedback_batch" => "feedback-batch",
        "profile" => "profile",
        _ => return None,
    })
}

fn compact_description(description: &str) -> String {
    let trimmed = description.trim();
    let sentence = match (trimmed.find(". "), trimmed.find("; ")) {
        (Some(a), Some(b)) => &trimmed[..a.min(b)],
        (Some(a), None) => &trimmed[..a],
        (None, Some(b)) => &trimmed[..b],
        (None, None) => trimmed,
    };
    if sentence.ends_with('.') {
        sentence.to_owned()
    } else {
        format!("{sentence}.")
    }
}

fn slim_property_map(
    properties: &serde_json::Map<String, Value>,
) -> serde_json::Map<String, Value> {
    let mut slim = serde_json::Map::new();
    for (key, value) in properties {
        let mut prop = serde_json::Map::new();
        if let Some(kind) = value.get("type") {
            prop.insert("type".into(), kind.clone());
        }
        if let Some(enum_values) = value.get("enum") {
            prop.insert("enum".into(), enum_values.clone());
        }
        slim.insert(key.clone(), Value::Object(prop));
    }
    slim
}

fn extract_discriminators(schema: &Value) -> Option<(&'static str, Vec<Value>)> {
    let variants = schema.get("oneOf").and_then(Value::as_array)?;
    for key in ["operation", "action"] {
        let mut values = Vec::new();
        for variant in variants {
            if let Some(tag) = variant
                .get("properties")
                .and_then(|props| props.get(key))
                .and_then(|field| field.get("const"))
                .and_then(Value::as_str)
            {
                let item = Value::String(tag.to_owned());
                if !values.contains(&item) {
                    values.push(item);
                }
            }
        }
        if !values.is_empty() {
            return Some((key, values));
        }
    }
    None
}

fn compact_tool_definition(tool: &Value) -> Value {
    let name = tool["name"].as_str().unwrap_or("");
    if name == "kiln_discover" {
        return tool.clone();
    }
    let mut compact = tool.clone();
    if let Some(annotations) = compact
        .get_mut("annotations")
        .and_then(Value::as_object_mut)
    {
        if annotations.get("openWorldHint") == Some(&Value::Bool(false)) {
            annotations.remove("openWorldHint");
        }
        if annotations.get("readOnlyHint") == Some(&Value::Bool(true))
            && annotations.get("destructiveHint") == Some(&Value::Bool(false))
        {
            annotations.remove("destructiveHint");
        } else if annotations.get("readOnlyHint") == Some(&Value::Bool(false)) {
            annotations.remove("readOnlyHint");
        }
    }
    if let Some(desc) = tool["description"].as_str() {
        compact["description"] = Value::String(compact_description(desc));
    }
    if let Some(op) = discover_operation_name(name)
        && let Some(properties) = tool["inputSchema"]["properties"].as_object()
        && let Some(request_schema) = properties.get("request")
    {
        let hint = format!("kiln_discover '{op}'");
        let compact_request = if let Some((key, values)) = extract_discriminators(request_schema) {
            json!({
                "type": "object",
                "required": [key],
                "properties": {
                    key: {"type": "string", "enum": values}
                },
                "description": hint
            })
        } else {
            json!({
                "type": "object",
                "description": hint
            })
        };
        let mut slim = slim_property_map(properties);
        slim.insert("request".into(), compact_request);
        compact["inputSchema"]["properties"] = Value::Object(slim);
        return compact;
    }
    if let Some(prefab_op) = name.strip_prefix("kiln_prefab_") {
        let required = tool["inputSchema"]["required"].clone();
        let mut schema = serde_json::Map::new();
        schema.insert("type".into(), json!("object"));
        if required.as_array().is_some_and(|arr| !arr.is_empty()) {
            schema.insert("required".into(), required);
        }
        schema.insert(
            "description".into(),
            json!(format!("kiln_discover 'prefab.{prefab_op}'")),
        );
        compact["inputSchema"] = Value::Object(schema);
        return compact;
    }
    if let Some(properties) = tool["inputSchema"]["properties"].as_object() {
        let required = tool["inputSchema"]["required"].clone();
        let has_required = required.as_array().is_some_and(|arr| !arr.is_empty());
        if !properties.is_empty() {
            let mut schema = serde_json::Map::new();
            schema.insert("type".into(), json!("object"));
            schema.insert(
                "properties".into(),
                Value::Object(slim_property_map(properties)),
            );
            if has_required {
                schema.insert("required".into(), required);
            }
            compact["inputSchema"] = Value::Object(schema);
        } else if !has_required {
            compact["inputSchema"] = json!({"type": "object"});
        }
    }
    compact
}

fn build_tool_definitions() -> Vec<Value> {
    let path = json!({"type":"string","description":"Project-relative path; no absolute, parent, hidden, or symlink paths"});
    let definitions = [
        (
            "kiln_build",
            "Compile matching native and Wasm profiles (or native_only:true to skip Wasm during iteration); dev favors iteration, release is required for export. Retain last good build on failure",
            json!({
                "profile":{"type":"string","enum":["dev","release"],"default":"release"},
                "native_only":{"type":"boolean","default":false,"description":"Compile only the native runtime, skipping Wasm and wasm-bindgen"}
            }),
            vec![],
            false,
        ),
        (
            "kiln_build_status",
            "Inspect source identity, selected application build and structured Cargo diagnostics",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_test",
            "Run game tests and scenarios, or select one Rust integration target for focused feedback",
            json!({"compact":{"type":"boolean","default":false},
                "rust_target":{"type":"string","pattern":"^[A-Za-z0-9_][A-Za-z0-9_-]*$",
                    "description":"Run only the named Cargo integration test target; returns partial Rust evidence"}}),
            vec![],
            false,
        ),
        (
            "kiln_test_suite",
            "Observe every declared regression scenario without building or running gameplay",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_project",
            "Discover scene identities, current revisions, assets, and capabilities (pass summary:true for a compact read-only bootstrap without capabilities schemas or implicit builds)",
            json!({"summary":{"type":"boolean","default":false,"description":"Return compact read-only bootstrap summary without static capabilities schemas or implicit builds"}}),
            vec![],
            true,
        ),
        (
            "kiln_discover",
            "Discover bounded capability summaries or exact selected component, resource, action, system, recipe and authoring contracts from the current application. Read-only: never builds, writes or runs game startup. Use returned identities for discovery consistency; obtain original authoring guards with inspect/query before editing.",
            json!({"request":crate::discovery::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_schema",
            "Discover component schemas and complete guarded authoring request schema",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_native_authoring",
            "Compile only the native dev application, then discover contracts, inspect source scenes, resolve guarded UI layout batches or apply guarded single-scene edits in a supervised worker. Never selects a paired publication or runs game startup. Preserve the original native context and document/catalog guards for apply and UI batches. Writes Cargo artifacts; apply writes scenes. Native authoring is not acceptance evidence.",
            json!({"request":crate::toolchain::native_authoring::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_change",
            "Prepare immutable guarded scene changes and evaluate fixed baseline/candidate scenarios in isolated pinned workers. prepare_prefab_rebase derives all linked scene instances from one observed prefab source, preserves explicit overrides and rejects the whole preparation on conflicts. Use job_start for durable background work, job_status for current progress, and generation-guarded job_cancel/job_resume controls; progress does not advance the control generation. Inspect evidence and publish exactly the passing tested candidate. New preparation/publication require a current selected application; retained evaluation/jobs/status/bundles and exact retries remain available after source changes. Never builds. Original observations and complete guards reject stale publication. Writes candidate/evaluation/job records; publish writes scenes.",
            json!({"request":crate::changes::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_query",
            "Query bounded authored entities or declared asset consumers across scenes and prefab sources, or verify a pinned project observation. Current application required for manifest projects; never builds, writes, recovers or runs startup. Entity predicates and fields use entity-relative JSON pointers.",
            json!({"request":crate::query::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_inspect",
            "Inspect a scene before editing; returns document_revision and complete content (or compact entity directory with summary:true / filtered entity_ids). source_only:true refuses build/recovery and never runs startup.",
            json!({
                "path": path,
                "source_only": {"type": "boolean", "default": false},
                "summary": {"type": "boolean", "default": false, "description": "Omit full component payloads and return guards plus a compact entity directory"},
                "entity_ids": {"type": "array", "maxItems": 256, "items": {"type": "string"}, "description": "Optional list of entity UUIDs to include"}
            }),
            vec!["path"],
            true,
        ),
        (
            "kiln_scene_diff",
            "Compute a compact deterministic structural diff between two project scene files (added/removed/modified entities and bounded RFC 6901 JSON-pointer component changes). Read-only: never builds, writes, or runs game startup.",
            json!({
                "from": path,
                "to": path,
                "max_changes": {"type": "integer", "minimum": 1, "maximum": 512, "default": 64, "description": "Maximum component-level JSON pointer changes to retain"}
            }),
            vec!["from", "to"],
            true,
        ),
        (
            "kiln_image_diff",
            "Compare two PNG images for visual regression testing. Reports changed pixels/percent, max channel delta, MAE, PSNR, tight changed_bounds box, and optional magenta/red diff heatmap PNG.",
            json!({
                "from": path,
                "to": path,
                "channel_tolerance": {"type": "integer", "minimum": 0, "maximum": 255, "default": 0, "description": "Per-channel absolute difference tolerated before counting a pixel as changed"},
                "max_diff_percent": {"type": "number", "minimum": 0.0, "maximum": 100.0, "description": "Optional max percentage of changed pixels still treated as matched"},
                "heatmap": {"type": "string", "description": "Optional project-relative output path for an RGBA diff heatmap PNG"}
            }),
            vec!["from", "to"],
            false,
        ),
        (
            "kiln_script_check",
            "Validate and fuel-profile engine.script@1 scripts (source, file, scene, or all_scenes) without booting.",
            json!({
                "file": {"type": "string", "description": "Project-relative script file path"},
                "source": {"type": "string", "description": "Inline script source code"},
                "scene": {"type": "string", "description": "Project-relative scene JSON path"},
                "all_scenes": {"type": "boolean", "default": false, "description": "Validate all discovered project scenes"},
                "dry_run_ticks": {"type": "integer", "minimum": 0, "maximum": 120, "default": 0},
                "fuel_limit": {"type": "integer", "minimum": 64, "maximum": 16384},
                "params": {"type": "object"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_perf_audit",
            "Static performance readiness audit. Inspects Cargo.toml ([profile.release], [profile.wasm-release]) and engine.toml ([build] physics2d/physics3d) without compiling.",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_project_context",
            "One-shot zero-compile project context snapshot. Returns engine.toml metadata, discovered project scenes, bounded entry-scene (or scene_path) entity/script summary, static performance readiness, and next-step CLI commands.",
            json!({
                "scene_path": {"type": "string", "description": "Optional project-relative scene path to inspect instead of engine.toml entry_scene"},
                "max_entities": {"type": "integer", "minimum": 1, "maximum": 256, "default": 64, "description": "Maximum entry-scene entities to include"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_find_entities",
            "Find entities across project scenes. Filters by label substring, component kind, or scene_path without compiling.",
            json!({
                "label": {"type": "string", "description": "Optional case-insensitive label/ID substring"},
                "component": {"type": "string", "description": "Optional exact component kind (e.g. engine.script@1)"},
                "scene_path": {"type": "string", "description": "Optional project-relative scene path"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 256, "default": 64, "description": "Maximum matches to return"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_asset_audit",
            "Audit project asset integrity and sizes. Reports missing references, orphans, extension totals, and largest files without compiling.",
            json!({
                "top_largest": {"type": "integer", "minimum": 1, "maximum": 50, "default": 10, "description": "Maximum largest asset entries to return"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_project_health",
            "One-shot zero-compile project health gate. Combines scene JSON integrity, all-scene script checks, asset audit, and performance readiness.",
            json!({
                "dry_run_ticks": {"type": "integer", "minimum": 0, "maximum": 120, "default": 10, "description": "Script dry-run ticks per scene"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_scene_tree",
            "Inspect scene entity hierarchy and tags. Returns bounded parent-child roots, depth, cycle/dangling counts, and component summary without compiling.",
            json!({
                "scene_path": {"type": "string", "description": "Optional project-relative scene path"},
                "max_depth": {"type": "integer", "minimum": 1, "maximum": 32, "default": 16, "description": "Maximum hierarchy depth"},
                "max_nodes": {"type": "integer", "minimum": 1, "maximum": 512, "default": 128, "description": "Maximum emitted nodes"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_scene_budget",
            "Audit scene GPU and runtime budgets. Checks local lights, shadow faces, scripts, views, and post effects against engine limits without compiling.",
            json!({
                "scene_path": {"type": "string", "description": "Optional project-relative scene path"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_perf_fix",
            "Patch Cargo.toml release profiles for performance. Surgically updates [profile.release] and adds [profile.wasm-release]; pass dry_run:true to preview without writing.",
            json!({
                "dry_run": {"type": "boolean", "default": false, "description": "Preview changes without modifying Cargo.toml"}
            }),
            vec![],
            false,
        ),
        (
            "kiln_component_schema",
            "Look up authoritative built-in component schemas without compiling. Pass component for exact fields or filter to search component kinds.",
            json!({
                "component": {"type": "string", "description": "Exact component kind (e.g. engine.material@1)"},
                "filter": {"type": "string", "description": "Case-insensitive substring filter over component kinds"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_validate_scenes",
            "Validate built-in component payloads across scenes without compiling. Skips custom game components cleanly.",
            json!({
                "scene_path": {"type": "string", "description": "Optional project-relative scene path"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_see",
            "Visually inspect a scene at tick N (framing, 2D/3D boxes, HUD overlaps, warnings, PNG/image_health).",
            json!({
                "scene": {"type": "string", "description": "Optional scene path (defaults to entry_scene)"},
                "tick": {"type": "integer", "minimum": 0, "maximum": 100000, "default": 0},
                "seed": {"type": "integer", "minimum": 0, "default": 1},
                "width": {"type": "integer", "minimum": 1, "maximum": 2048, "default": 800},
                "height": {"type": "integer", "minimum": 1, "maximum": 2048, "default": 450},
                "out": {"type": "string", "description": "Optional output PNG path"},
                "software": {"type": "boolean", "default": false, "description": "Force software wgpu fallback adapter"},
                "camera": {"type": "object", "description": "Optional camera override JSON"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_set",
            "Ergonomically set one component field (or replace/add a component) via guarded inspect + atomic apply. Defaults to engine.toml entry_scene when scene is omitted; accepts entity UUID or exact unique label; pass dry_run:true to preview without writing.",
            json!({
                "scene": {"type": "string", "description": "Optional project-relative scene path (defaults to engine.toml entry_scene)"},
                "entity": {"type": "string", "description": "Target entity UUID or exact unique entity label"},
                "component": {"type": "string", "description": "Target component kind (e.g. engine.transform3d@1)"},
                "pointer": {"type": "string", "description": "Optional RFC 6901 JSON pointer within component (e.g. /translation/0)"},
                "value": {"description": "Replacement JSON value"},
                "dry_run": {"type": "boolean", "default": false, "description": "Validate without writing"}
            }),
            vec!["entity", "component", "value"],
            false,
        ),
        (
            "kiln_playtest",
            "Run N parallel deterministic bot playtests to measure pacing, reachability, entropy, and skill spread.",
            crate::playtest::mcp_properties(),
            vec![],
            true,
        ),
        (
            "kiln_why",
            "Retroactively explain why a snapshot JSON pointer holds its value at tick T (writer, triggers, causal chain).",
            json!({
                "scene": {"type": "string"},
                "scenario": {"type": "string"},
                "tick": {"type": "integer", "minimum": 0, "maximum": 10000},
                "pointer": {"type": "string"},
                "seed": {"type": "integer", "minimum": 0},
                "lookback": {"type": "integer", "minimum": 0, "maximum": 10000, "default": 120},
                "depth": {"type": "integer", "minimum": 1, "maximum": 8, "default": 2},
                "timeout_ms": {"type": "integer", "minimum": 100, "maximum": 30000, "default": 5000}
            }),
            vec!["pointer"],
            true,
        ),
        (
            "kiln_apply",
            "Persist an atomic guarded scene authoring transaction (or pass params.dry_run:true to validate guards, operations, schemas and assets without writing); stale revisions and invalid final scenes fail without mutation",
            json!({"path":path,"request":apply_request_schema()}),
            vec!["path", "request"],
            false,
        ),
        (
            "kiln_undo",
            "Guardedly undo a transaction only if the scene is still at its committed revision",
            json!({"path":path,"transaction_id":{"type":"string","format":"uuid"},"request_id":{"type":"string"}}),
            vec!["path", "transaction_id", "request_id"],
            false,
        ),
        (
            "kiln_scene_create",
            "Create a new persistent empty or arena scene; existing paths are never overwritten",
            json!({"path":path,"template":{"enum":["empty","arena"]}}),
            vec!["path", "template"],
            false,
        ),
        (
            "kiln_tiles",
            "Inspect named tile maps, prepare bounded paint/fill/rectangle/stamp edits, or preview fixed-tick tile animation in isolation. Returns original guards, complete visual/collision projection and exact apply operations; sampled preview frames are never source projections. Current application required; never builds, writes or runs startup. Persist all returned operations together with guarded apply/transact.",
            json!({"request":crate::tiles::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_asset_pipeline",
            "Inspect asset dependencies, prepare tracked-source imports and three-way reimports, or atomically publish a reviewed plan with original guards. Immutable runtime assets; explicit merge conflicts; fresh build required. Undo/status use kiln_transact.",
            json!({"request":crate::asset_pipeline::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_progress",
            "Inspect a durable progress save, preview guarded schema migrations, capture isolated play, or verify fresh-entry reconstruction. Requires a fresh selected build; never builds, writes saves or changes a live game.",
            json!({"request":crate::progress::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_platform",
            "Platform-services agent surface: catalog (contract, manifest, bindings per target, provider support, packaging), schema (paged contract schemas), inspect (platform tables of a restored world), validate_event, bindings_template, journal (read a host journal, compare with a save) and simulate (mock device faults in memory). Requires a fresh selected build and an application that installs engine_platform; never builds. Only simulate runs, and it runs in memory and writes nothing.",
            json!({"request":crate::platform::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_audio",
            "Inspect audio mixer buses, named cues and adaptive music, or preview bounded fixed-tick cue, mix and music decisions in isolation. Requires original document/catalog guards and a current application; never builds, writes or runs game startup. Returns complete validated candidate and guarded apply operations.",
            json!({"request":crate::audio::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_sprites",
            "Prepare a static sprite from an imported texture and pixel rectangle, inspect clips, or run an isolated preview without game startup. Returns original guards and candidate operations/state. Persist through guarded apply/transact.",
            json!({"request":crate::sprites::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_behavior",
            "Inspect authored state machines and registered command/condition contracts, or prepare a complete validated replacement using original document/catalog guards. Requires a current application; never builds, writes, executes commands or runs game startup. Publish exact returned operations through guarded apply/transact; runtime transition decisions are available in debugger snapshots.",
            json!({"request":crate::behavior::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_sequence",
            "Discover typed animation targets and ownership diagnostics, prepare guarded multi-entity sequences, or describe an isolated browser preview. Requires a current application, never builds, writes, steps a live game or runs game startup. Preview descriptors are not executed evidence. Publish exact returned operations using the original document/catalog guards.",
            json!({"request":crate::sequence::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_effects",
            "Inspect authored particle emitters or run a bounded isolated preview. Returns original scene/catalog guards and deterministic state, render instances and saturation counters. Requires a current application; never starts gameplay, builds or writes. Persist candidate components with guarded apply/transact.",
            json!({"request":crate::effects::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_trails",
            "Inspect bounded trail contracts, prepare complete guarded candidates, or preview Rust-driven motion and immutable ribbons. Requires current application and original scene/catalog guards for prepare/preview; never builds, writes, starts gameplay or steps a live game. Publish exact returned operations through guarded apply/transact.",
            json!({"request":crate::trails::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_material",
            "Inspect an immutable material program, prepare a guarded surface binding or describe an isolated preview. Pure WGSL validation returns source-located diagnostics; preview descriptors are not GPU execution evidence. Requires a current application, never builds, writes or runs game startup. Publish assets through import and scene changes through guarded apply/transact.",
            json!({"request":crate::material::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_collider",
            "Inspect imported static GLB geometry or prepare bounded convex/compound/triangle collision. Read-only, current application required; original destination guards are mandatory for preparation. Publish returned exact operations through guarded apply/transact.",
            json!({"request":crate::collider::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_navigation",
            "Inspect, prepare or route on static 3D navigation. Current application required; never builds, recovers, writes scenes or executes startup. Preparation returns an observed guarded candidate; route reports projection and search failures explicitly.",
            json!({"request":crate::navigation::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_navigation2d",
            "Inspect explicit XY grids, prepare complete grid/frame candidates, or query conservative clearance-aware routes. Current application required; preparation and route queries retain original document/catalog guards. Read-only, no startup or live physics. Publish exact prepared operations through guarded apply/transact.",
            json!({"request":crate::navigation2d::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_character",
            "Inspect character skeletons/clips/materials; prepare or retarget asset fragments, or prepare_controllable/validate_controllable, prepare_interaction/validate_interaction and prepare_game_flow/validate_game_flow for opt-in local 2D recipes. Recipe preparation requires a current application, returns original guards and complete scene operations, validates wiring without startup, and never writes a scene. Publish with guarded kiln_apply.",
            json!({"request":crate::character::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_doctor",
            "Read-only authored-scene and target prerequisite checks. Reuses the current game's validators; never builds, runs startup, exports or repairs. Inspect result.passed and coverage, not only transport ok.",
            json!({"request":crate::doctor::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_ui_layout_batch",
            "Resolve 1..16 authored UI queries with one observation guard, reusing scene admission. Optional original scene/catalog guards reject stale observations. No startup or writes; no partial results on failure. Maximum request 64 KiB and results 8 MiB.",
            json!({"request":crate::ui::batch_request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_ui_layout",
            "Resolve authored UI at a viewport without executing startup: rectangles, clipping, scroll limits, focus order and bounded diagnostics. Pass entity_ids (<=256) or diagnostics_only:true to scope payloads while keeping revisions, diagnostics and input; does not write scenes or advance simulation.",
            json!({"request":crate::ui::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_world",
            "Validate a world's declared scene graph or return a pinned bundle; coordinated authored graph edits use kiln_transact",
            json!({"request":crate::world::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_transact",
            "Apply or undo a guarded group of scene/world/prefab-instance edits with one durable decision, recover interrupted publication, or inspect a retry receipt. Supply observed read-set revisions; uncertain retries reuse the exact request ID and payload.",
            json!({"request":crate::transaction::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_assets",
            "List imported content-addressed GLB, PNG, JPEG and WAV assets",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_asset_import",
            "Import a project-local GLB, PNG, JPEG or WAV into immutable storage. Use result.asset_id (not id) as the component asset reference; repeated identical bytes return the same receipt.",
            json!({"path":path}),
            vec!["path"],
            false,
        ),
        (
            "kiln_debug",
            "Create isolated paused game experiments, step with guards, query bounded state, inspect event provenance, replay, restore checkpoints, and export evidence. Game callbacks execute in deadline-supervised processes.",
            json!({"request":crate::debug::schema::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_feedback_batch",
            "Compile native dev once, pin 1–50 named scenarios and run each in a fresh runtime under one worker deadline. Rechecks all sources before returning. Native feedback only; not full verification or device evidence.",
            json!({"request":crate::toolchain::feedback::batch_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_feedback",
            "Compile only the native dev application and run a deadline-supervised scenario with save continuation and optional native GPU captures at input boundaries. Never selects or publishes a native/Wasm bundle. Check passed; this is not full verification.",
            json!({"request":crate::toolchain::feedback::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_scenario",
            "Run named actions in scene or session mode and evaluate complete state assertions; failed assertions return passed:false",
            json!({"request":crate::scenario::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_profile",
            "Measure native monotonic elapsed time around systems and phases (including preemption and callback blocking) for a pinned scene/session scenario on the fresh selected build; no rebuild or selection, exact unprofiled replay comparison, bounded report, check passed",
            json!({"request":crate::profile::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_simulate",
            "Run a bounded native simulation and return structured state (or selected paths + state_hash) and optional checkpoint",
            json!({
                "path": path,
                "ticks": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 100000
                },
                "seed": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": u32::MAX
                },
                "paths": {
                    "type": "array",
                    "maxItems": 32,
                    "items": {"type": "string", "maxLength": 1024},
                    "description": "Optional JSON pointers to read instead of returning the full snapshot"
                },
                "no_checkpoint": {
                    "type": "boolean",
                    "default": false,
                    "description": "Omit the serialized checkpoint payload from the reply"
                },
                "inputs": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "move_x": {
                                "type": "number",
                                "minimum": -1,
                                "maximum": 1
                            },
                            "move_z": {
                                "type": "number",
                                "minimum": -1,
                                "maximum": 1
                            },
                            "dash": {
                                "type": "boolean"
                            }
                        }
                    }
                }
            }),
            vec!["path", "ticks"],
            true,
        ),
        (
            "kiln_export",
            "Export a scene or complete world into a fresh project-relative directory. Web is the default; macOS and Windows apps require their matching host OS and an explicit stable app_id. Desktop uses the same offline web player in a Rust app window.",
            crate::export::mcp_properties(path.clone()),
            vec!["path", "output"],
            false,
        ),
        (
            "kiln_replay_release",
            "Replay the selected paired release across native and Wasm without rebuilding",
            json!({
                "output": {
                    "type": "string",
                    "description": "Optional fresh project-relative path under .engine/evidence/ or test-results/"
                },
                "gzip_snapshots": {
                    "type": "boolean",
                    "default": false
                },
                "node": {
                    "type": "string",
                    "default": "node"
                }
            }),
            vec![],
            true,
        ),
    ];
    let mut tools: Vec<Value> = definitions
        .into_iter()
        .map(|(name, description, properties, required, read_only)| {
            json!({
                "name": name,
                "description": description,
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": properties,
                    "required": required
                },
                "annotations": {
                    "readOnlyHint": read_only,
                    "destructiveHint": !read_only,
                    "openWorldHint": false
                }
            })
        })
        .collect();
    for operation in [
        "list",
        "inspect",
        "prepare",
        "preview",
        "put",
        "capture",
        "instantiate",
        "rebase",
        "set_parameters",
    ] {
        tools.push(json!({
            "name": format!("kiln_prefab_{operation}"),
            "description": format!("Prefab {operation}; persistent writes require request_id and explicit revision guards"),
            "inputSchema": crate::content::prefab_operation_schema(operation),
            "annotations": {
                "readOnlyHint": (["list", "inspect", "prepare", "preview"].contains(&operation)),
                "destructiveHint": !["list", "inspect", "prepare", "preview"].contains(&operation),
                "openWorldHint": false
            }
        }));
    }
    tools
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn rpc_error_with_data(id: Value, code: i32, message: &str, data: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message,"data":data}})
}

pub fn run_stdio(project: &Path, web: &Path) -> Result<(), CliError> {
    run_stdio_with_options(project, web, true)
}

pub fn run_stdio_with_options(
    project: &Path,
    web: &Path,
    compact_schemas: bool,
) -> Result<(), CliError> {
    let mut adapter = McpAdapter::new_with_options(project, web, compact_schemas)?;
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = BufWriter::with_capacity(64 * 1024, stdout.lock());
    let mut bytes = Vec::with_capacity(4096);
    loop {
        bytes.clear();
        let count = Read::by_ref(&mut input)
            .take(MAX_DOCUMENT_BYTES + 1)
            .read_until(b'\n', &mut bytes)
            .map_err(|e| CliError::new("stdio_read", e.to_string(), json!({})))?;
        if count == 0 {
            return Ok(());
        }
        if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
            return Err(CliError::new(
                "size_limit",
                "MCP request line exceeds 16 MiB",
                json!({}),
            ));
        }
        // Check the original wire text before objects can discard duplicate
        // guards or action fields. Embedded save_json is validated separately.
        let message = std::str::from_utf8(&bytes)
            .map_err(|error| error.to_string())
            .and_then(|source| {
                engine_model::parse_unique_json(source, MAX_DOCUMENT_BYTES as usize)
            });
        let wrote = match message {
            Ok(message) => adapter.handle_to_writer(message, &mut output)?,
            Err(_) => {
                serde_json::to_writer(&mut output, &rpc_error(Value::Null, -32700, "Invalid JSON"))
                    .map_err(crate::serialization_error)?;
                true
            }
        };
        if wrote {
            output
                .write_all(b"\n")
                .and_then(|_| output.flush())
                .map_err(|e| CliError::new("stdio_write", e.to_string(), json!({})))?;
        }
        if bytes.capacity() > 64 * 1024 {
            bytes.shrink_to(64 * 1024);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_adapter(compact: bool) -> (tempfile::TempDir, McpAdapter) {
        let dir = tempfile::tempdir().unwrap();
        let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), compact).unwrap();
        let init = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-11-25"}
            }))
            .unwrap();
        assert!(init.get("result").is_some());
        assert!(
            adapter
                .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .is_none()
        );
        (dir, adapter)
    }

    #[test]
    fn unknown_tool_and_method_return_structured_suggestions_and_match_writer() {
        let (_dir, mut adapter) = ready_adapter(true);
        for (typo, expected) in [
            ("engine_insepct", "kiln_inspect"),
            ("kiln_insepct", "kiln_inspect"),
            ("insepct", "kiln_inspect"),
            ("engine_scenrio", "kiln_scenario"),
        ] {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {"name": typo, "arguments": {}}
            });
            let resp = adapter.handle(req.clone()).unwrap();
            assert_eq!(resp["error"]["code"], -32602);
            assert!(
                resp["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains(expected),
                "expected '{expected}' in message for typo '{typo}': {resp}"
            );
            let suggestions = resp["error"]["data"]["suggestions"].as_array().unwrap();
            assert!(
                suggestions.iter().any(|v| v == expected),
                "expected '{expected}' in suggestions for '{typo}': {suggestions:?}"
            );
            let mut buf = Vec::new();
            assert!(adapter.handle_to_writer(req, &mut buf).unwrap());
            let streamed: Value = serde_json::from_slice(&buf).unwrap();
            assert_eq!(streamed, resp);
        }

        let bad_method = json!({"jsonrpc": "2.0", "id": 11, "method": "tools/unknown"});
        let resp = adapter.handle(bad_method.clone()).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
        assert!(
            resp["error"]["data"]["supported_methods"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "tools/call")
        );
        let mut buf = Vec::new();
        assert!(adapter.handle_to_writer(bad_method, &mut buf).unwrap());
        let streamed: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(streamed, resp);
    }

    #[test]
    fn argument_errors_include_did_you_mean_and_request_nesting_hints() {
        let (_dir, mut adapter) = ready_adapter(true);
        // Typo in argument key on engine_inspect suggests the closest allowed key.
        let typo_arg = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": {
                    "name": "engine_inspect",
                    "arguments": {"path": "scene.scene.json", "entity_id": ["e1"]}
                }
            }))
            .unwrap();
        let err = &typo_arg["result"]["structuredContent"]["error"];
        assert_eq!(err["code"], "invalid_arguments");
        assert_eq!(err["details"]["unknown_fields"], json!(["entity_id"]));
        assert!(
            err["details"]["did_you_mean"]["entity_id"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "entity_ids")
        );

        // Passing operation fields at top level on a request-wrapped tool gives nesting hint + discover pointer.
        let unnested = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {
                    "name": "engine_scenario",
                    "arguments": {"path": "scene.scene.json", "ticks": 1}
                }
            }))
            .unwrap();
        let err = &unnested["result"]["structuredContent"]["error"];
        assert_eq!(err["code"], "invalid_arguments");
        assert_eq!(err["details"]["discover"]["name"], "scenario");
        assert!(err["details"]["hint"].as_str().unwrap().contains("request"));

        // Missing required 'request' field includes discover pointer and hint.
        let missing_req = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 22,
                "method": "tools/call",
                "params": {
                    "name": "engine_profile",
                    "arguments": {}
                }
            }))
            .unwrap();
        let err = &missing_req["result"]["structuredContent"]["error"];
        assert_eq!(err["code"], "invalid_arguments");
        assert_eq!(err["details"]["missing_fields"], json!(["request"]));
        assert_eq!(err["details"]["discover"]["name"], "profile");
    }

    #[test]
    fn compact_tool_definitions_stay_under_30_kib_budget() {
        let compact = compact_tool_definitions();
        let bytes = serde_json::to_vec(&compact).unwrap().len();
        eprintln!("COMPACT_MCP_BYTES={bytes}");
        assert!(
            bytes < 30_000,
            "expected compact MCP tool list < 30 KiB, got {bytes} B"
        );
    }
}
