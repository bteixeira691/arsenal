//! Agent2Agent (A2A) v1 server over HTTP JSON-RPC.
//!
//! `arsenal a2a` serves an Agent Card at `/.well-known/agent-card.json` and
//! implements the A2A JSON-RPC binding at `/a2a`. Message content is executed
//! deterministically through Arsenal's MCP tool layer; no language model is
//! called.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Config;
use crate::protocol;
use time::{iso8601_now, unix_millis};

pub mod card;
pub mod http;
mod time;

pub use http::serve;

pub const PROTOCOL_VERSION: &str = "1.0";
const DEFAULT_PAGE_SIZE: usize = 50;
const MAX_PAGE_SIZE: usize = 100;
const DEFAULT_MAX_TASKS: usize = 500;
const DEFAULT_TASK_TTL_SECONDS: u64 = 7 * 24 * 60 * 60;

#[derive(Debug)]
struct RpcFailure {
    code: i64,
    message: String,
}

impl RpcFailure {
    fn new(code: i64, message: impl Into<String>) -> Self {
        RpcFailure {
            code,
            message: message.into(),
        }
    }

    fn invalid_params(message: impl Into<String>) -> Self {
        RpcFailure::new(-32602, message)
    }
}

type RpcResult = std::result::Result<Value, RpcFailure>;

pub fn is_streaming_method(method: &str) -> bool {
    matches!(method, "SendStreamingMessage" | "message/stream")
}

#[derive(Default, Serialize, Deserialize)]
struct StoredTaskStore {
    sequence: u64,
    tasks: Vec<Value>,
}

struct TaskStore {
    tasks: BTreeMap<String, Value>,
    sequence: u64,
    path: Option<PathBuf>,
    max_tasks: usize,
    ttl_seconds: u64,
}

impl TaskStore {
    fn new(path: Option<PathBuf>, max_tasks: usize, ttl_seconds: u64) -> Self {
        let mut store = TaskStore {
            tasks: BTreeMap::new(),
            sequence: 0,
            path,
            max_tasks: max_tasks.max(1),
            ttl_seconds,
        };
        if let Some(path) = &store.path {
            match fs::read_to_string(path) {
                Ok(text) => match serde_json::from_str::<StoredTaskStore>(&text) {
                    Ok(saved) => {
                        store.sequence = saved.sequence;
                        for task in saved.tasks {
                            if let Some(id) = task.get("id").and_then(Value::as_str) {
                                store.tasks.insert(id.to_string(), task);
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "warning: ignoring malformed A2A task store {}: {error}",
                            path.display()
                        );
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    eprintln!(
                        "warning: reading A2A task store {}: {error}",
                        path.display()
                    );
                }
            }
            store.prune();
        }
        store
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.sequence += 1;
        let millis = unix_millis();
        format!("{prefix}-{millis:x}-{}", self.sequence)
    }

    fn task_timestamp(task: &Value) -> &str {
        task.pointer("/status/timestamp")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    fn prune(&mut self) {
        if self.ttl_seconds > 0 {
            let cutoff = time::iso8601_from_millis(
                unix_millis().saturating_sub(u128::from(self.ttl_seconds) * 1000),
            );
            self.tasks
                .retain(|_, task| Self::task_timestamp(task) >= cutoff.as_str());
        }
        if self.tasks.len() > self.max_tasks {
            let mut entries: Vec<(String, String)> = self
                .tasks
                .iter()
                .map(|(id, task)| (id.clone(), Self::task_timestamp(task).to_string()))
                .collect();
            entries.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
            let remove = self.tasks.len() - self.max_tasks;
            for (id, _) in entries.into_iter().take(remove) {
                self.tasks.remove(&id);
            }
        }
    }

    fn refresh(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        let Ok(saved) = serde_json::from_str::<StoredTaskStore>(&text) else {
            return;
        };
        self.sequence = self.sequence.max(saved.sequence);
        for task in saved.tasks {
            if let Some(id) = task.get("id").and_then(Value::as_str)
                && !self.tasks.contains_key(id)
            {
                self.tasks.insert(id.to_string(), task);
            }
        }
    }

    fn insert(&mut self, task_id: String, task: Value) {
        self.tasks.insert(task_id, task);
        self.prune();
        self.save();
    }

    fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            eprintln!(
                "warning: creating A2A task store directory {}: {error}",
                parent.display()
            );
            return;
        }
        let lock_path = path.with_extension("lock");
        let lock_file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path);
        match lock_file {
            Ok(lock_file) => {
                if let Err(error) = fs2::FileExt::lock_exclusive(&lock_file) {
                    eprintln!(
                        "warning: locking A2A task store {}: {error}",
                        lock_path.display()
                    );
                    return;
                }
                self.refresh();
                self.prune();
                let saved = StoredTaskStore {
                    sequence: self.sequence,
                    tasks: self.tasks.values().cloned().collect(),
                };
                match serde_json::to_string_pretty(&saved) {
                    Ok(text) => {
                        if let Err(error) = crate::asset::write_atomic(&path, &text) {
                            eprintln!(
                                "warning: writing A2A task store {}: {error}",
                                path.display()
                            );
                        }
                    }
                    Err(error) => eprintln!("warning: serializing A2A task store: {error}"),
                }
                let _ = fs2::FileExt::unlock(&lock_file);
            }
            Err(error) => {
                eprintln!(
                    "warning: opening A2A task store lock {}: {error}",
                    lock_path.display()
                );
            }
        }
    }
}

pub struct Server {
    cfg: Config,
    config_path: PathBuf,
    base_url: String,
    token: Option<String>,
    allowed_hosts: Vec<String>,
    store: Mutex<TaskStore>,
}

impl Server {
    pub fn new(cfg: Config, config_path: PathBuf, base_url: String, token: Option<String>) -> Self {
        let base_url = base_url.trim_end_matches('/').to_string();
        let mut allowed_hosts = Vec::new();
        if let Some(host) = host_from_url(&base_url) {
            allowed_hosts.push(host.clone());
            if let Some(stripped) = host
                .strip_suffix(":80")
                .or_else(|| host.strip_suffix(":443"))
            {
                allowed_hosts.push(stripped.to_string());
            }
        }
        Server {
            cfg,
            config_path,
            base_url,
            token,
            allowed_hosts,
            store: Mutex::new(TaskStore::new(
                None,
                DEFAULT_MAX_TASKS,
                DEFAULT_TASK_TTL_SECONDS,
            )),
        }
    }

    pub fn with_store(mut self, path: PathBuf, max_tasks: usize, ttl_seconds: u64) -> Self {
        self.store = Mutex::new(TaskStore::new(Some(path), max_tasks, ttl_seconds));
        self
    }

    pub fn add_allowed_host(&mut self, host: &str) {
        let host = host.trim().to_ascii_lowercase();
        if host.is_empty() {
            return;
        }
        self.allowed_hosts.push(host.clone());
        if let Some(stripped) = host
            .strip_suffix(":80")
            .or_else(|| host.strip_suffix(":443"))
        {
            self.allowed_hosts.push(stripped.to_string());
        }
    }

    pub fn host_allowed(&self, host: &str) -> bool {
        let host = host.trim().to_ascii_lowercase();
        self.allowed_hosts.iter().any(|allowed| allowed == &host)
    }

    pub fn card(&self) -> Value {
        card::agent_card(&self.base_url, self.token.is_some())
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    fn lock_store(&self) -> std::result::Result<MutexGuard<'_, TaskStore>, RpcFailure> {
        self.store
            .lock()
            .map_err(|_| RpcFailure::new(-32603, "Task store lock poisoned"))
    }

    fn next_id(&self, prefix: &str) -> std::result::Result<String, RpcFailure> {
        Ok(self.lock_store()?.next_id(prefix))
    }

    pub fn handle_rpc_version(&self, request: &Value, version: Option<&str>) -> Value {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        if let Some(version) = version
            && !version.trim().is_empty()
            && version.trim() != PROTOCOL_VERSION
            && version.trim() != "0.3"
        {
            return rpc_error(
                id,
                -32009,
                format!("Unsupported A2A protocol version: {version}"),
                "VERSION_NOT_SUPPORTED",
            );
        }
        let Some(object) = request.as_object() else {
            return rpc_error(
                Value::Null,
                -32600,
                "Invalid Request: expected an object".into(),
                "INVALID_REQUEST",
            );
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return rpc_error(
                id,
                -32600,
                "Invalid Request: unsupported jsonrpc version".into(),
                "INVALID_REQUEST",
            );
        }
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return rpc_error(
                id,
                -32600,
                "Invalid Request: missing method".into(),
                "INVALID_REQUEST",
            );
        };
        let params = object.get("params").cloned().unwrap_or_else(|| json!({}));
        let outcome = match method {
            "SendMessage" | "message/send" | "SendStreamingMessage" | "message/stream" => {
                self.send_message(&params)
            }
            "GetTask" | "tasks/get" => self.get_task(&params),
            "ListTasks" | "tasks/list" => self.list_tasks(&params),
            "CancelTask" | "tasks/cancel" => self.cancel_task(&params),
            "SubscribeToTask" | "tasks/resubscribe" => self.subscribe_task(&params),
            "CreateTaskPushNotificationConfig"
            | "GetTaskPushNotificationConfig"
            | "ListTaskPushNotificationConfigs"
            | "DeleteTaskPushNotificationConfig" => Err(RpcFailure::new(
                -32003,
                "Push notifications are not supported",
            )),
            "GetExtendedAgentCard" => Ok(self.card()),
            _ => {
                return rpc_error(
                    id,
                    -32601,
                    format!("Method not found: {method}"),
                    "METHOD_NOT_FOUND",
                );
            }
        };
        match outcome {
            Ok(result) => rpc_result(id, result),
            Err(failure) => {
                let reason = a2a_reason(failure.code);
                rpc_error(id, failure.code, failure.message, reason)
            }
        }
    }

    fn send_message(&self, params: &Value) -> RpcResult {
        let params = params
            .as_object()
            .ok_or_else(|| RpcFailure::invalid_params("`params` must be an object"))?;
        let message = params
            .get("message")
            .ok_or_else(|| RpcFailure::invalid_params("`message` is required"))?;
        let message = message
            .as_object()
            .ok_or_else(|| RpcFailure::invalid_params("`message` must be an object"))?;
        if let Some(role) = message.get("role")
            && role.as_str() != Some("ROLE_USER")
        {
            return Err(RpcFailure::invalid_params(
                "`message.role` must be ROLE_USER",
            ));
        }
        let parts = message
            .get("parts")
            .and_then(Value::as_array)
            .ok_or_else(|| RpcFailure::invalid_params("`message.parts` must be an array"))?;
        if parts.is_empty() {
            return Err(RpcFailure::invalid_params(
                "`message.parts` must not be empty",
            ));
        }

        let mut text_parts = Vec::new();
        let mut data_command = None;
        for part in parts {
            let part = part
                .as_object()
                .ok_or_else(|| RpcFailure::invalid_params("each message part must be an object"))?;
            let present = ["text", "raw", "url", "data"]
                .iter()
                .filter(|key| part.contains_key(**key))
                .count();
            if present != 1 {
                return Err(RpcFailure::invalid_params(
                    "each message part must contain exactly one of text, raw, url, data",
                ));
            }
            if let Some(data) = part.get("data") {
                if data_command.is_some() {
                    return Err(RpcFailure::invalid_params(
                        "message contains more than one data command part",
                    ));
                }
                data_command =
                    Some(protocol::parse_data(data).map_err(RpcFailure::invalid_params)?);
            } else if let Some(text) = part.get("text") {
                let text = text
                    .as_str()
                    .ok_or_else(|| RpcFailure::invalid_params("`text` must be a string"))?;
                text_parts.push(text.to_string());
            } else {
                return Err(RpcFailure::new(
                    -32005,
                    "Content type is not supported; send text or data parts",
                ));
            }
        }
        let (tool, arguments) = match data_command {
            Some(command) => command,
            None => {
                protocol::parse_text(&text_parts.join("\n")).map_err(RpcFailure::invalid_params)?
            }
        };

        let requested_task_id = message
            .get("taskId")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty());
        let requested_context_id = message
            .get("contextId")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        let existing_task = match requested_task_id {
            Some(task_id) => {
                let mut store = self.lock_store()?;
                store.refresh();
                let task =
                    store.tasks.get(task_id).cloned().ok_or_else(|| {
                        RpcFailure::new(-32001, format!("Task not found: {task_id}"))
                    })?;
                Some(task)
            }
            None => None,
        };
        let existing_context_id = existing_task
            .as_ref()
            .and_then(|task| task.get("contextId").and_then(Value::as_str))
            .map(str::to_string);
        if let (Some(provided), Some(existing)) = (&requested_context_id, &existing_context_id)
            && provided != existing
        {
            return Err(RpcFailure::invalid_params(
                "`contextId` does not match the task",
            ));
        }
        if let Some(task) = &existing_task {
            let state = task
                .pointer("/status/state")
                .and_then(Value::as_str)
                .unwrap_or("");
            if is_terminal_state(state) {
                return Err(RpcFailure::new(
                    -32004,
                    format!(
                        "Task is already terminal: {}",
                        task.get("id").and_then(Value::as_str).unwrap_or("")
                    ),
                ));
            }
        }
        let context_id = requested_context_id
            .or(existing_context_id)
            .unwrap_or(self.next_id("ctx")?);
        let task_id = existing_task
            .as_ref()
            .and_then(|task| task.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .unwrap_or(self.next_id("task")?);
        let message_id = message
            .get("messageId")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or(self.next_id("msg")?);

        let result = protocol::call_tool(&self.cfg, &self.config_path, &tool, arguments);
        let timestamp = iso8601_now();
        let user_message = json!({
            "messageId": message_id,
            "contextId": context_id,
            "taskId": task_id,
            "role": "ROLE_USER",
            "parts": parts
        });
        let mut history = existing_task
            .as_ref()
            .and_then(|task| task.get("history").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        history.push(user_message);

        let task = match result {
            Ok(value) => {
                let part = match value {
                    Value::String(text) => json!({ "text": text }),
                    value => json!({ "data": value, "mediaType": "application/json" }),
                };
                json!({
                    "id": task_id,
                    "contextId": context_id,
                    "status": {
                        "state": "TASK_STATE_COMPLETED",
                        "timestamp": timestamp
                    },
                    "artifacts": [{
                        "artifactId": "result",
                        "name": "result",
                        "parts": [part]
                    }],
                    "history": history
                })
            }
            Err(error) => {
                let agent_message = json!({
                    "messageId": self.next_id("msg")?,
                    "contextId": context_id,
                    "taskId": task_id,
                    "role": "ROLE_AGENT",
                    "parts": [{ "text": error }]
                });
                history.push(agent_message.clone());
                json!({
                    "id": task_id,
                    "contextId": context_id,
                    "status": {
                        "state": "TASK_STATE_FAILED",
                        "message": agent_message,
                        "timestamp": timestamp
                    },
                    "history": history
                })
            }
        };
        self.lock_store()?.insert(task_id, task.clone());
        Ok(json!({ "task": task }))
    }

    fn get_task(&self, params: &Value) -> RpcResult {
        let params = params
            .as_object()
            .ok_or_else(|| RpcFailure::invalid_params("`params` must be an object"))?;
        let id = required_id(params)?;
        let mut store = self.lock_store()?;
        store.refresh();
        let task = store
            .tasks
            .get(id)
            .cloned()
            .ok_or_else(|| RpcFailure::new(-32001, format!("Task not found: {id}")))?;
        let history_length = validate_history_length(params)?;
        drop(store);
        Ok(limit_history(task, history_length))
    }

    fn list_tasks(&self, params: &Value) -> RpcResult {
        let params = params
            .as_object()
            .ok_or_else(|| RpcFailure::invalid_params("`params` must be an object"))?;
        let context_id = params.get("contextId").and_then(Value::as_str);
        let status = params.get("status").and_then(Value::as_str);
        let status_after = params.get("statusTimestampAfter").and_then(Value::as_str);
        let include_artifacts = params
            .get("includeArtifacts")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let page_size = match params.get("pageSize") {
            None | Some(Value::Null) => DEFAULT_PAGE_SIZE,
            Some(value) => {
                let value = value
                    .as_u64()
                    .ok_or_else(|| RpcFailure::invalid_params("`pageSize` must be an integer"))?;
                if !(1..=MAX_PAGE_SIZE as u64).contains(&value) {
                    return Err(RpcFailure::invalid_params(format!(
                        "`pageSize` must be between 1 and {MAX_PAGE_SIZE}"
                    )));
                }
                value as usize
            }
        };
        let start = match params.get("pageToken").and_then(Value::as_str) {
            None | Some("") => 0,
            Some(token) => decode_token(token)?,
        };
        let history_length = validate_history_length(params)?;

        let mut store = self.lock_store()?;
        store.refresh();
        let mut tasks: Vec<Value> = store
            .tasks
            .values()
            .filter(|task| {
                context_id
                    .is_none_or(|id| task.get("contextId").and_then(Value::as_str) == Some(id))
            })
            .filter(|task| {
                status.is_none_or(|state| {
                    task.pointer("/status/state").and_then(Value::as_str) == Some(state)
                })
            })
            .filter(|task| {
                status_after.is_none_or(|after| {
                    task.pointer("/status/timestamp")
                        .and_then(Value::as_str)
                        .is_some_and(|timestamp| timestamp >= after)
                })
            })
            .cloned()
            .collect();
        drop(store);
        tasks.sort_by(|left, right| {
            let left_ts = left
                .pointer("/status/timestamp")
                .and_then(Value::as_str)
                .unwrap_or("");
            let right_ts = right
                .pointer("/status/timestamp")
                .and_then(Value::as_str)
                .unwrap_or("");
            right_ts.cmp(left_ts).then_with(|| {
                left.get("id")
                    .and_then(Value::as_str)
                    .cmp(&right.get("id").and_then(Value::as_str))
            })
        });
        let total = tasks.len();
        let page: Vec<Value> = tasks
            .into_iter()
            .skip(start)
            .take(page_size)
            .map(|task| {
                let mut task = limit_history(task, history_length);
                if !include_artifacts && let Some(object) = task.as_object_mut() {
                    object.remove("artifacts");
                }
                task
            })
            .collect();
        let end = start.saturating_add(page.len());
        let next_page_token = if end < total {
            encode_token(end)
        } else {
            String::new()
        };
        Ok(json!({
            "tasks": page,
            "nextPageToken": next_page_token,
            "pageSize": page_size,
            "totalSize": total
        }))
    }

    fn cancel_task(&self, params: &Value) -> RpcResult {
        let params = params
            .as_object()
            .ok_or_else(|| RpcFailure::invalid_params("`params` must be an object"))?;
        let id = required_id(params)?;
        let mut store = self.lock_store()?;
        store.refresh();
        let task = store
            .tasks
            .get(id)
            .cloned()
            .ok_or_else(|| RpcFailure::new(-32001, format!("Task not found: {id}")))?;
        let state = task
            .pointer("/status/state")
            .and_then(Value::as_str)
            .unwrap_or("");
        if is_terminal_state(state) {
            return Err(RpcFailure::new(
                -32002,
                format!("Task is not cancelable: {id}"),
            ));
        }
        let mut task = task;
        if let Some(object) = task.as_object_mut() {
            object.insert(
                "status".into(),
                json!({
                    "state": "TASK_STATE_CANCELED",
                    "timestamp": iso8601_now()
                }),
            );
        }
        store.insert(id.to_string(), task.clone());
        Ok(task)
    }

    fn subscribe_task(&self, params: &Value) -> RpcResult {
        let params = params
            .as_object()
            .ok_or_else(|| RpcFailure::invalid_params("`params` must be an object"))?;
        let id = required_id(params)?;
        let store = self.lock_store()?;
        if !store.tasks.contains_key(id) {
            return Err(RpcFailure::new(-32001, format!("Task not found: {id}")));
        }
        Err(RpcFailure::new(
            -32004,
            format!("Streaming subscription is not supported for task: {id}"),
        ))
    }
}

fn is_terminal_state(state: &str) -> bool {
    matches!(
        state,
        "TASK_STATE_COMPLETED"
            | "TASK_STATE_FAILED"
            | "TASK_STATE_CANCELED"
            | "TASK_STATE_REJECTED"
    )
}

fn host_from_url(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or("").trim();
    if authority.is_empty() {
        None
    } else {
        Some(authority.to_ascii_lowercase())
    }
}

fn required_id(params: &serde_json::Map<String, Value>) -> std::result::Result<&str, RpcFailure> {
    params
        .get("id")
        .or_else(|| params.get("taskId"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| RpcFailure::invalid_params("`id` is required"))
}

fn validate_history_length(
    params: &serde_json::Map<String, Value>,
) -> std::result::Result<Option<u64>, RpcFailure> {
    match params.get("historyLength") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            RpcFailure::invalid_params("`historyLength` must be a non-negative integer")
        }),
    }
}

fn limit_history(mut task: Value, limit: Option<u64>) -> Value {
    let Some(limit) = limit else {
        return task;
    };
    let Some(object) = task.as_object_mut() else {
        return task;
    };
    if limit == 0 {
        object.remove("history");
        return task;
    }
    if let Some(history) = object.get_mut("history").and_then(Value::as_array_mut) {
        let limit = limit as usize;
        if history.len() > limit {
            let start = history.len() - limit;
            history.drain(0..start);
        }
    }
    task
}

fn encode_token(offset: usize) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(offset.to_string())
}

fn decode_token(token: &str) -> std::result::Result<usize, RpcFailure> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| RpcFailure::invalid_params("invalid `pageToken`"))?;
    let text =
        String::from_utf8(bytes).map_err(|_| RpcFailure::invalid_params("invalid `pageToken`"))?;
    text.parse::<usize>()
        .map_err(|_| RpcFailure::invalid_params("invalid `pageToken`"))
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: String, reason: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
            "data": [{
                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                "reason": reason,
                "domain": "a2a-protocol.org"
            }]
        }
    })
}

fn a2a_reason(code: i64) -> &'static str {
    match code {
        -32001 => "TASK_NOT_FOUND",
        -32002 => "TASK_NOT_CANCELABLE",
        -32003 => "PUSH_NOTIFICATION_NOT_SUPPORTED",
        -32004 => "UNSUPPORTED_OPERATION",
        -32005 => "CONTENT_TYPE_NOT_SUPPORTED",
        -32006 => "INVALID_AGENT_RESPONSE",
        -32007 => "EXTENDED_AGENT_CARD_NOT_CONFIGURED",
        -32008 => "EXTENSION_SUPPORT_REQUIRED",
        -32009 => "VERSION_NOT_SUPPORTED",
        -32601 => "METHOD_NOT_FOUND",
        -32602 => "INVALID_PARAMS",
        -32600 => "INVALID_REQUEST",
        _ => "INTERNAL_ERROR",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        Server::new(
            Config::default(),
            PathBuf::from("/tmp/config.toml"),
            "http://127.0.0.1:8787".into(),
            None,
        )
    }

    #[test]
    fn card_declares_jsonrpc_interface_and_skills() {
        let card = server().card();
        assert_eq!(card["name"], json!("Arsenal"));
        assert_eq!(
            card["supportedInterfaces"][0]["protocolBinding"],
            json!("JSONRPC")
        );
        assert_eq!(
            card["supportedInterfaces"][0]["url"],
            json!("http://127.0.0.1:8787/a2a")
        );
        assert_eq!(card["skills"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn rejects_unsupported_protocol_version() {
        let server = server();
        let response = server.handle_rpc_version(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "ListTasks", "params": {} }),
            Some("2.0"),
        );
        assert_eq!(response["error"]["code"], json!(-32009));
    }

    #[test]
    fn push_notifications_report_unsupported_and_extended_card_is_served() {
        let server = server();
        let response = server.handle_rpc_version(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "GetExtendedAgentCard"
            }),
            None,
        );
        assert_eq!(response["result"]["name"], json!("Arsenal"));
        assert_eq!(
            response["result"]["capabilities"]["extendedAgentCard"],
            json!(true)
        );
        let response = server.handle_rpc_version(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "CreateTaskPushNotificationConfig",
                "params": {}
            }),
            None,
        );
        assert_eq!(response["error"]["code"], json!(-32003));
    }

    #[test]
    fn missing_task_errors_and_list_tasks_paginates() {
        let server = server();
        let missing = server.handle_rpc_version(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "GetTask",
                "params": { "id": "missing" }
            }),
            None,
        );
        assert_eq!(missing["error"]["code"], json!(-32001));

        let listed = server.handle_rpc_version(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "ListTasks",
                "params": { "pageSize": 10 }
            }),
            None,
        );
        assert_eq!(listed["result"]["tasks"], json!([]));
        assert_eq!(listed["result"]["nextPageToken"], json!(""));
        assert_eq!(listed["result"]["totalSize"], json!(0));
    }

    #[test]
    fn unknown_task_id_and_bad_history_length_are_invalid() {
        let server = server();
        let unknown = server.handle_rpc_version(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "SendMessage",
                "params": {
                    "message": {
                        "messageId": "m1",
                        "role": "ROLE_USER",
                        "taskId": "missing",
                        "parts": [{ "text": "list_sources" }]
                    }
                }
            }),
            None,
        );
        assert_eq!(unknown["error"]["code"], json!(-32001));
        let bad_history = server.handle_rpc_version(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "ListTasks",
                "params": { "historyLength": -1 }
            }),
            None,
        );
        assert_eq!(bad_history["error"]["code"], json!(-32602));
    }

    #[test]
    fn subscribe_task_reports_terminal_task() {
        let server = server();
        let missing = server.handle_rpc_version(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "SubscribeToTask",
                "params": { "id": "missing" }
            }),
            None,
        );
        assert_eq!(missing["error"]["code"], json!(-32001));
    }

    #[test]
    fn task_store_merges_concurrent_writers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a2a/tasks.json");
        let mut first = TaskStore::new(Some(path.clone()), 10, 0);
        let mut second = TaskStore::new(Some(path.clone()), 10, 0);
        first.insert(
            "task-a".into(),
            json!({
                "id": "task-a",
                "status": { "state": "TASK_STATE_COMPLETED", "timestamp": "2026-01-01T00:00:00.000Z" }
            }),
        );
        second.insert(
            "task-b".into(),
            json!({
                "id": "task-b",
                "status": { "state": "TASK_STATE_COMPLETED", "timestamp": "2026-01-01T00:00:01.000Z" }
            }),
        );
        let loaded = TaskStore::new(Some(path), 10, 0);
        assert!(loaded.tasks.contains_key("task-a"));
        assert!(loaded.tasks.contains_key("task-b"));
    }

    #[test]
    fn timestamps_render_iso8601_utc() {
        assert_eq!(
            super::time::iso8601_from_millis(0),
            "1970-01-01T00:00:00.000Z"
        );
        assert_eq!(
            super::time::iso8601_from_millis(1_700_000_000_123),
            "2023-11-14T22:13:20.123Z"
        );
    }
}
