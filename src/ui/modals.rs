use super::*;

pub(super) fn discard_modal(f: &mut Frame, area: Rect, theme: &ResolvedTheme) {
    let width = (area.width.saturating_sub(4)).min(58);
    let height = 7.min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.warning))
        .title(Span::styled(
            " Unsaved changes ",
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let lines = vec![
        Line::from(Span::styled(
            "Discard edits to this document?",
            Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                " y ",
                Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
            ),
            Span::styled("discard", Style::new().fg(theme.muted)),
            Span::styled(
                "    n ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("keep editing", Style::new().fg(theme.muted)),
        ]),
    ];
    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

pub(super) fn form_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(form) = &app.form else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(76);
    let height = 10.min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            format!(" New {} ", form.kind.as_str()),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let label = Style::new().fg(theme.muted);
    let mut lines: Vec<Line<'static>> = Vec::new();

    let mut kind_spans = vec![Span::styled(format!("{:<12}", "kind"), label)];
    let kind_value = if form.focus == FormField::Kind {
        Span::styled(
            format!("‹ {} ›", form.kind.as_str()),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            form.kind.as_str().to_string(),
            Style::new().fg(Color::Reset),
        )
    };
    kind_spans.push(kind_value);
    lines.push(Line::from(kind_spans));

    lines.push(text_field_line(
        "name",
        &form.name,
        form.focus == FormField::Name,
        theme,
    ));
    lines.push(text_field_line(
        "description",
        &form.description,
        form.focus == FormField::Description,
        theme,
    ));

    let mut source_spans = vec![Span::styled(format!("{:<12}", "source"), label)];
    let source_value = if form.picker.pos.is_some() {
        form.source(&app.cfg)
            .map(|source| source.display())
            .unwrap_or_else(|| "— no source configured —".to_string())
    } else if form.picker.options.is_empty() {
        "— no source configured —".to_string()
    } else {
        "choose integration".to_string()
    };
    let source_width = inner.width.saturating_sub(13) as usize;
    let source_value = truncate_width(&source_value, source_width);
    if form.focus == FormField::Source {
        source_spans.push(Span::styled(
            format!("‹ {source_value} ›"),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    } else {
        source_spans.push(Span::styled(source_value, Style::new().fg(Color::Reset)));
    }
    lines.push(Line::from(source_spans));

    lines.push(Line::from(""));
    let error = form
        .error
        .clone()
        .unwrap_or_else(|| "enter creates the file; tab cycles fields".into());
    lines.push(Line::from(Span::styled(
        error,
        Style::new()
            .fg(if form.error.is_some() {
                theme.error
            } else {
                theme.muted
            })
            .add_modifier(if form.error.is_some() {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
    )));

    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

pub(super) fn install_progress_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(job) = &app.install_job else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(78);
    let height = 10.min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            " Installing from git ",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let [target_area, gauge_area, detail_area, footer_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    let target = truncate_width(&job.target, inner.width as usize);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            target,
            Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
        ))),
        target_area,
    );

    let (ratio, phase) = match job.progress.phase {
        Phase::Clone => {
            let ratio = job
                .progress
                .percent
                .map(|percent| f64::from(percent) / 100.0 * 0.8)
                .unwrap_or(0.0);
            (ratio, "cloning")
        }
        Phase::Resolve => (0.82, "locating asset"),
        Phase::Copy => (0.92, "copying files"),
        Phase::Done => (1.0, "complete"),
    };
    let spinner = ["|", "/", "-", "\\"][job.spinner % 4];
    let label = if let Some(percent) = job.progress.percent {
        format!("{:>3.0}%  {phase} ({percent}% clone)", ratio * 100.0)
    } else {
        format!("{spinner}  {phase}")
    };
    let gauge = Gauge::default()
        .gauge_style(Style::new().fg(theme.accent))
        .style(Style::new().fg(theme.border))
        .ratio(ratio.clamp(0.0, 1.0))
        .label(label);
    f.render_widget(gauge, gauge_area);

    let detail = truncate_width(&job.progress.detail, inner.width as usize);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            detail,
            Style::new().fg(theme.muted),
        ))),
        detail_area,
    );
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(
                "esc cancel · {}s elapsed · clone runs in the background",
                job.elapsed().as_secs()
            ),
            Style::new().fg(theme.border),
        ))),
        footer_area,
    );
}

pub(super) fn install_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(form) = &app.install else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(78);
    let height = 11.min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            " Install from git ",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let label = Style::new().fg(theme.muted);
    let field_width = inner.width.saturating_sub(11) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    let mut url_spans = vec![Span::styled(format!("{:<10}", "url"), label)];
    if form.focus == InstallField::Url {
        url_spans.extend(input_spans_clipped(&form.url, theme, field_width));
    } else if form.url.value.is_empty() {
        url_spans.push(Span::styled(
            "https://github.com/owner/repo or tree URL",
            Style::new().fg(theme.border),
        ));
    } else {
        url_spans.push(Span::styled(
            truncate_width(&form.url.value, field_width),
            Style::new().fg(Color::Reset),
        ));
    }
    lines.push(Line::from(url_spans));

    let mut kind_spans = vec![Span::styled(format!("{:<10}", "kind"), label)];
    if form.focus == InstallField::Kind {
        kind_spans.push(Span::styled(
            format!("‹ {} ›", form.kind.as_str()),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    } else {
        kind_spans.push(Span::styled(
            form.kind.as_str().to_string(),
            Style::new().fg(Color::Reset),
        ));
    }
    lines.push(Line::from(kind_spans));

    let source_value = if form.picker.pos.is_some() {
        form.source(&app.cfg)
            .map(|source| source.display())
            .unwrap_or_else(|| "— no source configured for this kind —".to_string())
    } else if form.picker.options.is_empty() {
        "— no source configured for this kind —".to_string()
    } else {
        "choose integration".to_string()
    };
    let source_value = truncate_width(&source_value, field_width);
    let mut source_spans = vec![Span::styled(format!("{:<10}", "source"), label)];
    if form.focus == InstallField::Source {
        source_spans.push(Span::styled(
            format!("‹ {source_value} ›"),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    } else {
        source_spans.push(Span::styled(source_value, Style::new().fg(Color::Reset)));
    }
    lines.push(Line::from(source_spans));

    let mut name_spans = vec![Span::styled(format!("{:<10}", "name"), label)];
    if form.focus == InstallField::Name {
        name_spans.extend(input_spans_clipped(&form.name, theme, field_width));
    } else if form.name.value.is_empty() {
        name_spans.push(Span::styled(
            "default: repository or directory name",
            Style::new().fg(theme.border),
        ));
    } else {
        name_spans.push(Span::styled(
            truncate_width(&form.name.value, field_width),
            Style::new().fg(Color::Reset),
        ));
    }
    lines.push(Line::from(name_spans));

    lines.push(Line::from(""));
    let message = form
        .error
        .clone()
        .unwrap_or_else(|| "clones to a temp dir, copies only the selected asset".into());
    lines.push(Line::from(Span::styled(
        message,
        Style::new()
            .fg(if form.error.is_some() {
                theme.error
            } else {
                theme.muted
            })
            .add_modifier(if form.error.is_some() {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
    )));

    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

pub(super) fn source_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(form) = &app.source_form else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(76);
    let height = 9.min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            " Add source folder ",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let label = Style::new().fg(theme.muted);
    let field_width = inner.width.saturating_sub(10) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    let mut path_spans = vec![Span::styled(format!("{:<10}", "path"), label)];
    if form.focus == SourceField::Path {
        path_spans.extend(input_spans_clipped(&form.path, theme, field_width));
    } else if form.path.value.is_empty() {
        path_spans.push(Span::styled(
            "~/extra-skills or /absolute/path",
            Style::new().fg(theme.border),
        ));
    } else {
        path_spans.push(Span::styled(
            truncate_width(&form.path.value, field_width),
            Style::new().fg(Color::Reset),
        ));
    }
    lines.push(Line::from(path_spans));

    let mut kind_spans = vec![Span::styled(format!("{:<10}", "kind"), label)];
    if form.focus == SourceField::Kind {
        kind_spans.push(Span::styled(
            format!("‹ {} ›", form.kind.as_str()),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    } else {
        kind_spans.push(Span::styled(
            form.kind.as_str().to_string(),
            Style::new().fg(Color::Reset),
        ));
    }
    lines.push(Line::from(kind_spans));

    lines.push(Line::from(""));
    let message = form
        .error
        .clone()
        .unwrap_or_else(|| "enter adds the folder to config.sources.toml and rescans".into());
    lines.push(Line::from(Span::styled(
        message,
        Style::new()
            .fg(if form.error.is_some() {
                theme.error
            } else {
                theme.muted
            })
            .add_modifier(if form.error.is_some() {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
    )));

    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

pub(super) fn confirm_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(confirm) = &app.confirm else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(64);
    let height = 9.min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.warning))
        .title(Span::styled(
            " Delete asset ",
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let lines = vec![
        Line::from(Span::styled(
            format!("Delete `{}`?", confirm.label),
            Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            truncate_width(&confirm.path.display().to_string(), inner.width as usize),
            Style::new().fg(theme.muted),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                " y ",
                Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
            ),
            Span::styled("delete", Style::new().fg(theme.muted)),
            Span::styled(
                "    n ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("cancel", Style::new().fg(theme.muted)),
        ]),
        Line::from(Span::styled(
            if app.cfg.behavior.trash {
                "moves the file to the arsenal trash directory"
            } else {
                "behavior.trash = false: this unlinks the file"
            },
            Style::new().fg(theme.muted),
        )),
    ];
    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

pub(super) fn keymap_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(editor) = &app.keymap_editor else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(84);
    let height = (area.height.saturating_sub(2)).min(24);
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Line::from(vec![
            Span::styled(
                " Key bindings ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "{}/{} ",
                    editor.selected.min(Action::ALL.len().saturating_sub(1)) + 1,
                    Action::ALL.len()
                ),
                Style::new().fg(theme.muted),
            ),
        ]));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let visible = inner.height.saturating_sub(2).max(1) as usize;
    let start = editor
        .selected
        .saturating_sub(visible / 2)
        .min(Action::ALL.len().saturating_sub(visible));
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (offset, action) in Action::ALL.iter().enumerate().skip(start).take(visible) {
        let index = start + offset;
        let keys = app.keys.display_or_dash(*action);
        let style = if index == editor.selected {
            theme.selection
        } else {
            Style::new().fg(Color::Reset)
        };
        lines.push(Line::from(Span::styled(
            format!(" {:<18} {}", keys, action.label()),
            style,
        )));
    }

    if let Some(error) = &editor.error {
        lines.push(Line::from(Span::styled(
            format!(" {error}"),
            Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
        )));
    } else if editor.capturing {
        let action = Action::ALL[editor.selected.min(Action::ALL.len() - 1)];
        lines.push(Line::from(Span::styled(
            format!(" Press a key for `{}` · esc cancels", action.label()),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            " enter rebind · backspace unbind · r reset · esc close",
            Style::new().fg(theme.muted),
        )));
    }

    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

pub(super) fn help_modal(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
    let width = (area.width.saturating_sub(4)).min(78);
    let height = (area.height.saturating_sub(2)).min(30);
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            " Keymap & commands · j/k scroll ",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for (title, actions) in HELP_GROUPS {
        lines.push(Line::from(Span::styled(
            format!(" {title}"),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        )));
        for action in actions.iter() {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("   {:<18}", help_key_text(app, *action)),
                    Style::new().fg(Color::Reset),
                ),
                Span::styled(action.label(), Style::new().fg(theme.muted)),
            ]));
        }
        lines.push(Line::from(""));
    }

    lines.push(Line::from(Span::styled(
        " Commands",
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
    )));
    for command in [
        ":new <kind>        create a skill, agent, command, rule, or snippet",
        ":install <url>     clone a skill or asset from GitHub",
        ":source <path>     add an extra source folder",
        ":sources           show the sources tab",
        ":keys              edit key bindings",
        ":filter <kind|all> restrict the list",
        ":sort <mode>       kind | name | modified | path",
        ":theme <preset>    dark | light | mono",
        ":content <on|off>  include document bodies in search",
        ":edit  :delete  :yank  :reveal  :rescan  :config  :warnings  :quit",
        ":inline            edit the selected document in-app",
    ] {
        lines.push(Line::from(Span::styled(
            format!("   {command}"),
            Style::new().fg(theme.muted),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(" config  ", Style::new().fg(theme.border)),
        Span::styled(
            app.config_path.display().to_string(),
            Style::new().fg(theme.muted),
        ),
    ]));
    if app.warnings.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(" warnings  ", Style::new().fg(theme.border)),
            Span::styled("none", Style::new().fg(theme.success)),
        ]));
    } else {
        for warning in app.warnings.iter().take(6) {
            lines.push(Line::from(vec![
                Span::styled(" warning  ", Style::new().fg(theme.warning)),
                Span::styled(
                    truncate_width(warning, inner.width.saturating_sub(14) as usize),
                    Style::new().fg(theme.muted),
                ),
            ]));
        }
        if app.warnings.len() > 6 {
            lines.push(Line::from(Span::styled(
                format!(" … {} more", app.warnings.len() - 6),
                Style::new().fg(theme.muted),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        " esc close · j/k scroll",
        Style::new().fg(theme.border),
    )));

    let max_scroll = lines
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    if app.help_scroll == u16::MAX || app.help_scroll > max_scroll {
        app.help_scroll = max_scroll;
    }

    f.render_widget(
        Paragraph::new(Text::from(lines))
            .scroll((app.help_scroll, 0))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

pub(super) fn lint_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(view) = &app.lint_view else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(96);
    let height = (view.diagnostics.len() as u16 + 5).min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            format!(" Lint · {} ", view.label),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for diagnostic in &view.diagnostics {
        let (label, color) = match diagnostic.severity {
            crate::lint::Severity::Error => ("error  ", theme.error),
            crate::lint::Severity::Warning => ("warning", theme.warning),
        };
        lines.push(Line::from(vec![
            Span::styled(label, Style::new().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!("  {:<16}", diagnostic.field),
                Style::new().fg(theme.muted),
            ),
            Span::raw(diagnostic.message.clone()),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "j/k scroll · esc close",
        Style::new().fg(theme.muted),
    )));
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .scroll((view.scroll, 0));
    f.render_widget(paragraph, inner);
}

pub(super) fn history_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(view) = &app.history_view else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(100);
    let height = (view.entries.len() as u16 + 6).min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            format!(" History · {} ", view.label),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, entry) in view.entries.iter().enumerate() {
        let selected = index == view.selected;
        let marker = if selected { "› " } else { "  " };
        let style = if selected {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Reset)
        };
        lines.push(Line::from(vec![
            Span::styled(marker.to_string(), style),
            Span::styled(format!("v{:<4} ", entry.version), style),
            Span::styled(
                format!("{:<12} ", crate::history::format_at(entry.at)),
                Style::new().fg(theme.muted),
            ),
            Span::styled(
                format!("{:<24} ", entry.summary),
                Style::new().fg(theme.muted),
            ),
            Span::styled(
                format!("{} file(s)", entry.files.len()),
                Style::new().fg(theme.border),
            ),
        ]));
    }
    lines.push(Line::from(""));
    if view.confirm_restore {
        lines.push(Line::from(Span::styled(
            "Restore this version? y confirms · n cancels",
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "j/k select · r restore · esc close",
            Style::new().fg(theme.muted),
        )));
    }
    f.render_widget(
        Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }),
        inner,
    );
}

pub(super) fn import_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(form) = &app.import_form else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(84);
    let height = 12.min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            " Import ",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let label = Style::new().fg(theme.muted);
    let field_width = inner.width.saturating_sub(12) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    let mut path_spans = vec![Span::styled(format!("{:<10}", "path"), label)];
    if form.focus == crate::app::ImportField::Path {
        path_spans.extend(input_spans_clipped(&form.path, theme, field_width));
    } else if form.path.value.is_empty() {
        path_spans.push(Span::styled(
            "~/skills or ./bundle.zip",
            Style::new().fg(theme.border),
        ));
    } else {
        path_spans.push(Span::styled(
            truncate_width(&form.path.value, field_width),
            Style::new().fg(Color::Reset),
        ));
    }
    lines.push(Line::from(path_spans));

    let mut kind_spans = vec![Span::styled(format!("{:<10}", "kind"), label)];
    let kind_style = if form.focus == crate::app::ImportField::Kind {
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(Color::Reset)
    };
    kind_spans.push(Span::styled(
        if form.focus == crate::app::ImportField::Kind {
            format!("‹ {} ›", form.kind.as_str())
        } else {
            form.kind.as_str().to_string()
        },
        kind_style,
    ));
    lines.push(Line::from(kind_spans));

    let mut source_spans = vec![Span::styled(format!("{:<10}", "source"), label)];
    let source_text = form
        .source(&app.cfg)
        .map(|source| source.display())
        .unwrap_or_else(|| "no destination".into());
    source_spans.push(Span::styled(
        if form.focus == crate::app::ImportField::Source {
            format!("‹ {source_text} ›")
        } else {
            source_text
        },
        if form.focus == crate::app::ImportField::Source {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Reset)
        },
    ));
    lines.push(Line::from(source_spans));

    let conflict = match form.conflict {
        crate::transfer::Conflict::Skip => "skip",
        crate::transfer::Conflict::Overwrite => "overwrite",
        crate::transfer::Conflict::Rename => "rename",
    };
    lines.push(Line::from(vec![
        Span::styled(format!("{:<10}", "conflict"), label),
        Span::styled(
            if form.focus == crate::app::ImportField::Conflict {
                format!("‹ {conflict} ›")
            } else {
                conflict.to_string()
            },
            if form.focus == crate::app::ImportField::Conflict {
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(Color::Reset)
            },
        ),
    ]));

    lines.push(Line::from(""));
    let message = form
        .error
        .clone()
        .unwrap_or_else(|| "enter imports · tab moves · esc cancels".into());
    lines.push(Line::from(Span::styled(
        message,
        Style::new().fg(if form.error.is_some() {
            theme.error
        } else {
            theme.muted
        }),
    )));
    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

pub(super) fn text_field_line(
    name: &str,
    input: &TextInput,
    focused: bool,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let mut spans = vec![Span::styled(
        format!("{name:<12}"),
        Style::new().fg(theme.muted),
    )];
    if focused {
        spans.extend(input_spans(input, theme));
    } else {
        let value = if input.value.is_empty() {
            Span::styled("—", Style::new().fg(theme.border))
        } else {
            Span::styled(input.value.clone(), Style::new().fg(Color::Reset))
        };
        spans.push(value);
    }
    Line::from(spans)
}

pub(super) fn help_key_text(app: &App, action: Action) -> String {
    let configured = app.keys.display_or_dash(action);
    let alias = match action {
        Action::Up => Some("↑"),
        Action::Down => Some("↓"),
        Action::Top => Some("home"),
        Action::Bottom => Some("end"),
        Action::PageUp => Some("pgup"),
        Action::PageDown => Some("pgdn"),
        _ => None,
    };
    match alias {
        Some(alias) if configured == "—" => alias.to_string(),
        Some(alias) => format!("{configured} / {alias}"),
        None => configured,
    }
}
