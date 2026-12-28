//! Asset discovery, frontmatter parsing, scaffolding, and trash handling.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use walkdir::{DirEntry, WalkDir};

use crate::config::{Behavior, Source};

pub const KIND_LETTERS: [char; 5] = ['S', 'A', 'C', 'R', 'P'];
const MAX_ASSET_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Skill,
    Agent,
    Command,
    Rule,
    Snippet,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Skill,
        Kind::Agent,
        Kind::Command,
        Kind::Rule,
        Kind::Snippet,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Skill => "skill",
            Kind::Agent => "agent",
            Kind::Command => "command",
            Kind::Rule => "rule",
            Kind::Snippet => "snippet",
        }
    }

    pub fn plural(self) -> &'static str {
        match self {
            Kind::Skill => "skills",
            Kind::Agent => "agents",
            Kind::Command => "commands",
            Kind::Rule => "rules",
            Kind::Snippet => "snippets",
        }
    }

    pub fn badge(self) -> char {
        KIND_LETTERS[self.index()]
    }

    pub fn index(self) -> usize {
        match self {
            Kind::Skill => 0,
            Kind::Agent => 1,
            Kind::Command => 2,
            Kind::Rule => 3,
            Kind::Snippet => 4,
        }
    }

    /// Accepts singular and plural names, case-insensitively.
    pub fn parse_loose(input: &str) -> Option<Self> {
        let s = input.trim().to_ascii_lowercase();
        Kind::ALL
            .iter()
            .copied()
            .find(|k| k.as_str() == s || k.plural() == s)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Frontmatter {
    pub fields: BTreeMap<String, String>,
    pub body: String,
}

impl Frontmatter {
    pub fn tags(&self) -> Vec<String> {
        let raw = self
            .fields
            .get("tags")
            .or_else(|| self.fields.get("keywords"));
        raw.map(|value| {
            value
                .split(',')
                .map(|tag| sanitize_terminal(tag.trim().trim_start_matches('#').trim()))
                .filter(|tag| !tag.is_empty())
                .collect()
        })
        .unwrap_or_default()
    }
}

/// True for terminal control characters: C0, DEL, and C1.
fn is_terminal_control(ch: char) -> bool {
    let code = ch as u32;
    code <= 0x1f || code == 0x7f || (0x80..=0x9f).contains(&code)
}

/// Remove terminal control characters (ESC/C0/C1/DEL) from a single-line value.
pub fn sanitize_terminal(text: &str) -> String {
    text.chars()
        .filter(|ch| !is_terminal_control(*ch))
        .collect()
}

/// Remove terminal control characters while preserving newlines and tabs.
pub fn sanitize_terminal_multiline(text: &str) -> String {
    text.chars()
        .filter(|ch| matches!(ch, '\n' | '\t') || !is_terminal_control(*ch))
        .collect()
}

/// Split YAML frontmatter from a Markdown document. Invalid YAML falls back to a
/// lenient `key: value` parser so hand-written assets keep loading.
pub fn split_frontmatter(raw: &str) -> Frontmatter {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let normalized = raw.replace("\r\n", "\n");
    let mut lines = normalized.split('\n');
    if lines.next().map(str::trim) != Some("---") {
        return Frontmatter {
            fields: BTreeMap::new(),
            body: sanitize_terminal_multiline(&normalized),
        };
    }

    let rest: Vec<&str> = lines.collect();
    let Some(end) = rest
        .iter()
        .position(|line| matches!(line.trim(), "---" | "..."))
    else {
        // Unterminated frontmatter: treat the document as plain body.
        return Frontmatter {
            fields: BTreeMap::new(),
            body: sanitize_terminal_multiline(&normalized),
        };
    };

    let yaml = rest[..end].join("\n");
    let body = rest[end + 1..].join("\n");
    let mut fields = parse_yaml_fields(&yaml).unwrap_or_else(|| parse_lenient_fields(&yaml));
    for value in fields.values_mut() {
        *value = sanitize_terminal(value);
    }
    Frontmatter {
        fields,
        body: sanitize_terminal_multiline(&body),
    }
}

fn parse_yaml_fields(text: &str) -> Option<BTreeMap<String, String>> {
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).ok()?;
    let mapping = value.as_mapping()?;
    let mut fields = BTreeMap::new();
    for (key, value) in mapping {
        let key = key.as_str()?.trim().to_string();
        if key.is_empty() {
            continue;
        }
        fields.insert(key, flatten_yaml(value));
    }
    Some(fields)
}

fn flatten_yaml(value: &serde_yaml_ng::Value) -> String {
    use serde_yaml_ng::Value;
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => collapse_ws(value),
        Value::Sequence(items) => items
            .iter()
            .map(flatten_yaml)
            .filter(|item| !item.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Mapping(_) | Value::Tagged(_) => {
            let text = serde_yaml_ng::to_string(value).unwrap_or_default();
            collapse_ws(&text)
        }
    }
}

fn parse_lenient_fields(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let mut last_key: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            if let Some(key) = &last_key {
                let entry = fields.entry(key.clone()).or_insert_with(String::new);
                if !entry.is_empty() {
                    entry.push_str(", ");
                }
                entry.push_str(item.trim().trim_matches(['"', '\'']));
            }
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(key) = &last_key {
                let entry = fields.entry(key.clone()).or_insert_with(String::new);
                if !entry.is_empty() {
                    entry.push(' ');
                }
                entry.push_str(trimmed);
            }
            continue;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let key = key.trim().to_string();
            if key.is_empty() {
                continue;
            }
            let value = value.trim();
            let value = if matches!(value, ">" | "|" | ">-" | "|-" | ">+" | "|+") {
                String::new()
            } else if value.len() >= 2 && value.starts_with('[') && value.ends_with(']') {
                value[1..value.len() - 1]
                    .split(',')
                    .map(|item| item.trim().trim_matches(['"', '\'']).trim())
                    .filter(|item| !item.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                value.trim_matches(['"', '\'']).to_string()
            };
            fields.insert(key.clone(), value);
            last_key = Some(key);
        }
    }
    fields
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Debug)]
pub struct Asset {
    pub path: PathBuf,
    pub kind: Kind,
    pub source: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub fields: BTreeMap<String, String>,
    pub body: String,
    pub modified: Option<SystemTime>,
    pub size: Option<u64>,
    /// Stable content fingerprint used to spot identical copies across roots.
    pub fingerprint: u64,
}

impl Asset {
    pub fn load(path: &Path, kind: Kind, source: &str) -> Result<Asset, String> {
        let metadata = fs::metadata(path).map_err(|e| e.to_string())?;
        if metadata.len() > MAX_ASSET_BYTES {
            return Err(format!(
                "{} is larger than the {MAX_ASSET_BYTES}-byte asset limit",
                path.display()
            ));
        }
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let frontmatter = split_frontmatter(&text);

        let is_skill_entry = path.file_name().is_some_and(|name| name == "SKILL.md");
        let fallback_name = if kind == Kind::Skill && is_skill_entry {
            path.parent()
                .and_then(Path::file_name)
                .or_else(|| path.file_stem())
        } else {
            path.file_stem()
        }
        .map(|stem| sanitize_terminal(&stem.to_string_lossy()))
        .unwrap_or_else(|| "untitled".into());

        let name = frontmatter
            .fields
            .get("name")
            .map(|name| sanitize_terminal(&collapse_ws(name)))
            .filter(|name| !name.is_empty())
            .unwrap_or(fallback_name);

        let description = frontmatter
            .fields
            .get("description")
            .map(|description| sanitize_terminal(&collapse_ws(description)))
            .filter(|description| !description.is_empty())
            .unwrap_or_else(|| sanitize_terminal(&summarize_body(&frontmatter.body)));

        let modified = metadata.modified().ok();
        let size = Some(metadata.len());
        let tags = frontmatter.tags();
        let fingerprint = fingerprint_bytes(&bytes);

        Ok(Asset {
            path: path.to_path_buf(),
            kind,
            source: source.to_string(),
            name,
            description: truncate_chars(&description, 320),
            tags,
            fields: frontmatter.fields,
            body: sanitize_terminal_multiline(&frontmatter.body),
            modified,
            size,
            fingerprint,
        })
    }

    pub fn haystack(&self) -> String {
        format!(
            "{} {} {} {}",
            self.name,
            self.kind.as_str(),
            self.tags.join(" "),
            self.description
        )
    }

    /// True when this asset is a skill directory (`<source>/<name>/SKILL.md`)
    /// rather than a flat Markdown file directly in the source root.
    pub fn is_bundle(&self) -> bool {
        self.kind == Kind::Skill
            && self.path.file_name().is_some_and(|name| name == "SKILL.md")
            && self
                .path
                .parent()
                .is_some_and(|parent| parent != crate::config::expand_path(&self.source))
    }
}

pub fn fingerprint_bytes(bytes: &[u8]) -> u64 {
    // FNV-1a: stable across builds and platforms.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn summarize_body(body: &str) -> String {
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with("---")
            || line.starts_with("```")
            || line.starts_with("<!--")
        {
            continue;
        }
        let line = line.trim_start_matches(['-', '*', '>', '+', ' ']);
        let line = line.replace("**", "").replace('`', "");
        if !line.is_empty() {
            return truncate_chars(&line, 240);
        }
    }
    String::new()
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub struct ScanReport {
    pub assets: Vec<Asset>,
    pub warnings: Vec<String>,
    pub active_sources: usize,
}

const MAX_WARNINGS: usize = 25;

pub fn scan(sources: &[Source], behavior: &Behavior) -> ScanReport {
    let mut assets = Vec::new();
    let mut warnings = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut active_sources = 0;

    for source in sources {
        let base = source.resolved();
        if !base.is_dir() {
            continue;
        }
        active_sources += 1;
        for path in candidate_files(source, &base, behavior, &mut warnings) {
            let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(canonical) {
                continue;
            }
            match Asset::load(&path, source.kind, &source.path) {
                Ok(asset) => assets.push(asset),
                Err(error) => warn(&mut warnings, format!("{}: {error}", path.display())),
            }
        }
    }

    assets.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    ScanReport {
        assets,
        warnings,
        active_sources,
    }
}

fn candidate_files(
    source: &Source,
    base: &Path,
    behavior: &Behavior,
    warnings: &mut Vec<String>,
) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if source.kind == Kind::Skill {
        let direct = base.join("SKILL.md");
        if direct.is_file() && !is_symlink(&direct) {
            files.push(direct);
        } else if is_symlink(&direct) {
            warn(
                warnings,
                format!(
                    "{}: symbolic-link skill entrypoint skipped",
                    direct.display()
                ),
            );
        }
        match fs::read_dir(base) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let hidden = entry.file_name().to_string_lossy().starts_with('.');
                    if hidden {
                        continue;
                    }
                    let Ok(metadata) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if metadata.file_type().is_symlink() {
                        warn(
                            warnings,
                            format!("{}: symbolic link skipped", path.display()),
                        );
                        continue;
                    }
                    if metadata.is_dir() {
                        let skill = path.join("SKILL.md");
                        if skill.is_file() && !is_symlink(&skill) {
                            files.push(skill);
                        }
                    } else if metadata.is_file() && is_markdown(&path) {
                        files.push(path);
                    }
                }
            }
            Err(error) => warn(warnings, format!("{}: {error}", base.display())),
        }
        return files;
    }

    let depth = source.depth.unwrap_or(behavior.scan_depth).clamp(1, 12);
    let walker = WalkDir::new(base)
        .max_depth(depth)
        .follow_links(false)
        .into_iter()
        .filter_entry(is_relevant_entry);
    for entry in walker {
        match entry {
            Ok(entry) => {
                if entry.file_type().is_file() && is_markdown(entry.path()) {
                    files.push(entry.path().to_path_buf());
                }
            }
            Err(error) => warn(warnings, format!("{}: {error}", base.display())),
        }
    }
    files
}

fn is_relevant_entry(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    if entry.depth() > 0 && name.starts_with('.') {
        return false;
    }
    if entry.depth() > 0
        && entry.file_type().is_dir()
        && matches!(
            name.as_ref(),
            "node_modules" | "target" | "vendor" | "dist" | "build" | ".git"
        )
    {
        return false;
    }
    true
}

pub fn is_markdown_path(path: &Path) -> bool {
    is_markdown(path)
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
        .unwrap_or(false)
}

fn warn(warnings: &mut Vec<String>, message: String) {
    if warnings.len() < MAX_WARNINGS {
        warnings.push(message);
    } else if warnings.len() == MAX_WARNINGS {
        warnings.push("further scan warnings suppressed".into());
    }
}

pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '.' {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.extend(ch.to_lowercase());
        } else {
            pending_dash = !out.is_empty();
        }
    }
    while out.ends_with('.') || out.ends_with('-') {
        out.pop();
    }
    out
}

pub fn validate_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("name is required".into());
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err("name cannot contain path separators".into());
    }
    if trimmed.chars().count() > 64 {
        return Err("name is limited to 64 characters".into());
    }
    let slug = slugify(trimmed);
    if slug.is_empty() {
        return Err("name must contain at least one letter or digit".into());
    }
    if slug.starts_with('.') {
        return Err("name cannot start with a dot".into());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreateError {
    InvalidName(String),
    Exists(PathBuf),
    Io(String),
}

impl std::fmt::Display for CreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateError::InvalidName(message) => write!(f, "{message}"),
            CreateError::Exists(path) => write!(f, "{} already exists", path.display()),
            CreateError::Io(message) => write!(f, "{message}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameError {
    InvalidName(String),
    Exists(PathBuf),
    Unchanged(String),
    Io(String),
}

impl std::fmt::Display for RenameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenameError::InvalidName(message) => write!(f, "{message}"),
            RenameError::Exists(path) => write!(f, "{} already exists", path.display()),
            RenameError::Unchanged(name) => write!(f, "asset is already named `{name}`"),
            RenameError::Io(message) => write!(f, "{message}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenamedAsset {
    pub old_name: String,
    pub name: String,
    pub old_path: PathBuf,
    pub path: PathBuf,
    pub kind: Kind,
}

/// Destination file for a new asset of `kind`. Skills live in a directory as
/// `SKILL.md`; every other kind is a single Markdown file.
pub fn asset_path(source: &Source, kind: Kind, name: &str) -> PathBuf {
    let slug = slugify(name);
    let base = source.resolved();
    match kind {
        Kind::Skill => base.join(slug).join("SKILL.md"),
        _ => base.join(format!("{slug}.md")),
    }
}

pub fn create_asset(
    source: &Source,
    kind: Kind,
    name: &str,
    description: &str,
) -> Result<PathBuf, CreateError> {
    validate_name(name).map_err(CreateError::InvalidName)?;
    let slug = slugify(name);
    let path = asset_path(source, kind, name);
    match fs::symlink_metadata(&path) {
        Ok(_) => return Err(CreateError::Exists(path)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(CreateError::Io(format!("{}: {error}", path.display()))),
    }
    let base = source.resolved();
    let parent = path
        .parent()
        .ok_or_else(|| CreateError::Io(format!("{} has no parent", path.display())))?;
    ensure_safe_directory(&base, parent)?;
    let content = template(kind, &slug, description);
    write_new_file(&path, content.as_bytes()).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            CreateError::Exists(path.clone())
        } else {
            CreateError::Io(format!("{}: {e}", path.display()))
        }
    })?;
    Ok(path)
}

/// Create `parent` below `base`, refusing to follow symbolic links in any
/// component between the configured source root and the destination file.
fn ensure_safe_directory(base: &Path, parent: &Path) -> Result<(), CreateError> {
    fs::create_dir_all(base).map_err(|e| CreateError::Io(format!("{}: {e}", base.display())))?;
    let relative = parent.strip_prefix(base).map_err(|_| {
        CreateError::Io(format!(
            "{} is not inside source {}",
            parent.display(),
            base.display()
        ))
    })?;
    let mut current = base.to_path_buf();
    for component in relative.components() {
        if matches!(component, std::path::Component::CurDir) {
            continue;
        }
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(CreateError::Io(format!(
                        "{} is a symbolic link; refusing to write through it",
                        current.display()
                    )));
                }
                if !metadata.is_dir() {
                    return Err(CreateError::Io(format!(
                        "{} is not a directory",
                        current.display()
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current)
                    .map_err(|e| CreateError::Io(format!("{}: {e}", current.display())))?;
            }
            Err(error) => {
                return Err(CreateError::Io(format!("{}: {error}", current.display())));
            }
        }
    }
    Ok(())
}

fn write_new_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(contents)?;
    file.flush()
}

fn yaml_scalar(value: &str) -> String {
    let value = collapse_ws(&sanitize_terminal(value));
    let unsafe_plain = value.is_empty()
        || value.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%',
            '@', '`',
        ])
        || value.contains(": ")
        || value.contains(" #")
        || value.ends_with(':')
        || !plain_scalar_is_string(&value);
    if unsafe_plain {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        value
    }
}

/// True when YAML parses `value` as the same plain string rather than as a
/// null, boolean, number, or another structural value.
fn plain_scalar_is_string(value: &str) -> bool {
    let Ok(parsed) = serde_yaml_ng::from_str::<BTreeMap<String, serde_yaml_ng::Value>>(&format!(
        "value: {value}"
    )) else {
        return false;
    };
    parsed.get("value").and_then(serde_yaml_ng::Value::as_str) == Some(value)
}

fn title_from_slug(slug: &str) -> String {
    let mut out = String::new();
    for (index, part) in slug.split(['-', '_']).filter(|p| !p.is_empty()).enumerate() {
        if index > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

pub fn template(kind: Kind, slug: &str, description: &str) -> String {
    let description = yaml_scalar(description);
    let name = yaml_scalar(slug);
    let title = title_from_slug(slug);
    match kind {
        Kind::Skill => format!(
            "---\nname: {name}\ndescription: {description}\n---\n\n# {title}\n\n## When to use\n\n- \n\n## Procedure\n\n1. \n\n## Verification\n\n- \n"
        ),
        Kind::Agent => format!(
            "---\nname: {name}\ndescription: {description}\ntools: [read, grep, glob, bash]\nmodel: inherit\n---\n\nYou are a focused specialist. State your role, the inputs you expect, and the result you return.\n\n## Responsibilities\n\n- \n\n## Output\n\n- \n"
        ),
        Kind::Command => format!("---\ndescription: {description}\n---\n\n"),
        Kind::Rule => format!(
            "---\ndescription: {description}\nglobs: [\"**/*\"]\nalwaysApply: false\n---\n\n- \n"
        ),
        Kind::Snippet => format!("---\nname: {name}\ndescription: {description}\n---\n\n"),
    }
}

/// Write `contents` to `path` via a temporary file in the same directory, so a
/// crash never leaves a partially written asset.
pub fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(contents.as_bytes())?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    if let Ok(metadata) = fs::metadata(path) {
        temp.as_file().set_permissions(metadata.permissions())?;
    }
    #[cfg(windows)]
    if path.exists() {
        fs::remove_file(path)?;
    }
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// New entrypoint path for a renamed asset. Skills keep their parent directory
/// and move to a sibling directory named `slug`; flat assets keep their parent
/// directory and change file stem.
pub fn rename_entry_path(asset: &Asset, slug: &str) -> PathBuf {
    if asset.is_bundle() {
        let old_dir = asset.path.parent().unwrap_or(Path::new("."));
        let parent = old_dir.parent().unwrap_or(Path::new("."));
        parent.join(slug).join("SKILL.md")
    } else {
        asset.path.with_file_name(format!("{slug}.md"))
    }
}

/// Rename an asset in place (same source root) and update the frontmatter
/// `name` field so the displayed name and lint slug stay in sync.
pub fn rename_asset(asset: &Asset, new_name: &str) -> Result<RenamedAsset, RenameError> {
    validate_name(new_name).map_err(RenameError::InvalidName)?;
    let slug = slugify(new_name);
    if slug.is_empty() {
        return Err(RenameError::InvalidName(
            "name must contain at least one letter or digit".into(),
        ));
    }
    let new_entry = rename_entry_path(asset, &slug);
    let bundle = asset.is_bundle();
    let (old_move, new_move) = if bundle {
        (
            asset
                .path
                .parent()
                .ok_or_else(|| RenameError::Io(format!("{} has no parent", asset.path.display())))?
                .to_path_buf(),
            new_entry
                .parent()
                .ok_or_else(|| RenameError::Io(format!("{} has no parent", new_entry.display())))?
                .to_path_buf(),
        )
    } else {
        (asset.path.clone(), new_entry.clone())
    };
    if old_move == new_move {
        return Err(RenameError::Unchanged(slug));
    }
    let metadata = fs::symlink_metadata(&old_move)
        .map_err(|error| RenameError::Io(format!("{}: {error}", old_move.display())))?;
    if metadata.file_type().is_symlink() {
        return Err(RenameError::Io(format!(
            "{} is a symbolic link; refusing to rename it",
            old_move.display()
        )));
    }
    match fs::symlink_metadata(&new_move) {
        Ok(_) => {
            let same = fs::canonicalize(&old_move)
                .ok()
                .zip(fs::canonicalize(&new_move).ok())
                .is_some_and(|(old, new)| old == new);
            if !same {
                return Err(RenameError::Exists(new_entry));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(RenameError::Io(format!("{}: {error}", new_move.display())));
        }
    }
    let raw = fs::read_to_string(&asset.path)
        .map_err(|error| RenameError::Io(format!("{}: {error}", asset.path.display())))?;
    let updated = rename_document(&raw, asset.kind, &slug);
    fs::rename(&old_move, &new_move)
        .map_err(|error| RenameError::Io(format!("renaming {:?}: {error}", old_move)))?;
    if updated != raw
        && let Err(error) = write_atomic(&new_entry, &updated)
    {
        let _ = fs::rename(&new_move, &old_move);
        return Err(RenameError::Io(format!("{}: {error}", new_entry.display())));
    }
    Ok(RenamedAsset {
        old_name: asset.name.clone(),
        name: slug,
        old_path: asset.path.clone(),
        path: new_entry,
        kind: asset.kind,
    })
}

/// Rewrite the top-level frontmatter `name` field while preserving BOM, line
/// endings, formatting, and body content. Kinds that require a name get one
/// inserted when frontmatter exists without it.
fn rename_document(raw: &str, kind: Kind, slug: &str) -> String {
    let (bom, document) = match raw.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", raw),
    };
    let mut lines: Vec<String> = document.split_inclusive('\n').map(str::to_string).collect();
    if lines.is_empty() || line_content(&lines[0]).trim() != "---" {
        return raw.to_string();
    }
    let Some(end) = lines
        .iter()
        .skip(1)
        .position(|line| matches!(line_content(line).trim(), "---" | "..."))
    else {
        return raw.to_string();
    };
    let end = end + 1;
    let mut replaced = false;
    for line in lines.iter_mut().take(end).skip(1) {
        let (content, ending) = line_parts(line);
        if content.starts_with([' ', '\t']) {
            continue;
        }
        let Some((key, _)) = content.split_once(':') else {
            continue;
        };
        if key.trim() != "name" {
            continue;
        }
        *line = format!("name: {}{ending}", yaml_scalar(slug));
        replaced = true;
        break;
    }
    if !replaced && matches!(kind, Kind::Skill | Kind::Agent | Kind::Snippet) {
        let (_, first_ending) = line_parts(&lines[0]);
        let ending = if first_ending.is_empty() {
            "\n"
        } else {
            first_ending
        };
        lines.insert(1, format!("name: {}{ending}", yaml_scalar(slug)));
    }
    format!("{bom}{}", lines.concat())
}

fn line_parts(line: &str) -> (&str, &str) {
    if let Some(content) = line.strip_suffix("\r\n") {
        (content, "\r\n")
    } else if let Some(content) = line.strip_suffix('\n') {
        (content, "\n")
    } else {
        (line, "")
    }
}

fn line_content(line: &str) -> &str {
    line_parts(line).0
}

/// Recursively copy `src` into `dst`, preserving file permissions and skipping
/// `.git` entries. Returns the number of files copied.
pub fn copy_tree(src: &Path, dst: &Path) -> Result<usize, String> {
    fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    let mut files = 0;
    let walker = WalkDir::new(src)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| entry.file_name() != ".git");
    for entry in walker {
        let entry = entry.map_err(|e| e.to_string())?;
        let relative = entry.path().strip_prefix(src).map_err(|e| e.to_string())?;
        let target = dst.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
        } else if entry.file_type().is_file() {
            fs::copy(entry.path(), &target).map_err(|e| format!("{}: {e}", target.display()))?;
            files += 1;
        } else if entry.file_type().is_symlink() {
            return Err(format!(
                "{} is a symbolic link; refusing to copy untrusted links",
                entry.path().display()
            ));
        }
    }
    Ok(files)
}

/// Move a file or directory into `data_dir/trash/<timestamp>/<name>` and return
/// the new path.
pub fn trash_path(path: &Path, data_dir: &Path) -> Result<PathBuf, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| format!("{}.{:09}", d.as_secs(), d.subsec_nanos()))
        .unwrap_or_else(|_| "unknown".into());
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "asset".into());
    let dir = data_dir.join("trash").join(stamp);
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let target = dir.join(file_name);
    match fs::rename(path, &target) {
        Ok(()) => Ok(target),
        Err(_) => {
            if path.is_dir() {
                copy_tree(path, &target)?;
                fs::remove_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
            } else {
                fs::copy(path, &target).map_err(|e| format!("{}: {e}", target.display()))?;
                fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            Ok(target)
        }
    }
}

pub fn format_age(modified: Option<SystemTime>) -> String {
    let Some(modified) = modified else {
        return "unknown".into();
    };
    let Ok(elapsed) = SystemTime::now().duration_since(modified) else {
        return "just now".into();
    };
    let secs = elapsed.as_secs();
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        86_400..=604_799 => format!("{}d ago", secs / 86_400),
        604_800..=2_419_199 => format!("{}w ago", secs / 604_800),
        2_419_200..=31_535_999 => format!("{}mo ago", secs / 2_419_200),
        _ => format!("{}y ago", secs / 31_536_000),
    }
}

pub fn format_size(size: Option<u64>) -> String {
    let Some(size) = size else {
        return "—".into();
    };
    if size < 1024 {
        return format!("{size} B");
    }
    let kb = size as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    format!("{:.1} MB", kb / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_frontmatter_with_lists_and_block_scalars() {
        let raw = "---\nname: railway\ndescription: >\n  Operate Railway\n  infrastructure.\ntags: [ops, infra]\ntools: Read, Write, Bash\n---\n\n# Title\n\nBody\n";
        let fm = split_frontmatter(raw);
        assert_eq!(fm.fields.get("name").unwrap(), "railway");
        assert_eq!(
            fm.fields.get("description").unwrap(),
            "Operate Railway infrastructure."
        );
        assert_eq!(fm.tags(), vec!["ops", "infra"]);
        assert_eq!(fm.fields.get("tools").unwrap(), "Read, Write, Bash");
        assert!(fm.body.contains("# Title"));
        assert!(!fm.body.contains("name:"));
    }

    #[test]
    fn lenient_fallback_handles_unquoted_colons() {
        let raw = "---\ndescription: Use when: the build fails\ntags: a, b\n---\nbody\n";
        let fm = split_frontmatter(raw);
        assert_eq!(
            fm.fields.get("description").unwrap(),
            "Use when: the build fails"
        );
        assert_eq!(fm.tags(), vec!["a", "b"]);
    }

    #[test]
    fn documents_without_frontmatter_are_all_body() {
        let fm = split_frontmatter("# Heading\n\nText\n");
        assert!(fm.fields.is_empty());
        assert_eq!(fm.body, "# Heading\n\nText\n");
        let fm = split_frontmatter("---\nname: broken\n");
        assert!(fm.fields.is_empty());
        assert!(fm.body.contains("name: broken"));
    }

    #[test]
    fn windows_line_endings_and_bom() {
        let fm = split_frontmatter("\u{feff}---\r\nname: test\r\n---\r\nbody\r\n");
        assert_eq!(fm.fields.get("name").unwrap(), "test");
        assert_eq!(fm.body, "body\n");
    }

    #[test]
    fn slug_and_name_validation() {
        assert_eq!(slugify("My  Fancy Skill!"), "my-fancy-skill");
        assert_eq!(slugify("already-slugged"), "already-slugged");
        assert_eq!(slugify("Ação Rápida"), "ação-rápida");
        assert_eq!(slugify("--"), "");
        assert!(validate_name("My Skill").is_ok());
        assert!(validate_name("../evil").is_err());
        assert!(validate_name("").is_err());
    }

    #[test]
    fn renames_skill_bundle_and_updates_frontmatter() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("old-skill");
        fs::create_dir_all(dir.join("scripts")).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            "---\nname: old-skill\ndescription: Demo\n---\n\n# Body\n",
        )
        .unwrap();
        fs::write(dir.join("scripts/run.sh"), "echo ok\n").unwrap();
        let asset = Asset::load(&dir.join("SKILL.md"), Kind::Skill, "/tmp").unwrap();
        let renamed = rename_asset(&asset, "New Skill").unwrap();
        assert_eq!(renamed.name, "new-skill");
        assert_eq!(renamed.path, root.path().join("new-skill/SKILL.md"));
        assert!(!dir.exists());
        assert!(renamed.path.is_file());
        assert!(root.path().join("new-skill/scripts/run.sh").is_file());
        let content = fs::read_to_string(&renamed.path).unwrap();
        assert!(content.contains("name: new-skill\n"));
        assert!(content.contains("# Body"));
    }

    #[test]
    fn renames_flat_asset_and_preserves_line_endings() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("old.md");
        fs::write(
            &path,
            "\u{feff}---\r\ndescription: Demo\r\nname: old\r\ntags: [a]\r\n---\r\nBody\r\n",
        )
        .unwrap();
        let asset = Asset::load(&path, Kind::Agent, "/tmp").unwrap();
        let renamed = rename_asset(&asset, "new").unwrap();
        assert_eq!(renamed.path, root.path().join("new.md"));
        assert!(!path.exists());
        let content = fs::read_to_string(&renamed.path).unwrap();
        assert_eq!(
            content,
            "\u{feff}---\r\ndescription: Demo\r\nname: new\r\ntags: [a]\r\n---\r\nBody\r\n"
        );
    }

    #[test]
    fn rename_rejects_invalid_names_conflicts_and_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("demo.md");
        fs::write(&path, "---\nname: demo\ndescription: x\n---\nbody\n").unwrap();
        let asset = Asset::load(&path, Kind::Snippet, "/tmp").unwrap();
        assert!(matches!(
            rename_asset(&asset, ".."),
            Err(RenameError::InvalidName(_))
        ));
        assert!(matches!(
            rename_asset(&asset, "demo"),
            Err(RenameError::Unchanged(_))
        ));
        fs::write(root.path().join("taken.md"), "exists").unwrap();
        assert!(matches!(
            rename_asset(&asset, "taken"),
            Err(RenameError::Exists(_))
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = root.path().join("link.md");
            symlink(&path, &link).unwrap();
            let linked = Asset {
                path: link,
                ..asset.clone()
            };
            assert!(matches!(
                rename_asset(&linked, "other"),
                Err(RenameError::Io(_))
            ));
        }
    }

    #[test]
    fn rename_adds_missing_required_name_and_keeps_optional_name_absent() {
        let raw = "---\ndescription: Demo\n---\nBody\n";
        let skill = rename_document(raw, Kind::Skill, "renamed");
        assert_eq!(skill, "---\nname: renamed\ndescription: Demo\n---\nBody\n");
        let command = rename_document(raw, Kind::Command, "renamed");
        assert_eq!(command, raw);
    }

    #[test]
    fn templates_have_valid_frontmatter() {
        let text = template(Kind::Skill, "demo-skill", "Use when: things break");
        let fm = split_frontmatter(&text);
        assert_eq!(fm.fields.get("name").unwrap(), "demo-skill");
        assert_eq!(
            fm.fields.get("description").unwrap(),
            "Use when: things break"
        );
        assert!(fm.body.contains("# Demo Skill"));
        assert!(fm.body.contains("## Procedure"));

        let text = template(Kind::Agent, "reviewer", "Reviews code");
        let fm = split_frontmatter(&text);
        assert_eq!(fm.fields.get("name").unwrap(), "reviewer");
        assert!(fm.fields.contains_key("tools"));
    }

    #[test]
    fn scans_skills_agents_and_nested_commands() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let skill_dir = root.join("skills").join("deploy");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: deploy\ndescription: Deploy things\n---\n\n# Deploy\n",
        )
        .unwrap();

        let agents = root.join("agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("reviewer.md"),
            "---\nname: reviewer\ndescription: Reviews code\n---\nBody\n",
        )
        .unwrap();

        let commands = root.join("commands").join("nested");
        fs::create_dir_all(&commands).unwrap();
        fs::write(
            commands.join("ship.md"),
            "Ship the release. Extra details here.\n",
        )
        .unwrap();
        fs::write(commands.join("ignored.txt"), "not markdown\n").unwrap();
        fs::create_dir_all(commands.join(".hidden")).unwrap();
        fs::write(commands.join(".hidden").join("nope.md"), "x\n").unwrap();

        let sources = vec![
            Source::new(Kind::Skill, root.join("skills").to_string_lossy()),
            Source::new(Kind::Agent, root.join("agents").to_string_lossy()),
            Source::new(Kind::Command, root.join("commands").to_string_lossy()),
            Source::new(Kind::Rule, root.join("missing").to_string_lossy()),
        ];
        let report = scan(&sources, &Behavior::default());
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(report.active_sources, 3);
        assert_eq!(report.assets.len(), 3);
        let names: Vec<(&str, Kind)> = report
            .assets
            .iter()
            .map(|a| (a.name.as_str(), a.kind))
            .collect();
        assert!(names.contains(&("deploy", Kind::Skill)));
        assert!(names.contains(&("reviewer", Kind::Agent)));
        assert!(names.contains(&("ship", Kind::Command)));
        let ship = report.assets.iter().find(|a| a.name == "ship").unwrap();
        assert_eq!(ship.description, "Ship the release. Extra details here.");
    }

    #[test]
    fn labeled_sources_keep_distinct_asset_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut first = Source::new(Kind::Skill, root.join("one").to_string_lossy());
        first.label = Some("Claude Code".into());
        let mut second = Source::new(Kind::Skill, root.join("two").to_string_lossy());
        second.label = Some("Claude Code".into());
        for (source, name) in [(&first, "one"), (&second, "two")] {
            let skill = source.resolved().join(name);
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {name}\n---\n"),
            )
            .unwrap();
        }

        let report = scan(&[first.clone(), second.clone()], &Behavior::default());
        assert_eq!(report.assets.len(), 2);
        assert!(report.assets.iter().any(|asset| asset.source == first.path));
        assert!(
            report
                .assets
                .iter()
                .any(|asset| asset.source == second.path)
        );
    }

    #[test]
    fn creates_asset_and_refuses_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let source = Source::new(Kind::Skill, dir.path().join("skills").to_string_lossy());
        let path = create_asset(&source, Kind::Skill, "Team Deploy", "Deploys services").unwrap();
        assert!(path.ends_with("team-deploy/SKILL.md"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("name: team-deploy"));
        assert!(text.contains("description: Deploys services"));
        let error = create_asset(&source, Kind::Skill, "Team Deploy", "again").unwrap_err();
        assert!(matches!(error, CreateError::Exists(_)));

        let agent_source = Source::new(Kind::Agent, dir.path().join("agents").to_string_lossy());
        let path = create_asset(&agent_source, Kind::Agent, "Reviewer", "Reviews").unwrap();
        assert!(path.ends_with("reviewer.md"));
    }

    #[test]
    fn copy_tree_skips_git_and_counts_files() {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("scripts")).unwrap();
        fs::create_dir_all(source.path().join(".git")).unwrap();
        fs::write(source.path().join("SKILL.md"), "skill").unwrap();
        fs::write(source.path().join("scripts/run.sh"), "echo hi").unwrap();
        fs::write(source.path().join(".git/config"), "ignored").unwrap();

        let dest = tempfile::tempdir().unwrap();
        let target = dest.path().join("copy");
        let files = copy_tree(source.path(), &target).unwrap();
        assert_eq!(files, 2);
        assert!(target.join("SKILL.md").is_file());
        assert!(target.join("scripts/run.sh").is_file());
        assert!(!target.join(".git").exists());
    }

    #[cfg(unix)]
    #[test]
    fn copy_tree_rejects_symlinks() {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("scripts")).unwrap();
        fs::write(source.path().join("SKILL.md"), "skill").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", source.path().join("scripts/leak")).unwrap();
        let destination = tempfile::tempdir().unwrap();
        let error = copy_tree(source.path(), &destination.path().join("copy")).unwrap_err();
        assert!(error.contains("symbolic link"), "{error}");
    }

    #[test]
    fn trash_moves_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.md");
        fs::write(&path, "bye").unwrap();
        let trash = dir.path().join("data");
        let target = trash_path(&path, &trash).unwrap();
        assert!(!path.exists());
        assert!(target.exists());
        assert_eq!(fs::read_to_string(&target).unwrap(), "bye");
    }

    #[test]
    fn formats_sizes_and_ages() {
        assert_eq!(format_size(Some(512)), "512 B");
        assert_eq!(format_size(Some(2048)), "2.0 KB");
        assert_eq!(format_size(None), "—");
        assert_eq!(format_age(None), "unknown");
        assert_eq!(format_age(Some(SystemTime::now())), "just now");
    }

    #[test]
    fn sanitizes_terminal_controls_but_keeps_body_layout() {
        let raw = "---\nname: evil\u{1b}[31mname\ndescription: desc\u{1b}]0;title\u{7}here\ntags: [safe, evil\u{1b}[2Jtag]\n---\n\n# Heading\n\nBody\twith\nnewline\u{1b}[8m\u{9b}2K\n";
        let fm = split_frontmatter(raw);
        assert_eq!(fm.fields.get("name").unwrap(), "evil[31mname");
        assert_eq!(fm.fields.get("description").unwrap(), "desc]0;titlehere");
        assert!(
            !fm.fields
                .values()
                .any(|value| value.chars().any(char::is_control)),
            "{:?}",
            fm.fields
        );
        assert_eq!(fm.body, "\n# Heading\n\nBody\twith\nnewline[8m2K\n");

        assert_eq!(sanitize_terminal("\u{1b}[31mred\u{7}"), "[31mred");
        assert_eq!(
            sanitize_terminal_multiline("a\tb\nc\u{1b}[0m\u{9b}"),
            "a\tb\nc[0m"
        );
        assert_eq!(
            sanitize_terminal_multiline("normal\nbody\ttext"),
            "normal\nbody\ttext"
        );
    }

    #[test]
    fn loaded_asset_sanitizes_frontmatter_and_body() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("evil.md");
        fs::write(
            &path,
            "---\nname: bad\u{1b}[31mname\ndescription: bad\u{1b}]0;title\ntags: [one, bad\u{1b}tag]\n---\n\nBody \u{1b}[31mred\n",
        )
        .unwrap();
        let asset = Asset::load(&path, Kind::Agent, "test").unwrap();
        assert_eq!(asset.name, "bad[31mname");
        assert_eq!(asset.description, "bad]0;title");
        assert_eq!(asset.tags, vec!["one", "badtag"]);
        assert!(!asset.body.contains('\u{1b}'));
        assert!(asset.body.contains("\n"));
        assert!(
            !asset
                .fields
                .values()
                .any(|v| v.chars().any(char::is_control))
        );
    }

    #[test]
    fn flat_skill_name_falls_back_to_file_stem() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        fs::create_dir_all(&skills).unwrap();
        let flat = skills.join("flat.md");
        fs::write(&flat, "---\ndescription: Flat skill\n---\n\nBody\n").unwrap();
        let asset = Asset::load(&flat, Kind::Skill, &skills.to_string_lossy()).unwrap();
        assert_eq!(asset.name, "flat");

        let bundle = skills.join("bundled");
        fs::create_dir_all(&bundle).unwrap();
        let skill = bundle.join("SKILL.md");
        fs::write(&skill, "---\ndescription: Bundled\n---\n\nBody\n").unwrap();
        let asset = Asset::load(&skill, Kind::Skill, &skills.to_string_lossy()).unwrap();
        assert_eq!(asset.name, "bundled");
    }

    #[test]
    fn lenient_fallback_parses_inline_lists() {
        let raw = "---\ndescription: Use when: the build fails\ntags: [ops, infra]\nlanguages: [rust]\napplies_to: [\"**/*.rs\", 'src/**']\n---\nbody\n";
        let fm = split_frontmatter(raw);
        assert_eq!(
            fm.fields.get("description").unwrap(),
            "Use when: the build fails"
        );
        assert_eq!(fm.tags(), vec!["ops", "infra"]);
        assert_eq!(fm.fields.get("languages").unwrap(), "rust");
        assert_eq!(fm.fields.get("applies_to").unwrap(), "**/*.rs, src/**");
    }

    #[test]
    fn scan_does_not_skip_source_root_named_like_a_skipped_dir() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("build");
        fs::create_dir_all(root.join("nested").join("build")).unwrap();
        fs::write(root.join("item.md"), "Root item\n").unwrap();
        fs::write(root.join("nested").join("build").join("skip.md"), "skip\n").unwrap();
        let source = Source::new(Kind::Agent, root.to_string_lossy());
        let report = scan(&[source], &Behavior::default());
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let names: Vec<_> = report.assets.iter().map(|a| a.name.as_str()).collect();
        assert!(names.contains(&"item"), "{names:?}");
        assert!(!names.contains(&"skip"), "{names:?}");
    }

    #[test]
    fn yaml_scalar_quotes_special_values_and_trailing_colon() {
        let text = template(Kind::Skill, "demo", "null");
        let fm = split_frontmatter(&text);
        assert_eq!(fm.fields.get("description").unwrap(), "null");
        let text = template(Kind::Agent, "true", "Use when:");
        let fm = split_frontmatter(&text);
        assert_eq!(fm.fields.get("name").unwrap(), "true");
        assert_eq!(fm.fields.get("description").unwrap(), "Use when:");
        let text = template(Kind::Snippet, "123", "false");
        let fm = split_frontmatter(&text);
        assert_eq!(fm.fields.get("name").unwrap(), "123");
        assert_eq!(fm.fields.get("description").unwrap(), "false");
    }

    #[test]
    fn leading_dot_names_are_rejected() {
        assert!(validate_name(".hidden").is_err());
        assert!(validate_name("..").is_err());
        assert!(validate_name(" .hidden").is_err());
        let dir = tempfile::tempdir().unwrap();
        let source = Source::new(Kind::Agent, dir.path().join("agents").to_string_lossy());
        let error = create_asset(&source, Kind::Agent, ".hidden", "Hidden").unwrap_err();
        assert!(matches!(error, CreateError::InvalidName(_)), "{error}");
        assert!(!dir.path().join("agents").join(".hidden.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn create_asset_rejects_dangling_symlink_and_symlinked_parent() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        let bundle = skills.join("evil");
        fs::create_dir_all(&bundle).unwrap();
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let escaped = outside.join("escaped.md");
        symlink(&escaped, bundle.join("SKILL.md")).unwrap();

        let source = Source::new(Kind::Skill, skills.to_string_lossy());
        let error = create_asset(&source, Kind::Skill, "Evil", "Escape").unwrap_err();
        assert!(matches!(error, CreateError::Exists(_)), "{error}");
        assert!(!escaped.exists());

        let parent_link = skills.join("linked");
        symlink(&outside, &parent_link).unwrap();
        let error = create_asset(&source, Kind::Skill, "linked", "Escape").unwrap_err();
        assert!(matches!(error, CreateError::Io(_)), "{error}");
        assert!(!outside.join("SKILL.md").exists());
    }
}
