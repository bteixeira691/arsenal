//! Configuration model, path resolution, and theme resolution.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ratatui::style::{Color, Modifier, Style};
use serde::{Deserialize, Serialize};

use crate::asset::Kind;

pub const APP_NAME: &str = "arsenal";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub editor: Editor,
    pub layout: LayoutCfg,
    pub search: SearchCfg,
    pub behavior: Behavior,
    pub lint: LintCfg,
    pub history: HistoryCfg,
    pub ai: AiCfg,
    pub theme: ThemeSpec,
    pub keys: BTreeMap<String, String>,
    pub sources: Vec<Source>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            editor: Editor::default(),
            layout: LayoutCfg::default(),
            search: SearchCfg::default(),
            behavior: Behavior::default(),
            lint: LintCfg::default(),
            history: HistoryCfg::default(),
            ai: AiCfg::default(),
            theme: ThemeSpec::default(),
            keys: crate::keys::default_map(),
            sources: default_sources(),
        }
    }
}

impl Config {
    /// Installation target for a kind. Prefer OMP's native root so installed
    /// assets are immediately visible to OMP; fall back to the first configured
    /// source.
    pub fn install_source(&self, kind: Kind) -> Option<&Source> {
        let omp = home_dir().join(".omp/agent").join(kind.plural());
        self.sources
            .iter()
            .find(|source| source.kind == kind && source.resolved() == omp)
            .or_else(|| self.sources.iter().find(|source| source.kind == kind))
    }

    /// Whether a configured source is shown in the default UI/list view.
    /// Missing documented integration roots are hidden until
    /// `behavior.show_missing_sources` is enabled; custom paths stay visible.
    pub fn source_visible(&self, source: &Source) -> bool {
        self.behavior.show_missing_sources || source.label.is_none() || source.resolved().is_dir()
    }

    /// Merge defaults for partial maps and clamp nonsensical values. Returns
    /// human-readable warnings (also used by `arsenal config validate`).
    pub fn normalize(&mut self) -> Vec<String> {
        let mut warnings = Vec::new();

        let mut merged = crate::keys::default_map();
        for (key, value) in std::mem::take(&mut self.keys) {
            merged.insert(key, value);
        }
        self.keys = merged;

        self.layout.list_width = self.layout.list_width.clamp(20, 70);
        self.behavior.scan_depth = self.behavior.scan_depth.clamp(1, 12);

        self.lint.max_name = self.lint.max_name.clamp(1, 200);
        self.lint.max_description = self.lint.max_description.clamp(1, 10_000);
        self.lint.min_body = self.lint.min_body.clamp(0, 10_000);
        self.history.max_versions = self.history.max_versions.clamp(1, 1_000);
        self.history.max_age_days = self.history.max_age_days.min(36_500);
        self.history.max_file_bytes = self.history.max_file_bytes.max(1024);
        self.ai.timeout_seconds = self.ai.timeout_seconds.clamp(1, 600);
        self.ai.resource_inline_threshold = self.ai.resource_inline_threshold.clamp(10, 10_000);
        self.ai.preview_lines = self.ai.preview_lines.clamp(1, 500);
        self.ai.base_url = self.ai.base_url.trim().trim_end_matches('/').to_string();
        if self.ai.base_url.is_empty() {
            self.ai.base_url = AiCfg::default().base_url;
        }
        self.ai.model = self.ai.model.trim().to_string();
        if self.ai.model.is_empty() {
            self.ai.model = AiCfg::default().model;
        }
        self.ai.api_key_env = self.ai.api_key_env.trim().to_string();
        if self.ai.api_key_env.is_empty() {
            self.ai.api_key_env = AiCfg::default().api_key_env;
        }

        self.theme.preset = self.theme.preset.trim().to_ascii_lowercase();
        if !["dark", "light", "mono"].contains(&self.theme.preset.as_str()) {
            warnings.push(format!(
                "unknown theme preset `{}`; using `dark`",
                self.theme.preset
            ));
            self.theme.preset = "dark".into();
        }
        for (name, value) in self.theme.color_overrides() {
            if let Some(value) = value
                && parse_color(&value).is_none()
            {
                warnings.push(format!("theme.{name}: cannot parse color `{value}`"));
            }
        }

        let mut sources = Vec::new();
        for mut source in std::mem::take(&mut self.sources) {
            if source.path.trim().is_empty() {
                warnings.push("ignoring source with an empty path".into());
                continue;
            }
            if let Some(depth) = source.depth
                && !(1..=12).contains(&depth)
            {
                warnings.push(format!(
                    "source `{}`: depth {depth} out of range 1..=12; clamping",
                    source.path
                ));
            }
            if source.label.is_none() {
                source.label =
                    crate::integrations::label_for_path(&source.path).map(str::to_string);
            }
            sources.push(source);
        }
        self.sources = sources;

        warnings
    }

    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).context("serializing configuration")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Editor {
    /// Command line, e.g. `"nvim"` or `"code --wait"`. Empty means
    /// `$VISUAL`, then `$EDITOR`, then `vi`.
    pub command: String,
    /// Arguments. `{file}` and `{line}` are substituted. When no `{file}` is
    /// present the path is appended.
    pub args: Vec<String>,
}

impl Default for Editor {
    fn default() -> Self {
        Editor {
            command: String::new(),
            args: vec!["+{line}".into(), "{file}".into()],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutCfg {
    /// Percentage of the main area occupied by the asset list.
    pub list_width: u16,
    pub show_preview: bool,
}

impl Default for LayoutCfg {
    fn default() -> Self {
        LayoutCfg {
            list_width: 38,
            show_preview: true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchCfg {
    /// Search document bodies in addition to names, tags, and descriptions.
    pub content: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Behavior {
    /// Recursion depth for non-skill sources.
    pub scan_depth: usize,
    /// Ask before deleting.
    pub confirm_delete: bool,
    /// Move deleted files to the trash directory instead of unlinking.
    pub trash: bool,
    /// Show configured integration roots that do not exist on disk yet.
    pub show_missing_sources: bool,
}

impl Default for Behavior {
    fn default() -> Self {
        Behavior {
            scan_depth: 4,
            confirm_delete: true,
            trash: true,
            show_missing_sources: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSpec {
    /// `dark`, `light`, or `mono`.
    pub preset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub success: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

impl Default for ThemeSpec {
    fn default() -> Self {
        ThemeSpec {
            preset: "dark".into(),
            accent: None,
            border: None,
            muted: None,
            success: None,
            warning: None,
            error: None,
            skill: None,
            agent: None,
            command: None,
            rule: None,
            snippet: None,
        }
    }
}

impl ThemeSpec {
    fn color_overrides(&self) -> [(&'static str, Option<String>); 11] {
        [
            ("accent", self.accent.clone()),
            ("border", self.border.clone()),
            ("muted", self.muted.clone()),
            ("success", self.success.clone()),
            ("warning", self.warning.clone()),
            ("error", self.error.clone()),
            ("skill", self.skill.clone()),
            ("agent", self.agent.clone()),
            ("command", self.command.clone()),
            ("rule", self.rule.clone()),
            ("snippet", self.snippet.clone()),
        ]
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedTheme {
    pub accent: Color,
    pub border: Color,
    pub muted: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub kinds: [Color; 5],
    pub selection: Style,
    pub chip_fg: Color,
    pub chip_bg: Color,
}

impl ResolvedTheme {
    pub fn from_spec(spec: &ThemeSpec) -> Self {
        let mono = spec.preset.eq_ignore_ascii_case("mono");
        let light = spec.preset.eq_ignore_ascii_case("light");
        let mut theme = if mono {
            ResolvedTheme {
                accent: Color::Reset,
                border: Color::Reset,
                muted: Color::Reset,
                success: Color::Reset,
                warning: Color::Reset,
                error: Color::Reset,
                kinds: [Color::Reset; 5],
                selection: Style::new()
                    .add_modifier(Modifier::REVERSED)
                    .add_modifier(Modifier::BOLD),
                chip_fg: Color::Reset,
                chip_bg: Color::Reset,
            }
        } else if light {
            ResolvedTheme {
                accent: Color::Blue,
                border: Color::DarkGray,
                muted: Color::DarkGray,
                success: Color::Green,
                warning: Color::Yellow,
                error: Color::Red,
                kinds: [
                    Color::Blue,
                    Color::Magenta,
                    Color::Green,
                    Color::Red,
                    Color::Cyan,
                ],
                selection: Style::new()
                    .add_modifier(Modifier::REVERSED)
                    .add_modifier(Modifier::BOLD),
                chip_fg: Color::Black,
                chip_bg: Color::Blue,
            }
        } else {
            ResolvedTheme {
                accent: Color::Cyan,
                border: Color::DarkGray,
                muted: Color::Gray,
                success: Color::Green,
                warning: Color::Yellow,
                error: Color::Red,
                kinds: [
                    Color::Cyan,
                    Color::Magenta,
                    Color::Green,
                    Color::Yellow,
                    Color::Blue,
                ],
                selection: Style::new()
                    .add_modifier(Modifier::REVERSED)
                    .add_modifier(Modifier::BOLD),
                chip_fg: Color::Black,
                chip_bg: Color::Cyan,
            }
        };

        if let Some(c) = spec.accent.as_deref().and_then(parse_color) {
            theme.accent = c;
            if !mono {
                theme.chip_bg = c;
            }
        }
        if let Some(c) = spec.border.as_deref().and_then(parse_color) {
            theme.border = c;
        }
        if let Some(c) = spec.muted.as_deref().and_then(parse_color) {
            theme.muted = c;
        }
        if let Some(c) = spec.success.as_deref().and_then(parse_color) {
            theme.success = c;
        }
        if let Some(c) = spec.warning.as_deref().and_then(parse_color) {
            theme.warning = c;
        }
        if let Some(c) = spec.error.as_deref().and_then(parse_color) {
            theme.error = c;
        }
        for (index, value) in [
            spec.skill.as_deref(),
            spec.agent.as_deref(),
            spec.command.as_deref(),
            spec.rule.as_deref(),
            spec.snippet.as_deref(),
        ]
        .iter()
        .enumerate()
        {
            if let Some(c) = value.and_then(parse_color) {
                theme.kinds[index] = c;
            }
        }
        theme
    }

    pub fn kind_color(&self, kind: Kind) -> Color {
        self.kinds[kind.index()]
    }

    pub fn status_color(&self, level: Level) -> Color {
        match level {
            Level::Info => self.accent,
            Level::Success => self.success,
            Level::Warning => self.warning,
            Level::Error => self.error,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

/// Parse terminal color names and `#rrggbb`.
pub fn parse_color(input: &str) -> Option<Color> {
    let s = input.trim().to_ascii_lowercase();
    let named = match s.as_str() {
        "reset" | "default" => Color::Reset,
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "darkgray" | "darkgrey" => Color::DarkGray,
        "white" => Color::White,
        "lightred" => Color::LightRed,
        "lightgreen" => Color::LightGreen,
        "lightyellow" => Color::LightYellow,
        "lightblue" => Color::LightBlue,
        "lightmagenta" => Color::LightMagenta,
        "lightcyan" => Color::LightCyan,
        _ => {
            let hex = s.strip_prefix('#')?;
            if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some(Color::Rgb(r, g, b));
        }
    };
    Some(named)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LintCfg {
    /// Maximum `name` length; longer values are errors.
    pub max_name: usize,
    /// Maximum `description` length; longer values are errors.
    pub max_description: usize,
    /// Bodies shorter than this produce a warning.
    pub min_body: usize,
    /// Words that must not appear in a skill/agent/snippet name.
    pub reserved: Vec<String>,
}

impl Default for LintCfg {
    fn default() -> Self {
        LintCfg {
            max_name: 64,
            max_description: 1024,
            min_body: 40,
            reserved: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryCfg {
    /// Snapshot assets before every write and delete.
    pub enabled: bool,
    /// Maximum retained versions per asset.
    pub max_versions: usize,
    /// Drop versions older than this many days (0 keeps them forever).
    pub max_age_days: u64,
    /// Skip files larger than this from snapshots.
    pub max_file_bytes: u64,
}

impl Default for HistoryCfg {
    fn default() -> Self {
        HistoryCfg {
            enabled: true,
            max_versions: 50,
            max_age_days: 180,
            max_file_bytes: 25 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AiCfg {
    /// OpenAI-compatible API root, without `/chat/completions`.
    pub base_url: String,
    /// Default model identifier.
    pub model: String,
    /// Environment variable holding the API key.
    pub api_key_env: String,
    pub timeout_seconds: u64,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    /// Inline reference files up to this many lines.
    pub resource_inline_threshold: usize,
    /// Preview lines for larger unreferenced reference files.
    pub preview_lines: usize,
}

impl Default for AiCfg {
    fn default() -> Self {
        AiCfg {
            base_url: "https://openrouter.ai/api/v1".into(),
            model: "anthropic/claude-sonnet-4".into(),
            api_key_env: "ARSENAL_AI_API_KEY".into(),
            timeout_seconds: 120,
            max_tokens: None,
            temperature: None,
            resource_inline_threshold: 100,
            preview_lines: 20,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Source {
    pub kind: Kind,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<usize>,
}

impl Source {
    pub fn new(kind: Kind, path: impl Into<String>) -> Self {
        Source {
            kind,
            path: path.into(),
            label: None,
            depth: None,
        }
    }

    pub fn display(&self) -> String {
        match &self.label {
            Some(label) => format!("{label} · {}", self.path),
            None => self.path.clone(),
        }
    }

    pub fn resolved(&self) -> PathBuf {
        expand_path(&self.path)
    }

    /// Parse a `--root kind=path` argument.
    pub fn parse_root(spec: &str) -> Result<Source> {
        let (kind, path) = spec
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("expected KIND=PATH, got `{spec}`"))?;
        let kind = Kind::parse_loose(kind).ok_or_else(|| {
            anyhow::anyhow!("unknown kind `{kind}` (skill, agent, command, rule, snippet)")
        })?;
        if path.trim().is_empty() {
            bail!("source path is empty in `{spec}`");
        }
        Ok(Source::new(kind, path.trim()))
    }
}

fn default_sources() -> Vec<Source> {
    let mut sources = crate::integrations::existing_sources();
    sources.push(Source::new(Kind::Snippet, "~/.config/arsenal/snippets"));
    sources.push(Source::new(Kind::Snippet, "./.arsenal/snippets"));
    sources
}

pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    if let Some(value) = env::var_os(var)
        && !value.is_empty()
    {
        return PathBuf::from(value).join(APP_NAME);
    }
    home_dir().join(fallback).join(APP_NAME)
}

pub fn config_dir() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config")
}

pub fn data_dir() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", ".local/share")
}

pub fn config_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Some(value) = env::var_os("ARSENAL_CONFIG")
        && !value.is_empty()
    {
        return PathBuf::from(value);
    }
    config_dir().join("config.toml")
}

pub fn load(path: &Path) -> Result<(Config, Vec<String>)> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("reading configuration {}", path.display()))?;
    let mut config: Config = toml::from_str(&text)
        .with_context(|| format!("parsing configuration {}", path.display()))?;
    let mut warnings = Vec::new();
    match load_overlay(path) {
        Ok(sources) => config.sources.extend(sources),
        Err(error) => warnings.push(format!("extra sources: {error}")),
    }
    match load_key_overlay(path) {
        Ok(keys) => config.keys.extend(keys),
        Err(error) => warnings.push(format!("extra key bindings: {error}")),
    }
    warnings.extend(config.normalize());
    Ok((config, warnings))
}

/// Additional sources managed by `arsenal sources` and the TUI live next to the
/// main configuration so user comments in `config.toml` are never rewritten.
pub fn sources_path(config_path: &Path) -> PathBuf {
    overlay_path(config_path, "sources")
}

pub fn keys_path(config_path: &Path) -> PathBuf {
    overlay_path(config_path, "keys")
}

fn overlay_path(config_path: &Path, suffix: &str) -> PathBuf {
    let stem = config_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "config".into());
    config_path.with_file_name(format!("{stem}.{suffix}.toml"))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct KeyOverlay {
    keys: BTreeMap<String, String>,
}

fn load_key_overlay(config_path: &Path) -> Result<BTreeMap<String, String>, String> {
    let path = keys_path(config_path);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let overlay: KeyOverlay =
        toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(overlay.keys)
}

/// Persist one binding in the managed key overlay. `None` removes the override
/// so the built-in or main-config binding applies again; `Some("")` unbinds.
pub fn set_key(config_path: &Path, action: &str, sequence: Option<&str>) -> Result<(), String> {
    let mut keys = load_key_overlay(config_path)?;
    match sequence {
        Some(sequence) => {
            keys.insert(action.to_string(), sequence.to_string());
        }
        None => {
            keys.remove(action);
        }
    }
    write_key_overlay(config_path, &keys)
}

fn write_key_overlay(config_path: &Path, keys: &BTreeMap<String, String>) -> Result<(), String> {
    let path = keys_path(config_path);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let body = toml::to_string_pretty(&KeyOverlay { keys: keys.clone() })
        .map_err(|error| error.to_string())?;
    fs::write(
        &path,
        format!(
            "# Key bindings managed by `arsenal` (the g k editor).\n\
             # Values replace built-in bindings; an empty string disables an action.\n\
             # Delete an entry to fall back to the built-in binding.\n\n{body}"
        ),
    )
    .map_err(|error| format!("{}: {error}", path.display()))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct SourceOverlay {
    sources: Vec<Source>,
}

fn load_overlay(config_path: &Path) -> Result<Vec<Source>, String> {
    let path = sources_path(config_path);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let overlay: SourceOverlay =
        toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(overlay.sources)
}

/// Append a source to the managed overlay. Returns `false` when an equivalent
/// source is already present.
pub fn add_source(config_path: &Path, source: &Source) -> Result<bool, String> {
    let mut sources = load_overlay(config_path)?;
    if sources.iter().any(|existing| same_source(existing, source)) {
        return Ok(false);
    }
    if let Ok(text) = fs::read_to_string(config_path)
        && let Ok(main) = toml::from_str::<Config>(&text)
        && main
            .sources
            .iter()
            .any(|existing| same_source(existing, source))
    {
        return Ok(false);
    }
    sources.push(source.clone());
    write_overlay(config_path, &sources)?;
    Ok(true)
}

/// Remove matching sources from the managed overlay. The main configuration is
/// never modified.
pub fn remove_source(config_path: &Path, path: &str, kind: Option<Kind>) -> Result<usize, String> {
    let mut sources = load_overlay(config_path)?;
    let before = sources.len();
    sources.retain(|source| {
        let kind_matches = kind.is_none_or(|kind| source.kind == kind);
        let path_matches = same_path(&source.path, path);
        !(kind_matches && path_matches)
    });
    let removed = before - sources.len();
    if removed == 0 {
        return Err(format!(
            "`{path}` is not managed in {}; edit the main config for sources listed there",
            sources_path(config_path).display()
        ));
    }
    write_overlay(config_path, &sources)?;
    Ok(removed)
}

#[derive(Clone, Debug, Serialize)]
pub struct PruneReport {
    pub removed: Vec<Source>,
    pub kept: usize,
    pub dry_run: bool,
}

/// Remove missing documented integration roots from both the main config and
/// the managed overlay. Custom paths, existing directories, comments outside
/// removed `[[sources]]` blocks, and unrelated settings are left untouched.
pub fn prune_missing_sources(config_path: &Path, dry_run: bool) -> Result<PruneReport, String> {
    let overlay_path = sources_path(config_path);
    let main_plan = plan_prune_file(config_path, true)?;
    let overlay_plan = plan_prune_file(&overlay_path, false)?;

    let mut removed = Vec::new();
    let mut kept = 0;
    let mut writes: Vec<(&Path, &str)> = Vec::new();
    if let Some(plan) = main_plan.as_ref() {
        removed.extend(plan.removed.iter().cloned());
        kept += plan.kept;
        if plan.changed {
            writes.push((config_path, plan.text.as_str()));
        }
    }
    if let Some(plan) = overlay_plan.as_ref() {
        removed.extend(plan.removed.iter().cloned());
        kept += plan.kept;
        if plan.changed {
            writes.push((overlay_path.as_path(), plan.text.as_str()));
        }
    }
    if !dry_run {
        for (path, text) in writes {
            fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))?;
        }
    }
    Ok(PruneReport {
        removed,
        kept,
        dry_run,
    })
}

struct PrunePlan {
    text: String,
    removed: Vec<Source>,
    kept: usize,
    changed: bool,
}

fn is_table_header(trimmed: &str) -> bool {
    trimmed.starts_with('[')
}

fn is_sources_header(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("[[sources]]") else {
        return false;
    };
    let rest = rest.trim();
    rest.is_empty() || rest.starts_with('#')
}

fn is_prunable_source(source: &Source) -> bool {
    crate::integrations::is_documented_source(source) && !source.resolved().is_dir()
}

fn plan_prune_file(path: &Path, main: bool) -> Result<Option<PrunePlan>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    if main {
        toml::from_str::<Config>(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    } else {
        toml::from_str::<SourceOverlay>(&text)
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }

    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = String::with_capacity(text.len());
    let mut removed = Vec::new();
    let mut kept = 0usize;
    let mut changed = false;
    let mut i = 0;
    while i < lines.len() {
        if is_sources_header(lines[i].trim()) {
            let mut end = i + 1;
            while end < lines.len() && !is_table_header(lines[end].trim()) {
                end += 1;
            }
            // Keep trailing blank/comment lines outside the removed block.
            let mut trim = end;
            while trim > i + 1 {
                let candidate = lines[trim - 1].trim();
                if candidate.is_empty() || candidate.starts_with('#') {
                    trim -= 1;
                } else {
                    break;
                }
            }
            let block_text: String = lines[i..end].concat();
            let block: SourceOverlay = toml::from_str(&block_text)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if !block.sources.is_empty() && block.sources.iter().all(is_prunable_source) {
                removed.extend(block.sources);
                changed = true;
                let mut next = trim;
                while next < end && lines[next].trim().is_empty() {
                    next += 1;
                }
                i = next;
                continue;
            }
            kept += block.sources.len();
            for line in &lines[i..end] {
                out.push_str(line);
            }
            i = end;
            continue;
        }
        out.push_str(lines[i]);
        i += 1;
    }
    if changed {
        if main {
            toml::from_str::<Config>(&out)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        } else {
            toml::from_str::<SourceOverlay>(&out)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        }
    }
    Ok(Some(PrunePlan {
        text: out,
        removed,
        kept,
        changed,
    }))
}

fn same_source(left: &Source, right: &Source) -> bool {
    left.kind == right.kind && same_path(&left.path, &right.path)
}

fn same_path(left: &str, right: &str) -> bool {
    if left.trim() == right.trim() {
        return true;
    }
    comparable_path(left) == comparable_path(right)
}

fn comparable_path(input: &str) -> PathBuf {
    let expanded = expand_path(input);
    if let Ok(canonical) = fs::canonicalize(&expanded) {
        return canonical;
    }
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        env::current_dir()
            .map(|cwd| cwd.join(&expanded))
            .unwrap_or(expanded)
    };
    normalize_path(&absolute)
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = out
                    .components()
                    .next_back()
                    .is_some_and(|last| matches!(last, Component::Normal(_)));
                if can_pop {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn write_overlay(config_path: &Path, sources: &[Source]) -> Result<(), String> {
    let path = sources_path(config_path);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let body = toml::to_string_pretty(&SourceOverlay {
        sources: sources.to_vec(),
    })
    .map_err(|error| error.to_string())?;
    fs::write(
        &path,
        format!(
            "# Extra sources managed by `arsenal sources` and the TUI.\n\
             # The main config is never rewritten; remove entries here or with\n\
             # `arsenal sources remove <path>`.\n\n{body}"
        ),
    )
    .map_err(|error| format!("{}: {error}", path.display()))
}

pub const CONFIG_HEADER: &str = "\
# Arsenal configuration
#
# Colors: named terminal colors (cyan, blue, gray, darkgray, lightred, ...) or #rrggbb.
# Keys: whitespace-separated chord sequences, e.g. \"g g\", \"ctrl-d\", \"?\";
#       use an empty string to disable a binding. Unknown actions are reported on
#       startup and in `arsenal config validate`.
# Sources: each [[sources]] entry points a directory at one asset kind.
#       Skills are directories containing SKILL.md (or flat *.md files);
#       other kinds are *.md files, scanned recursively up to `behavior.scan_depth`.
#       Extra folders added with `arsenal sources add` or the TUI's A key live in
#       config.sources.toml next to this file; this file is never rewritten by them.
#       Set `behavior.show_missing_sources = true` to show missing integration
#       roots in the TUI Sources tab.
#
# Built-in presets: dark, light, mono.
#
";

pub fn write_default(path: &Path, force: bool) -> Result<()> {
    if path.exists() && !force {
        bail!(
            "configuration already exists at {} (use --force to overwrite)",
            path.display()
        );
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let body = Config::default().to_toml()?;
    fs::write(path, format!("{CONFIG_HEADER}{body}"))
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Expand a leading `~` and `$VAR` / `${VAR}` references. Unknown variables are
/// left untouched so users can see the typo in the UI.
pub fn expand_path(input: &str) -> PathBuf {
    let mut text = input.trim().to_string();
    if text == "~" {
        return home_dir();
    }
    if let Some(rest) = text.strip_prefix("~/") {
        text = home_dir().join(rest).to_string_lossy().into_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'{') {
            chars.next();
            let mut name = String::new();
            for c in chars.by_ref() {
                if c == '}' {
                    break;
                }
                name.push(c);
            }
            match env::var(&name) {
                Ok(value) => out.push_str(&value),
                Err(_) => {
                    out.push_str("${");
                    out.push_str(&name);
                    out.push('}');
                }
            }
        } else {
            let mut name = String::new();
            while let Some(&next) = chars.peek() {
                if next.is_ascii_alphanumeric() || next == '_' {
                    name.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            if name.is_empty() {
                out.push('$');
            } else {
                match env::var(&name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('$');
                        out.push_str(&name);
                    }
                }
            }
        }
    }
    PathBuf::from(out)
}

/// Expand only a leading `~`; leave `$VAR` literal. MCP client paths use this
/// so callers cannot expand server process secrets into errors or result paths.
pub fn literal_path(input: &str) -> PathBuf {
    let text = input.trim();
    if text == "~" {
        return home_dir();
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_paths_do_not_expand_environment_variables() {
        assert_eq!(
            literal_path("$ARSENAL_TEST_SECRET"),
            std::path::PathBuf::from("$ARSENAL_TEST_SECRET")
        );
        assert_eq!(
            literal_path("${ARSENAL_TEST_SECRET}/x"),
            std::path::PathBuf::from("${ARSENAL_TEST_SECRET}/x")
        );
    }

    #[test]
    fn default_config_roundtrips_through_toml() {
        let config = Config::default();
        let text = config.to_toml().unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.sources.len(), config.sources.len());
        assert_eq!(parsed.keys, config.keys);
        assert_eq!(parsed.theme.preset, "dark");
    }

    #[test]
    fn partial_config_keeps_defaults_and_merges_keys() {
        let text = r#"
            [behavior]
            confirm_delete = false

            [keys]
            quit = "ctrl-q"
        "#;
        let mut config: Config = toml::from_str(text).unwrap();
        let warnings = config.normalize();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!config.behavior.confirm_delete);
        assert!(!config.behavior.show_missing_sources);
        assert_eq!(config.keys.get("quit").map(String::as_str), Some("ctrl-q"));
        assert_eq!(config.keys.get("search").map(String::as_str), Some("/"));
        assert_eq!(config.sources.len(), Config::default().sources.len());
    }

    #[test]
    fn invalid_values_warn_and_fall_back() {
        let text = r#"
            [theme]
            preset = "neon"
            accent = "not-a-color"

            [[sources]]
            kind = "skill"
            path = "   "
        "#;
        let mut config: Config = toml::from_str(text).unwrap();
        let warnings = config.normalize();
        assert_eq!(config.theme.preset, "dark");
        assert!(warnings.iter().any(|w| w.contains("neon")));
        assert!(warnings.iter().any(|w| w.contains("not-a-color")));
        assert!(warnings.iter().any(|w| w.contains("empty path")));
        assert!(config.sources.is_empty());
    }

    #[test]
    fn install_source_prefers_omp_native_root() {
        let config = Config {
            sources: vec![
                Source::new(Kind::Skill, "~/.claude/skills"),
                Source::new(Kind::Skill, "~/.omp/agent/skills"),
                Source::new(Kind::Skill, "~/.agents/skills"),
            ],
            ..Config::default()
        };
        let source = config.install_source(Kind::Skill).unwrap();
        assert_eq!(source.path, "~/.omp/agent/skills");
    }

    #[test]
    fn colors_parse() {
        assert_eq!(parse_color("cyan"), Some(Color::Cyan));
        assert_eq!(parse_color("#FF8000"), Some(Color::Rgb(255, 128, 0)));
        assert_eq!(parse_color("nope"), None);
        assert_eq!(parse_color("#ff80"), None);
    }

    #[test]
    fn path_expansion() {
        unsafe {
            env::set_var("ARSENAL_TEST_VAR", "/tmp/arsenal-test");
        }
        let path = expand_path("$ARSENAL_TEST_VAR/rules");
        assert_eq!(path, PathBuf::from("/tmp/arsenal-test/rules"));
        let path = expand_path("${ARSENAL_TEST_VAR}/rules");
        assert_eq!(path, PathBuf::from("/tmp/arsenal-test/rules"));
        let path = expand_path("~/rules");
        assert_eq!(path, home_dir().join("rules"));
        assert_eq!(
            expand_path("$UNSET_VAR_X/rules"),
            PathBuf::from("$UNSET_VAR_X/rules")
        );
    }

    #[test]
    fn theme_kind_colors_and_overrides() {
        let spec = ThemeSpec {
            preset: "dark".into(),
            accent: Some("#336699".into()),
            skill: Some("magenta".into()),
            ..ThemeSpec::default()
        };
        let theme = ResolvedTheme::from_spec(&spec);
        assert_eq!(theme.accent, Color::Rgb(0x33, 0x66, 0x99));
        assert_eq!(theme.kind_color(Kind::Skill), Color::Magenta);
        assert_eq!(theme.kind_color(Kind::Agent), Color::Magenta);
    }

    #[test]
    fn parse_root_specs() {
        let source = Source::parse_root("agents=./agents").unwrap();
        assert_eq!(source.kind, Kind::Agent);
        assert_eq!(source.path, "./agents");
        assert!(Source::parse_root("nope=./x").is_err());
        assert!(Source::parse_root("./x").is_err());
    }

    #[test]
    fn extra_sources_are_managed_separately() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let main = "[[sources]]\nkind = \"agent\"\npath = \"/main/agents\"\n";
        fs::write(&config_path, main).unwrap();

        let extra = dir.path().join("extra-skills");
        fs::create_dir_all(&extra).unwrap();
        let source = Source::new(Kind::Skill, extra.to_string_lossy());
        assert!(add_source(&config_path, &source).unwrap());
        assert!(!add_source(&config_path, &source).unwrap());
        assert!(sources_path(&config_path).exists());
        assert_eq!(fs::read_to_string(&config_path).unwrap(), main);

        let (config, warnings) = load(&config_path).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            config.sources.iter().any(|candidate| {
                candidate.kind == Kind::Skill && candidate.resolved() == extra
            })
        );

        assert_eq!(
            remove_source(&config_path, &source.path, Some(Kind::Skill)).unwrap(),
            1
        );
        let (config, _) = load(&config_path).unwrap();
        assert!(
            !config
                .sources
                .iter()
                .any(|candidate| candidate.resolved() == extra)
        );
    }

    #[test]
    fn remove_source_matches_equivalent_path_spellings() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        fs::write(&config_path, "[behavior]\nscan_depth = 2\n").unwrap();
        let extra = dir.path().join("extra");
        fs::create_dir_all(&extra).unwrap();
        let relative = relative_to_cwd(&extra);

        let relative_source = Source::new(Kind::Skill, format!("./{}", relative.to_string_lossy()));
        assert!(add_source(&config_path, &relative_source).unwrap());
        assert!(
            !add_source(
                &config_path,
                &Source::new(Kind::Skill, extra.to_string_lossy())
            )
            .unwrap()
        );
        assert_eq!(
            remove_source(&config_path, &extra.to_string_lossy(), Some(Kind::Skill)).unwrap(),
            1
        );
        assert!(
            load_overlay(&config_path).unwrap().is_empty(),
            "overlay should be empty after remove"
        );

        let dotted = format!("{}/./extra", dir.path().display());
        assert!(
            add_source(
                &config_path,
                &Source::new(Kind::Skill, extra.to_string_lossy())
            )
            .unwrap()
        );
        assert_eq!(
            remove_source(&config_path, &dotted, Some(Kind::Skill)).unwrap(),
            1
        );
        assert!(load_overlay(&config_path).unwrap().is_empty());
    }

    fn relative_to_cwd(path: &Path) -> PathBuf {
        let cwd = env::current_dir().unwrap();
        let cwd_components: Vec<_> = cwd.components().collect();
        let path_components: Vec<_> = path.components().collect();
        let common = cwd_components
            .iter()
            .zip(&path_components)
            .take_while(|(left, right)| left == right)
            .count();
        let mut relative = PathBuf::new();
        for _ in common..cwd_components.len() {
            relative.push("..");
        }
        for component in &path_components[common..] {
            relative.push(component.as_os_str());
        }
        relative
    }

    #[test]
    fn show_missing_sources_roundtrips_and_defaults_false() {
        assert!(!Config::default().behavior.show_missing_sources);
        let config: Config = toml::from_str("[behavior]\nshow_missing_sources = true\n").unwrap();
        assert!(config.behavior.show_missing_sources);
        let text = config.to_toml().unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert!(parsed.behavior.show_missing_sources);
    }

    #[test]
    fn malformed_extra_sources_warn_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        fs::write(&config_path, "[behavior]\nscan_depth = 2\n").unwrap();
        fs::write(sources_path(&config_path), "sources = [\n").unwrap();

        let (config, warnings) = load(&config_path).unwrap();
        assert_eq!(config.behavior.scan_depth, 2);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("extra sources")),
            "{warnings:?}"
        );
    }

    #[test]
    fn key_bindings_are_managed_separately() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let main = "[behavior]\nscan_depth = 2\n";
        fs::write(&config_path, main).unwrap();

        set_key(&config_path, "quit", Some("ctrl-q")).unwrap();
        assert_eq!(fs::read_to_string(&config_path).unwrap(), main);
        assert!(keys_path(&config_path).exists());
        let (config, warnings) = load(&config_path).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.keys.get("quit").map(String::as_str), Some("ctrl-q"));

        set_key(&config_path, "quit", None).unwrap();
        let (config, _) = load(&config_path).unwrap();
        assert_eq!(config.keys.get("quit").map(String::as_str), Some("q"));

        set_key(&config_path, "quit", Some("")).unwrap();
        let (config, _) = load(&config_path).unwrap();
        assert_eq!(config.keys.get("quit").map(String::as_str), Some(""));
    }

    #[test]
    fn malformed_key_overlay_warns_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        fs::write(&config_path, "[behavior]\nscan_depth = 2\n").unwrap();
        fs::write(keys_path(&config_path), "[keys\n").unwrap();

        let (config, warnings) = load(&config_path).unwrap();
        assert_eq!(config.behavior.scan_depth, 2);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("extra key bindings")),
            "{warnings:?}"
        );
    }

    #[test]
    fn source_visibility_follows_behavior_and_labels() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing");
        fs::create_dir_all(&existing).unwrap();

        let mut config = Config {
            behavior: Behavior {
                show_missing_sources: false,
                ..Behavior::default()
            },
            ..Config::default()
        };
        let mut hidden = Source::new(Kind::Skill, "./.omp/skills");
        hidden.label = Some("OMP".into());
        assert!(!config.source_visible(&hidden));

        let mut existing_labeled = Source::new(Kind::Skill, existing.to_string_lossy());
        existing_labeled.label = Some("OMP".into());
        assert!(config.source_visible(&existing_labeled));

        let custom_missing = Source::new(Kind::Skill, dir.path().join("missing").to_string_lossy());
        assert!(config.source_visible(&custom_missing));

        config.behavior.show_missing_sources = true;
        assert!(config.source_visible(&hidden));
    }

    #[test]
    fn prune_dry_run_and_apply_preserve_comments_and_custom_sources() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let existing = dir.path().join("existing-skills");
        fs::create_dir_all(&existing).unwrap();
        let custom_missing = dir.path().join("custom-missing");

        let main_before = format!(
            "# my header comment\n\
             [behavior]\n\
             scan_depth = 2\n\
             \n\
             # OMP missing root\n\
             [[sources]]\n\
             kind = \"skill\"\n\
             path = \"./.omp/skills\"\n\
             label = \"OMP\"\n\
             \n\
             # custom comment\n\
             [[sources]]\n\
             kind = \"skill\"\n\
             path = \"{}\"\n\
             \n\
             [[sources]]\n\
             kind = \"agent\"\n\
             path = \"{}\"\n",
            existing.display(),
            custom_missing.display()
        );
        let overlay_before = format!(
            "# overlay header\n\
             [[sources]]\n\
             kind = \"command\"\n\
             path = \"./.omp/commands\"\n\
             label = \"OMP\"\n\
             \n\
             # keep custom overlay comment\n\
             [[sources]]\n\
             kind = \"rule\"\n\
             path = \"{}\"\n",
            custom_missing.display()
        );
        fs::write(&config_path, &main_before).unwrap();
        fs::write(sources_path(&config_path), &overlay_before).unwrap();

        let dry = prune_missing_sources(&config_path, true).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.removed.len(), 2);
        assert_eq!(dry.kept, 3);
        assert_eq!(fs::read_to_string(&config_path).unwrap(), main_before);
        assert_eq!(
            fs::read_to_string(sources_path(&config_path)).unwrap(),
            overlay_before
        );

        let applied = prune_missing_sources(&config_path, false).unwrap();
        assert!(!applied.dry_run);
        assert_eq!(applied.removed.len(), 2);
        assert_eq!(applied.kept, 3);
        assert_eq!(
            applied
                .removed
                .iter()
                .map(|source| (source.kind, source.path.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (Kind::Skill, "./.omp/skills"),
                (Kind::Command, "./.omp/commands")
            ]
        );

        let main_after = fs::read_to_string(&config_path).unwrap();
        assert!(main_after.contains("# my header comment"));
        assert!(main_after.contains("scan_depth = 2"));
        assert!(main_after.contains("# OMP missing root"));
        assert!(main_after.contains("# custom comment"));
        assert!(main_after.contains(&existing.display().to_string()));
        assert!(main_after.contains(&custom_missing.display().to_string()));
        assert!(!main_after.contains("./.omp/skills"));
        assert!(!main_after.contains("label = \"OMP\""));

        let overlay_after = fs::read_to_string(sources_path(&config_path)).unwrap();
        assert!(overlay_after.contains("# overlay header"));
        assert!(overlay_after.contains("# keep custom overlay comment"));
        assert!(overlay_after.contains(&custom_missing.display().to_string()));
        assert!(!overlay_after.contains("./.omp/commands"));

        let (config, warnings) = load(&config_path).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            config
                .sources
                .iter()
                .any(|source| source.resolved() == existing)
        );

        let again = prune_missing_sources(&config_path, false).unwrap();
        assert!(again.removed.is_empty());
        assert_eq!(again.kept, 3);
        assert_eq!(fs::read_to_string(&config_path).unwrap(), main_after);
        assert_eq!(
            fs::read_to_string(sources_path(&config_path)).unwrap(),
            overlay_after
        );
    }

    #[test]
    fn prune_without_files_or_source_blocks_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let missing_path = dir.path().join("config.toml");
        let report = prune_missing_sources(&missing_path, false).unwrap();
        assert!(report.removed.is_empty());
        assert_eq!(report.kept, 0);
        assert!(!missing_path.exists());
        assert!(!sources_path(&missing_path).exists());

        let text = "# just comments\n[behavior]\nscan_depth = 2\n";
        fs::write(&missing_path, text).unwrap();
        let report = prune_missing_sources(&missing_path, false).unwrap();
        assert!(report.removed.is_empty());
        assert_eq!(report.kept, 0);
        assert_eq!(fs::read_to_string(&missing_path).unwrap(), text);
        assert!(!sources_path(&missing_path).exists());
    }

    #[test]
    fn prune_malformed_config_returns_error_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let main = "[[sources]]\nkind = \"skill\"\npath = \"./.omp/skills\"\n";
        fs::write(&config_path, main).unwrap();
        fs::write(sources_path(&config_path), "[[sources]\n").unwrap();

        let error = prune_missing_sources(&config_path, false).unwrap_err();
        assert!(error.contains("sources.toml"), "{error}");
        assert_eq!(fs::read_to_string(&config_path).unwrap(), main);
        assert_eq!(
            fs::read_to_string(sources_path(&config_path)).unwrap(),
            "[[sources]\n"
        );

        fs::remove_file(sources_path(&config_path)).unwrap();
        fs::write(&config_path, "[behavior\n").unwrap();
        let error = prune_missing_sources(&config_path, false).unwrap_err();
        assert!(error.contains("config.toml"), "{error}");
    }
}
