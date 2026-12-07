//! Application state, modal editors, and the event-to-action layer.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use fuzzy_matcher::skim::SkimMatcherV2;

use crate::asset::{self, Asset, CreateError, Kind};
use crate::config::{self, Config, Level, Source};
use crate::history;
use crate::install;
use crate::keys::{Action, Chord, Keymap, Resolution};
use crate::lint;
use crate::search::{self, SortMode};
use crate::transfer;

mod actions;
mod editor;
mod forms;
mod jobs;

pub use editor::DocumentEditor;
use jobs::{BackgroundJob, BackgroundResult, InstallJob};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Assets,
    Sources,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    Search,
    List,
    Preview,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Normal,
    Search,
    Command,
    Form,
    Install,
    InstallProgress,
    Edit,
    Source,
    Keymap,
    Confirm,
    Help,
    Lint,
    History,
    Import,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Search => "SEARCH",
            Mode::Command => "COMMAND",
            Mode::Form => "FORM",
            Mode::Install => "INSTALL",
            Mode::InstallProgress => "CLONE",
            Mode::Edit => "EDIT",
            Mode::Source => "SOURCE",
            Mode::Keymap => "KEYS",
            Mode::Confirm => "CONFIRM",
            Mode::Help => "HELP",
            Mode::Lint => "LINT",
            Mode::History => "HISTORY",
            Mode::Import => "IMPORT",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TextInput {
    pub value: String,
    pub cursor: usize,
}

impl TextInput {
    pub fn set(&mut self, value: &str) {
        self.value = value.to_string();
        self.cursor = self.value.chars().count();
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
    }

    fn len(&self) -> usize {
        self.value.chars().count()
    }

    fn insert(&mut self, ch: char) {
        let byte = char_to_byte(&self.value, self.cursor);
        self.value.insert(byte, ch);
        self.cursor += 1;
    }

    fn insert_str(&mut self, text: &str) {
        for ch in text.chars() {
            self.insert(ch);
        }
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = char_to_byte(&self.value, self.cursor);
        let start = char_to_byte(&self.value, self.cursor - 1);
        self.value.replace_range(start..end, "");
        self.cursor -= 1;
    }

    fn delete(&mut self) {
        if self.cursor >= self.len() {
            return;
        }
        let start = char_to_byte(&self.value, self.cursor);
        let end = char_to_byte(&self.value, self.cursor + 1);
        self.value.replace_range(start..end, "");
    }

    fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.len());
    }

    fn home(&mut self) {
        self.cursor = 0;
    }

    fn end(&mut self) {
        self.cursor = self.len();
    }
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

/// Apply editing keys to a text input. Returns whether the value changed.
fn edit_input(input: &mut TextInput, key: &KeyEvent) -> bool {
    let before = input.value.clone();
    match key.code {
        KeyCode::Backspace => input.backspace(),
        KeyCode::Delete => input.delete(),
        KeyCode::Left => input.left(),
        KeyCode::Right => input.right(),
        KeyCode::Home => input.home(),
        KeyCode::End => input.end(),
        KeyCode::Char(ch)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT)
                && !ch.is_control() =>
        {
            input.insert(ch);
        }
        _ => {}
    }
    input.value != before
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FormField {
    Kind,
    Name,
    Description,
    Source,
    Submit,
}

impl FormField {
    fn next(self) -> Self {
        match self {
            FormField::Kind => FormField::Name,
            FormField::Name => FormField::Description,
            FormField::Description => FormField::Source,
            FormField::Source => FormField::Submit,
            FormField::Submit => FormField::Kind,
        }
    }

    fn prev(self) -> Self {
        match self {
            FormField::Kind => FormField::Submit,
            FormField::Name => FormField::Kind,
            FormField::Description => FormField::Name,
            FormField::Source => FormField::Description,
            FormField::Submit => FormField::Source,
        }
    }

    fn is_choice(self) -> bool {
        matches!(self, FormField::Kind | FormField::Source)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SourcePicker {
    pub options: Vec<usize>,
    pub pos: Option<usize>,
}

impl SourcePicker {
    fn rebuild(&mut self, cfg: &Config, kind: Kind, preferred: Option<&str>) {
        self.options = cfg
            .sources
            .iter()
            .enumerate()
            .filter(|(_, source)| source.kind == kind)
            .map(|(index, _)| index)
            .collect();
        let preferred_pos = preferred.and_then(|path| {
            self.options
                .iter()
                .position(|&index| cfg.sources[index].path == path)
        });
        self.pos = preferred_pos.or(if self.options.len() == 1 {
            Some(0)
        } else {
            None
        });
    }

    fn source<'a>(&self, cfg: &'a Config) -> Option<&'a Source> {
        self.pos
            .and_then(|pos| self.options.get(pos))
            .map(|&index| &cfg.sources[index])
    }

    fn cycle(&mut self, delta: i32) {
        let len = self.options.len();
        if len == 0 {
            self.pos = None;
            return;
        }
        self.pos = Some(match (self.pos, delta < 0) {
            (None, true) => len - 1,
            (None, false) => 0,
            (Some(pos), true) => (pos + len - 1) % len,
            (Some(pos), false) => (pos + 1) % len,
        });
    }
}

#[derive(Clone, Debug)]
pub struct Form {
    pub kind: Kind,
    pub name: TextInput,
    pub description: TextInput,
    pub picker: SourcePicker,
    pub focus: FormField,
    pub error: Option<String>,
}

impl Form {
    pub fn new(cfg: &Config, kind: Kind) -> Self {
        let mut form = Form {
            kind,
            name: TextInput::default(),
            description: TextInput::default(),
            picker: SourcePicker::default(),
            focus: FormField::Name,
            error: None,
        };
        form.rebuild_sources(cfg, None);
        form
    }

    fn rebuild_sources(&mut self, cfg: &Config, preferred: Option<&str>) {
        self.picker.rebuild(cfg, self.kind, preferred);
    }

    pub fn source<'a>(&self, cfg: &'a Config) -> Option<&'a Source> {
        self.picker.source(cfg)
    }

    fn cycle(&mut self, cfg: &Config, delta: i32) {
        match self.focus {
            FormField::Kind => {
                let preferred = self.source(cfg).map(|source| source.path.clone());
                let next = (self.kind.index() as i32 + delta).rem_euclid(Kind::ALL.len() as i32);
                self.kind = Kind::ALL[next as usize];
                self.rebuild_sources(cfg, preferred.as_deref());
            }
            FormField::Source => self.picker.cycle(delta),
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InstallField {
    Url,
    Kind,
    Source,
    Name,
    Submit,
}

impl InstallField {
    fn next(self) -> Self {
        match self {
            InstallField::Url => InstallField::Kind,
            InstallField::Kind => InstallField::Source,
            InstallField::Source => InstallField::Name,
            InstallField::Name => InstallField::Submit,
            InstallField::Submit => InstallField::Url,
        }
    }

    fn prev(self) -> Self {
        match self {
            InstallField::Url => InstallField::Submit,
            InstallField::Kind => InstallField::Url,
            InstallField::Source => InstallField::Kind,
            InstallField::Name => InstallField::Source,
            InstallField::Submit => InstallField::Name,
        }
    }

    fn is_choice(self) -> bool {
        matches!(self, InstallField::Kind | InstallField::Source)
    }
}

#[derive(Clone, Debug)]
pub struct InstallForm {
    pub url: TextInput,
    pub kind: Kind,
    pub picker: SourcePicker,
    pub name: TextInput,
    pub focus: InstallField,
    pub error: Option<String>,
}

impl InstallForm {
    pub fn new(cfg: &Config, kind: Kind) -> Self {
        let mut form = InstallForm {
            url: TextInput::default(),
            kind,
            picker: SourcePicker::default(),
            name: TextInput::default(),
            focus: InstallField::Url,
            error: None,
        };
        form.rebuild_sources(cfg, None);
        form
    }

    fn rebuild_sources(&mut self, cfg: &Config, preferred: Option<&str>) {
        self.picker.rebuild(cfg, self.kind, preferred);
    }

    pub fn source<'a>(&self, cfg: &'a Config) -> Option<&'a Source> {
        self.picker.source(cfg)
    }

    fn cycle(&mut self, cfg: &Config, delta: i32) {
        match self.focus {
            InstallField::Kind => {
                let preferred = self.source(cfg).map(|source| source.path.clone());
                let next = (self.kind.index() as i32 + delta).rem_euclid(Kind::ALL.len() as i32);
                self.kind = Kind::ALL[next as usize];
                self.rebuild_sources(cfg, preferred.as_deref());
            }
            InstallField::Source => self.picker.cycle(delta),
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SourceField {
    Path,
    Kind,
    Submit,
}

impl SourceField {
    fn next(self) -> Self {
        match self {
            SourceField::Path => SourceField::Kind,
            SourceField::Kind => SourceField::Submit,
            SourceField::Submit => SourceField::Path,
        }
    }

    fn prev(self) -> Self {
        match self {
            SourceField::Path => SourceField::Submit,
            SourceField::Kind => SourceField::Path,
            SourceField::Submit => SourceField::Kind,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SourceForm {
    pub path: TextInput,
    pub kind: Kind,
    pub focus: SourceField,
    pub error: Option<String>,
}

impl SourceForm {
    pub fn new(kind: Kind) -> Self {
        SourceForm {
            path: TextInput::default(),
            kind,
            focus: SourceField::Path,
            error: None,
        }
    }

    fn cycle_kind(&mut self, delta: i32) {
        let next = (self.kind.index() as i32 + delta).rem_euclid(Kind::ALL.len() as i32);
        self.kind = Kind::ALL[next as usize];
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImportField {
    Path,
    Kind,
    Source,
    Conflict,
    Submit,
}

impl ImportField {
    fn next(self) -> Self {
        match self {
            ImportField::Path => ImportField::Kind,
            ImportField::Kind => ImportField::Source,
            ImportField::Source => ImportField::Conflict,
            ImportField::Conflict => ImportField::Submit,
            ImportField::Submit => ImportField::Path,
        }
    }

    fn prev(self) -> Self {
        match self {
            ImportField::Path => ImportField::Submit,
            ImportField::Kind => ImportField::Path,
            ImportField::Source => ImportField::Kind,
            ImportField::Conflict => ImportField::Source,
            ImportField::Submit => ImportField::Conflict,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImportForm {
    pub path: TextInput,
    pub kind: Kind,
    pub picker: SourcePicker,
    pub conflict: transfer::Conflict,
    pub focus: ImportField,
    pub error: Option<String>,
}

impl ImportForm {
    pub fn new(cfg: &Config, kind: Kind) -> Self {
        let mut form = ImportForm {
            path: TextInput::default(),
            kind,
            picker: SourcePicker::default(),
            conflict: transfer::Conflict::Skip,
            focus: ImportField::Path,
            error: None,
        };
        form.picker.rebuild(cfg, kind, None);
        form
    }

    pub fn source<'a>(&self, cfg: &'a Config) -> Option<&'a Source> {
        self.picker.source(cfg)
    }

    fn cycle(&mut self, cfg: &Config, delta: i32) {
        match self.focus {
            ImportField::Kind => {
                let preferred = self.source(cfg).map(|source| source.path.clone());
                let next = (self.kind.index() as i32 + delta).rem_euclid(Kind::ALL.len() as i32);
                self.kind = Kind::ALL[next as usize];
                self.picker.rebuild(cfg, self.kind, preferred.as_deref());
            }
            ImportField::Source => self.picker.cycle(delta),
            ImportField::Conflict => {
                self.conflict = match (self.conflict, delta < 0) {
                    (transfer::Conflict::Skip, true) => transfer::Conflict::Rename,
                    (transfer::Conflict::Skip, false) => transfer::Conflict::Overwrite,
                    (transfer::Conflict::Overwrite, true) => transfer::Conflict::Skip,
                    (transfer::Conflict::Overwrite, false) => transfer::Conflict::Rename,
                    (transfer::Conflict::Rename, true) => transfer::Conflict::Overwrite,
                    (transfer::Conflict::Rename, false) => transfer::Conflict::Skip,
                };
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug)]
pub struct LintState {
    pub label: String,
    pub diagnostics: Vec<lint::Diagnostic>,
    pub scroll: u16,
}

#[derive(Clone, Debug)]
pub struct HistoryState {
    pub label: String,
    pub path: PathBuf,
    pub bundle: bool,
    pub entries: Vec<history::Snapshot>,
    pub selected: usize,
    pub confirm_restore: bool,
}

#[derive(Clone, Debug, Default)]
pub struct KeymapEditor {
    pub selected: usize,
    pub capturing: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SourceRow {
    pub index: usize,
    pub kind: Kind,
    pub path: String,
    pub resolved: PathBuf,
    pub exists: bool,
    pub assets: usize,
    pub label: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Confirm {
    pub path: PathBuf,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub text: String,
    pub level: Level,
    pub at: Instant,
}

#[derive(Clone, Debug)]
pub enum Effect {
    EditAsset { path: PathBuf, line: usize },
    EditConfig,
    Reveal(PathBuf),
    Install(install::Request),
}

pub struct App {
    pub cfg: Config,
    pub config_path: PathBuf,
    pub assets: Vec<Asset>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    pub view: View,
    pub focus: Focus,
    pub source_selected: usize,
    pub query: String,
    pub kind_filter: Option<Kind>,
    pub content_search: bool,
    pub sort: SortMode,
    pub mode: Mode,
    pub input: TextInput,
    pub form: Option<Form>,
    pub install: Option<InstallForm>,
    last_install: Option<InstallForm>,
    pub install_job: Option<InstallJob>,
    pub background: Option<BackgroundJob>,
    pub saving: bool,
    pub source_form: Option<SourceForm>,
    pub import_form: Option<ImportForm>,
    pub lint_view: Option<LintState>,
    pub current_lint: Option<lint::Report>,
    pub history_view: Option<HistoryState>,
    pub keymap_editor: Option<KeymapEditor>,
    pub editor: Option<DocumentEditor>,
    pub discard_prompt: bool,
    pub confirm: Option<Confirm>,
    pub help_scroll: u16,
    pub preview_scroll: u16,
    pub preview_max_scroll: u16,
    pub show_preview: bool,
    pub theme_preset_override: Option<String>,
    pub keys: Keymap,
    pub pending: Vec<Chord>,
    pending_at: Instant,
    pub status: Option<Status>,
    pub warnings: Vec<String>,
    static_warnings: Vec<String>,
    pub effects: Vec<Effect>,
    pub copy: Option<String>,
    pub quit: bool,
    pub list_height: u16,
    pub list_top: usize,
    pub source_top: usize,
    pub active_sources: usize,
    pub counts: [usize; 5],
    fingerprints: BTreeMap<asset::Fingerprint, usize>,
    pub data_dir: PathBuf,
    search_backup: String,
    matcher: SkimMatcherV2,
}

impl App {
    pub fn new(
        cfg: Config,
        config_path: PathBuf,
        mut warnings: Vec<String>,
        query: String,
    ) -> Self {
        let (keys, key_warnings) = Keymap::from_map(&cfg.keys);
        warnings.extend(key_warnings);
        let static_warnings = warnings.clone();
        let show_preview = cfg.layout.show_preview;
        let content_search = cfg.search.content;
        let data_dir = config::data_dir();
        let mut app = App {
            cfg,
            config_path,
            assets: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            view: View::Assets,
            focus: Focus::List,
            source_selected: 0,
            query: String::new(),
            kind_filter: None,
            content_search,
            sort: SortMode::Kind,
            mode: Mode::Normal,
            input: TextInput::default(),
            form: None,
            install: None,
            last_install: None,
            install_job: None,
            background: None,
            saving: false,
            source_form: None,
            import_form: None,
            lint_view: None,
            current_lint: None,
            history_view: None,
            keymap_editor: None,
            editor: None,
            discard_prompt: false,
            confirm: None,
            help_scroll: 0,
            preview_scroll: 0,
            preview_max_scroll: 0,
            show_preview,
            theme_preset_override: None,
            keys,
            pending: Vec::new(),
            pending_at: Instant::now(),
            status: None,
            warnings,
            static_warnings,
            effects: Vec::new(),
            copy: None,
            quit: false,
            list_height: 10,
            list_top: 0,
            source_top: 0,
            active_sources: 0,
            counts: [0; 5],
            fingerprints: BTreeMap::new(),
            data_dir,
            search_backup: String::new(),
            matcher: SkimMatcherV2::default().ignore_case(),
        };
        app.reload(false);
        app.query = query;
        app.recompute();
        if !app.warnings.is_empty() {
            app.set_status(
                format!(
                    "{} configuration/scan warning(s) — press ? for details",
                    app.warnings.len()
                ),
                Level::Warning,
            );
        }
        app
    }

    pub fn theme(&self) -> config::ResolvedTheme {
        let mut spec = self.cfg.theme.clone();
        if let Some(preset) = &self.theme_preset_override {
            spec.preset = preset.clone();
        }
        config::ResolvedTheme::from_spec(&spec)
    }

    pub fn current(&self) -> Option<&Asset> {
        self.filtered
            .get(self.selected)
            .and_then(|&index| self.assets.get(index))
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.current().map(|asset| asset.path.clone())
    }

    pub fn duplicate_paths(&self) -> Vec<PathBuf> {
        let Some(current) = self.current() else {
            return Vec::new();
        };
        self.assets
            .iter()
            .filter(|asset| {
                asset.fingerprint == current.fingerprint && !paths_equal(&asset.path, &current.path)
            })
            .map(|asset| asset.path.clone())
            .collect()
    }

    pub fn duplicate_count(&self, asset: &Asset) -> usize {
        self.fingerprints
            .get(&asset.fingerprint)
            .copied()
            .unwrap_or(1)
            .saturating_sub(1)
    }

    pub fn set_status(&mut self, text: impl Into<String>, level: Level) {
        self.status = Some(Status {
            text: text.into(),
            level,
            at: Instant::now(),
        });
    }

    fn reload(&mut self, remember_selection: bool) {
        let previous = if remember_selection {
            self.current_path()
        } else {
            None
        };
        let report = asset::scan(&self.cfg.sources, &self.cfg.behavior);
        self.assets = report.assets;
        self.fingerprints.clear();
        self.counts = [0; 5];
        for asset in &self.assets {
            *self.fingerprints.entry(asset.fingerprint).or_default() += 1;
            self.counts[asset.kind.index()] += 1;
        }
        self.active_sources = report.active_sources;
        self.warnings = self.static_warnings.clone();
        self.warnings.extend(report.warnings);
        self.recompute();
        if let Some(path) = previous {
            self.select_path(&path);
        }
    }

    fn recompute(&mut self) {
        let previous = self.current_path();
        self.filtered = search::select(
            &self.assets,
            self.kind_filter,
            &self.query,
            self.sort,
            self.content_search,
            &self.matcher,
        );
        if self.filtered.len() <= self.selected {
            self.selected = self.filtered.len().saturating_sub(1);
        }
        if self.current_path() != previous {
            self.preview_scroll = 0;
        }
        self.clamp_source_selection();
        self.ensure_visible();
        self.refresh_lint();
    }

    fn refresh_lint(&mut self) {
        let report = self
            .current()
            .map(|asset| lint::lint(asset, &self.cfg.lint));
        self.current_lint = report;
    }

    fn open_lint(&mut self) {
        let Some(asset) = self.current() else {
            self.set_status("No asset selected", Level::Warning);
            return;
        };
        let label = format!("{} {}", asset.kind.as_str(), asset.name);
        let report = lint::lint(asset, &self.cfg.lint);
        if report.diagnostics.is_empty() {
            self.set_status(format!("No lint issues in {label}"), Level::Success);
            return;
        }
        self.lint_view = Some(LintState {
            label,
            diagnostics: report.diagnostics,
            scroll: 0,
        });
        self.mode = Mode::Lint;
    }

    fn open_history(&mut self) {
        let Some(asset) = self.current() else {
            self.set_status("No asset selected", Level::Warning);
            return;
        };
        let path = asset.path.clone();
        let bundle = asset.is_bundle();
        let label = format!("{} {}", asset.kind.as_str(), asset.name);
        match history::list(&self.data_dir.join("history"), &path, bundle) {
            Ok(entries) if entries.is_empty() => {
                self.set_status(format!("No history for {label}"), Level::Warning);
            }
            Ok(entries) => {
                self.history_view = Some(HistoryState {
                    label,
                    path,
                    bundle,
                    entries,
                    selected: 0,
                    confirm_restore: false,
                });
                self.mode = Mode::History;
            }
            Err(error) => self.set_status(format!("History failed: {error:#}"), Level::Error),
        }
    }

    fn export_current(&mut self) {
        if self.busy() {
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        let Some(asset) = self.current() else {
            self.set_status("No asset selected", Level::Warning);
            return;
        };
        let asset = asset.clone();
        let destination = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let trash = self.data_dir.clone();
        let display_name = asset.name.clone();
        let send_name = display_name.clone();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result =
                transfer::export_asset(&asset, &destination, transfer::Format::Zip, false, &trash)
                    .map_err(|error| format!("{error:#}"));
            let _ = sender.send(BackgroundResult::Export {
                name: send_name,
                result,
            });
        });
        self.background = Some(BackgroundJob {
            receiver,
            label: "exporting".into(),
            started: Instant::now(),
        });
        self.set_status(format!("Exporting {display_name}"), Level::Info);
    }

    fn on_lint(&mut self, key: KeyEvent) {
        let Some(view) = self.lint_view.as_mut() else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                self.lint_view = None;
                self.mode = Mode::Normal;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                view.scroll = view.scroll.saturating_add(1);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                view.scroll = view.scroll.saturating_sub(1);
            }
            KeyCode::Char('g') => view.scroll = 0,
            KeyCode::Char('G') => view.scroll = u16::MAX,
            _ => {}
        }
    }

    fn on_history(&mut self, key: KeyEvent) {
        let Some(view) = self.history_view.as_mut() else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.history_view = None;
                self.mode = Mode::Normal;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                view.selected = (view.selected + 1).min(view.entries.len().saturating_sub(1));
                view.confirm_restore = false;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                view.selected = view.selected.saturating_sub(1);
                view.confirm_restore = false;
            }
            KeyCode::Char('r') => view.confirm_restore = true,
            KeyCode::Char('n') => view.confirm_restore = false,
            KeyCode::Char('y') if view.confirm_restore => {
                if self.busy() {
                    self.set_status("Another operation is still running", Level::Warning);
                    return;
                }
                let Some(view) = self.history_view.take() else {
                    return;
                };
                let Some(entry) = view.entries.get(view.selected) else {
                    return;
                };
                let version = entry.version;
                let history_root = self.data_dir.join("history");
                let history_cfg = self.cfg.history.clone();
                let trash = self.data_dir.clone();
                let path = view.path.clone();
                let bundle = view.bundle;
                let label = view.label.clone();
                let worker_label = label.clone();
                let (sender, receiver) = mpsc::channel();
                thread::spawn(move || {
                    let result = history::restore(
                        &history_root,
                        &path,
                        bundle,
                        version,
                        &history_cfg,
                        &trash,
                    )
                    .map_err(|error| format!("{error:#}"));
                    let _ = sender.send(BackgroundResult::Restore {
                        label: worker_label,
                        result,
                    });
                });
                self.mode = Mode::Normal;
                self.background = Some(BackgroundJob {
                    receiver,
                    label: "restoring".into(),
                    started: Instant::now(),
                });
                self.set_status(format!("Restoring {label} to v{version}"), Level::Info);
            }
            _ => {}
        }
    }

    pub fn source_rows(&self) -> Vec<SourceRow> {
        let terms: Vec<String> = self
            .query
            .split_whitespace()
            .map(|term| term.to_lowercase())
            .collect();
        let mut rows = Vec::new();
        for (index, source) in self.cfg.sources.iter().enumerate() {
            let display = source.display();
            let resolved = source.resolved();
            let haystack = format!(
                "{} {} {} {}",
                display,
                source.kind.as_str(),
                source.path,
                resolved.display()
            )
            .to_lowercase();
            if !terms.iter().all(|term| haystack.contains(term)) {
                continue;
            }
            rows.push(SourceRow {
                index,
                kind: source.kind,
                path: source.path.clone(),
                resolved,
                exists: source.resolved().is_dir(),
                assets: self
                    .assets
                    .iter()
                    .filter(|asset| asset.source == source.path)
                    .count(),
                label: source.label.clone(),
            });
        }
        rows
    }

    fn clamp_source_selection(&mut self) {
        let len = self.source_rows().len();
        if len == 0 {
            self.source_selected = 0;
            self.source_top = 0;
        } else if self.source_selected >= len {
            self.source_selected = len - 1;
        }
    }

    pub fn source_count(&self) -> usize {
        self.source_rows().len()
    }

    pub fn selected_source(&self) -> Option<SourceRow> {
        self.source_rows().get(self.source_selected).cloned()
    }

    /// Keep the selected row inside the visible viewport.
    pub fn ensure_visible(&mut self) {
        if self.view == View::Sources {
            let len = self.source_rows().len();
            if len == 0 {
                self.source_top = 0;
                return;
            }
            let height = self.list_height.max(1) as usize;
            if self.source_selected < self.source_top {
                self.source_top = self.source_selected;
            }
            if self.source_selected >= self.source_top + height {
                self.source_top = self.source_selected + 1 - height;
            }
            let max_top = len.saturating_sub(height);
            self.source_top = self.source_top.min(max_top).min(self.source_selected);
            return;
        }
        if self.filtered.is_empty() {
            self.list_top = 0;
            return;
        }
        let height = self.list_height.max(1) as usize;
        if self.selected < self.list_top {
            self.list_top = self.selected;
        }
        if self.selected >= self.list_top + height {
            self.list_top = self.selected + 1 - height;
        }
        let max_top = self.filtered.len().saturating_sub(height);
        self.list_top = self.list_top.min(max_top).min(self.selected);
    }

    fn select_path(&mut self, path: &Path) {
        if let Some(position) = self
            .filtered
            .iter()
            .position(|&index| paths_equal(&self.assets[index].path, path))
        {
            self.selected = position;
            self.preview_scroll = 0;
            self.ensure_visible();
            self.refresh_lint();
        }
    }

    fn move_selection(&mut self, delta: i32, wrap: bool) {
        if self.view == View::Sources {
            let len = self.source_rows().len();
            if len == 0 {
                self.source_selected = 0;
                return;
            }
            let current = self.source_selected.min(len - 1) as i32;
            let mut next = current + delta;
            next = if wrap {
                next.rem_euclid(len as i32)
            } else {
                next.clamp(0, len as i32 - 1)
            };
            if next as usize != self.source_selected {
                self.source_selected = next as usize;
                self.preview_scroll = 0;
                self.ensure_visible();
            }
            return;
        }
        let len = self.filtered.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(len - 1) as i32;
        let mut next = current + delta;
        next = if wrap {
            next.rem_euclid(len as i32)
        } else {
            next.clamp(0, len as i32 - 1)
        };
        if next as usize != self.selected {
            self.selected = next as usize;
            self.preview_scroll = 0;
            self.ensure_visible();
            self.refresh_lint();
        }
    }

    fn half_page(&mut self, delta: i32) {
        let step = (self.list_height / 2).max(1) as i32;
        self.move_selection(delta * step, false);
    }

    fn page(&mut self, delta: i32) {
        let step = self.list_height.saturating_sub(1).max(1) as i32;
        self.move_selection(delta * step, false);
    }

    fn set_content_search(&mut self, enabled: bool) {
        self.content_search = enabled;
        self.recompute();
        self.set_status(
            format!("Content search {}", if enabled { "on" } else { "off" }),
            Level::Info,
        );
    }

    fn set_kind_filter(&mut self, kind: Option<Kind>) {
        self.view = View::Assets;
        self.kind_filter = kind;
        self.selected = 0;
        self.list_top = 0;
        self.recompute();
    }

    fn open_form(&mut self, kind: Kind) {
        self.form = Some(Form::new(&self.cfg, kind));
        self.mode = Mode::Form;
        self.input.clear();
    }

    fn open_install_form(&mut self, kind: Kind) {
        self.install = Some(InstallForm::new(&self.cfg, kind));
        self.mode = Mode::Install;
    }

    fn open_source_form(&mut self, kind: Kind) {
        self.source_form = Some(SourceForm::new(kind));
        self.mode = Mode::Source;
    }

    fn reveal_path(&mut self, path: &Path) {
        self.select_path(path);
        let visible = self
            .current()
            .map(|asset| paths_equal(&asset.path, path))
            .unwrap_or(false);
        if !visible {
            self.query.clear();
            self.kind_filter = None;
            self.recompute();
            self.select_path(path);
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c'))
            && self.mode != Mode::Edit
        {
            if self.mode == Mode::InstallProgress {
                self.cancel_install();
            } else {
                self.quit = true;
            }
            return;
        }
        match self.mode {
            Mode::Normal => self.on_normal(key),
            Mode::Search => self.on_search(key),
            Mode::Command => self.on_command(key),
            Mode::Form => self.on_form(key),
            Mode::Install => self.on_install(key),
            Mode::InstallProgress => self.on_install_progress(key),
            Mode::Edit => self.on_edit(key),
            Mode::Source => self.on_source(key),
            Mode::Keymap => self.on_keymap(key),
            Mode::Confirm => self.on_confirm(key),
            Mode::Help => self.on_help(key),
            Mode::Lint => self.on_lint(key),
            Mode::History => self.on_history(key),
            Mode::Import => self.on_import(key),
        }
    }

    pub fn on_paste(&mut self, text: &str) {
        let clean: String = text.chars().filter(|ch| !ch.is_control()).collect();
        match self.mode {
            Mode::Search => {
                self.input.insert_str(&clean);
                self.query = self.input.value.clone();
                self.recompute();
            }
            Mode::Command => self.input.insert_str(&clean),
            Mode::Form => {
                let Some(mut form) = self.form.take() else {
                    return;
                };
                match form.focus {
                    FormField::Name => form.name.insert_str(&clean),
                    FormField::Description => form.description.insert_str(&clean),
                    _ => {}
                }
                self.form = Some(form);
            }
            Mode::Install => {
                let Some(mut form) = self.install.take() else {
                    return;
                };
                match form.focus {
                    InstallField::Url => form.url.insert_str(&clean),
                    InstallField::Name => form.name.insert_str(&clean),
                    _ => {}
                }
                self.install = Some(form);
            }
            Mode::Edit => {
                if !self.saving
                    && let Some(editor) = self.editor.as_mut()
                    && editor.textarea.insert_str(&clean)
                {
                    editor.dirty = true;
                }
            }
            Mode::Source => {
                if let Some(form) = self.source_form.as_mut()
                    && form.focus == SourceField::Path
                {
                    form.path.insert_str(&clean);
                }
            }
            Mode::Import => {
                if let Some(form) = self.import_form.as_mut()
                    && form.focus == ImportField::Path
                {
                    form.path.insert_str(&clean);
                }
            }
            _ => {}
        }
    }

    fn on_normal(&mut self, key: KeyEvent) {
        // Terminal.app sends Ctrl-H as Backspace (0x08), so treat Backspace
        // like "focus search" while the list/preview has focus. Ctrl-Left and
        // Ctrl-Right are reliable fallbacks in terminals that reserve Ctrl-H/L.
        if key.code == KeyCode::Backspace {
            self.pending.clear();
            self.open_search();
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Left => {
                    self.pending.clear();
                    self.open_search();
                    return;
                }
                KeyCode::Right => {
                    self.pending.clear();
                    self.focus_preview();
                    return;
                }
                _ => {}
            }
        }
        if key.code == KeyCode::Esc {
            self.pending.clear();
            if !self.query.is_empty() {
                self.query.clear();
                self.recompute();
            }
            return;
        }
        // Standard terminal navigation stays available alongside the vim
        // bindings, independent of how the keymap is configured.
        let arrow_action = match key.code {
            KeyCode::Up => Some(Action::Up),
            KeyCode::Down => Some(Action::Down),
            KeyCode::Home => Some(Action::Top),
            KeyCode::End => Some(Action::Bottom),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            _ => None,
        };
        if let Some(action) = arrow_action {
            self.pending.clear();
            self.run_action(action);
            return;
        }
        let Some(chord) = Chord::from_event(key) else {
            return;
        };
        if !self.pending.is_empty() && self.pending_at.elapsed() > Duration::from_secs(1) {
            self.pending.clear();
        }
        self.pending.push(chord);
        self.pending_at = Instant::now();
        match self.keys.resolve(&self.pending) {
            Resolution::Matched(action) => {
                self.pending.clear();
                self.run_action(action);
            }
            Resolution::Prefix => {
                if self.pending.len() > 3 {
                    self.pending.clear();
                }
            }
            Resolution::Unmatched => self.pending.clear(),
        }
    }

    fn on_search(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('l') | KeyCode::Char('L') | KeyCode::Right => {
                    self.focus_preview();
                    return;
                }
                KeyCode::Char('h') | KeyCode::Char('H') | KeyCode::Left => {
                    self.focus = Focus::Search;
                    return;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Esc => {
                self.query = self.search_backup.clone();
                self.input.set(&self.query);
                self.recompute();
                self.mode = Mode::Normal;
                self.focus = Focus::List;
            }
            KeyCode::Enter => {
                self.query = self.input.value.clone();
                self.recompute();
                self.mode = Mode::Normal;
                self.focus = Focus::List;
            }
            KeyCode::Up => self.move_selection(-1, false),
            KeyCode::Down => self.move_selection(1, false),
            _ => {
                if edit_input(&mut self.input, &key) {
                    self.query = self.input.value.clone();
                    self.recompute();
                }
            }
        }
    }

    fn on_command(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.input.clear();
            }
            KeyCode::Enter => {
                let line = self.input.value.clone();
                self.input.clear();
                self.mode = Mode::Normal;
                self.run_command(&line);
            }
            _ => {
                edit_input(&mut self.input, &key);
            }
        }
    }

    fn on_confirm(&mut self, key: KeyEvent) {
        let action = match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => true,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => false,
            _ => return,
        };
        let Some(confirm) = self.confirm.take() else {
            self.mode = Mode::Normal;
            return;
        };
        self.mode = Mode::Normal;
        if action {
            self.perform_delete(&confirm.path, &confirm.label);
        }
    }

    fn on_help(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => {
                self.mode = Mode::Normal;
                self.help_scroll = 0;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.help_scroll = self.help_scroll.saturating_add(1);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.help_scroll = self.help_scroll.saturating_sub(1);
            }
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.help_scroll = self.help_scroll.saturating_add(5);
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.help_scroll = self.help_scroll.saturating_sub(5);
            }
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.help_scroll = self.help_scroll.saturating_add(10);
            }
            KeyCode::PageUp => {
                self.help_scroll = self.help_scroll.saturating_sub(10);
            }
            KeyCode::Char('g') | KeyCode::Home => self.help_scroll = 0,
            KeyCode::Char('G') | KeyCode::End => self.help_scroll = u16::MAX,
            _ => {}
        }
    }

    fn open_search(&mut self) {
        self.mode = Mode::Search;
        self.focus = Focus::Search;
        self.search_backup = self.query.clone();
        self.input.set(&self.query);
        self.pending.clear();
    }

    fn focus_preview(&mut self) {
        if !self.show_preview {
            self.show_preview = true;
        }
        self.mode = Mode::Normal;
        self.focus = Focus::Preview;
        self.pending.clear();
    }

    fn preview_navigate(&mut self, action: Action) -> bool {
        let page = self.list_height.max(1);
        let next = match action {
            Action::Down | Action::PreviewDown => self
                .preview_scroll
                .saturating_add(1)
                .min(self.preview_max_scroll),
            Action::Up | Action::PreviewUp => self.preview_scroll.saturating_sub(1),
            Action::Top => 0,
            Action::Bottom => self.preview_max_scroll,
            Action::HalfPageDown => self
                .preview_scroll
                .saturating_add(page / 2)
                .min(self.preview_max_scroll),
            Action::HalfPageUp => self.preview_scroll.saturating_sub(page / 2),
            Action::PageDown => self
                .preview_scroll
                .saturating_add(page)
                .min(self.preview_max_scroll),
            Action::PageUp => self.preview_scroll.saturating_sub(page),
            _ => return false,
        };
        self.preview_scroll = next;
        true
    }

    fn perform_delete(&mut self, path: &Path, label: &str) {
        let asset = self
            .assets
            .iter()
            .find(|asset| paths_equal(&asset.path, path));
        let bundle = asset.map(Asset::is_bundle).unwrap_or(false);
        let target = asset
            .map(Asset::removal_target)
            .unwrap_or_else(|| path.to_path_buf());
        let _ = history::snapshot_before_write(
            &self.data_dir.join("history"),
            path,
            bundle,
            "delete",
            &self.cfg.history,
        );
        let result = if self.cfg.behavior.trash {
            asset::trash_path(&target, &self.data_dir).map(Some)
        } else if target.is_dir() {
            fs::remove_dir_all(&target)
                .map(|()| None)
                .map_err(|error| error.to_string())
        } else {
            fs::remove_file(&target)
                .map(|()| None)
                .map_err(|error| error.to_string())
        };
        match result {
            Ok(trashed) => {
                let previous = self.selected;
                self.reload(false);
                self.selected = previous.min(self.filtered.len().saturating_sub(1));
                self.preview_scroll = 0;
                let suffix = trashed
                    .map(|target| format!(" (trash: {})", target.display()))
                    .unwrap_or_default();
                self.set_status(format!("Deleted {label}{suffix}"), Level::Success);
            }
            Err(error) => self.set_status(format!("Delete failed: {error}"), Level::Error),
        }
    }

    pub fn after_edit(&mut self, config_edited: bool) {
        if config_edited {
            match config::load(&self.config_path) {
                Ok((cfg, warnings)) => {
                    let (keys, key_warnings) = Keymap::from_map(&cfg.keys);
                    self.cfg = cfg;
                    self.keys = keys;
                    self.theme_preset_override = None;
                    self.show_preview = self.cfg.layout.show_preview;
                    self.content_search = self.cfg.search.content;
                    self.static_warnings = warnings;
                    self.static_warnings.extend(key_warnings);
                    self.reload(false);
                    self.set_status("Configuration reloaded", Level::Success);
                }
                Err(error) => {
                    self.set_status(format!("Configuration error: {error:#}"), Level::Error);
                }
            }
        } else {
            self.reload(true);
            self.set_status("Reloaded", Level::Success);
        }
    }

    pub fn take_effect(&mut self) -> Option<Effect> {
        if self.effects.is_empty() {
            None
        } else {
            Some(self.effects.remove(0))
        }
    }

    pub fn take_copy(&mut self) -> Option<String> {
        self.copy.take()
    }
}

#[cfg(test)]
mod tests;
