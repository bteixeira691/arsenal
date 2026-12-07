use super::*;

impl App {
    pub(super) fn run_action(&mut self, action: Action) {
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
                if self.view == View::Assets
                    && let Some(asset) = self.current()
                {
                    self.effects.push(Effect::EditAsset {
                        path: asset.path.clone(),
                        line: 1,
                    });
                }
            }
            Action::Delete => {
                if self.view == View::Assets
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
}
