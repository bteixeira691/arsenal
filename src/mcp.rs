//! Model Context Protocol server over stdio.
//!
//! `arsenal mcp` speaks newline-delimited JSON-RPC 2.0 on stdin/stdout. It
//! exposes the configured asset roots as MCP tools and resources so an agent
//! can inspect, create, edit, install, and remove assets without the TUI.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::Result;
use serde_json::{Value, json};

use crate::asset::{self, Asset, Kind};
use crate::config::Config;

mod health;
mod policy;
mod resources;
mod schema;
mod tools;

pub use health::health;
use health::health_value;
use resources::skill_files;

const LATEST_PROTOCOL: &str = "2025-11-25";
const SUPPORTED_PROTOCOLS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    fn invalid_params(message: impl Into<String>) -> Self {
        RpcError {
            code: -32602,
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        RpcError {
            code: -32002,
            message: message.into(),
        }
    }
}

type RpcResult = std::result::Result<Value, RpcError>;

#[derive(Debug)]
enum ToolError {
    Invalid(String),
    Failed(String),
}

impl ToolError {
    fn invalid(message: impl Into<String>) -> Self {
        ToolError::Invalid(message.into())
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::Invalid(message) | ToolError::Failed(message) => f.write_str(message),
        }
    }
}

impl From<String> for ToolError {
    fn from(message: String) -> Self {
        ToolError::Failed(message)
    }
}

impl From<&str> for ToolError {
    fn from(message: &str) -> Self {
        ToolError::Failed(message.to_string())
    }
}

type ToolResult = std::result::Result<Value, ToolError>;

pub struct Server {
    cfg: Config,
    config_path: PathBuf,
    protocol: String,
}

impl Server {
    pub fn new(cfg: Config, config_path: PathBuf) -> Self {
        Server {
            cfg,
            config_path,
            protocol: LATEST_PROTOCOL.to_string(),
        }
    }

    fn supports_batches(&self) -> bool {
        matches!(self.protocol.as_str(), "2024-11-05" | "2025-03-26")
    }

    /// Handle one JSON-RPC message. Notifications return `None`.
    pub fn handle(&mut self, request: &Value) -> Option<Value> {
        if let Some(requests) = request.as_array() {
            if !self.supports_batches() {
                return Some(rpc_error(
                    Value::Null,
                    -32600,
                    "Invalid Request: batch requests are not supported".into(),
                ));
            }
            if requests.is_empty() {
                return Some(rpc_error(
                    Value::Null,
                    -32600,
                    "Invalid Request: empty batch".into(),
                ));
            }
            let responses: Vec<Value> = requests
                .iter()
                .filter_map(|request| self.handle(request))
                .collect();
            if responses.is_empty() {
                return None;
            }
            return Some(Value::Array(responses));
        }
        if let Some(version) = request.get("jsonrpc")
            && version.as_str() != Some("2.0")
        {
            return Some(rpc_error(
                request.get("id").cloned().unwrap_or(Value::Null),
                -32600,
                "Invalid Request: unsupported jsonrpc version".into(),
            ));
        }
        let id = request.get("id").cloned();
        if let Some(id) = &id
            && !matches!(id, Value::String(_) | Value::Number(_) | Value::Null)
        {
            return Some(rpc_error(
                Value::Null,
                -32600,
                "Invalid Request: id must be a string, number, or null".into(),
            ));
        }
        let Some(method) = request.get("method").and_then(Value::as_str) else {
            return Some(rpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid Request: missing method".into(),
            ));
        };
        let id = id?;
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));

        let outcome = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": schema::tools() })),
            "tools/call" => self.call_tool(&params),
            "resources/list" => self.list_resources(),
            "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
            "resources/read" => self.read_resource(&params),
            "logging/setLevel" => Ok(json!({})),
            "completion/complete" => Ok(json!({ "completion": { "values": [] } })),
            _ => Err(RpcError {
                code: -32601,
                message: format!("Method not found: {method}"),
            }),
        };

        Some(match outcome {
            Ok(result) => rpc_result(id, result),
            Err(error) => rpc_error(id, error.code, error.message),
        })
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(LATEST_PROTOCOL);
        let protocol = if SUPPORTED_PROTOCOLS.contains(&requested) {
            requested
        } else {
            LATEST_PROTOCOL
        };
        self.protocol = protocol.to_string();
        json!({
            "protocolVersion": protocol,
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false }
            },
            "serverInfo": {
                "name": "arsenal",
                "title": "Arsenal",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": format!(
                "Arsenal manages Markdown skills, agents, commands, rules, and snippets in configured source roots. \
                 Use list_assets to discover assets and read_asset to inspect one. Use create_asset, write_asset, \
                 install_asset, and delete_asset to change them. lint_asset validates an asset; list_versions, \
                 diff_version, and restore_version operate on snapshots; export_asset and import_asset move bundles; \
                 test_asset and list_test_runs record model telemetry. Writes are restricted to configured sources; \
                 deletes move assets to the trash unless purge is true. Configuration: {}",
                self.config_path.display()
            )
        })
    }

    fn call_tool(&mut self, params: &Value) -> RpcResult {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("`name` is required"))?;
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !arguments.is_object() {
            return Err(RpcError::invalid_params("`arguments` must be an object"));
        }

        let outcome = match name {
            "list_assets" => self.list_assets(&arguments),
            "read_asset" => self.read_asset(&arguments),
            "create_asset" => self.create_asset(&arguments),
            "write_asset" => self.write_asset(&arguments),
            "delete_asset" => self.delete_asset(&arguments),
            "install_asset" => self.install_asset(&arguments),
            "lint_asset" => self.lint_asset(&arguments),
            "list_versions" => self.list_versions(&arguments),
            "diff_version" => self.diff_version(&arguments),
            "restore_version" => self.restore_version(&arguments),
            "export_asset" => self.export_asset(&arguments),
            "import_asset" => self.import_asset(&arguments),
            "test_asset" => self.test_asset(&arguments),
            "list_test_runs" => self.list_test_runs(&arguments),
            "list_sources" => self.list_sources(),
            "server_health" => Ok(health_value(&self.cfg, &self.config_path).0),
            _ => return Err(RpcError::invalid_params(format!("Unknown tool: {name}"))),
        };

        Ok(match outcome {
            Ok(value) => tool_text(value, false),
            Err(ToolError::Invalid(message)) => {
                if self.protocol == "2025-11-25" {
                    tool_text(Value::String(message), true)
                } else {
                    return Err(RpcError::invalid_params(message));
                }
            }
            Err(ToolError::Failed(message)) => tool_text(Value::String(message), true),
        })
    }

    fn scan(&self) -> Vec<Asset> {
        let report = asset::scan(&self.cfg.sources, &self.cfg.behavior);
        for warning in report.warnings {
            eprintln!("arsenal mcp: {warning}");
        }
        report.assets
    }
}

enum InputLine {
    Eof,
    TooLarge,
    Data(Vec<u8>),
}

fn read_line_limited<R: BufRead>(reader: &mut R, max: usize) -> io::Result<InputLine> {
    let mut line = Vec::new();
    let mut too_large = false;
    let mut read_any = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            if !read_any {
                return Ok(InputLine::Eof);
            }
            break;
        }
        let newline = buf.iter().position(|byte| *byte == b'\n');
        let take = newline.unwrap_or(buf.len());
        read_any = true;
        if !too_large {
            if line.len() + take > max {
                too_large = true;
            } else {
                line.extend_from_slice(&buf[..take]);
            }
        }
        reader.consume(take + usize::from(newline.is_some()));
        if newline.is_some() {
            break;
        }
    }
    if too_large {
        Ok(InputLine::TooLarge)
    } else {
        Ok(InputLine::Data(line))
    }
}

fn is_long_call(request: &Value) -> bool {
    request.get("method").and_then(Value::as_str) == Some("tools/call")
        && request
            .get("params")
            .and_then(|params| params.get("name"))
            .and_then(Value::as_str)
            .is_some_and(|name| {
                matches!(
                    name,
                    "test_asset"
                        | "install_asset"
                        | "import_asset"
                        | "export_asset"
                        | "restore_version"
                )
            })
}

fn write_shared(stdout: &Arc<Mutex<io::Stdout>>, message: &Value) -> Result<()> {
    let mut out = stdout
        .lock()
        .map_err(|_| anyhow::anyhow!("stdout lock poisoned"))?;
    write_message(&mut *out, message)
}

pub fn serve(cfg: Config, config_path: PathBuf) -> Result<()> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let stdout = Arc::new(Mutex::new(io::stdout()));
    let active = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    let mut server = Server::new(cfg, config_path);
    loop {
        let line = match read_line_limited(&mut reader, MAX_MESSAGE_BYTES)? {
            InputLine::Eof => break,
            InputLine::TooLarge => {
                write_shared(
                    &stdout,
                    &rpc_error(
                        Value::Null,
                        -32600,
                        "Invalid Request: message too large".into(),
                    ),
                )?;
                continue;
            }
            InputLine::Data(line) => line,
        };
        let line = match String::from_utf8(line) {
            Ok(line) => line,
            Err(_) => {
                write_shared(
                    &stdout,
                    &rpc_error(Value::Null, -32700, "Parse error: invalid UTF-8".into()),
                )?;
                continue;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let request = match serde_json::from_str::<Value>(&line) {
            Ok(request) => request,
            Err(error) => {
                write_shared(
                    &stdout,
                    &rpc_error(Value::Null, -32700, format!("Parse error: {error}")),
                )?;
                continue;
            }
        };

        if is_long_call(&request) && !request.is_array() {
            if active.fetch_add(1, Ordering::SeqCst) >= 4 {
                active.fetch_sub(1, Ordering::SeqCst);
                write_shared(
                    &stdout,
                    &rpc_error(
                        request.get("id").cloned().unwrap_or(Value::Null),
                        -32600,
                        "Invalid Request: too many concurrent long-running calls".into(),
                    ),
                )?;
                continue;
            }
            let worker_cfg = server.cfg.clone();
            let worker_path = server.config_path.clone();
            let protocol = server.protocol.clone();
            let worker_stdout = Arc::clone(&stdout);
            let worker_active = Arc::clone(&active);
            handles.push(thread::spawn(move || {
                let mut worker = Server {
                    cfg: worker_cfg,
                    config_path: worker_path,
                    protocol,
                };
                if let Some(response) = worker.handle(&request) {
                    let _ = write_shared(&worker_stdout, &response);
                }
                worker_active.fetch_sub(1, Ordering::SeqCst);
            }));
            continue;
        }

        if let Some(response) = server.handle(&request) {
            write_shared(&stdout, &response)?;
        }
    }
    for handle in handles {
        let _ = handle.join();
    }
    Ok(())
}

fn write_message(out: &mut impl Write, message: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    out.write_all(&line)?;
    out.flush()?;
    Ok(())
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn tool_text(value: Value, is_error: bool) -> Value {
    let text = match value {
        Value::String(text) => text,
        value => serde_json::to_string_pretty(&value).unwrap_or_default(),
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error
    })
}

fn optional_kind(args: &Value) -> std::result::Result<Option<Kind>, ToolError> {
    match args.get("kind") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Kind::parse_loose(value).map(Some).ok_or_else(|| {
            ToolError::invalid(format!(
                "unknown kind `{value}` (skill, agent, command, rule, snippet)"
            ))
        }),
        Some(_) => Err(ToolError::invalid("`kind` must be a string")),
    }
}

fn required_kind(args: &Value) -> std::result::Result<Kind, ToolError> {
    optional_kind(args)?.ok_or_else(|| ToolError::invalid("`kind` is required"))
}

fn optional_str(args: &Value, key: &str) -> std::result::Result<Option<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if value.trim().is_empty() => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(ToolError::invalid(format!("`{key}` must be a string"))),
    }
}

fn required_str(args: &Value, key: &str) -> std::result::Result<String, ToolError> {
    optional_str(args, key)?.ok_or_else(|| ToolError::invalid(format!("`{key}` is required")))
}

fn required_text(args: &Value, key: &str) -> std::result::Result<String, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ToolError::invalid(format!("`{key}` is required and must be a string")))
}

fn optional_bool(args: &Value, key: &str) -> std::result::Result<Option<bool>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(ToolError::invalid(format!("`{key}` must be a boolean"))),
    }
}

fn optional_usize(args: &Value, key: &str) -> std::result::Result<Option<usize>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(|value| Some(value as usize))
            .ok_or_else(|| ToolError::invalid(format!("`{key}` must be a non-negative integer"))),
    }
}

fn optional_u32(args: &Value, key: &str) -> std::result::Result<Option<u32>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .map(Some)
            .ok_or_else(|| ToolError::invalid(format!("`{key}` must be a positive integer"))),
    }
}

fn required_u32(args: &Value, key: &str) -> std::result::Result<u32, ToolError> {
    optional_u32(args, key)?.ok_or_else(|| ToolError::invalid(format!("`{key}` is required")))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crate::config::Source;

    use super::health::health_value;
    use super::policy::mcp_install_url_allowed;
    use super::*;

    fn server(root: &Path) -> Server {
        let mut cfg = Config {
            sources: vec![Source::new(Kind::Skill, root.to_string_lossy())],
            ..Config::default()
        };
        cfg.behavior.trash = false;
        Server::new(cfg, root.join("config.toml"))
    }

    fn call(server: &mut Server, name: &str, arguments: Value) -> Value {
        let response = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }))
            .expect("response");
        assert!(response.get("error").is_none(), "{response}");
        let result = &response["result"];
        assert_eq!(result["isError"], false, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn initializes_with_latest_protocol() {
        let directory = tempfile::tempdir().unwrap();
        let mut server = server(directory.path());
        let response = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-11-25" }
            }))
            .unwrap();
        assert_eq!(response["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(response["result"]["serverInfo"]["name"], "arsenal");
        assert!(response["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn creates_reads_writes_lists_and_deletes_a_skill() {
        let directory = tempfile::tempdir().unwrap();
        let mut server = server(directory.path());

        let created = call(
            &mut server,
            "create_asset",
            json!({ "kind": "skill", "name": "Deploy Service", "description": "Deploy safely" }),
        );
        assert_eq!(created["created"], true);
        let path = created["path"].as_str().unwrap().to_string();
        assert!(Path::new(&path).is_file());

        let read = call(&mut server, "read_asset", json!({ "path": path }));
        assert_eq!(read["asset"]["kind"], "skill");
        assert!(read["content"].as_str().unwrap().contains("Deploy safely"));
        assert!(!read["files"].as_array().unwrap().is_empty());

        let listing = call(&mut server, "list_assets", json!({ "query": "deploy" }));
        assert_eq!(listing["total"], 1);

        let updated = "---\nname: deploy-service\ndescription: Updated\n---\n\n# Updated\n";
        let written = call(
            &mut server,
            "write_asset",
            json!({ "path": path, "content": updated }),
        );
        assert_eq!(written["updated"], true);
        let reread = call(
            &mut server,
            "read_asset",
            json!({ "name": "deploy-service" }),
        );
        assert_eq!(reread["content"], updated);

        let deleted = call(
            &mut server,
            "delete_asset",
            json!({ "path": path, "purge": true }),
        );
        assert_eq!(deleted["deleted"], true);
        assert!(!Path::new(directory.path()).join("deploy-service").exists());
    }

    #[test]
    fn install_url_policy_blocks_local_and_private_hosts() {
        assert!(mcp_install_url_allowed("https://github.com/owner/repo"));
        assert!(mcp_install_url_allowed("git@github.com:owner/repo.git"));
        assert!(mcp_install_url_allowed(
            "ssh://git@gitlab.com:22/owner/repo.git"
        ));
        assert!(mcp_install_url_allowed("https://172.32.0.1/repo"));
        assert!(mcp_install_url_allowed("https://[2606:4700::1111]/repo"));
        assert!(!mcp_install_url_allowed("file:///tmp/repo"));
        assert!(!mcp_install_url_allowed("http://127.0.0.1:8080/x.git"));
        assert!(!mcp_install_url_allowed("https://192.168.1.2/repo"));
        assert!(!mcp_install_url_allowed("https://[::1]/repo"));
        assert!(!mcp_install_url_allowed("https://printer.local/repo"));
        assert!(!mcp_install_url_allowed("https://user@127.0.0.1/repo"));
        assert!(!mcp_install_url_allowed("ssh://git@localhost/repo"));
        assert!(!mcp_install_url_allowed("https://[::ffff:127.0.0.1]/repo"));
        assert!(!mcp_install_url_allowed("https://[fd00::1]/repo"));
        assert!(!mcp_install_url_allowed("https://[fe80::1]/repo"));
        assert!(!mcp_install_url_allowed("https://100.64.0.1/repo"));
        assert!(!mcp_install_url_allowed("https://127.1/repo"));
        assert!(!mcp_install_url_allowed("https://2130706433/repo"));
        assert!(!mcp_install_url_allowed("https://0x7f000001/repo"));
        assert!(!mcp_install_url_allowed("https://foo.localhost/repo"));
        assert!(!mcp_install_url_allowed("https://intranet/repo"));
        assert!(!mcp_install_url_allowed(
            "https://127.0.0.1#@github.com/repo"
        ));
        assert!(!mcp_install_url_allowed(
            "https://127.0.0.1?@github.com/repo"
        ));
        assert!(!mcp_install_url_allowed("git@127.0.0.1:repo.git"));
    }

    #[test]
    fn classifies_invalid_tools_and_arguments_as_protocol_errors() {
        let directory = tempfile::tempdir().unwrap();
        let mut server = server(directory.path());

        let unknown = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": { "name": "no_such_tool", "arguments": {} }
            }))
            .unwrap();
        assert_eq!(unknown["error"]["code"], -32602);

        let invalid = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {
                    "name": "list_assets",
                    "arguments": { "limit": "many" }
                }
            }))
            .unwrap();
        assert_eq!(invalid["result"]["isError"], true);
        assert!(
            invalid["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("limit")
        );

        let old = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 22,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26" }
            }))
            .unwrap();
        assert_eq!(old["result"]["protocolVersion"], "2025-03-26");
        let old_invalid = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 23,
                "method": "tools/call",
                "params": {
                    "name": "list_assets",
                    "arguments": { "limit": "many" }
                }
            }))
            .unwrap();
        assert_eq!(old_invalid["error"]["code"], -32602);
        let old_batch = server
            .handle(&json!([{"jsonrpc":"2.0","id":24,"method":"ping"}]))
            .unwrap();
        assert!(old_batch.is_array());

        let batch = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 25,
                "method": "initialize",
                "params": { "protocolVersion": "2025-11-25" }
            }))
            .unwrap();
        assert_eq!(batch["result"]["protocolVersion"], "2025-11-25");
        let batch = server.handle(&json!([])).unwrap();
        assert_eq!(batch["error"]["code"], -32600);

        let methodless = server.handle(&json!({})).unwrap();
        assert_eq!(methodless["error"]["code"], -32600);
        assert_eq!(methodless["id"], Value::Null);
    }

    #[test]
    fn rejects_paths_outside_configured_sources() {
        let directory = tempfile::tempdir().unwrap();
        let outside = directory.path().join("outside.md");
        fs::write(&outside, "---\nname: outside\n---\n").unwrap();
        let mut server = server(&directory.path().join("skills"));

        let response = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "write_asset",
                    "arguments": { "path": outside, "content": "changed" }
                }
            }))
            .unwrap();
        assert_eq!(response["result"]["isError"], true);
        assert!(
            response["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("no asset matches")
        );
        assert_eq!(
            fs::read_to_string(&outside).unwrap(),
            "---\nname: outside\n---\n"
        );
    }

    #[test]
    fn exposes_assets_as_resources() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("review.md"),
            "---\nname: review\ndescription: Review code\n---\n\nBody\n",
        )
        .unwrap();
        let mut server = server(directory.path());

        let listed = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "resources/list"
            }))
            .unwrap();
        let uri = listed["result"]["resources"][0]["uri"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(uri.starts_with("file://"));

        let read = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "resources/read",
                "params": { "uri": uri }
            }))
            .unwrap();
        assert!(
            read["result"]["contents"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Review code")
        );
    }

    #[test]
    fn ping_and_health_tool_are_available() {
        let directory = tempfile::tempdir().unwrap();
        let mut server = server(directory.path());

        let pong = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 8, "method": "ping" }))
            .unwrap();
        assert_eq!(pong["result"], json!({}));

        let tools = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list" }))
            .unwrap();
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"server_health"));

        let health = call(&mut server, "server_health", json!({}));
        assert_eq!(health["status"], "ok");
        assert_eq!(health["healthy"], true);
        assert_eq!(health["sources_active"], 1);
        assert_eq!(health["assets"]["skill"], 0);
    }

    #[test]
    fn health_is_unhealthy_without_source_directories() {
        let cfg = Config {
            sources: Vec::new(),
            ..Config::default()
        };
        let (value, healthy) = health_value(&cfg, Path::new("/tmp/config.toml"));
        assert!(!healthy);
        assert_eq!(value["status"], "unhealthy");
        assert_eq!(value["sources_total"], 0);
    }

    #[test]
    fn unknown_methods_and_notifications() {
        let directory = tempfile::tempdir().unwrap();
        let mut server = server(directory.path());
        let response = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 5, "method": "nope" }))
            .unwrap();
        assert_eq!(response["error"]["code"], -32601);
        assert!(
            server
                .handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
                .is_none()
        );
    }
}
