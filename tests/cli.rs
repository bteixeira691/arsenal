use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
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
        ] {
            fs::create_dir_all(path).expect("create sandbox dir");
        }
        Self { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn config_path(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }

    fn command(&self, args: &[&str], envs: &[(&str, &str)]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_arsenal"));
        cmd.current_dir(self.dir.path());
        cmd.env("HOME", self.home());
        cmd.env("XDG_CONFIG_HOME", self.dir.path().join("xdg-config"));
        cmd.env("XDG_DATA_HOME", self.dir.path().join("xdg-data"));
        cmd.env("XDG_CACHE_HOME", self.dir.path().join("xdg-cache"));
        cmd.env_remove("ARSENAL_CONFIG");
        cmd.env_remove("VISUAL");
        cmd.env_remove("EDITOR");
        for (key, value) in envs {
            cmd.env(key, value);
        }
        cmd.arg("--config").arg(self.config_path());
        cmd.args(args);
        cmd
    }

    fn run_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        self.command(args, envs)
            .output()
            .expect("run arsenal binary")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_env(args, &[])
    }

    fn run_ok_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let output = self.run_env(args, envs);
        assert_success(&output, args);
        output
    }

    fn run_ok(&self, args: &[&str]) -> Output {
        self.run_ok_env(args, &[])
    }

    fn run_fail(&self, args: &[&str]) -> Output {
        let output = self.run(args);
        assert!(
            !output.status.success(),
            "expected failure for {args:?}\nstdout:\n{}\nstderr:\n{}",
            stdout(&output),
            stderr(&output)
        );
        output
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.run_ok(args);
        parse_json(&output.stdout, args)
    }

    #[cfg(unix)]
    fn run_pty(&self, args: &[&str], input: &str) -> Output {
        use std::io::Write as _;
        use std::process::Stdio;

        fn shell_quote(value: &str) -> String {
            format!("'{}'", value.replace('\'', "'\\''"))
        }
        let mut argv: Vec<String> = vec![
            env!("CARGO_BIN_EXE_arsenal").to_string(),
            "--config".into(),
            self.config_path().display().to_string(),
        ];
        argv.extend(args.iter().map(|arg| (*arg).to_string()));
        let inner = argv
            .iter()
            .map(|arg| shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        let mut cmd = Command::new("script");
        cmd.current_dir(self.root());
        cmd.env("HOME", self.home());
        cmd.env("XDG_CONFIG_HOME", self.dir.path().join("xdg-config"));
        cmd.env("XDG_DATA_HOME", self.dir.path().join("xdg-data"));
        cmd.env("XDG_CACHE_HOME", self.dir.path().join("xdg-cache"));
        cmd.env_remove("ARSENAL_CONFIG");
        cmd.env_remove("VISUAL");
        cmd.env_remove("EDITOR");
        #[cfg(target_os = "macos")]
        cmd.arg("-q")
            .arg("-e")
            .arg("/dev/null")
            .arg("sh")
            .arg("-c")
            .arg(inner);
        #[cfg(not(target_os = "macos"))]
        cmd.arg("-q")
            .arg("-e")
            .arg("-c")
            .arg(inner)
            .arg("/dev/null");
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn pty via script");
        let mut stdin = child.stdin.take().expect("piped stdin");
        stdin.write_all(input.as_bytes()).expect("write pty input");
        stdin.flush().expect("flush pty input");
        #[cfg(target_os = "macos")]
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(stdin);
        child.wait_with_output().expect("wait for pty command")
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_success(output: &Output, args: &[&str]) {
    if !output.status.success() {
        panic!(
            "arsenal {args:?} failed with {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            stdout(output),
            stderr(output)
        );
    }
}

fn parse_json(bytes: &[u8], args: &[&str]) -> Value {
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("parse JSON from {args:?}: {error}\nstdout:\n{text}"))
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn toml_path(path: &Path) -> String {
    toml_string(&path.display().to_string())
}

fn skill_markdown(name: &str, description: &str, body: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: {description}\ntags: [test]\n---\n\n# {name}\n\n{body}\n"
    )
}

fn write_bundle(root: &Path, dir: &str, skill: &str, reference: &str) -> PathBuf {
    let bundle = root.join(dir);
    fs::create_dir_all(bundle.join("references")).expect("create skill bundle");
    fs::write(bundle.join("SKILL.md"), skill).expect("write SKILL.md");
    fs::write(bundle.join("references/guide.md"), reference).expect("write reference");
    bundle.join("SKILL.md")
}

fn write_context_skill(root: &Path, name: &str, description: &str, metadata: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).expect("create skill dir");
    let document = format!(
        "---\nname: {name}\ndescription: {description}\n{metadata}---\n\n# {name}\n\nReview the workspace carefully and report actionable findings.\n"
    );
    fs::write(dir.join("SKILL.md"), document).expect("write SKILL.md");
}

fn setup_context_skills(sb: &Sandbox) -> PathBuf {
    let skills_root = sb.root().join("skills");
    let config = format!(
        "[[sources]]\nkind = \"skill\"\npath = {}\n",
        toml_path(&skills_root)
    );
    fs::write(sb.config_path(), config).unwrap();
    write_context_skill(
        &skills_root,
        "code-review",
        "Review code for bugs and general quality",
        "",
    );
    write_context_skill(
        &skills_root,
        "rust-security-review",
        "Review Rust code for security vulnerabilities and unsafe API misuse",
        "languages: [rust]\nprinciples: [security]\ntasks: [review]\napplies_to: [\"**/*.rs\"]\n",
    );
    write_context_skill(
        &skills_root,
        "rust-performance-review",
        "Review Rust code for performance bottlenecks and hot paths",
        "languages: [rust]\nprinciples: [performance]\ntasks: [review]\napplies_to: [\"**/*.rs\"]\n",
    );
    write_context_skill(
        &skills_root,
        "python-review",
        "Review Python code for security and quality issues",
        "languages: [python]\nprinciples: [security]\ntasks: [review]\napplies_to: [\"**/*.py\"]\n",
    );
    skills_root
}

fn matched_strings(item: &Value) -> Vec<&str> {
    item["matched"]
        .as_array()
        .expect("matched array")
        .iter()
        .filter_map(Value::as_str)
        .collect()
}

#[test]
fn suggest_context_ranks_language_principle_and_paths() {
    let sb = Sandbox::new();
    setup_context_skills(&sb);

    let ranked = sb.json(&[
        "suggest",
        "review",
        "my",
        "code",
        "--language",
        "rust",
        "--principle",
        "security",
        "--path",
        "src/lib.rs",
        "--json",
    ]);
    let items = ranked.as_array().expect("suggest array");
    assert_eq!(items[0]["name"], "rust-security-review", "{items:?}");
    assert_eq!(items[0]["confidence"], "high");
    let matched = matched_strings(&items[0]);
    for prefix in ["language:", "principle:", "glob:", "task:"] {
        assert!(
            matched.iter().any(|reason| reason.starts_with(prefix)),
            "missing {prefix} in {matched:?}"
        );
    }
    assert!(matched.contains(&"language:rust"), "{matched:?}");
    assert!(matched.contains(&"principle:security"), "{matched:?}");
    assert!(
        items.iter().all(|item| item["name"] != "python-review"),
        "python skill must be excluded for rust context: {items:?}"
    );
    let generic = items.last().expect("generic fallback");
    assert_eq!(generic["name"], "code-review");
    assert_eq!(generic["confidence"], "low");
    assert!(
        matched_strings(generic).contains(&"fallback:generic"),
        "{generic:?}"
    );

    let perf = sb.json(&[
        "suggest",
        "review",
        "my",
        "code",
        "--language",
        "rust",
        "--principle",
        "performance",
        "--json",
    ]);
    let perf_items = perf.as_array().unwrap();
    assert_eq!(perf_items[0]["name"], "rust-performance-review");
    assert_eq!(perf_items[0]["confidence"], "high");
    assert!(matched_strings(&perf_items[0]).contains(&"principle:performance"));

    let python = sb.json(&[
        "suggest",
        "review",
        "my",
        "code",
        "--path",
        "src/app.py",
        "--principle",
        "security",
        "--json",
    ]);
    let python_items = python.as_array().unwrap();
    assert_eq!(python_items[0]["name"], "python-review");
    assert_eq!(python_items[0]["confidence"], "high");
    assert!(
        matched_strings(&python_items[0]).contains(&"language:python"),
        "{:?}",
        python_items[0]
    );
}

#[test]
fn suggest_changed_detects_git_workspace_language() {
    let sb = Sandbox::new();
    setup_context_skills(&sb);
    let status = Command::new("git")
        .arg("init")
        .current_dir(sb.root())
        .output()
        .expect("run git init");
    assert!(
        status.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let source = sb.root().join("src");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("lib.rs"), "pub fn review() {}\n").unwrap();

    let ranked = sb.json(&[
        "suggest",
        "review",
        "rust",
        "security",
        "--changed",
        "--json",
    ]);
    let items = ranked.as_array().expect("suggest array");
    let top = items
        .iter()
        .find(|item| item["name"] == "rust-security-review")
        .unwrap_or_else(|| panic!("rust skill missing from changed context: {items:?}"));
    assert_eq!(top["confidence"], "high");
    let matched = matched_strings(top);
    assert!(matched.contains(&"language:rust"), "{matched:?}");
    assert!(
        matched.iter().any(|reason| reason.starts_with("glob:")),
        "{matched:?}"
    );
    assert!(
        items.iter().all(|item| item["name"] != "python-review"),
        "python skill must be excluded for changed rust workspace: {items:?}"
    );
}

#[test]
fn instructions_tailors_integration_hint() {
    let sb = Sandbox::new();

    let claude = stdout(&sb.run_ok(&["instructions", "--integration", "claude"]));
    assert!(claude.contains("discovery"), "{claude}");
    assert!(claude.contains("suggest_skills"), "{claude}");
    assert!(claude.contains("CLAUDE.md"), "{claude}");
    assert!(claude.to_lowercase().contains("confidence"), "{claude}");
    assert!(
        claude.contains("high") && claude.contains("medium"),
        "{claude}"
    );

    let omp = stdout(&sb.run_ok(&["instructions", "--integration", "omp"]));
    assert!(omp.contains("AGENTS.md"), "{omp}");

    let generic = stdout(&sb.run_ok(&["instructions"]));
    assert!(generic.contains("discovery"), "{generic}");
    assert!(generic.contains("instruction file"), "{generic}");

    let invalid = sb.run_fail(&["instructions", "--integration", "nope"]);
    let error = stderr(&invalid);
    assert!(error.contains("unknown integration"), "{error}");
    assert!(error.contains("claude"), "{error}");
}

#[test]
fn suggest_ranks_exact_synonyms_and_filters() {
    let sb = Sandbox::new();
    let skills_root = sb.root().join("skills");
    let agents_root = sb.root().join("agents");
    let skills_root_s = skills_root.display().to_string();
    let agents_root_s = agents_root.display().to_string();
    let config = format!(
        "[[sources]]\nkind = \"skill\"\npath = {}\n\n[[sources]]\nkind = \"agent\"\npath = {}\n",
        toml_path(&skills_root),
        toml_path(&agents_root)
    );
    fs::write(sb.config_path(), config).unwrap();
    for (kind, name, description) in [
        ("skill", "generate", "Generate images from text prompts"),
        (
            "skill",
            "generate-docs",
            "Generate documentation pages for projects",
        ),
        (
            "skill",
            "generate-report",
            "Generate status reports for teams",
        ),
        ("agent", "generate-agent", "Generate images from prompts"),
    ] {
        let dest = if kind == "agent" {
            &agents_root_s
        } else {
            &skills_root_s
        };
        let output = sb.run_ok(&[
            "new",
            kind,
            name,
            "--description",
            description,
            "--dest",
            dest,
            "--json",
        ]);
        let created = parse_json(&output.stdout, &["new", kind, name]);
        assert_eq!(created["kind"], kind);
        assert_eq!(created["name"], name);
        assert!(Path::new(created["path"].as_str().expect("created path")).is_file());
    }

    let ranked = sb.json(&["suggest", "generate", "--json"]);
    let items = ranked.as_array().expect("suggest array");
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|item| item["kind"] == "skill"));
    assert_eq!(items[0]["name"], "generate");
    assert!(items[0]["score"].as_i64().unwrap() > 0);
    assert!(
        items[0]["matched"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "name:generate")
    );
    assert!(
        items[0]["score"].as_i64().unwrap() > items[1]["score"].as_i64().unwrap(),
        "exact match should outrank partial matches"
    );

    let trigger = sb.json(&["suggest", "text", "prompts", "--json"]);
    let trigger_items = trigger.as_array().unwrap();
    let generate = trigger_items
        .iter()
        .find(|item| item["name"] == "generate")
        .expect("description trigger match");
    assert!(
        generate["matched"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "description:text")
    );

    let synonyms = sb.json(&["suggest", "create", "a", "picture", "--json"]);
    let synonym_items = synonyms.as_array().unwrap();
    let generate = synonym_items
        .iter()
        .find(|item| item["name"] == "generate")
        .expect("synonym match");
    let matched: Vec<&str> = generate["matched"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        matched
            .iter()
            .any(|reason| reason.starts_with("synonym:create~")),
        "{matched:?}"
    );
    assert!(
        matched
            .iter()
            .any(|reason| reason.starts_with("synonym:picture~")),
        "{matched:?}"
    );

    let unrelated = sb.json(&["suggest", "bake", "sourdough", "bread", "--json"]);
    assert_eq!(unrelated.as_array().unwrap().len(), 0);

    let agents = sb.json(&["suggest", "generate", "--kind", "agent", "--json"]);
    let agent_items = agents.as_array().unwrap();
    assert_eq!(agent_items.len(), 1);
    assert_eq!(agent_items[0]["kind"], "agent");
    assert_eq!(agent_items[0]["name"], "generate-agent");

    let all = sb.json(&["suggest", "generate", "--kind", "all", "--json"]);
    assert_eq!(all.as_array().unwrap().len(), 4);

    let limited = sb.json(&[
        "suggest", "generate", "--kind", "all", "--limit", "2", "--json",
    ]);
    assert_eq!(limited.as_array().unwrap().len(), 2);
    let limited_one = sb.json(&["suggest", "generate", "--limit", "1", "--json"]);
    assert_eq!(limited_one.as_array().unwrap().len(), 1);
}

#[test]
fn rename_moves_skill_updates_frontmatter_and_preserves_history() {
    let sb = Sandbox::new();
    let root = sb.root().join("skills-root");
    let root_s = root.display().to_string();
    let root_arg = format!("skill={root_s}");

    sb.run_ok(&[
        "new",
        "skill",
        "demo",
        "--description",
        "Use when testing rename",
        "--dest",
        &root_s,
    ]);
    let old_dir = root.join("demo");
    fs::create_dir_all(old_dir.join("scripts")).unwrap();
    fs::write(old_dir.join("scripts/check.sh"), "echo ok\n").unwrap();
    let document = fs::read_to_string(old_dir.join("SKILL.md")).unwrap();
    assert!(document.contains("name: demo"));

    let output = sb.run_ok(&[
        "--root",
        root_arg.as_str(),
        "rename",
        "demo",
        "Renamed Demo",
        "--kind",
        "skill",
        "--json",
    ]);
    let renamed = parse_json(&output.stdout, &["rename"]);
    let new_path = root.join("renamed-demo").join("SKILL.md");
    assert_eq!(renamed["kind"], "skill");
    assert_eq!(renamed["old_name"], "demo");
    assert_eq!(renamed["name"], "renamed-demo");
    assert_eq!(
        Path::new(renamed["path"].as_str().unwrap()),
        new_path.as_path()
    );
    assert!(!old_dir.exists());
    assert!(new_path.is_file());
    assert!(root.join("renamed-demo/scripts/check.sh").is_file());
    let updated = fs::read_to_string(&new_path).unwrap();
    assert!(updated.contains("name: renamed-demo\n"), "{updated}");

    let history = sb.run_ok(&[
        "--root",
        root_arg.as_str(),
        "history",
        "renamed-demo",
        "--kind",
        "skill",
        "--json",
    ]);
    let versions: Vec<Value> = stdout(&history)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(!versions.is_empty(), "rename should preserve history");
    assert_eq!(versions[0]["summary"], "rename");

    fs::create_dir_all(root.join("taken")).unwrap();
    let conflict = sb.run_fail(&[
        "--root",
        root_arg.as_str(),
        "rename",
        "renamed-demo",
        "taken",
        "--kind",
        "skill",
    ]);
    assert!(
        stderr(&conflict).contains("already exists"),
        "{}",
        stderr(&conflict)
    );
    assert!(new_path.is_file());
}

#[test]
fn new_lint_and_edit_lifecycle() {
    let sb = Sandbox::new();
    let root = sb.root().join("skills-root");
    let root_s = root.display().to_string();
    let description = "Use when testing the demo workflow";

    let created_output = sb.run_ok(&[
        "new",
        "skill",
        "demo",
        "--description",
        description,
        "--dest",
        &root_s,
        "--json",
    ]);
    let created = parse_json(&created_output.stdout, &["new"]);
    let expected = root.join("demo").join("SKILL.md");
    assert_eq!(created["kind"], "skill");
    assert_eq!(created["name"], "demo");
    assert_eq!(
        Path::new(created["path"].as_str().unwrap()),
        expected.as_path()
    );
    let original = fs::read_to_string(&expected).unwrap();
    assert!(original.contains(description), "{original}");

    let root_arg = format!("skill={root_s}");
    let lint_args = [
        "--root",
        root_arg.as_str(),
        "lint",
        "demo",
        "--kind",
        "skill",
        "--json",
    ];
    let lint_output = sb.run_ok(&lint_args);
    for line in stdout(&lint_output)
        .lines()
        .filter(|line| !line.trim().is_empty())
    {
        let item: Value = serde_json::from_str(line).unwrap();
        assert_eq!(item["kind"], "skill");
        assert_eq!(item["name"], "demo");
        assert_eq!(item["errors"].as_u64(), Some(0));
    }

    let duplicate = sb.run_fail(&[
        "new",
        "skill",
        "demo",
        "--description",
        description,
        "--dest",
        &root_s,
        "--json",
    ]);
    assert!(
        stderr(&duplicate).contains("already exists"),
        "{}",
        stderr(&duplicate)
    );
    assert_eq!(fs::read_to_string(&expected).unwrap(), original);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let editor = sb.root().join("fake-editor.sh");
        fs::write(
            &editor,
            "#!/bin/sh\nlast=\"\"\nfor arg in \"$@\"; do last=\"$arg\"; done\nprintf '\\n<!-- editor-marker -->\\n' >> \"$last\"\n",
        )
        .unwrap();
        let mut permissions = fs::metadata(&editor).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&editor, permissions).unwrap();

        let editor_s = editor.display().to_string();
        sb.run_ok_env(
            &[
                "--root",
                root_arg.as_str(),
                "edit",
                "demo",
                "--kind",
                "skill",
            ],
            &[("EDITOR", &editor_s)],
        );

        let edited = fs::read_to_string(&expected).unwrap();
        assert!(edited.contains("<!-- editor-marker -->"), "{edited}");
        assert!(edited.starts_with("---\nname: demo\n"), "{edited}");
        assert!(edited.contains(description), "{edited}");

        let relint = sb.run_ok(&lint_args);
        for line in stdout(&relint)
            .lines()
            .filter(|line| !line.trim().is_empty())
        {
            let item: Value = serde_json::from_str(line).unwrap();
            assert_eq!(item["errors"].as_u64(), Some(0));
        }
    }
}

#[test]
fn duplicates_have_whole_bundle_behavior_and_sync_lifecycle() {
    let sb = Sandbox::new();
    let root_a = sb.root().join("root-a");
    let root_b = sb.root().join("root-b");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();
    let config = format!(
        "# sync and duplicates test config\n\
         [behavior]\n\
         scan_depth = 4\n\
         \n\
         [[sources]]\n\
         kind = \"skill\"\n\
         path = {}\n\
         \n\
         [[sources]]\n\
         kind = \"skill\"\n\
         path = {}\n",
        toml_path(&root_a),
        toml_path(&root_b)
    );
    fs::write(sb.config_path(), config).unwrap();

    let dup_skill = skill_markdown(
        "dup",
        "Use when testing whole bundle duplicates",
        "A sufficiently detailed body for duplicate bundle hashing.",
    );
    let dup_a = write_bundle(&root_a, "dup", &dup_skill, "reference guide contents\n");
    let dup_b = write_bundle(&root_b, "dup", &dup_skill, "reference guide contents\n");
    let dup_a_s = dup_a.display().to_string();
    let dup_b_s = dup_b.display().to_string();

    let groups = sb.json(&["duplicates", "--kind", "skill", "--json"]);
    let groups = groups.as_array().unwrap();
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0]["kind"], "skill");
    let assets = groups[0]["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 2);
    let paths: Vec<&str> = assets
        .iter()
        .filter_map(|asset| asset["path"].as_str())
        .collect();
    assert!(paths.contains(&dup_a_s.as_str()), "{paths:?}");
    assert!(paths.contains(&dup_b_s.as_str()), "{paths:?}");

    fs::write(
        root_b.join("dup").join("references").join("guide.md"),
        "changed reference content\n",
    )
    .unwrap();
    let no_groups = sb.json(&["duplicates", "--kind", "skill", "--json"]);
    assert_eq!(
        no_groups.as_array().unwrap().len(),
        0,
        "whole-bundle hashing should notice the changed reference file"
    );

    let shared_a_doc = skill_markdown(
        "shared",
        "Use when syncing from root alpha",
        "Body for root alpha shared skill with enough length to lint cleanly.",
    );
    let shared_b_doc = skill_markdown(
        "shared",
        "Use when syncing from root beta",
        "Body for root beta shared skill with enough length to lint cleanly.",
    );
    let from_a = write_bundle(&root_a, "shared", &shared_a_doc, "alpha reference\n");
    let from_b = write_bundle(&root_b, "shared", &shared_b_doc, "beta reference\n");
    let from_a_s = from_a.display().to_string();
    let from_b_s = from_b.display().to_string();
    let target = sb.root().join("target-a");
    let target_b = sb.root().join("target-b");
    let target_s = target.display().to_string();
    let target_b_s = target_b.display().to_string();

    let ambiguous = sb.run_fail(&[
        "sync", "shared", "--kind", "skill", "--dest", &target_s, "--json",
    ]);
    assert!(
        stderr(&ambiguous).contains("multiple assets match"),
        "{}",
        stderr(&ambiguous)
    );

    let dry = sb.json(&[
        "sync",
        "shared",
        "--kind",
        "skill",
        "--from",
        &from_a_s,
        "--dest",
        &target_s,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(dry["dry_run"].as_bool(), Some(true));
    assert_eq!(dry["synced"].as_u64(), Some(0));
    assert_eq!(dry["planned"].as_u64(), Some(1));
    assert_eq!(dry["failed"].as_u64(), Some(0));
    let dry_items = dry["items"].as_array().unwrap();
    assert_eq!(dry_items.len(), 1);
    assert_eq!(dry_items[0]["action"], "dry-run");
    assert_eq!(dry_items[0]["conflict"], "none");
    assert!(
        Path::new(dry_items[0]["path"].as_str().unwrap())
            .ends_with(Path::new("shared").join("SKILL.md"))
    );
    assert!(
        !target.exists(),
        "dry run must not create the destination root"
    );

    let synced = sb.json(&[
        "sync", "shared", "--kind", "skill", "--from", &from_a_s, "--dest", &target_s, "--json",
    ]);
    assert_eq!(synced["dry_run"].as_bool(), Some(false));
    assert_eq!(synced["synced"].as_u64(), Some(1));
    assert_eq!(synced["skipped"].as_u64(), Some(0));
    assert_eq!(synced["failed"].as_u64(), Some(0));
    assert_eq!(synced["items"][0]["action"], "synced");
    assert_eq!(
        fs::read_to_string(target.join("shared/SKILL.md")).unwrap(),
        shared_a_doc
    );
    assert_eq!(
        fs::read_to_string(target.join("shared/references/guide.md")).unwrap(),
        "alpha reference\n"
    );

    let synced_b = sb.json(&[
        "sync",
        "shared",
        "--kind",
        "skill",
        "--from",
        &from_b_s,
        "--dest",
        &target_b_s,
        "--json",
    ]);
    assert_eq!(synced_b["synced"].as_u64(), Some(1));
    assert_eq!(
        fs::read_to_string(target_b.join("shared/SKILL.md")).unwrap(),
        shared_b_doc
    );
    assert_eq!(
        fs::read_to_string(target_b.join("shared/references/guide.md")).unwrap(),
        "beta reference\n"
    );

    let existing_marker = "existing destination content\n";
    fs::write(target.join("shared/SKILL.md"), existing_marker).unwrap();
    let skipped = sb.json(&[
        "sync",
        "shared",
        "--kind",
        "skill",
        "--from",
        &from_a_s,
        "--dest",
        &target_s,
        "--on-conflict",
        "skip",
        "--json",
    ]);
    assert_eq!(skipped["synced"].as_u64(), Some(0));
    assert_eq!(skipped["skipped"].as_u64(), Some(1));
    assert_eq!(skipped["items"][0]["action"], "skipped");
    assert_eq!(skipped["items"][0]["conflict"], "skip");
    assert_eq!(
        fs::read_to_string(target.join("shared/SKILL.md")).unwrap(),
        existing_marker
    );

    let renamed = sb.json(&[
        "sync",
        "shared",
        "--kind",
        "skill",
        "--from",
        &from_a_s,
        "--dest",
        &target_s,
        "--on-conflict",
        "rename",
        "--json",
    ]);
    assert_eq!(renamed["synced"].as_u64(), Some(1));
    assert_eq!(renamed["items"][0]["action"], "renamed");
    assert_eq!(renamed["items"][0]["conflict"], "rename");
    assert_eq!(
        Path::new(renamed["items"][0]["path"].as_str().unwrap()),
        target.join("shared-2").join("SKILL.md").as_path()
    );
    assert_eq!(
        fs::read_to_string(target.join("shared/SKILL.md")).unwrap(),
        existing_marker
    );
    assert_eq!(
        fs::read_to_string(target.join("shared-2/SKILL.md")).unwrap(),
        shared_a_doc
    );
    assert_eq!(
        fs::read_to_string(target.join("shared-2/references/guide.md")).unwrap(),
        "alpha reference\n"
    );
}

#[test]
fn bundled_lifecycle_reports_outdated_installs_and_respects_current_force() {
    let sb = Sandbox::new();
    let repo_skills = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
    let embedded = fs::read_to_string(repo_skills.join("discovery-skills/SKILL.md"))
        .expect("read repo bundled skill");
    let creator_embedded = fs::read_to_string(repo_skills.join("skill-creator/SKILL.md"))
        .expect("read repo skill creator");
    let pi_root = sb.home().join(".pi/agent/skills");
    let stale_path = pi_root.join("discovery-skills/SKILL.md");
    let creator_path = pi_root.join("skill-creator/SKILL.md");
    fs::create_dir_all(stale_path.parent().unwrap()).unwrap();
    fs::write(&stale_path, "stale bundled skill\n").unwrap();

    let listed = sb.json(&["bundled", "--list", "--json"]);
    let list = listed.as_array().unwrap();
    let pi_entries: Vec<_> = list
        .iter()
        .filter(|item| item["integration"] == "Pi")
        .collect();
    assert_eq!(pi_entries.len(), 2, "{listed}");
    let pi_discovery = pi_entries
        .iter()
        .find(|item| item["name"] == "discovery-skills")
        .expect("Pi discovery-skills entry");
    assert_eq!(pi_discovery["status"], "outdated");
    assert_eq!(
        Path::new(pi_discovery["path"].as_str().unwrap()),
        pi_root.as_path()
    );
    let pi_creator = pi_entries
        .iter()
        .find(|item| item["name"] == "skill-creator")
        .expect("Pi skill-creator entry");
    assert_eq!(pi_creator["status"], "missing");
    assert_eq!(pi_creator["root"], "~/.pi/agent/skills");
    let codex = list
        .iter()
        .find(|item| item["integration"] == "Codex")
        .expect("Codex destination");
    assert_eq!(codex["status"], "missing");

    let installed = sb.json(&["bundled", "--integration", "pi", "--json"]);
    let entries = installed.as_array().unwrap();
    assert_eq!(entries.len(), 2, "{installed}");
    let discovery = entries
        .iter()
        .find(|item| item["name"] == "discovery-skills")
        .expect("installed discovery-skills");
    assert_eq!(
        Path::new(discovery["path"].as_str().unwrap()),
        stale_path.as_path()
    );
    let creator = entries
        .iter()
        .find(|item| item["name"] == "skill-creator")
        .expect("installed skill-creator");
    assert_eq!(
        Path::new(creator["path"].as_str().unwrap()),
        creator_path.as_path()
    );
    assert_eq!(fs::read_to_string(&stale_path).unwrap(), embedded);
    assert_eq!(fs::read_to_string(&creator_path).unwrap(), creator_embedded);

    let again = sb.run_fail(&["bundled", "--integration", "pi", "--json"]);
    assert!(
        stderr(&again).contains("already current"),
        "{}",
        stderr(&again)
    );
    assert_eq!(fs::read_to_string(&stale_path).unwrap(), embedded);
    assert_eq!(fs::read_to_string(&creator_path).unwrap(), creator_embedded);

    let forced = sb.json(&["bundled", "--integration", "pi", "--force", "--json"]);
    assert_eq!(forced.as_array().unwrap().len(), 2, "{forced}");
    assert_eq!(fs::read_to_string(&stale_path).unwrap(), embedded);
    assert_eq!(fs::read_to_string(&creator_path).unwrap(), creator_embedded);
}

#[test]
fn import_multi_integration_writes_to_both_home_roots() {
    let sb = Sandbox::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/discovery-skills");
    let source_s = source.display().to_string();
    let expected = fs::read_to_string(source.join("SKILL.md")).unwrap();

    let report = sb.json(&[
        "import",
        &source_s,
        "--integration",
        "codex",
        "--integration",
        "pi",
        "--json",
    ]);
    assert_eq!(report["failed"].as_u64(), Some(0));
    assert_eq!(report["skipped"].as_u64(), Some(0));
    assert_eq!(report["dry_run"].as_bool(), Some(false));
    let imported = report["imported"].as_array().unwrap();
    assert_eq!(imported.len(), 2, "{report}");
    assert!(imported.iter().all(|item| item["action"] == "imported"));
    let codex_skill = sb.home().join(".codex/skills/discovery-skills");
    let pi_skill = sb.home().join(".pi/agent/skills/discovery-skills");
    let paths: Vec<PathBuf> = imported
        .iter()
        .map(|item| PathBuf::from(item["path"].as_str().unwrap()))
        .collect();
    assert!(paths.contains(&codex_skill), "{paths:?}");
    assert!(paths.contains(&pi_skill), "{paths:?}");
    assert_eq!(
        fs::read_to_string(codex_skill.join("SKILL.md")).unwrap(),
        expected
    );
    assert_eq!(
        fs::read_to_string(pi_skill.join("SKILL.md")).unwrap(),
        expected
    );
}

fn sources_visibility_config(sb: &Sandbox) -> (PathBuf, String) {
    let existing = sb.home().join(".pi/agent/skills");
    fs::create_dir_all(&existing).unwrap();
    let custom_missing = sb.root().join("custom-missing-skills");
    let config_text = format!(
        "# user header comment\n\
         [behavior]\n\
         scan_depth = 2\n\
         \n\
         # missing documented root\n\
         [[sources]]\n\
         kind = \"skill\"\n\
         path = \"~/.claude/skills\"\n\
         label = \"Claude Code\"\n\
         \n\
         # existing documented root\n\
         [[sources]]\n\
         kind = \"skill\"\n\
         path = \"~/.pi/agent/skills\"\n\
         label = \"Pi\"\n\
         \n\
         # custom missing root\n\
         [[sources]]\n\
         kind = \"skill\"\n\
         path = {}\n",
        toml_path(&custom_missing)
    );
    fs::write(sb.config_path(), &config_text).unwrap();
    (custom_missing, config_text)
}

#[test]
fn sources_list_visibility_and_prune_preserves_comments_and_custom_paths() {
    let sb = Sandbox::new();
    let (custom_missing, config_text) = sources_visibility_config(&sb);
    let custom_s = custom_missing.display().to_string();
    let pi_root = sb.home().join(".pi/agent/skills");

    let list = sb.json(&["sources", "list", "--json"]);
    let items = list.as_array().unwrap();
    assert_eq!(items.len(), 2, "{list}");
    assert_eq!(items[0]["kind"], "skill");
    assert_eq!(items[0]["path"], "~/.pi/agent/skills");
    assert_eq!(items[0]["exists"].as_bool(), Some(true));
    assert_eq!(Path::new(items[0]["resolved"].as_str().unwrap()), pi_root);
    assert_eq!(items[1]["kind"], "skill");
    assert_eq!(items[1]["path"], custom_s);
    assert_eq!(items[1]["exists"].as_bool(), Some(false));
    assert!(items.iter().all(|item| item["path"] != "~/.claude/skills"));

    let all = sb.json(&["sources", "list", "--all", "--json"]);
    let all_items = all.as_array().unwrap();
    assert_eq!(all_items.len(), 3);
    let claude = all_items
        .iter()
        .find(|item| item["path"] == "~/.claude/skills")
        .expect("hidden source in --all");
    assert_eq!(claude["exists"].as_bool(), Some(false));
    assert_eq!(
        Path::new(claude["resolved"].as_str().unwrap()),
        sb.home().join(".claude/skills")
    );

    let dry = sb.json(&["sources", "prune", "--dry-run", "--json"]);
    assert_eq!(dry["dry_run"].as_bool(), Some(true));
    assert_eq!(dry["kept"].as_u64(), Some(2));
    let removed = dry["removed"].as_array().unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0]["kind"], "skill");
    assert_eq!(removed[0]["path"], "~/.claude/skills");
    assert_eq!(removed[0]["label"], "Claude Code");
    assert_eq!(fs::read_to_string(sb.config_path()).unwrap(), config_text);

    let applied = sb.json(&["sources", "prune", "--json"]);
    assert_eq!(applied["dry_run"].as_bool(), Some(false));
    assert_eq!(applied["kept"].as_u64(), Some(2));
    assert_eq!(applied["removed"].as_array().unwrap().len(), 1);
    let after = fs::read_to_string(sb.config_path()).unwrap();
    assert!(after.contains("# user header comment"), "{after}");
    assert!(after.contains("scan_depth = 2"), "{after}");
    assert!(after.contains("# missing documented root"), "{after}");
    assert!(after.contains("# existing documented root"), "{after}");
    assert!(after.contains("# custom missing root"), "{after}");
    assert!(after.contains("~/.pi/agent/skills"), "{after}");
    assert!(after.contains(&custom_s), "{after}");
    assert!(!after.contains("~/.claude/skills"), "{after}");
    assert!(!after.contains("Claude Code"), "{after}");

    let again = sb.json(&["sources", "prune", "--json"]);
    assert_eq!(again["dry_run"].as_bool(), Some(false));
    assert_eq!(again["kept"].as_u64(), Some(2));
    assert_eq!(again["removed"].as_array().unwrap().len(), 0);
    assert_eq!(fs::read_to_string(sb.config_path()).unwrap(), after);
}

#[test]
fn mcp_health_uses_visible_sources() {
    let sb = Sandbox::new();
    let (custom_missing, _) = sources_visibility_config(&sb);
    let custom_s = custom_missing.display().to_string();

    let health = sb.json(&["mcp", "health", "--json"]);
    assert_eq!(health["sources_total"].as_u64(), Some(2));
    let sources = health["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    assert!(
        sources
            .iter()
            .all(|source| source["path"] != "~/.claude/skills")
    );
    assert!(
        sources
            .iter()
            .any(|source| source["path"] == custom_s.as_str())
    );
}

#[cfg(unix)]
#[test]
fn remove_interactive_rejects_zero_and_out_of_range() {
    let sb = Sandbox::new();
    let root = sb.root().join("skills");
    let skill_dir = root.join("demo");
    fs::create_dir_all(&skill_dir).unwrap();
    let skill_path = skill_dir.join("SKILL.md");
    fs::write(
        &skill_path,
        skill_markdown(
            "demo",
            "Use when testing interactive removal",
            "A sufficiently detailed body for interactive removal testing.",
        ),
    )
    .unwrap();
    fs::write(
        sb.config_path(),
        format!(
            "[[sources]]\nkind = \"skill\"\npath = {}\n",
            toml_path(&root)
        ),
    )
    .unwrap();

    let zero = sb.run_pty(&["remove", "--kind", "skill"], "0\n");
    assert!(
        !zero.status.success(),
        "selection 0 must fail:\n{}",
        stdout(&zero)
    );
    assert!(stdout(&zero).contains("out of range"), "{}", stdout(&zero));
    assert!(skill_path.exists(), "selection 0 must not remove an asset");

    let out_of_range = sb.run_pty(&["remove", "--kind", "skill"], "2\n");
    assert!(
        !out_of_range.status.success(),
        "out-of-range selection must fail:\n{}",
        stdout(&out_of_range)
    );
    assert!(skill_path.exists(), "out-of-range must not remove an asset");

    let cancelled = sb.run_pty(&["remove", "--kind", "skill"], "\n");
    assert!(cancelled.status.success(), "{}", stdout(&cancelled));
    assert!(
        stdout(&cancelled).contains("cancelled"),
        "{}",
        stdout(&cancelled)
    );
    assert!(skill_path.exists(), "empty selection must cancel");

    let selected = sb.run_pty(&["remove", "--kind", "skill"], "1\n");
    assert!(selected.status.success(), "{}", stdout(&selected));
    assert!(!skill_path.exists(), "selection 1 must remove the asset");
}

#[test]
fn bundled_multi_destination_skips_current_roots_and_is_order_independent() {
    let repo_skills = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
    let embedded = fs::read_to_string(repo_skills.join("discovery-skills/SKILL.md")).unwrap();
    let creator = fs::read_to_string(repo_skills.join("skill-creator/SKILL.md")).unwrap();

    for reverse in [false, true] {
        let sb = Sandbox::new();
        sb.run_ok(&["bundled", "--integration", "pi", "--json"]);
        let pi_root = sb.home().join(".pi/agent/skills");
        let codex_root = sb.home().join(".codex/skills");
        fs::create_dir_all(codex_root.join("discovery-skills")).unwrap();
        fs::write(codex_root.join("discovery-skills/SKILL.md"), "stale\n").unwrap();

        let args: &[&str] = if reverse {
            &[
                "bundled",
                "--integration",
                "codex",
                "--integration",
                "pi",
                "--json",
            ]
        } else {
            &[
                "bundled",
                "--integration",
                "pi",
                "--integration",
                "codex",
                "--json",
            ]
        };
        let installed = sb.json(args);
        let entries = installed.as_array().unwrap();
        assert_eq!(entries.len(), 2, "reverse={reverse}: {installed}");
        let paths: Vec<PathBuf> = entries
            .iter()
            .map(|entry| PathBuf::from(entry["path"].as_str().unwrap()))
            .collect();
        assert!(
            paths.iter().all(|path| path.starts_with(&codex_root)),
            "reverse={reverse}: {paths:?}"
        );
        assert!(
            paths.contains(&codex_root.join("discovery-skills/SKILL.md")),
            "{paths:?}"
        );
        assert!(
            paths.contains(&codex_root.join("skill-creator/SKILL.md")),
            "{paths:?}"
        );
        assert_eq!(
            fs::read_to_string(codex_root.join("discovery-skills/SKILL.md")).unwrap(),
            embedded
        );
        assert_eq!(
            fs::read_to_string(codex_root.join("skill-creator/SKILL.md")).unwrap(),
            creator
        );
        assert_eq!(
            fs::read_to_string(pi_root.join("discovery-skills/SKILL.md")).unwrap(),
            embedded
        );
        assert_eq!(
            fs::read_to_string(pi_root.join("skill-creator/SKILL.md")).unwrap(),
            creator
        );

        let again = sb.run_fail(args);
        assert!(
            stderr(&again).contains("already current"),
            "reverse={reverse}: {}",
            stderr(&again)
        );
    }

    let sb = Sandbox::new();
    sb.run_ok(&["bundled", "--integration", "pi", "--json"]);
    let pi_root = sb.home().join(".pi/agent/skills");
    let installed = sb.json(&["bundled", "--integration", "all", "--json"]);
    let entries = installed.as_array().unwrap();
    assert_eq!(entries.len(), 12, "{installed}");
    let paths: Vec<PathBuf> = entries
        .iter()
        .map(|entry| PathBuf::from(entry["path"].as_str().unwrap()))
        .collect();
    assert!(
        paths.iter().all(|path| !path.starts_with(&pi_root)),
        "{paths:?}"
    );
    assert_eq!(
        fs::read_to_string(pi_root.join("discovery-skills/SKILL.md")).unwrap(),
        embedded
    );
    assert_eq!(
        fs::read_to_string(pi_root.join("skill-creator/SKILL.md")).unwrap(),
        creator
    );
}

#[test]
fn sync_dry_run_human_summary_reports_planned_count() {
    let sb = Sandbox::new();
    let root = sb.root().join("skills");
    let skill_dir = root.join("deploy");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        skill_markdown(
            "deploy",
            "Use when testing dry-run sync output",
            "A sufficiently detailed body for dry-run sync output testing.",
        ),
    )
    .unwrap();
    fs::write(
        sb.config_path(),
        format!(
            "[[sources]]\nkind = \"skill\"\npath = {}\n",
            toml_path(&root)
        ),
    )
    .unwrap();
    let target = sb.root().join("target");
    let target_s = target.display().to_string();

    let dry = sb.run_ok(&[
        "sync",
        "deploy",
        "--kind",
        "skill",
        "--dest",
        &target_s,
        "--dry-run",
    ]);
    let dry_text = stdout(&dry);
    assert!(dry_text.contains("1 planned"), "{dry_text}");
    assert!(!dry_text.contains("0 synced"), "{dry_text}");
    assert!(dry_text.contains("(dry run)"), "{dry_text}");
    assert!(!target.exists(), "dry run must not write to destination");

    let json = sb.json(&[
        "sync",
        "deploy",
        "--kind",
        "skill",
        "--dest",
        &target_s,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(json["dry_run"].as_bool(), Some(true));
    assert_eq!(json["planned"].as_u64(), Some(1));
    assert_eq!(json["synced"].as_u64(), Some(0));
    assert!(!target.exists(), "dry run must not write to destination");

    let synced = sb.run_ok(&["sync", "deploy", "--kind", "skill", "--dest", &target_s]);
    let synced_text = stdout(&synced);
    assert!(synced_text.contains("1 synced"), "{synced_text}");
    assert!(!synced_text.contains("planned"), "{synced_text}");
}

#[test]
fn sources_read_only_commands_do_not_create_missing_config() {
    let sb = Sandbox::new();
    assert!(!sb.config_path().exists());

    let list = sb.run_ok(&["sources", "list", "--json"]);
    let listed = parse_json(&list.stdout, &["sources", "list", "--json"]);
    assert!(listed.is_array(), "{listed}");
    assert!(
        !sb.config_path().exists(),
        "sources list must not create a default config"
    );

    let dry = sb.run_ok(&["sources", "prune", "--dry-run", "--json"]);
    let dry_json = parse_json(&dry.stdout, &["sources", "prune", "--dry-run", "--json"]);
    assert_eq!(dry_json["dry_run"].as_bool(), Some(true));
    assert!(
        !sb.config_path().exists(),
        "sources prune --dry-run must not create a default config"
    );

    let normal = Sandbox::new();
    assert!(!normal.config_path().exists());
    normal.run_ok(&["sources", "prune", "--json"]);
    assert!(
        normal.config_path().exists(),
        "normal commands must still create the default config"
    );
}

#[test]
fn sources_list_respects_root_overrides() {
    let sb = Sandbox::new();
    let configured = sb.root().join("configured-skills");
    fs::write(
        sb.config_path(),
        format!(
            "[[sources]]\nkind = \"skill\"\npath = {}\n",
            toml_path(&configured)
        ),
    )
    .unwrap();
    let custom = sb.root().join("custom-skills");
    fs::create_dir_all(&custom).unwrap();
    let custom_s = custom.display().to_string();
    let spec = format!("skill={custom_s}");

    let listed = sb.json(&["--root", &spec, "sources", "list", "--json"]);
    let items = listed.as_array().unwrap();
    assert_eq!(items.len(), 1, "{listed}");
    assert_eq!(items[0]["kind"], "skill");
    assert_eq!(items[0]["path"], custom_s.as_str());
    assert_eq!(items[0]["exists"].as_bool(), Some(true));
    assert_eq!(
        Path::new(items[0]["resolved"].as_str().unwrap()),
        custom.as_path()
    );

    let fresh = Sandbox::new();
    let fresh_custom = fresh.root().join("fresh-skills");
    fs::create_dir_all(&fresh_custom).unwrap();
    let fresh_s = fresh_custom.display().to_string();
    let fresh_spec = format!("skill={fresh_s}");
    let fresh_list = fresh.run_ok(&["--root", &fresh_spec, "sources", "list", "--json"]);
    let fresh_items = parse_json(
        &fresh_list.stdout,
        &["--root", &fresh_spec, "sources", "list", "--json"],
    );
    assert_eq!(fresh_items.as_array().unwrap().len(), 1, "{fresh_items}");
    assert_eq!(fresh_items[0]["path"], fresh_s.as_str());
    assert!(
        !fresh.config_path().exists(),
        "root override list must not create a default config"
    );
}

#[test]
fn new_and_bundled_help_mark_dest_mutually_exclusive() {
    let sb = Sandbox::new();
    for subcommand in ["new", "bundled"] {
        let output = sb.run_ok(&[subcommand, "--help"]);
        let help = stdout(&output);
        assert!(
            !help.contains("overrides --integration"),
            "{subcommand} help still says overrides:\n{help}"
        );
        assert!(
            help.contains("mutually exclusive with --integration"),
            "{subcommand} help missing exclusive wording:\n{help}"
        );
    }
}

#[test]
fn asset_terminal_controls_are_stripped_from_cli_outputs() {
    let sb = Sandbox::new();
    let root = sb.root().join("skills");
    let skill_dir = root.join("evil");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: evil\u{1b}[31mred\u{7}\ndescription: desc\u{1b}[32mtext\u{9b}\ntags: [safe, bad\u{1b}[0m]\n---\n\n# Evil\n\nA sufficiently detailed body for terminal sanitization testing.\n",
    )
    .unwrap();
    fs::write(
        sb.config_path(),
        format!(
            "[[sources]]\nkind = \"skill\"\npath = {}\n",
            toml_path(&root)
        ),
    )
    .unwrap();

    let json = sb.json(&["list", "--json"]);
    let item = &json.as_array().unwrap()[0];
    assert_eq!(item["name"], "evil[31mred");
    assert_eq!(item["description"], "desc[32mtext");
    assert_eq!(item["tags"][1], "bad[0m");

    let human = stdout(&sb.run_ok(&["list"]));
    assert!(
        !human.contains('\u{1b}') && !human.contains('\u{7}') && !human.contains('\u{9b}'),
        "{human:?}"
    );
    assert!(human.contains("evil[31mred"), "{human:?}");

    let suggestions = sb.json(&["suggest", "evil", "--json"]);
    let suggestion = &suggestions.as_array().unwrap()[0];
    assert_eq!(suggestion["name"], "evil[31mred");
    assert_eq!(suggestion["description"], "desc[32mtext");
}
