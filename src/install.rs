//! Install skills and other assets from a git repository (GitHub tree/blob
//! URLs, shorthand `owner/repo`, or any git URL).
//!
//! The repository is cloned into a temporary directory, the requested asset is
//! located, and only that asset is copied into the destination root. The
//! temporary clone is always removed.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use wait_timeout::ChildExt;
use walkdir::WalkDir;

use crate::asset::{self, Kind};
use crate::config;

#[derive(Clone, Debug)]
pub struct Request {
    pub url: String,
    pub kind: Kind,
    /// Source root that receives the asset (e.g. `~/.claude/skills`).
    pub dest: PathBuf,
    pub name: Option<String>,
    pub reference: Option<String>,
    pub subdir: Option<String>,
    /// Replace an existing destination after moving it to the trash.
    pub force: bool,
    /// Override the trash base directory (tests).
    pub trash_dir: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub path: PathBuf,
    pub kind: Kind,
    pub name: String,
    pub files: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Clone,
    Resolve,
    Copy,
    Done,
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub phase: Phase,
    pub percent: Option<u8>,
    pub detail: String,
}

impl Progress {
    pub fn start(detail: impl Into<String>) -> Self {
        Progress {
            phase: Phase::Clone,
            percent: None,
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub clone_url: String,
    pub reference: Option<String>,
    pub subdir: Option<String>,
}

const MAX_CLONE_BYTES: u64 = 512 * 1024 * 1024;

/// Parse a GitHub repository, tree, or blob URL (or a generic git URL /
/// `owner/repo` shorthand) into a clone URL plus optional ref and subdirectory.
pub fn parse_url(input: &str) -> Result<ParsedUrl> {
    let input = input.trim();
    if input.is_empty() {
        bail!("repository URL is required");
    }
    let without_query = input.split(['?', '#']).next().unwrap_or(input);
    let trimmed = without_query.trim_end_matches('/');

    let web = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"));

    if let Some(rest) = web {
        let segments: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
        if segments.len() < 2 {
            bail!("expected a GitHub repository URL, got `{input}`");
        }
        let owner = segments[0];
        let repo = segments[1].trim_end_matches(".git");
        if repo.is_empty() {
            bail!("missing repository name in `{input}`");
        }
        let clone_url = format!("https://github.com/{owner}/{repo}.git");
        if segments.len() == 2 {
            return Ok(ParsedUrl {
                clone_url,
                reference: None,
                subdir: None,
            });
        }
        let marker = segments[2];
        if marker != "tree" && marker != "blob" {
            bail!(
                "unsupported GitHub URL `{input}`; expected a repository, tree/<ref>/..., or blob/<ref>/... URL"
            );
        }
        let reference = segments.get(3).map(|value| (*value).to_string());
        if reference.as_deref().unwrap_or_default().is_empty() {
            bail!("missing ref in `{input}`");
        }
        let subdir = if segments.len() > 4 {
            Some(segments[4..].join("/"))
        } else {
            None
        };
        if marker == "blob" && subdir.is_none() {
            bail!("blob URL `{input}` is missing a file path");
        }
        return Ok(ParsedUrl {
            clone_url,
            reference,
            subdir,
        });
    }

    let looks_like_git = trimmed.starts_with("git@")
        || trimmed.starts_with("ssh://")
        || trimmed.starts_with("git://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("file://");
    if looks_like_git {
        return Ok(ParsedUrl {
            clone_url: trimmed.to_string(),
            reference: None,
            subdir: None,
        });
    }

    let shorthand: Vec<&str> = trimmed.split('/').filter(|part| !part.is_empty()).collect();
    if shorthand.len() == 2 && !shorthand[0].contains('.') {
        return Ok(ParsedUrl {
            clone_url: format!(
                "https://github.com/{}/{}.git",
                shorthand[0],
                shorthand[1].trim_end_matches(".git")
            ),
            reference: None,
            subdir: None,
        });
    }

    bail!("`{input}` is not a GitHub or git repository URL")
}

pub fn repo_name(clone_url: &str) -> String {
    let trimmed = clone_url.trim_end_matches('/').trim_end_matches(".git");
    trimmed
        .rsplit(['/', ':'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("asset")
        .to_string()
}

pub fn install(request: &Request) -> Result<Installed> {
    install_with_progress(request, &mut |_| {})
}

pub fn install_with_progress(
    request: &Request,
    progress: &mut dyn FnMut(Progress),
) -> Result<Installed> {
    let destinations = std::slice::from_ref(&request.dest);
    let mut installed = install_many_with_progress(request, destinations, progress)?;
    installed
        .pop()
        .ok_or_else(|| anyhow::anyhow!("install produced no result"))
}

/// Install an asset into multiple destination roots, cloning and resolving the
/// source once and copying the resolved asset into each destination.
pub fn install_many(request: &Request, destinations: &[PathBuf]) -> Result<Vec<Installed>> {
    install_many_with_progress(request, destinations, &mut |_| {})
}

pub fn install_many_with_progress(
    request: &Request,
    destinations: &[PathBuf],
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<Installed>> {
    if destinations.is_empty() {
        bail!("at least one destination is required");
    }
    let parsed = parse_url(&request.url)?;
    let reference = request
        .reference
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or(parsed.reference);
    let subdir = request
        .subdir
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or(parsed.subdir);
    if let Some(reference) = &reference {
        validate_ref(reference)?;
    }

    progress(Progress {
        phase: Phase::Clone,
        percent: None,
        detail: format!("cloning {}", parsed.clone_url),
    });
    let workspace = tempfile::tempdir().context("creating a temporary directory")?;
    clone_repo(
        &parsed.clone_url,
        reference.as_deref(),
        workspace.path(),
        progress,
    )?;
    let repo_root = workspace.path();
    let clone_bytes = WalkDir::new(repo_root)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum::<u64>();
    if clone_bytes > MAX_CLONE_BYTES {
        bail!(
            "repository is {} bytes; the clone limit is {} bytes",
            clone_bytes,
            MAX_CLONE_BYTES
        );
    }
    progress(Progress {
        phase: Phase::Resolve,
        percent: None,
        detail: "locating the asset".into(),
    });
    let base = match subdir.as_deref() {
        Some(subdir) => join_subdir(repo_root, subdir)?,
        None => repo_root.to_path_buf(),
    };
    if !base.exists() {
        bail!(
            "path `{}` does not exist in `{}`",
            subdir.as_deref().unwrap_or("."),
            request.url
        );
    }

    let default_name = repo_name(&parsed.clone_url);
    let (source, name, is_skill) = match request.kind {
        Kind::Skill => {
            let directory = resolve_skill(&base, request.name.as_deref(), repo_root)?;
            let name = requested_or(
                &request.name,
                declared_skill_name(&directory)
                    .unwrap_or_else(|| default_skill_name(&directory, repo_root, &default_name)),
            );
            (directory, name, true)
        }
        _ => {
            let file = resolve_file(&base, request.name.as_deref(), &default_name)?;
            let name = requested_or(
                &request.name,
                file.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| default_name.clone()),
            );
            (file, name, false)
        }
    };

    let name = asset::slugify(&name).trim_end_matches(".md").to_string();
    if name.is_empty() {
        bail!("could not derive a valid name; pass --name");
    }
    if name.chars().count() > 64 {
        bail!("name `{name}` is longer than 64 characters; pass --name");
    }

    let targets: Vec<PathBuf> = destinations
        .iter()
        .map(|root| {
            if is_skill {
                root.join(&name)
            } else {
                root.join(format!("{name}.md"))
            }
        })
        .collect();
    for destination in &targets {
        let parent = parent_dir(destination);
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        if fs::symlink_metadata(destination).is_ok() && !request.force {
            bail!(
                "{} already exists; pass --force to replace it (the old copy is moved to trash)",
                destination.display()
            );
        }
    }
    if !is_skill
        && fs::symlink_metadata(&source).is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        bail!("`{}` is a symbolic link", source.display());
    }

    let trash = request.trash_dir.clone().unwrap_or_else(config::data_dir);
    let mut installed = Vec::with_capacity(targets.len());
    // Each destination is staged inside its own root and swapped into place
    // only after the staged copy verifies. If a later destination fails,
    // earlier completed destinations stay installed; the failing destination
    // keeps its previous copy and leaves no partial target behind.
    for destination in targets {
        let root = parent_dir(&destination);
        progress(Progress {
            phase: Phase::Copy,
            percent: None,
            detail: format!("copying to {}", destination.display()),
        });
        let files = if is_skill {
            let staging = tempfile::Builder::new()
                .prefix(".arsenal-install-")
                .tempdir_in(root)
                .with_context(|| format!("staging in {}", root.display()))?;
            let files = asset::copy_tree(&source, staging.path())
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("staging copy for {}", destination.display()))?;
            if !staging.path().join("SKILL.md").is_file() {
                bail!(
                    "copied skill is missing SKILL.md at {}",
                    destination.display()
                );
            }
            replace_installed(staging.path(), &destination, &trash)?;
            let _ = staging.keep();
            files
        } else {
            let temporary = tempfile::NamedTempFile::new_in(root)
                .with_context(|| format!("staging in {}", root.display()))?;
            fs::copy(&source, temporary.path())
                .with_context(|| format!("staging copy for {}", destination.display()))?;
            replace_installed(temporary.path(), &destination, &trash)?;
            let _ = temporary.keep();
            1
        };
        installed.push(Installed {
            path: destination,
            kind: request.kind,
            name: name.clone(),
            files,
        });
    }

    let total_files: usize = installed.iter().map(|entry| entry.files).sum();
    progress(Progress {
        phase: Phase::Done,
        percent: Some(100),
        detail: format!("installed {} file(s)", total_files),
    });
    Ok(installed)
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn restore_installed(previous: &Path, destination: &Path) -> std::io::Result<()> {
    match fs::rename(previous, destination) {
        Ok(()) => Ok(()),
        Err(_) => {
            if previous.is_dir() {
                asset::copy_tree(previous, destination)
                    .map(|_| ())
                    .map_err(std::io::Error::other)?;
                fs::remove_dir_all(previous)
            } else {
                fs::copy(previous, destination)?;
                fs::remove_file(previous)
            }
        }
    }
}

fn replace_installed(staged: &Path, destination: &Path, trash: &Path) -> Result<()> {
    let previous = if fs::symlink_metadata(destination).is_ok() {
        Some(
            asset::trash_path(destination, trash)
                .map_err(anyhow::Error::msg)
                .with_context(|| {
                    format!("replacing existing destination {}", destination.display())
                })?,
        )
    } else {
        None
    };
    match fs::rename(staged, destination) {
        Ok(()) => Ok(()),
        Err(error) => {
            if let Some(previous) = previous {
                let _ = restore_installed(&previous, destination);
            }
            Err(error).with_context(|| format!("installing {}", destination.display()))
        }
    }
}

fn requested_or(requested: &Option<String>, fallback: String) -> String {
    requested
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or(fallback)
}

fn default_skill_name(directory: &Path, repo_root: &Path, repo_name: &str) -> String {
    if directory == repo_root {
        return repo_name.to_string();
    }
    directory
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| repo_name.to_string())
}

fn declared_skill_name(directory: &Path) -> Option<String> {
    let text = fs::read_to_string(directory.join("SKILL.md")).ok()?;
    let frontmatter = asset::split_frontmatter(&text);
    frontmatter
        .fields
        .get("name")
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

fn validate_ref(reference: &str) -> Result<()> {
    if reference.trim().is_empty() {
        bail!("git ref is empty");
    }
    if reference.starts_with('-') || reference.chars().any(char::is_whitespace) {
        bail!("invalid git ref `{reference}`");
    }
    Ok(())
}

fn join_subdir(root: &Path, subdir: &str) -> Result<PathBuf> {
    if subdir.starts_with('/') {
        bail!("invalid subdirectory `{subdir}`");
    }
    let relative = Path::new(subdir.trim_matches('/'));
    for component in relative.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => {}
            _ => bail!("invalid subdirectory `{subdir}`"),
        }
    }
    let joined = root.join(relative);
    if joined.exists() {
        let canonical_root =
            fs::canonicalize(root).with_context(|| format!("resolving {}", root.display()))?;
        let canonical_joined =
            fs::canonicalize(&joined).with_context(|| format!("resolving {}", joined.display()))?;
        if !canonical_joined.starts_with(&canonical_root) {
            bail!("subdirectory `{subdir}` resolves outside the repository");
        }
        return Ok(canonical_joined);
    }
    Ok(joined)
}

fn clone_repo(
    url: &str,
    reference: Option<&str>,
    destination: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    if let Err(error) = attempt_shallow_clone(url, reference, destination, progress) {
        if reference.is_none() {
            return Err(error);
        }
        // A commit SHA (or a ref shallow clone cannot resolve) needs a full
        // clone. The failed attempt may have left a partial directory behind.
        let _ = fs::remove_dir_all(destination);
        fs::create_dir_all(destination)?;
        progress(Progress {
            phase: Phase::Clone,
            percent: None,
            detail: "retrying with a full clone".into(),
        });
        run_clone_command(url, None, None, destination, progress)?;
        let reference = reference.expect("checked above");
        let mut checkout = Command::new("git");
        checkout
            .arg("-C")
            .arg(destination)
            .arg("checkout")
            .arg(reference)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = checkout
            .spawn()
            .with_context(|| format!("checking out `{reference}`"))?;
        let status = match child
            .wait_timeout(Duration::from_secs(60))
            .context("waiting for `git checkout`")?
        {
            Some(status) => status,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("git checkout timed out for `{url}`");
            }
        };
        if !status.success() {
            bail!("git checkout `{reference}` failed in `{url}`");
        }
    }
    Ok(())
}

fn attempt_shallow_clone(
    url: &str,
    reference: Option<&str>,
    destination: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    run_clone_command(url, Some("1"), reference, destination, progress)
}

fn run_clone_command(
    url: &str,
    depth: Option<&str>,
    reference: Option<&str>,
    destination: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    const CLONE_TIMEOUT: Duration = Duration::from_secs(300);
    let mut command = Command::new("git");
    command
        .arg("clone")
        .arg("--progress")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_HTTP_LOW_SPEED_LIMIT", "1000")
        .env("GIT_HTTP_LOW_SPEED_TIME", "30");
    if let Some(depth) = depth {
        command.arg("--depth").arg(depth).arg("--no-tags");
    }
    if let Some(reference) = reference {
        command.arg("--branch").arg(reference);
    }
    command
        .arg(url)
        .arg(destination)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .with_context(|| "running `git clone` (is git installed?)")?;
    let (sender, receiver) = mpsc::channel();
    let stderr = child.stderr.take();
    let reader = thread::spawn(move || {
        if let Some(stderr) = stderr {
            stream_progress(stderr, &mut |progress| {
                let _ = sender.send(progress);
            });
        }
    });

    let started = Instant::now();
    let mut last_size_check = Instant::now();
    let status = loop {
        while let Ok(progress_event) = receiver.try_recv() {
            progress(progress_event);
        }
        if last_size_check.elapsed() >= Duration::from_secs(1) {
            last_size_check = Instant::now();
            if clone_size(destination) > MAX_CLONE_BYTES {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                bail!("git clone exceeded the {MAX_CLONE_BYTES}-byte limit");
            }
        }
        match child
            .wait_timeout(Duration::from_millis(100))
            .context("waiting for `git clone`")?
        {
            Some(status) => break status,
            None if started.elapsed() > CLONE_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                bail!("git clone timed out for `{url}`");
            }
            None => {}
        }
    };
    let _ = reader.join();
    if !status.success() {
        bail!("git clone failed for `{url}`");
    }
    Ok(())
}

fn clone_size(path: &Path) -> u64 {
    WalkDir::new(path)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

fn stream_progress(mut reader: impl Read, progress: &mut dyn FnMut(Progress)) {
    let mut pending = String::new();
    let mut buffer = [0u8; 2048];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                pending.push_str(&String::from_utf8_lossy(&buffer[..read]));
                while let Some(index) = pending.find(['\r', '\n']) {
                    let line = pending[..index].trim().to_string();
                    pending.drain(..=index);
                    emit_progress_line(&line, progress);
                }
            }
            Err(_) => break,
        }
    }
    let line = pending.trim();
    if !line.is_empty() {
        emit_progress_line(line, progress);
    }
}

fn emit_progress_line(line: &str, progress: &mut dyn FnMut(Progress)) {
    if line.is_empty() {
        return;
    }
    progress(Progress {
        phase: Phase::Clone,
        percent: parse_percent(line),
        detail: line.to_string(),
    });
}

fn parse_percent(line: &str) -> Option<u8> {
    let percent_index = line.find('%')?;
    let prefix = &line[..percent_index];
    let digits: String = prefix
        .chars()
        .rev()
        .take_while(|character| character.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse::<u8>().ok().map(|value| value.min(100))
}

fn resolve_skill(base: &Path, requested_name: Option<&str>, repo_root: &Path) -> Result<PathBuf> {
    let base = if base.is_file() {
        if fs::symlink_metadata(base).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            bail!("`{}` is a symbolic link", display_relative(repo_root, base));
        }
        if base.file_name().is_some_and(|name| name == "SKILL.md") {
            base.parent()
                .context("SKILL.md has no parent directory")?
                .to_path_buf()
        } else {
            bail!(
                "`{}` is not a SKILL.md file; point at a skill directory",
                display_relative(repo_root, base)
            );
        }
    } else {
        base.to_path_buf()
    };

    let entrypoint = base.join("SKILL.md");
    if entrypoint.is_file() {
        if fs::symlink_metadata(&entrypoint).is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            bail!("`{}` is a symbolic link", entrypoint.display());
        }
        return Ok(base);
    }

    let mut candidates = discover_skills(&base);
    candidates.sort();
    if let Some(requested) = requested_name {
        let wanted = asset::slugify(requested);
        if let Some(found) = candidates.iter().find(|path| {
            path.file_name()
                .map(|name| asset::slugify(&name.to_string_lossy()) == wanted)
                .unwrap_or(false)
        }) {
            return Ok(found.clone());
        }
    }
    match candidates.as_slice() {
        [] => bail!(
            "no SKILL.md found under `{}`; pass the GitHub tree URL of a skill or --subdir",
            display_relative(repo_root, &base)
        ),
        [only] => Ok(only.clone()),
        many => bail!(
            "found {} skills under `{}`; point at one with its GitHub tree URL or --subdir: {}",
            many.len(),
            display_relative(repo_root, &base),
            many.iter()
                .take(8)
                .map(|path| display_relative(repo_root, path))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn resolve_file(base: &Path, requested_name: Option<&str>, repo_name: &str) -> Result<PathBuf> {
    if base.is_file() {
        if fs::symlink_metadata(base).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            bail!("`{}` is a symbolic link", base.display());
        }
        if is_markdown(base) {
            return Ok(base.to_path_buf());
        }
        bail!("`{}` is not a Markdown file", base.display());
    }

    let mut candidates = top_level_markdown(base)?;
    candidates.sort();
    if let Some(requested) = requested_name {
        let wanted = format!("{}.md", asset::slugify(requested).trim_end_matches(".md"));
        if let Some(found) = candidates.iter().find(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().eq_ignore_ascii_case(&wanted))
                .unwrap_or(false)
        }) {
            return Ok(found.clone());
        }
    }
    let repo_file = base.join(format!("{}.md", asset::slugify(repo_name)));
    if repo_file.is_file() {
        if fs::symlink_metadata(&repo_file).is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            bail!("`{}` is a symbolic link", repo_file.display());
        }
        return Ok(repo_file);
    }
    let prose: Vec<PathBuf> = candidates
        .iter()
        .filter(|path| {
            !path
                .file_name()
                .map(|name| {
                    let name = name.to_string_lossy().to_ascii_lowercase();
                    matches!(
                        name.as_str(),
                        "readme.md" | "license.md" | "contributing.md" | "changelog.md"
                    )
                })
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    if prose.len() == 1 {
        return Ok(prose[0].clone());
    }
    if candidates.len() == 1 {
        return Ok(candidates[0].clone());
    }
    match candidates.as_slice() {
        [] => bail!(
            "no Markdown asset found at `{}`; pass --subdir path/to/file.md",
            base.display()
        ),
        _ => bail!(
            "found {} Markdown files at `{}`; pass --subdir to choose one: {}",
            candidates.len(),
            base.display(),
            candidates
                .iter()
                .take(8)
                .map(|path| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn top_level_markdown(base: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(base).with_context(|| format!("reading {}", base.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_file() && is_markdown(&entry.path()) {
            files.push(entry.path());
        }
    }
    Ok(files)
}

fn discover_skills(base: &Path) -> Vec<PathBuf> {
    WalkDir::new(base)
        .max_depth(6)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.depth() > 0
                && (name.starts_with('.')
                    || matches!(
                        name.as_ref(),
                        "node_modules" | "target" | "vendor" | "dist" | "build"
                    )))
        })
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file() && entry.file_name() == "SKILL.md")
        .filter_map(|entry| entry.path().parent().map(Path::to_path_buf))
        .collect()
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| matches!(extension.to_ascii_lowercase().as_str(), "md" | "markdown"))
        .unwrap_or(false)
}

fn display_relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .ok()
        .filter(|relative| !relative.as_os_str().is_empty())
        .map(|relative| relative.display().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn repo_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, content) in files {
            let target = root.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(target, content).unwrap();
        }
        let status = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["init", "--quiet"])
            .status()
            .unwrap();
        assert!(status.success());
        for (key, value) in [("user.email", "test@example.com"), ("user.name", "Test")] {
            Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["config", key, value])
                .status()
                .unwrap();
        }
        let status = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["add", "-A"])
            .status()
            .unwrap();
        assert!(status.success());
        let status = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["commit", "--quiet", "-m", "fixture"])
            .status()
            .unwrap();
        assert!(status.success());
        dir
    }

    fn request(url: &str, kind: Kind, dest: &Path) -> Request {
        Request {
            url: url.to_string(),
            kind,
            dest: dest.to_path_buf(),
            name: None,
            reference: None,
            subdir: None,
            force: false,
            trash_dir: None,
        }
    }

    #[test]
    fn parses_github_urls() {
        let parsed = parse_url("https://github.com/anthropics/skills").unwrap();
        assert_eq!(parsed.clone_url, "https://github.com/anthropics/skills.git");
        assert_eq!(parsed.reference, None);
        assert_eq!(parsed.subdir, None);

        let parsed =
            parse_url("https://github.com/anthropics/skills/tree/main/skills/pdf").unwrap();
        assert_eq!(parsed.clone_url, "https://github.com/anthropics/skills.git");
        assert_eq!(parsed.reference.as_deref(), Some("main"));
        assert_eq!(parsed.subdir.as_deref(), Some("skills/pdf"));

        let parsed =
            parse_url("https://github.com/anthropics/skills/blob/main/skills/pdf/SKILL.md")
                .unwrap();
        assert_eq!(parsed.subdir.as_deref(), Some("skills/pdf/SKILL.md"));

        let parsed = parse_url("owner/repo").unwrap();
        assert_eq!(parsed.clone_url, "https://github.com/owner/repo.git");

        let parsed = parse_url("git@github.com:owner/repo.git").unwrap();
        assert_eq!(parsed.clone_url, "git@github.com:owner/repo.git");

        assert!(parse_url("https://github.com/owner/repo/issues").is_err());
        assert!(parse_url("not a url").is_err());
        assert!(parse_url("").is_err());
        assert_eq!(repo_name("https://github.com/a/b.git"), "b");
        assert_eq!(repo_name("git@github.com:a/b.git"), "b");
    }

    #[test]
    fn root_skill_uses_repo_name() {
        assert_eq!(
            default_skill_name(Path::new("/tmp/abc"), Path::new("/tmp/abc"), "my-skill"),
            "my-skill"
        );
        assert_eq!(
            default_skill_name(
                Path::new("/tmp/abc/skills/deploy"),
                Path::new("/tmp/abc"),
                "my-repo"
            ),
            "deploy"
        );
    }

    #[test]
    fn installs_a_skill_subdirectory_with_scripts() {
        let repo = repo_with(&[
            ("README.md", "root readme"),
            (
                "skills/deploy/SKILL.md",
                "---\nname: deploy\ndescription: Deploys\n---\n# Deploy\n",
            ),
            ("skills/deploy/scripts/run.sh", "#!/bin/sh\necho hi\n"),
            ("skills/other/SKILL.md", "---\nname: other\n---\n"),
        ]);
        let dest = tempfile::tempdir().unwrap();
        let mut request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            dest.path(),
        );
        request.subdir = Some("skills/deploy".into());
        let installed = install(&request).unwrap();
        assert_eq!(installed.name, "deploy");
        assert!(installed.path.ends_with("deploy"));
        assert!(installed.path.join("SKILL.md").is_file());
        assert!(installed.path.join("scripts/run.sh").is_file());
        assert_eq!(installed.files, 2);
    }

    #[test]
    fn installs_repo_root_skill_using_declared_name() {
        let repo = repo_with(&[("SKILL.md", "---\nname: local-demo\ndescription: x\n---\n")]);
        let dest = tempfile::tempdir().unwrap();
        let request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            dest.path(),
        );
        let installed = install(&request).unwrap();
        assert_eq!(installed.name, "local-demo");
        assert!(installed.path.ends_with("local-demo"));
        assert!(installed.path.join("SKILL.md").is_file());
    }

    #[test]
    fn installs_repo_root_skill_and_renames() {
        let repo = repo_with(&[("SKILL.md", "---\nname: root-skill\ndescription: x\n---\n")]);
        let dest = tempfile::tempdir().unwrap();
        let mut request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            dest.path(),
        );
        request.name = Some("Renamed Skill".into());
        let installed = install(&request).unwrap();
        assert_eq!(installed.name, "renamed-skill");
        assert!(installed.path.ends_with("renamed-skill"));
        assert!(installed.path.join("SKILL.md").is_file());
    }

    #[test]
    fn installs_a_single_agent_file() {
        let repo = repo_with(&[
            ("README.md", "readme"),
            (
                "reviewer.md",
                "---\nname: reviewer\ndescription: Reviews\n---\nBody\n",
            ),
            ("notes.txt", "ignored"),
        ]);
        let dest = tempfile::tempdir().unwrap();
        let mut request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Agent,
            dest.path(),
        );
        request.name = Some("reviewer".into());
        let installed = install(&request).unwrap();
        assert_eq!(installed.name, "reviewer");
        assert!(installed.path.ends_with("reviewer.md"));
        assert!(installed.path.is_file());
    }

    #[test]
    fn ambiguous_skills_are_reported_with_paths() {
        let repo = repo_with(&[
            ("skills/a/SKILL.md", "---\nname: a\n---\n"),
            ("skills/b/SKILL.md", "---\nname: b\n---\n"),
        ]);
        let dest = tempfile::tempdir().unwrap();
        let request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            dest.path(),
        );
        let error = install(&request).unwrap_err().to_string();
        assert!(error.contains("found 2 skills"), "{error}");
        assert!(error.contains("skills/a"), "{error}");
    }

    #[test]
    fn refuses_existing_destination_unless_forced() {
        let repo = repo_with(&[("skills/demo/SKILL.md", "---\nname: demo\n---\n")]);
        let dest = tempfile::tempdir().unwrap();
        let existing = dest.path().join("demo");
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("SKILL.md"), "old").unwrap();

        let mut request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            dest.path(),
        );
        request.subdir = Some("skills/demo".into());
        let error = install(&request).unwrap_err().to_string();
        assert!(error.contains("already exists"), "{error}");

        request.force = true;
        request.trash_dir = Some(dest.path().join("data"));
        let installed = install(&request).unwrap();
        assert!(installed.path.join("SKILL.md").is_file());
        assert_ne!(
            fs::read_to_string(installed.path.join("SKILL.md")).unwrap(),
            "old"
        );
        let trash = WalkDir::new(dest.path().join("data").join("trash"))
            .into_iter()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name() == "demo");
        assert!(trash);
    }

    #[test]
    fn parses_git_progress_percentages() {
        assert_eq!(
            parse_percent("Receiving objects:  42% (42/100), 1.00 MiB"),
            Some(42)
        );
        assert_eq!(parse_percent("Resolving deltas: 100% (10/10)"), Some(100));
        assert_eq!(parse_percent("Cloning into 'repo'..."), None);
        assert_eq!(parse_percent("Receiving objects: 101%"), Some(100));
    }

    #[test]
    fn install_reports_progress_phases() {
        let repo = repo_with(&[("SKILL.md", "---\nname: demo\ndescription: x\n---\n")]);
        let dest = tempfile::tempdir().unwrap();
        let request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            dest.path(),
        );
        let mut phases = Vec::new();
        install_with_progress(&request, &mut |progress| phases.push(progress.phase)).unwrap();
        assert!(phases.contains(&Phase::Clone), "{phases:?}");
        assert!(phases.contains(&Phase::Resolve), "{phases:?}");
        assert!(phases.contains(&Phase::Copy), "{phases:?}");
        assert_eq!(phases.last(), Some(&Phase::Done));
    }

    #[test]
    fn rejects_path_traversal() {
        assert!(join_subdir(Path::new("/tmp"), "../etc").is_err());
        assert!(join_subdir(Path::new("/tmp"), "/etc").is_err());
        assert!(join_subdir(Path::new("/tmp"), "skills/x").is_ok());
    }

    #[test]
    fn invalid_ref_is_rejected() {
        assert!(validate_ref("--help").is_err());
        assert!(validate_ref("main branch").is_err());
        assert!(validate_ref("main").is_ok());
    }

    #[test]
    fn installs_to_multiple_destinations_once() {
        let repo = repo_with(&[
            ("skills/deploy/SKILL.md", "---\nname: deploy\n---\n"),
            ("skills/deploy/scripts/run.sh", "#!/bin/sh\necho hi\n"),
        ]);
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let ignored = tempfile::tempdir().unwrap();
        let mut request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            &ignored.path().join("ignored"),
        );
        request.subdir = Some("skills/deploy".into());
        let destinations = vec![first.path().to_path_buf(), second.path().to_path_buf()];
        let mut phases = Vec::new();
        let installed = install_many_with_progress(&request, &destinations, &mut |progress| {
            phases.push(progress)
        })
        .unwrap();
        assert_eq!(installed.len(), 2);
        for (installed, root) in installed.iter().zip([first.path(), second.path()]) {
            assert_eq!(installed.name, "deploy");
            assert_eq!(installed.files, 2);
            assert_eq!(installed.path, root.join("deploy"));
            assert!(installed.path.join("SKILL.md").is_file());
            assert!(installed.path.join("scripts/run.sh").is_file());
        }
        assert!(!ignored.path().join("ignored").exists());
        let copies = phases
            .iter()
            .filter(|progress| {
                progress.phase == Phase::Copy && progress.detail.starts_with("copying to ")
            })
            .count();
        assert_eq!(copies, 2, "{phases:?}");
        assert_eq!(
            phases
                .iter()
                .filter(|progress| progress.phase == Phase::Done)
                .count(),
            1,
            "{phases:?}"
        );
        assert!(
            phases
                .iter()
                .any(|progress| progress.phase == Phase::Resolve)
        );
        assert!(phases.iter().any(|progress| progress.phase == Phase::Clone));
    }

    #[test]
    fn multiple_destinations_validate_and_force_conflicts() {
        let repo = repo_with(&[("skills/demo/SKILL.md", "---\nname: demo\n---\nNEW\n")]);
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let existing = second.path().join("demo");
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("SKILL.md"), "OLD").unwrap();

        let mut request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            first.path(),
        );
        request.subdir = Some("skills/demo".into());
        let destinations = vec![first.path().to_path_buf(), second.path().to_path_buf()];
        assert!(install_many(&request, &[]).is_err());

        let error = install_many(&request, &destinations)
            .unwrap_err()
            .to_string();
        assert!(error.contains("already exists"), "{error}");
        assert!(error.contains(&existing.display().to_string()), "{error}");
        assert!(!first.path().join("demo").exists());

        let trash = tempfile::tempdir().unwrap();
        request.force = true;
        request.trash_dir = Some(trash.path().to_path_buf());
        let installed = install_many(&request, &destinations).unwrap();
        assert_eq!(installed.len(), 2);
        for item in &installed {
            assert_eq!(
                fs::read_to_string(item.path.join("SKILL.md")).unwrap(),
                "---\nname: demo\n---\nNEW\n"
            );
        }
        assert!(
            WalkDir::new(trash.path())
                .into_iter()
                .filter_map(Result::ok)
                .any(|entry| entry.file_name() == "demo")
        );
    }

    #[cfg(unix)]
    fn repo_with_symlinked_skill() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let skill = root.join("skills/demo");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: Deploys\n---\n\nNEW BODY\n",
        )
        .unwrap();
        fs::write(skill.join("keep.txt"), "NEW-KEEP").unwrap();
        std::os::unix::fs::symlink("/etc/hostname", skill.join("escape")).unwrap();
        for args in [
            vec!["init", "--quiet"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test"],
            vec!["add", "-A"],
            vec!["commit", "--quiet", "-m", "fixture"],
        ] {
            let status = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        }
        dir
    }

    #[cfg(unix)]
    #[test]
    fn force_install_copy_failure_preserves_existing_destination_and_cleans_staging() {
        let repo = repo_with_symlinked_skill();
        let dest = tempfile::tempdir().unwrap();
        let existing = dest.path().join("demo");
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("SKILL.md"), "OLD-SKILL").unwrap();
        fs::write(existing.join("keep.txt"), "OLD-KEEP").unwrap();

        let mut request = request(
            &format!("file://{}/", repo.path().display()),
            Kind::Skill,
            dest.path(),
        );
        request.subdir = Some("skills/demo".into());
        request.force = true;
        request.trash_dir = Some(dest.path().join("data"));

        let error = format!("{:#}", install(&request).unwrap_err());
        assert!(error.contains("symbolic link"), "{error}");
        assert_eq!(
            fs::read_to_string(existing.join("SKILL.md")).unwrap(),
            "OLD-SKILL"
        );
        assert_eq!(
            fs::read_to_string(existing.join("keep.txt")).unwrap(),
            "OLD-KEEP"
        );
        let leftovers: Vec<_> = fs::read_dir(dest.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".arsenal-install-")
            })
            .map(|entry| entry.path())
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert!(
            !WalkDir::new(dest.path().join("data"))
                .into_iter()
                .filter_map(Result::ok)
                .any(|entry| entry.file_name() == "demo")
        );
    }
}
