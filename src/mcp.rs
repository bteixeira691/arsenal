//! Model Context Protocol server over stdio.
//!
//! `arsenal mcp` speaks newline-delimited JSON-RPC 2.0 on stdin/stdout. It
//! exposes the configured asset roots as MCP tools and resources so an agent
//! can inspect, create, edit, install, and remove assets without the TUI.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, UNIX_EPOCH};

use anyhow::{Context, Result};
use base64::Engine;
use fuzzy_matcher::skim::SkimMatcherV2;
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::asset::{self, Asset, Kind};
use crate::bundled;
use crate::config::{self, Config, Source};
use crate::context;
use crate::history;
use crate::install;
use crate::integrations;
use crate::lint;
use crate::rename;
use crate::search::{self, SortMode};
use crate::suggest;
use crate::sync;
use crate::transfer;

pub(crate) const TOOL_NAMES: [&str; 19] = [
    "list_assets",
    "read_asset",
    "create_asset",
    "write_asset",
    "rename_asset",
    "delete_asset",
    "install_asset",
    "lint_asset",
    "list_versions",
    "diff_version",
    "restore_version",
    "export_asset",
    "import_asset",
    "suggest_skills",
    "list_duplicates",
    "sync_asset",
    "install_bundled_skill",
    "list_sources",
    "server_health",
];

const LATEST_PROTOCOL: &str = "2025-11-25";
const SUPPORTED_PROTOCOLS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const MAX_LIST: usize = 1000;
const MAX_SKILL_FILES: usize = 200;
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug)]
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

    /// Execute one MCP tool and return its decoded JSON payload. Used by the
    /// A2A and ACP adapters so they share this server's boundaries.
    pub fn invoke_tool(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> std::result::Result<Value, String> {
        let params = json!({ "name": name, "arguments": arguments });
        match self.call_tool(&params) {
            Ok(value) => {
                let is_error = value
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let text = value
                    .pointer("/content/0/text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if is_error {
                    Err(text)
                } else if let Some(structured) = value.get("structuredContent") {
                    Ok(structured.clone())
                } else {
                    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
                }
            }
            Err(error) => Err(error.message),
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
            "tools/list" => self.list_tools(&params),
            "tools/call" => self.call_tool(&params),
            "resources/list" => self.list_resources(&params),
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
                 rename_asset, install_asset, and delete_asset to change them. lint_asset validates an asset; list_versions, \
                 diff_version, and restore_version operate on snapshots; export_asset and import_asset move bundles; \
                 suggest_skills ranks assets for a prompt with optional language, principle, and path context and reports match confidence; list_duplicates finds identical assets and sync_asset copies \
                 one into other configured roots; install_bundled_skill installs Arsenal's bundled skills into a \
                 documented integration root and configures it as a source. Writes are \
                 restricted to configured sources; deletes move assets to the trash unless purge is true. Configuration: {}",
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
            "rename_asset" => self.rename_asset(&arguments),
            "delete_asset" => self.delete_asset(&arguments),
            "install_asset" => self.install_asset(&arguments),
            "lint_asset" => self.lint_asset(&arguments),
            "list_versions" => self.list_versions(&arguments),
            "diff_version" => self.diff_version(&arguments),
            "restore_version" => self.restore_version(&arguments),
            "export_asset" => self.export_asset(&arguments),
            "import_asset" => self.import_asset(&arguments),
            "suggest_skills" => self.suggest_skills(&arguments),
            "list_duplicates" => self.list_duplicates(&arguments),
            "sync_asset" => self.sync_asset(&arguments),
            "install_bundled_skill" => self.install_bundled_skill(&arguments),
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

    fn list_assets(&self, args: &Value) -> ToolResult {
        let kind = optional_kind(args)?;
        let query = optional_str(args, "query")?.unwrap_or_default();
        let content = optional_bool(args, "content")?.unwrap_or(self.cfg.search.content);
        let limit = optional_usize(args, "limit")?
            .unwrap_or(100)
            .clamp(1, MAX_LIST);
        let assets = self.scan();
        let matcher = SkimMatcherV2::default();
        let ids = search::select(&assets, kind, &query, SortMode::Kind, content, &matcher);
        let total = ids.len();
        let items: Vec<Value> = ids
            .into_iter()
            .take(limit)
            .map(|index| asset_summary(&assets[index]))
            .collect();
        let returned = items.len();
        Ok(json!({
            "total": total,
            "returned": returned,
            "truncated": returned < total,
            "assets": items
        }))
    }

    fn read_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let content = read_text_limited(&asset.path)?;
        let mut result = json!({
            "asset": asset_summary(asset),
            "content": content
        });
        if asset.kind == Kind::Skill
            && asset.is_bundle()
            && let Some(directory) = asset.path.parent()
        {
            result["files"] = Value::Array(skill_files(directory));
        }
        Ok(result)
    }

    fn create_asset(&self, args: &Value) -> ToolResult {
        let kind = required_kind(args)?;
        let name = required_str(args, "name")?;
        asset::validate_name(&name).map_err(ToolError::invalid)?;
        let description = optional_str(args, "description")?.unwrap_or_default();
        let source = self.choose_source_arg(kind, args)?;
        let path = asset::asset_path(&source, kind, &name);
        if !self.destination_allowed(&path) {
            return Err(ToolError::invalid(
                "asset path must stay inside a configured source",
            ));
        }
        let _lock = lock_asset(&path)?;
        let existed = path.exists();
        if existed && !optional_bool(args, "overwrite")?.unwrap_or(false) {
            return Err(ToolError::invalid(format!(
                "{} already exists; pass overwrite: true to replace it",
                path.display()
            )));
        }
        let content = match args.get("content") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => return Err("`content` must be a string".into()),
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("creating {}: {error}", parent.display()))?;
        }
        let document =
            content.unwrap_or_else(|| asset::template(kind, &asset::slugify(&name), &description));
        if document.len() as u64 > MAX_READ_BYTES {
            return Err(ToolError::invalid("content exceeds the maximum asset size"));
        }
        let history_note = if existed {
            history::snapshot_before_write(
                &data_root("history"),
                &path,
                kind == Kind::Skill,
                "mcp create overwrite",
                &self.cfg.history,
            )
        } else {
            None
        };
        asset::write_atomic(&path, &document)
            .map_err(|error| format!("writing {}: {error}", path.display()))?;
        let actual_name = Asset::load(&path, kind, &source.path)
            .map(|asset| asset.name)
            .unwrap_or(name);
        Ok(json!({
            "created": !existed,
            "overwritten": existed,
            "kind": kind.as_str(),
            "name": actual_name,
            "path": path.display().to_string(),
            "history": history_note
        }))
    }

    fn write_asset(&self, args: &Value) -> ToolResult {
        let content = required_text(args, "content")?;
        if content.len() as u64 > MAX_READ_BYTES {
            return Err(ToolError::invalid("content exceeds the maximum asset size"));
        }
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        if !self.destination_allowed(&asset.path) {
            return Err(ToolError::invalid(
                "asset path must stay inside a configured source",
            ));
        }
        let expected = asset.fingerprint;
        let _lock = lock_asset(&asset.path)?;
        let current = fs::read(&asset.path)
            .map_err(|error| format!("reading {}: {error}", asset.path.display()))?;
        if asset::fingerprint_bytes(&current) != expected {
            return Err(ToolError::invalid(format!(
                "`{}` changed since it was read; rescan and retry",
                asset.path.display()
            )));
        }
        let history_note = history::snapshot_before_write(
            &data_root("history"),
            &asset.path,
            asset.is_bundle(),
            "mcp write",
            &self.cfg.history,
        );
        asset::write_atomic(&asset.path, &content)
            .map_err(|error| format!("writing {}: {error}", asset.path.display()))?;
        Ok(json!({
            "updated": true,
            "kind": asset.kind.as_str(),
            "name": asset.name,
            "path": asset.path.display().to_string(),
            "bytes": content.len(),
            "history": history_note
        }))
    }

    fn rename_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        if !self.destination_allowed(&asset.path) {
            return Err(ToolError::invalid(
                "asset path must stay inside a configured source",
            ));
        }
        let new_name = required_str(args, "new_name")?;
        let _lock = lock_asset(&asset.path)?;
        let outcome = rename::rename(asset, &new_name, &data_root("history"), &self.cfg.history)
            .map_err(|error| match error {
                asset::RenameError::InvalidName(_)
                | asset::RenameError::Exists(_)
                | asset::RenameError::Unchanged(_) => ToolError::invalid(error.to_string()),
                asset::RenameError::Io(_) => ToolError::Failed(error.to_string()),
            })?;
        if !self.destination_allowed(&outcome.path) {
            return Err(ToolError::invalid(
                "renamed asset path must stay inside a configured source",
            ));
        }
        Ok(json!({
            "renamed": true,
            "kind": outcome.kind.as_str(),
            "old_name": outcome.old_name,
            "name": outcome.name,
            "old_path": outcome.old_path.display().to_string(),
            "path": outcome.path.display().to_string(),
            "history": outcome.history
        }))
    }

    fn delete_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        if !self.destination_allowed(&asset.path) {
            return Err(ToolError::invalid(
                "asset path must stay inside a configured source",
            ));
        }
        let purge = optional_bool(args, "purge")?.unwrap_or(false);
        let _lock = lock_asset(&asset.path)?;
        let target = removal_target(asset);
        let history_note = history::snapshot_before_write(
            &data_root("history"),
            &asset.path,
            asset.is_bundle(),
            "mcp delete",
            &self.cfg.history,
        );
        let trashed = if purge || !self.cfg.behavior.trash {
            if target.is_dir() {
                fs::remove_dir_all(&target)
            } else {
                fs::remove_file(&target)
            }
            .map_err(|error| format!("removing {}: {error}", target.display()))?;
            None
        } else {
            Some(
                asset::trash_path(&target, &config::data_dir())
                    .map_err(|error| format!("trashing {}: {error}", target.display()))?,
            )
        };
        Ok(json!({
            "deleted": true,
            "kind": asset.kind.as_str(),
            "name": asset.name,
            "path": target.display().to_string(),
            "trash": trashed.map(|path| path.display().to_string()),
            "history": history_note
        }))
    }

    fn install_asset(&self, args: &Value) -> ToolResult {
        let _lock = lock_named("install")?;
        let url = required_str(args, "url")?;
        if !mcp_install_url_allowed(&url) {
            return Err(ToolError::invalid(
                "MCP install accepts only public HTTP(S)/SSH/git repositories; use the CLI for local or private hosts",
            ));
        }
        let kind = optional_kind(args)?.unwrap_or(Kind::Skill);
        let dest = self.choose_source_arg(kind, args)?.resolved();
        if !self.destination_allowed(&dest) {
            return Err(ToolError::invalid(
                "install destination must stay inside a configured source",
            ));
        }
        if !mcp_install_host_resolves_public(&url) {
            return Err(ToolError::invalid(
                "MCP install host does not resolve to a public address; use the CLI for local or private hosts",
            ));
        }
        let request = install::Request {
            url,
            kind,
            dest,
            name: optional_str(args, "name")?,
            reference: optional_str(args, "ref")?,
            subdir: optional_str(args, "subdir")?,
            force: optional_bool(args, "force")?.unwrap_or(false),
            trash_dir: None,
        };
        let installed = install::install(&request).map_err(|error| format!("{error:#}"))?;
        Ok(json!({
            "installed": true,
            "kind": installed.kind.as_str(),
            "name": installed.name,
            "path": installed.path.display().to_string(),
            "files": installed.files
        }))
    }

    fn lint_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let report = lint::lint(asset, &self.cfg.lint);
        Ok(json!({
            "asset": asset_summary(asset),
            "valid": report.valid(),
            "errors": report.errors,
            "warnings": report.warnings,
            "diagnostics": report.diagnostics
        }))
    }

    fn list_versions(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let versions = history::list(&data_root("history"), &asset.path, asset.is_bundle())
            .map_err(|error| format!("{error:#}"))?;
        Ok(json!({
            "asset": asset_summary(asset),
            "versions": versions
        }))
    }

    fn diff_version(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let from = optional_u32(args, "from")?;
        let to = optional_u32(args, "to")?;
        let diff = history::diff(
            &data_root("history"),
            &asset.path,
            asset.is_bundle(),
            from,
            to,
            asset.is_bundle(),
        )
        .map_err(|error| format!("{error:#}"))?;
        Ok(json!({
            "asset": asset_summary(asset),
            "from": from,
            "to": to,
            "diff": diff
        }))
    }

    fn restore_version(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        if !self.destination_allowed(&asset.path) {
            return Err(ToolError::invalid(
                "asset path must stay inside a configured source",
            ));
        }
        let version = required_u32(args, "version")?;
        let _lock = lock_asset(&asset.path)?;
        let snapshot = history::restore(
            &data_root("history"),
            &asset.path,
            asset.is_bundle(),
            version,
            &self.cfg.history,
            &config::data_dir(),
        )
        .map_err(|error| format!("{error:#}"))?;
        let restored =
            Asset::load(&asset.path, asset.kind, &asset.source).unwrap_or_else(|_| asset.clone());
        Ok(json!({
            "asset": asset_summary(&restored),
            "restored": snapshot.version,
            "files": snapshot.files.len(),
            "trash": data_root("trash").display().to_string()
        }))
    }

    fn export_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let dest = required_str(args, "dest")?;
        let format_arg = optional_str(args, "format")?.unwrap_or_else(|| "zip".into());
        let format = transfer::Format::parse(&format_arg).ok_or_else(|| {
            ToolError::invalid(format!("format must be zip or dir, got `{format_arg}`"))
        })?;
        let force = optional_bool(args, "force")?.unwrap_or(false);
        let destination = config::literal_path(&dest);
        let Some(destination) = self.allowed_path(&destination) else {
            return Err(ToolError::invalid(
                "export destination must be inside a configured source or the Arsenal exports directory",
            ));
        };
        let path = transfer::export_asset(asset, &destination, format, force, &config::data_dir())
            .map_err(|error| format!("{error:#}"))?;
        Ok(json!({
            "exported": true,
            "kind": asset.kind.as_str(),
            "name": asset.name,
            "path": path.display().to_string()
        }))
    }

    fn import_asset(&self, args: &Value) -> ToolResult {
        let _lock = lock_named("import")?;
        let path = required_str(args, "path")?;
        let kind = optional_kind(args)?.unwrap_or(Kind::Skill);
        let source = self.choose_source_arg(kind, args)?;
        let conflict = transfer::Conflict::parse(
            &optional_str(args, "on_conflict")?.unwrap_or_else(|| "skip".into()),
        )
        .ok_or_else(|| ToolError::invalid("on_conflict must be skip, overwrite, or rename"))?;
        let dry_run = optional_bool(args, "dry_run")?.unwrap_or(false);
        let allow_invalid = optional_bool(args, "allow_invalid")?.unwrap_or(false);
        let source_path = config::literal_path(&path);
        if !self.source_allowed(&source_path) {
            return Err(ToolError::invalid(
                "import source must be inside a configured source or the Arsenal exports directory",
            ));
        }
        let Some(source_path) = resolve_path(&source_path) else {
            return Err(ToolError::invalid(
                "import source must be inside a configured source or the Arsenal exports directory",
            ));
        };
        let report = transfer::import_path(
            &source_path,
            kind,
            &source,
            conflict,
            dry_run,
            allow_invalid,
            &self.cfg.lint,
            &self.cfg.history,
            &data_root("history"),
            &config::data_dir(),
        )
        .map_err(|error| format!("{error:#}"))?;
        if report.failed > 0 {
            let text = serde_json::to_string(&report)
                .map_err(|error| ToolError::Failed(error.to_string()))?;
            return Err(ToolError::Failed(text));
        }
        serde_json::to_value(report).map_err(|error| ToolError::Failed(error.to_string()))
    }

    fn suggest_skills(&self, args: &Value) -> ToolResult {
        let prompt = required_str(args, "prompt")?;
        let kind = optional_kind(args)?;
        let limit = optional_usize(args, "limit")?.unwrap_or(5).clamp(1, 50);
        let languages = optional_string_array(args, "languages")?;
        let principles = optional_string_array(args, "principles")?;
        let paths: Vec<PathBuf> = optional_string_array(args, "paths")?
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let changed = optional_bool(args, "changed")?.unwrap_or(false);
        let cwd = std::env::current_dir().map_err(|error| ToolError::Failed(error.to_string()))?;
        let context = context::resolve(
            &cwd,
            &context::ContextRequest {
                languages,
                principles,
                paths,
                changed,
            },
        );
        let assets = self.scan();
        let ranked = suggest::rank_with_context(&assets, &prompt, kind, &context, 50);
        let total = ranked.len();
        let best_confidence = ranked
            .first()
            .map(|suggestion| suggestion.confidence.as_str())
            .unwrap_or("none");
        let confident = matches!(best_confidence, "high" | "medium");
        let results: Vec<Value> = ranked
            .into_iter()
            .take(limit)
            .map(|suggestion| {
                json!({
                    "asset": asset_summary(&assets[suggestion.index]),
                    "score": suggestion.score,
                    "matched": suggestion.matched,
                    "confidence": suggestion.confidence.as_str()
                })
            })
            .collect();
        Ok(json!({
            "results": results,
            "total": total,
            "context": {
                "languages": context.languages,
                "principles": context.principles,
                "paths": context
                    .paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
            },
            "best_confidence": best_confidence,
            "confident": confident
        }))
    }

    fn list_duplicates(&self, args: &Value) -> ToolResult {
        let kind = optional_kind(args)?;
        let assets = self.scan();
        let groups = sync::find_duplicates(&assets, kind).map_err(|error| format!("{error:#}"))?;
        let count = groups.len();
        let groups =
            serde_json::to_value(groups).map_err(|error| ToolError::Failed(error.to_string()))?;
        Ok(json!({
            "groups": groups,
            "count": count
        }))
    }

    fn sync_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let targets = self.sync_targets(asset.kind, args)?;
        if targets.is_empty() {
            return Err(ToolError::invalid(
                "provide at least one `integrations` id or `dest` root",
            ));
        }
        if targets
            .iter()
            .any(|target| !self.destination_allowed(&target.resolved()))
        {
            return Err(ToolError::invalid(
                "sync destination must stay inside a configured source",
            ));
        }
        let conflict = transfer::Conflict::parse(
            &optional_str(args, "conflict")?.unwrap_or_else(|| "skip".into()),
        )
        .ok_or_else(|| ToolError::invalid("conflict must be skip, overwrite, or rename"))?;
        let dry_run = optional_bool(args, "dry_run")?.unwrap_or(false);
        let report = sync::sync_asset(
            asset,
            &targets,
            conflict,
            dry_run,
            &self.cfg.lint,
            &self.cfg.history,
            &data_root("history"),
            &config::data_dir(),
        )
        .map_err(|error| format!("{error:#}"))?;
        serde_json::to_value(report).map_err(|error| ToolError::Failed(error.to_string()))
    }

    fn install_bundled_skill(&mut self, args: &Value) -> ToolResult {
        if ["dest", "path"]
            .iter()
            .any(|key| !matches!(args.get(*key), None | Some(Value::Null)))
        {
            return Err(ToolError::invalid(
                "install_bundled_skill chooses the root from `integration`; `dest` and `path` are not accepted",
            ));
        }
        let id = required_str(args, "integration")?;
        let force = optional_bool(args, "force")?.unwrap_or(false);
        let integration = integrations::find(&id).ok_or_else(|| {
            ToolError::invalid(format!(
                "unknown integration `{id}` ({})",
                integrations::ids()
            ))
        })?;
        let directory = integration.dir_for(Kind::Skill).ok_or_else(|| {
            ToolError::invalid(format!(
                "integration {} does not support {} ({})",
                integration.name,
                Kind::Skill.plural(),
                integrations::ids()
            ))
        })?;
        let base = integration.user_bases.first().ok_or_else(|| {
            ToolError::invalid(format!(
                "integration {} has no user-level {} root",
                integration.name,
                Kind::Skill.plural()
            ))
        })?;
        let mut source = Source::new(Kind::Skill, format!("{base}/{directory}"));
        source.label = Some(integration.name.to_string());
        let root = source.resolved();
        let source_added = config::add_source(&self.config_path, &source).map_err(|error| {
            ToolError::Failed(format!("adding source {}: {error}", source.path))
        })?;
        let resolved = canonical(&source.resolved());
        if !self.cfg.sources.iter().any(|existing| {
            existing.kind == source.kind && canonical(&existing.resolved()) == resolved
        }) {
            self.cfg.sources.push(source.clone());
        }

        let mut skills = Vec::new();
        for skill in bundled::SKILLS {
            let status_before = bundled::destination_status(&root, skill);
            let expected = root.join(skill.name).join("SKILL.md");
            let path = if status_before == bundled::BundledStatus::Current && !force {
                expected
            } else {
                let overwrite = force || status_before != bundled::BundledStatus::Current;
                bundled::install(skill, &root, overwrite).map_err(|error| {
                    ToolError::Failed(format!(
                        "installing bundled skill `{}` into {}: {error:#}",
                        skill.name,
                        root.display()
                    ))
                })?
            };
            let status_after = bundled::destination_status(&root, skill);
            skills.push(json!({
                "name": skill.name,
                "path": path.display().to_string(),
                "status_before": status_before.as_str(),
                "status_after": status_after.as_str()
            }));
        }

        Ok(json!({
            "integration": integration.name,
            "root": source.path,
            "source_added": source_added,
            "skills": skills
        }))
    }

    fn sync_targets(
        &self,
        kind: Kind,
        args: &Value,
    ) -> std::result::Result<Vec<Source>, ToolError> {
        let mut targets: Vec<Source> = Vec::new();
        let mut push = |source: Source| {
            let resolved = canonical(&source.resolved());
            if !targets
                .iter()
                .any(|existing| canonical(&existing.resolved()) == resolved)
            {
                targets.push(source);
            }
        };
        match args.get("integrations") {
            None | Some(Value::Null) => {}
            Some(Value::Array(values)) => {
                for value in values {
                    let id = value.as_str().ok_or_else(|| {
                        ToolError::invalid("`integrations` must be an array of integration ids")
                    })?;
                    push(self.integration_source(kind, id)?);
                }
            }
            Some(_) => {
                return Err(ToolError::invalid(
                    "`integrations` must be an array of integration ids",
                ));
            }
        }
        match args.get("dest") {
            None | Some(Value::Null) => {}
            Some(Value::String(dest)) => {
                push(self.choose_source(kind, Some(dest.clone()))?);
            }
            Some(Value::Array(values)) => {
                for value in values {
                    let dest = value.as_str().ok_or_else(|| {
                        ToolError::invalid("`dest` must be a string or an array of strings")
                    })?;
                    push(self.choose_source(kind, Some(dest.to_string()))?);
                }
            }
            Some(_) => {
                return Err(ToolError::invalid(
                    "`dest` must be a string or an array of strings",
                ));
            }
        }
        Ok(targets)
    }

    fn list_sources(&self) -> ToolResult {
        let sources: Vec<Value> = self
            .cfg
            .sources
            .iter()
            .filter(|source| self.cfg.source_visible(source))
            .map(|source| {
                json!({
                    "kind": source.kind.as_str(),
                    "path": source.path,
                    "resolved": source.resolved().display().to_string(),
                    "label": source.label,
                    "exists": source.resolved().is_dir()
                })
            })
            .collect();
        Ok(json!({ "sources": sources }))
    }

    fn list_tools(&self, params: &Value) -> RpcResult {
        let (page, next) = paginate(tools(), params, MAX_LIST)?;
        let mut result = json!({ "tools": page });
        if let Some(next) = next {
            result["nextCursor"] = json!(next);
        }
        Ok(result)
    }

    fn list_resources(&self, params: &Value) -> RpcResult {
        let assets = self.scan();
        let resources: Vec<Value> = assets
            .iter()
            .map(|asset| {
                json!({
                    "uri": file_uri(&canonical(&asset.path)),
                    "name": format!("{}: {}", asset.kind.as_str(), asset.name),
                    "description": asset.description,
                    "mimeType": "text/markdown",
                    "size": asset.size
                })
            })
            .collect();
        let (page, next) = paginate(resources, params, MAX_LIST)?;
        let mut result = json!({ "resources": page });
        if let Some(next) = next {
            result["nextCursor"] = json!(next);
        }
        Ok(result)
    }

    fn read_resource(&self, params: &Value) -> RpcResult {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("`uri` is required"))?;
        let path = path_from_file_uri(uri).ok_or_else(|| {
            RpcError::invalid_params("`uri` must be a file:// URL returned by resources/list")
        })?;
        let target = canonical(&path);
        let assets = self.scan();
        let asset = assets
            .iter()
            .find(|asset| canonical(&asset.path) == target)
            .ok_or_else(|| RpcError::not_found(format!("unknown resource `{uri}`")))?;
        let metadata = fs::metadata(&asset.path).map_err(|error| RpcError {
            code: -32603,
            message: format!("reading {}: {error}", asset.path.display()),
        })?;
        if metadata.len() > MAX_READ_BYTES {
            return Err(RpcError {
                code: -32603,
                message: format!("asset is larger than {MAX_READ_BYTES} bytes"),
            });
        }
        let text = fs::read_to_string(&asset.path).map_err(|error| RpcError {
            code: -32603,
            message: format!("reading {}: {error}", asset.path.display()),
        })?;
        Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "text/markdown",
                "text": text
            }]
        }))
    }

    fn allowed_path(&self, path: &Path) -> Option<PathBuf> {
        let target = resolve_path(path)?;
        let roots = self.allowed_roots();
        roots
            .iter()
            .any(|root| target.starts_with(root))
            .then_some(target)
    }

    fn destination_allowed(&self, path: &Path) -> bool {
        self.allowed_path(path).is_some()
    }

    fn source_allowed(&self, path: &Path) -> bool {
        self.allowed_path(path).is_some()
    }

    fn allowed_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self
            .cfg
            .sources
            .iter()
            .filter_map(|source| resolve_path(&source.resolved()))
            .collect();
        let exports = config::data_dir().join("exports");
        let _ = fs::create_dir_all(&exports);
        if let Some(exports) = resolve_path(&exports) {
            roots.push(exports);
        }
        roots
    }

    fn choose_source_arg(
        &self,
        kind: Kind,
        args: &Value,
    ) -> std::result::Result<Source, ToolError> {
        let dest = optional_str(args, "dest")?;
        let integration = optional_str(args, "integration")?;
        if dest.is_some() && integration.is_some() {
            return Err(ToolError::invalid(
                "pass either `dest` or `integration`, not both",
            ));
        }
        if let Some(id) = integration {
            return self.integration_source(kind, &id);
        }
        self.choose_source(kind, dest)
    }

    fn integration_source(&self, kind: Kind, id: &str) -> std::result::Result<Source, ToolError> {
        let integration = integrations::find(id).ok_or_else(|| {
            ToolError::invalid(format!(
                "unknown integration `{id}` ({})",
                integrations::ids()
            ))
        })?;
        let directory = integration.dir_for(kind).ok_or_else(|| {
            ToolError::invalid(format!(
                "integration {} does not support {}s ({})",
                integration.name,
                kind.plural(),
                integrations::ids()
            ))
        })?;
        let base = integration.user_bases.first().ok_or_else(|| {
            ToolError::invalid(format!(
                "integration {} has no user-level {} root; pass dest instead",
                integration.name,
                kind.plural()
            ))
        })?;
        self.choose_source(kind, Some(format!("{base}/{directory}")))
    }

    fn choose_source(
        &self,
        kind: Kind,
        dest: Option<String>,
    ) -> std::result::Result<Source, ToolError> {
        if let Some(dest) = dest {
            let target = resolve_path(&config::literal_path(&dest)).ok_or_else(|| {
                ToolError::invalid(format!(
                    "`{dest}` is not a configured {} source; call list_sources",
                    kind.as_str()
                ))
            })?;
            return self
                .cfg
                .sources
                .iter()
                .find(|source| {
                    source.kind == kind
                        && resolve_path(&source.resolved()).as_deref() == Some(target.as_path())
                })
                .cloned()
                .ok_or_else(|| {
                    ToolError::invalid(format!(
                        "`{dest}` is not a configured {} source; call list_sources",
                        kind.as_str()
                    ))
                });
        }
        self.cfg.install_source(kind).cloned().ok_or_else(|| {
            ToolError::invalid(format!(
                "no configured {} source; add one with `arsenal sources add` or pass dest",
                kind.plural()
            ))
        })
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
                    "install_asset" | "import_asset" | "export_asset" | "restore_version"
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
            let method = request
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            handles.push(thread::spawn(move || {
                let mut worker = Server {
                    cfg: worker_cfg,
                    config_path: worker_path,
                    protocol,
                };
                let started = Instant::now();
                if let Some(response) = worker.handle(&request) {
                    let status = if response.get("error").is_some() {
                        "error"
                    } else {
                        "ok"
                    };
                    crate::protocol::log_request("mcp", &method, status, started.elapsed());
                    let _ = write_shared(&worker_stdout, &response);
                }
                worker_active.fetch_sub(1, Ordering::SeqCst);
            }));
            continue;
        }

        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let started = Instant::now();
        if let Some(response) = server.handle(&request) {
            let status = if response.get("error").is_some() {
                "error"
            } else {
                "ok"
            };
            crate::protocol::log_request("mcp", &method, status, started.elapsed());
            write_shared(&stdout, &response)?;
        }
    }
    for handle in handles {
        let _ = handle.join();
    }
    Ok(())
}

/// Run a one-shot preflight check without starting the server. Returns whether
/// the configuration is healthy; the caller decides the process exit code.
pub fn health(cfg: &Config, config_path: &Path, json: bool) -> Result<bool> {
    let (value, healthy) = health_value(cfg, config_path);
    if json {
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        println!(
            "status:    {}",
            value["status"].as_str().unwrap_or("unknown")
        );
        println!("version:   {}", value["version"].as_str().unwrap_or("?"));
        println!("protocol:  {}", value["protocol"].as_str().unwrap_or("?"));
        println!(
            "config:    {}",
            value["config"].as_str().unwrap_or("unknown")
        );
        println!(
            "sources:   {}/{} exist",
            value["sources_active"], value["sources_total"]
        );
        println!(
            "assets:    {} ({})",
            value["asset_total"],
            asset_count_summary(&value["assets"])
        );
        for warning in value["warnings"].as_array().into_iter().flatten() {
            if let Some(warning) = warning.as_str() {
                println!("warning:   {warning}");
            }
        }
    }
    io::stdout().flush().context("writing health report")?;
    Ok(healthy)
}

fn health_value(cfg: &Config, config_path: &Path) -> (Value, bool) {
    let report = asset::scan(&cfg.sources, &cfg.behavior);
    let status = if report.active_sources == 0 {
        "unhealthy"
    } else if report.warnings.is_empty() {
        "ok"
    } else {
        "degraded"
    };
    let healthy = status != "unhealthy";

    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for asset in &report.assets {
        *counts.entry(asset.kind.as_str()).or_default() += 1;
    }

    let sources: Vec<Value> = cfg
        .sources
        .iter()
        .filter(|source| cfg.source_visible(source))
        .map(|source| {
            json!({
                "kind": source.kind.as_str(),
                "path": source.path,
                "resolved": source.resolved().display().to_string(),
                "label": source.label,
                "exists": source.resolved().is_dir(),
                "assets": report
                    .assets
                    .iter()
                    .filter(|asset| asset.source == source.path)
                    .count()
            })
        })
        .collect();

    let destinations = bundled::skill_destinations();
    let bundled_skills: Vec<Value> = bundled::SKILLS
        .iter()
        .map(|skill| {
            let installations: Vec<Value> = destinations
                .iter()
                .map(|destination| {
                    let status = bundled::destination_status(&destination.path, skill);
                    json!({
                        "integration": destination.integration,
                        "root": destination.root,
                        "path": destination.path.display().to_string(),
                        "status": status.as_str()
                    })
                })
                .collect();
            json!({
                "name": skill.name,
                "installations": installations
            })
        })
        .collect();

    let value = json!({
        "status": status,
        "healthy": healthy,
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": LATEST_PROTOCOL,
        "config": config_path.display().to_string(),
        "sources_active": report.active_sources,
        "sources_total": sources.len(),
        "sources": sources,
        "asset_total": report.assets.len(),
        "assets": {
            "skill": counts.get("skill").copied().unwrap_or(0),
            "agent": counts.get("agent").copied().unwrap_or(0),
            "command": counts.get("command").copied().unwrap_or(0),
            "rule": counts.get("rule").copied().unwrap_or(0),
            "snippet": counts.get("snippet").copied().unwrap_or(0)
        },
        "bundled_skills": bundled_skills,
        "warnings": report.warnings
    });
    (value, healthy)
}

fn asset_count_summary(counts: &Value) -> String {
    let summary = ["skill", "agent", "command", "rule", "snippet"]
        .into_iter()
        .filter_map(|kind| {
            let count = counts[kind].as_u64().unwrap_or(0);
            (count > 0).then(|| format!("{count} {kind}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    if summary.is_empty() {
        "none".into()
    } else {
        summary
    }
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
    let text = match &value {
        Value::String(text) => text.clone(),
        value => serde_json::to_string_pretty(value).unwrap_or_default(),
    };
    let mut result = json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error
    });
    if !is_error && value.is_object() {
        result["structuredContent"] = value;
    }
    result
}

fn encode_cursor(offset: usize) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(offset.to_string())
}

fn decode_cursor(params: &Value) -> std::result::Result<usize, RpcError> {
    match params.get("cursor") {
        None | Some(Value::Null) => Ok(0),
        Some(value) => {
            let cursor = value
                .as_str()
                .ok_or_else(|| RpcError::invalid_params("`cursor` must be a string"))?;
            if cursor.is_empty() {
                return Ok(0);
            }
            let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(cursor)
                .map_err(|_| RpcError::invalid_params("invalid `cursor`"))?;
            String::from_utf8(bytes)
                .map_err(|_| RpcError::invalid_params("invalid `cursor`"))?
                .parse::<usize>()
                .map_err(|_| RpcError::invalid_params("invalid `cursor`"))
        }
    }
}

fn paginate<T>(
    items: Vec<T>,
    params: &Value,
    page_size: usize,
) -> std::result::Result<(Vec<T>, Option<String>), RpcError> {
    let start = decode_cursor(params)?;
    let total = items.len();
    let page: Vec<T> = items.into_iter().skip(start).take(page_size).collect();
    let end = start.saturating_add(page.len());
    let next = (end < total).then(|| encode_cursor(end));
    Ok((page, next))
}

fn asset_summary(asset: &Asset) -> Value {
    json!({
        "kind": asset.kind.as_str(),
        "name": asset.name,
        "description": asset.description,
        "tags": asset.tags,
        "path": asset.path.display().to_string(),
        "source": asset.source,
        "modified": asset
            .modified
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs()),
        "size": asset.size
    })
}

fn tools() -> Vec<Value> {
    let kind = json!({
        "type": "string",
        "enum": ["skill", "agent", "command", "rule", "snippet"]
    });
    let integration = json!({
        "type": "string",
        "description": format!(
            "Integration id ({}); resolves its user-level root for the asset kind. Mutually exclusive with dest",
            integrations::ids()
        )
    });
    let asset_ref = json!({
        "path": {
            "type": "string",
            "description": "Asset file path, or a skill directory"
        },
        "kind": kind,
        "name": {
            "type": "string",
            "description": "Asset name from frontmatter or file stem"
        }
    });

    vec![
        json!({
            "name": "list_assets",
            "title": "List assets",
            "description": "List skills, agents, commands, rules, and snippets in the configured source roots. Supports the same fuzzy query and #tag filters as the TUI.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": kind,
                    "query": {
                        "type": "string",
                        "description": "Fuzzy words matched against name, kind, tags, and description; #tag filters tags"
                    },
                    "content": {
                        "type": "boolean",
                        "description": "Also match document bodies"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_LIST,
                        "default": 100
                    }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "read_asset",
            "title": "Read asset",
            "description": "Read one asset's Markdown and metadata. For skills, also returns the files in the skill directory.",
            "inputSchema": {
                "type": "object",
                "properties": asset_ref,
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "create_asset",
            "title": "Create asset",
            "description": "Create a new asset in a configured source root. Select the root with dest or integration (mutually exclusive). Without content, writes Arsenal's scaffolding template.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": kind,
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "content": {
                        "type": "string",
                        "description": "Complete Markdown document including frontmatter"
                    },
                    "dest": {
                        "type": "string",
                        "description": "Configured source root; defaults to the OMP root or the first source for the kind"
                    },
                    "integration": integration,
                    "overwrite": {
                        "type": "boolean",
                        "default": false
                    }
                },
                "required": ["kind", "name"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "write_asset",
            "title": "Write asset",
            "description": "Replace an existing asset's complete Markdown document. Read it first unless you intend a full rewrite; writes are limited to assets found in configured sources.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Asset file path, or a skill directory"
                    },
                    "kind": kind,
                    "name": { "type": "string" },
                    "content": {
                        "type": "string",
                        "description": "Complete Markdown document including frontmatter"
                    }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "required": ["content"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": true }
        }),
        json!({
            "name": "rename_asset",
            "title": "Rename asset",
            "description": "Rename an asset within its source root, moving skills as whole directories and updating the frontmatter name while preserving snapshot history.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Asset file path, or a skill directory"
                    },
                    "kind": kind,
                    "name": { "type": "string" },
                    "new_name": {
                        "type": "string",
                        "description": "New asset name"
                    }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "required": ["new_name"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "delete_asset",
            "title": "Delete asset",
            "description": "Remove an asset. Skills are removed as whole directories. By default the asset moves to Arsenal's trash; purge deletes permanently.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Asset file path, or a skill directory"
                    },
                    "kind": kind,
                    "name": { "type": "string" },
                    "purge": {
                        "type": "boolean",
                        "default": false
                    }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "install_asset",
            "title": "Install asset",
            "description": "Clone an HTTP(S)/SSH/git asset into a configured source root. Select the root with dest or integration (mutually exclusive). MCP rejects file:// repositories.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "GitHub tree/blob/repository URL, owner/repo shorthand, or git URL"
                    },
                    "kind": kind,
                    "dest": {
                        "type": "string",
                        "description": "Configured source root; defaults to the OMP root or the first source for the kind"
                    },
                    "integration": integration,
                    "name": { "type": "string" },
                    "ref": {
                        "type": "string",
                        "description": "Git branch, tag, or commit"
                    },
                    "subdir": { "type": "string" },
                    "force": {
                        "type": "boolean",
                        "default": false
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "lint_asset",
            "title": "Lint asset",
            "description": "Validate one asset's frontmatter and body against its kind's conventions and the [lint] limits.",
            "inputSchema": {
                "type": "object",
                "properties": asset_ref,
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "list_versions",
            "title": "List versions",
            "description": "List snapshot history for an asset, newest first.",
            "inputSchema": {
                "type": "object",
                "properties": asset_ref,
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "diff_version",
            "title": "Diff version",
            "description": "Show a unified diff between a snapshot and the working tree, or between two snapshots.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "kind": kind,
                    "name": { "type": "string" },
                    "from": { "type": "integer", "minimum": 1 },
                    "to": { "type": "integer", "minimum": 1 }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "restore_version",
            "title": "Restore version",
            "description": "Restore an asset from a snapshot. The current state is snapshotted and moved to the trash first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "kind": kind,
                    "name": { "type": "string" },
                    "version": { "type": "integer", "minimum": 1 }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "required": ["version"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": true }
        }),
        json!({
            "name": "export_asset",
            "title": "Export asset",
            "description": "Export an asset as a zip archive or directory inside a configured source or the Arsenal exports directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "kind": kind,
                    "name": { "type": "string" },
                    "dest": { "type": "string", "description": "Destination directory or file" },
                    "format": { "type": "string", "enum": ["zip", "dir"], "default": "zip" },
                    "force": { "type": "boolean", "default": false }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "required": ["dest"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "import_asset",
            "title": "Import asset",
            "description": "Import skills or flat assets from a directory, Markdown file, or zip in a configured source or the Arsenal exports directory. Select the target root with dest or integration (mutually exclusive).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Source directory, Markdown file, or zip" },
                    "kind": kind,
                    "dest": { "type": "string", "description": "Configured source root; defaults to the first source for the kind" },
                    "integration": integration,
                    "on_conflict": { "type": "string", "enum": ["skip", "overwrite", "rename"], "default": "skip" },
                    "dry_run": { "type": "boolean", "default": false },
                    "allow_invalid": { "type": "boolean", "default": false }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "suggest_skills",
            "title": "Suggest skills",
            "description": "Rank assets by relevance to a prompt using the same matching rules as the CLI suggest command. Optional language, principle, path, and changed-workspace context boosts contextually relevant assets and reports per-result confidence (high, medium, low) plus the best confidence for the top match.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "Task or prompt text to match against asset names, tags, and descriptions"
                    },
                    "kind": kind,
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "default": 5
                    },
                    "languages": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Workspace language context, e.g. rust, python, typescript"
                    },
                    "principles": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Principles to prioritize, e.g. security, performance, testing"
                    },
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Workspace files or directories; languages are inferred from extensions"
                    },
                    "changed": {
                        "type": "boolean",
                        "default": false,
                        "description": "Add changed files from the current git workspace to path context"
                    }
                },
                "required": ["prompt"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "list_duplicates",
            "title": "List duplicates",
            "description": "Find groups of assets with identical contents within the same kind across configured sources.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": kind
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "sync_asset",
            "title": "Sync asset",
            "description": "Copy one asset into configured source roots selected by integration ids and/or dest roots. Targets must be configured sources for the asset kind.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Asset file path, or a skill directory"
                    },
                    "kind": kind,
                    "name": {
                        "type": "string",
                        "description": "Asset name from frontmatter or file stem"
                    },
                    "integrations": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": format!(
                            "Integration ids whose user-level roots receive the asset ({})",
                            integrations::ids()
                        )
                    },
                    "dest": {
                        "anyOf": [
                            { "type": "string" },
                            { "type": "array", "items": { "type": "string" } }
                        ],
                        "description": "Configured source root(s) that receive the asset"
                    },
                    "conflict": {
                        "type": "string",
                        "enum": ["skip", "overwrite", "rename"],
                        "default": "skip"
                    },
                    "dry_run": {
                        "type": "boolean",
                        "default": false
                    }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "install_bundled_skill",
            "title": "Install bundled skill",
            "description": "Install or update Arsenal's bundled skills in a documented integration's user-level skills root. The root is added as a configured skill source. Current files are skipped unless force is true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "integration": {
                        "type": "string",
                        "description": format!(
                            "Integration id or name ({}); resolves its documented user-level skills root",
                            integrations::ids()
                        )
                    },
                    "force": {
                        "type": "boolean",
                        "default": false,
                        "description": "Reinstall bundled skills even when they are already current"
                    }
                },
                "required": ["integration"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": true }
        }),
        json!({
            "name": "list_sources",
            "title": "List sources",
            "description": "List the configured source roots, their kinds, and whether they exist.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "server_health",
            "title": "Server health",
            "description": "Report server health: version, protocol, config path, source existence, per-source and per-kind asset counts, bundled skill installation status, and scan warnings.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
    ]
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

fn optional_string_array(args: &Value, key: &str) -> std::result::Result<Vec<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str().map(str::to_string).ok_or_else(|| {
                    ToolError::invalid(format!("`{key}` must be an array of strings"))
                })
            })
            .collect(),
        Some(_) => Err(ToolError::invalid(format!(
            "`{key}` must be an array of strings"
        ))),
    }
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

fn data_root(name: &str) -> PathBuf {
    config::data_dir().join(name)
}
fn mcp_install_url_allowed(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    if let Some(rest) = url.strip_prefix("git@") {
        let host = if let Some(stripped) = rest.strip_prefix('[') {
            let Some((host, tail)) = stripped.split_once(']') else {
                return false;
            };
            let Some(path) = tail.strip_prefix(':') else {
                return false;
            };
            if path.is_empty() {
                return false;
            }
            host
        } else {
            let Some((host, path)) = rest.split_once(':') else {
                return false;
            };
            if host.is_empty() || host.contains('/') || host.contains('@') || path.is_empty() {
                return false;
            }
            host
        };
        return host_is_public(host);
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "ssh" | "git"
    ) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return false;
    }
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        let Some((host, tail)) = stripped.split_once(']') else {
            return false;
        };
        if !tail.is_empty() {
            let Some(port) = tail.strip_prefix(':') else {
                return false;
            };
            if !valid_mcp_port(port) {
                return false;
            }
        }
        host
    } else if let Some((host, port)) = authority.split_once(':') {
        if !valid_mcp_port(port) {
            return false;
        }
        host
    } else {
        authority
    };
    host_is_public(host)
}

fn valid_mcp_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|port| port != 0)
}

fn mcp_install_host_resolves_public(url: &str) -> bool {
    let Some((host, port)) = mcp_install_host_and_port(url) else {
        return false;
    };
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return match address {
            std::net::IpAddr::V4(address) => ipv4_is_public(address),
            std::net::IpAddr::V6(address) => ipv6_is_public(address),
        };
    }
    use std::net::ToSocketAddrs;
    let Ok(addresses) = (host.as_str(), port).to_socket_addrs() else {
        return false;
    };
    let mut resolved = false;
    for address in addresses {
        resolved = true;
        if !match address.ip() {
            std::net::IpAddr::V4(ip) => ipv4_is_public(ip),
            std::net::IpAddr::V6(ip) => ipv6_is_public(ip),
        } {
            return false;
        }
    }
    resolved
}

fn mcp_install_host_and_port(url: &str) -> Option<(String, u16)> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("git@") {
        let (host, path) = if let Some(stripped) = rest.strip_prefix('[') {
            let (host, tail) = stripped.split_once(']')?;
            (host, tail.strip_prefix(':')?)
        } else {
            rest.split_once(':')?
        };
        if host.is_empty() || path.is_empty() {
            return None;
        }
        return Some((host.trim_end_matches('.').to_ascii_lowercase(), 22));
    }
    let (scheme, rest) = url.split_once("://")?;
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "http" => 80,
        "https" => 443,
        "ssh" => 22,
        "git" => 9418,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') || authority.contains('\\') || authority.is_empty() {
        return None;
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let (host, tail) = stripped.split_once(']')?;
        let port = if tail.is_empty() {
            default_port
        } else {
            tail.strip_prefix(':')?.parse::<u16>().ok()?
        };
        (host, port)
    } else if let Some((host, port)) = authority.split_once(':') {
        (host, port.parse::<u16>().ok()?)
    } else {
        (authority, default_port)
    };
    if host.is_empty() || port == 0 {
        return None;
    }
    Some((host.trim_end_matches('.').to_ascii_lowercase(), port))
}

fn host_is_public(host: &str) -> bool {
    let host = host.trim();
    if host.is_empty() || host.len() > 253 || host.contains(['%', '@', '\\']) {
        return false;
    }
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return false;
    }
    let lower = host.to_ascii_lowercase();
    if lower.contains(':') {
        let Ok(address) = lower.parse::<std::net::Ipv6Addr>() else {
            return false;
        };
        return ipv6_is_public(address);
    }
    if let Ok(address) = lower.parse::<std::net::Ipv4Addr>() {
        return ipv4_is_public(address);
    }
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.iter().any(|label| label.is_empty()) {
        return false;
    }
    let numeric_token = |label: &str| {
        label.bytes().all(|byte| byte.is_ascii_digit())
            || (label.starts_with("0x")
                && label.len() > 2
                && label[2..].bytes().all(|byte| byte.is_ascii_hexdigit()))
    };
    // Reject shorthand/hex/octal numeric host forms that resolvers expand to
    // IPv4 addresses (for example `127.1`, `2130706433`, `0x7f000001`).
    if labels.iter().all(|label| numeric_token(label)) {
        return false;
    }
    if labels.len() < 2 {
        return false;
    }
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "localhost.localdomain"
        || lower.ends_with(".localhost.localdomain")
        || lower == "localdomain"
        || lower.ends_with(".local")
        || lower == "ip6-localhost"
        || lower == "ip6-loopback"
    {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

fn ipv4_is_public(address: std::net::Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(a == 0
        || a == 10
        || a == 127
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 192 && b == 0)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113))
}

fn ipv6_is_public(address: std::net::Ipv6Addr) -> bool {
    if address.is_unspecified() || address.is_loopback() || address.is_multicast() {
        return false;
    }
    let segments = address.segments();
    // Link-local fe80::/10 and unique-local fc00::/7.
    if segments[0] & 0xffc0 == 0xfe80 || segments[0] & 0xfe00 == 0xfc00 {
        return false;
    }
    // IPv4-compatible (::/96) and IPv4-mapped (::ffff:0:0/96).
    if segments[0..5].iter().all(|segment| *segment == 0) && matches!(segments[5], 0 | 0xffff) {
        return false;
    }
    // 6to4 (2002::/16), Teredo (2001:0000::/32), and documentation
    // (2001:db8::/32).
    if segments[0] == 0x2002 || (segments[0] == 0x2001 && matches!(segments[1], 0x0000 | 0x0db8)) {
        return false;
    }
    // Only global unicast (2000::/3) is routable on the public Internet.
    segments[0] & 0xe000 == 0x2000
}

fn read_text_limited(path: &Path) -> std::result::Result<String, ToolError> {
    let metadata =
        fs::metadata(path).map_err(|error| format!("reading {}: {error}", path.display()))?;
    if metadata.len() > MAX_READ_BYTES {
        return Err(ToolError::Failed(format!(
            "asset is larger than {MAX_READ_BYTES} bytes"
        )));
    }
    fs::read_to_string(path)
        .map_err(|error| ToolError::Failed(format!("reading {}: {error}", path.display())))
}

fn lock_named(name: &str) -> std::result::Result<std::fs::File, String> {
    let directory = data_root("locks");
    fs::create_dir_all(&directory)
        .map_err(|error| format!("creating {}: {error}", directory.display()))?;
    let lock_path = directory.join(format!("{name}.lock"));
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| format!("opening {}: {error}", lock_path.display()))?;
    fs2::FileExt::lock_exclusive(&file)
        .map_err(|error| format!("locking {}: {error}", lock_path.display()))?;
    Ok(file)
}

fn lock_asset(path: &Path) -> std::result::Result<std::fs::File, String> {
    let name = format!(
        "{:016x}",
        asset::fingerprint_bytes(path.to_string_lossy().as_bytes())
    );
    lock_named(&name)
}

fn resolve_asset<'a>(
    assets: &'a [Asset],
    args: &Value,
) -> std::result::Result<&'a Asset, ToolError> {
    let kind = optional_kind(args)?;
    let name = optional_str(args, "name")?;
    let path = optional_str(args, "path")?;
    if name.is_none() && path.is_none() {
        return Err(ToolError::invalid("provide `path` or `name`"));
    }
    let target = path
        .as_deref()
        .map(|path| canonical(&config::literal_path(path)));

    let matches: Vec<&Asset> = assets
        .iter()
        .filter(|asset| {
            if let Some(kind) = kind
                && asset.kind != kind
            {
                return false;
            }
            if let Some(target) = &target {
                let file = canonical(&asset.path) == *target;
                let directory = asset.kind == Kind::Skill
                    && asset
                        .path
                        .parent()
                        .is_some_and(|parent| canonical(parent) == *target);
                if !file && !directory {
                    return false;
                }
            }
            if let Some(name) = &name
                && !asset.name.eq_ignore_ascii_case(name)
            {
                return false;
            }
            true
        })
        .collect();

    match matches.as_slice() {
        [] => Err(ToolError::invalid("no asset matches; call list_assets")),
        [asset] => Ok(asset),
        many => {
            let listing = many
                .iter()
                .map(|asset| {
                    format!(
                        "  {} {} ({})",
                        asset.kind.as_str(),
                        asset.name,
                        asset.path.display()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Err(ToolError::invalid(format!(
                "multiple assets match; narrow with kind, name, or path:\n{listing}"
            )))
        }
    }
}

fn removal_target(asset: &Asset) -> PathBuf {
    if asset.kind == Kind::Skill
        && asset
            .path
            .file_name()
            .is_some_and(|name| name == "SKILL.md")
        && let Some(parent) = asset.path.parent()
        && canonical(parent) != canonical(&config::expand_path(&asset.source))
    {
        return parent.to_path_buf();
    }
    asset.path.clone()
}

fn skill_files(directory: &Path) -> Vec<Value> {
    WalkDir::new(directory)
        .max_depth(12)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            let hidden = entry.depth() > 0 && name.starts_with('.');
            !hidden && name != ".git"
        })
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .take(MAX_SKILL_FILES)
        .map(|entry| {
            let relative = entry.path().strip_prefix(directory).unwrap_or(entry.path());
            json!({
                "path": relative.to_string_lossy(),
                "size": entry.metadata().map(|meta| meta.len()).ok()
            })
        })
        .collect()
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Resolve a path for boundary checks: make it absolute, resolve `.` and `..`
/// component-by-component while canonicalizing every existing component to
/// follow symlinks, and reject dangling or unresolvable symlinks. Returns
/// `None` if the path cannot be resolved safely.
fn resolve_path(path: &Path) -> Option<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => {
                resolved = PathBuf::from(prefix.as_os_str());
            }
            Component::RootDir => {
                resolved.push(std::path::MAIN_SEPARATOR_STR);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                let candidate = resolved.join(name);
                match fs::canonicalize(&candidate) {
                    Ok(canonical) => resolved = canonical,
                    Err(_) => match fs::symlink_metadata(&candidate) {
                        Ok(_) => return None,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            resolved = candidate;
                        }
                        Err(_) => return None,
                    },
                }
            }
        }
    }
    Some(resolved)
}

fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = if text.starts_with('/') {
        text
    } else {
        format!("/{text}")
    };
    let mut uri = String::from("file://");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

fn path_from_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let mut iter = rest.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let pair = [iter.next()?, iter.next()?];
            let pair = std::str::from_utf8(&pair).ok()?;
            bytes.push(u8::from_str_radix(pair, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    #[cfg(windows)]
    let text = text.trim_start_matches('/').to_string();
    Some(PathBuf::from(text))
}

#[cfg(test)]
mod tests {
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
        let parsed: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        if parsed.is_object() {
            assert_eq!(result["structuredContent"], parsed, "{result}");
        }
        parsed
    }

    fn call_error(server: &mut Server, name: &str, arguments: Value) -> String {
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
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_string()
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
    fn mcp_install_host_resolution_rejects_non_public_literals() {
        assert!(!mcp_install_host_resolves_public("https://127.0.0.1/repo"));
        assert!(!mcp_install_host_resolves_public("https://[::1]/repo"));
        assert!(!mcp_install_host_resolves_public("https://localhost/repo"));
        assert!(mcp_install_host_resolves_public("https://8.8.8.8/repo"));
        assert!(mcp_install_host_resolves_public(
            "https://[2606:4700:4700::1111]/repo"
        ));
        assert!(!mcp_install_host_resolves_public("file:///tmp/repo"));
    }

    #[test]
    fn install_url_policy_blocks_local_and_private_hosts() {
        for allowed in [
            "https://github.com/owner/repo",
            "https://github.com/owner/repo.git",
            "https://github.com:443/owner/repo",
            "https://github.com./owner/repo",
            "git@github.com:owner/repo.git",
            "ssh://github.com/owner/repo.git",
            "git://github.com/owner/repo.git",
            "https://8.8.8.8/repo",
            "https://[2606:4700:4700::1111]/repo",
            "git@[2606:4700:4700::1111]:owner/repo.git",
        ] {
            assert!(
                mcp_install_url_allowed(allowed),
                "expected allowed: {allowed}"
            );
        }
        for blocked in [
            "file:///tmp/repo",
            "ftp://github.com/owner/repo",
            "http://127.0.0.1:8080/x.git",
            "https://192.168.1.2/repo",
            "https://[::1]/repo",
            "https://printer.local/repo",
            "https://user@127.0.0.1/repo",
            "https://user@localhost/repo",
            "https://github.com@127.0.0.1/repo",
            "ssh://git@localhost/repo",
            "ssh://git@127.0.0.1/repo",
            "ssh://git@github.com/repo",
            "ssh://git@[::1]/repo",
            "git@127.0.0.1:repo",
            "git@localhost:repo",
            "git@10.0.0.1:repo",
            "git@[::1]:repo",
            "user@github.com:repo",
            "https://127.1/repo",
            "https://2130706433/repo",
            "https://0x7f000001/repo",
            "https://0177.0.0.1/repo",
            "https://0x7f.0.0.1/repo",
            "https://0.0.0.0/repo",
            "https://10.0.0.1/repo",
            "https://172.16.0.1/repo",
            "https://172.31.255.255/repo",
            "https://169.254.169.254/latest",
            "https://100.64.0.1/repo",
            "https://224.0.0.1/repo",
            "https://255.255.255.255/repo",
            "https://[::ffff:127.0.0.1]/repo",
            "https://[::ffff:10.0.0.1]/repo",
            "https://[fe80::1]/repo",
            "https://[fc00::1]/repo",
            "https://[ff02::1]/repo",
            "https://[::]/repo",
            "https://localhost./repo",
            "https://foo.localhost/repo",
            "https://localhost:8080/repo",
            "https://[::1]:8080/repo",
            "https://github.com:99999/repo",
            "https://github.com:/repo",
            "https:///repo",
        ] {
            assert!(
                !mcp_install_url_allowed(blocked),
                "expected blocked: {blocked}"
            );
        }
    }

    #[test]
    fn rejects_path_boundary_bypasses_and_symlinks() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("skills");
        let outside = directory.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let outside_file = outside.join("CLAUDE.md");
        fs::write(&outside_file, "original").unwrap();
        let canonical_root = fs::canonicalize(&root).unwrap();
        let mut server = server(&root);

        let content = "---\nname: deploy\ndescription: Deploy safely\n---\n\n# Deploy\n\nReview the workspace carefully and report actionable findings.\n";
        let created = call(
            &mut server,
            "create_asset",
            json!({
                "kind": "skill",
                "name": "deploy",
                "description": "Deploy safely",
                "content": content
            }),
        );
        let asset_path = created["path"].as_str().unwrap().to_string();

        // Valid path: nonexistent intermediate components followed by `..`
        // resolve inside the root to a normalized destination.
        assert_eq!(
            server.allowed_path(&root.join("unused/../inside-target")),
            Some(canonical_root.join("inside-target"))
        );
        let exported = call(
            &mut server,
            "export_asset",
            json!({
                "path": asset_path,
                "dest": root.join("unused/../valid.zip").display().to_string()
            }),
        );
        assert!(canonical_root.join("valid.zip").is_file(), "{exported}");
        assert!(!root.join("unused").exists());

        // Nonexistent intermediate components plus `..` escaping the root must
        // be rejected and leave the outside file untouched.
        let escape = root.join("missing/../../outside/CLAUDE.md");
        assert!(!server.destination_allowed(&escape));
        assert!(!server.source_allowed(&escape));
        let error = call_error(
            &mut server,
            "export_asset",
            json!({
                "path": asset_path,
                "dest": escape.display().to_string()
            }),
        );
        assert!(error.contains("export destination"), "{error}");
        assert_eq!(fs::read_to_string(&outside_file).unwrap(), "original");
        let error = call_error(
            &mut server,
            "import_asset",
            json!({
                "path": escape.display().to_string(),
                "kind": "skill"
            }),
        );
        assert!(error.contains("import source"), "{error}");
        assert_eq!(fs::read_to_string(&outside_file).unwrap(), "original");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link_dir = root.join("linked");
            symlink(&outside, &link_dir).unwrap();
            assert!(!server.destination_allowed(&link_dir.join("CLAUDE.md")));
            let error = call_error(
                &mut server,
                "export_asset",
                json!({
                    "path": asset_path,
                    "dest": link_dir.join("CLAUDE.md").display().to_string()
                }),
            );
            assert!(error.contains("export destination"), "{error}");
            assert_eq!(fs::read_to_string(&outside_file).unwrap(), "original");
            let error = call_error(
                &mut server,
                "import_asset",
                json!({
                    "path": link_dir.join("CLAUDE.md").display().to_string(),
                    "kind": "skill"
                }),
            );
            assert!(error.contains("import source"), "{error}");
            let link_file = root.join("linked.md");
            symlink(&outside_file, &link_file).unwrap();
            assert!(!server.source_allowed(&link_file));
        }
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
    fn declared_tool_names_match_the_tools_list() {
        let declared = tools();
        let names: Vec<&str> = declared
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(names.as_slice(), &TOOL_NAMES);
    }

    #[test]
    fn cursor_pagination_round_trips_and_rejects_bad_cursors() {
        let items: Vec<usize> = (0..25).collect();
        let (first, next) = paginate(items.clone(), &json!({}), 10).unwrap();
        assert_eq!(first, (0..10).collect::<Vec<_>>());
        let cursor = next.expect("next cursor");
        let (second, next) = paginate(items.clone(), &json!({ "cursor": cursor }), 10).unwrap();
        assert_eq!(second, (10..20).collect::<Vec<_>>());
        let cursor = next.expect("next cursor");
        let (third, next) = paginate(items, &json!({ "cursor": cursor }), 10).unwrap();
        assert_eq!(third, (20..25).collect::<Vec<_>>());
        assert!(next.is_none());
        assert_eq!(
            paginate(vec![1], &json!({ "cursor": "not-base64" }), 10)
                .unwrap_err()
                .code,
            -32602
        );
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
