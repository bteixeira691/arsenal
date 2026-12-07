use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use fuzzy_matcher::skim::SkimMatcherV2;
use serde_json::{Value, json};

use crate::ai;
use crate::asset::{self, Asset, Kind};
use crate::config::{self, Source};
use crate::history;
use crate::install;
use crate::lint;
use crate::runs;
use crate::search::{self, SortMode};
use crate::transfer;

use super::policy::{
    MAX_LIST, MAX_READ_BYTES, data_root, lock_asset, lock_named, mcp_install_url_allowed,
    resolve_asset,
};
use super::*;

impl Server {
    pub(super) fn list_assets(&self, args: &Value) -> ToolResult {
        let kind = optional_kind(args)?;
        let query = optional_str(args, "query")?.unwrap_or_default();
        let content = optional_bool(args, "content")?.unwrap_or(self.cfg.search.content);
        let limit = optional_usize(args, "limit")?
            .unwrap_or(100)
            .clamp(1, MAX_LIST);
        let assets = self.scan();
        let matcher = SkimMatcherV2::default().ignore_case();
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

    pub(super) fn read_asset(&self, args: &Value) -> ToolResult {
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

    pub(super) fn create_asset(&self, args: &Value) -> ToolResult {
        let kind = required_kind(args)?;
        let name = required_str(args, "name")?;
        asset::validate_name(&name).map_err(ToolError::invalid)?;
        let description = optional_str(args, "description")?.unwrap_or_default();
        let source = self.choose_source(kind, optional_str(args, "dest")?)?;
        let path = asset::asset_path(&source, kind, &name);
        let _lock = lock_asset(&path)?;
        let path = asset::prepare_create_path(&source, &path).map_err(|error| error.to_string())?;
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
        let document =
            content.unwrap_or_else(|| asset::template(kind, &asset::slugify(&name), &description));
        if document.len() as u64 > MAX_READ_BYTES {
            return Err(ToolError::invalid("content exceeds the maximum asset size"));
        }
        let history_note = if existed {
            let note = history::snapshot_before_write(
                &data_root("history"),
                &path,
                kind == Kind::Skill,
                "mcp create overwrite",
                &self.cfg.history,
            );
            asset::write_atomic(&path, &document)
                .map_err(|error| format!("writing {}: {error}", path.display()))?;
            note
        } else {
            asset::write_new(&path, &document).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    format!(
                        "{} already exists; pass overwrite: true to replace it",
                        path.display()
                    )
                } else {
                    format!("writing {}: {error}", path.display())
                }
            })?;
            None
        };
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

    pub(super) fn write_asset(&self, args: &Value) -> ToolResult {
        let content = required_text(args, "content")?;
        if content.len() as u64 > MAX_READ_BYTES {
            return Err(ToolError::invalid("content exceeds the maximum asset size"));
        }
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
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

    pub(super) fn delete_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let purge = optional_bool(args, "purge")?.unwrap_or(false);
        let _lock = lock_asset(&asset.path)?;
        let target = asset.removal_target();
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

    pub(super) fn install_asset(&self, args: &Value) -> ToolResult {
        let _lock = lock_named("install")?;
        let url = required_str(args, "url")?;
        if !mcp_install_url_allowed(&url) {
            return Err(ToolError::invalid(
                "MCP install accepts only public HTTP(S)/SSH/git repositories; use the CLI for local or private hosts",
            ));
        }
        let kind = optional_kind(args)?.unwrap_or(Kind::Skill);
        let source = match optional_str(args, "dest")? {
            Some(dest) => Some(self.choose_source(kind, Some(dest))?),
            None => None,
        };
        let dest = match source {
            Some(source) => source.resolved(),
            None => self
                .cfg
                .install_source(kind)
                .map(Source::resolved)
                .ok_or_else(|| {
                    format!(
                        "no configured {} source; add one with `arsenal sources add` or pass dest",
                        kind.plural()
                    )
                })?,
        };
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

    pub(super) fn lint_asset(&self, args: &Value) -> ToolResult {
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

    pub(super) fn list_versions(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let versions = history::list(&data_root("history"), &asset.path, asset.is_bundle())
            .map_err(|error| format!("{error:#}"))?;
        Ok(json!({
            "asset": asset_summary(asset),
            "versions": versions
        }))
    }

    pub(super) fn diff_version(&self, args: &Value) -> ToolResult {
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
            true,
        )
        .map_err(|error| format!("{error:#}"))?;
        Ok(json!({
            "asset": asset_summary(asset),
            "from": from,
            "to": to,
            "diff": diff
        }))
    }

    pub(super) fn restore_version(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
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

    pub(super) fn export_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let dest = required_str(args, "dest")?;
        let format_arg = optional_str(args, "format")?.unwrap_or_else(|| "zip".into());
        let format = transfer::Format::parse(&format_arg).ok_or_else(|| {
            ToolError::invalid(format!("format must be zip or dir, got `{format_arg}`"))
        })?;
        let force = optional_bool(args, "force")?.unwrap_or(false);
        let destination = config::literal_path(&dest);
        if !self.destination_allowed(&destination) {
            return Err(ToolError::invalid(
                "export destination must be inside a configured source or the Arsenal exports directory",
            ));
        }
        let path = transfer::export_asset(asset, &destination, format, force, &config::data_dir())
            .map_err(|error| format!("{error:#}"))?;
        Ok(json!({
            "exported": true,
            "kind": asset.kind.as_str(),
            "name": asset.name,
            "path": path.display().to_string()
        }))
    }

    pub(super) fn import_asset(&self, args: &Value) -> ToolResult {
        let _lock = lock_named("import")?;
        let path = required_str(args, "path")?;
        let kind = optional_kind(args)?.unwrap_or(Kind::Skill);
        let source = self.choose_source(kind, optional_str(args, "dest")?)?;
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

    pub(super) fn test_asset(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let model = optional_str(args, "model")?
            .filter(|model| !model.trim().is_empty())
            .unwrap_or_else(|| self.cfg.ai.model.clone());
        let message = required_text(args, "message")?;
        if message.len() as u64 > MAX_READ_BYTES {
            return Err(ToolError::invalid("message exceeds the maximum test size"));
        }
        let mut values = BTreeMap::new();
        if let Some(Value::Object(map)) = args.get("arguments") {
            for (key, value) in map {
                if let Some(value) = value.as_str() {
                    values.insert(
                        key.trim_start_matches('$').to_ascii_uppercase(),
                        value.to_string(),
                    );
                }
            }
        }
        let prompt = crate::prompt::build(asset, &values, &self.cfg.ai)
            .map_err(|error| format!("{error:#}"))?;
        let prompt_hash = crate::prompt::prompt_hash(&prompt.system);
        let started = std::time::Instant::now();
        match ai::run(asset, &self.cfg.ai, &model, &values, &message, &mut |_| {}) {
            Ok(outcome) => {
                let record = runs::RunRecord {
                    at: 0,
                    kind: asset.kind,
                    name: asset.name.clone(),
                    asset_path: asset.path.display().to_string(),
                    model: model.clone(),
                    prompt_hash,
                    prompt_bytes: outcome.prompt.len(),
                    args: values,
                    user_message: message.clone(),
                    response: outcome.completion.text.clone(),
                    prompt_tokens: outcome.completion.usage.prompt_tokens,
                    completion_tokens: outcome.completion.usage.completion_tokens,
                    total_tokens: outcome.completion.usage.total_tokens,
                    latency_ms: outcome.completion.latency_ms,
                    ttft_ms: outcome.completion.ttft_ms,
                    status: "completed".into(),
                    error: None,
                };
                let path = runs::record(&data_root("runs"), asset, record.clone())
                    .map_err(|error| format!("{error:#}"))?;
                Ok(json!({
                    "run": record,
                    "path": path.display().to_string(),
                    "inlined_files": outcome.stats.inlined,
                    "summarized_files": outcome.stats.summarized,
                    "placeholders": outcome.stats.placeholders
                }))
            }
            Err(error) => {
                let record = runs::RunRecord {
                    at: 0,
                    kind: asset.kind,
                    name: asset.name.clone(),
                    asset_path: asset.path.display().to_string(),
                    model,
                    prompt_hash,
                    prompt_bytes: prompt.system.len(),
                    args: values,
                    user_message: message,
                    response: String::new(),
                    prompt_tokens: None,
                    completion_tokens: None,
                    total_tokens: None,
                    latency_ms: started.elapsed().as_millis() as u64,
                    ttft_ms: None,
                    status: "error".into(),
                    error: Some(format!("{error:#}")),
                };
                let _ = runs::record(&data_root("runs"), asset, record);
                Err(ToolError::Failed(format!("{error:#}")))
            }
        }
    }

    pub(super) fn list_test_runs(&self, args: &Value) -> ToolResult {
        let assets = self.scan();
        let asset = resolve_asset(&assets, args)?;
        let runs = runs::list(&data_root("runs"), asset).map_err(|error| format!("{error:#}"))?;
        Ok(json!({
            "asset": asset_summary(asset),
            "runs": runs
        }))
    }

    pub(super) fn list_sources(&self) -> ToolResult {
        let sources: Vec<Value> = self
            .cfg
            .sources
            .iter()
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
