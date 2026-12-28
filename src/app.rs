//! Application state, modal editors, and the event-to-action layer.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use fuzzy_matcher::skim::SkimMatcherV2;
use ratatui_textarea::TextArea;

use crate::asset::{self, Asset, CreateError, Kind};
use crate::bundled;
use crate::config::{self, Config, Level, Source};
use crate::context;
use crate::history;
use crate::install;
use crate::keys::{Action, Chord, Key, KeySeq, Keymap, Resolution};
use crate::lint;
use crate::rename;
use crate::search::{self, SortMode};
use crate::suggest;
use crate::sync;
use crate::transfer;

const STATUS_TTL: Duration = Duration::from_secs(8);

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
    Bundled,
    Picker,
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
            Mode::Bundled => "BUNDLED",
            Mode::Picker => "PICKER",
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

fn reserved_normal_chord(chord: Chord) -> bool {
    match chord.key {
        Key::Backspace
        | Key::Left
        | Key::Right
        | Key::Up
        | Key::Down
        | Key::Home
        | Key::End
        | Key::PageUp
        | Key::PageDown
        | Key::Esc => true,
        Key::Char('c') | Key::Char('C') if chord.mods.ctrl => true,
        _ => false,
    }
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
            .filter(|(_, source)| source.kind == kind && cfg.source_visible(source))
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
    pub all_sources: bool,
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
            all_sources: false,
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
pub struct BundledState {
    pub destinations: Vec<bundled::Destination>,
    pub selected: usize,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ImportForm {
    pub path: TextInput,
    pub kind: Kind,
    pub picker: SourcePicker,
    pub all_sources: bool,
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
            all_sources: false,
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

enum InstallMessage {
    Progress(install::Progress),
    Done(Result<Vec<install::Installed>, String>),
}

pub struct InstallJob {
    receiver: Receiver<InstallMessage>,
    pub progress: install::Progress,
    pub started: Instant,
    pub spinner: usize,
    pub target: String,
}

impl InstallJob {
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

enum BackgroundResult {
    Save {
        path: PathBuf,
        note: Option<String>,
        result: Result<(), String>,
    },
    Export {
        name: String,
        result: Result<PathBuf, String>,
    },
    Import {
        result: Result<transfer::ImportReport, String>,
        destinations: usize,
    },
    Restore {
        label: String,
        result: Result<history::Snapshot, String>,
    },
}

pub struct BackgroundJob {
    receiver: Receiver<BackgroundResult>,
    pub label: String,
    pub started: Instant,
}

impl BackgroundJob {
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

#[derive(Clone, Debug)]
pub struct DocumentEditor {
    pub path: PathBuf,
    pub label: String,
    pub textarea: TextArea<'static>,
    pub dirty: bool,
    pub fingerprint: u64,
}

#[derive(Clone, Debug)]
pub struct PickerItem {
    pub label: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct PickerState {
    pub title: String,
    pub items: Vec<PickerItem>,
    pub selected: usize,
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
    pending_install_dests: Vec<PathBuf>,
    pub install_job: Option<InstallJob>,
    pub background: Option<BackgroundJob>,
    pub saving: bool,
    pub source_form: Option<SourceForm>,
    pub import_form: Option<ImportForm>,
    pub bundled: Option<BundledState>,
    pub picker: Option<PickerState>,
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
    pub lint_max_scroll: u16,
    pub history_top: usize,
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
    fingerprints: BTreeMap<u64, usize>,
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
            pending_install_dests: Vec::new(),
            install_job: None,
            background: None,
            saving: false,
            source_form: None,
            import_form: None,
            bundled: None,
            picker: None,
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
            lint_max_scroll: u16::MAX,
            history_top: 0,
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
            matcher: SkimMatcherV2::default(),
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

    pub fn tick(&mut self) {
        self.poll_install();
        self.poll_background();
        if let Some(status) = &self.status
            && status.at.elapsed() > STATUS_TTL
        {
            self.status = None;
        }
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
        if self.view != View::Assets {
            self.set_status("Switch to the assets tab to lint an asset", Level::Warning);
            return;
        }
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
        self.lint_max_scroll = u16::MAX;
        self.lint_view = Some(LintState {
            label,
            diagnostics: report.diagnostics,
            scroll: 0,
        });
        self.mode = Mode::Lint;
    }

    fn open_history(&mut self) {
        if self.view != View::Assets {
            self.set_status(
                "Switch to the assets tab to view asset history",
                Level::Warning,
            );
            return;
        }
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
                self.history_top = 0;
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
        if self.view != View::Assets {
            self.set_status(
                "Switch to the assets tab to export an asset",
                Level::Warning,
            );
            return;
        }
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
        let max_scroll = self.lint_max_scroll;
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
                view.scroll = if view.scroll == u16::MAX {
                    if max_scroll == u16::MAX {
                        u16::MAX
                    } else {
                        max_scroll
                    }
                } else {
                    let next = view.scroll.saturating_add(1);
                    if max_scroll == u16::MAX {
                        next
                    } else {
                        next.min(max_scroll)
                    }
                };
            }
            KeyCode::Up | KeyCode::Char('k') => {
                view.scroll = if view.scroll == u16::MAX {
                    if max_scroll == u16::MAX {
                        0
                    } else {
                        max_scroll.saturating_sub(1)
                    }
                } else {
                    view.scroll.saturating_sub(1)
                };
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

    fn on_import(&mut self, key: KeyEvent) {
        let Some(mut form) = self.import_form.take() else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                return;
            }
            KeyCode::Enter => {
                self.import_form = Some(form);
                self.submit_import();
                return;
            }
            KeyCode::Tab => form.focus = form.focus.next(),
            KeyCode::BackTab => form.focus = form.focus.prev(),
            KeyCode::Char('a') | KeyCode::Char('A') if form.focus == ImportField::Source => {
                form.all_sources = !form.all_sources;
            }
            KeyCode::Left | KeyCode::Up if form.focus != ImportField::Path => {
                form.cycle(&self.cfg, -1);
            }
            KeyCode::Right | KeyCode::Down if form.focus != ImportField::Path => {
                form.cycle(&self.cfg, 1);
            }
            _ => {
                if form.focus == ImportField::Path {
                    edit_input(&mut form.path, &key);
                }
            }
        }
        self.import_form = Some(form);
    }

    fn submit_import(&mut self) {
        let Some(mut form) = self.import_form.take() else {
            self.mode = Mode::Normal;
            return;
        };
        let input = form.path.value.trim().to_string();
        if input.is_empty() {
            form.error = Some("path is required".into());
            self.import_form = Some(form);
            return;
        }
        let sources: Vec<Source> = if form.all_sources {
            self.visible_sources(form.kind)
        } else {
            form.source(&self.cfg).cloned().into_iter().collect()
        };
        if sources.is_empty() {
            form.error = Some(if form.all_sources {
                format!(
                    "No visible source configured for {}s. Add a [[sources]] entry with kind = \"{}\".",
                    form.kind.plural(),
                    form.kind.as_str()
                )
            } else {
                "choose a destination".into()
            });
            self.import_form = Some(form);
            return;
        }
        if self.busy() {
            form.error = Some("another operation is still running".into());
            self.import_form = Some(form);
            return;
        }
        let kind = form.kind;
        let conflict = form.conflict;
        let destination_count = sources.len();
        let source_path = config::expand_path(&input);
        let display_path = source_path.display().to_string();
        let lint_cfg = self.cfg.lint.clone();
        let history_cfg = self.cfg.history.clone();
        let history_root = self.data_dir.join("history");
        let trash = self.data_dir.clone();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result = transfer::import_path_many(
                &source_path,
                kind,
                &sources,
                conflict,
                false,
                false,
                &lint_cfg,
                &history_cfg,
                &history_root,
                &trash,
            )
            .map_err(|error| format!("{error:#}"));
            let _ = sender.send(BackgroundResult::Import {
                result,
                destinations: destination_count,
            });
        });
        self.mode = Mode::Normal;
        self.background = Some(BackgroundJob {
            receiver,
            label: "importing".into(),
            started: Instant::now(),
        });
        if destination_count > 1 {
            self.set_status(
                format!("Importing {display_path} → {destination_count} destinations"),
                Level::Info,
            );
        } else {
            self.set_status(format!("Importing {display_path}"), Level::Info);
        }
    }

    fn source_visible(&self, source: &Source) -> bool {
        self.cfg.source_visible(source)
    }

    /// Visible configured sources for one kind, preserving config order.
    pub fn visible_sources(&self, kind: Kind) -> Vec<Source> {
        self.cfg
            .sources
            .iter()
            .filter(|source| source.kind == kind && self.source_visible(source))
            .cloned()
            .collect()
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
            if !self.source_visible(source) {
                continue;
            }
            let exists = resolved.is_dir();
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
                exists,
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

    /// Visible sources before the source search query is applied.
    pub fn source_total(&self) -> usize {
        self.cfg
            .sources
            .iter()
            .filter(|source| self.source_visible(source))
            .count()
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

    pub fn open_bundled(&mut self) {
        let destinations = bundled::skill_destinations();
        let selected = Self::bundled_selection(&destinations);
        self.bundled = Some(BundledState {
            destinations,
            selected,
            error: None,
        });
        self.mode = Mode::Bundled;
    }

    fn on_bundled(&mut self, key: KeyEvent) {
        let Some(mut state) = self.bundled.take() else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                return;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let len = state.destinations.len();
                if len > 0 {
                    state.selected = (state.selected + len - 1) % len;
                    state.error = None;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let len = state.destinations.len();
                if len > 0 {
                    state.selected = (state.selected + 1) % len;
                    state.error = None;
                }
            }
            KeyCode::Enter | KeyCode::Char('f') => {
                let Some(destination) = state.destinations.get(state.selected).cloned() else {
                    state.error = Some("No integrations available.".into());
                    self.bundled = Some(state);
                    return;
                };
                if self.busy() {
                    state.error = Some("another operation is still running".into());
                    self.bundled = Some(state);
                    self.set_status("Another operation is still running", Level::Warning);
                    return;
                }
                let force = key.code == KeyCode::Char('f');
                if !force && destination.status == bundled::BundledStatus::Current {
                    state.error = Some("Already up to date — press f to force reinstall.".into());
                    self.bundled = Some(state);
                    return;
                }
                let mut installed = Vec::new();
                for skill in bundled::SKILLS {
                    let status = bundled::destination_status(&destination.path, skill);
                    if status == bundled::BundledStatus::Current && !force {
                        continue;
                    }
                    let overwrite = force || status == bundled::BundledStatus::Outdated;
                    match bundled::install(skill, &destination.path, overwrite) {
                        Ok(path) => installed.push((skill, path)),
                        Err(error) => {
                            state.error = Some(format!("{error:#}"));
                            self.bundled = Some(state);
                            return;
                        }
                    }
                }
                if installed.is_empty() {
                    state.error = Some("Already up to date — press f to force reinstall.".into());
                    self.bundled = Some(state);
                    return;
                }
                let count = installed.len();
                let first_path = installed[0].1.clone();
                let message = if count == 1 {
                    format!(
                        "Installed bundled skill `{}` -> {}",
                        installed[0].0.name,
                        first_path.display()
                    )
                } else {
                    format!(
                        "Installed {count} bundled skills -> {}",
                        first_path.display()
                    )
                };
                self.mode = Mode::Normal;
                self.reload(false);
                self.reveal_path(&first_path);
                self.set_status(message, Level::Success);
                return;
            }
            _ => {}
        }
        self.bundled = Some(state);
    }

    fn bundled_selection(destinations: &[bundled::Destination]) -> usize {
        destinations
            .iter()
            .position(|destination| destination.status == bundled::BundledStatus::Outdated)
            .or_else(|| {
                destinations
                    .iter()
                    .position(|destination| destination.exists)
            })
            .unwrap_or(0)
    }

    fn open_picker(&mut self, title: impl Into<String>, items: Vec<PickerItem>) {
        self.picker = Some(PickerState {
            title: title.into(),
            items,
            selected: 0,
        });
        self.mode = Mode::Picker;
    }

    fn on_picker(&mut self, key: KeyEvent) {
        let Some(mut state) = self.picker.take() else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                return;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.selected = state.selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !state.items.is_empty() {
                    state.selected = (state.selected + 1).min(state.items.len() - 1);
                }
            }
            KeyCode::Enter => {
                let path = state
                    .items
                    .get(state.selected)
                    .map(|item| item.path.clone());
                self.mode = Mode::Normal;
                if let Some(path) = path {
                    self.reveal_path(&path);
                }
                return;
            }
            _ => {}
        }
        self.picker = Some(state);
    }

    fn run_suggest(&mut self, args: &str) {
        const USAGE: &str =
            ":suggest [--changed] [--language LANG] [--principle NAME] [--path PATH]... <prompt>";
        fn take_value(
            flag: &str,
            inline: Option<&str>,
            tokens: &mut std::str::SplitWhitespace<'_>,
            usage: &str,
        ) -> Result<String, String> {
            let value = match inline {
                Some(value) => {
                    if value.is_empty() {
                        return Err(format!("Missing value for `{flag}` · Usage: {usage}"));
                    }
                    value
                }
                None => tokens
                    .next()
                    .ok_or_else(|| format!("Missing value for `{flag}` · Usage: {usage}"))?,
            };
            if value.is_empty() {
                return Err(format!("Missing value for `{flag}` · Usage: {usage}"));
            }
            Ok(value.to_string())
        }
        fn parse(args: &str, usage: &str) -> Result<(context::ContextRequest, String), String> {
            let mut request = context::ContextRequest::default();
            let mut prompt_words = Vec::new();
            let mut tokens = args.split_whitespace();
            while let Some(token) = tokens.next() {
                if token == "--changed" {
                    request.changed = true;
                } else if token == "--language" || token.starts_with("--language=") {
                    let inline = token.strip_prefix("--language=");
                    request
                        .languages
                        .push(take_value("--language", inline, &mut tokens, usage)?);
                } else if token == "--principle" || token.starts_with("--principle=") {
                    let inline = token.strip_prefix("--principle=");
                    request
                        .principles
                        .push(take_value("--principle", inline, &mut tokens, usage)?);
                } else if token == "--path" || token.starts_with("--path=") {
                    let inline = token.strip_prefix("--path=");
                    request.paths.push(PathBuf::from(take_value(
                        "--path",
                        inline,
                        &mut tokens,
                        usage,
                    )?));
                } else {
                    prompt_words.push(token);
                }
            }
            let prompt = prompt_words.join(" ");
            if prompt.is_empty() {
                return Err(format!("Usage: {usage}"));
            }
            Ok((request, prompt))
        }

        let (request, prompt) = match parse(args, USAGE) {
            Ok(parsed) => parsed,
            Err(message) => {
                self.set_status(message, Level::Error);
                return;
            }
        };
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let context = context::resolve(&cwd, &request);
        let mut suggestions =
            suggest::rank_with_context(&self.assets, &prompt, Some(Kind::Skill), &context, 5);
        if suggestions.len() < 10 {
            let seen: Vec<usize> = suggestions.iter().map(|item| item.index).collect();
            for suggestion in suggest::rank_with_context(&self.assets, &prompt, None, &context, 10)
            {
                if suggestions.len() >= 10 {
                    break;
                }
                if !seen.contains(&suggestion.index) {
                    suggestions.push(suggestion);
                }
            }
        }
        if suggestions.is_empty() {
            self.set_status(format!("No matching assets for `{prompt}`"), Level::Warning);
            return;
        }
        let items: Vec<PickerItem> = suggestions
            .iter()
            .map(|suggestion| {
                let asset = &self.assets[suggestion.index];
                PickerItem {
                    label: format!(
                        "{:>5}  {:<6}  {:<24}  {}",
                        suggestion.score,
                        suggestion.confidence.as_str(),
                        asset.name,
                        asset.path.display()
                    ),
                    path: asset.path.clone(),
                }
            })
            .collect();
        self.open_picker(format!("Suggestions · {prompt}"), items);
    }

    fn run_duplicates(&mut self) {
        match sync::find_duplicates(&self.assets, None) {
            Ok(groups) => {
                let mut items = Vec::new();
                for (group_index, group) in groups.iter().enumerate() {
                    for duplicate in &group.assets {
                        items.push(PickerItem {
                            label: format!(
                                "group {} · {} · {} · {}",
                                group_index + 1,
                                duplicate.kind,
                                duplicate.name,
                                duplicate.path
                            ),
                            path: PathBuf::from(&duplicate.path),
                        });
                    }
                }
                if items.is_empty() {
                    self.set_status("No duplicate assets", Level::Warning);
                    return;
                }
                self.open_picker("Duplicate assets", items);
            }
            Err(error) => {
                self.set_status(format!("Duplicate scan failed: {error:#}"), Level::Error)
            }
        }
    }

    fn run_sync(&mut self, query: &str) {
        if self.busy() {
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        let query = query.trim();
        if query.is_empty() && self.view != View::Assets {
            self.set_status("Switch to the assets tab to sync an asset", Level::Warning);
            return;
        }
        let asset = if query.is_empty() {
            match self.current().cloned() {
                Some(asset) => asset,
                None => {
                    self.set_status("No asset selected to sync", Level::Warning);
                    return;
                }
            }
        } else {
            let expanded = config::expand_path(query);
            match self
                .assets
                .iter()
                .find(|asset| {
                    asset.name == query
                        || asset.path.display().to_string() == query
                        || asset.path == Path::new(query)
                        || paths_equal(&asset.path, &expanded)
                })
                .cloned()
            {
                Some(asset) => asset,
                None => {
                    self.set_status(format!("No asset matching `{query}`"), Level::Error);
                    return;
                }
            }
        };
        let source_root = config::expand_path(&asset.source);
        let targets: Vec<Source> = self
            .cfg
            .sources
            .iter()
            .filter(|source| {
                source.kind == asset.kind
                    && self.source_visible(source)
                    && source.path != asset.source
                    && !paths_equal(&source.resolved(), &source_root)
            })
            .cloned()
            .collect();
        if targets.is_empty() {
            self.set_status(
                format!(
                    "No other visible {} source to sync into",
                    asset.kind.as_str()
                ),
                Level::Warning,
            );
            return;
        }
        let history_root = self.data_dir.join("history");
        let result = sync::sync_asset(
            &asset,
            &targets,
            transfer::Conflict::Skip,
            false,
            &self.cfg.lint,
            &self.cfg.history,
            &history_root,
            &self.data_dir,
        );
        match result {
            Ok(report) => {
                let message = format!(
                    "Sync {}: {} synced, {} skipped, {} failed",
                    asset.name, report.synced, report.skipped, report.failed
                );
                let level = if report.failed > 0 {
                    Level::Error
                } else if report.synced > 0 {
                    Level::Success
                } else {
                    Level::Warning
                };
                if report.synced > 0 {
                    self.reload(true);
                }
                self.set_status(message, level);
            }
            Err(error) => self.set_status(format!("Sync failed: {error:#}"), Level::Error),
        }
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
        self.view = View::Assets;
        self.focus = Focus::List;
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
            self.quit = true;
            return;
        }
        match self.mode {
            Mode::Normal => self.on_normal(key),
            Mode::Search => self.on_search(key),
            Mode::Command => self.on_command(key),
            Mode::Form => self.on_form(key),
            Mode::Install => self.on_install(key),
            Mode::InstallProgress => {}
            Mode::Edit => self.on_edit(key),
            Mode::Source => self.on_source(key),
            Mode::Keymap => self.on_keymap(key),
            Mode::Confirm => self.on_confirm(key),
            Mode::Help => self.on_help(key),
            Mode::Lint => self.on_lint(key),
            Mode::History => self.on_history(key),
            Mode::Import => self.on_import(key),
            Mode::Bundled => self.on_bundled(key),
            Mode::Picker => self.on_picker(key),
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
                    && !self.discard_prompt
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

    fn on_form(&mut self, key: KeyEvent) {
        let Some(mut form) = self.form.take() else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                return;
            }
            KeyCode::Enter => {
                self.form = Some(form);
                self.submit_form();
                return;
            }
            KeyCode::Tab => form.focus = form.focus.next(),
            KeyCode::BackTab => form.focus = form.focus.prev(),
            KeyCode::Left | KeyCode::Up if form.focus.is_choice() => form.cycle(&self.cfg, -1),
            KeyCode::Right | KeyCode::Down if form.focus.is_choice() => form.cycle(&self.cfg, 1),
            _ => match form.focus {
                FormField::Name => {
                    edit_input(&mut form.name, &key);
                }
                FormField::Description => {
                    edit_input(&mut form.description, &key);
                }
                _ => {}
            },
        }
        self.form = Some(form);
    }

    fn on_install(&mut self, key: KeyEvent) {
        let Some(mut form) = self.install.take() else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                return;
            }
            KeyCode::Enter => {
                self.install = Some(form);
                self.submit_install();
                return;
            }
            KeyCode::Tab => form.focus = form.focus.next(),
            KeyCode::BackTab => form.focus = form.focus.prev(),
            KeyCode::Char('a') | KeyCode::Char('A') if form.focus == InstallField::Source => {
                form.all_sources = !form.all_sources;
            }
            KeyCode::Left | KeyCode::Up if form.focus.is_choice() => form.cycle(&self.cfg, -1),
            KeyCode::Right | KeyCode::Down if form.focus.is_choice() => form.cycle(&self.cfg, 1),
            _ => match form.focus {
                InstallField::Url => {
                    edit_input(&mut form.url, &key);
                }
                InstallField::Name => {
                    edit_input(&mut form.name, &key);
                }
                _ => {}
            },
        }
        self.install = Some(form);
    }

    fn submit_install(&mut self) {
        let Some(mut form) = self.install.take() else {
            return;
        };
        if self.busy() {
            form.error = Some("another operation is still running".into());
            self.install = Some(form);
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        form.error = None;
        let url = form.url.value.trim().to_string();
        if url.is_empty() {
            form.error = Some("repository URL is required".into());
            form.focus = InstallField::Url;
            self.install = Some(form);
            return;
        }
        let sources: Vec<Source> = if form.all_sources {
            self.visible_sources(form.kind)
        } else {
            form.source(&self.cfg).cloned().into_iter().collect()
        };
        let Some(source) = sources.first().cloned() else {
            form.error = Some(if form.all_sources {
                format!(
                    "No visible source configured for {}s. Add a [[sources]] entry with kind = \"{}\".",
                    form.kind.plural(),
                    form.kind.as_str()
                )
            } else if form.picker.options.is_empty() {
                format!(
                    "No source configured for {}s. Add a [[sources]] entry with kind = \"{}\".",
                    form.kind.plural(),
                    form.kind.as_str()
                )
            } else {
                "Choose an integration for the destination.".into()
            });
            form.focus = InstallField::Source;
            self.install = Some(form);
            return;
        };
        let destinations: Vec<PathBuf> = sources.iter().map(Source::resolved).collect();
        let name = form.name.value.trim();
        let request = install::Request {
            url,
            kind: form.kind,
            dest: source.resolved(),
            name: if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            },
            reference: None,
            subdir: None,
            force: false,
            trash_dir: None,
        };
        self.mode = Mode::Normal;
        self.last_install = Some(form);
        self.pending_install_dests = destinations;
        self.set_status("Installing from git…", Level::Info);
        self.effects.push(Effect::Install(request));
    }

    pub fn start_install(&mut self, request: install::Request) {
        let target = request.url.clone();
        let destinations = if self.pending_install_dests.is_empty() {
            vec![request.dest.clone()]
        } else {
            std::mem::take(&mut self.pending_install_dests)
        };
        let (sender, receiver) = mpsc::channel();
        let progress_sender = sender.clone();
        thread::spawn(move || {
            let mut report = move |progress| {
                let _ = progress_sender.send(InstallMessage::Progress(progress));
            };
            let result = install::install_many_with_progress(&request, &destinations, &mut report)
                .map_err(|error| format!("{error:#}"));
            let _ = sender.send(InstallMessage::Done(result));
        });
        self.install_job = Some(InstallJob {
            receiver,
            progress: install::Progress::start(format!("cloning {target}")),
            started: Instant::now(),
            spinner: 0,
            target,
        });
        self.mode = Mode::InstallProgress;
    }

    fn poll_install(&mut self) {
        let mut finished = None;
        if let Some(job) = self.install_job.as_mut() {
            while let Ok(message) = job.receiver.try_recv() {
                match message {
                    InstallMessage::Progress(progress) => job.progress = progress,
                    InstallMessage::Done(result) => finished = Some(result),
                }
            }
            job.spinner = job.spinner.wrapping_add(1);
        }
        if let Some(result) = finished {
            self.install_job = None;
            self.after_install_many(result);
        }
    }

    fn poll_background(&mut self) {
        let result = self
            .background
            .as_ref()
            .and_then(|job| job.receiver.try_recv().ok());
        if let Some(result) = result {
            self.handle_background(result);
        }
    }

    fn handle_background(&mut self, result: BackgroundResult) {
        self.background = None;
        match result {
            BackgroundResult::Save { path, note, result } => {
                self.saving = false;
                match result {
                    Ok(()) => {
                        if let Some(editor) = self.editor.as_mut()
                            && editor.path == path
                        {
                            editor.dirty = false;
                            if let Ok(bytes) = fs::read(&path) {
                                editor.fingerprint = asset::fingerprint_bytes(&bytes);
                            }
                        }
                        self.reload(true);
                        let suffix = note.map(|note| format!(" ({note})")).unwrap_or_default();
                        self.set_status(
                            format!("Saved {}{suffix}", path.display()),
                            Level::Success,
                        );
                    }
                    Err(error) => self.set_status(format!("Save failed: {error}"), Level::Error),
                }
            }
            BackgroundResult::Export { name, result } => match result {
                Ok(path) => self.set_status(
                    format!("Exported {name} -> {}", path.display()),
                    Level::Success,
                ),
                Err(error) => self.set_status(format!("Export failed: {error}"), Level::Error),
            },
            BackgroundResult::Import {
                result,
                destinations,
            } => match result {
                Ok(report) => {
                    self.reload(false);
                    let imported = report
                        .imported
                        .iter()
                        .filter(|item| {
                            matches!(item.action.as_str(), "imported" | "renamed" | "overwritten")
                        })
                        .count();
                    let level = if report.failed > 0 {
                        Level::Error
                    } else if imported == 0 {
                        Level::Warning
                    } else {
                        Level::Success
                    };
                    let suffix = if destinations > 1 {
                        format!(" ({destinations} destinations)")
                    } else {
                        String::new()
                    };
                    self.set_status(
                        format!(
                            "Import: {imported} imported, {} skipped, {} failed{suffix}",
                            report.skipped, report.failed
                        ),
                        level,
                    );
                }
                Err(error) => self.set_status(format!("Import failed: {error}"), Level::Error),
            },
            BackgroundResult::Restore { label, result } => match result {
                Ok(snapshot) => {
                    self.reload(true);
                    self.set_status(
                        format!(
                            "Restored {label} to v{} ({} file(s))",
                            snapshot.version,
                            snapshot.files.len()
                        ),
                        Level::Success,
                    );
                }
                Err(error) => self.set_status(format!("Restore failed: {error}"), Level::Error),
            },
        }
    }

    fn busy(&self) -> bool {
        self.background.is_some() || self.install_job.is_some()
    }

    #[cfg(test)]
    pub fn after_install(&mut self, outcome: Result<install::Installed, String>) {
        self.after_install_many(outcome.map(|done| vec![done]));
    }

    fn after_install_many(&mut self, outcome: Result<Vec<install::Installed>, String>) {
        match outcome {
            Ok(installed) => {
                let Some(done) = installed.first() else {
                    self.set_status("Install failed: no assets were installed", Level::Error);
                    return;
                };
                self.last_install = None;
                self.mode = Mode::Normal;
                self.reload(false);
                self.reveal_path(&done.path);
                let message = if installed.len() > 1 {
                    format!(
                        "Installed {} `{}` ({} file(s)) → {} destinations",
                        done.kind.as_str(),
                        done.name,
                        done.files,
                        installed.len()
                    )
                } else {
                    format!(
                        "Installed {} `{}` ({} file(s)) → {}",
                        done.kind.as_str(),
                        done.name,
                        done.files,
                        done.path.display()
                    )
                };
                self.set_status(message, Level::Success);
            }
            Err(error) => {
                self.set_status(format!("Install failed: {error}"), Level::Error);
                if let Some(mut form) = self.last_install.take() {
                    form.error = Some(error);
                    form.focus = InstallField::Url;
                    self.install = Some(form);
                    self.mode = Mode::Install;
                }
            }
        }
    }

    fn on_edit(&mut self, key: KeyEvent) {
        if self.saving {
            return;
        }
        if self.discard_prompt {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => self.close_editor(),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.discard_prompt = false;
                }
                _ => {}
            }
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('s') {
            self.save_editor();
            return;
        }
        if key.code == KeyCode::Esc {
            if self.editor.as_ref().is_some_and(|editor| editor.dirty) {
                self.discard_prompt = true;
            } else {
                self.close_editor();
            }
            return;
        }
        let Some(editor) = self.editor.as_mut() else {
            self.mode = Mode::Normal;
            return;
        };
        let modified = if ctrl && key.code == KeyCode::Char('z') {
            editor.textarea.undo()
        } else if ctrl && key.code == KeyCode::Char('r') {
            editor.textarea.redo()
        } else {
            editor.textarea.input(key)
        };
        if modified {
            editor.dirty = true;
        }
    }

    fn open_editor(&mut self) {
        if self.view != View::Assets {
            self.set_status("Switch to the assets tab to edit an asset", Level::Warning);
            return;
        }
        if self.busy() {
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        let Some(asset) = self.current() else {
            return;
        };
        let path = asset.path.clone();
        let label = asset.name.clone();
        match fs::read_to_string(&path) {
            Ok(text) => {
                let fingerprint = asset::fingerprint_bytes(text.as_bytes());
                let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
                let mut textarea = TextArea::new(lines);
                textarea.set_tab_length(4);
                textarea.set_hard_tab_indent(false);
                self.editor = Some(DocumentEditor {
                    path,
                    label,
                    textarea,
                    dirty: false,
                    fingerprint,
                });
                self.discard_prompt = false;
                self.mode = Mode::Edit;
            }
            Err(error) => self.set_status(
                format!("Cannot edit {}: {error}", path.display()),
                Level::Error,
            ),
        }
    }

    fn save_editor(&mut self) {
        if self.busy() || self.saving {
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        let bundle = self
            .current()
            .map(|asset| asset.is_bundle())
            .unwrap_or(false);
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let path = editor.path.clone();
        let expected = editor.fingerprint;
        let text = editor.textarea.lines().join("\n");
        let history_root = self.data_dir.join("history");
        let history_cfg = self.cfg.history.clone();
        let (sender, receiver) = mpsc::channel();
        let worker_path = path.clone();
        thread::spawn(move || {
            let current = fs::read(&worker_path).ok();
            if current
                .as_deref()
                .map(asset::fingerprint_bytes)
                .is_none_or(|fingerprint| fingerprint != expected)
            {
                let _ = sender.send(BackgroundResult::Save {
                    path: worker_path,
                    note: None,
                    result: Err("file changed on disk; reopen the editor".into()),
                });
                return;
            }
            let note = history::snapshot_before_write(
                &history_root,
                &worker_path,
                bundle,
                "edit",
                &history_cfg,
            );
            let result =
                asset::write_atomic(&worker_path, &text).map_err(|error| error.to_string());
            let _ = sender.send(BackgroundResult::Save {
                path: worker_path,
                note,
                result,
            });
        });
        self.saving = true;
        self.background = Some(BackgroundJob {
            receiver,
            label: "saving".into(),
            started: Instant::now(),
        });
        self.set_status(format!("Saving {}", path.display()), Level::Info);
    }

    fn close_editor(&mut self) {
        self.editor = None;
        self.discard_prompt = false;
        self.mode = Mode::Normal;
    }

    fn on_source(&mut self, key: KeyEvent) {
        let Some(mut form) = self.source_form.take() else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                return;
            }
            KeyCode::Enter => {
                self.source_form = Some(form);
                self.submit_source();
                return;
            }
            KeyCode::Tab => form.focus = form.focus.next(),
            KeyCode::BackTab => form.focus = form.focus.prev(),
            KeyCode::Left | KeyCode::Up if form.focus == SourceField::Kind => {
                form.cycle_kind(-1);
            }
            KeyCode::Right | KeyCode::Down if form.focus == SourceField::Kind => {
                form.cycle_kind(1);
            }
            _ => {
                if form.focus == SourceField::Path {
                    edit_input(&mut form.path, &key);
                }
            }
        }
        self.source_form = Some(form);
    }

    fn submit_source(&mut self) {
        let Some(mut form) = self.source_form.take() else {
            return;
        };
        if self.busy() {
            form.error = Some("another operation is still running".into());
            self.source_form = Some(form);
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        form.error = None;
        let path = form.path.value.trim().to_string();
        if path.is_empty() {
            form.error = Some("folder path is required".into());
            form.focus = SourceField::Path;
            self.source_form = Some(form);
            return;
        }
        let source = Source::new(form.kind, &path);
        if !source.resolved().is_dir() {
            form.error = Some(format!("not a directory: {}", source.resolved().display()));
            form.focus = SourceField::Path;
            self.source_form = Some(form);
            return;
        }
        match config::add_source(&self.config_path, &source) {
            Ok(true) => {
                let new_index = self.cfg.sources.len();
                self.cfg.sources.push(source);
                self.reload(false);
                self.view = View::Sources;
                self.source_selected = self
                    .source_rows()
                    .iter()
                    .position(|row| row.index == new_index)
                    .unwrap_or(0);
                self.ensure_visible();
                self.mode = Mode::Normal;
                self.set_status(
                    format!(
                        "Added {} source {} · {} asset(s) total",
                        form.kind.as_str(),
                        path,
                        self.assets.len()
                    ),
                    Level::Success,
                );
            }
            Ok(false) => {
                self.mode = Mode::Normal;
                self.set_status(format!("Source already configured: {path}"), Level::Warning);
            }
            Err(error) => {
                form.error = Some(error);
                form.focus = SourceField::Path;
                self.source_form = Some(form);
            }
        }
    }

    fn on_keymap(&mut self, key: KeyEvent) {
        let Some(mut editor) = self.keymap_editor.take() else {
            self.mode = Mode::Normal;
            return;
        };

        if editor.capturing {
            if key.code == KeyCode::Esc {
                editor.capturing = false;
                editor.error = None;
                self.keymap_editor = Some(editor);
                return;
            }
            let Some(chord) = Chord::from_event(key) else {
                self.keymap_editor = Some(editor);
                return;
            };
            let action = Action::ALL[editor.selected.min(Action::ALL.len() - 1)];
            match self.apply_key_change(action, Some(&chord.to_string())) {
                Ok(()) => {
                    editor.capturing = false;
                    editor.error = None;
                    self.set_status(
                        format!("Bound {} to {}", action.as_str(), chord),
                        Level::Success,
                    );
                }
                Err(error) => {
                    editor.capturing = false;
                    self.set_status(error.clone(), Level::Error);
                    editor.error = Some(error);
                }
            }
            self.keymap_editor = Some(editor);
            return;
        }

        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                return;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                editor.selected = editor.selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                editor.selected = (editor.selected + 1).min(Action::ALL.len() - 1);
            }
            KeyCode::Home | KeyCode::Char('g') => editor.selected = 0,
            KeyCode::End | KeyCode::Char('G') => editor.selected = Action::ALL.len() - 1,
            KeyCode::Enter => {
                editor.capturing = true;
                editor.error = None;
            }
            KeyCode::Backspace | KeyCode::Delete => {
                let action = Action::ALL[editor.selected.min(Action::ALL.len() - 1)];
                match self.apply_key_change(action, Some("")) {
                    Ok(()) => {
                        editor.error = None;
                        self.set_status(format!("Unbound {}", action.as_str()), Level::Warning);
                    }
                    Err(error) => {
                        self.set_status(error.clone(), Level::Error);
                        editor.error = Some(error);
                    }
                }
            }
            KeyCode::Char('r') => {
                let action = Action::ALL[editor.selected.min(Action::ALL.len() - 1)];
                match self.apply_key_change(action, None) {
                    Ok(()) => {
                        editor.error = None;
                        self.set_status(
                            format!("Reset {} to its default/config binding", action.as_str()),
                            Level::Info,
                        );
                    }
                    Err(error) => {
                        self.set_status(error.clone(), Level::Error);
                        editor.error = Some(error);
                    }
                }
            }
            _ => {}
        }
        self.keymap_editor = Some(editor);
    }

    fn apply_key_change(&mut self, action: Action, sequence: Option<&str>) -> Result<(), String> {
        if let Some(raw) = sequence {
            let raw = raw.trim();
            if !raw.is_empty() {
                let parsed = KeySeq::parse(raw)?;
                if let Some(chord) = parsed.0.iter().find(|chord| reserved_normal_chord(**chord)) {
                    return Err(format!("`{chord}` is reserved in normal mode"));
                }
                for other in Action::ALL {
                    if other == action {
                        continue;
                    }
                    let Some(other_raw) = self.cfg.keys.get(other.as_str()) else {
                        continue;
                    };
                    let other_raw = other_raw.trim();
                    if other_raw.is_empty() {
                        continue;
                    }
                    let Ok(other_seq) = KeySeq::parse(other_raw) else {
                        continue;
                    };
                    if other_seq == parsed {
                        return Err(format!(
                            "`{}` is already bound to {}",
                            parsed.display(),
                            other.as_str()
                        ));
                    }
                    if parsed.0.starts_with(&other_seq.0) {
                        return Err(format!(
                            "`{}` conflicts with {} (`{}`) as a prefix",
                            parsed.display(),
                            other.as_str(),
                            other_seq.display()
                        ));
                    }
                    if other_seq.0.starts_with(&parsed.0) {
                        return Err(format!(
                            "`{}` conflicts with {} (`{}`) as a prefix",
                            parsed.display(),
                            other.as_str(),
                            other_seq.display()
                        ));
                    }
                }
            }
        }
        config::set_key(&self.config_path, action.as_str(), sequence)?;
        let (cfg, warnings) =
            config::load(&self.config_path).map_err(|error| format!("{error:#}"))?;
        let (keys, key_warnings) = Keymap::from_map(&cfg.keys);
        self.cfg.keys = cfg.keys;
        self.keys = keys;
        self.pending.clear();
        for warning in warnings.into_iter().chain(key_warnings) {
            if !self.warnings.contains(&warning) {
                self.warnings.push(warning.clone());
                self.static_warnings.push(warning);
            }
        }
        Ok(())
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

    fn run_action(&mut self, action: Action) {
        if self.focus == Focus::Preview && self.preview_navigate(action) {
            return;
        }
        match action {
            Action::Quit => self.quit = true,
            Action::Help => {
                self.mode = Mode::Help;
                self.help_scroll = 0;
            }
            Action::Command => {
                self.mode = Mode::Command;
                self.input.clear();
            }
            Action::Search | Action::FocusSearch => self.open_search(),
            Action::FocusPreview => self.focus_preview(),
            Action::NextMatch => self.move_selection(1, true),
            Action::PrevMatch => self.move_selection(-1, true),
            Action::Create => {
                let kind = self.kind_filter.unwrap_or(Kind::Skill);
                self.open_form(kind);
            }
            Action::Install => {
                let kind = self.kind_filter.unwrap_or(Kind::Skill);
                self.open_install_form(kind);
            }
            Action::Lint => self.open_lint(),
            Action::History => self.open_history(),
            Action::Export => self.export_current(),
            Action::Import => {
                self.import_form = Some(ImportForm::new(
                    &self.cfg,
                    self.kind_filter.unwrap_or(Kind::Skill),
                ));
                self.mode = Mode::Import;
            }
            Action::EditInline => {
                if self.view == View::Assets {
                    self.open_editor();
                }
            }
            Action::ShowSources => {
                self.view = View::Sources;
                self.mode = Mode::Normal;
                self.focus = Focus::List;
                self.clamp_source_selection();
                self.ensure_visible();
            }
            Action::EditKeymap => {
                self.keymap_editor = Some(KeymapEditor::default());
                self.mode = Mode::Keymap;
            }
            Action::AddSource => {
                let kind = self.kind_filter.unwrap_or(Kind::Skill);
                self.open_source_form(kind);
            }
            Action::Edit => {
                if self.busy() {
                    self.set_status("Another operation is still running", Level::Warning);
                } else if self.view == View::Assets
                    && let Some(asset) = self.current()
                {
                    self.effects.push(Effect::EditAsset {
                        path: asset.path.clone(),
                        line: 1,
                    });
                }
            }
            Action::Delete => {
                if self.busy() {
                    self.set_status("Another operation is still running", Level::Warning);
                } else if self.view == View::Assets
                    && let Some(asset) = self.current()
                {
                    let path = asset.path.clone();
                    let label = asset.name.clone();
                    if self.cfg.behavior.confirm_delete {
                        self.confirm = Some(Confirm { path, label });
                        self.mode = Mode::Confirm;
                    } else {
                        self.perform_delete(&path, &label);
                    }
                }
            }
            Action::Rename => {
                if self.view != View::Assets {
                    self.set_status(
                        "Switch to the assets tab to rename an asset",
                        Level::Warning,
                    );
                } else if self.current().is_none() {
                    self.set_status("No asset selected", Level::Warning);
                } else {
                    self.mode = Mode::Command;
                    self.input.set("rename ");
                }
            }
            Action::YankPath => {
                let path = if self.view == View::Sources {
                    self.selected_source().map(|source| source.path)
                } else {
                    self.current_path().map(|path| path.display().to_string())
                };
                if let Some(path) = path {
                    self.copy = Some(path);
                }
            }
            Action::Reveal => {
                let path = if self.view == View::Sources {
                    self.selected_source().map(|source| source.resolved)
                } else {
                    self.current_path()
                };
                if let Some(path) = path {
                    self.effects.push(Effect::Reveal(path));
                }
            }
            Action::Rescan => {
                if self.busy() {
                    self.set_status("Another operation is still running", Level::Warning);
                } else {
                    self.reload(true);
                    let level = if self.warnings.is_empty() {
                        Level::Success
                    } else {
                        Level::Warning
                    };
                    self.set_status(
                        format!(
                            "Scanned {} asset(s) from {} source(s){}",
                            self.assets.len(),
                            self.active_sources,
                            if self.warnings.is_empty() {
                                String::new()
                            } else {
                                format!(" · {} warning(s)", self.warnings.len())
                            }
                        ),
                        level,
                    );
                }
            }
            Action::Config => self.effects.push(Effect::EditConfig),
            Action::Down => self.move_selection(1, false),
            Action::Up => self.move_selection(-1, false),
            Action::Top => {
                if self.view == View::Sources {
                    self.source_selected = 0;
                } else {
                    self.selected = 0;
                }
                self.preview_scroll = 0;
                self.ensure_visible();
            }
            Action::Bottom => {
                if self.view == View::Sources {
                    self.source_selected = self.source_rows().len().saturating_sub(1);
                } else {
                    self.selected = self.filtered.len().saturating_sub(1);
                }
                self.preview_scroll = 0;
                self.ensure_visible();
            }
            Action::HalfPageDown => self.half_page(1),
            Action::HalfPageUp => self.half_page(-1),
            Action::PageDown => self.page(1),
            Action::PageUp => self.page(-1),
            Action::PreviewDown => {
                self.preview_scroll = self
                    .preview_scroll
                    .saturating_add(1)
                    .min(self.preview_max_scroll);
            }
            Action::PreviewUp => {
                self.preview_scroll = self.preview_scroll.saturating_sub(1);
            }
            Action::TogglePreview => {
                self.show_preview = !self.show_preview;
                if !self.show_preview && self.focus == Focus::Preview {
                    self.focus = Focus::List;
                }
                self.set_status(
                    format!(
                        "Preview {}",
                        if self.show_preview { "shown" } else { "hidden" }
                    ),
                    Level::Info,
                );
            }
            Action::CycleTheme => {
                const PRESETS: [&str; 3] = ["dark", "light", "mono"];
                let current = self
                    .theme_preset_override
                    .clone()
                    .unwrap_or_else(|| self.cfg.theme.preset.clone());
                let next = PRESETS
                    .iter()
                    .position(|preset| *preset == current)
                    .map(|index| (index + 1) % PRESETS.len())
                    .unwrap_or(0);
                self.theme_preset_override = Some(PRESETS[next].to_string());
                self.set_status(format!("Theme: {}", PRESETS[next]), Level::Info);
            }
            Action::CycleSort => {
                self.sort = self.sort.next();
                self.recompute();
                self.set_status(format!("Sort: {}", self.sort.label()), Level::Info);
            }
            Action::ToggleContentSearch => self.set_content_search(!self.content_search),
            Action::FilterAll => self.set_kind_filter(None),
            Action::FilterSkill => self.set_kind_filter(Some(Kind::Skill)),
            Action::FilterAgent => self.set_kind_filter(Some(Kind::Agent)),
            Action::FilterCommand => self.set_kind_filter(Some(Kind::Command)),
            Action::FilterRule => self.set_kind_filter(Some(Kind::Rule)),
            Action::FilterSnippet => self.set_kind_filter(Some(Kind::Snippet)),
        }
    }

    fn submit_form(&mut self) {
        let Some(mut form) = self.form.take() else {
            return;
        };
        if self.busy() {
            form.error = Some("another operation is still running".into());
            self.form = Some(form);
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        form.error = None;
        if let Err(message) = asset::validate_name(&form.name.value) {
            form.error = Some(message);
            form.focus = FormField::Name;
            self.form = Some(form);
            return;
        }
        if form.description.value.trim().is_empty() {
            form.error = Some("description is required".into());
            form.focus = FormField::Description;
            self.form = Some(form);
            return;
        }
        let Some(source) = form.source(&self.cfg).cloned() else {
            form.error = Some(if form.picker.options.is_empty() {
                format!(
                    "No source configured for {}s. Add a [[sources]] entry with kind = \"{}\".",
                    form.kind.plural(),
                    form.kind.as_str()
                )
            } else {
                "Choose an integration for the destination.".into()
            });
            form.focus = FormField::Source;
            self.form = Some(form);
            return;
        };
        let name = form.name.value.trim().to_string();
        let description = form.description.value.trim().to_string();
        match asset::create_asset(&source, form.kind, &name, &description) {
            Ok(path) => {
                let kind = form.kind;
                self.mode = Mode::Normal;
                self.reload(false);
                self.reveal_path(&path);
                self.set_status(
                    format!("Created {} {}", kind.as_str(), path.display()),
                    Level::Success,
                );
            }
            Err(CreateError::Exists(path)) => {
                form.error = Some(format!("{} already exists", path.display()));
                form.focus = FormField::Name;
                self.form = Some(form);
            }
            Err(error) => {
                form.error = Some(error.to_string());
                self.form = Some(form);
            }
        }
    }

    fn rename_current(&mut self, new_name: &str) {
        if self.view != View::Assets {
            self.set_status(
                "Switch to the assets tab to rename an asset",
                Level::Warning,
            );
            return;
        }
        if self.busy() {
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        let Some(asset) = self.current().cloned() else {
            self.set_status("No asset selected", Level::Warning);
            return;
        };
        match rename::rename(
            &asset,
            new_name,
            &self.data_dir.join("history"),
            &self.cfg.history,
        ) {
            Ok(outcome) => {
                self.reload(false);
                self.select_path(&outcome.path);
                let suffix = outcome
                    .history
                    .map(|note| format!(" ({note})"))
                    .unwrap_or_default();
                self.set_status(
                    format!(
                        "Renamed {} `{}` -> `{}`{}",
                        outcome.kind.as_str(),
                        outcome.old_name,
                        outcome.name,
                        suffix
                    ),
                    Level::Success,
                );
            }
            Err(error) => self.set_status(format!("Rename failed: {error}"), Level::Error),
        }
    }

    fn perform_delete(&mut self, path: &Path, label: &str) {
        if self.busy() {
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        let asset = self
            .assets
            .iter()
            .find(|asset| paths_equal(&asset.path, path));
        let bundle = asset.is_some_and(Asset::is_bundle);
        let target = if bundle {
            asset
                .and_then(|asset| asset.path.parent())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| path.to_path_buf())
        } else {
            path.to_path_buf()
        };
        let _ = history::snapshot_before_write(
            &self.data_dir.join("history"),
            &target,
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

    pub fn run_command(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        let mut parts = line.split_whitespace();
        let command = parts.next().unwrap_or_default();
        let argument = parts.next();
        match command {
            "q" | "q!" | "quit" | "quit!" | "qa" | "qa!" | "exit" => self.quit = true,
            "w" | "write" | "rescan" | "reload" => self.run_action(Action::Rescan),
            "new" | "create" | "add" => {
                let kind = match argument {
                    Some(value) => {
                        match Kind::parse_loose(value) {
                            Some(kind) => kind,
                            None => {
                                self.set_status(
                                format!("Unknown kind `{value}` (skill, agent, command, rule, snippet)"),
                                Level::Error,
                            );
                                return;
                            }
                        }
                    }
                    None => self.kind_filter.unwrap_or(Kind::Skill),
                };
                self.open_form(kind);
            }
            "install" | "clone" => {
                let mut tokens = line.split_whitespace();
                tokens.next();
                let url = tokens.next();
                let kind_arg = tokens.next();
                let kind = match kind_arg {
                    Some(value) => match Kind::parse_loose(value) {
                        Some(kind) => kind,
                        None => {
                            self.set_status(
                                format!(
                                    "Unknown kind `{value}` (skill, agent, command, rule, snippet)"
                                ),
                                Level::Error,
                            );
                            return;
                        }
                    },
                    None => self.kind_filter.unwrap_or(Kind::Skill),
                };
                self.open_install_form(kind);
                if let Some(url) = url
                    && let Some(form) = self.install.as_mut()
                {
                    form.url.set(url);
                    form.focus = InstallField::Kind;
                }
            }
            "lint" | "validate" => self.run_action(Action::Lint),
            "history" | "versions" => self.run_action(Action::History),
            "export" | "x" => self.run_action(Action::Export),
            "bundled" | "bootstrap" => self.open_bundled(),
            "suggest" => self.run_suggest(&line[command.len()..]),
            "duplicates" => self.run_duplicates(),
            "sync" => self.run_sync(&line[command.len()..]),
            "import" => {
                self.run_action(Action::Import);
                if let Some(path) = argument
                    && let Some(form) = self.import_form.as_mut()
                {
                    form.path.set(path);
                    form.focus = ImportField::Kind;
                }
            }
            "edit" | "e" => self.run_action(Action::Edit),
            "inline" | "edit-inline" => self.open_editor(),
            "sources" => self.run_action(Action::ShowSources),
            "keys" | "keymap" | "bindings" => {
                self.keymap_editor = Some(KeymapEditor::default());
                self.mode = Mode::Keymap;
            }
            "source" => {
                let mut tokens = line.split_whitespace();
                tokens.next();
                let path = tokens.next();
                let kind_arg = tokens.next();
                let kind = match kind_arg {
                    Some(value) => match Kind::parse_loose(value) {
                        Some(kind) => kind,
                        None => {
                            self.set_status(
                                format!(
                                    "Unknown kind `{value}` (skill, agent, command, rule, snippet)"
                                ),
                                Level::Error,
                            );
                            return;
                        }
                    },
                    None => self.kind_filter.unwrap_or(Kind::Skill),
                };
                self.open_source_form(kind);
                if let Some(path) = path
                    && let Some(form) = self.source_form.as_mut()
                {
                    form.path.set(path);
                    form.focus = SourceField::Kind;
                }
            }
            "rename" | "mv" => {
                let new_name = line[command.len()..].trim();
                if new_name.is_empty() {
                    self.set_status("Usage: :rename NEW_NAME", Level::Error);
                } else {
                    self.rename_current(new_name);
                }
            }
            "delete" | "del" | "rm" => self.run_action(Action::Delete),
            "yank" | "copy" => self.run_action(Action::YankPath),
            "reveal" | "open" => self.run_action(Action::Reveal),
            "config" | "settings" => self.effects.push(Effect::EditConfig),
            "help" | "h" => self.run_action(Action::Help),
            "sort" | "order" => match argument.and_then(SortMode::parse) {
                Some(mode) => {
                    self.sort = mode;
                    self.recompute();
                    self.set_status(format!("Sort: {}", mode.label()), Level::Info);
                }
                None => self.set_status("Usage: :sort kind|name|modified|path", Level::Error),
            },
            "filter" | "kind" => match argument {
                None => self.set_status(
                    "Usage: :filter all|skill|agent|command|rule|snippet",
                    Level::Error,
                ),
                Some(value) if value.eq_ignore_ascii_case("all") => {
                    self.set_kind_filter(None);
                }
                Some(value) => match Kind::parse_loose(value) {
                    Some(kind) => self.set_kind_filter(Some(kind)),
                    None => self.set_status(format!("Unknown kind `{value}`"), Level::Error),
                },
            },
            "theme" | "colors" => {
                let value = argument.unwrap_or_default().to_ascii_lowercase();
                if ["dark", "light", "mono"].contains(&value.as_str()) {
                    self.theme_preset_override = Some(value.clone());
                    self.set_status(format!("Theme: {value}"), Level::Info);
                } else {
                    self.set_status("Usage: :theme dark|light|mono", Level::Error);
                }
            }
            "content" | "contents" => match argument.unwrap_or("toggle") {
                "on" => self.set_content_search(true),
                "off" => self.set_content_search(false),
                "toggle" => self.set_content_search(!self.content_search),
                _ => self.set_status("Usage: :content on|off|toggle", Level::Error),
            },
            "warnings" => {
                if self.warnings.is_empty() {
                    self.set_status("No warnings", Level::Success);
                } else {
                    let first = self.warnings.first().cloned().unwrap_or_default();
                    self.set_status(
                        format!("{} warning(s): {first}", self.warnings.len()),
                        Level::Warning,
                    );
                }
            }
            other => self.set_status(
                format!("Unknown command `:{other}` — press ? for help"),
                Level::Error,
            ),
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
mod tests {
    use super::*;
    use crate::config::Config;

    fn app_with_sources(root: &Path) -> App {
        let cfg = Config {
            sources: vec![
                Source::new(Kind::Skill, root.join("skills").to_string_lossy()),
                Source::new(Kind::Agent, root.join("agents").to_string_lossy()),
            ],
            ..Config::default()
        };
        App::new(cfg, root.join("config.toml"), Vec::new(), String::new())
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn create_skill(dir: &Path, name: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name}\n---\n"),
        )
        .unwrap();
    }

    fn type_text(app: &mut App, text: &str) {
        for ch in text.chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
    }

    #[test]
    fn text_input_handles_utf8() {
        let mut input = TextInput::default();
        input.insert('a');
        input.insert('é');
        input.insert('b');
        assert_eq!(input.value, "aéb");
        assert_eq!(input.cursor, 3);
        input.left();
        input.backspace();
        assert_eq!(input.value, "ab");
        assert_eq!(input.cursor, 1);
        input.end();
        input.right();
        assert_eq!(input.cursor, 2);
        input.home();
        input.right();
        assert_eq!(input.cursor, 1);
        input.delete();
        assert_eq!(input.value, "a");
        input.clear();
        assert_eq!(input.value, "");
        assert_eq!(input.cursor, 0);
    }

    #[test]
    fn search_filters_and_escape_restores() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills").join("deploy");
        fs::create_dir_all(&skills).unwrap();
        fs::write(
            skills.join("SKILL.md"),
            "---\nname: deploy\ndescription: Deploy services\n---\n",
        )
        .unwrap();
        let agents = dir.path().join("agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("reviewer.md"),
            "---\nname: reviewer\ndescription: Reviews code\n---\n",
        )
        .unwrap();

        let mut app = app_with_sources(dir.path());
        assert_eq!(app.filtered.len(), 2);

        app.on_key(key(KeyCode::Char('/')));
        assert_eq!(app.mode, Mode::Search);
        type_text(&mut app, "deploy");
        assert_eq!(app.filtered.len(), 1);
        assert_eq!(app.current().unwrap().name, "deploy");
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.filtered.len(), 2);
        assert!(app.query.is_empty());

        app.on_key(key(KeyCode::Char('/')));
        type_text(&mut app, "review");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.query, "review");
        assert_eq!(app.filtered.len(), 1);
        assert_eq!(app.current().unwrap().name, "reviewer");
    }

    #[test]
    fn ctrl_h_and_ctrl_l_move_between_search_and_preview() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("deploy");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: deploy\ndescription: Deploy services\n---\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());
        app.preview_max_scroll = 20;

        app.on_key(key(KeyCode::Char('/')));
        type_text(&mut app, "deploy");
        assert_eq!(app.focus, Focus::Search);

        let selected = app.selected;
        app.on_key(ctrl(KeyCode::Char('L')));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.focus, Focus::Preview);
        assert_eq!(app.selected, selected);
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.preview_scroll, 1);
        assert_eq!(app.selected, selected);

        // Terminal.app reports Ctrl-H as Backspace.
        app.on_key(key(KeyCode::Backspace));
        assert_eq!(app.mode, Mode::Search);
        assert_eq!(app.focus, Focus::Search);
        assert_eq!(app.input.value, "deploy");
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.focus, Focus::List);

        app.on_key(ctrl(KeyCode::Right));
        assert_eq!(app.focus, Focus::Preview);
        app.on_key(key(KeyCode::Char('t')));
        assert!(!app.show_preview);
        assert_eq!(app.focus, Focus::List);

        app.on_key(key(KeyCode::Backspace));
        assert_eq!(app.mode, Mode::Search);
    }

    #[test]
    fn keymap_sequences_drive_navigation() {
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join("agents");
        fs::create_dir_all(&agents).unwrap();
        for name in ["alpha", "beta", "gamma"] {
            fs::write(
                agents.join(format!("{name}.md")),
                format!("---\nname: {name}\ndescription: {name}\n---\n"),
            )
            .unwrap();
        }
        let mut app = app_with_sources(dir.path());
        assert_eq!(app.filtered.len(), 3);
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.selected, 1);
        app.on_key(key(KeyCode::Char('G')));
        assert_eq!(app.selected, 2);
        app.on_key(key(KeyCode::Char('g')));
        app.on_key(key(KeyCode::Char('g')));
        assert_eq!(app.selected, 0);
        app.on_key(key(KeyCode::Char('2')));
        assert_eq!(app.kind_filter, Some(Kind::Agent));
        assert_eq!(app.filtered.len(), 3);
        app.on_key(key(KeyCode::Char('0')));
        assert_eq!(app.kind_filter, None);
    }

    #[test]
    fn arrow_keys_navigate_alongside_vim_keys() {
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join("agents");
        fs::create_dir_all(&agents).unwrap();
        for name in ["alpha", "bravo", "charlie", "delta", "echo"] {
            fs::write(
                agents.join(format!("{name}.md")),
                format!("---\nname: {name}\ndescription: {name}\n---\n"),
            )
            .unwrap();
        }
        let mut app = app_with_sources(dir.path());
        app.list_height = 2;
        assert_eq!(app.filtered.len(), 5);

        app.on_key(key(KeyCode::Down));
        assert_eq!(app.selected, 1);
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.selected, 2);
        app.on_key(key(KeyCode::Up));
        assert_eq!(app.selected, 1);
        app.on_key(key(KeyCode::End));
        assert_eq!(app.selected, 4);
        app.on_key(key(KeyCode::Home));
        assert_eq!(app.selected, 0);
        app.on_key(key(KeyCode::PageDown));
        assert_eq!(app.selected, 1);
        app.on_key(key(KeyCode::PageUp));
        assert_eq!(app.selected, 0);

        // Vim keys still work on the same state.
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.selected, 1);
    }

    #[test]
    fn create_form_writes_asset_and_selects_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        assert!(app.assets.is_empty());

        app.on_key(key(KeyCode::Char('a')));
        assert_eq!(app.mode, Mode::Form);
        type_text(&mut app, "new-skill");
        app.on_key(key(KeyCode::Tab));
        type_text(&mut app, "Does new things");
        app.on_key(key(KeyCode::Enter));

        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.assets.len(), 1);
        assert_eq!(app.current().unwrap().name, "new-skill");
        assert_eq!(app.current().unwrap().kind, Kind::Skill);
        assert!(app.current().unwrap().path.ends_with("new-skill/SKILL.md"));
    }

    #[test]
    fn create_form_requires_description_and_reports_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Char('a')));
        type_text(&mut app, "valid-name");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Form);
        assert_eq!(
            app.form.as_ref().unwrap().error.as_deref(),
            Some("description is required")
        );
    }

    #[test]
    fn commands_change_filters_and_sort() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.run_command("filter agents");
        assert_eq!(app.kind_filter, Some(Kind::Agent));
        app.run_command("filter all");
        assert_eq!(app.kind_filter, None);
        app.run_command("sort name");
        assert_eq!(app.sort, SortMode::Name);
        app.run_command("theme mono");
        assert_eq!(app.theme_preset_override.as_deref(), Some("mono"));
        app.run_command("nope");
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("Unknown command")
        );
    }

    #[test]
    fn creating_while_filtered_reveals_the_new_asset() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.query = "no-such-asset".into();
        app.recompute();
        assert!(app.filtered.is_empty());

        app.on_key(key(KeyCode::Char('a')));
        type_text(&mut app, "fresh-skill");
        app.on_key(key(KeyCode::Tab));
        type_text(&mut app, "Freshly created");
        app.on_key(key(KeyCode::Enter));

        assert_eq!(app.mode, Mode::Normal);
        assert!(app.query.is_empty());
        assert_eq!(app.current().unwrap().name, "fresh-skill");
    }

    #[test]
    fn multiple_integrations_require_an_explicit_destination() {
        let cfg = Config {
            sources: vec![
                Source::new(Kind::Skill, "~/.omp/agent/skills"),
                Source::new(Kind::Skill, "~/.claude/skills"),
                Source::new(Kind::Skill, "~/.config/opencode/skills"),
            ],
            ..Config::default()
        };
        let mut create = Form::new(&cfg, Kind::Skill);
        assert!(create.picker.pos.is_none());
        assert!(create.source(&cfg).is_none());
        create.focus = FormField::Source;
        create.cycle(&cfg, 1);
        assert!(create.picker.pos.is_some());
        assert_eq!(create.source(&cfg).unwrap().path, "~/.omp/agent/skills");

        let mut install = InstallForm::new(&cfg, Kind::Skill);
        assert!(install.picker.pos.is_none());
        assert!(install.source(&cfg).is_none());
        install.focus = InstallField::Source;
        install.cycle(&cfg, 1);
        assert!(install.picker.pos.is_some());
        assert_eq!(install.source(&cfg).unwrap().path, "~/.omp/agent/skills");
    }

    #[test]
    fn install_form_queues_a_git_request() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Char('i')));
        assert_eq!(app.mode, Mode::Install);
        type_text(&mut app, "owner/repo");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        match app.take_effect() {
            Some(Effect::Install(request)) => {
                assert_eq!(request.url, "owner/repo");
                assert_eq!(request.kind, Kind::Skill);
                assert_eq!(request.dest, dir.path().join("skills"));
            }
            other => panic!("expected install effect, got {other:?}"),
        }
    }

    #[test]
    fn bundled_command_opens_integration_picker() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.run_command("bundled");
        assert_eq!(app.mode, Mode::Bundled);
        let state = app.bundled.as_ref().unwrap();
        assert!(
            state
                .destinations
                .iter()
                .any(|destination| destination.integration == "Pi")
        );
        let before = state.selected;
        let count = state.destinations.len();
        app.on_key(key(KeyCode::Char('j')));
        let after = app.bundled.as_ref().unwrap().selected;
        assert_eq!(after, (before + 1) % count);
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.bundled.is_none());
    }

    #[test]
    fn install_command_prefills_url_and_kind() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.run_command("install https://github.com/owner/repo/tree/main/skills/x agent");
        assert_eq!(app.mode, Mode::Install);
        let form = app.install.as_ref().unwrap();
        assert_eq!(
            form.url.value,
            "https://github.com/owner/repo/tree/main/skills/x"
        );
        assert_eq!(form.kind, Kind::Agent);
        assert_eq!(form.source(&app.cfg).unwrap().kind, Kind::Agent);
    }

    #[test]
    fn failed_install_reopens_the_form_with_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Char('i')));
        type_text(&mut app, "owner/repo");
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.take_effect(), Some(Effect::Install(_))));
        app.after_install(Err("clone failed".into()));
        assert_eq!(app.mode, Mode::Install);
        let form = app.install.as_ref().unwrap();
        assert_eq!(form.url.value, "owner/repo");
        assert_eq!(form.error.as_deref(), Some("clone failed"));
    }

    #[test]
    fn successful_install_closes_the_progress_modal() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        fs::create_dir_all(&skill).unwrap();
        let path = skill.join("SKILL.md");
        fs::write(&path, "---\nname: demo\ndescription: Demo\n---\n").unwrap();
        let mut app = app_with_sources(dir.path());
        app.mode = Mode::InstallProgress;
        app.after_install(Ok(install::Installed {
            path: path.clone(),
            kind: Kind::Skill,
            name: "demo".into(),
            files: 1,
        }));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.install_job.is_none());
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    fn wait_for_save(app: &mut App) {
        for _ in 0..500 {
            app.tick();
            if !app.saving {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("background save did not finish");
    }

    #[test]
    fn inline_editor_saves_changes() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        fs::create_dir_all(&skill).unwrap();
        let path = skill.join("SKILL.md");
        fs::write(
            &path,
            "---\nname: demo\ndescription: Demo skill\n---\n\n# Demo\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Edit);
        assert!(app.editor.is_some());

        app.on_key(key(KeyCode::Char('X')));
        assert!(app.editor.as_ref().unwrap().dirty);
        app.on_key(ctrl(KeyCode::Char('s')));
        wait_for_save(&mut app);
        assert!(!app.editor.as_ref().unwrap().dirty);
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with('X'), "{saved:?}");
        assert!(saved.ends_with('\n'));

        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.editor.is_none());
        assert_eq!(app.current().unwrap().name, "demo");
    }

    #[test]
    fn inline_editor_refuses_to_overwrite_external_changes() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        fs::create_dir_all(&skill).unwrap();
        let path = skill.join("SKILL.md");
        let original = "---\nname: demo\ndescription: Demo\n---\n";
        let external = "---\nname: demo\ndescription: External\n---\n";
        fs::write(&path, original).unwrap();

        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Char('X')));
        fs::write(&path, external).unwrap();
        app.on_key(ctrl(KeyCode::Char('s')));
        wait_for_save(&mut app);
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
        assert!(app.editor.as_ref().unwrap().dirty);
    }

    #[test]
    fn inline_editor_discard_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        fs::create_dir_all(&skill).unwrap();
        let path = skill.join("SKILL.md");
        let original = "---\nname: demo\ndescription: Demo\n---\n";
        fs::write(&path, original).unwrap();

        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Char('Y')));
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Edit);
        assert!(app.discard_prompt);

        app.on_key(key(KeyCode::Char('n')));
        assert!(!app.discard_prompt);
        assert_eq!(app.mode, Mode::Edit);

        app.on_key(key(KeyCode::Esc));
        assert!(app.discard_prompt);
        app.on_key(key(KeyCode::Char('y')));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.editor.is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn inline_editor_undo_and_redo() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        fs::create_dir_all(&skill).unwrap();
        let path = skill.join("SKILL.md");
        let original = "---\nname: demo\ndescription: Demo\n---\n";
        fs::write(&path, original).unwrap();

        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Char('X')));
        app.on_key(ctrl(KeyCode::Char('z')));
        app.on_key(ctrl(KeyCode::Char('s')));
        wait_for_save(&mut app);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        app.on_key(ctrl(KeyCode::Char('r')));
        app.on_key(ctrl(KeyCode::Char('s')));
        wait_for_save(&mut app);
        assert!(fs::read_to_string(&path).unwrap().starts_with('X'));
    }

    #[test]
    fn content_search_and_duplicate_detection() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        fs::create_dir_all(&skill).unwrap();
        let content =
            "---\nname: demo\ndescription: Demo asset\n---\n\nRun the migration checklist.\n";
        fs::write(skill.join("SKILL.md"), content).unwrap();
        let agents = dir.path().join("agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(agents.join("demo.md"), content).unwrap();

        let mut app = app_with_sources(dir.path());
        assert_eq!(app.assets.len(), 2);
        assert_eq!(app.duplicate_paths().len(), 1);
        let current = app.current().unwrap().clone();
        assert_eq!(app.duplicate_count(&current), 1);

        app.query = "migration".into();
        app.recompute();
        assert!(app.filtered.is_empty());

        app.on_key(key(KeyCode::Char('F')));
        assert!(app.content_search);
        assert_eq!(app.filtered.len(), 2);
        app.on_key(key(KeyCode::Char('F')));
        assert!(!app.content_search);
        assert!(app.filtered.is_empty());
    }

    #[test]
    fn add_source_modal_persists_and_rescans() {
        let dir = tempfile::tempdir().unwrap();
        let extra = dir.path().join("extra-skills");
        create_skill(&extra.join("fresh"), "fresh");
        let mut app = app_with_sources(dir.path());

        app.on_key(key(KeyCode::Char('A')));
        assert_eq!(app.mode, Mode::Source);
        type_text(&mut app, &extra.to_string_lossy());
        app.on_key(key(KeyCode::Enter));

        assert_eq!(app.mode, Mode::Normal);
        assert!(
            app.cfg
                .sources
                .iter()
                .any(|source| source.resolved() == extra && source.kind == Kind::Skill)
        );
        assert!(app.assets.iter().any(|asset| asset.name == "fresh"));
        assert!(config::sources_path(&app.config_path).exists());
    }

    #[test]
    fn add_source_modal_rejects_missing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Char('A')));
        type_text(&mut app, "/definitely/not/here");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Source);
        assert!(
            app.source_form
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("not a directory")
        );
    }

    #[test]
    fn sources_tab_lists_configured_sources() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Char('6')));
        assert_eq!(app.view, View::Sources);
        assert_eq!(app.mode, Mode::Normal);
        let rows = app.source_rows();
        assert!(
            rows.iter()
                .any(|row| row.kind == Kind::Skill && row.path.ends_with("skills"))
        );
        assert_eq!(app.source_count(), rows.len());

        app.query = "agent".into();
        app.recompute();
        assert!(app.source_rows().iter().all(|row| row.kind == Kind::Agent));

        app.on_key(key(KeyCode::Char('0')));
        assert_eq!(app.view, View::Assets);
    }

    #[test]
    fn keymap_editor_rebinds_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.toml"),
            "[behavior]\nscan_depth = 2\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());

        app.on_key(key(KeyCode::Char('g')));
        app.on_key(key(KeyCode::Char('k')));
        assert_eq!(app.mode, Mode::Keymap);
        assert!(app.keymap_editor.is_some());

        app.on_key(key(KeyCode::Enter));
        assert!(app.keymap_editor.as_ref().unwrap().capturing);
        app.on_key(key(KeyCode::Char('X')));
        assert_eq!(app.keys.keys_for(Action::Quit).as_deref(), Some("X"));
        assert!(config::keys_path(&app.config_path).exists());

        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Normal);
        let (cfg, _) = config::load(&app.config_path).unwrap();
        assert_eq!(cfg.keys.get("quit").map(String::as_str), Some("X"));
    }

    fn test_destination(root: &Path, status: bundled::BundledStatus) -> bundled::Destination {
        bundled::Destination {
            integration: "Test",
            root: root.to_string_lossy().into_owned(),
            path: root.to_path_buf(),
            exists: root.is_dir(),
            status,
        }
    }

    #[test]
    fn bundled_selection_prefers_outdated_then_existing() {
        use crate::bundled::BundledStatus;
        let dir = tempfile::tempdir().unwrap();
        let missing = test_destination(&dir.path().join("missing"), BundledStatus::Missing);
        let existing = test_destination(dir.path(), BundledStatus::Current);
        let outdated = test_destination(&dir.path().join("outdated"), BundledStatus::Outdated);
        assert_eq!(
            App::bundled_selection(&[missing.clone(), existing.clone()]),
            1
        );
        assert_eq!(
            App::bundled_selection(&[missing.clone(), existing, outdated]),
            2
        );
        assert_eq!(App::bundled_selection(&[missing]), 0);
        assert_eq!(App::bundled_selection(&[]), 0);
    }

    #[test]
    fn bundled_enter_installs_updates_and_refuses_current() {
        use crate::bundled::{BundledStatus, SKILLS};
        let dir = tempfile::tempdir().unwrap();

        let missing_root = dir.path().join("missing-skills");
        let mut app = app_with_sources(dir.path());
        app.mode = Mode::Bundled;
        app.bundled = Some(BundledState {
            destinations: vec![test_destination(&missing_root, BundledStatus::Missing)],
            selected: 0,
            error: None,
        });
        app.on_key(key(KeyCode::Enter));
        assert!(app.bundled.is_none());
        assert_eq!(app.mode, Mode::Normal);
        for skill in SKILLS {
            let path = missing_root.join(skill.name).join("SKILL.md");
            assert_eq!(fs::read_to_string(&path).unwrap(), skill.content);
        }

        let outdated_root = dir.path().join("outdated-skills");
        for skill in SKILLS {
            bundled::install(skill, &outdated_root, false).unwrap();
        }
        let stale = outdated_root.join(SKILLS[0].name).join("SKILL.md");
        fs::write(&stale, "old").unwrap();
        assert_eq!(
            bundled::destination_bundle_status(&outdated_root),
            BundledStatus::Outdated
        );
        let mut app = app_with_sources(dir.path());
        app.mode = Mode::Bundled;
        app.bundled = Some(BundledState {
            destinations: vec![test_destination(&outdated_root, BundledStatus::Outdated)],
            selected: 0,
            error: None,
        });
        app.on_key(key(KeyCode::Enter));
        assert!(app.bundled.is_none());
        for skill in SKILLS {
            let path = outdated_root.join(skill.name).join("SKILL.md");
            assert_eq!(fs::read_to_string(&path).unwrap(), skill.content);
        }

        let current_root = dir.path().join("current-skills");
        for skill in SKILLS {
            bundled::install(skill, &current_root, false).unwrap();
        }
        assert_eq!(
            bundled::destination_bundle_status(&current_root),
            BundledStatus::Current
        );
        let mut app = app_with_sources(dir.path());
        app.mode = Mode::Bundled;
        app.bundled = Some(BundledState {
            destinations: vec![test_destination(&current_root, BundledStatus::Current)],
            selected: 0,
            error: None,
        });
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Bundled);
        let state = app.bundled.as_ref().unwrap();
        assert!(
            state
                .error
                .as_deref()
                .is_some_and(|error| error.contains("press f"))
        );
        for skill in SKILLS {
            let path = current_root.join(skill.name).join("SKILL.md");
            fs::write(&path, "changed").unwrap();
        }
        app.on_key(key(KeyCode::Char('f')));
        assert!(app.bundled.is_none());
        for skill in SKILLS {
            let path = current_root.join(skill.name).join("SKILL.md");
            assert_eq!(fs::read_to_string(&path).unwrap(), skill.content);
        }
    }

    #[test]
    fn sources_tab_hides_missing_labeled_sources_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing");
        fs::create_dir_all(&existing).unwrap();
        let missing_labeled = dir.path().join("missing-labeled");
        let missing_custom = dir.path().join("missing-custom");
        let mut labeled_missing =
            Source::new(Kind::Skill, missing_labeled.to_string_lossy().into_owned());
        labeled_missing.label = Some("Claude Code".into());
        let mut labeled_existing =
            Source::new(Kind::Skill, existing.to_string_lossy().into_owned());
        labeled_existing.label = Some("OMP".into());
        let custom_missing =
            Source::new(Kind::Skill, missing_custom.to_string_lossy().into_owned());

        let cfg = Config {
            sources: vec![labeled_missing, labeled_existing, custom_missing],
            ..Config::default()
        };
        let configured = cfg.sources.len();
        let mut app = App::new(
            cfg,
            dir.path().join("config.toml"),
            Vec::new(),
            String::new(),
        );

        let missing_labeled_path = missing_labeled.to_string_lossy().into_owned();
        let missing_custom_path = missing_custom.to_string_lossy().into_owned();
        let existing_path = existing.to_string_lossy().into_owned();
        app.on_key(key(KeyCode::Char('6')));
        let paths: Vec<_> = app.source_rows().into_iter().map(|row| row.path).collect();
        assert_eq!(paths.len(), 2);
        assert!(paths.iter().any(|path| path == &existing_path));
        assert!(paths.iter().any(|path| path == &missing_custom_path));
        assert!(!paths.iter().any(|path| path == &missing_labeled_path));
        assert_eq!(app.source_count(), 2);
        assert_eq!(app.source_total(), 2);
        assert_eq!(app.cfg.sources.len(), configured);

        app.cfg.behavior.show_missing_sources = true;
        assert_eq!(app.source_count(), 3);
        assert_eq!(app.source_total(), 3);
        assert!(
            app.source_rows()
                .iter()
                .any(|row| row.path == missing_labeled_path)
        );
    }

    #[test]
    fn rename_key_and_command_move_selected_asset() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join("skills/deploy");
        create_skill(&skill_dir, "deploy");
        let mut app = app_with_sources(dir.path());
        app.data_dir = dir.path().join("data");
        app.on_key(key(KeyCode::Char('r')));
        assert_eq!(app.mode, Mode::Command);
        assert_eq!(app.input.value, "rename ");
        type_text(&mut app, "Deploy Service");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        assert!(!skill_dir.exists());
        let renamed_dir = dir.path().join("skills/deploy-service");
        let document = fs::read_to_string(renamed_dir.join("SKILL.md")).unwrap();
        assert!(document.contains("name: deploy-service"), "{document}");
        assert_eq!(app.current().unwrap().name, "deploy-service");
        let history = history::list(
            &app.data_dir.join("history"),
            &renamed_dir.join("SKILL.md"),
            true,
        )
        .unwrap();
        assert!(!history.is_empty());
    }

    #[test]
    fn delete_confirmation_moves_to_trash() {
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join("agents");
        fs::create_dir_all(&agents).unwrap();
        let path = agents.join("victim.md");
        fs::write(&path, "---\nname: victim\ndescription: x\n---\n").unwrap();
        let mut app = app_with_sources(dir.path());
        app.data_dir = dir.path().join("data");
        app.on_key(key(KeyCode::Char('d')));
        assert_eq!(app.mode, Mode::Confirm);
        app.on_key(key(KeyCode::Char('y')));
        assert_eq!(app.mode, Mode::Normal);
        assert!(!path.exists());
        assert!(app.assets.is_empty());
    }

    fn wait_for_background(app: &mut App) {
        for _ in 0..1000 {
            app.tick();
            if app.background.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("background job did not finish");
    }

    #[test]
    fn source_picker_hides_missing_labeled_sources() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing");
        fs::create_dir_all(&existing).unwrap();
        let mut hidden = Source::new(
            Kind::Skill,
            dir.path().join("missing").to_string_lossy().into_owned(),
        );
        hidden.label = Some("Claude Code".into());
        let mut cfg = Config {
            sources: vec![
                hidden,
                Source::new(Kind::Skill, existing.to_string_lossy().into_owned()),
            ],
            ..Config::default()
        };

        let mut picker = SourcePicker::default();
        picker.rebuild(&cfg, Kind::Skill, None);
        assert_eq!(picker.options.len(), 1);
        assert_eq!(
            cfg.sources[picker.options[0]].path,
            existing.to_string_lossy()
        );
        assert_eq!(Form::new(&cfg, Kind::Skill).picker.options.len(), 1);
        assert_eq!(InstallForm::new(&cfg, Kind::Skill).picker.options.len(), 1);
        assert_eq!(ImportForm::new(&cfg, Kind::Skill).picker.options.len(), 1);

        cfg.behavior.show_missing_sources = true;
        picker.rebuild(&cfg, Kind::Skill, None);
        assert_eq!(picker.options.len(), 2);
    }

    #[test]
    fn install_form_all_sources_gathers_visible_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("skills-a");
        let root_b = dir.path().join("skills-b");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();
        let mut hidden = Source::new(
            Kind::Skill,
            dir.path().join("missing").to_string_lossy().into_owned(),
        );
        hidden.label = Some("Hidden".into());
        let cfg = Config {
            sources: vec![
                Source::new(Kind::Skill, root_a.to_string_lossy().into_owned()),
                Source::new(Kind::Skill, root_b.to_string_lossy().into_owned()),
                hidden,
            ],
            ..Config::default()
        };
        let mut app = App::new(
            cfg,
            dir.path().join("config.toml"),
            Vec::new(),
            String::new(),
        );
        app.on_key(key(KeyCode::Char('i')));
        assert_eq!(app.mode, Mode::Install);
        type_text(&mut app, "owner/repo");
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.install.as_ref().unwrap().focus, InstallField::Source);

        app.on_key(key(KeyCode::Char('a')));
        assert!(app.install.as_ref().unwrap().all_sources);
        app.on_key(key(KeyCode::Char('A')));
        assert!(!app.install.as_ref().unwrap().all_sources);
        app.on_key(key(KeyCode::Char('a')));
        assert!(app.install.as_ref().unwrap().all_sources);
        assert_eq!(
            app.visible_sources(Kind::Skill)
                .iter()
                .map(|source| source.path.clone())
                .collect::<Vec<_>>(),
            vec![
                root_a.to_string_lossy().into_owned(),
                root_b.to_string_lossy().into_owned()
            ]
        );

        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        match app.take_effect() {
            Some(Effect::Install(request)) => assert_eq!(request.dest, root_a),
            other => panic!("expected install effect, got {other:?}"),
        }
        assert_eq!(app.pending_install_dests, vec![root_a, root_b]);
    }

    #[test]
    fn import_form_all_sources_imports_to_each_visible_source() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("skills-a");
        let root_b = dir.path().join("skills-b");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();
        let incoming = dir.path().join("incoming").join("fresh");
        fs::create_dir_all(&incoming).unwrap();
        fs::write(
            incoming.join("SKILL.md"),
            "---\nname: fresh\ndescription: Fresh imported skill\n---\n\nUse fresh carefully.\n",
        )
        .unwrap();
        let hidden_missing = dir.path().join("missing");
        let mut hidden = Source::new(Kind::Skill, hidden_missing.to_string_lossy().into_owned());
        hidden.label = Some("Hidden".into());
        let cfg = Config {
            sources: vec![
                Source::new(Kind::Skill, root_a.to_string_lossy().into_owned()),
                Source::new(Kind::Skill, root_b.to_string_lossy().into_owned()),
                hidden,
            ],
            ..Config::default()
        };
        let mut app = App::new(
            cfg,
            dir.path().join("config.toml"),
            Vec::new(),
            String::new(),
        );
        app.data_dir = dir.path().join("data");
        app.run_command(&format!("import {}", incoming.display()));
        assert_eq!(app.mode, Mode::Import);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.import_form.as_ref().unwrap().focus, ImportField::Source);
        app.on_key(key(KeyCode::Char('a')));
        assert!(app.import_form.as_ref().unwrap().all_sources);
        app.on_key(key(KeyCode::Char('A')));
        assert!(!app.import_form.as_ref().unwrap().all_sources);
        app.on_key(key(KeyCode::Char('a')));
        assert!(app.import_form.as_ref().unwrap().all_sources);
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        wait_for_background(&mut app);

        assert!(root_a.join("fresh").join("SKILL.md").is_file());
        assert!(root_b.join("fresh").join("SKILL.md").is_file());
        assert!(!hidden_missing.join("fresh").exists());
        let status = app.status.as_ref().unwrap();
        assert!(status.text.contains("2 imported"), "{}", status.text);
        assert!(status.text.contains("2 destinations"), "{}", status.text);
    }

    #[test]
    fn suggest_command_opens_picker_and_enter_reveals_asset() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("deploy");
        fs::create_dir_all(&skill).unwrap();
        let path = skill.join("SKILL.md");
        fs::write(
            &path,
            "---\nname: deploy\ndescription: Deploy production services safely\n---\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());
        app.query = "no-such-asset".into();
        app.recompute();
        assert!(app.filtered.is_empty());

        app.run_command("suggest deploy production services");
        assert_eq!(app.mode, Mode::Picker);
        let picker = app.picker.as_ref().unwrap();
        assert!(!picker.items.is_empty());
        assert_eq!(picker.items[picker.selected].path, path);
        assert!(picker.items[0].label.contains("deploy"));
        assert!(picker.items[0].label.contains(&path.display().to_string()));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Up));
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.picker.is_none());

        app.run_command("suggest deploy production services");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.picker.is_none());
        assert!(app.query.is_empty());
        assert_eq!(app.current().unwrap().path, path);
    }

    #[test]
    fn duplicates_command_opens_picker_and_reports_empty() {
        let dir = tempfile::tempdir().unwrap();
        let mut empty = app_with_sources(dir.path());
        empty.run_command("duplicates");
        assert_eq!(empty.mode, Mode::Normal);
        assert!(empty.picker.is_none());
        assert!(empty.status.as_ref().unwrap().text.contains("No duplicate"));

        let root_a = dir.path().join("agents-a");
        let root_b = dir.path().join("agents-b");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();
        let content = "---\nname: dup\ndescription: Duplicate agent\n---\n";
        let path_a = root_a.join("dup.md");
        let path_b = root_b.join("dup.md");
        fs::write(&path_a, content).unwrap();
        fs::write(&path_b, content).unwrap();
        let cfg = Config {
            sources: vec![
                Source::new(Kind::Agent, root_a.to_string_lossy().into_owned()),
                Source::new(Kind::Agent, root_b.to_string_lossy().into_owned()),
            ],
            ..Config::default()
        };
        let mut app = App::new(
            cfg,
            dir.path().join("config.toml"),
            Vec::new(),
            String::new(),
        );
        app.run_command("duplicates");
        assert_eq!(app.mode, Mode::Picker);
        let picker = app.picker.as_ref().unwrap();
        assert_eq!(picker.items.len(), 2);
        assert!(
            picker
                .items
                .iter()
                .any(|item| item.label.contains("group 1"))
        );
        assert!(picker.items.iter().any(|item| item.label.contains("agent")));
        assert!(picker.items.iter().any(|item| item.label.contains("dup")));
        assert!(
            picker
                .items
                .iter()
                .any(|item| { item.label.contains(&path_a.display().to_string()) })
        );
        assert!(
            picker
                .items
                .iter()
                .any(|item| { item.label.contains(&path_b.display().to_string()) })
        );
        let expected = picker.items[picker.selected].path.clone();
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.picker.is_none());
        assert_eq!(app.current().unwrap().path, expected);
    }

    #[test]
    fn sync_command_copies_skill_to_other_visible_roots_and_skips_same_root() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("skills-a");
        let root_b = dir.path().join("skills-b");
        let root_c = dir.path().join("skills-c");
        fs::create_dir_all(&root_b).unwrap();
        fs::create_dir_all(&root_c).unwrap();
        let skill_content =
            "---\nname: deploy\ndescription: Deploy skill\n---\n\nDeploy the service.\n";
        for root in [&root_a, &root_c] {
            let dir = root.join("deploy");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("SKILL.md"), skill_content).unwrap();
        }
        let hidden_missing = dir.path().join("missing");
        let mut hidden = Source::new(Kind::Skill, hidden_missing.to_string_lossy().into_owned());
        hidden.label = Some("Hidden".into());
        let cfg = Config {
            sources: vec![
                Source::new(Kind::Skill, root_a.to_string_lossy().into_owned()),
                Source::new(Kind::Skill, root_b.to_string_lossy().into_owned()),
                Source::new(Kind::Skill, root_c.to_string_lossy().into_owned()),
                hidden,
            ],
            ..Config::default()
        };
        let mut app = App::new(
            cfg,
            dir.path().join("config.toml"),
            Vec::new(),
            String::new(),
        );
        app.data_dir = dir.path().join("data");
        let source_path = root_a.join("deploy").join("SKILL.md");
        app.reveal_path(&source_path);
        assert_eq!(app.current().unwrap().path, source_path);

        app.run_command("sync");
        let status = app.status.as_ref().unwrap();
        assert!(status.text.contains("1 synced"), "{}", status.text);
        assert!(status.text.contains("1 skipped"), "{}", status.text);
        assert!(status.text.contains("0 failed"), "{}", status.text);
        assert!(root_b.join("deploy").join("SKILL.md").is_file());
        assert!(source_path.is_file());
        assert!(!hidden_missing.join("deploy").exists());

        app.run_command("sync does-not-exist");
        let status = app.status.as_ref().unwrap();
        assert_eq!(status.level, Level::Error);
        assert!(status.text.contains("No asset matching"));
    }

    #[test]
    fn suggest_reports_no_matches() {
        let dir = tempfile::tempdir().unwrap();
        create_skill(&dir.path().join("skills").join("deploy"), "deploy");
        let mut app = app_with_sources(dir.path());
        app.run_command("suggest zzzzzzz");
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.picker.is_none());
        assert!(app.status.as_ref().unwrap().text.contains("No matching"));
    }
    #[test]
    fn suggest_context_flags_rank_matching_skill_and_label_confidence() {
        let dir = tempfile::tempdir().unwrap();
        let rust_skill = dir.path().join("skills").join("rust-security-review");
        create_skill(&rust_skill, "rust-security-review");
        fs::write(
            rust_skill.join("SKILL.md"),
            "---\nname: rust-security-review\ndescription: Rust security code review for unsafe code\nlanguages: rust\nprinciples: security\nglobs: src/**\n---\n",
        )
        .unwrap();
        let generic = dir.path().join("skills").join("review-helper");
        create_skill(&generic, "review-helper");
        fs::write(
            generic.join("SKILL.md"),
            "---\nname: review-helper\ndescription: General code review helper\n---\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());

        app.run_command(
            "suggest --language rust review --principle=security my code --path src/lib.rs",
        );
        assert_eq!(app.mode, Mode::Picker);
        let picker = app.picker.as_ref().unwrap();
        assert!(picker.title.contains("Suggestions · review"));
        assert_eq!(
            picker.items[picker.selected].path,
            rust_skill.join("SKILL.md")
        );
        let label = &picker.items[picker.selected].label;
        assert!(label.contains("high"), "{label}");
        assert!(label.contains("rust-security-review"), "{label}");
        assert!(
            label.contains(&rust_skill.join("SKILL.md").display().to_string()),
            "{label}"
        );
    }

    #[test]
    fn suggest_context_matches_tags_only_legacy_skill() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("skills").join("legacy-review");
        create_skill(&legacy, "legacy-review");
        fs::write(
            legacy.join("SKILL.md"),
            "---\nname: legacy-review\ndescription: Review helper\ntags: [rust, security]\n---\n",
        )
        .unwrap();
        let generic = dir.path().join("skills").join("review-generic");
        create_skill(&generic, "review-generic");
        fs::write(
            generic.join("SKILL.md"),
            "---\nname: review-generic\ndescription: Review helper\n---\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());

        app.run_command("suggest review my code --language rust --principle security");
        assert_eq!(app.mode, Mode::Picker);
        let picker = app.picker.as_ref().unwrap();
        assert_eq!(picker.items[picker.selected].path, legacy.join("SKILL.md"));

        app.run_command("suggest --changed review my code");
        assert_eq!(app.mode, Mode::Picker);
        assert!(
            app.picker
                .as_ref()
                .unwrap()
                .title
                .contains("Suggestions · review my code")
        );
    }

    #[test]
    fn suggest_reports_usage_on_missing_flag_value_or_prompt() {
        let dir = tempfile::tempdir().unwrap();
        create_skill(&dir.path().join("skills").join("deploy"), "deploy");
        let mut app = app_with_sources(dir.path());

        for command in [
            "suggest --language",
            "suggest --principle",
            "suggest --path",
            "suggest --language= review my code",
            "suggest --changed",
        ] {
            app.run_command(command);
            assert_eq!(app.mode, Mode::Normal, "{command}");
            assert!(app.picker.is_none(), "{command}");
            let status = app.status.as_ref().unwrap();
            assert_eq!(status.level, Level::Error, "{command}");
            assert!(
                status.text.contains(":suggest [--changed]"),
                "{command}: {}",
                status.text
            );
        }
    }

    fn fake_background(app: &mut App, label: &str) {
        let (_sender, receiver) = mpsc::channel();
        app.background = Some(BackgroundJob {
            receiver,
            label: label.into(),
            started: Instant::now(),
        });
    }

    #[test]
    fn deleting_bundle_moves_or_removes_whole_skill_directory() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        fs::create_dir_all(skill.join("scripts")).unwrap();
        let path = skill.join("SKILL.md");
        fs::write(&path, "---\nname: demo\ndescription: Demo\n---\n").unwrap();
        fs::write(skill.join("scripts/run.sh"), "echo hi\n").unwrap();

        let mut app = app_with_sources(dir.path());
        app.data_dir = dir.path().join("data");
        assert_eq!(app.current().unwrap().path, path);
        assert!(
            history::list(&app.data_dir.join("history"), &path, true)
                .unwrap()
                .is_empty()
        );

        app.on_key(key(KeyCode::Char('d')));
        assert_eq!(app.mode, Mode::Confirm);
        app.on_key(key(KeyCode::Char('y')));
        assert!(!skill.exists(), "whole skill directory should be moved");
        assert!(!skill.join("scripts/run.sh").exists());
        assert!(app.assets.is_empty());
        let entries = history::list(&app.data_dir.join("history"), &path, true).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0]
                .files
                .iter()
                .any(|file| file.path.ends_with("scripts/run.sh"))
        );
        let mut trashed_bundle = None;
        for stamp in fs::read_dir(app.data_dir.join("trash")).unwrap() {
            for entry in fs::read_dir(stamp.unwrap().path()).unwrap() {
                let entry = entry.unwrap();
                if entry.file_name() == "demo" {
                    trashed_bundle = Some(entry.path());
                }
            }
        }
        let trashed_bundle = trashed_bundle.expect("bundle directory should be in trash");
        assert!(trashed_bundle.is_dir());
        assert!(trashed_bundle.join("scripts/run.sh").is_file());

        let direct = dir.path().join("skills").join("direct");
        fs::create_dir_all(direct.join("nested")).unwrap();
        let direct_path = direct.join("SKILL.md");
        fs::write(
            &direct_path,
            "---\nname: direct\ndescription: Direct\n---\n",
        )
        .unwrap();
        fs::write(direct.join("nested/data.txt"), "x").unwrap();
        let mut app = app_with_sources(dir.path());
        app.data_dir = dir.path().join("data2");
        app.cfg.behavior.trash = false;
        app.cfg.behavior.confirm_delete = false;
        app.reveal_path(&direct_path);
        assert_eq!(app.current().unwrap().path, direct_path);
        app.on_key(key(KeyCode::Char('d')));
        assert_eq!(app.mode, Mode::Normal);
        assert!(!direct.exists(), "whole skill directory should be removed");
        assert!(app.assets.is_empty());
    }

    #[test]
    fn background_job_blocks_conflicting_operations() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        create_skill(&skill, "demo");
        let path = skill.join("SKILL.md");
        let mut app = app_with_sources(dir.path());
        app.data_dir = dir.path().join("data");

        fake_background(&mut app, "importing");
        app.on_key(key(KeyCode::Char('e')));
        assert!(app.effects.is_empty());
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.editor.is_none());
        assert!(app.status.as_ref().unwrap().text.contains("still running"));
        app.background = None;

        fake_background(&mut app, "importing");
        app.on_key(key(KeyCode::Char('i')));
        assert_eq!(app.mode, Mode::Install);
        type_text(&mut app, "owner/repo");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Install);
        assert_eq!(app.assets.len(), 1);
        assert!(
            app.install
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .is_some_and(|error| error.contains("still running"))
        );
        assert!(app.effects.is_empty());
        assert!(app.status.as_ref().unwrap().text.contains("still running"));
        app.mode = Mode::Normal;
        app.install = None;
        app.background = None;

        fake_background(&mut app, "importing");
        app.on_key(key(KeyCode::Char('d')));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.confirm.is_none());
        assert!(path.exists());
        let label = app.current().unwrap().name.clone();
        app.perform_delete(&path, &label);
        assert!(path.exists());
        assert_eq!(app.assets.len(), 1);
        assert!(app.status.as_ref().unwrap().text.contains("still running"));
        app.background = None;

        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Edit);
        app.on_key(key(KeyCode::Char('X')));
        assert!(app.editor.as_ref().unwrap().dirty);
        fake_background(&mut app, "importing");
        app.on_key(ctrl(KeyCode::Char('s')));
        assert!(app.editor.as_ref().unwrap().dirty);
        assert!(!app.saving);
        assert_eq!(app.background.as_ref().unwrap().label, "importing");
        assert!(app.status.as_ref().unwrap().text.contains("still running"));
        app.background = None;
        app.editor = None;
        app.discard_prompt = false;
        app.mode = Mode::Normal;

        fake_background(&mut app, "importing");
        app.run_command("sync");
        assert!(app.status.as_ref().unwrap().text.contains("still running"));

        app.mode = Mode::History;
        app.history_view = Some(HistoryState {
            label: "demo".into(),
            path: path.clone(),
            bundle: true,
            entries: Vec::new(),
            selected: 0,
            confirm_restore: false,
        });
        app.on_key(key(KeyCode::Char('r')));
        assert!(app.history_view.as_ref().unwrap().confirm_restore);
        app.on_key(key(KeyCode::Char('y')));
        assert!(app.history_view.is_some());
        assert!(app.background.is_some());
        assert!(app.status.as_ref().unwrap().text.contains("still running"));
        app.mode = Mode::Normal;
        app.history_view = None;
        app.background = None;

        fake_background(&mut app, "importing");
        app.on_key(key(KeyCode::Char('a')));
        type_text(&mut app, "fresh");
        app.on_key(key(KeyCode::Tab));
        type_text(&mut app, "Fresh skill");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Form);
        assert!(
            app.form
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .is_some_and(|error| error.contains("still running"))
        );
        assert!(!dir.path().join("skills").join("fresh").exists());
    }

    #[test]
    fn keymap_rejects_conflicting_and_reserved_bindings() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.toml"),
            "[behavior]\nscan_depth = 2\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());
        assert_eq!(app.keys.keys_for(Action::Quit).as_deref(), Some("q"));

        let error = app.apply_key_change(Action::Quit, Some("j")).unwrap_err();
        assert!(error.contains("down"), "{error}");
        assert_eq!(app.keys.keys_for(Action::Quit).as_deref(), Some("q"));
        assert_eq!(app.cfg.keys.get("quit").map(String::as_str), Some("q"));
        assert!(!config::keys_path(&app.config_path).exists());

        for sequence in [
            "esc",
            "backspace",
            "ctrl-c",
            "left",
            "right",
            "up",
            "down",
            "home",
            "end",
            "pageup",
            "pagedown",
            "ctrl-left",
            "ctrl-right",
        ] {
            let error = app
                .apply_key_change(Action::Lint, Some(sequence))
                .unwrap_err();
            assert!(error.contains("reserved"), "{sequence}: {error}");
        }
        assert_eq!(app.keys.keys_for(Action::Lint).as_deref(), Some("L"));
        assert!(!config::keys_path(&app.config_path).exists());

        let error = app.apply_key_change(Action::Quit, Some("g")).unwrap_err();
        assert!(error.contains("prefix"), "{error}");
        assert!(!config::keys_path(&app.config_path).exists());

        app.apply_key_change(Action::Quit, Some("X")).unwrap();
        assert_eq!(app.keys.keys_for(Action::Quit).as_deref(), Some("X"));
        assert!(config::keys_path(&app.config_path).exists());
    }

    #[test]
    fn keymap_editor_surfaces_conflict_error_without_persisting() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.toml"),
            "[behavior]\nscan_depth = 2\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Char('g')));
        app.on_key(key(KeyCode::Char('k')));
        assert_eq!(app.mode, Mode::Keymap);
        app.on_key(key(KeyCode::Enter));
        assert!(app.keymap_editor.as_ref().unwrap().capturing);
        app.on_key(key(KeyCode::Char('j')));
        let editor = app.keymap_editor.as_ref().unwrap();
        assert!(!editor.capturing);
        assert!(
            editor
                .error
                .as_deref()
                .is_some_and(|error| error.contains("down"))
        );
        assert_eq!(app.keys.keys_for(Action::Quit).as_deref(), Some("q"));
        assert!(!config::keys_path(&app.config_path).exists());
        assert_eq!(app.status.as_ref().unwrap().level, Level::Error);
    }

    #[test]
    fn reveal_path_switches_view_and_sources_guard_asset_actions() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        create_skill(&skill, "demo");
        let agents = dir.path().join("agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("reviewer.md"),
            "---\nname: reviewer\ndescription: Reviews\n---\n",
        )
        .unwrap();
        let mut app = app_with_sources(dir.path());
        app.data_dir = dir.path().join("data");

        app.query = "reviewer".into();
        app.recompute();
        app.run_command("sources");
        assert_eq!(app.view, View::Sources);
        app.focus = Focus::Preview;
        let target = skill.join("SKILL.md");
        app.reveal_path(&target);
        assert_eq!(app.view, View::Assets);
        assert_eq!(app.focus, Focus::List);
        assert!(app.query.is_empty());
        assert_eq!(app.kind_filter, None);
        assert_eq!(app.current().unwrap().path, target);

        app.run_command("sources");
        assert_eq!(app.view, View::Sources);
        let before = app.current().map(|asset| asset.path.clone());
        for code in [
            KeyCode::Char('L'),
            KeyCode::Char('H'),
            KeyCode::Char('x'),
            KeyCode::Char('d'),
            KeyCode::Char('e'),
            KeyCode::Enter,
        ] {
            app.on_key(key(code));
            assert_eq!(app.mode, Mode::Normal, "{code:?}");
            assert!(app.lint_view.is_none(), "{code:?}");
            assert!(app.history_view.is_none(), "{code:?}");
            assert!(app.confirm.is_none(), "{code:?}");
            assert!(app.editor.is_none(), "{code:?}");
            assert!(app.background.is_none(), "{code:?}");
            assert!(app.install.is_none(), "{code:?}");
            assert!(app.effects.is_empty(), "{code:?}");
        }
        for command in ["lint", "history", "export", "inline", "sync"] {
            app.run_command(command);
            assert_eq!(app.mode, Mode::Normal, "{command}");
            assert!(app.lint_view.is_none(), "{command}");
            assert!(app.history_view.is_none(), "{command}");
            assert!(app.editor.is_none(), "{command}");
            assert!(app.background.is_none(), "{command}");
            assert!(app.effects.is_empty(), "{command}");
        }
        assert_eq!(app.current().map(|asset| asset.path.clone()), before);
        assert_eq!(app.view, View::Sources);
    }

    #[test]
    fn lint_scroll_recovers_from_bottom_and_clamps() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_sources(dir.path());
        app.lint_max_scroll = 20;
        app.lint_view = Some(LintState {
            label: "skill demo".into(),
            diagnostics: Vec::new(),
            scroll: 0,
        });
        app.mode = Mode::Lint;
        app.on_key(key(KeyCode::Char('G')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, u16::MAX);
        app.on_key(key(KeyCode::Char('k')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, 19);
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, 20);
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, 20);
    }

    #[test]
    fn paste_during_discard_prompt_does_not_mutate_editor() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        fs::create_dir_all(&skill).unwrap();
        let path = skill.join("SKILL.md");
        let original = "---\nname: demo\ndescription: Demo\n---\n";
        fs::write(&path, original).unwrap();
        let mut app = app_with_sources(dir.path());
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Char('Y')));
        let before = app.editor.as_ref().unwrap().textarea.lines().join("\n");
        app.on_key(key(KeyCode::Esc));
        assert!(app.discard_prompt);
        app.on_paste("PASTED");
        let after = app.editor.as_ref().unwrap().textarea.lines().join("\n");
        assert_eq!(after, before);
        assert!(app.editor.as_ref().unwrap().dirty);
        assert!(app.discard_prompt);
        assert_eq!(app.mode, Mode::Edit);
        app.on_key(key(KeyCode::Char('n')));
        assert!(!app.discard_prompt);
        app.on_paste("Z");
        let pasted = app.editor.as_ref().unwrap().textarea.lines().join("\n");
        assert_ne!(pasted, before);
        assert!(pasted.contains('Z'));
    }
}
