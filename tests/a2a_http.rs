//! End-to-end tests for the `arsenal a2a` HTTP JSON-RPC server against real
//! asset files.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

struct A2a {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
}

impl A2a {
    fn start(config: &Path, skills: &Path) -> Self {
        Self::start_with(config, skills, &[])
    }

    fn start_with(config: &Path, skills: &Path, extra: &[&str]) -> Self {
        let home = config.parent().expect("config parent");
        let mut command = Command::new(env!("CARGO_BIN_EXE_arsenal"));
        command
            .arg("--config")
            .arg(config)
            .arg("--root")
            .arg(format!("skill={}", skills.display()))
            .args(["a2a", "--listen", "127.0.0.1:0"]);
        if !extra.contains(&"--token") {
            command.args(["--token", "test-token"]);
        }
        command
            .args(extra)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env_remove("ARSENAL_A2A_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn arsenal a2a");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        A2a { child, stdout }
    }

    fn address(&mut self) -> String {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read listen line");
        let url = line
            .split_whitespace()
            .find(|part| part.starts_with("http://"))
            .unwrap_or_else(|| panic!("missing listen URL in {line:?}"));
        url.trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string()
    }

    fn close(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn http(address: &str, request: &str) -> (String, String) {
    let mut stream = TcpStream::connect(address).expect("connect A2A server");
    stream.write_all(request.as_bytes()).expect("write request");
    stream.flush().expect("flush request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    let (headers, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {response:?}"));
    (headers.to_string(), body.to_string())
}

fn header_map(headers: &str) -> BTreeMap<String, String> {
    headers
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect()
}

fn post_rpc(address: &str, payload: &Value, extra_headers: &[(&str, &str)]) -> (String, Value) {
    let body = serde_json::to_string(payload).unwrap();
    let mut request = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if !extra_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("authorization"))
    {
        request.push_str("Authorization: Bearer test-token\r\n");
    }
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    let (headers, body) = http(address, &request);
    let response: Value = serde_json::from_str(&body)
        .unwrap_or_else(|error| panic!("bad RPC body after {headers}:\n{body}\n{error}"));
    (headers, response)
}

fn send_text(address: &str, id: u64, text: &str) -> Value {
    let (headers, response) = post_rpc(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": format!("m-{id}"),
                    "role": "ROLE_USER",
                    "parts": [{ "text": text }]
                }
            }
        }),
        &[],
    );
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    response
}

fn write_skill(root: &Path, name: &str, description: &str) {
    let directory = root.join(name);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: {description}\ntags: [deploy, ops]\n---\n\n# {name}\n\nUse this skill for {description}.\n"
        ),
    )
    .unwrap();
}

#[test]
fn a2a_http_card_and_rpc_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    write_skill(&skills, "deploy", "Deploy services safely");
    let mut server = A2a::start(&directory.path().join("config.toml"), &skills);
    let address = server.address();

    let (headers, body) = http(
        &address,
        &format!(
            "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    let card_headers = header_map(&headers);
    let etag = card_headers.get("etag").expect("ETag header").clone();
    let card: Value = serde_json::from_str(&body).expect("agent card JSON");
    assert_eq!(card["name"], json!("Arsenal"));
    assert_eq!(
        card["supportedInterfaces"][0]["protocolBinding"],
        json!("JSONRPC")
    );
    assert_eq!(
        card["supportedInterfaces"][0]["url"],
        json!(format!("http://{address}/a2a"))
    );
    let (headers, _) = http(
        &address,
        &format!(
            "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {address}\r\nIf-None-Match: {etag}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        headers.starts_with("HTTP/1.1 304 Not Modified"),
        "{headers}"
    );

    let (_, created) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "m-create",
                    "role": "ROLE_USER",
                    "parts": [{
                        "data": {
                            "tool": "create_asset",
                            "arguments": {
                                "kind": "skill",
                                "name": "release-notes",
                                "description": "Write release notes for a release"
                            }
                        }
                    }]
                }
            }
        }),
        &[],
    );
    let created_task = &created["result"]["task"];
    assert_eq!(
        created_task["status"]["state"],
        json!("TASK_STATE_COMPLETED"),
        "{created}"
    );
    let release_path = skills.join("release-notes/SKILL.md");
    assert!(release_path.is_file(), "{created}");
    assert_eq!(
        created_task["artifacts"][0]["parts"][0]["data"]["created"],
        json!(true)
    );
    let task_id = created_task["id"].as_str().expect("task id").to_string();
    let context_id = created_task["contextId"]
        .as_str()
        .expect("context id")
        .to_string();

    let listed = send_text(&address, 2, "list_assets {\"kind\":\"skill\"}");
    let listed_task = &listed["result"]["task"];
    assert_eq!(
        listed_task["status"]["state"],
        json!("TASK_STATE_COMPLETED")
    );
    assert!(
        listed_task["artifacts"][0]["parts"][0]["data"]["assets"]
            .as_array()
            .is_some_and(|assets| assets.len() == 2),
        "{listed}"
    );

    let read = send_text(&address, 3, "read_asset {\"name\":\"release-notes\"}");
    let read_data = &read["result"]["task"]["artifacts"][0]["parts"][0]["data"];
    assert!(
        read_data["content"]
            .as_str()
            .is_some_and(|content| content.contains("Write release notes")),
        "{read}"
    );

    let suggested = send_text(&address, 4, "release notes");
    let suggestions = &suggested["result"]["task"]["artifacts"][0]["parts"][0]["data"];
    assert_eq!(
        suggestions["results"][0]["asset"]["name"],
        json!("release-notes")
    );

    let linted = send_text(&address, 5, "lint_asset {\"name\":\"release-notes\"}");
    assert_eq!(
        linted["result"]["task"]["artifacts"][0]["parts"][0]["data"]["valid"],
        json!(true),
        "{linted}"
    );

    let stream_payload = json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "SendStreamingMessage",
        "params": {
            "message": {
                "messageId": "m-stream",
                "role": "ROLE_USER",
                "parts": [{ "text": "read_asset {\"name\":\"release-notes\"}" }]
            }
        }
    });
    let stream_body = serde_json::to_string(&stream_payload).unwrap();
    let stream_request = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer test-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream_body}",
        stream_body.len()
    );
    let (headers, body) = http(&address, &stream_request);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    assert!(
        header_map(&headers)
            .get("content-type")
            .is_some_and(|value| value.starts_with("text/event-stream")),
        "{headers}"
    );
    let data_line = body
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .expect("SSE data line");
    let streamed: Value = serde_json::from_str(data_line).expect("SSE JSON");
    assert_eq!(
        streamed["result"]["task"]["status"]["state"],
        json!("TASK_STATE_COMPLETED"),
        "{streamed}"
    );

    let (_, fetched) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "GetTask",
            "params": { "id": task_id, "historyLength": 0 }
        }),
        &[],
    );
    assert_eq!(fetched["result"]["id"], json!(task_id));
    assert_eq!(
        fetched["result"]["status"]["state"],
        json!("TASK_STATE_COMPLETED")
    );
    assert!(fetched["result"].get("history").is_none(), "{fetched}");

    let (_, listed_tasks) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "ListTasks",
            "params": { "status": "TASK_STATE_COMPLETED", "pageSize": 2 }
        }),
        &[],
    );
    assert_eq!(listed_tasks["result"]["tasks"].as_array().unwrap().len(), 2);
    assert!(listed_tasks["result"]["totalSize"].as_u64().unwrap() >= 5);
    assert!(
        listed_tasks["result"]["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task.get("artifacts").is_none()),
        "{listed_tasks}"
    );
    let next_token = listed_tasks["result"]["nextPageToken"]
        .as_str()
        .expect("next page token");
    assert!(!next_token.is_empty());

    let (_, included) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "ListTasks",
            "params": { "pageSize": 1, "includeArtifacts": true, "pageToken": next_token }
        }),
        &[],
    );
    assert_eq!(
        included["result"]["tasks"][0]["artifacts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let (_, cancel) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "CancelTask",
            "params": { "id": task_id }
        }),
        &[],
    );
    assert_eq!(cancel["error"]["code"], json!(-32002), "{cancel}");

    let (_, unknown_task) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "m-unknown",
                    "role": "ROLE_USER",
                    "taskId": "missing-task",
                    "parts": [{ "text": "list_assets" }]
                }
            }
        }),
        &[],
    );
    assert_eq!(
        unknown_task["error"]["code"],
        json!(-32001),
        "{unknown_task}"
    );

    let (_, wrong_context) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "m-wrong-context",
                    "role": "ROLE_USER",
                    "taskId": task_id,
                    "contextId": "different-context",
                    "parts": [{ "text": "list_assets" }]
                }
            }
        }),
        &[],
    );
    assert_eq!(
        wrong_context["error"]["code"],
        json!(-32602),
        "{wrong_context}"
    );

    let (_, terminal_task) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 103,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "m-terminal",
                    "role": "ROLE_USER",
                    "taskId": task_id,
                    "contextId": context_id,
                    "parts": [{ "text": "list_assets" }]
                }
            }
        }),
        &[],
    );
    assert_eq!(
        terminal_task["error"]["code"],
        json!(-32004),
        "{terminal_task}"
    );

    let (_, bad_history) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 104,
            "method": "GetTask",
            "params": { "id": task_id, "historyLength": -1 }
        }),
        &[],
    );
    assert_eq!(bad_history["error"]["code"], json!(-32602), "{bad_history}");

    let (_, subscribe) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 105,
            "method": "SubscribeToTask",
            "params": { "id": task_id }
        }),
        &[],
    );
    assert_eq!(subscribe["error"]["code"], json!(-32004), "{subscribe}");

    let (_, unknown) = post_rpc(
        &address,
        &json!({ "jsonrpc": "2.0", "id": 11, "method": "Nope" }),
        &[],
    );
    assert_eq!(unknown["error"]["code"], json!(-32601));

    let (_, version) = post_rpc(
        &address,
        &json!({ "jsonrpc": "2.0", "id": 12, "method": "ListTasks", "params": {} }),
        &[("A2A-Version", "9.9")],
    );
    assert_eq!(version["error"]["code"], json!(-32009), "{version}");

    let (_, unsupported_part) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "m-raw",
                    "role": "ROLE_USER",
                    "parts": [{ "raw": "eA==" }]
                }
            }
        }),
        &[],
    );
    assert_eq!(unsupported_part["error"]["code"], json!(-32005));

    let chunk_payload = json!({
        "jsonrpc": "2.0",
        "id": 14,
        "method": "ListTasks",
        "params": { "pageSize": 1 }
    });
    let chunk_body = serde_json::to_string(&chunk_payload).unwrap();
    let chunked = format!("{:x}\r\n{chunk_body}\r\n0\r\n\r\n", chunk_body.len());
    let chunked_request = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer test-token\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{chunked}"
    );
    let (headers, body) = http(&address, &chunked_request);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    let chunked_response: Value = serde_json::from_str(&body).expect("chunked response");
    assert_eq!(chunked_response["id"], json!(14), "{chunked_response}");

    let removed = send_text(
        &address,
        15,
        "delete_asset {\"name\":\"release-notes\",\"purge\":true}",
    );
    assert_eq!(
        removed["result"]["task"]["artifacts"][0]["parts"][0]["data"]["deleted"],
        json!(true),
        "{removed}"
    );
    assert!(!skills.join("release-notes").exists());

    server.close();
}

#[test]
fn a2a_http_handles_expect_100_continue() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut server = A2a::start(&directory.path().join("config.toml"), &skills);
    let address = server.address();
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "ListTasks",
        "params": {}
    });
    let body = serde_json::to_string(&payload).unwrap();
    let request = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer test-token\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(&address).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(
        response.contains("HTTP/1.1 100 Continue"),
        "missing interim response: {response:?}"
    );
    assert!(
        response.contains("HTTP/1.1 200 OK"),
        "missing final response: {response:?}"
    );
    assert!(
        response.contains("TASK_STATE_COMPLETED") || response.contains("\"totalSize\":0"),
        "{response}"
    );
    server.close();
}

#[test]
fn a2a_http_refuses_unsafe_non_loopback_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_arsenal"))
            .arg("--config")
            .arg(&config)
            .arg("--root")
            .arg(format!("skill={}", skills.display()))
            .args(["a2a", "--listen", "0.0.0.0:0"])
            .args(extra)
            .env("HOME", directory.path())
            .env("XDG_CONFIG_HOME", directory.path().join(".config"))
            .env("XDG_DATA_HOME", directory.path().join(".local/share"))
            .env_remove("ARSENAL_A2A_TOKEN")
            .stdin(Stdio::null())
            .output()
            .expect("run arsenal a2a")
    };
    let refused = run(&[]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("refusing non-loopback"), "{stderr}");

    let needs_public = run(&["--token", "secret"]);
    assert!(!needs_public.status.success());
    let stderr = String::from_utf8_lossy(&needs_public.stderr);
    assert!(stderr.contains("--public-url"), "{stderr}");
}

#[test]
fn a2a_http_rejects_browser_style_requests() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut server = A2a::start(&directory.path().join("config.toml"), &skills);
    let address = server.address();
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "ListTasks",
        "params": {}
    });
    let body = serde_json::to_string(&payload).unwrap();

    let plain = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (headers, _) = http(&address, &plain);
    assert!(
        headers.starts_with("HTTP/1.1 415 Unsupported Media Type"),
        "{headers}"
    );

    let bad_host = format!(
        "POST /a2a HTTP/1.1\r\nHost: evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (headers, _) = http(&address, &bad_host);
    assert!(headers.starts_with("HTTP/1.1 403 Forbidden"), "{headers}");

    let bad_origin = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nOrigin: http://evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (headers, _) = http(&address, &bad_origin);
    assert!(headers.starts_with("HTTP/1.1 403 Forbidden"), "{headers}");

    let good_origin = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nAuthorization: Bearer test-token\r\nContent-Type: application/a2a+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (headers, _) = http(&address, &good_origin);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");

    let bad_card_host = "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n";
    let (headers, _) = http(&address, bad_card_host);
    assert!(headers.starts_with("HTTP/1.1 403 Forbidden"), "{headers}");
    server.close();
}

#[test]
fn a2a_http_persists_and_evicts_tasks() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();

    let mut server = A2a::start_with(&config, &skills, &["--max-tasks", "1"]);
    let address = server.address();
    let first = send_text(&address, 1, "list_assets");
    let first_id = first["result"]["task"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        first["result"]["task"]["status"]["state"],
        json!("TASK_STATE_COMPLETED")
    );
    server.close();

    std::thread::sleep(std::time::Duration::from_millis(5));
    let mut server = A2a::start_with(&config, &skills, &["--max-tasks", "1"]);
    let address = server.address();
    let (_, loaded) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "GetTask",
            "params": { "id": first_id }
        }),
        &[],
    );
    assert_eq!(
        loaded["result"]["id"],
        json!(first_id),
        "task should survive restart: {loaded}"
    );

    let second = send_text(&address, 2, "list_assets");
    let second_id = second["result"]["task"]["id"].as_str().unwrap().to_string();
    assert_ne!(second_id, first_id);
    let (_, evicted) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "GetTask",
            "params": { "id": first_id }
        }),
        &[],
    );
    assert_eq!(
        evicted["error"]["code"],
        json!(-32001),
        "task should be evicted: {evicted}"
    );
    let (_, existing) = post_rpc(
        &address,
        &json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "GetTask",
            "params": { "id": second_id }
        }),
        &[],
    );
    assert_eq!(existing["result"]["id"], json!(second_id));
    server.close();
}

#[test]
fn a2a_http_generates_and_enforces_loopback_token() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_arsenal"))
        .arg("--config")
        .arg(&config)
        .arg("--root")
        .arg(format!("skill={}", skills.display()))
        .args(["a2a", "--listen", "127.0.0.1:0"])
        .env("HOME", directory.path())
        .env("XDG_CONFIG_HOME", directory.path().join(".config"))
        .env("XDG_DATA_HOME", directory.path().join(".local/share"))
        .env_remove("ARSENAL_A2A_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn arsenal a2a");
    let stderr = child.stderr.take().unwrap();
    let mut stderr = BufReader::new(stderr);
    let token = loop {
        let mut token_line = String::new();
        assert!(
            stderr.read_line(&mut token_line).unwrap() > 0,
            "stderr closed before generated token"
        );
        if token_line.contains("generated bearer token") {
            break token_line
                .trim()
                .rsplit(": ")
                .next()
                .expect("token value")
                .to_string();
        }
    };
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut listen_line = String::new();
    stdout.read_line(&mut listen_line).unwrap();
    let address = listen_line
        .split_whitespace()
        .find(|part| part.starts_with("http://"))
        .unwrap()
        .trim_start_matches("http://")
        .to_string();

    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "ListTasks",
        "params": {}
    });
    let body = serde_json::to_string(&payload).unwrap();
    let unauthenticated = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (headers, _) = http(&address, &unauthenticated);
    assert!(
        headers.starts_with("HTTP/1.1 401 Unauthorized"),
        "{headers}"
    );

    let authenticated = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (headers, body) = http(&address, &authenticated);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    let response: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(response["result"]["totalSize"], json!(0));

    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
#[test]
fn a2a_http_shuts_down_on_sigterm() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut server = A2a::start(&directory.path().join("config.toml"), &skills);
    let _address = server.address();
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(server.child.id().to_string())
        .status()
        .expect("send SIGTERM");
    assert!(status.success());
    let exit = server.child.wait().expect("wait for A2A server");
    assert!(exit.success(), "A2A server exited with {exit}");
}

#[test]
fn a2a_http_bearer_token_is_required_for_rpc() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut server = A2a::start_with(
        &directory.path().join("config.toml"),
        &skills,
        &["--token", "secret"],
    );
    let address = server.address();

    let (headers, card_body) = http(
        &address,
        &format!(
            "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    let card: Value = serde_json::from_str(&card_body).expect("agent card JSON");
    assert_eq!(
        card["securitySchemes"]["bearerAuth"]["httpAuthSecurityScheme"]["scheme"],
        json!("Bearer"),
        "{card}"
    );
    assert_eq!(
        card["securityRequirements"][0]["schemes"]["bearerAuth"],
        json!({}),
        "{card}"
    );

    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "ListTasks",
        "params": {}
    });
    let body = serde_json::to_string(&payload).unwrap();
    for value in [None, Some("Wrong")] {
        let mut request = format!(
            "POST /a2a HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        if let Some(token) = value {
            request.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(&body);
        let (headers, _) = http(&address, &request);
        assert!(
            headers.starts_with("HTTP/1.1 401 Unauthorized"),
            "{headers}"
        );
    }

    let authorized = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer secret\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (headers, body) = http(&address, &authorized);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    let response: Value = serde_json::from_str(&body).expect("JSON-RPC response");
    assert_eq!(response["result"]["totalSize"], json!(0));
    server.close();
}
