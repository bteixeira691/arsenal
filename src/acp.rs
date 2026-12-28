//! Agent Client Protocol (ACP) v1 server over stdio.
//!
//! `arsenal acp` speaks newline-delimited JSON-RPC 2.0 on stdin/stdout. It is a
//! deterministic ACP agent: `session/prompt` accepts text content blocks that
//! name an Arsenal tool (`list_assets {"kind":"skill"}`), a JSON command object
//! (`{"tool":"list_assets","arguments":{...}}`), or plain text ranked with
//! `suggest_skills`.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use anyhow::Result;
use serde_json::{Value, json};

use crate::config::Config;
use crate::protocol;

const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const PROTOCOL_VERSION: u64 = 1;
const MAX_PROMPT_WORKERS: usize = 32;

enum InputLine {
    Eof,
    TooLarge,
    Data(Vec<u8>),
}

fn read_line_limited(reader: &mut impl BufRead, limit: usize) -> io::Result<InputLine> {
    let mut line = Vec::new();
    let mut too_large = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if too_large {
                InputLine::TooLarge
            } else if line.is_empty() {
                InputLine::Eof
            } else {
                InputLine::Data(line)
            });
        }
        let (used, done) = match available.iter().position(|byte| *byte == b'\n') {
            Some(index) => (index + 1, true),
            None => (available.len(), false),
        };
        if !too_large {
            if line.len() + used > limit {
                too_large = true;
                line.clear();
            } else {
                line.extend_from_slice(&available[..used]);
            }
        }
        reader.consume(used);
        if done {
            return Ok(if too_large {
                InputLine::TooLarge
            } else {
                InputLine::Data(line)
            });
        }
    }
}

#[derive(Clone)]
pub struct Server {
    cfg: Config,
    config_path: PathBuf,
    sessions: Arc<Mutex<BTreeMap<String, String>>>,
    active: Arc<Mutex<BTreeMap<String, Vec<Arc<AtomicBool>>>>>,
    next_session: Arc<Mutex<u64>>,
    next_call: Arc<AtomicU64>,
}

impl Server {
    pub fn new(cfg: Config, config_path: PathBuf) -> Self {
        Server {
            cfg,
            config_path,
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
            active: Arc::new(Mutex::new(BTreeMap::new())),
            next_session: Arc::new(Mutex::new(1)),
            next_call: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Handle one JSON-RPC message and return the messages to write, in order.
    pub fn handle(&self, request: &Value) -> Vec<Value> {
        self.handle_with_cancel(request, None)
    }

    /// Handle one JSON-RPC message, using a cancellation flag that was
    /// registered before a prompt worker was spawned.
    pub fn handle_with_cancel(
        &self,
        request: &Value,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Vec<Value> {
        if request.is_array() {
            return vec![rpc_error(
                Value::Null,
                -32600,
                "Invalid Request: batches are not supported".into(),
            )];
        }
        let Some(object) = request.as_object() else {
            return vec![rpc_error(
                Value::Null,
                -32600,
                "Invalid Request: expected an object".into(),
            )];
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return vec![rpc_error(
                object.get("id").cloned().unwrap_or(Value::Null),
                -32600,
                "Invalid Request: unsupported jsonrpc version".into(),
            )];
        }
        let id = object.get("id").cloned();
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return vec![rpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid Request: missing method".into(),
            )];
        };
        let params = object.get("params").cloned().unwrap_or_else(|| json!({}));

        if method == "session/cancel" {
            if let Some(session_id) = params.get("sessionId").and_then(Value::as_str) {
                self.cancel_active(session_id);
            }
            return id
                .map(|id| vec![rpc_result(id, json!({}))])
                .unwrap_or_default();
        }
        if method == "$/cancel_request" {
            return Vec::new();
        }

        let Some(id) = id else {
            return Vec::new();
        };
        match method {
            "initialize" => vec![rpc_result(id, self.initialize())],
            "session/new" => match self.new_session(&params) {
                Ok(value) => vec![rpc_result(id, value)],
                Err(message) => vec![rpc_error(id, -32602, message)],
            },
            "session/prompt" => self.prompt(id, &params, cancel),
            "session/list" => match self.list_sessions(&params) {
                Ok(value) => vec![rpc_result(id, value)],
                Err((code, message)) => vec![rpc_error(id, code, message)],
            },
            "session/close" => match self.close_session(&params) {
                Ok(value) => vec![rpc_result(id, value)],
                Err((code, message)) => vec![rpc_error(id, code, message)],
            },
            _ => vec![rpc_error(id, -32601, format!("Method not found: {method}"))],
        }
    }

    fn initialize(&self) -> Value {
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "agentInfo": {
                "name": "arsenal",
                "title": "Arsenal",
                "version": env!("CARGO_PKG_VERSION")
            },
            "agentCapabilities": {
                "loadSession": false,
                "promptCapabilities": {
                    "image": false,
                    "audio": false,
                    "embeddedContext": false
                },
                "mcpCapabilities": { "http": false, "sse": false },
                "sessionCapabilities": { "close": {}, "list": {} }
            },
            "authMethods": []
        })
    }

    fn new_session(&self, params: &Value) -> std::result::Result<Value, String> {
        let cwd = params
            .get("cwd")
            .and_then(Value::as_str)
            .ok_or_else(|| "`cwd` is required".to_string())?;
        if !PathBuf::from(cwd).is_absolute() {
            return Err("`cwd` must be an absolute path".into());
        }
        if let Some(servers) = params.get("mcpServers")
            && !servers.is_array()
        {
            return Err("`mcpServers` must be an array".into());
        }
        let session_id = {
            let mut next = self
                .next_session
                .lock()
                .map_err(|_| "internal error: session lock poisoned".to_string())?;
            let id = format!("arsenal-{}", *next);
            *next += 1;
            id
        };
        self.sessions
            .lock()
            .map_err(|_| "internal error: session lock poisoned".to_string())?
            .insert(session_id.clone(), cwd.to_string());
        Ok(json!({ "sessionId": session_id }))
    }

    fn close_session(&self, params: &Value) -> std::result::Result<Value, (i64, String)> {
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| (-32602, "`sessionId` is required".to_string()))?;
        let removed = self
            .sessions
            .lock()
            .map_err(|_| (-32603, "internal error: session lock poisoned".to_string()))?
            .remove(session_id);
        if removed.is_none() {
            return Err((-32002, format!("Session not found: {session_id}")));
        }
        self.cancel_active(session_id);
        if let Ok(mut active) = self.active.lock() {
            active.remove(session_id);
        }
        Ok(json!({}))
    }

    fn list_sessions(&self, params: &Value) -> std::result::Result<Value, (i64, String)> {
        let cwd_filter = params.get("cwd").and_then(Value::as_str);
        if let Some(cwd) = cwd_filter
            && !PathBuf::from(cwd).is_absolute()
        {
            return Err((-32602, "`cwd` must be an absolute path".to_string()));
        }
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| (-32603, "internal error: session lock poisoned".to_string()))?;
        let items: Vec<Value> = sessions
            .iter()
            .filter(|(_, cwd)| cwd_filter.is_none_or(|filter| filter == cwd.as_str()))
            .map(|(session_id, cwd)| json!({ "sessionId": session_id, "cwd": cwd }))
            .collect();
        Ok(json!({ "sessions": items }))
    }

    fn next_call_id(&self, prefix: &str) -> String {
        format!(
            "arsenal-{prefix}-{}",
            self.next_call.fetch_add(1, Ordering::SeqCst)
        )
    }

    fn cancel_active(&self, session_id: &str) {
        if let Ok(active) = self.active.lock()
            && let Some(flags) = active.get(session_id)
        {
            for flag in flags {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    fn add_active(&self, session_id: &str, flag: Arc<AtomicBool>) {
        if let Ok(mut active) = self.active.lock() {
            active.entry(session_id.to_string()).or_default().push(flag);
        }
    }

    fn remove_active(&self, session_id: &str, flag: &Arc<AtomicBool>) {
        if let Ok(mut active) = self.active.lock() {
            let empty = active.get_mut(session_id).is_some_and(|flags| {
                flags.retain(|candidate| !Arc::ptr_eq(candidate, flag));
                flags.is_empty()
            });
            if empty {
                active.remove(session_id);
            }
        }
    }

    /// Register a cancellation flag before a prompt worker is spawned so an
    /// immediate `session/cancel` cannot race the worker's startup.
    pub fn register_active(&self, session_id: &str) -> Option<Arc<AtomicBool>> {
        let known = self
            .sessions
            .lock()
            .map(|sessions| sessions.contains_key(session_id))
            .unwrap_or(false);
        if !known {
            return None;
        }
        let flag = Arc::new(AtomicBool::new(false));
        self.add_active(session_id, Arc::clone(&flag));
        Some(flag)
    }

    fn prompt(
        &self,
        id: Value,
        params: &Value,
        pre_registered: Option<Arc<AtomicBool>>,
    ) -> Vec<Value> {
        let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
            return vec![rpc_error(id, -32602, "`sessionId` is required".into())];
        };
        let known = self
            .sessions
            .lock()
            .map(|sessions| sessions.contains_key(session_id))
            .unwrap_or(false);
        if !known {
            if let Some(flag) = &pre_registered {
                self.remove_active(session_id, flag);
            }
            return vec![rpc_error(
                id,
                -32002,
                format!("Session not found: {session_id}"),
            )];
        }
        let cancel = match pre_registered {
            Some(flag) => flag,
            None => {
                let flag = Arc::new(AtomicBool::new(false));
                self.add_active(session_id, Arc::clone(&flag));
                flag
            }
        };
        let Some(prompt) = params.get("prompt").and_then(Value::as_array) else {
            self.remove_active(session_id, &cancel);
            return vec![rpc_error(id, -32602, "`prompt` must be an array".into())];
        };
        if prompt.is_empty() {
            self.remove_active(session_id, &cancel);
            return vec![rpc_error(id, -32602, "`prompt` must not be empty".into())];
        }
        let mut parts = Vec::new();
        for block in prompt {
            let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
            let text = match block_type {
                "text" => block
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                "resource_link" => block.get("uri").and_then(Value::as_str).map(str::to_string),
                _ => {
                    self.remove_active(session_id, &cancel);
                    return vec![rpc_error(
                        id,
                        -32602,
                        format!("Unsupported prompt content type: {block_type}"),
                    )];
                }
            };
            let Some(text) = text else {
                self.remove_active(session_id, &cancel);
                return vec![rpc_error(
                    id,
                    -32602,
                    format!("Prompt block `{block_type}` is missing its content"),
                )];
            };
            parts.push(text);
        }
        let input = parts.join("\n");
        let mut updates = Vec::new();
        let result = if cancel.load(Ordering::SeqCst) {
            Err("cancelled".to_string())
        } else {
            match protocol::parse_text(&input) {
                Ok((tool, arguments)) => {
                    let call_id = self.next_call_id("call");
                    updates.push(tool_call_event(session_id, &call_id, &tool, &arguments));
                    let result =
                        protocol::call_tool(&self.cfg, &self.config_path, &tool, arguments);
                    if !cancel.load(Ordering::SeqCst) {
                        updates.push(tool_call_result_event(session_id, &call_id, &result));
                    }
                    result
                }
                Err(error) => Err(error),
            }
        };
        let cancelled = cancel.load(Ordering::SeqCst);
        self.remove_active(session_id, &cancel);
        if cancelled {
            return vec![rpc_result(id, json!({ "stopReason": "cancelled" }))];
        }
        let text = match result {
            Ok(value) => protocol::format_result(&value),
            Err(error) => format!("error: {error}"),
        };
        updates.push(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "messageId": self.next_call_id("msg"),
                    "content": { "type": "text", "text": text }
                }
            }
        }));
        updates.push(rpc_result(id, json!({ "stopReason": "end_turn" })));
        updates
    }
}

fn tool_kind(tool: &str) -> &'static str {
    match tool {
        "list_assets" | "list_versions" | "list_duplicates" | "list_sources" | "suggest_skills" => {
            "search"
        }
        "read_asset" | "lint_asset" | "diff_version" | "server_health" => "read",
        "delete_asset" => "delete",
        "create_asset"
        | "write_asset"
        | "rename_asset"
        | "install_asset"
        | "import_asset"
        | "export_asset"
        | "sync_asset"
        | "restore_version"
        | "install_bundled_skill" => "edit",
        _ => "other",
    }
}

fn tool_call_event(session_id: &str, call_id: &str, tool: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": call_id,
                "title": format!("Arsenal {tool}"),
                "name": tool,
                "kind": tool_kind(tool),
                "status": "pending",
                "rawInput": arguments
            }
        }
    })
}

fn tool_call_result_event(
    session_id: &str,
    call_id: &str,
    result: &std::result::Result<Value, String>,
) -> Value {
    let (status, text) = match result {
        Ok(value) => ("completed", protocol::format_result(value)),
        Err(error) => ("failed", format!("error: {error}")),
    };
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": call_id,
                "status": status,
                "content": [{
                    "type": "content",
                    "content": { "type": "text", "text": text }
                }]
            }
        }
    })
}

fn try_reserve(counter: &AtomicUsize, limit: usize) -> bool {
    let current = counter.fetch_add(1, Ordering::SeqCst);
    if current >= limit {
        counter.fetch_sub(1, Ordering::SeqCst);
        false
    } else {
        true
    }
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

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

fn write_shared(writer: &SharedWriter, message: &Value) -> Result<()> {
    let mut out = writer
        .lock()
        .map_err(|_| anyhow::anyhow!("stdout lock poisoned"))?;
    write_message(&mut **out, message)
}

pub fn serve(cfg: Config, config_path: PathBuf) -> Result<()> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let writer: SharedWriter = Arc::new(Mutex::new(Box::new(io::stdout())));
    let server = Server::new(cfg, config_path);
    let active_prompts = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    loop {
        let line = match read_line_limited(&mut reader, MAX_MESSAGE_BYTES)? {
            InputLine::Eof => break,
            InputLine::TooLarge => {
                write_shared(
                    &writer,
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
        let Ok(line) = String::from_utf8(line) else {
            write_shared(
                &writer,
                &rpc_error(Value::Null, -32700, "Parse error: invalid UTF-8".into()),
            )?;
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(error) => {
                write_shared(
                    &writer,
                    &rpc_error(Value::Null, -32700, format!("Parse error: {error}")),
                )?;
                continue;
            }
        };
        let is_prompt = request.get("method").and_then(Value::as_str) == Some("session/prompt")
            && request.get("id").is_some();
        if is_prompt {
            if !try_reserve(&active_prompts, MAX_PROMPT_WORKERS) {
                write_shared(
                    &writer,
                    &rpc_error(
                        request.get("id").cloned().unwrap_or(Value::Null),
                        -32000,
                        "too many concurrent prompts".into(),
                    ),
                )?;
                continue;
            }
            let cancel = request
                .pointer("/params/sessionId")
                .and_then(Value::as_str)
                .and_then(|session_id| server.register_active(session_id));
            let worker = server.clone();
            let writer = Arc::clone(&writer);
            let active_prompts = Arc::clone(&active_prompts);
            let request = request.clone();
            handles.push(thread::spawn(move || {
                let started = Instant::now();
                let messages = worker.handle_with_cancel(&request, cancel);
                let status = if messages
                    .iter()
                    .any(|message| message.get("error").is_some())
                {
                    "error"
                } else {
                    "ok"
                };
                protocol::log_request("acp", "session/prompt", status, started.elapsed());
                for message in messages {
                    let _ = write_shared(&writer, &message);
                }
                active_prompts.fetch_sub(1, Ordering::SeqCst);
            }));
            continue;
        }
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let started = Instant::now();
        let messages = server.handle(&request);
        let status = if messages
            .iter()
            .any(|message| message.get("error").is_some())
        {
            "error"
        } else {
            "ok"
        };
        protocol::log_request("acp", &method, status, started.elapsed());
        for message in messages {
            write_shared(&writer, &message)?;
        }
    }
    for handle in handles {
        let _ = handle.join();
    }
    Ok(())
}

fn write_message(writer: &mut (impl Write + ?Sized), message: &Value) -> Result<()> {
    writeln!(writer, "{}", serde_json::to_string(message)?)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        Server::new(Config::default(), PathBuf::from("/tmp/config.toml"))
    }

    #[test]
    fn initialize_negotiates_protocol_one() {
        let server = server();
        let responses = server.handle(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": 1 }
        }));
        assert_eq!(responses[0]["result"]["protocolVersion"], json!(1));
        assert_eq!(
            responses[0]["result"]["agentInfo"]["name"],
            json!("arsenal")
        );
        assert_eq!(
            responses[0]["result"]["agentCapabilities"]["sessionCapabilities"]["close"],
            json!({})
        );
    }

    #[test]
    fn session_new_requires_absolute_cwd() {
        let server = server();
        let relative = server.handle(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": { "cwd": "relative", "mcpServers": [] }
        }));
        assert_eq!(relative[0]["error"]["code"], json!(-32602));
        let absolute = server.handle(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/new",
            "params": { "cwd": "/tmp", "mcpServers": [] }
        }));
        assert_eq!(absolute[0]["result"]["sessionId"], json!("arsenal-1"));
    }

    #[test]
    fn prompt_unknown_session_is_resource_not_found() {
        let server = server();
        let responses = server.handle(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": { "sessionId": "missing", "prompt": [{ "type": "text", "text": "hi" }] }
        }));
        assert_eq!(responses[0]["error"]["code"], json!(-32002));
    }

    #[test]
    fn cancel_sets_the_active_prompt_flag() {
        let server = server();
        let created = server.handle(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "session/new",
            "params": { "cwd": "/tmp", "mcpServers": [] }
        }));
        let session_id = created[0]["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let flag = Arc::new(AtomicBool::new(false));
        server
            .active
            .lock()
            .unwrap()
            .insert(session_id.clone(), vec![Arc::clone(&flag)]);
        let responses = server.handle(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id }
        }));
        assert!(responses.is_empty());
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn cancel_and_close_signal_all_active_prompt_flags() {
        let server = server();
        let created = server.handle(&json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "session/new",
            "params": { "cwd": "/tmp", "mcpServers": [] }
        }));
        let session_id = created[0]["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let first = server.register_active(&session_id).unwrap();
        let second = server.register_active(&session_id).unwrap();
        server.cancel_active(&session_id);
        assert!(first.load(Ordering::SeqCst));
        assert!(second.load(Ordering::SeqCst));
        server
            .close_session(&json!({ "sessionId": session_id }))
            .unwrap();
    }

    #[test]
    fn prompt_worker_slots_are_bounded() {
        let counter = AtomicUsize::new(0);
        assert!(try_reserve(&counter, 2));
        assert!(try_reserve(&counter, 2));
        assert!(!try_reserve(&counter, 2));
        assert_eq!(counter.load(Ordering::SeqCst), 2);
        counter.fetch_sub(1, Ordering::SeqCst);
        assert!(try_reserve(&counter, 2));
    }

    #[test]
    fn pre_registered_cancelled_prompt_returns_cancelled_without_running() {
        let server = server();
        let created = server.handle(&json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "session/new",
            "params": { "cwd": "/tmp", "mcpServers": [] }
        }));
        let session_id = created[0]["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let flag = server.register_active(&session_id).unwrap();
        flag.store(true, Ordering::SeqCst);
        let responses = server.handle_with_cancel(
            &json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "session/prompt",
                "params": {
                    "sessionId": session_id,
                    "prompt": [{ "type": "text", "text": "list_assets" }]
                }
            }),
            Some(flag),
        );
        assert_eq!(
            responses[0]["result"]["stopReason"],
            json!("cancelled"),
            "{responses:?}"
        );
    }
}
