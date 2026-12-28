//! End-to-end tests for the `arsenal mcp` stdio transport.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn start(config: &Path, skills: &Path) -> Self {
        Self::start_with(config, &[("skill", skills)], None)
    }

    fn start_with(config: &Path, roots: &[(&str, &Path)], home: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_arsenal"));
        command.arg("--config").arg(config);
        for (kind, path) in roots {
            command
                .arg("--root")
                .arg(format!("{kind}={}", path.display()));
        }
        if let Some(home) = home {
            command
                .env("HOME", home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("XDG_DATA_HOME", home.join(".local/share"));
        }
        let mut child = command
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn arsenal mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Mcp {
            child,
            stdin,
            stdout,
        }
    }

    fn send_line(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").expect("write request");
        self.stdin.flush().expect("flush request");
    }

    fn send(&mut self, message: &Value) {
        self.send_line(&message.to_string());
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).expect("read response") > 0,
            "server closed stdout"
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

    fn tool(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        let response = self.request(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(response["result"]["isError"], false, "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
            .expect("tool payload")
    }

    fn tool_error(&mut self, id: u64, name: &str, arguments: Value) -> String {
        let response = self.request(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(response["result"]["isError"], true, "{response}");
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn close(self) -> std::process::Output {
        drop(self.stdin);
        self.child.wait_with_output().expect("wait for server")
    }
}

#[test]
fn mcp_stdio_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut mcp = Mcp::start(&directory.path().join("config.toml"), &skills);

    let initialize = mcp.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "arsenal-test", "version": "1.0.0" }
        }),
    );
    assert_eq!(initialize["result"]["protocolVersion"], json!("2025-11-25"));
    assert_eq!(initialize["result"]["serverInfo"]["name"], json!("arsenal"));

    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    assert_eq!(mcp.request(2, "ping", json!({}))["result"], json!({}));

    let tools = mcp.request(3, "tools/list", json!({}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 19);

    let created = mcp.tool(
        4,
        "create_asset",
        json!({ "kind": "skill", "name": "Deploy", "description": "Deploy services" }),
    );
    let path = created["path"].as_str().unwrap().to_string();
    assert!(Path::new(&path).is_file());

    let listing = mcp.tool(5, "list_assets", json!({ "query": "deploy" }));
    assert_eq!(listing["total"], json!(1));

    let read = mcp.tool(6, "read_asset", json!({ "name": "deploy" }));
    assert!(
        read["content"]
            .as_str()
            .unwrap()
            .contains("Deploy services")
    );

    let updated = "---\nname: deploy\ndescription: Updated\n---\n\n# Updated\n";
    let written = mcp.tool(
        7,
        "write_asset",
        json!({ "path": path, "content": updated }),
    );
    assert_eq!(written["updated"], json!(true));
    let reread = mcp.tool(8, "read_asset", json!({ "name": "deploy" }));
    assert_eq!(reread["content"], json!(updated));

    let health = mcp.tool(9, "server_health", json!({}));
    assert_eq!(health["status"], json!("ok"));

    let resources = mcp.request(10, "resources/list", json!({}));
    let resources = resources["result"]["resources"].as_array().unwrap();
    let uri = resources
        .iter()
        .find(|resource| resource["name"].as_str().unwrap().ends_with("deploy"))
        .unwrap()["uri"]
        .as_str()
        .unwrap()
        .to_string();
    let resource = mcp.request(11, "resources/read", json!({ "uri": uri }));
    assert!(
        resource["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Updated")
    );

    let lint = mcp.tool(15, "lint_asset", json!({ "path": path }));
    assert_eq!(lint["valid"], json!(true));
    assert!(lint["warnings"].as_u64().unwrap() >= 1);

    let updated_again = "---\nname: deploy\ndescription: Updated again\n---\n\n# Updated\n\nThis body is long enough to avoid the short-body warning in the lint engine.\n";
    mcp.tool(
        16,
        "write_asset",
        json!({ "path": path, "content": updated_again }),
    );
    let versions = mcp.tool(17, "list_versions", json!({ "path": path }));
    assert!(versions["versions"].as_array().unwrap().len() >= 2);
    let diff = mcp.tool(18, "diff_version", json!({ "path": path, "from": 2 }));
    assert!(diff["diff"].as_str().unwrap().contains("Updated again"));

    let archive = skills.join("deploy.zip");
    let exported = mcp.tool(19, "export_asset", json!({ "path": path, "dest": archive }));
    assert!(Path::new(exported["path"].as_str().unwrap()).is_file());

    let imported = mcp.tool(
        20,
        "import_asset",
        json!({ "path": archive, "kind": "skill", "on_conflict": "rename" }),
    );
    assert_eq!(imported["failed"], json!(0));
    assert!(
        imported["imported"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["action"] == json!("renamed"))
    );

    mcp.send_line("{not json");
    let parse_error = mcp.recv();
    assert_eq!(parse_error["error"]["code"], json!(-32700));
    assert_eq!(parse_error["id"], Value::Null);
    assert_eq!(mcp.request(12, "ping", json!({}))["result"], json!({}));

    let unknown = mcp.request(13, "does/not/exist", json!({}));
    assert_eq!(unknown["error"]["code"], json!(-32601));

    let deleted = mcp.tool(14, "delete_asset", json!({ "path": path, "purge": true }));
    assert_eq!(deleted["deleted"], json!(true));
    assert!(!Path::new(&path).parent().unwrap().exists());

    let output = mcp.close();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn rename_asset_moves_skill_and_preserves_history() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut mcp = Mcp::start(&directory.path().join("config.toml"), &skills);
    mcp.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "arsenal-test", "version": "1.0.0" }
        }),
    );

    let created = mcp.tool(
        2,
        "create_asset",
        json!({ "kind": "skill", "name": "Deploy", "description": "Deploy services" }),
    );
    let old_path = created["path"].as_str().unwrap().to_string();
    let updated = "---\nname: deploy\ndescription: Updated\n---\n\n# Updated\n";
    mcp.tool(
        3,
        "write_asset",
        json!({ "path": old_path, "content": updated }),
    );

    let renamed = mcp.tool(
        4,
        "rename_asset",
        json!({ "path": old_path, "new_name": "Deploy V2" }),
    );
    assert_eq!(renamed["renamed"], json!(true));
    assert_eq!(renamed["name"], json!("deploy-v2"));
    let new_path = renamed["path"].as_str().unwrap();
    assert!(Path::new(new_path).is_file());
    assert!(!Path::new(&old_path).exists());
    let content = fs::read_to_string(new_path).unwrap();
    assert!(content.contains("name: deploy-v2"), "{content}");

    let versions = mcp.tool(5, "list_versions", json!({ "path": new_path }));
    assert!(versions["versions"].as_array().unwrap().len() >= 2);

    let error = mcp.tool_error(
        6,
        "rename_asset",
        json!({ "path": new_path, "new_name": "../escape" }),
    );
    assert!(error.contains("path separators"), "{error}");
    mcp.close();
}

#[test]
fn diff_version_shows_flat_asset_content() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut mcp = Mcp::start_with(
        &directory.path().join("config.toml"),
        &[("agent", &skills)],
        None,
    );

    let initial = "---\nname: review-agent\ndescription: Review code\n---\n\n# Review Agent\n\nInitial body.\n";
    let second = "---\nname: review-agent\ndescription: Review code\n---\n\n# Review Agent\n\nSecond revision body.\n";
    let third = "---\nname: review-agent\ndescription: Review code\n---\n\n# Review Agent\n\nThird revision marker.\n";
    let created = mcp.tool(
        1,
        "create_asset",
        json!({
            "kind": "agent",
            "name": "review-agent",
            "description": "Review code",
            "content": initial
        }),
    );
    let path = created["path"].as_str().unwrap().to_string();
    assert!(Path::new(&path).is_file());
    assert_eq!(
        Path::new(&path).extension().and_then(|ext| ext.to_str()),
        Some("md")
    );

    mcp.tool(2, "write_asset", json!({ "path": path, "content": second }));
    mcp.tool(3, "write_asset", json!({ "path": path, "content": third }));
    let versions = mcp.tool(4, "list_versions", json!({ "path": path }));
    assert!(versions["versions"].as_array().unwrap().len() >= 2);

    let diff = mcp.tool(5, "diff_version", json!({ "path": path, "from": 2 }));
    let text = diff["diff"].as_str().unwrap();
    assert!(text.contains("Third revision marker"), "{text}");
    assert!(!text.contains("redacted"), "{text}");
    assert!(mcp.close().status.success());
}

fn skill_document(name: &str, description: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n\nThis body is long enough to avoid the short-body lint warning in the lint engine.\n"
    )
}

fn write_skill_document(root: &Path, name: &str, description: &str, metadata: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    let document = format!(
        "---\nname: {name}\ndescription: {description}\n{metadata}---\n\n# {name}\n\nReview the workspace carefully and report actionable findings.\n"
    );
    fs::write(dir.join("SKILL.md"), document).unwrap();
}

#[test]
fn suggest_skills_context_ranks_language_and_principles() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    write_skill_document(
        &skills,
        "code-review",
        "Review code for bugs and general quality",
        "",
    );
    write_skill_document(
        &skills,
        "rust-security-review",
        "Review Rust code for security vulnerabilities and unsafe API misuse",
        "languages: [rust]\nprinciples: [security]\ntasks: [review]\napplies_to: [\"**/*.rs\"]\n",
    );
    write_skill_document(
        &skills,
        "rust-performance-review",
        "Review Rust code for performance bottlenecks and hot paths",
        "languages: [rust]\nprinciples: [performance]\ntasks: [review]\napplies_to: [\"**/*.rs\"]\n",
    );
    write_skill_document(
        &skills,
        "python-review",
        "Review Python code for security and quality issues",
        "languages: [python]\nprinciples: [security]\ntasks: [review]\napplies_to: [\"**/*.py\"]\n",
    );
    let mut mcp = Mcp::start(&directory.path().join("config.toml"), &skills);

    let ranked = mcp.tool(
        1,
        "suggest_skills",
        json!({
            "prompt": "review my code",
            "languages": ["rust"],
            "principles": ["security"],
            "paths": ["src/lib.rs"]
        }),
    );
    let results = ranked["results"].as_array().expect("results array");
    assert_eq!(results[0]["asset"]["name"], json!("rust-security-review"));
    assert_eq!(results[0]["confidence"], json!("high"));
    let matched: Vec<&str> = results[0]["matched"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for prefix in ["language:", "principle:", "glob:", "task:"] {
        assert!(
            matched.iter().any(|reason| reason.starts_with(prefix)),
            "missing {prefix} in {matched:?}"
        );
    }
    assert!(
        results
            .iter()
            .all(|item| item["asset"]["name"] != json!("python-review")),
        "python skill must be excluded: {results:?}"
    );
    let generic = results.last().expect("generic fallback");
    assert_eq!(generic["asset"]["name"], json!("code-review"));
    assert_eq!(generic["confidence"], json!("low"));
    assert!(
        generic["matched"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "fallback:generic"),
        "{generic}"
    );
    assert_eq!(ranked["best_confidence"], json!("high"));
    assert_eq!(ranked["confident"], json!(true));
    assert_eq!(ranked["context"]["languages"], json!(["rust"]));
    assert_eq!(ranked["context"]["principles"], json!(["security"]));
    assert_eq!(ranked["context"]["paths"], json!(["src/lib.rs"]));

    let performance = mcp.tool(
        2,
        "suggest_skills",
        json!({
            "prompt": "review my code",
            "languages": ["rust"],
            "principles": ["performance"]
        }),
    );
    assert_eq!(
        performance["results"][0]["asset"]["name"],
        json!("rust-performance-review")
    );
    assert_eq!(performance["results"][0]["confidence"], json!("high"));

    let detected = mcp.tool(
        3,
        "suggest_skills",
        json!({
            "prompt": "review my code",
            "paths": ["src/lib.rs"]
        }),
    );
    assert_eq!(detected["context"]["languages"], json!(["rust"]));
    assert_eq!(detected["context"]["paths"], json!(["src/lib.rs"]));
    assert!(mcp.close().status.success());

    let second = tempfile::tempdir().unwrap();
    let second_skills = second.path().join("skills");
    fs::create_dir_all(&second_skills).unwrap();
    write_skill_document(
        &second_skills,
        "code-review",
        "Review code for bugs and general quality",
        "",
    );
    write_skill_document(
        &second_skills,
        "rust-security-review",
        "Review Rust code for security vulnerabilities and unsafe API misuse",
        "languages: [rust]\nprinciples: [security]\ntasks: [review]\napplies_to: [\"**/*.rs\"]\n",
    );
    write_skill_document(
        &second_skills,
        "rust-performance-review",
        "Review Rust code for performance bottlenecks and hot paths",
        "languages: [rust]\nprinciples: [performance]\ntasks: [review]\napplies_to: [\"**/*.rs\"]\n",
    );
    let mut mcp = Mcp::start(&second.path().join("config.toml"), &second_skills);
    let python = mcp.tool(
        1,
        "suggest_skills",
        json!({
            "prompt": "review my code",
            "languages": ["python"]
        }),
    );
    let python_results = python["results"].as_array().unwrap();
    assert_eq!(python_results.len(), 1, "{python}");
    assert_eq!(python_results[0]["asset"]["name"], json!("code-review"));
    assert_eq!(python_results[0]["confidence"], json!("low"));
    assert!(
        python_results[0]["matched"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "fallback:generic")
    );
    assert_eq!(python["best_confidence"], json!("low"));
    assert_eq!(python["confident"], json!(false));
    assert_eq!(python["context"]["languages"], json!(["python"]));
    assert!(mcp.close().status.success());
}

#[test]
fn suggest_skills_ranks_matches() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills).unwrap();
    let mut mcp = Mcp::start(&directory.path().join("config.toml"), &skills);

    mcp.tool(
        1,
        "create_asset",
        json!({
            "kind": "skill",
            "name": "deploy-service",
            "description": "Deploy services safely with zero downtime",
            "content": skill_document("deploy-service", "Deploy services safely with zero downtime")
        }),
    );
    mcp.tool(
        2,
        "create_asset",
        json!({
            "kind": "skill",
            "name": "deploy-release",
            "description": "Deploy release artifacts",
            "content": skill_document("deploy-release", "Deploy release artifacts")
        }),
    );
    mcp.tool(
        3,
        "create_asset",
        json!({
            "kind": "skill",
            "name": "write-docs",
            "description": "Write documentation",
            "content": skill_document("write-docs", "Write documentation")
        }),
    );

    let results = mcp.tool(
        4,
        "suggest_skills",
        json!({ "prompt": "deploy service safely" }),
    );
    assert!(results["total"].as_u64().unwrap() >= 1);
    let first = &results["results"][0];
    assert_eq!(first["asset"]["name"], json!("deploy-service"));
    assert!(first["score"].as_i64().unwrap() > 0);
    let matched = first["matched"].as_array().unwrap();
    assert!(
        matched
            .iter()
            .any(|reason| reason.as_str().unwrap().starts_with("name:")),
        "{matched:?}"
    );

    let limited = mcp.tool(
        5,
        "suggest_skills",
        json!({ "prompt": "deploy service", "limit": 1 }),
    );
    assert_eq!(limited["results"].as_array().unwrap().len(), 1);
    assert_eq!(limited["total"].as_u64().unwrap(), 2);

    let filtered = mcp.tool(
        6,
        "suggest_skills",
        json!({ "prompt": "deploy service", "kind": "command" }),
    );
    assert_eq!(filtered["total"], json!(0));
    assert_eq!(filtered["results"].as_array().unwrap().len(), 0);
    assert!(mcp.close().status.success());
}

#[test]
fn integration_selector_resolves_and_rejects_invalid_targets() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let omp_skills = home.join(".omp/agent/skills");
    let claude_skills = home.join(".claude/skills");
    fs::create_dir_all(&omp_skills).unwrap();
    fs::create_dir_all(&claude_skills).unwrap();
    let mut mcp = Mcp::start_with(
        &directory.path().join("config.toml"),
        &[("skill", &omp_skills), ("skill", &claude_skills)],
        Some(&home),
    );

    let created = mcp.tool(
        1,
        "create_asset",
        json!({
            "kind": "skill",
            "name": "integration-skill",
            "description": "Created via integration selector",
            "content": skill_document("integration-skill", "Created via integration selector"),
            "integration": "omp"
        }),
    );
    let path = created["path"].as_str().unwrap();
    assert!(Path::new(path).is_file());
    assert_eq!(
        Path::new(path).parent().unwrap(),
        omp_skills.join("integration-skill")
    );

    let before = mcp.tool(
        2,
        "list_assets",
        json!({ "kind": "skill", "query": "integration-skill" }),
    );
    assert_eq!(before["total"], json!(1));

    let synced = mcp.tool(
        3,
        "sync_asset",
        json!({
            "name": "integration-skill",
            "kind": "skill",
            "integrations": ["claude"],
            "dry_run": true
        }),
    );
    assert_eq!(synced["dry_run"], json!(true));
    assert_eq!(synced["planned"], json!(1));
    assert_eq!(synced["items"][0]["action"], json!("dry-run"));
    assert!(
        synced["items"][0]["target"]["root"]
            .as_str()
            .unwrap()
            .contains(".claude")
    );

    let both = mcp.tool_error(
        4,
        "create_asset",
        json!({
            "kind": "skill",
            "name": "conflict",
            "dest": omp_skills.display().to_string(),
            "integration": "omp"
        }),
    );
    assert!(both.contains("either"), "{both}");

    let unknown = mcp.tool_error(
        5,
        "create_asset",
        json!({ "kind": "skill", "name": "x", "integration": "nope" }),
    );
    assert!(unknown.contains("unknown integration"), "{unknown}");
    assert!(unknown.contains("omp"), "{unknown}");

    let unsupported = mcp.tool_error(
        6,
        "create_asset",
        json!({ "kind": "rule", "name": "x", "integration": "pi" }),
    );
    assert!(unsupported.contains("does not support"), "{unsupported}");

    let no_user_root = mcp.tool_error(
        7,
        "import_asset",
        json!({ "path": "/tmp/unused", "kind": "skill", "integration": "github" }),
    );
    assert!(no_user_root.contains("no user-level"), "{no_user_root}");

    let unconfigured = mcp.tool_error(
        8,
        "create_asset",
        json!({ "kind": "agent", "name": "x", "integration": "omp" }),
    );
    assert!(unconfigured.contains("not a configured"), "{unconfigured}");

    let import_both = mcp.tool_error(
        9,
        "import_asset",
        json!({
            "path": "/tmp/unused",
            "kind": "skill",
            "dest": omp_skills.display().to_string(),
            "integration": "omp"
        }),
    );
    assert!(import_both.contains("either"), "{import_both}");

    let install_both = mcp.tool_error(
        10,
        "install_asset",
        json!({
            "url": "https://github.com/owner/repo",
            "kind": "skill",
            "dest": omp_skills.display().to_string(),
            "integration": "omp"
        }),
    );
    assert!(install_both.contains("either"), "{install_both}");

    assert!(mcp.close().status.success());
}

#[test]
fn list_duplicates_reports_identical_assets() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("skills-a");
    let second = directory.path().join("skills-b");
    fs::create_dir_all(&first).unwrap();
    fs::create_dir_all(&second).unwrap();
    let content = skill_document("duplicate-skill", "Identical content");
    fs::write(first.join("duplicate-skill.md"), &content).unwrap();
    fs::write(second.join("duplicate-skill.md"), &content).unwrap();
    let mut mcp = Mcp::start_with(
        &directory.path().join("config.toml"),
        &[("skill", &first), ("skill", &second)],
        None,
    );

    let duplicates = mcp.tool(1, "list_duplicates", json!({ "kind": "skill" }));
    assert_eq!(duplicates["count"], json!(1));
    let groups = duplicates["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["kind"], json!("skill"));
    assert_eq!(groups[0]["assets"].as_array().unwrap().len(), 2);
    assert!(!groups[0]["hash"].as_str().unwrap().is_empty());

    let none = mcp.tool(2, "list_duplicates", json!({ "kind": "agent" }));
    assert_eq!(none["count"], json!(0));
    assert_eq!(none["groups"].as_array().unwrap().len(), 0);
    assert!(mcp.close().status.success());
}

#[test]
fn sync_asset_dry_run_and_real_copy() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let source = directory.path().join("skills-source");
    let target = directory.path().join("skills-target");
    let outside = directory.path().join("outside");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let mut mcp = Mcp::start_with(
        &directory.path().join("config.toml"),
        &[("skill", &source), ("skill", &target)],
        Some(&home),
    );

    let content = skill_document("sync-me", "Synchronize me");
    let created = mcp.tool(
        1,
        "create_asset",
        json!({
            "kind": "skill",
            "name": "sync-me",
            "description": "Synchronize me",
            "content": content,
            "dest": source.display().to_string()
        }),
    );
    let source_path = created["path"].as_str().unwrap().to_string();

    let dry = mcp.tool(
        2,
        "sync_asset",
        json!({
            "name": "sync-me",
            "kind": "skill",
            "dest": target.display().to_string(),
            "dry_run": true
        }),
    );
    assert_eq!(dry["kind"], json!("skill"));
    assert_eq!(dry["dry_run"], json!(true));
    assert_eq!(dry["planned"], json!(1));
    assert_eq!(dry["synced"], json!(0));
    assert_eq!(dry["items"][0]["action"], json!("dry-run"));
    assert!(!target.join("sync-me/SKILL.md").exists());

    let saved = mcp.tool(
        3,
        "sync_asset",
        json!({
            "name": "sync-me",
            "kind": "skill",
            "dest": [target.display().to_string()],
            "conflict": "skip"
        }),
    );
    assert_eq!(saved["dry_run"], json!(false));
    assert_eq!(saved["synced"], json!(1));
    assert_eq!(saved["failed"], json!(0));
    assert_eq!(saved["items"][0]["action"], json!("synced"));
    assert_eq!(
        fs::read_to_string(target.join("sync-me/SKILL.md")).unwrap(),
        content
    );

    let rejected = mcp.tool_error(
        4,
        "sync_asset",
        json!({
            "path": source_path,
            "kind": "skill",
            "dest": outside.display().to_string()
        }),
    );
    assert!(rejected.contains("not a configured"), "{rejected}");

    let unknown = mcp.tool_error(
        5,
        "sync_asset",
        json!({
            "path": source_path,
            "kind": "skill",
            "integrations": ["nope"]
        }),
    );
    assert!(unknown.contains("unknown integration"), "{unknown}");

    let missing_targets = mcp.tool_error(
        6,
        "sync_asset",
        json!({ "path": source_path, "kind": "skill" }),
    );
    assert!(
        missing_targets.contains("at least one"),
        "{missing_targets}"
    );

    assert!(mcp.close().status.success());
}

#[test]
fn server_health_reports_bundled_skills() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let skills = home.join(".omp/agent/skills");
    let installed = skills.join("discovery-skills/SKILL.md");
    fs::create_dir_all(installed.parent().unwrap()).unwrap();
    fs::write(&installed, "old bundled skill content").unwrap();
    let mut mcp = Mcp::start_with(
        &directory.path().join("config.toml"),
        &[("skill", &skills)],
        Some(&home),
    );

    let health = mcp.tool(1, "server_health", json!({}));
    assert_eq!(health["status"], json!("ok"));
    let bundled = health["bundled_skills"].as_array().unwrap();
    assert_eq!(bundled.len(), 2, "{health}");
    let discovery = bundled
        .iter()
        .find(|skill| skill["name"] == json!("discovery-skills"))
        .expect("bundled skill entry");
    let installations = discovery["installations"].as_array().unwrap();
    let omp = installations
        .iter()
        .find(|entry| entry["integration"] == json!("OMP"))
        .expect("OMP installation entry");
    assert_eq!(omp["root"], json!("~/.omp/agent/skills"));
    assert_eq!(omp["status"], json!("outdated"));
    assert!(
        Path::new(omp["path"].as_str().unwrap())
            .canonicalize()
            .unwrap()
            .starts_with(home.canonicalize().unwrap())
    );
    assert!(installations.iter().all(|entry| {
        matches!(
            entry["status"].as_str(),
            Some("missing" | "current" | "outdated")
        )
    }));
    let creator = bundled
        .iter()
        .find(|skill| skill["name"] == json!("skill-creator"))
        .expect("skill-creator entry");
    let creator_installations = creator["installations"].as_array().unwrap();
    let creator_omp = creator_installations
        .iter()
        .find(|entry| entry["integration"] == json!("OMP"))
        .expect("OMP skill-creator installation entry");
    assert_eq!(creator_omp["root"], json!("~/.omp/agent/skills"));
    assert_eq!(creator_omp["status"], json!("missing"));
    assert!(creator_installations.iter().all(|entry| {
        matches!(
            entry["status"].as_str(),
            Some("missing" | "current" | "outdated")
        )
    }));
    assert!(mcp.close().status.success());
}

#[test]
fn list_sources_and_health_hide_missing_labeled_sources_by_default() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let active = directory.path().join("active-skills");
    fs::create_dir_all(&active).unwrap();
    let custom_missing = directory.path().join("custom-missing");
    let config_path = directory.path().join("config.toml");
    let write_config = |show_missing: bool| {
        fs::write(
            &config_path,
            format!(
                "[behavior]\nshow_missing_sources = {show_missing}\n\n\
                 [[sources]]\nkind = \"skill\"\npath = \"{}\"\n\n\
                 [[sources]]\nkind = \"skill\"\npath = \"{}\"\n\n\
                 [[sources]]\nkind = \"skill\"\npath = \"~/.pi/agent/skills\"\nlabel = \"Pi\"\n",
                active.display(),
                custom_missing.display(),
            ),
        )
        .unwrap();
    };

    write_config(false);
    let mut mcp = Mcp::start_with(&config_path, &[], Some(&home));
    let listed = mcp.tool(1, "list_sources", json!({}));
    let sources = listed["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2, "{listed}");
    assert!(
        sources
            .iter()
            .any(|source| source["path"] == json!(active.display().to_string()))
    );
    assert!(
        sources
            .iter()
            .any(|source| source["path"] == json!(custom_missing.display().to_string()))
    );
    assert!(sources.iter().all(|source| source["label"] != json!("Pi")));

    let health = mcp.tool(2, "server_health", json!({}));
    assert_eq!(health["sources_total"], json!(2));
    assert_eq!(health["sources"].as_array().unwrap().len(), 2);
    assert_eq!(health["sources_active"], json!(1));
    assert!(mcp.close().status.success());

    write_config(true);
    let mut mcp = Mcp::start_with(&config_path, &[], Some(&home));
    let listed = mcp.tool(1, "list_sources", json!({}));
    let sources = listed["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 3, "{listed}");
    let pi = sources
        .iter()
        .find(|source| source["label"] == json!("Pi"))
        .expect("labeled missing source shown");
    assert_eq!(pi["path"], json!("~/.pi/agent/skills"));
    assert_eq!(pi["exists"], json!(false));

    let health = mcp.tool(2, "server_health", json!({}));
    assert_eq!(health["sources_total"], json!(3));
    assert_eq!(health["sources"].as_array().unwrap().len(), 3);
    assert_eq!(health["sources_active"], json!(1));
    assert!(mcp.close().status.success());
}

#[test]
fn install_bundled_skill_adds_source_and_updates_bundled_files() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let config_path = directory.path().join("config.toml");
    let mut mcp = Mcp::start_with(&config_path, &[], Some(&home));

    let tools = mcp.request(1, "tools/list", json!({}));
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == json!("install_bundled_skill"))
        .expect("install_bundled_skill tool");
    assert_eq!(tool["inputSchema"]["required"], json!(["integration"]));
    assert!(tool["inputSchema"]["properties"].get("dest").is_none());
    assert_eq!(
        tool["inputSchema"]["properties"]["force"]["default"],
        json!(false)
    );

    let before_sources = mcp.tool(2, "list_sources", json!({}));
    assert!(
        before_sources["sources"]
            .as_array()
            .unwrap()
            .iter()
            .all(|source| source["label"] != json!("Pi"))
    );

    let installed = mcp.tool(3, "install_bundled_skill", json!({ "integration": "pi" }));
    assert_eq!(installed["integration"], json!("Pi"));
    assert_eq!(installed["root"], json!("~/.pi/agent/skills"));
    assert_eq!(installed["source_added"], json!(true));
    let installed_skills = installed["skills"].as_array().unwrap();
    assert_eq!(installed_skills.len(), 2, "{installed}");
    let skill = &installed["skills"][0];
    assert_eq!(skill["name"], json!("discovery-skills"));
    assert_eq!(skill["status_before"], json!("missing"));
    assert_eq!(skill["status_after"], json!("current"));
    let path = Path::new(skill["path"].as_str().unwrap());
    assert_eq!(
        path,
        home.join(".pi/agent/skills/discovery-skills/SKILL.md")
    );
    assert!(path.is_file());
    let original = fs::read_to_string(path).unwrap();
    assert!(!original.is_empty());
    let creator = installed_skills
        .iter()
        .find(|skill| skill["name"] == json!("skill-creator"))
        .expect("installed skill-creator");
    assert_eq!(creator["status_before"], json!("missing"));
    assert_eq!(creator["status_after"], json!("current"));
    let creator_path = Path::new(creator["path"].as_str().unwrap());
    assert_eq!(
        creator_path,
        home.join(".pi/agent/skills/skill-creator/SKILL.md")
    );
    assert!(creator_path.is_file());
    assert!(!fs::read_to_string(creator_path).unwrap().is_empty());
    let overlay = config_path.with_file_name("config.sources.toml");
    let overlay_text = fs::read_to_string(&overlay).unwrap();
    assert!(
        overlay_text.contains("~/.pi/agent/skills"),
        "{overlay_text}"
    );
    assert!(overlay_text.contains("label = \"Pi\""), "{overlay_text}");

    let after_sources = mcp.tool(4, "list_sources", json!({}));
    let pi_sources: Vec<_> = after_sources["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|source| source["label"] == json!("Pi"))
        .collect();
    assert_eq!(pi_sources.len(), 1, "{after_sources}");
    assert_eq!(pi_sources[0]["path"], json!("~/.pi/agent/skills"));

    let skipped = mcp.tool(5, "install_bundled_skill", json!({ "integration": "pi" }));
    assert_eq!(skipped["source_added"], json!(false));
    assert_eq!(skipped["skills"].as_array().unwrap().len(), 2);
    assert_eq!(skipped["skills"][0]["status_before"], json!("current"));
    assert_eq!(skipped["skills"][0]["status_after"], json!("current"));
    let skipped_creator = skipped["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == json!("skill-creator"))
        .expect("skipped skill-creator");
    assert_eq!(skipped_creator["status_before"], json!("current"));
    assert_eq!(skipped_creator["status_after"], json!("current"));
    let source_count = mcp.tool(6, "list_sources", json!({}))["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|source| source["label"] == json!("Pi"))
        .count();
    assert_eq!(source_count, 1);

    fs::write(path, "stale bundled skill").unwrap();
    let updated = mcp.tool(7, "install_bundled_skill", json!({ "integration": "pi" }));
    assert_eq!(updated["source_added"], json!(false));
    assert_eq!(updated["skills"].as_array().unwrap().len(), 2);
    assert_eq!(updated["skills"][0]["status_before"], json!("outdated"));
    assert_eq!(updated["skills"][0]["status_after"], json!("current"));
    let updated_creator = updated["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == json!("skill-creator"))
        .expect("updated skill-creator");
    assert_eq!(updated_creator["status_before"], json!("current"));
    assert_eq!(updated_creator["status_after"], json!("current"));
    assert_eq!(fs::read_to_string(path).unwrap(), original);

    let current_mtime = fs::metadata(path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    let forced = mcp.tool(
        8,
        "install_bundled_skill",
        json!({ "integration": "pi", "force": true }),
    );
    assert_eq!(forced["skills"].as_array().unwrap().len(), 2);
    assert_eq!(forced["skills"][0]["status_before"], json!("current"));
    assert_eq!(forced["skills"][0]["status_after"], json!("current"));
    let forced_mtime = fs::metadata(path).unwrap().modified().unwrap();
    assert_ne!(
        forced_mtime, current_mtime,
        "force should rewrite current files"
    );

    let unknown = mcp.tool_error(9, "install_bundled_skill", json!({ "integration": "nope" }));
    assert!(unknown.contains("unknown integration"), "{unknown}");
    let no_user_base = mcp.tool_error(
        10,
        "install_bundled_skill",
        json!({ "integration": "github" }),
    );
    assert!(no_user_base.contains("no user-level"), "{no_user_base}");
    let destination = mcp.tool_error(
        11,
        "install_bundled_skill",
        json!({ "integration": "pi", "dest": home.join("elsewhere").display().to_string() }),
    );
    assert!(destination.contains("not accepted"), "{destination}");
    let missing = mcp.tool_error(12, "install_bundled_skill", json!({}));
    assert!(missing.contains("required"), "{missing}");

    assert!(mcp.close().status.success());
}
