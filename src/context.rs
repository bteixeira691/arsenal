//! Workspace context detection for context-aware skill routing.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use regex::Regex;
use walkdir::WalkDir;

use crate::suggest::SuggestContext;

#[derive(Clone, Debug, Default)]
pub struct ContextRequest {
    pub languages: Vec<String>,
    pub principles: Vec<String>,
    pub paths: Vec<PathBuf>,
    pub changed: bool,
}

const KNOWN_LANGUAGES: &[&str] = &[
    "rust",
    "python",
    "javascript",
    "typescript",
    "go",
    "java",
    "kotlin",
    "ruby",
    "php",
    "csharp",
    "cpp",
    "c",
    "swift",
    "scala",
    "shell",
    "sql",
    "html",
    "css",
    "lua",
    "r",
    "dart",
    "elixir",
    "haskell",
    "zig",
];

const KNOWN_PRINCIPLES: &[&str] = &[
    "correctness",
    "security",
    "performance",
    "reliability",
    "maintainability",
    "readability",
    "style",
    "accessibility",
    "testing",
    "documentation",
    "architecture",
    "observability",
    "compatibility",
    "safety",
];

const MANIFEST_FILES: &[(&str, &str)] = &[
    ("Cargo.toml", "rust"),
    ("pyproject.toml", "python"),
    ("setup.py", "python"),
    ("go.mod", "go"),
    ("Gemfile", "ruby"),
    ("pom.xml", "java"),
    ("build.gradle", "java"),
    ("composer.json", "php"),
    ("Package.swift", "swift"),
];

pub fn canonical_language(input: &str) -> String {
    let normalized = input.trim().to_lowercase();
    let canonical = match normalized.as_str() {
        "rs" | "rust" => "rust",
        "py" | "python3" | "python" => "python",
        "ts" | "typescript" => "typescript",
        "js" | "node" | "javascript" => "javascript",
        "golang" | "go" => "go",
        "c++" | "cpp" => "cpp",
        "c#" | "csharp" => "csharp",
        "shell" | "bash" | "zsh" | "sh" => "shell",
        other => other,
    };
    canonical.to_string()
}

pub fn canonical_principle(input: &str) -> String {
    let normalized = input.trim().to_lowercase();
    let canonical = match normalized.as_str() {
        "perf" | "performance" => "performance",
        "docs" | "doc" | "documentation" => "documentation",
        "style" | "formatting" => "style",
        "maintainability" | "maintainable" => "maintainability",
        "security" | "secure" => "security",
        "correctness" | "correct" => "correctness",
        "reliability" | "reliable" => "reliability",
        "readability" | "readable" => "readability",
        "accessibility" | "a11y" => "accessibility",
        "testing" | "test" | "tests" => "testing",
        "architecture" | "design" => "architecture",
        "observability" | "monitoring" => "observability",
        "compatibility" | "compat" => "compatibility",
        "safety" => "safety",
        other => other,
    };
    canonical.to_string()
}

pub fn is_known_language(input: &str) -> bool {
    let canonical = canonical_language(input);
    KNOWN_LANGUAGES.contains(&canonical.as_str())
}

pub fn is_known_principle(input: &str) -> bool {
    let canonical = canonical_principle(input);
    KNOWN_PRINCIPLES.contains(&canonical.as_str())
}

fn extension_language(extension: &str) -> Option<&'static str> {
    match extension {
        "rs" => Some("rust"),
        "py" | "pyi" => Some("python"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "go" => Some("go"),
        "java" => Some("java"),
        "kt" | "kts" => Some("kotlin"),
        "rb" => Some("ruby"),
        "php" => Some("php"),
        "cs" | "csproj" => Some("csharp"),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "h" => Some("cpp"),
        "c" => Some("c"),
        "swift" => Some("swift"),
        "scala" => Some("scala"),
        "sh" | "bash" | "zsh" => Some("shell"),
        "sql" => Some("sql"),
        "html" | "htm" => Some("html"),
        "css" | "scss" | "less" => Some("css"),
        "lua" => Some("lua"),
        "r" => Some("r"),
        "dart" => Some("dart"),
        "ex" | "exs" => Some("elixir"),
        "hs" => Some("haskell"),
        "zig" => Some("zig"),
        _ => None,
    }
}

/// Manifest filename fallback. `package.json` is TypeScript when a sibling
/// `tsconfig.json` exists, otherwise JavaScript.
fn manifest_language_for_path(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    if let Some((_, language)) = MANIFEST_FILES.iter().find(|(file, _)| *file == name) {
        return Some(language);
    }
    match name {
        "package.json" => {
            let has_tsconfig = path
                .parent()
                .map(|dir| dir.join("tsconfig.json").is_file())
                .unwrap_or(false);
            Some(if has_tsconfig {
                "typescript"
            } else {
                "javascript"
            })
        }
        "Package.swift" => Some("swift"),
        _ if name.ends_with(".csproj") => Some("csharp"),
        _ => None,
    }
}

pub fn language_for_path(path: &Path) -> Option<&'static str> {
    if let Some(extension) = path.extension().and_then(|ext| ext.to_str())
        && let Some(language) = extension_language(&extension.to_lowercase())
    {
        return Some(language);
    }
    manifest_language_for_path(path)
}

fn split_terms(values: &[String]) -> Vec<String> {
    let mut terms = Vec::new();
    for value in values {
        for part in value.split(|c: char| c == ',' || c.is_whitespace()) {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                terms.push(trimmed.to_string());
            }
        }
    }
    terms
}

fn git_output(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_toplevel(cwd: &Path) -> Option<PathBuf> {
    let output = git_output(cwd, &["rev-parse", "--show-toplevel"])?;
    let line = output.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    Some(PathBuf::from(line))
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if normalized.file_name().is_some() {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push("..");
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

/// Normalize a path against `cwd`: paths under the workspace become relative
/// (without `.` components), while paths outside it stay absolute.
fn normalize_context_path(cwd: &Path, path: &Path) -> PathBuf {
    let base = if cwd.is_absolute() {
        lexical_normalize(cwd)
    } else {
        lexical_normalize(
            &std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(cwd),
        )
    };
    let absolute = if path.is_absolute() {
        lexical_normalize(path)
    } else {
        lexical_normalize(&base.join(path))
    };
    if let Ok(stripped) = absolute.strip_prefix(&base) {
        return stripped.to_path_buf();
    }
    if let Ok(canonical_cwd) = std::fs::canonicalize(&base) {
        if let Ok(stripped) = absolute.strip_prefix(&canonical_cwd) {
            return stripped.to_path_buf();
        }
        if let Ok(canonical_abs) = std::fs::canonicalize(&absolute)
            && let Ok(stripped) = canonical_abs.strip_prefix(&canonical_cwd)
        {
            return stripped.to_path_buf();
        }
    }
    absolute
}

fn map_discovered_path(root: &Path, cwd: &Path, relative: &str) -> PathBuf {
    normalize_context_path(cwd, &root.join(relative))
}

fn git_changed_paths(root: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut names: Vec<String> = Vec::new();
    if let Some(diff) = git_output(root, &["diff", "--name-only", "HEAD"]) {
        names.extend(
            diff.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string),
        );
        if let Some(untracked) = git_output(root, &["ls-files", "--others", "--exclude-standard"]) {
            names.extend(
                untracked
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_string),
            );
        }
    } else if let Some(fallback) = git_output(
        root,
        &["ls-files", "--modified", "--others", "--exclude-standard"],
    ) {
        names.extend(
            fallback
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string),
        );
    }
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|name| map_discovered_path(root, cwd, &name))
        .collect()
}

fn git_sample_paths(root: &Path, cwd: &Path) -> Vec<PathBuf> {
    let Some(output) = git_output(root, &["ls-files"]) else {
        return Vec::new();
    };
    let mut names: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    names.sort();
    names.truncate(200);
    names
        .into_iter()
        .map(|name| map_discovered_path(root, cwd, &name))
        .collect()
}

fn skipped_dir(name: &str) -> bool {
    matches!(
        name,
        "target" | "node_modules" | "vendor" | "dist" | "build"
    )
}

fn walk_sample_paths(cwd: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in WalkDir::new(cwd)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_dir() {
                !(name.starts_with('.') || skipped_dir(&name))
            } else {
                !name.starts_with('.')
            }
        })
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let relative = path.strip_prefix(cwd).unwrap_or(path);
        paths.push(relative.to_path_buf());
        if paths.len() >= 200 {
            break;
        }
    }
    paths.sort();
    paths
}

/// Detect manifest languages directly inside `dir`. Returns existing manifest
/// paths alongside their languages so callers can include them in the context.
fn manifests_in_dir(dir: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut found = Vec::new();
    if !dir.is_dir() {
        return found;
    }
    for (file, _) in MANIFEST_FILES {
        let path = dir.join(file);
        if path.is_file()
            && let Some(language) = manifest_language_for_path(&path)
        {
            found.push((path, language));
        }
    }
    let package = dir.join("package.json");
    if package.is_file()
        && let Some(language) = manifest_language_for_path(&package)
        && !found.iter().any(|(existing, _)| existing == &package)
    {
        found.push((package, language));
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".csproj"))
                && path.is_file()
            {
                found.push((path, "csharp"));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

pub fn resolve(cwd: &Path, request: &ContextRequest) -> SuggestContext {
    let explicit_languages: BTreeSet<String> = split_terms(&request.languages)
        .into_iter()
        .map(|value| canonical_language(&value))
        .collect();
    let explicit_principles: BTreeSet<String> = split_terms(&request.principles)
        .into_iter()
        .map(|value| canonical_principle(&value))
        .collect();

    if explicit_languages.is_empty()
        && explicit_principles.is_empty()
        && request.paths.is_empty()
        && !request.changed
    {
        return SuggestContext::default();
    }

    let mut paths: Vec<PathBuf> = Vec::new();
    let push_path = |paths: &mut Vec<PathBuf>, path: PathBuf| {
        let path = normalize_context_path(cwd, &path);
        if !paths.iter().any(|existing| existing == &path) {
            paths.push(path);
        }
    };
    for path in &request.paths {
        push_path(&mut paths, path.clone());
    }

    let mut detected_languages: BTreeSet<String> = BTreeSet::new();
    let mut git_root: Option<PathBuf> = None;

    if request.changed {
        if let Some(root) = git_toplevel(cwd) {
            let changed = git_changed_paths(&root, cwd);
            if changed.is_empty() {
                let mut sample = git_sample_paths(&root, cwd);
                if sample.is_empty() {
                    sample = walk_sample_paths(cwd);
                }
                for path in sample {
                    push_path(&mut paths, path);
                }
                for (manifest, language) in manifests_in_dir(&root) {
                    push_path(&mut paths, manifest);
                    detected_languages.insert(language.to_string());
                }
                if root != cwd {
                    for (manifest, language) in manifests_in_dir(cwd) {
                        push_path(&mut paths, manifest);
                        detected_languages.insert(language.to_string());
                    }
                }
            } else {
                for path in changed {
                    push_path(&mut paths, path);
                }
            }
            git_root = Some(root);
        } else {
            let sample = walk_sample_paths(cwd);
            for path in sample {
                push_path(&mut paths, path);
            }
        }
    }

    // Language detection from extensions/manifests among collected paths.
    for path in &paths {
        let looked_up = if path.is_absolute() {
            path.clone()
        } else {
            cwd.join(path)
        };
        if let Some(language) = language_for_path(&looked_up) {
            detected_languages.insert(language.to_string());
        }
    }

    // Manifest fallback when path detection produced nothing (or discovery
    // needed root manifests).
    if detected_languages.is_empty() && (request.changed || !request.paths.is_empty()) {
        let mut dirs: Vec<PathBuf> = vec![cwd.to_path_buf()];
        if let Some(root) = &git_root
            && !dirs.iter().any(|dir| dir == root)
        {
            dirs.push(root.clone());
        }
        for dir in dirs {
            for (manifest, language) in manifests_in_dir(&dir) {
                push_path(&mut paths, manifest);
                detected_languages.insert(language.to_string());
            }
        }
    }

    let mut languages: BTreeSet<String> = explicit_languages;
    languages.extend(detected_languages);
    let principles: BTreeSet<String> = explicit_principles;

    SuggestContext {
        languages: languages.into_iter().collect(),
        principles: principles.into_iter().collect(),
        paths,
    }
}

fn glob_regex(pattern: &str) -> Result<Regex, regex::Error> {
    let normalized = pattern.replace('\\', "/");
    let chars: Vec<char> = normalized.chars().collect();
    let mut source = String::from("^");
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '*' => {
                if index + 1 < chars.len() && chars[index + 1] == '*' {
                    index += 2;
                    if index < chars.len() && chars[index] == '/' {
                        index += 1;
                        source.push_str("(?:.*/)?");
                    } else {
                        source.push_str(".*");
                    }
                    continue;
                }
                source.push_str("[^/]*");
            }
            '?' => source.push_str("[^/]"),
            other => source.push_str(&regex::escape(&other.to_string())),
        }
        index += 1;
    }
    source.push('$');
    Regex::new(&source)
}

pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let Ok(regex) = glob_regex(pattern) else {
        return false;
    };
    let normalized_path = path.replace('\\', "/");
    if regex.is_match(&normalized_path) {
        return true;
    }
    if !pattern.replace('\\', "/").contains('/')
        && let Some(basename) = normalized_path.rsplit('/').next()
        && regex.is_match(basename)
    {
        return true;
    }
    false
}

fn brackets_balanced(pattern: &str) -> bool {
    let mut depth: usize = 0;
    for ch in pattern.chars() {
        match ch {
            '[' => depth += 1,
            ']' => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    depth == 0
}

pub fn glob_is_valid(pattern: &str) -> bool {
    !pattern.trim().is_empty() && brackets_balanced(pattern) && glob_regex(pattern).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn init_git(dir: &Path) -> bool {
        if !git_available() {
            return false;
        }
        let init = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["init"])
            .output();
        if !init.map(|o| o.status.success()).unwrap_or(false) {
            return false;
        }
        let _ = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["config", "user.email", "test@example.com"])
            .output();
        let _ = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["config", "user.name", "Test User"])
            .output();
        true
    }

    #[test]
    fn language_aliases_and_known_helpers() {
        assert_eq!(canonical_language(" RS "), "rust");
        assert_eq!(canonical_language("py"), "python");
        assert_eq!(canonical_language("node"), "javascript");
        assert_eq!(canonical_language("TS"), "typescript");
        assert_eq!(canonical_language("c++"), "cpp");
        assert_eq!(canonical_language("c#"), "csharp");
        assert_eq!(canonical_language("zsh"), "shell");
        assert_eq!(canonical_language("Golang"), "go");
        assert_eq!(canonical_language("CustomLang"), "customlang");
        assert!(is_known_language("rust"));
        assert!(is_known_language("python3"));
        assert!(is_known_language("bash"));
        assert!(!is_known_language("customlang"));
        assert!(!is_known_language("markdown"));
    }

    #[test]
    fn principle_aliases_and_known_helpers() {
        assert_eq!(canonical_principle("PERF"), "performance");
        assert_eq!(canonical_principle("doc"), "documentation");
        assert_eq!(canonical_principle("formatting"), "style");
        assert_eq!(canonical_principle("a11y"), "accessibility");
        assert_eq!(canonical_principle("tests"), "testing");
        assert_eq!(canonical_principle("compat"), "compatibility");
        assert_eq!(canonical_principle("Custom"), "custom");
        assert!(is_known_principle("secure"));
        assert!(is_known_principle("design"));
        assert!(!is_known_principle("custom"));
    }

    #[test]
    fn extension_detection() {
        assert_eq!(language_for_path(Path::new("src/main.rs")), Some("rust"));
        assert_eq!(language_for_path(Path::new("app.PY")), Some("python"));
        assert_eq!(
            language_for_path(Path::new("web/app.tsx")),
            Some("typescript")
        );
        assert_eq!(
            language_for_path(Path::new("script.mjs")),
            Some("javascript")
        );
        assert_eq!(language_for_path(Path::new("include/foo.hpp")), Some("cpp"));
        assert_eq!(language_for_path(Path::new("main.c")), Some("c"));
        assert_eq!(language_for_path(Path::new("build.sh")), Some("shell"));
        assert_eq!(language_for_path(Path::new("Cargo.toml")), Some("rust"));
        assert_eq!(language_for_path(Path::new("go.mod")), Some("go"));
        assert_eq!(language_for_path(Path::new("App.csproj")), Some("csharp"));
        assert_eq!(language_for_path(Path::new("unknown.xyz")), None);
    }

    #[test]
    fn empty_request_returns_empty_context() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        let context = resolve(dir.path(), &ContextRequest::default());
        assert_eq!(context, SuggestContext::default());
        assert!(context.languages.is_empty());
        assert!(context.principles.is_empty());
        assert!(context.paths.is_empty());
    }

    #[test]
    fn explicit_paths_and_terms_are_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let request = ContextRequest {
            languages: vec!["rs, py".into(), "Rust".into()],
            principles: vec!["secure formatting".into(), "PERF".into()],
            paths: vec![
                PathBuf::from("src/lib.rs"),
                PathBuf::from("scripts/app.py"),
                PathBuf::from("src/lib.rs"),
            ],
            changed: false,
        };
        let context = resolve(dir.path(), &request);
        assert_eq!(context.languages, vec!["python", "rust"]);
        assert_eq!(context.principles, vec!["performance", "security", "style"]);
        assert_eq!(
            context.paths,
            vec![PathBuf::from("src/lib.rs"), PathBuf::from("scripts/app.py")]
        );
    }

    #[test]
    fn manifest_fallback_for_explicit_manifest_paths() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("package.json"), "{}").unwrap();
        fs::write(dir.path().join("tsconfig.json"), "{}").unwrap();
        let request = ContextRequest {
            paths: vec![PathBuf::from("package.json")],
            ..ContextRequest::default()
        };
        let context = resolve(dir.path(), &request);
        assert_eq!(context.languages, vec!["typescript"]);
    }

    #[test]
    fn glob_matching() {
        assert!(glob_matches("**/*.rs", "src/lib.rs"));
        assert!(glob_matches("**/*.rs", "lib.rs"));
        assert!(!glob_matches("**/*.rs", "src/lib.py"));
        assert!(glob_matches("src/*.ts", "src/a.ts"));
        assert!(!glob_matches("src/*.ts", "src/x/a.ts"));
        assert!(glob_matches("*.rs", "src/lib.rs"));
        assert!(glob_matches("src/?.rs", "src/a.rs"));
        assert!(!glob_matches("src/?.rs", "src/ab.rs"));
        assert!(glob_matches("src/**/test/*.rs", "src/test/a.rs"));
        assert!(glob_matches("src/**/test/*.rs", "src/x/y/test/a.rs"));
        assert!(glob_matches("src\\**\\*.rs", "src\\a\\b.rs"));
        assert!(glob_matches("literal[1].txt", "literal[1].txt"));
        assert!(!glob_matches("literal[1].txt", "literal1.txt"));
    }

    #[test]
    fn glob_validity() {
        assert!(glob_is_valid("**/*.rs"));
        assert!(glob_is_valid("*.ts"));
        assert!(glob_is_valid("[ab].rs"));
        assert!(!glob_is_valid(""));
        assert!(!glob_is_valid("   "));
        assert!(!glob_is_valid("["));
        assert!(!glob_is_valid("]"));
        assert!(!glob_is_valid("[unclosed"));
    }

    #[test]
    fn git_changed_detection() {
        let dir = tempfile::tempdir().unwrap();
        if !init_git(dir.path()) {
            return;
        }
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        let status = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["add", "."])
            .status()
            .unwrap();
        assert!(status.success());
        let commit = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["commit", "-m", "initial"])
            .status()
            .unwrap();
        assert!(commit.success());

        fs::write(
            dir.path().join("src/main.rs"),
            "fn main() { println!(); }\n",
        )
        .unwrap();
        fs::write(dir.path().join("src/extra.py"), "print('hi')\n").unwrap();

        let context = resolve(
            dir.path(),
            &ContextRequest {
                changed: true,
                ..ContextRequest::default()
            },
        );
        assert!(context.paths.contains(&PathBuf::from("src/main.rs")));
        assert!(context.paths.contains(&PathBuf::from("src/extra.py")));
        assert!(context.languages.contains(&"rust".to_string()));
        assert!(context.languages.contains(&"python".to_string()));
    }

    #[test]
    fn git_changed_clean_tree_falls_back_to_samples() {
        let dir = tempfile::tempdir().unwrap();
        if !init_git(dir.path()) {
            return;
        }
        fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.rs"), "pub fn x() {}\n").unwrap();
        let _ = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["add", "."])
            .status();
        let _ = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["commit", "-m", "initial"])
            .status();

        let context = resolve(
            dir.path(),
            &ContextRequest {
                changed: true,
                ..ContextRequest::default()
            },
        );
        assert!(context.languages.contains(&"rust".to_string()));
        assert!(context.paths.contains(&PathBuf::from("src/lib.rs")));
        assert!(context.paths.contains(&PathBuf::from("Cargo.toml")));
        assert!(context.paths.iter().all(|path| !path.is_absolute()));
    }

    #[test]
    fn changed_without_git_walks_workspace() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        fs::create_dir_all(dir.path().join("target")).unwrap();
        fs::write(dir.path().join("target/ignored.rs"), "fn ignored() {}\n").unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.rs"), "pub fn x() {}\n").unwrap();

        let context = resolve(
            dir.path(),
            &ContextRequest {
                changed: true,
                ..ContextRequest::default()
            },
        );
        assert!(context.languages.contains(&"rust".to_string()));
        assert!(context.paths.contains(&PathBuf::from("src/lib.rs")));
        assert!(!context.paths.contains(&PathBuf::from("target/ignored.rs")));
    }

    #[test]
    fn explicit_absolute_and_dot_paths_normalize_inside_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(&src).unwrap();
        let absolute = src.join("lib.rs");
        fs::write(&absolute, "pub fn x() {}\n").unwrap();
        let outside = dir
            .path()
            .parent()
            .unwrap()
            .join("arsenal-outside-workspace")
            .join("main.rs");

        let request = ContextRequest {
            paths: vec![
                absolute,
                PathBuf::from("./src/lib.rs"),
                PathBuf::from("src/lib.rs"),
                outside.clone(),
            ],
            ..ContextRequest::default()
        };
        let context = resolve(dir.path(), &request);
        assert_eq!(context.paths, vec![PathBuf::from("src/lib.rs"), outside]);
    }

    #[test]
    fn explicit_manifest_path_normalizes_for_glob_matching() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        let request = ContextRequest {
            paths: vec![dir.path().join("Cargo.toml"), PathBuf::from("./Cargo.toml")],
            ..ContextRequest::default()
        };
        let context = resolve(dir.path(), &request);
        assert_eq!(context.paths, vec![PathBuf::from("Cargo.toml")]);
        assert_eq!(context.languages, vec!["rust"]);
        assert!(glob_matches(
            "Cargo.toml",
            &context.paths[0].to_string_lossy()
        ));
    }
}
