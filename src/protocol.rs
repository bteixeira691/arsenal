//! Shared command dispatch for the A2A and ACP adapters.
//!
//! Both adapters expose Arsenal's deterministic asset-management tools without
//! calling a language model. A command is either a JSON object
//! `{"tool": "list_assets", "arguments": {...}}`, the text form
//! `list_assets {"kind": "skill"}`, or plain text, which is treated as a
//! `suggest_skills` query.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::config::Config;
use crate::mcp::Server;

pub fn is_tool_name(name: &str) -> bool {
    crate::mcp::TOOL_NAMES.contains(&name)
}

/// Parse a tool command from unstructured text.
pub fn parse_text(input: &str) -> Result<(String, Value), String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("empty command".into());
    }
    if input.starts_with('{') {
        let value = serde_json::from_str::<Value>(input)
            .map_err(|error| format!("invalid JSON command: {error}"))?;
        return parse_data(&value);
    }
    let mut split = input.splitn(2, char::is_whitespace);
    let first = split.next().unwrap_or("");
    let rest = split.next().unwrap_or("").trim();
    if is_tool_name(first) {
        let arguments = if rest.is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(rest)
                .map_err(|error| format!("invalid JSON arguments for `{first}`: {error}"))?
        };
        if !arguments.is_object() {
            return Err("tool arguments must be a JSON object".into());
        }
        return Ok((first.to_string(), arguments));
    }
    Ok(("suggest_skills".into(), json!({ "prompt": input })))
}

/// Parse a structured command object (`tool` or `name` plus optional
/// `arguments`).
pub fn parse_data(value: &Value) -> Result<(String, Value), String> {
    let Some(object) = value.as_object() else {
        return Err("command must be a JSON object".into());
    };
    let name = object
        .get("tool")
        .or_else(|| object.get("name"))
        .and_then(Value::as_str)
        .ok_or_else(|| "command object requires a `tool` string".to_string())?;
    if !is_tool_name(name) {
        return Err(format!("unknown tool `{name}`"));
    }
    let arguments = match object.get("arguments") {
        Some(value) if value.is_object() => value.clone(),
        Some(_) => return Err("`arguments` must be a JSON object".into()),
        None => json!({}),
    };
    Ok((name.to_string(), arguments))
}

/// Execute one asset-management tool through the MCP tool layer so A2A and
/// ACP share its path, source, lint, and history boundaries.
pub fn call_tool(
    cfg: &Config,
    config_path: &Path,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let mut server = Server::new(cfg.clone(), config_path.to_path_buf());
    server.invoke_tool(name, arguments)
}

/// Emit one structured request log line on stderr (never stdout, which is
/// reserved for protocol traffic).
pub fn log_request(protocol: &str, method: &str, status: &str, duration: Duration) {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    eprintln!(
        "{}",
        json!({
            "ts": timestamp,
            "component": protocol,
            "method": method,
            "status": status,
            "duration_ms": duration.as_millis()
        })
    );
}

pub fn format_result(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_and_text_commands() {
        let (tool, args) =
            parse_text(r#"{"tool":"list_assets","arguments":{"kind":"skill"}}"#).unwrap();
        assert_eq!(tool, "list_assets");
        assert_eq!(args, json!({ "kind": "skill" }));

        let (tool, args) = parse_text("read_asset {\"name\":\"deploy\"}").unwrap();
        assert_eq!(tool, "read_asset");
        assert_eq!(args, json!({ "name": "deploy" }));

        let (tool, args) = parse_text("review my code").unwrap();
        assert_eq!(tool, "suggest_skills");
        assert_eq!(args, json!({ "prompt": "review my code" }));
    }

    #[test]
    fn rejects_unknown_tools_and_bad_arguments() {
        assert!(parse_data(&json!({ "tool": "nope" })).is_err());
        assert!(parse_data(&json!({ "tool": "list_assets", "arguments": [] })).is_err());
        assert!(parse_text("list_assets {").is_err());
    }

    #[test]
    fn data_command_requires_tool_and_accepts_name_alias() {
        let (tool, args) = parse_data(&json!({ "name": "list_sources" })).unwrap();
        assert_eq!(tool, "list_sources");
        assert_eq!(args, json!({}));
    }
}
