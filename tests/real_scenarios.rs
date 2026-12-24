//! Real end-to-end scenarios exercising the compiled `arsenal` binary across
//! CLI, MCP, ACP, and A2A against real files on disk.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

struct Sandbox {
    dir: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create temp dir");
        for path in [
            dir.path().join("home"),
            dir.path().join("xdg-config"),
            dir.path().join("xdg-data"),
            dir.path().join("xdg-cache"),
            dir.path().join("workspace"),
        ] {
            fs::create_dir_all(path).expect("create sandbox dir");
        }
        Self { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn home(&self) -> PathBuf {
        self.root().join("home")
    }

    fn config_path(&self) -> PathBuf {
        self.root().join("config.toml")
    }

    fn workspace(&self) -> PathBuf {
        self.root().join("workspace")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_arsenal"));
        cmd.current_dir(self.workspace());
        cmd.env("HOME", self.home());
        cmd.env("XDG_CONFIG_HOME", self.root().join("xdg-config"));
        cmd.env("XDG_DATA_HOME", self.root().join("xdg-data"));
        cmd.env("XDG_CACHE_HOME", self.root().join("xdg-cache"));
        cmd.env_remove("ARSENAL_CONFIG");
        cmd.env_remove("ARSENAL_A2A_TOKEN");
        cmd.env_remove("VISUAL");
        cmd.env_remove("EDITOR");
        cmd.arg("--config").arg(self.config_path());
        cmd.args(args);
        cmd
    }

    fn run_ok(&self, args: &[&str]) -> Output {
        let output = self
            .command(args)
            .output()
            .unwrap_or_else(|error| panic!("run arsenal {args:?}: {error}"));
        assert!(
            output.status.success(),
            "arsenal {args:?} failed with {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            stdout(&output),
            stderr(&output)
        );
        output
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.run_ok(args);
        parse_json(&output.stdout, args)
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn parse_json(bytes: &[u8], args: &[&str]) -> Value {
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("parse JSON from {args:?}: {error}\n{text}"))
}

fn parse_json_lines(bytes: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("JSON line"))
        .collect()
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|error| {
            panic!("create {}: {error}", parent.display());
        });
    }
    fs::write(path, content).unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn write_config(sb: &Sandbox, sources: &[(&str, PathBuf)]) {
    let mut text = String::new();
    for (kind, path) in sources {
        text.push_str(&format!(
            "[[sources]]\nkind = \"{kind}\"\npath = {}\n\n",
            toml_string(&path.display().to_string())
        ));
    }
    write_file(&sb.config_path(), &text);
}

fn skill_document(name: &str, description: &str, metadata: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n{metadata}---\n\n{body}\n")
}

struct TeamCatalog {
    skills: PathBuf,
    agents: PathBuf,
}

fn write_team_catalog(sb: &Sandbox) -> TeamCatalog {
    let catalog = sb.root().join("catalog");
    let skills = catalog.join("skills");
    let agents = catalog.join("agents");
    let commands = catalog.join("commands");
    let rules = catalog.join("rules");
    let snippets = catalog.join("snippets");
    for path in [&skills, &agents, &commands, &rules, &snippets] {
        fs::create_dir_all(path).unwrap();
    }

    write_file(
        &skills.join("deploy-service/SKILL.md"),
        &skill_document(
            "deploy-service",
            "Use when deploying, rolling back, or verifying a production service.",
            "tags: [deploy, ops, production]\nlanguages: [rust, python]\nprinciples: [reliability, security]\ntasks: [deployment, rollback]\napplies_to: [\"services/**\", \"Cargo.toml\"]\n",
            "# Deploy Service\n\nUse this runbook before every rollout, rollback, or production verification.\n\n## Procedure\n\n1. Run `scripts/preflight.sh` and confirm every check passes.\n2. Build the release artifact and record its checksum.\n3. Deploy in one region first and watch error rate and latency for ten minutes.\n4. Continue to remaining regions only after the first region is stable.",
        ),
    );
    write_file(
        &skills.join("deploy-service/references/runbook.md"),
        "# Deploy runbook\n\nCheck the health endpoint, error budget, and rollback command before changing traffic.\n",
    );
    write_file(
        &skills.join("deploy-service/scripts/preflight.sh"),
        "#!/bin/sh\nset -eu\necho preflight\n",
    );
    write_file(
        &skills.join("rust-security-review/SKILL.md"),
        &skill_document(
            "rust-security-review",
            "Use when reviewing Rust code for security vulnerabilities and unsafe-code risks.",
            "tags: [rust, security, review]\nlanguages: [rust]\nprinciples: [security]\ntasks: [review, audit]\napplies_to: [\"**/*.rs\"]\n",
            "# Rust Security Review\n\nReview trust boundaries, unsafe blocks, command execution, file paths, and secret handling. Report severity, evidence, and a minimal safe fix for each finding.",
        ),
    );
    write_file(
        &agents.join("security-reviewer.md"),
        "---\nname: security-reviewer\ndescription: Reviews code and infrastructure changes for security regressions.\ntags: [security, review]\ntools: [read, grep, glob, bash]\nmodel: inherit\n---\n\n# Security Reviewer\n\nInspect only the requested scope, cite evidence by file and line, and return findings ordered by severity with a concrete minimal fix for each.",
    );
    write_file(
        &commands.join("release-notes.md"),
        "---\ndescription: Draft release notes from merged changes.\ntags: [release, docs]\n---\n\n# Release Notes\n\nGroup changes into Added, Changed, Fixed, and Security. Link every item to the affected command or file and keep the summary short enough for the changelog.",
    );
    write_file(
        &rules.join("rust-style.md"),
        "---\ndescription: Enforce Rust style, error handling, and formatting rules.\ntags: [rust, style]\nglobs: [\"**/*.rs\"]\nalwaysApply: false\n---\n\n# Rust Style\n\nUse rustfmt defaults, propagate errors with context, avoid unwrap in production code, and keep I/O at the edges of modules.",
    );
    write_file(
        &snippets.join("retry-http.md"),
        "---\nname: retry-http\ndescription: Retry transient HTTP failures with bounded exponential backoff.\ntags: [http, reliability]\n---\n\n# Retry HTTP\n\nRetry only idempotent requests or failures before the request is sent. Cap attempts at five, add jitter, and return the final error with context.",
    );

    write_config(
        sb,
        &[
            ("skill", skills.clone()),
            ("agent", agents.clone()),
            ("command", commands.clone()),
            ("rule", rules.clone()),
            ("snippet", snippets.clone()),
        ],
    );
    TeamCatalog { skills, agents }
}

struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpClient {
    fn start(sb: &Sandbox) -> Self {
        let mut command = sb.command(&["mcp"]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn arsenal mcp");
        let stdin = child.stdin.take().expect("MCP stdin");
        let stdout = BufReader::new(child.stdout.take().expect("MCP stdout"));
        McpClient {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).expect("read MCP line") > 0,
            "MCP server closed stdout"
        );
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("bad MCP response {line:?}: {error}"))
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(
            self.stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            })
        )
        .expect("write MCP request");
        self.stdin.flush().expect("flush MCP request");
        let response = self.recv();
        assert_eq!(response["id"], json!(id), "{response}");
        response
    }

    fn initialize(&mut self) {
        let response = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "arsenal-real-scenario-test", "version": "1.0.0" }
            }),
        );
        assert_eq!(response["result"]["serverInfo"]["name"], json!("arsenal"));
        writeln!(
            self.stdin,
            "{}",
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )
        .expect("write MCP notification");
        self.stdin.flush().expect("flush MCP notification");
    }

    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let response = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(response["result"]["isError"], json!(false), "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
            .expect("MCP tool payload")
    }

    fn tool_error(&mut self, name: &str, arguments: Value) -> String {
        let response = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(response["result"]["isError"], json!(true), "{response}");
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn close(self) -> Output {
        drop(self.stdin);
        self.child.wait_with_output().expect("wait for MCP server")
    }
}

struct AcpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl AcpClient {
    fn start(sb: &Sandbox) -> Self {
        let mut command = sb.command(&["acp"]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn arsenal acp");
        let stdin = child.stdin.take().expect("ACP stdin");
        let stdout = BufReader::new(child.stdout.take().expect("ACP stdout"));
        AcpClient {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).expect("read ACP line") > 0,
            "ACP server closed stdout"
        );
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("bad ACP response {line:?}: {error}"))
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(
            self.stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            })
        )
        .expect("write ACP request");
        self.stdin.flush().expect("flush ACP request");
        let response = self.recv();
        assert_eq!(response["id"], json!(id), "{response}");
        response
    }

    fn initialize(&mut self) {
        let response = self.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": { "name": "arsenal-real-scenario-test", "version": "1.0.0" }
            }),
        );
        assert_eq!(response["result"]["protocolVersion"], json!(1));
    }

    fn new_session(&mut self, cwd: &Path) -> String {
        let cwd = cwd.canonicalize().expect("canonical cwd");
        let response = self.request(
            "session/new",
            json!({ "cwd": cwd.display().to_string(), "mcpServers": [] }),
        );
        response["result"]["sessionId"]
            .as_str()
            .expect("ACP session id")
            .to_string()
    }

    fn prompt(&mut self, session_id: &str, text: &str) -> String {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(
            self.stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "session/prompt",
                "params": {
                    "sessionId": session_id,
                    "prompt": [{ "type": "text", "text": text }]
                }
            })
        )
        .expect("write ACP prompt");
        self.stdin.flush().expect("flush ACP prompt");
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
                    saw_tool_call = true;
                }
                "tool_call_update" => {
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

    fn prompt_json(&mut self, session_id: &str, text: &str) -> Value {
        let output = self.prompt(session_id, text);
        serde_json::from_str(&output)
            .unwrap_or_else(|error| panic!("ACP output is not JSON: {error}\n{output}"))
    }

    fn close(self) -> Output {
        drop(self.stdin);
        self.child.wait_with_output().expect("wait for ACP server")
    }
}

struct A2aClient {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
}

impl A2aClient {
    fn start(sb: &Sandbox) -> Self {
        let mut command = sb.command(&["a2a", "--listen", "127.0.0.1:0", "--token", "test-token"]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn arsenal a2a");
        let stdout = BufReader::new(child.stdout.take().expect("A2A stdout"));
        A2aClient { child, stdout }
    }

    fn address(&mut self) -> String {
        let mut line = String::new();
        self.stdout
            .read_line(&mut line)
            .expect("read A2A listen line");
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

fn raw_http(address: &str, request: &str) -> String {
    let mut stream = TcpStream::connect(address).expect("connect A2A server");
    stream.write_all(request.as_bytes()).expect("write HTTP");
    stream.flush().expect("flush HTTP");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read HTTP");
    response
}

fn split_http(response: &str) -> (&str, &str) {
    response
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {response:?}"))
}

fn a2a_card(address: &str) -> Value {
    let response = raw_http(
        address,
        &format!(
            "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        ),
    );
    let (headers, body) = split_http(&response);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    serde_json::from_str(body).expect("agent card JSON")
}

fn a2a_rpc(address: &str, payload: &Value) -> Value {
    let body = serde_json::to_string(payload).unwrap();
    let request = format!(
        "POST /a2a HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer test-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let response = raw_http(address, &request);
    let (headers, body) = split_http(&response);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    serde_json::from_str(body).expect("A2A JSON-RPC response")
}

fn a2a_send_data(address: &str, data: Value) -> Value {
    let response = a2a_rpc(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "real-data-message",
                    "role": "ROLE_USER",
                    "parts": [{ "data": data }]
                }
            }
        }),
    );
    response["result"]["task"].clone()
}

fn a2a_send_text(address: &str, text: &str) -> Value {
    let response = a2a_rpc(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "real-text-message",
                    "role": "ROLE_USER",
                    "parts": [{ "text": text }]
                }
            }
        }),
    );
    response["result"]["task"].clone()
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn run_git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn real_catalog_works_through_cli_mcp_acp_and_a2a() {
    let sb = Sandbox::new();
    let catalog = write_team_catalog(&sb);

    // CLI: the realistic catalog is discovered and valid across all kinds.
    let listed = sb.json(&["list", "--json"]);
    let assets = listed.as_array().expect("asset list");
    assert_eq!(assets.len(), 6, "{listed}");
    for kind in ["skill", "agent", "command", "rule", "snippet"] {
        assert!(
            assets.iter().any(|asset| asset["kind"] == json!(kind)),
            "missing kind {kind}: {listed}"
        );
    }
    assert_eq!(
        assets
            .iter()
            .filter(|asset| asset["kind"] == json!("skill"))
            .count(),
        2
    );
    let deploy = assets
        .iter()
        .find(|asset| asset["name"] == json!("deploy-service"))
        .expect("deploy-service asset");
    assert!(
        deploy["path"]
            .as_str()
            .unwrap()
            .ends_with("deploy-service/SKILL.md")
    );
    assert!(
        deploy["tags"]
            .as_array()
            .unwrap()
            .contains(&json!("deploy"))
    );

    let lint = sb.run_ok(&["lint", "--json", "--strict"]);
    assert!(
        stdout(&lint).trim().is_empty(),
        "expected clean lint output, got {}",
        stdout(&lint)
    );

    let deploy_matches = sb.json(&[
        "suggest", "deploy", "a", "service", "--kind", "skill", "--json",
    ]);
    assert_eq!(deploy_matches[0]["name"], json!("deploy-service"));
    let security_matches = sb.json(&[
        "suggest",
        "review",
        "rust",
        "code",
        "--language",
        "rust",
        "--principle",
        "security",
        "--path",
        "src/auth.rs",
        "--kind",
        "skill",
        "--json",
    ]);
    assert_eq!(security_matches[0]["name"], json!("rust-security-review"));
    assert_eq!(security_matches[0]["confidence"], json!("high"));

    // MCP reads the same catalog, writes an asset, and records history.
    let mut mcp = McpClient::start(&sb);
    mcp.initialize();
    let mcp_list = mcp.tool("list_assets", json!({ "kind": "skill" }));
    assert_eq!(mcp_list["total"], json!(2), "{mcp_list}");
    let mcp_read = mcp.tool("read_asset", json!({ "name": "deploy-service" }));
    assert!(
        mcp_read["content"]
            .as_str()
            .unwrap()
            .contains("preflight.sh")
    );
    let updated_deploy = skill_document(
        "deploy-service",
        "Use when deploying, rolling back, or verifying a production service.",
        "tags: [deploy, ops, production]\nlanguages: [rust, python]\nprinciples: [reliability, security]\ntasks: [deployment, rollback]\napplies_to: [\"services/**\", \"Cargo.toml\"]\n",
        "# Deploy Service\n\nUpdated by the MCP scenario.\n\n1. Run `scripts/preflight.sh`.\n2. Deploy one region and verify health before continuing.\n3. Roll back with the previous artifact when error rate regresses.",
    );
    let written = mcp.tool(
        "write_asset",
        json!({ "name": "deploy-service", "content": updated_deploy }),
    );
    assert_eq!(written["updated"], json!(true), "{written}");
    let versions = mcp.tool("list_versions", json!({ "name": "deploy-service" }));
    assert!(
        versions["versions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|version| version["summary"] == json!("mcp write")),
        "{versions}"
    );
    let mcp_close = mcp.close();
    assert!(mcp_close.status.success(), "MCP failed: {mcp_close:?}");

    let history = sb.run_ok(&["history", "deploy-service", "--kind", "skill", "--json"]);
    let snapshots = parse_json_lines(&history.stdout);
    assert!(!snapshots.is_empty());
    assert_eq!(snapshots[0]["summary"], json!("mcp write"));

    // ACP sees the MCP write and can run discovery through the same catalog.
    let mut acp = AcpClient::start(&sb);
    acp.initialize();
    let session = acp.new_session(&sb.workspace());
    let acp_list = acp.prompt_json(&session, "list_assets {\"kind\":\"skill\"}");
    assert_eq!(acp_list["total"], json!(2), "{acp_list}");
    let acp_read = acp.prompt_json(&session, "read_asset {\"name\":\"deploy-service\"}");
    assert!(
        acp_read["content"]
            .as_str()
            .unwrap()
            .contains("Updated by the MCP scenario.")
    );
    let acp_suggest = acp.prompt_json(&session, "rust security review");
    assert_eq!(
        acp_suggest["results"][0]["asset"]["name"],
        json!("rust-security-review"),
        "{acp_suggest}"
    );
    let acp_close = acp.close();
    assert!(acp_close.status.success(), "ACP failed: {acp_close:?}");

    // A2A sees the same catalog, creates a new skill, and the CLI sees it.
    let mut a2a = A2aClient::start(&sb);
    let address = a2a.address();
    let card = a2a_card(&address);
    assert_eq!(card["name"], json!("Arsenal"));
    assert_eq!(
        card["supportedInterfaces"][0]["url"],
        json!(format!("http://{address}/a2a"))
    );

    let postmortem = skill_document(
        "postmortem",
        "Use after an incident to write a blameless timeline and corrective actions.",
        "tags: [ops, incident, postmortem]\nprinciples: [reliability]\ntasks: [postmortem, incident-review]\n",
        "# Postmortem\n\n## Procedure\n\n1. Record the timeline with timestamps and evidence.\n2. List contributing factors and corrective actions with owners.\n3. Verify every action has a due date and a test that proves it.",
    );
    let created = a2a_send_data(
        &address,
        json!({
            "tool": "create_asset",
            "arguments": {
                "kind": "skill",
                "name": "postmortem",
                "description": "Use after an incident to write a blameless timeline and corrective actions.",
                "content": postmortem
            }
        }),
    );
    assert_eq!(
        created["status"]["state"],
        json!("TASK_STATE_COMPLETED"),
        "{created}"
    );
    assert!(catalog.skills.join("postmortem/SKILL.md").is_file());
    assert!(
        catalog.agents.join("security-reviewer.md").is_file(),
        "catalog fixture missing"
    );

    let a2a_list = a2a_send_text(&address, "list_assets {\"kind\":\"skill\"}");
    assert_eq!(a2a_list["status"]["state"], json!("TASK_STATE_COMPLETED"));
    assert_eq!(
        a2a_list["artifacts"][0]["parts"][0]["data"]["total"],
        json!(3),
        "{a2a_list}"
    );
    let a2a_suggest = a2a_send_text(&address, "deploy service");
    assert_eq!(
        a2a_suggest["artifacts"][0]["parts"][0]["data"]["results"][0]["asset"]["name"],
        json!("deploy-service"),
        "{a2a_suggest}"
    );
    a2a.close();

    let final_list = sb.json(&["list", "--json", "--kind", "skill"]);
    let final_skills = final_list.as_array().unwrap();
    assert_eq!(final_skills.len(), 3, "{final_list}");
    assert!(
        final_skills
            .iter()
            .any(|asset| asset["name"] == json!("postmortem"))
    );
    let lint_new = sb.run_ok(&[
        "lint",
        "postmortem",
        "--kind",
        "skill",
        "--json",
        "--strict",
    ]);
    assert!(stdout(&lint_new).trim().is_empty(), "{}", stdout(&lint_new));
}

#[test]
fn real_git_install_export_import_and_sync_lifecycle() {
    if !git_available() {
        return;
    }
    let sb = Sandbox::new();
    let installed_root = sb.root().join("installed/skills");
    let imported_root = sb.root().join("imported/skills");
    let synced_root = sb.root().join("synced/skills");
    for path in [&installed_root, &imported_root, &synced_root] {
        fs::create_dir_all(path).unwrap();
    }
    write_config(&sb, &[("skill", installed_root.clone())]);

    let upstream = sb.root().join("upstream");
    write_file(
        &upstream.join("skills/pdf-extract/SKILL.md"),
        &skill_document(
            "pdf-extract",
            "Use when extracting structured data from PDF documents.",
            "tags: [pdf, extraction, docs]\n",
            "# PDF Extract\n\n## Procedure\n\n1. Inspect the document layout.\n2. Extract text and tables with scripts/extract.sh.\n3. Validate the output against references/usage.md.",
        ),
    );
    write_file(
        &upstream.join("skills/pdf-extract/scripts/extract.sh"),
        "#!/bin/sh\nset -eu\necho extract\n",
    );
    write_file(
        &upstream.join("skills/pdf-extract/references/usage.md"),
        "# Usage\n\nPass the input PDF path and an output directory.\n",
    );
    run_git(&upstream, &["init"]);
    run_git(&upstream, &["config", "user.email", "test@example.com"]);
    run_git(&upstream, &["config", "user.name", "Test"]);
    run_git(&upstream, &["add", "."]);
    run_git(&upstream, &["commit", "-m", "add pdf-extract skill"]);

    let url = format!("file://{}", upstream.display());
    let installed = sb.run_ok(&[
        "install",
        &url,
        "--kind",
        "skill",
        "--dest",
        &installed_root.display().to_string(),
        "--name",
        "pdf-extract",
    ]);
    assert!(
        stdout(&installed).contains("installed skill `pdf-extract` (3 file(s))"),
        "{}",
        stdout(&installed)
    );
    let installed_skill = installed_root.join("pdf-extract");
    assert!(installed_skill.join("SKILL.md").is_file());
    assert!(installed_skill.join("scripts/extract.sh").is_file());
    assert!(installed_skill.join("references/usage.md").is_file());

    let backup = sb.root().join("backups");
    fs::create_dir_all(&backup).unwrap();
    sb.run_ok(&[
        "export",
        "pdf-extract",
        "--kind",
        "skill",
        "--to",
        &backup.display().to_string(),
        "--format",
        "dir",
    ]);
    let exported = backup.join("pdf-extract");
    assert!(exported.join("SKILL.md").is_file());
    assert!(exported.join("scripts/extract.sh").is_file());
    assert!(exported.join("references/usage.md").is_file());

    let imported = sb.run_ok(&[
        "import",
        &exported.display().to_string(),
        "--kind",
        "skill",
        "--dest",
        &imported_root.display().to_string(),
        "--json",
    ]);
    let import_report = parse_json(&imported.stdout, &["import"]);
    assert_eq!(import_report["failed"], json!(0), "{import_report}");
    assert_eq!(import_report["imported"].as_array().unwrap().len(), 1);
    assert_eq!(import_report["imported"][0]["action"], json!("imported"));
    assert!(imported_root.join("pdf-extract/SKILL.md").is_file());
    assert!(
        imported_root
            .join("pdf-extract/scripts/extract.sh")
            .is_file()
    );
    assert!(
        imported_root
            .join("pdf-extract/references/usage.md")
            .is_file()
    );

    let synced = sb.run_ok(&[
        "sync",
        "pdf-extract",
        "--kind",
        "skill",
        "--dest",
        &synced_root.display().to_string(),
        "--json",
    ]);
    let sync_report = parse_json(&synced.stdout, &["sync"]);
    assert_eq!(sync_report["synced"], json!(1), "{sync_report}");
    assert_eq!(sync_report["failed"], json!(0), "{sync_report}");
    assert!(synced_root.join("pdf-extract/SKILL.md").is_file());
    assert!(synced_root.join("pdf-extract/scripts/extract.sh").is_file());
    assert!(
        synced_root
            .join("pdf-extract/references/usage.md")
            .is_file()
    );
}

#[test]
fn real_protocol_boundaries_block_writes_outside_sources() {
    let sb = Sandbox::new();
    let skills = sb.root().join("skills");
    fs::create_dir_all(&skills).unwrap();
    write_config(&sb, &[("skill", skills.clone())]);
    write_file(
        &skills.join("managed/SKILL.md"),
        &skill_document(
            "managed",
            "Use when testing managed source boundaries.",
            "tags: [managed]\n",
            "# Managed\n\nA managed skill inside the configured source root.",
        ),
    );
    let outside = sb.root().join("outside/evil/SKILL.md");
    write_file(
        &outside,
        &skill_document(
            "evil",
            "Use when testing outside path rejection.",
            "tags: [outside]\n",
            "# Outside\n\nThis document must never be modified by Arsenal.",
        ),
    );
    let original = fs::read_to_string(&outside).unwrap();
    let outside_new = sb.root().join("outside/new");

    // ACP rejects writes, creates, and deletes outside configured sources.
    let mut acp = AcpClient::start(&sb);
    acp.initialize();
    let session = acp.new_session(&sb.workspace());
    let write_attempt = acp.prompt(
        &session,
        &format!(
            "{}",
            json!({
                "tool": "write_asset",
                "arguments": {
                    "path": outside.display().to_string(),
                    "content": "hacked"
                }
            })
        ),
    );
    assert!(write_attempt.starts_with("error:"), "{write_attempt}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), original);
    let create_attempt = acp.prompt(
        &session,
        &format!(
            "{}",
            json!({
                "tool": "create_asset",
                "arguments": {
                    "kind": "skill",
                    "name": "new-skill",
                    "description": "Should not be created",
                    "dest": outside_new.display().to_string()
                }
            })
        ),
    );
    assert!(create_attempt.starts_with("error:"), "{create_attempt}");
    assert!(!outside_new.exists());
    let delete_attempt = acp.prompt(
        &session,
        &format!(
            "{}",
            json!({
                "tool": "delete_asset",
                "arguments": { "path": outside.display().to_string(), "purge": true }
            })
        ),
    );
    assert!(delete_attempt.starts_with("error:"), "{delete_attempt}");
    assert!(outside.is_file());
    let acp_close = acp.close();
    assert!(acp_close.status.success(), "ACP failed: {acp_close:?}");

    // MCP rejects the same outside writes.
    let mut mcp = McpClient::start(&sb);
    mcp.initialize();
    let mcp_write = mcp.tool_error(
        "write_asset",
        json!({ "path": outside.display().to_string(), "content": "hacked" }),
    );
    assert!(!mcp_write.is_empty());
    assert_eq!(fs::read_to_string(&outside).unwrap(), original);
    let mcp_create = mcp.tool_error(
        "create_asset",
        json!({
            "kind": "skill",
            "name": "new-skill",
            "description": "Should not be created",
            "dest": outside_new.display().to_string()
        }),
    );
    assert!(!mcp_create.is_empty());
    assert!(!outside_new.exists());
    let mcp_close = mcp.close();
    assert!(mcp_close.status.success(), "MCP failed: {mcp_close:?}");

    // A2A reports the failure as a failed task and leaves the file untouched.
    let mut a2a = A2aClient::start(&sb);
    let address = a2a.address();
    let failed = a2a_send_text(
        &address,
        &format!(
            "{}",
            json!({
                "tool": "write_asset",
                "arguments": {
                    "path": outside.display().to_string(),
                    "content": "hacked"
                }
            })
        ),
    );
    assert_eq!(
        failed["status"]["state"],
        json!("TASK_STATE_FAILED"),
        "{failed}"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), original);
    let ok_task = a2a_send_text(&address, "list_assets");
    assert_eq!(ok_task["status"]["state"], json!("TASK_STATE_COMPLETED"));
    a2a.close();
}

#[test]
fn real_repo_local_config_is_discovered_from_a_subdirectory() {
    let sb = Sandbox::new();
    let skills = sb.root().join("repo/skills");
    fs::create_dir_all(skills.join("deploy")).unwrap();
    fs::write(
        skills.join("deploy/SKILL.md"),
        skill_document(
            "deploy",
            "Use when deploying a service.",
            "tags: [deploy]\n",
            "# Deploy\n\nDeploy a service with the repository-local configuration.",
        ),
    )
    .unwrap();
    let config = sb.root().join("repo/.arsenal.toml");
    write_file(
        &config,
        &format!(
            "[[sources]]\nkind = \"skill\"\npath = {}\n",
            toml_string(&skills.display().to_string())
        ),
    );
    let nested = sb.root().join("repo/services/api");
    fs::create_dir_all(&nested).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_arsenal"))
        .arg("list")
        .arg("--json")
        .current_dir(&nested)
        .env("HOME", sb.home())
        .env("XDG_CONFIG_HOME", sb.root().join("xdg-config"))
        .env("XDG_DATA_HOME", sb.root().join("xdg-data"))
        .env("XDG_CACHE_HOME", sb.root().join("xdg-cache"))
        .env_remove("ARSENAL_CONFIG")
        .output()
        .expect("run arsenal list");
    assert!(
        output.status.success(),
        "arsenal failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&output),
        stderr(&output)
    );
    let listed = parse_json(&output.stdout, &["list", "--json"]);
    assert_eq!(listed[0]["name"], json!("deploy"), "{listed}");
}

#[test]
fn real_bundled_catalog_works_over_cli_acp_and_a2a() {
    let sb = Sandbox::new();
    let repo_skills = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
    write_config(&sb, &[("skill", repo_skills)]);

    let listed = sb.json(&["list", "--json"]);
    let names: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|asset| asset["name"].as_str())
        .collect();
    assert_eq!(names.len(), 2, "{listed}");
    assert!(names.contains(&"discovery-skills"), "{listed}");
    assert!(names.contains(&"skill-creator"), "{listed}");

    let lint = sb.run_ok(&["lint", "--json", "--strict"]);
    assert!(stdout(&lint).trim().is_empty(), "{}", stdout(&lint));

    let mut acp = AcpClient::start(&sb);
    acp.initialize();
    let session = acp.new_session(&sb.workspace());
    let acp_list = acp.prompt_json(&session, "list_assets {\"kind\":\"skill\"}");
    assert_eq!(acp_list["total"], json!(2), "{acp_list}");
    let acp_suggest = acp.prompt_json(&session, "create a skill");
    assert!(
        acp_suggest["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["asset"]["name"] == json!("skill-creator")),
        "{acp_suggest}"
    );
    let acp_close = acp.close();
    assert!(acp_close.status.success(), "ACP failed: {acp_close:?}");

    let mut a2a = A2aClient::start(&sb);
    let address = a2a.address();
    let card = a2a_card(&address);
    assert_eq!(card["skills"].as_array().unwrap().len(), 2);
    let a2a_list = a2a_send_text(&address, "list_assets {\"kind\":\"skill\"}");
    assert_eq!(
        a2a_list["artifacts"][0]["parts"][0]["data"]["total"],
        json!(2),
        "{a2a_list}"
    );
    let a2a_suggest = a2a_send_text(&address, "discover skills before a task");
    assert!(
        a2a_suggest["artifacts"][0]["parts"][0]["data"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["asset"]["name"] == json!("discovery-skills")),
        "{a2a_suggest}"
    );
    a2a.close();
}
