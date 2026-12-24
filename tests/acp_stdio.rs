//! End-to-end tests for the `arsenal acp` stdio server against real asset files.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Acp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Acp {
    fn start(config: &Path, skills: &Path) -> Self {
        let home = config.parent().expect("config parent");
        let mut child = Command::new(env!("CARGO_BIN_EXE_arsenal"))
            .arg("--config")
            .arg(config)
            .arg("--root")
            .arg(format!("skill={}", skills.display()))
            .arg("acp")
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn arsenal acp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Acp {
            child,
            stdin,
            stdout,
        }
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("write request");
        self.stdin.flush().expect("flush request");
    }

    fn send_raw(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").expect("write raw line");
        self.stdin.flush().expect("flush raw line");
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).expect("read response") > 0,
            "ACP server closed stdout"
        );
        serde_json::from_str(&line).unwrap_or_else(|error| panic!("bad response {line:?}: {error}"))
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        let response = self.recv();
        assert_eq!(response["id"], id, "{response}");
        response
    }

    fn prompt_text(&mut self, id: u64, session_id: &str, text: &str) -> String {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": text }]
            }
        }));
        let mut output = String::new();
        let mut saw_tool_call = false;
        let mut saw_tool_result = false;
        loop {
            let message = self.recv();
            if message.get("id").is_some() {
                assert_eq!(message["id"], json!(id), "{message}");
                assert_eq!(
                    message["result"]["stopReason"],
                    json!("end_turn"),
                    "{message}"
                );
                break;
            }
            assert_eq!(message["method"], json!("session/update"), "{message}");
            let update = &message["params"]["update"];
            match update["sessionUpdate"].as_str().unwrap_or("") {
                "tool_call" => {
                    assert!(update["toolCallId"].is_string(), "{message}");
                    assert!(update["name"].is_string(), "{message}");
                    saw_tool_call = true;
                }
                "tool_call_update" => {
                    assert!(update["toolCallId"].is_string(), "{message}");
                    assert!(
                        matches!(update["status"].as_str(), Some("completed" | "failed")),
                        "{message}"
                    );
                    saw_tool_result = true;
                }
                "agent_message_chunk" => {
                    if let Some(text) = update["content"]["text"].as_str() {
                        output.push_str(text);
                    }
                }
                other => panic!("unexpected ACP update {other}: {message}"),
            }
        }
        assert!(
            saw_tool_call && saw_tool_result,
            "missing tool call updates for prompt {text:?}"
        );
        output
    }

    fn prompt_json(&mut self, id: u64, session_id: &str, text: &str) -> Value {
        let output = self.prompt_text(id, session_id, text);
        serde_json::from_str(&output)
            .unwrap_or_else(|error| panic!("tool output is not JSON: {error}\n{output}"))
    }

    fn close(self) -> std::process::Output {
        drop(self.stdin);
        self.child.wait_with_output().expect("wait for ACP server")
    }
}

fn write_skill(root: &Path, name: &str, description: &str) -> PathBuf {
    let directory = root.join(name);
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("SKILL.md");
    fs::write(
        &path,
        format!(
            "---\nname: {name}\ndescription: {description}\ntags: [deploy, ops]\n---\n\n# {name}\n\nUse this skill for {description}.\n"
        ),
    )
    .unwrap();
    path
}

#[test]
fn acp_manages_assets_end_to_end() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    write_skill(&skills, "deploy", "Deploy services safely");
    let mut acp = Acp::start(&directory.path().join("config.toml"), &skills);

    let initialized = acp.request(
        1,
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": {},
            "clientInfo": { "name": "arsenal-test", "version": "1.0.0" }
        }),
    );
    assert_eq!(initialized["result"]["protocolVersion"], json!(1));
    assert_eq!(initialized["result"]["agentInfo"]["name"], json!("arsenal"));
    assert_eq!(
        initialized["result"]["agentCapabilities"]["loadSession"],
        json!(false)
    );

    let created = acp.request(
        2,
        "session/new",
        json!({
            "cwd": directory.path().canonicalize().unwrap(),
            "mcpServers": []
        }),
    );
    let session_id = created["result"]["sessionId"].as_str().unwrap().to_string();
    assert!(!session_id.is_empty());
    let sessions = acp.request(100, "session/list", json!({}));
    assert_eq!(
        sessions["result"]["sessions"][0]["sessionId"],
        json!(session_id),
        "{sessions}"
    );
    assert_eq!(
        sessions["result"]["sessions"][0]["cwd"],
        json!(
            directory
                .path()
                .canonicalize()
                .unwrap()
                .display()
                .to_string()
        ),
        "{sessions}"
    );
    let filtered = acp.request(
        101,
        "session/list",
        json!({ "cwd": directory.path().canonicalize().unwrap().display().to_string() }),
    );
    assert_eq!(
        filtered["result"]["sessions"].as_array().unwrap().len(),
        1,
        "{filtered}"
    );
    let invalid_filter = acp.request(102, "session/list", json!({ "cwd": "relative" }));
    assert_eq!(
        invalid_filter["error"]["code"],
        json!(-32602),
        "{invalid_filter}"
    );

    let list = acp.prompt_json(3, &session_id, "list_assets {\"kind\":\"skill\"}");
    assert_eq!(list["total"], json!(1), "{list}");
    assert_eq!(list["assets"][0]["name"], json!("deploy"));

    let read = acp.prompt_json(4, &session_id, "read_asset {\"name\":\"deploy\"}");
    assert_eq!(read["asset"]["name"], json!("deploy"));
    assert!(
        read["content"]
            .as_str()
            .unwrap()
            .contains("Deploy services safely")
    );

    let suggested = acp.prompt_json(5, &session_id, "deploy a service");
    assert_eq!(suggested["results"][0]["asset"]["name"], json!("deploy"));

    let created_asset = acp.prompt_json(
        6,
        &session_id,
        "create_asset {\"kind\":\"skill\",\"name\":\"incident-runbook\",\"description\":\"Handle production incidents\"}",
    );
    assert_eq!(created_asset["created"], json!(true), "{created_asset}");
    let incident_path = skills.join("incident-runbook/SKILL.md");
    assert!(incident_path.is_file());
    assert!(
        fs::read_to_string(&incident_path)
            .unwrap()
            .contains("Handle production incidents")
    );

    let updated_document = "---\nname: incident-runbook\ndescription: Handle production incidents and outages\ntags: [ops, incident]\n---\n\n# Incident Runbook\n\nStep-by-step triage, communication, mitigation, and recovery.\n";
    let updated = acp.prompt_json(
        7,
        &session_id,
        &format!(
            "{}",
            json!({
                "tool": "write_asset",
                "arguments": {
                    "name": "incident-runbook",
                    "content": updated_document
                }
            })
        ),
    );
    assert_eq!(updated["updated"], json!(true), "{updated}");
    assert_eq!(
        fs::read_to_string(&incident_path).unwrap(),
        updated_document
    );

    let linted = acp.prompt_json(8, &session_id, "lint_asset {\"name\":\"incident-runbook\"}");
    assert_eq!(linted["valid"], json!(true), "{linted}");
    assert_eq!(linted["errors"], json!(0), "{linted}");
    let diagnostics = linted["diagnostics"].as_array().expect("diagnostics array");
    assert!(
        diagnostics
            .iter()
            .all(|item| item["severity"] != json!("error")),
        "{linted}"
    );

    let versions = acp.prompt_json(
        9,
        &session_id,
        "list_versions {\"name\":\"incident-runbook\"}",
    );
    assert!(
        versions["versions"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "{versions}"
    );

    let removed = acp.prompt_json(
        10,
        &session_id,
        "delete_asset {\"name\":\"incident-runbook\",\"purge\":true}",
    );
    assert_eq!(removed["deleted"], json!(true), "{removed}");
    assert!(!skills.join("incident-runbook").exists());

    let unsupported = acp.request(
        11,
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{ "type": "image", "data": "eA==", "mimeType": "image/png" }]
        }),
    );
    assert_eq!(unsupported["error"]["code"], json!(-32602), "{unsupported}");

    let missing = acp.request(
        12,
        "session/prompt",
        json!({
            "sessionId": "missing",
            "prompt": [{ "type": "text", "text": "list_assets" }]
        }),
    );
    assert_eq!(missing["error"]["code"], json!(-32002), "{missing}");

    acp.send_raw("{not json");
    let parse_error = acp.recv();
    assert_eq!(parse_error["error"]["code"], json!(-32700), "{parse_error}");

    acp.send(&json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": { "sessionId": session_id }
    }));
    let after_cancel = acp.prompt_json(13, &session_id, "list_assets");
    assert_eq!(after_cancel["total"], json!(1), "{after_cancel}");

    let closed = acp.request(14, "session/close", json!({ "sessionId": session_id }));
    assert_eq!(closed["result"], json!({}));
    let after_close = acp.request(
        15,
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{ "type": "text", "text": "list_assets" }]
        }),
    );
    assert_eq!(after_close["error"]["code"], json!(-32002), "{after_close}");

    let output = acp.close();
    assert!(output.status.success(), "ACP server failed: {output:?}");
}

#[test]
fn acp_stdin_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    write_skill(&skills, "deploy", "Deploy services safely");
    let mut acp = Acp::start(&directory.path().join("config.toml"), &skills);
    let initialized = acp.request(
        1,
        "initialize",
        json!({ "protocolVersion": 1, "clientCapabilities": {} }),
    );
    assert_eq!(initialized["result"]["protocolVersion"], json!(1));
    let output = acp.close();
    assert!(output.status.success(), "ACP server failed: {output:?}");
}
