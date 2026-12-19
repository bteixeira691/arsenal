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

    fn workspace(&self) -> PathBuf {
        self.root().join("workspace")
    }

    fn config_path(&self) -> PathBuf {
        self.root().join("config.toml")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_arsenal"));
        cmd.current_dir(self.workspace());
        cmd.env("HOME", self.home());
        cmd.env("XDG_CONFIG_HOME", self.root().join("xdg-config"));
        cmd.env("XDG_DATA_HOME", self.root().join("xdg-data"));
        cmd.env("XDG_CACHE_HOME", self.root().join("xdg-cache"));
        cmd.env_remove("ARSENAL_CONFIG");
        cmd.env_remove("VISUAL");
        cmd.env_remove("EDITOR");
        cmd.arg("--config").arg(self.config_path());
        cmd.args(args);
        cmd
    }

    fn run_ok(&self, args: &[&str]) -> Output {
        let output = self.command(args).output().expect("run arsenal binary");
        assert!(
            output.status.success(),
            "arsenal {args:?} failed with {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn suggest(&self, args: &[&str]) -> Vec<Value> {
        let output = self.run_ok(args);
        parse_suggest_json(&output.stdout, args)
    }
}

fn parse_suggest_json(bytes: &[u8], args: &[&str]) -> Vec<Value> {
    let text = String::from_utf8_lossy(bytes);
    let value: Value = serde_json::from_str(&text).unwrap_or_else(|error| {
        panic!("parse JSON from suggest {args:?}: {error}\nstdout:\n{text}")
    });
    value
        .as_array()
        .unwrap_or_else(|| panic!("suggest JSON must be an array for {args:?}, got {value}"))
        .clone()
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn configure_skill_source(sb: &Sandbox) -> PathBuf {
    let skills_root = sb.root().join("skills");
    fs::create_dir_all(&skills_root).expect("create skills root");
    let config = format!(
        "[[sources]]\nkind = \"skill\"\npath = {}\n",
        toml_string(&skills_root.display().to_string())
    );
    fs::write(sb.config_path(), config).expect("write config");
    skills_root
}

fn write_skill(skills_root: &Path, name: &str, description: &str, tags: &[&str], metadata: &str) {
    let dir = skills_root.join(name);
    fs::create_dir_all(&dir).expect("create skill dir");
    let document = format!(
        "---\nname: {name}\ndescription: {description}\ntags: [{}]\n{metadata}---\n\n# {name}\n\nReview the workspace carefully and report actionable findings.\n",
        tags.join(", ")
    );
    fs::write(dir.join("SKILL.md"), document).expect("write SKILL.md");
}

const CODE_REVIEW_DESCRIPTION: &str = "Review code for general quality and style issues";
const RUST_SECURITY_DESCRIPTION: &str =
    "Review Rust code for security vulnerabilities and unsafe patterns";
const RUST_PERFORMANCE_DESCRIPTION: &str =
    "Review Rust code for performance bottlenecks and allocations";
const PYTHON_REVIEW_DESCRIPTION: &str = "Review Python code for security and correctness bugs";
const LEGACY_RUST_SECURITY_DESCRIPTION: &str = "Audit Rust security issues";

const RUST_SECURITY_METADATA: &str =
    "languages: [rust]\nprinciples: [security]\ntasks: [review]\napplies_to: [\"**/*.rs\"]\n";
const RUST_PERFORMANCE_METADATA: &str =
    "languages: [rust]\nprinciples: [performance]\ntasks: [review]\napplies_to: [\"**/*.rs\"]\n";
const PYTHON_REVIEW_METADATA: &str =
    "languages: [python]\nprinciples: [security]\ntasks: [review]\napplies_to: [\"**/*.py\"]\n";

fn write_base_catalog(skills_root: &Path) {
    write_skill(
        skills_root,
        "code-review",
        CODE_REVIEW_DESCRIPTION,
        &["review", "code"],
        "",
    );
    write_skill(
        skills_root,
        "rust-security-review",
        RUST_SECURITY_DESCRIPTION,
        &["rust", "security", "review"],
        RUST_SECURITY_METADATA,
    );
    write_skill(
        skills_root,
        "rust-performance-review",
        RUST_PERFORMANCE_DESCRIPTION,
        &["rust", "performance", "review"],
        RUST_PERFORMANCE_METADATA,
    );
    write_skill(
        skills_root,
        "python-review",
        PYTHON_REVIEW_DESCRIPTION,
        &["python", "security", "review"],
        PYTHON_REVIEW_METADATA,
    );
}

fn setup_base_catalog() -> (Sandbox, PathBuf) {
    let sb = Sandbox::new();
    let skills_root = configure_skill_source(&sb);
    write_base_catalog(&skills_root);
    (sb, skills_root)
}

fn item<'a>(items: &'a [Value], name: &str, context: &str) -> &'a Value {
    items
        .iter()
        .find(|item| item["name"] == name)
        .unwrap_or_else(|| panic!("{context}: missing `{name}` in {items:?}"))
}

fn index_of(items: &[Value], name: &str, context: &str) -> usize {
    items
        .iter()
        .position(|item| item["name"] == name)
        .unwrap_or_else(|| panic!("{context}: missing `{name}` in {items:?}"))
}

fn matched(item: &Value) -> Vec<&str> {
    item["matched"]
        .as_array()
        .unwrap_or_else(|| panic!("matched must be an array: {item:?}"))
        .iter()
        .map(|reason| reason.as_str().expect("matched reason must be a string"))
        .collect()
}

fn assert_reason(item: &Value, expected: &str) {
    let reasons = matched(item);
    assert!(
        reasons.contains(&expected),
        "expected reason `{expected}` in {reasons:?} for {}",
        item["name"]
    );
}

fn assert_absent(items: &[Value], name: &str, context: &str) {
    assert!(
        items.iter().all(|item| item["name"] != name),
        "{context}: `{name}` should be absent from {items:?}"
    );
}

#[test]
fn golden_rust_security_review_ranks_specialized_over_generic() {
    let (sb, _) = setup_base_catalog();
    let items = sb.suggest(&[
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

    let top = &items[0];
    assert_eq!(
        top["name"], "rust-security-review",
        "top match should be rust-security-review: {items:?}"
    );
    assert_eq!(top["confidence"], "high", "specialized match: {top}");
    for reason in [
        "task:review",
        "language:rust",
        "principle:security",
        "glob:**/*.rs",
    ] {
        assert_reason(top, reason);
    }
    assert_absent(&items, "python-review", "rust context");

    let generic_index = index_of(&items, "code-review", "rust context fallback");
    let specialized_index = index_of(&items, "rust-security-review", "rust context specialist");
    assert!(
        generic_index > specialized_index,
        "generic fallback must rank after specialized skill: {items:?}"
    );
    let generic = &items[generic_index];
    assert_eq!(
        generic["confidence"], "low",
        "generic fallback should be low confidence: {generic}"
    );
    assert_reason(generic, "fallback:generic");
}

#[test]
fn golden_rust_performance_review_tracks_principle() {
    let (sb, _) = setup_base_catalog();
    let items = sb.suggest(&[
        "suggest",
        "review",
        "my",
        "code",
        "--language",
        "rust",
        "--principle",
        "performance",
        "--path",
        "src/lib.rs",
        "--json",
    ]);

    let top = &items[0];
    assert_eq!(
        top["name"], "rust-performance-review",
        "top match should be rust-performance-review: {items:?}"
    );
    assert_eq!(top["confidence"], "high", "specialized match: {top}");
    assert_reason(top, "language:rust");
    assert_reason(top, "principle:performance");
    assert_reason(top, "task:review");
    assert_absent(&items, "python-review", "rust performance context");
}

#[test]
fn golden_python_path_detection_excludes_rust_skills() {
    let (sb, _) = setup_base_catalog();
    let items = sb.suggest(&[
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

    let top = &items[0];
    assert_eq!(
        top["name"], "python-review",
        "top match should be python-review: {items:?}"
    );
    assert_eq!(top["confidence"], "high", "specialized match: {top}");
    assert_reason(top, "language:python");
    assert_reason(top, "principle:security");
    assert_absent(&items, "rust-security-review", "python context");
    assert_absent(&items, "rust-performance-review", "python context");
}

#[test]
fn golden_generic_fallback_when_no_specialized_match() {
    // Catalog without any Rust/security specialist: only the generic skill can match.
    let sb = Sandbox::new();
    let skills_root = configure_skill_source(&sb);
    write_skill(
        &skills_root,
        "code-review",
        CODE_REVIEW_DESCRIPTION,
        &["review", "code"],
        "",
    );
    write_skill(
        &skills_root,
        "python-review",
        PYTHON_REVIEW_DESCRIPTION,
        &["python", "security", "review"],
        PYTHON_REVIEW_METADATA,
    );
    let items = sb.suggest(&[
        "suggest",
        "review",
        "my",
        "code",
        "--language",
        "rust",
        "--principle",
        "security",
        "--json",
    ]);
    let top = items
        .first()
        .unwrap_or_else(|| panic!("expected generic fallback: {items:?}"));
    assert_eq!(top["name"], "code-review", "fallback top match: {items:?}");
    assert_eq!(
        top["confidence"], "low",
        "fallback must be low confidence: {top}"
    );
    assert_reason(top, "fallback:generic");
    assert_absent(
        &items,
        "python-review",
        "rust context with wrong-language catalog",
    );

    // No Go specialist either: rust/python specialists are excluded by language.
    let (full_sb, _) = setup_base_catalog();
    let go_items = full_sb.suggest(&[
        "suggest",
        "review",
        "my",
        "code",
        "--language",
        "go",
        "--principle",
        "security",
        "--json",
    ]);
    let go_top = go_items
        .first()
        .unwrap_or_else(|| panic!("expected generic fallback for go context: {go_items:?}"));
    assert_eq!(
        go_top["name"], "code-review",
        "fallback top match: {go_items:?}"
    );
    assert_eq!(
        go_top["confidence"], "low",
        "go fallback must be low confidence: {go_top}"
    );
    assert_reason(go_top, "fallback:generic");
    for excluded in [
        "rust-security-review",
        "rust-performance-review",
        "python-review",
    ] {
        assert_absent(&go_items, excluded, "go context");
    }
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn run_git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed with {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn golden_changed_git_workspace_detects_modified_rust_file() {
    if !git_available() {
        eprintln!(
            "skipping golden_changed_git_workspace_detects_modified_rust_file: git unavailable"
        );
        return;
    }
    let (sb, _) = setup_base_catalog();
    let workspace = sb.workspace();
    run_git(&workspace, &["init"]);
    run_git(
        &workspace,
        &["config", "user.email", "golden@example.invalid"],
    );
    run_git(&workspace, &["config", "user.name", "Golden Routing"]);
    run_git(&workspace, &["config", "commit.gpgsign", "false"]);

    let src = workspace.join("src");
    fs::create_dir_all(&src).expect("create src");
    fs::write(src.join("lib.rs"), "pub fn review() {}\n").expect("write tracked file");
    run_git(&workspace, &["add", "src/lib.rs"]);
    run_git(&workspace, &["commit", "-m", "initial"]);
    fs::write(
        src.join("lib.rs"),
        "pub fn review() {}\npub fn changed() {}\n",
    )
    .expect("modify tracked file");

    let items = sb.suggest(&[
        "suggest",
        "review",
        "my",
        "code",
        "--changed",
        "--principle",
        "performance",
        "--json",
    ]);
    let top = &items[0];
    assert_eq!(
        top["name"], "rust-performance-review",
        "changed file should detect Rust and rank performance review: {items:?}"
    );
    assert_eq!(top["confidence"], "high", "specialized match: {top}");
    assert_reason(top, "language:rust");
    assert_reason(top, "principle:performance");
    assert_reason(top, "glob:**/*.rs");
}

#[test]
fn golden_legacy_tags_only_skill_infers_context() {
    let (sb, skills_root) = setup_base_catalog();
    write_skill(
        &skills_root,
        "legacy-rust-security",
        LEGACY_RUST_SECURITY_DESCRIPTION,
        &["rust", "security", "review"],
        "",
    );

    let items = sb.suggest(&[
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
    let legacy = item(&items, "legacy-rust-security", "legacy tags-only skill");
    assert_eq!(
        legacy["confidence"], "high",
        "legacy tags-only skill should infer high confidence: {legacy}"
    );
    assert_reason(legacy, "language:rust");
    assert_reason(legacy, "principle:security");
    assert_reason(legacy, "task:review");
}

#[test]
fn golden_no_context_preserves_legacy_ranking() {
    let (sb, _) = setup_base_catalog();
    let args = ["suggest", "review", "my", "code", "--json"];
    let first = sb.suggest(&args);
    assert_eq!(first.len(), 4, "unexpected no-context results: {first:?}");
    let expected = [
        ("code-review", 255, "high"),
        ("python-review", 130, "high"),
        ("rust-performance-review", 130, "high"),
        ("rust-security-review", 130, "high"),
    ];
    for (idx, (name, score, confidence)) in expected.iter().enumerate() {
        let entry = &first[idx];
        assert_eq!(entry["name"], *name, "no-context rank {idx}: {first:?}");
        assert_eq!(
            entry["score"], *score,
            "no-context score for {name}: {entry}"
        );
        assert_eq!(
            entry["confidence"], *confidence,
            "no-context confidence for {name}: {entry}"
        );
    }
    let second = sb.suggest(&args);
    assert_eq!(
        first, second,
        "no-context ranking must be deterministic across runs"
    );
}

#[test]
fn golden_hyphenated_task_metadata_matches_prompt_phrase() {
    let sb = Sandbox::new();
    let skills_root = configure_skill_source(&sb);
    write_skill(
        &skills_root,
        "incident-runbook",
        "Handle production incidents and outages.",
        &["incident", "runbook"],
        "languages: [rust]\ntasks: incident-response\n",
    );
    let items = sb.suggest(&[
        "suggest",
        "handle",
        "incident",
        "response",
        "--language",
        "rust",
        "--json",
    ]);
    let runbook = item(&items, "incident-runbook", "hyphenated task metadata");
    assert_reason(runbook, "task:incident-response");
    assert_eq!(runbook["confidence"], "high");
}

#[test]
fn golden_skill_creator_task_metadata_matches_prompt() {
    let sb = Sandbox::new();
    let skills_root = configure_skill_source(&sb);
    write_skill(
        &skills_root,
        "skill-creator",
        "Create and maintain skills for agents.",
        &["meta", "skills"],
        "tasks: create-skill, author-skill, edit-skill, maintain-skill\n",
    );
    let items = sb.suggest(&[
        "suggest",
        "create",
        "a",
        "skill",
        "--language",
        "rust",
        "--json",
    ]);
    let creator = item(&items, "skill-creator", "skill-creator metadata");
    assert_reason(creator, "task:create-skill");
    assert_reason(creator, "task:author-skill");
    assert!(
        !matched(creator).contains(&"task:edit-skill"),
        "unrelated task phrase must not match: {creator}"
    );
}

#[test]
fn golden_absolute_and_dot_paths_match_workspace_relative_globs() {
    let (sb, skills_root) = setup_base_catalog();
    write_skill(
        &skills_root,
        "workspace-src-review",
        "Review Rust source files.",
        &["review"],
        "languages: [rust]\ntasks: [review]\napplies_to: [\"src/**/*.rs\"]\n",
    );
    let absolute = sb.workspace().join("src/lib.rs");
    let absolute = absolute.to_string_lossy().into_owned();
    for path in [absolute.as_str(), "./src/lib.rs"] {
        let items = sb.suggest(&["suggest", "review", "my", "code", "--path", path, "--json"]);
        let review = item(&items, "workspace-src-review", path);
        assert_reason(review, "glob:src/**/*.rs");
        assert_eq!(review["confidence"], "high", "path {path}: {review}");
    }
}
