//! Real TUI scenarios driven through a PTY against the compiled `arsenal`
//! binary.

#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use regex::Regex;
use tempfile::TempDir;
use wait_timeout::ChildExt;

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
            dir.path().join("catalog/skills"),
            dir.path().join("catalog/agents"),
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

    fn skills(&self) -> PathBuf {
        self.root().join("catalog/skills")
    }

    fn agents(&self) -> PathBuf {
        self.root().join("catalog/agents")
    }

    fn write_config(&self, skills: bool, agents: bool) {
        let mut text = String::new();
        if skills {
            text.push_str(&format!(
                "[[sources]]\nkind = \"skill\"\npath = {}\n\n",
                toml_string(&self.skills().display().to_string())
            ));
        }
        if agents {
            text.push_str(&format!(
                "[[sources]]\nkind = \"agent\"\npath = {}\n",
                toml_string(&self.agents().display().to_string())
            ));
        }
        write_file(&self.config_path(), &text);
    }
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn write_skill(sandbox: &Sandbox, name: &str, description: &str, body: &str) {
    write_file(
        &sandbox.skills().join(name).join("SKILL.md"),
        &format!("---\nname: {name}\ndescription: {description}\ntags: [{name}]\n---\n\n{body}\n"),
    );
}

fn write_agent(sandbox: &Sandbox, name: &str, description: &str, body: &str) {
    write_file(
        &sandbox.agents().join(format!("{name}.md")),
        &format!(
            "---\nname: {name}\ndescription: {description}\ntags: [security]\ntools: [read, grep]\nmodel: inherit\n---\n\n{body}\n"
        ),
    );
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn strip_ansi(input: &str) -> String {
    let re = Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").expect("ANSI regex");
    re.replace_all(input, "").into_owned()
}

fn run_tui(sandbox: &Sandbox, extra_args: &[&str], steps: &[(&str, u64)]) -> Output {
    let mut argv: Vec<String> = vec![
        env!("CARGO_BIN_EXE_arsenal").to_string(),
        "--config".into(),
        sandbox.config_path().display().to_string(),
    ];
    argv.extend(extra_args.iter().map(|arg| (*arg).to_string()));
    let inner = argv
        .iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let script_command = format!("stty rows 40 cols 140; exec {inner}");

    let mut command = Command::new("script");
    command.current_dir(sandbox.workspace());
    command.env("HOME", sandbox.home());
    command.env("XDG_CONFIG_HOME", sandbox.root().join("xdg-config"));
    command.env("XDG_DATA_HOME", sandbox.root().join("xdg-data"));
    command.env("XDG_CACHE_HOME", sandbox.root().join("xdg-cache"));
    command.env("TERM", "xterm-256color");
    command.env_remove("ARSENAL_CONFIG");
    command.env_remove("ARSENAL_A2A_TOKEN");
    command.env_remove("VISUAL");
    command.env_remove("EDITOR");
    #[cfg(target_os = "macos")]
    command
        .arg("-q")
        .arg("-e")
        .arg("/dev/null")
        .arg("sh")
        .arg("-c")
        .arg(&script_command);
    #[cfg(not(target_os = "macos"))]
    command
        .arg("-q")
        .arg("-e")
        .arg("-c")
        .arg(&script_command)
        .arg("/dev/null");
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().expect("spawn arsenal TUI");
    let mut stdin = child.stdin.take().expect("TUI stdin");
    let stdout = child.stdout.take().expect("TUI stdout");
    let stderr = child.stderr.take().expect("TUI stderr");
    let steps: Vec<(Vec<u8>, u64)> = steps
        .iter()
        .map(|(keys, delay)| (keys.as_bytes().to_vec(), *delay))
        .collect();
    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(600));
        for (keys, delay) in steps {
            let _ = stdin.write_all(&keys);
            let _ = stdin.flush();
            thread::sleep(Duration::from_millis(delay));
        }
        drop(stdin);
    });
    let stdout_reader = thread::spawn(move || {
        let mut text = String::new();
        let mut reader = stdout;
        let _ = reader.read_to_string(&mut text);
        text
    });
    let stderr_reader = thread::spawn(move || {
        let mut text = String::new();
        let mut reader = stderr;
        let _ = reader.read_to_string(&mut text);
        text
    });
    let status = match child
        .wait_timeout(Duration::from_secs(8))
        .expect("wait for TUI")
    {
        Some(status) => status,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = writer.join();
            let stdout = stdout_reader.join().unwrap_or_default();
            let stderr = stderr_reader.join().unwrap_or_default();
            panic!(
                "TUI did not exit within 8 seconds\nstdout:\n{}\nstderr:\n{}",
                strip_ansi(&stdout),
                stderr
            );
        }
    };
    let _ = writer.join();
    let stdout = stdout_reader.join().expect("stdout reader");
    let stderr = stderr_reader.join().expect("stderr reader");
    Output {
        status,
        stdout: stdout.into_bytes(),
        stderr: stderr.into_bytes(),
    }
}

fn write_team_catalog(sandbox: &Sandbox) {
    write_skill(
        sandbox,
        "deploy-service",
        "Deploy services safely",
        "# Deploy Service\n\nRun the preflight script and verify the health endpoint before shifting traffic.",
    );
    write_skill(
        sandbox,
        "rust-review",
        "Review Rust code for safety",
        "# Rust Review\n\nInspect unsafe blocks, trust boundaries, and error handling.",
    );
    write_agent(
        sandbox,
        "security-reviewer",
        "Reviews changes for security issues",
        "# Security Reviewer\n\nInspect the requested diff and report findings by severity.",
    );
}

#[test]
fn tui_renders_real_catalog_and_preview() {
    let sandbox = Sandbox::new();
    write_team_catalog(&sandbox);
    sandbox.write_config(true, true);
    let output = run_tui(&sandbox, &[], &[("q", 200)]);
    assert!(
        output.status.success(),
        "TUI failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let screen = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(screen.contains("ARSENAL"), "{screen}");
    assert!(screen.contains("3/3"), "{screen}");
    assert!(screen.contains("deploy-service"), "{screen}");
    assert!(screen.contains("rust-review"), "{screen}");
    assert!(screen.contains("security-reviewer"), "{screen}");
    assert!(screen.contains("preflight"), "{screen}");
}

#[test]
fn tui_initial_query_filters_the_catalog() {
    let sandbox = Sandbox::new();
    write_team_catalog(&sandbox);
    sandbox.write_config(true, true);
    let output = run_tui(&sandbox, &["--query", "deploy"], &[("q", 200)]);
    assert!(
        output.status.success(),
        "TUI failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let screen = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(screen.contains("1/3"), "{screen}");
    assert!(screen.contains("deploy-service"), "{screen}");
    assert!(!screen.contains("rust-review"), "{screen}");
    assert!(!screen.contains("security-reviewer"), "{screen}");
}

#[test]
fn tui_search_sources_and_help_work_interactively() {
    let sandbox = Sandbox::new();
    write_team_catalog(&sandbox);
    sandbox.write_config(true, true);
    let output = run_tui(
        &sandbox,
        &[],
        &[
            ("/deploy\r", 350),
            ("6", 350),
            ("?", 350),
            ("q", 250),
            ("q", 200),
        ],
    );
    assert!(
        output.status.success(),
        "TUI failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let screen = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(screen.contains("Sources 2"), "{screen}");
    assert!(screen.contains("Keymap & commands"), "{screen}");
    assert!(screen.contains("deploy-service"), "{screen}");
}

#[test]
fn tui_renames_the_selected_skill() {
    let sandbox = Sandbox::new();
    write_skill(
        &sandbox,
        "deploy-service",
        "Deploy services safely",
        "# Deploy Service\n\nRun the preflight script and verify the health endpoint.",
    );
    sandbox.write_config(true, false);
    let output = run_tui(&sandbox, &[], &[("rrenamed-skill\r", 500), ("q", 200)]);
    assert!(
        output.status.success(),
        "TUI failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let screen = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(screen.contains("Renamed skill"), "{screen}");
    assert!(!sandbox.skills().join("deploy-service").exists());
    let renamed = sandbox.skills().join("renamed-skill/SKILL.md");
    assert!(renamed.is_file());
    assert!(
        fs::read_to_string(renamed)
            .unwrap()
            .contains("name: renamed-skill")
    );
}

#[test]
fn tui_creates_and_deletes_a_skill() {
    let sandbox = Sandbox::new();
    write_skill(
        &sandbox,
        "deploy-service",
        "Deploy services safely",
        "# Deploy Service\n\nRun the preflight script and verify the health endpoint.",
    );
    sandbox.write_config(true, false);
    let output = run_tui(
        &sandbox,
        &[],
        &[
            ("aincident-runbook\tHandle production incidents\r", 500),
            ("d", 150),
            ("y", 400),
            ("q", 200),
        ],
    );
    assert!(
        output.status.success(),
        "TUI failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let screen = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(screen.contains("Created skill"), "{screen}");
    assert!(screen.contains("incident-runbook"), "{screen}");
    assert!(!sandbox.skills().join("incident-runbook").exists());

    let trash = sandbox.root().join("xdg-data/arsenal/trash");
    let mut found = false;
    for entry in fs::read_dir(&trash).expect("trash directory") {
        for item in fs::read_dir(entry.unwrap().path()).unwrap() {
            if item.unwrap().file_name() == "incident-runbook" {
                found = true;
            }
        }
    }
    assert!(found, "created skill should be moved to trash");
}
