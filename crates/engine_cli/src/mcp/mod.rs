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
    core_definitions: Vec<Value>,
    core_full_definitions: Vec<Value>,
    tools_list_raw: Box<RawValue>,
    compact_tools_list_raw: Box<RawValue>,
    core_tools_list_raw: Box<RawValue>,
    core_full_tools_list_raw: Box<RawValue>,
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
        let core_definitions: Vec<Value> = compact_definitions
            .iter()
            .filter(|tool| {
                tool["name"]
                    .as_str()
                    .is_some_and(crate::self_teach::is_core_mcp_tool)
            })
            .cloned()
            .collect();
        let core_full_definitions: Vec<Value> = definitions
            .iter()
            .filter(|tool| {
                tool["name"]
                    .as_str()
                    .is_some_and(crate::self_teach::is_core_mcp_tool)
            })
            .cloned()
            .collect();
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
        let core_tools_list_raw = RawValue::from_string(
            serde_json::to_string(&ToolsList {
                tools: &core_definitions,
            })
            .expect("core tool definitions JSON"),
        )
        .expect("valid core tool list JSON");
        let core_full_tools_list_raw = RawValue::from_string(
            serde_json::to_string(&ToolsList {
                tools: &core_full_definitions,
            })
            .expect("core full tool definitions JSON"),
        )
        .expect("valid core full tool list JSON");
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
        // Ergonomic shorthand aliases matching CLI subcommand names without inflating tools/list.
        for (alias, canonical) in [
            ("context", "kiln_project_context"),
            ("health", "kiln_project_health"),
            ("find", "kiln_find_entities"),
            ("budget", "kiln_scene_budget"),
        ] {
            if let Some(&idx) = index.get(canonical) {
                index.entry(format!("kiln_{alias}")).or_insert(idx);
                index.entry(format!("engine_{alias}")).or_insert(idx);
            }
        }
        // Bare collab_* aliases so agents can invoke either `kiln_collab_*` or `collab_*`.
        for collab_alias in [
            "collab_status",
            "collab_claim",
            "collab_release",
            "collab_apply",
            "collab_asset_job",
        ] {
            if let Some(&idx) = index.get(&format!("kiln_{collab_alias}")) {
                index.entry(collab_alias.to_owned()).or_insert(idx);
            }
        }
        tool_names.sort_unstable();
        ToolRegistry {
            definitions,
            compact_definitions,
            core_definitions,
            core_full_definitions,
            tools_list_raw,
            compact_tools_list_raw,
            core_tools_list_raw,
            core_full_tools_list_raw,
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
    all_tools: bool,
    session: Arc<OperationSession>,
    initialized: bool,
    ready: bool,
}

impl McpAdapter {
    /// Create an MCP adapter with the default Core 19-tool compact surface (`<12 KiB`).
    pub fn new(project: &Path, web: &Path) -> Result<Self, CliError> {
        Self::new_with_surface(project, web, true, false)
    }

    pub fn new_with_options(
        project: &Path,
        web: &Path,
        compact_schemas: bool,
    ) -> Result<Self, CliError> {
        Self::new_with_surface(project, web, compact_schemas, !compact_schemas)
    }

    /// Create an MCP adapter with explicit schema compaction and Core vs All tool-list surface.
    pub fn new_with_surface(
        project: &Path,
        web: &Path,
        compact_schemas: bool,
        all_tools: bool,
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
            all_tools,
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
                let tools = match (self.compact_schemas, self.all_tools) {
                    (true, false) => &registry().core_definitions,
                    (true, true) => &registry().compact_definitions,
                    (false, false) => &registry().core_full_definitions,
                    (false, true) => &registry().definitions,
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
                let (mut content, is_error) = match self
                    .session
                    .with_active(|| self.call(&name, tool_index, arguments))
                {
                    Ok(result) => (json!({"ok":true,"result":result}), false),
                    Err(error) => (json!({"ok":false,"error":error}), true),
                };
                let mut parts = vec![];
                if !is_error
                    && matches!(name.as_str(), "engine_loop" | "kiln_loop")
                    && content["result"]["schema"] == "kiln.visual.png@1"
                {
                    let data = content["result"]
                        .as_object_mut()
                        .unwrap()
                        .remove("data")
                        .unwrap();
                    parts.push(json!({"type":"image","mimeType":"image/png","data":data}));
                }
                parts.push(json!({"type":"text","text":serde_json::to_string(&content).expect("tool JSON")}));
                Ok(json!({"content":parts,"structuredContent":content,"isError":is_error}))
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
        let instructions = if self.compact_schemas && !self.all_tools {
            "Core MCP surface is active (default: 19 tools, <12 KiB, compact schemas): call kiln_discover {\"request\":{\"operation\":\"list\",\"kind\":\"operation\"}} to discover all 70+ domain tools, or launch `kiln mcp --all-tools` to list them all in tools/list. Every kiln_* and legacy engine_* tool (plus shorthand aliases kiln_context, kiln_health, kiln_find, kiln_budget) remains directly callable via tools/call even when omitted from the default Core list. Use kiln_see for visual inspection, kiln_playtest for parallel bot playtesting, kiln_why for retroactive causal debugging, and kiln_set for ergonomic single-field scene edits. Tools are confined to the selected local project."
        } else if self.compact_schemas {
            "Compact tool schemas are active (default): call kiln_discover {\"request\":{\"operation\":\"get\",\"kind\":\"operation\",\"name\":\"<op>\"}} to fetch full request schemas on demand (legacy engine_* tool aliases are also supported). Start with compact kiln_discover summaries, use kiln_set for ergonomic single-field scene edits, or inspect source scenes and preserve original document/catalog guards and complete query read sets for authoring transactions. Reuse request IDs only for identical retries. Tools are confined to the selected local project."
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
        // Images use MCP's native image part. Keep the ordinary double-encoding
        // fast path below restricted to text so it never duplicates a large PNG.
        if message["method"] == "tools/call"
            && matches!(
                message["params"]["name"].as_str(),
                Some("kiln_loop" | "engine_loop")
            )
            && message
                .pointer("/params/arguments/request/operation")
                .is_some_and(|op| op == "frame")
        {
            let Some(reply) = self.handle(message) else {
                return Ok(false);
            };
            serde_json::to_writer(out, &reply).map_err(crate::serialization_error)?;
            return Ok(true);
        }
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
                let raw: &RawValue = match (self.compact_schemas, self.all_tools) {
                    (true, false) => &registry().core_tools_list_raw,
                    (true, true) => &registry().compact_tools_list_raw,
                    (false, false) => &registry().core_full_tools_list_raw,
                    (false, true) => &registry().tools_list_raw,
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
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn rpc_error_with_data(id: Value, code: i32, message: &str, data: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message,"data":data}})
}

pub fn run_stdio(project: &Path, web: &Path) -> Result<(), CliError> {
    run_stdio_with_surface(project, web, true, false)
}

pub fn run_stdio_with_options(
    project: &Path,
    web: &Path,
    compact_schemas: bool,
) -> Result<(), CliError> {
    run_stdio_with_surface(project, web, compact_schemas, !compact_schemas)
}

pub fn run_stdio_with_surface(
    project: &Path,
    web: &Path,
    compact_schemas: bool,
    all_tools: bool,
) -> Result<(), CliError> {
    let mut adapter = McpAdapter::new_with_surface(project, web, compact_schemas, all_tools)?;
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

mod dispatch;
mod schemas;
#[cfg(test)]
mod tests;

use schemas::{build_tool_definitions, compact_tool_definition, discover_operation_name};
pub use schemas::{compact_tool_definitions, core_tool_definitions, tool_definitions};
