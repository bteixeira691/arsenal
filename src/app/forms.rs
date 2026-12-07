use crossterm::event::{KeyCode, KeyEvent};

use crate::asset;
use crate::config;
use crate::keys::{Action, Chord, Keymap};

use super::*;

impl App {
    pub(super) fn on_import(&mut self, key: KeyEvent) {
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
        let Some(source) = form.source(&self.cfg).cloned() else {
            form.error = Some("choose a destination".into());
            self.import_form = Some(form);
            return;
        };
        if self.busy() {
            form.error = Some("another operation is still running".into());
            self.import_form = Some(form);
            return;
        }
        let kind = form.kind;
        let conflict = form.conflict;
        let source_path = config::expand_path(&input);
        let display_path = source_path.display().to_string();
        let lint_cfg = self.cfg.lint.clone();
        let history_cfg = self.cfg.history.clone();
        let history_root = self.data_dir.join("history");
        let trash = self.data_dir.clone();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result = transfer::import_path(
                &source_path,
                kind,
                &source,
                conflict,
                false,
                false,
                &lint_cfg,
                &history_cfg,
                &history_root,
                &trash,
            )
            .map_err(|error| format!("{error:#}"));
            let _ = sender.send(BackgroundResult::Import(result));
        });
        self.mode = Mode::Normal;
        self.background = Some(BackgroundJob {
            receiver,
            label: "importing".into(),
            started: Instant::now(),
        });
        self.set_status(format!("Importing {display_path}"), Level::Info);
    }
    pub(super) fn on_form(&mut self, key: KeyEvent) {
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
    pub(super) fn on_install(&mut self, key: KeyEvent) {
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
        form.error = None;
        let url = form.url.value.trim().to_string();
        if url.is_empty() {
            form.error = Some("repository URL is required".into());
            form.focus = InstallField::Url;
            self.install = Some(form);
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
            form.focus = InstallField::Source;
            self.install = Some(form);
            return;
        };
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
        self.set_status("Installing from git…", Level::Info);
        self.effects.push(Effect::Install(request));
    }

    pub(super) fn on_source(&mut self, key: KeyEvent) {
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

    pub(super) fn on_keymap(&mut self, key: KeyEvent) {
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
                    Err(error) => editor.error = Some(error),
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
                    Err(error) => editor.error = Some(error),
                }
            }
            _ => {}
        }
        self.keymap_editor = Some(editor);
    }
    fn apply_key_change(&mut self, action: Action, sequence: Option<&str>) -> Result<(), String> {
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

    fn submit_form(&mut self) {
        let Some(mut form) = self.form.take() else {
            return;
        };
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
}
