//! Rendering: header, asset list, preview, statusline, and modal dialogs.

use ratatui::prelude::*;
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Gauge, List, ListItem, Paragraph, Scrollbar,
    ScrollbarOrientation, ScrollbarState, Wrap,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Focus, FormField, InstallField, Mode, SourceField, TextInput, View};
use crate::asset::{Kind, format_age, format_size};
use crate::bundled;
use crate::config::{Level, ResolvedTheme};
use crate::install::Phase;
use crate::keys::Action;
use crate::search;

const HELP_GROUPS: &[(&str, &[Action])] = &[
    (
        "Navigation",
        &[
            Action::Down,
            Action::Up,
            Action::Top,
            Action::Bottom,
            Action::HalfPageDown,
            Action::HalfPageUp,
            Action::PageDown,
            Action::PageUp,
            Action::PreviewDown,
            Action::PreviewUp,
        ],
    ),
    (
        "Actions",
        &[
            Action::Create,
            Action::Install,
            Action::Lint,
            Action::History,
            Action::Export,
            Action::Import,
            Action::AddSource,
            Action::Edit,
            Action::EditInline,
            Action::Delete,
            Action::YankPath,
            Action::Reveal,
            Action::Rescan,
            Action::Config,
        ],
    ),
    (
        "Search & views",
        &[
            Action::Search,
            Action::FocusSearch,
            Action::FocusPreview,
            Action::NextMatch,
            Action::PrevMatch,
            Action::FilterAll,
            Action::FilterSkill,
            Action::FilterAgent,
            Action::FilterCommand,
            Action::FilterRule,
            Action::FilterSnippet,
            Action::CycleSort,
            Action::ToggleContentSearch,
            Action::ShowSources,
            Action::TogglePreview,
            Action::CycleTheme,
        ],
    ),
    (
        "Application",
        &[
            Action::Help,
            Action::Command,
            Action::EditKeymap,
            Action::Quit,
        ],
    ),
];

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let theme = app.theme();
    if area.width < 24 || area.height < 13 {
        let notice = Paragraph::new(" Terminal too small for arsenal ")
            .style(Style::new().fg(theme.error))
            .alignment(Alignment::Center);
        f.render_widget(notice, area);
        return;
    }

    let tabs_height = if app.mode == Mode::Edit { 0 } else { 3 };
    let search_height = if app.mode == Mode::Edit { 0 } else { 5 };
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(search_height),
        Constraint::Length(tabs_height),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .split(area);

    header(f, chunks[0], app, &theme);
    if search_height > 0 {
        search_bar(f, chunks[1], app, &theme);
    }
    if tabs_height > 0 {
        kind_tabs(f, chunks[2], app, &theme);
    }

    let body = chunks[3];
    if app.mode == Mode::Edit {
        editor_view(f, body, app, &theme);
    } else if app.view == View::Sources {
        if app.show_preview && body.width >= 60 {
            let list_width = app.cfg.layout.list_width.clamp(20, 70).min(80);
            let [list_area, preview_area] =
                Layout::horizontal([Constraint::Percentage(list_width), Constraint::Fill(1)])
                    .areas(body);
            source_list(f, list_area, app, &theme);
            source_preview(f, preview_area, app, &theme);
        } else {
            source_list(f, body, app, &theme);
        }
    } else if app.show_preview && body.width >= 60 {
        let list_width = app.cfg.layout.list_width.clamp(20, 70).min(80);
        let [list_area, preview_area] =
            Layout::horizontal([Constraint::Percentage(list_width), Constraint::Fill(1)])
                .areas(body);
        asset_list(f, list_area, app, &theme);
        preview(f, preview_area, app, &theme);
    } else {
        asset_list(f, body, app, &theme);
    }

    status_bar(f, chunks[4], app, &theme);

    match app.mode {
        Mode::Form => form_modal(f, area, app, &theme),
        Mode::Install => install_modal(f, area, app, &theme),
        Mode::InstallProgress => install_progress_modal(f, area, app, &theme),
        Mode::Source => source_modal(f, area, app, &theme),
        Mode::Keymap => keymap_modal(f, area, app, &theme),
        Mode::Confirm => confirm_modal(f, area, app, &theme),
        Mode::Help => help_modal(f, area, app, &theme),
        Mode::Lint => lint_modal(f, area, app, &theme),
        Mode::History => history_modal(f, area, app, &theme),
        Mode::Import => import_modal(f, area, app, &theme),
        Mode::Bundled => bundled_modal(f, area, app, &theme),
        Mode::Picker => picker_modal(f, area, app, &theme),
        _ => {}
    }
    if app.mode == Mode::Edit && app.discard_prompt {
        discard_modal(f, area, &theme);
    }
}

fn search_bar(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let focused = app.mode == Mode::Search;
    let title = if app.view == View::Sources {
        " Search sources "
    } else {
        " Search assets "
    };
    let title_style = if focused {
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(theme.muted)
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { theme.accent } else { theme.border }))
        .title(Span::styled(title, title_style));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [_, content, _] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(inner);

    let compact = content.width < 72;
    let right_text = if compact {
        String::new()
    } else if focused {
        "ctrl-l preview · enter keep · esc revert".to_string()
    } else if app.mode == Mode::Normal && app.focus == Focus::Preview {
        "ctrl-h search".to_string()
    } else if app.content_search {
        format!("/ focus · content · sort {}", app.sort.label())
    } else {
        format!("/ focus · sort {}", app.sort.label())
    };
    let right_width = (right_text.width() as u16 + 1).min(content.width / 2);
    let [left_area, right_area] =
        Layout::horizontal([Constraint::Min(4), Constraint::Length(right_width)]).areas(content);

    let mut spans = vec![Span::styled(
        " / ",
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
    )];
    if focused {
        let budget = left_area.width.saturating_sub(3) as usize;
        spans.extend(input_spans_clipped(&app.input, theme, budget));
    } else if app.query.is_empty() {
        let placeholder = if app.view == View::Sources {
            if compact {
                "Search sources…"
            } else {
                "Search source folders…"
            }
        } else if compact {
            "Search skills…"
        } else {
            "Search skills, agents, commands, rules…"
        };
        spans.push(Span::styled(placeholder, Style::new().fg(theme.border)));
    } else {
        spans.push(Span::styled(
            app.query.clone(),
            Style::new().fg(Color::Reset),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), left_area);
    if right_width > 0 {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("{right_text} "),
                Style::new().fg(theme.muted),
            )))
            .alignment(Alignment::Right),
            right_area,
        );
    }
}

fn editor_view(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
    let Some(editor) = app.editor.as_mut() else {
        return;
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if editor.dirty {
            theme.warning
        } else {
            theme.accent
        }))
        .title(Line::from(vec![
            Span::styled(
                " Editing ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("· ", Style::new().fg(theme.border)),
            Span::styled(
                editor.label.clone(),
                Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if editor.dirty { "  ●" } else { "" },
                Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
            ),
        ]))
        .title_bottom(Line::from(Span::styled(
            format!(" {} ", compact_path(&editor.path)),
            Style::new().fg(theme.muted),
        )));
    editor.textarea.set_block(block);
    editor.textarea.set_style(Style::new().fg(Color::Reset));
    editor
        .textarea
        .set_line_number_style(Style::new().fg(theme.border));
    editor.textarea.set_cursor_style(
        Style::new()
            .fg(theme.accent)
            .add_modifier(Modifier::REVERSED),
    );
    editor
        .textarea
        .set_cursor_line_style(Style::new().add_modifier(Modifier::DIM));
    f.render_widget(&editor.textarea, area);
}

fn discard_modal(f: &mut Frame, area: Rect, theme: &ResolvedTheme) {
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

fn kind_tabs(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let [_, content, _] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    let compact = area.width < 96;
    let mut entries: Vec<(String, usize, Color)> =
        vec![("ALL".to_string(), app.assets.len(), theme.accent)];
    for kind in Kind::ALL {
        let name = if compact {
            match kind {
                Kind::Skill => "S".to_string(),
                Kind::Agent => "A".to_string(),
                Kind::Command => "C".to_string(),
                Kind::Rule => "R".to_string(),
                Kind::Snippet => "P".to_string(),
            }
        } else {
            match kind {
                Kind::Skill => "SKILLS".to_string(),
                Kind::Agent => "AGENTS".to_string(),
                Kind::Command => "COMMANDS".to_string(),
                Kind::Rule => "RULES".to_string(),
                Kind::Snippet => "SNIPPETS".to_string(),
            }
        };
        entries.push((name, app.counts[kind.index()], theme.kind_color(kind)));
    }
    entries.push((
        if compact { "SRC" } else { "SOURCES" }.to_string(),
        app.source_total(),
        theme.accent,
    ));

    let selected = if app.view == View::Sources {
        6
    } else {
        app.kind_filter.map(|kind| kind.index() + 1).unwrap_or(0)
    };
    let mut spans = Vec::new();
    for (index, (name, count, color)) in entries.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
        }
        if index == selected {
            spans.push(Span::styled(
                format!(" {name} {count} "),
                tab_active_style(*color, theme),
            ));
        } else {
            spans.push(Span::styled(
                format!(" {name} "),
                Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                count.to_string(),
                Style::new().fg(theme.border),
            ));
            spans.push(Span::raw(" "));
        }
    }
    f.render_widget(Paragraph::new(Line::from(spans)), content);
}

fn tab_active_style(color: Color, theme: &ResolvedTheme) -> Style {
    if color == Color::Reset {
        return theme.selection;
    }
    Style::new()
        .bg(color)
        .fg(contrast_fg(color))
        .add_modifier(Modifier::BOLD)
}

fn contrast_fg(color: Color) -> Color {
    match color {
        Color::Rgb(red, green, blue) => {
            let luminance =
                (u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114) / 1000;
            if luminance > 150 {
                Color::Black
            } else {
                Color::White
            }
        }
        Color::Indexed(index) => {
            if matches!(index, 0..=6 | 8) {
                Color::White
            } else {
                Color::Black
            }
        }
        Color::Black | Color::DarkGray | Color::Red | Color::Blue | Color::Magenta => Color::White,
        _ => Color::Black,
    }
}

fn header(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let right_text = if app.view == View::Sources {
        format!("{}/{} sources ", app.source_count(), app.source_total())
    } else {
        format!("{}/{} assets ", app.filtered.len(), app.assets.len())
    };
    let right_width = right_text.width() as u16;
    let [left_area, right_area] =
        Layout::horizontal([Constraint::Min(10), Constraint::Length(right_width)]).areas(area);

    let filter = if app.view == View::Sources {
        "sources"
    } else {
        match app.kind_filter {
            Some(kind) => kind.plural(),
            None => "all kinds",
        }
    };
    let pending = if app.pending.is_empty() {
        String::new()
    } else {
        format!(
            "  [{}]",
            app.pending
                .iter()
                .map(|chord| chord.to_string())
                .collect::<Vec<_>>()
                .join(" ")
        )
    };
    let left = Line::from(vec![
        Span::styled(
            " ARSENAL ",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ", Style::new().fg(theme.border)),
        Span::styled(filter.to_string(), Style::new().fg(Color::Reset)),
        Span::styled(pending, Style::new().fg(theme.warning)),
    ]);
    f.render_widget(Paragraph::new(left), left_area);

    let right = Paragraph::new(Line::from(Span::styled(
        right_text,
        Style::new().fg(theme.muted),
    )))
    .alignment(Alignment::Right);
    f.render_widget(right, right_area);
}

fn source_list(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.border))
        .title(Line::from(vec![
            Span::styled(
                " Sources ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{} ", app.source_total()),
                Style::new().fg(theme.muted),
            ),
        ]));
    let inner = block.inner(area);
    app.list_height = inner.height;
    app.ensure_visible();
    let rows = app.source_rows();

    if rows.is_empty() {
        let text = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No sources match.",
                Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "  A  add a source folder",
                Style::new().fg(theme.muted),
            )),
            Line::from(Span::styled(
                "  R  rescan    g c  configuration",
                Style::new().fg(theme.muted),
            )),
        ];
        f.render_widget(Paragraph::new(text).block(block), area);
        return;
    }

    let scrollbar = rows.len() > inner.height as usize;
    let content_area = Rect {
        width: inner.width.saturating_sub(u16::from(scrollbar)),
        ..inner
    };
    f.render_widget(block, area);

    let start = app.source_top.min(rows.len());
    let end = (start + inner.height as usize).min(rows.len());
    let width = content_area.width as usize;
    let mut items = Vec::with_capacity(end - start);
    for (position, row) in rows.iter().enumerate().skip(start).take(end - start) {
        let selected = position == app.source_selected;
        let badge = format!(" {} ", row.kind.badge());
        let status = if row.exists { "ok" } else { "missing" };
        let assets = format!(
            "{} asset{}",
            row.assets,
            if row.assets == 1 { "" } else { "s" }
        );
        let meta = format!("{} · {} · {}", row.kind.as_str(), status, assets);
        let label = row.label.as_ref().map(|label| format!("  [{label}]"));
        let label_width = label.as_ref().map_or(0, |label| label.width());
        let path_budget = width
            .saturating_sub(badge.width() + meta.width() + label_width + 3)
            .max(8);
        let path = truncate_path_width(&row.path, path_budget);
        let mut spans = vec![
            Span::styled(
                badge,
                Style::new()
                    .fg(theme.kind_color(row.kind))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                path,
                Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                meta,
                Style::new().fg(if row.exists { theme.muted } else { theme.error }),
            ),
        ];
        if let Some(label) = label {
            spans.push(Span::styled(label, Style::new().fg(theme.accent)));
        }
        let mut item = ListItem::new(Line::from(spans));
        if selected {
            item = item.style(theme.selection);
        }
        items.push(item);
    }
    f.render_widget(List::new(items), content_area);

    if scrollbar {
        let mut state = ScrollbarState::new(rows.len())
            .position(app.source_top)
            .viewport_content_length(inner.height as usize);
        let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_style(Style::new().fg(theme.accent))
            .track_style(Style::new().fg(theme.border))
            .track_symbol(Some("│"));
        f.render_stateful_widget(bar, inner, &mut state);
    }
}

fn source_preview(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
    let Some(row) = app.selected_source() else {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(theme.border))
            .title(Span::styled(" Source ", Style::new().fg(theme.muted)));
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  Select a source with j/k",
                Style::new().fg(theme.muted),
            )))
            .block(block),
            area,
        );
        return;
    };

    let display = row.label.clone().unwrap_or_else(|| row.path.clone());
    let title = truncate_width(&display, area.width.saturating_sub(18) as usize);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.border))
        .title(Line::from(vec![
            Span::styled(
                " Source ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("· ", Style::new().fg(theme.border)),
            Span::styled(title, Style::new().fg(Color::Reset)),
        ]));
    let inner = block.inner(area);

    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            row.path.clone(),
            Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD),
        )),
        Line::from(vec![
            Span::styled(
                format!("{} ", row.kind.badge()),
                Style::new()
                    .fg(theme.kind_color(row.kind))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{} · {} asset(s)", row.kind.as_str(), row.assets),
                Style::new().fg(theme.muted),
            ),
        ]),
        Line::from(Span::styled(
            row.resolved.display().to_string(),
            Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            if row.exists {
                "exists"
            } else {
                "missing — check the path"
            },
            Style::new().fg(if row.exists {
                theme.success
            } else {
                theme.error
            }),
        )),
    ];
    if let Some(label) = &row.label {
        lines.push(Line::from(Span::styled(
            format!("label: {label}"),
            Style::new().fg(theme.muted),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "assets",
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
    )));
    let mut assets: Vec<&str> = app
        .assets
        .iter()
        .filter(|asset| asset.source == row.path)
        .map(|asset| asset.name.as_str())
        .collect();
    assets.sort_unstable();
    if assets.is_empty() {
        lines.push(Line::from(Span::styled(
            "  none",
            Style::new().fg(theme.muted),
        )));
    } else {
        for name in assets.iter().take(30) {
            lines.push(Line::from(Span::styled(
                format!("  {name}"),
                Style::new().fg(Color::Reset),
            )));
        }
        if assets.len() > 30 {
            lines.push(Line::from(Span::styled(
                format!("  … {} more", assets.len() - 30),
                Style::new().fg(theme.muted),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "A add source · R rescan · 0-5 back to assets",
        Style::new().fg(theme.border),
    )));

    app.preview_max_scroll = lines
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    if app.preview_scroll > app.preview_max_scroll {
        app.preview_scroll = app.preview_max_scroll;
    }
    f.render_widget(
        Paragraph::new(Text::from(lines))
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((app.preview_scroll, 0)),
        area,
    );
}

fn asset_list(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.border))
        .title(Line::from(vec![
            Span::styled(
                " Assets ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{} ", app.filtered.len()),
                Style::new().fg(theme.muted),
            ),
        ]));

    let inner = block.inner(area);
    app.list_height = inner.height;
    app.ensure_visible();

    if app.filtered.is_empty() {
        let query = if app.query.is_empty() {
            String::new()
        } else {
            format!(" for `{}`", app.query)
        };
        let kind = match app.kind_filter {
            Some(kind) => format!(" in {}", kind.plural()),
            None => String::new(),
        };
        let text = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!("  No assets{query}{kind}."),
                Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled("  a  create", Style::new().fg(theme.muted))),
            Line::from(Span::styled(
                "  /  search    0-5  filter kinds",
                Style::new().fg(theme.muted),
            )),
            Line::from(Span::styled(
                "  g c  configuration    R  rescan",
                Style::new().fg(theme.muted),
            )),
            Line::from(Span::styled(
                "  ?  keymap help",
                Style::new().fg(theme.muted),
            )),
        ];
        f.render_widget(Paragraph::new(text).block(block), area);
        return;
    }

    let start = app.list_top.min(app.filtered.len());
    let visible = inner.height as usize;
    let end = (start + visible).min(app.filtered.len());
    let scrollbar = app.filtered.len() > visible;
    let content_area = Rect {
        width: inner.width.saturating_sub(u16::from(scrollbar)),
        ..inner
    };
    let inner_width = content_area.width as usize;
    let mut items = Vec::with_capacity(end - start);
    f.render_widget(block, area);

    for position in start..end {
        let asset = &app.assets[app.filtered[position]];
        let selected = position == app.selected;
        let badge = format!(" {} ", asset.kind.badge());
        let available = inner_width.saturating_sub(badge.width() + 4).max(8);
        let name_budget = (available / 2).max(10);
        let name = truncate_width(&asset.name, name_budget);
        let name_width = name.width();
        let description_budget = available.saturating_sub(name_width);
        let description = truncate_width(&asset.description, description_budget);

        let mut spans = vec![
            Span::styled(
                badge,
                Style::new()
                    .fg(theme.kind_color(asset.kind))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                name,
                Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD),
            ),
        ];
        let duplicates = app.duplicate_count(asset);
        if duplicates > 0 {
            spans.push(Span::styled(
                format!(" ×{}", duplicates + 1),
                Style::new().fg(theme.warning),
            ));
        }
        if !description.is_empty() {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(description, Style::new().fg(theme.muted)));
        }
        let mut item = ListItem::new(Line::from(spans));
        if selected {
            item = item.style(theme.selection);
        }
        items.push(item);
    }

    f.render_widget(List::new(items), content_area);

    if scrollbar {
        let mut state = ScrollbarState::new(app.filtered.len())
            .position(app.list_top)
            .viewport_content_length(visible);
        let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_style(Style::new().fg(theme.accent))
            .track_style(Style::new().fg(theme.border))
            .track_symbol(Some("│"));
        f.render_stateful_widget(bar, inner, &mut state);
    }
}

fn preview(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
    let duplicates = app.duplicate_paths();
    let focused = app.mode == Mode::Normal && app.focus == Focus::Preview;
    let border_color = if focused { theme.accent } else { theme.border };
    let Some(asset) = app.current() else {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(border_color))
            .title(Span::styled(" Preview ", Style::new().fg(theme.muted)));
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  Select an asset with j/k",
                Style::new().fg(theme.muted),
            )))
            .block(block),
            area,
        );
        return;
    };

    let match_terms = if app.content_search {
        search::content_terms(&app.query)
    } else {
        Vec::new()
    };
    let match_lines = search::matching_lines(&asset.body, &match_terms);

    let title = truncate_width(&asset.name, area.width.saturating_sub(16) as usize);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border_color))
        .title(Line::from(vec![
            Span::styled(
                " Preview ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("· ", Style::new().fg(theme.border)),
            Span::styled(title, Style::new().fg(Color::Reset)),
        ]));
    let inner = block.inner(area);
    let width = inner.width as usize;

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        asset.name.clone(),
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(vec![
        Span::styled(
            format!("{} ", asset.kind.badge()),
            Style::new()
                .fg(theme.kind_color(asset.kind))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{} · ", asset.kind.as_str()),
            Style::new().fg(theme.muted),
        ),
        Span::styled(
            asset.source.clone(),
            Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(Span::styled(
        asset.path.display().to_string(),
        Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "{} · {}",
            format_age(asset.modified),
            format_size(asset.size)
        ),
        Style::new().fg(theme.muted),
    )));

    if !asset.description.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            asset.description.clone(),
            Style::new().fg(theme.muted),
        )));
    }

    if !asset.tags.is_empty() {
        lines.push(Line::from(""));
        let mut tag_spans = vec![Span::styled("tags  ", Style::new().fg(theme.border))];
        for tag in &asset.tags {
            tag_spans.push(Span::styled(
                format!("#{tag} "),
                Style::new().fg(theme.accent),
            ));
        }
        lines.push(Line::from(tag_spans));
    }

    if let Some(report) = &app.current_lint
        && !report.diagnostics.is_empty()
    {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("lint  ", Style::new().fg(theme.border)),
            Span::styled(
                format!("{} error(s), {} warning(s)", report.errors, report.warnings),
                Style::new()
                    .fg(if report.errors > 0 {
                        theme.error
                    } else {
                        theme.warning
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (L to inspect)", Style::new().fg(theme.muted)),
        ]));
    }

    let mut metadata: Vec<(&String, &String)> = asset
        .fields
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "name" | "description" | "tags" | "keywords"))
        .collect();
    metadata.sort_by_key(|(key, _)| key.as_str());
    if !metadata.is_empty() {
        lines.push(Line::from(""));
        for (key, value) in metadata {
            lines.push(Line::from(vec![
                Span::styled(format!("{key}: "), Style::new().fg(theme.muted)),
                Span::raw(truncate_width(value, width.saturating_sub(key.width() + 2))),
            ]));
        }
    }

    if !duplicates.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(
                "identical copy{} in {} other location{}:",
                if duplicates.len() == 1 { "" } else { "ies" },
                duplicates.len(),
                if duplicates.len() == 1 { "" } else { "s" }
            ),
            Style::new().fg(theme.warning),
        )));
        for path in duplicates.iter().take(4) {
            lines.push(Line::from(Span::styled(
                compact_path(path),
                Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
            )));
        }
    }

    if match_lines > 0 {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("content matches: {match_lines} line(s)"),
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
        )));
    }

    lines.push(Line::from(Span::styled(
        "─".repeat(width.max(1)),
        Style::new().fg(theme.border),
    )));

    let body_lines: Vec<&str> = asset.body.lines().collect();
    let first = body_lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .unwrap_or(body_lines.len());
    for line in body_lines.iter().skip(first).take(4000) {
        lines.push(body_line(
            line,
            theme,
            search::line_matches(line, &match_terms),
        ));
    }

    let wrap_width = inner.width.max(1) as usize;
    let wrapped_rows: usize = lines
        .iter()
        .map(|line| {
            let line_width = line.width();
            if line_width == 0 {
                1
            } else {
                line_width.div_ceil(wrap_width)
            }
        })
        .sum();
    app.preview_max_scroll = (wrapped_rows + wrapped_rows / 4 + 2)
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    if app.preview_scroll > app.preview_max_scroll {
        app.preview_scroll = app.preview_max_scroll;
    }

    let scrollbar = wrapped_rows > inner.height as usize;
    let content_area = Rect {
        width: inner.width.saturating_sub(u16::from(scrollbar)),
        ..inner
    };
    f.render_widget(block, area);
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .scroll((app.preview_scroll, 0));
    f.render_widget(paragraph, content_area);

    if scrollbar {
        let mut state = ScrollbarState::new(wrapped_rows)
            .position(app.preview_scroll as usize)
            .viewport_content_length(inner.height as usize);
        let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_style(Style::new().fg(theme.accent))
            .track_style(Style::new().fg(theme.border))
            .track_symbol(Some("│"));
        f.render_stateful_widget(bar, inner, &mut state);
    }
}

fn body_line<'a>(line: &str, theme: &ResolvedTheme, highlight: bool) -> Line<'a> {
    let trimmed = line.trim_start();
    let mut style = if trimmed.starts_with('#') {
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
    } else if trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || trimmed.starts_with("---")
        || trimmed.starts_with("***")
    {
        Style::new().fg(theme.border)
    } else if trimmed.starts_with('>') {
        Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC)
    } else {
        Style::new().fg(Color::Reset)
    };
    if highlight {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    Line::from(Span::styled(line.to_string(), style))
}

fn status_bar(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let status_text = app
        .status
        .as_ref()
        .map(|status| (status.text.clone(), status.level))
        .or_else(|| {
            app.current()
                .map(|asset| (compact_path(&asset.path), Level::Info))
        })
        .unwrap_or_else(|| (String::new(), Level::Info));
    let status_width = (status_text.0.width() as u16 + 1).min(area.width / 2);

    let [left_area, right_area] =
        Layout::horizontal([Constraint::Min(10), Constraint::Length(status_width)]).areas(area);

    let chip_style = if theme.chip_bg == Color::Reset {
        Style::new()
            .fg(theme.chip_fg)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else {
        Style::new()
            .fg(theme.chip_fg)
            .bg(theme.chip_bg)
            .add_modifier(Modifier::BOLD)
    };
    let mode_label = if app.mode == Mode::Normal && app.focus == Focus::Preview {
        "PREVIEW"
    } else {
        app.mode.label()
    };
    let mut spans = vec![Span::styled(format!(" {mode_label} "), chip_style)];

    match app.mode {
        Mode::Command => {
            spans.push(Span::styled(
                " :",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ));
            spans.extend(input_spans(&app.input, theme));
            spans.push(Span::styled(
                format!("   {}/{}", app.filtered.len(), app.assets.len()),
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Search => {
            spans.push(Span::styled(
                " typing filters live",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Edit => {
            spans.push(Span::styled(
                " ctrl-s save · esc exit · ctrl-z undo · ctrl-r redo",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Form => {
            spans.push(Span::styled(
                " tab next · ←/→ change · enter create · esc cancel",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Install => {
            spans.push(Span::styled(
                " tab next · ←/→ change · a all sources · enter install · esc cancel",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::InstallProgress => {
            spans.push(Span::styled(
                " cloning in the background · please wait",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Source => {
            spans.push(Span::styled(
                " tab next · ←/→ kind · enter add · esc cancel",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Keymap => {
            spans.push(Span::styled(
                " enter rebind · backspace unbind · r reset · esc close",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Confirm => {
            spans.push(Span::styled(
                " y delete · n cancel",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Lint => {
            spans.push(Span::styled(
                " j/k scroll · esc close",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::History => {
            spans.push(Span::styled(
                " j/k select · r restore · esc close",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Import => {
            spans.push(Span::styled(
                " tab next · ←/→ change · a all sources · enter import · esc cancel",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Bundled => {
            spans.push(Span::styled(
                " j/k select · enter install · f replace · esc skip",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Picker => {
            spans.push(Span::styled(
                " j/k select · enter reveal · esc close",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Help => {
            spans.push(Span::styled(
                " j/k scroll · esc close",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::Normal => {
            if app.focus == Focus::Preview {
                for (keys, label) in [
                    ("j/k", "scroll"),
                    ("g g/G", "top/bottom"),
                    ("ctrl-h", "search"),
                    ("q", "quit"),
                ] {
                    spans.push(Span::styled(
                        format!("  {keys}"),
                        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled(
                        format!(" {label}"),
                        Style::new().fg(theme.muted),
                    ));
                }
            } else {
                for (keys, label) in [
                    ("/", "search"),
                    ("a", "new"),
                    ("i", "install"),
                    ("A", "source"),
                    ("6", "sources"),
                    ("enter", "edit"),
                    ("e", "external"),
                    ("d", "delete"),
                    ("r", "rename"),
                    ("?", "help"),
                ] {
                    spans.push(Span::styled(
                        format!("  {keys}"),
                        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled(
                        format!(" {label}"),
                        Style::new().fg(theme.muted),
                    ));
                }
            }
        }
    }

    if let Some(job) = &app.background {
        spans.push(Span::styled(
            format!("  ⟳ {} {:.1}s", job.label, job.elapsed().as_secs_f32()),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    }

    f.render_widget(Paragraph::new(Line::from(spans)), left_area);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            status_text.0,
            Style::new().fg(theme.status_color(status_text.1)),
        )))
        .alignment(Alignment::Right),
        right_area,
    );
}

fn form_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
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
    let field_width = inner.width.saturating_sub(12) as usize;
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
        field_width,
    ));
    lines.push(text_field_line(
        "description",
        &form.description,
        form.focus == FormField::Description,
        theme,
        field_width,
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

fn install_progress_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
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
                "{}s elapsed · clone runs in the background; this closes when done",
                job.elapsed().as_secs()
            ),
            Style::new().fg(theme.border),
        ))),
        footer_area,
    );
}

fn install_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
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

    let source_value = if form.all_sources {
        let count = app
            .cfg
            .sources
            .iter()
            .filter(|source| source.kind == form.kind && app.cfg.source_visible(source))
            .count();
        format!("all matching sources ({count})")
    } else if form.picker.pos.is_some() {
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

fn bundled_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(state) = &app.bundled else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(76);
    let height = (state.destinations.len() as u16 + 8)
        .max(10)
        .min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            " Install bundled skills ",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            "Choose an integration for bundled skills:",
            Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    for (index, destination) in state.destinations.iter().enumerate() {
        let selected = index == state.selected;
        let marker = if selected { "› " } else { "  " };
        let label = format!(
            "{}{:<12} {}",
            marker, destination.integration, destination.root
        );
        let mut style = if selected {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Reset)
        };
        if !selected {
            style = style.fg(theme.muted);
        }
        let badge = format!(" {} ", destination.status.as_str());
        let badge_color = match destination.status {
            bundled::BundledStatus::Current => theme.success,
            bundled::BundledStatus::Outdated => theme.warning,
            bundled::BundledStatus::Missing => theme.muted,
        };
        let label_budget = (inner.width as usize).saturating_sub(badge.width());
        lines.push(Line::from(vec![
            Span::styled(truncate_width(&label, label_budget), style),
            Span::styled(
                badge,
                Style::new().fg(badge_color).add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    lines.push(Line::from(""));
    let message = state
        .error
        .clone()
        .unwrap_or_else(|| "enter installs/updates · f forces reinstall · esc closes".into());
    lines.push(Line::from(Span::styled(
        truncate_width(&message, inner.width as usize),
        Style::new()
            .fg(if state.error.is_some() {
                theme.error
            } else {
                theme.muted
            })
            .add_modifier(if state.error.is_some() {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
    )));
    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

fn source_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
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

fn text_field_line(
    name: &str,
    input: &TextInput,
    focused: bool,
    theme: &ResolvedTheme,
    max_width: usize,
) -> Line<'static> {
    let mut spans = vec![Span::styled(
        format!("{name:<12}"),
        Style::new().fg(theme.muted),
    )];
    if focused {
        spans.extend(input_spans_clipped(input, theme, max_width));
    } else {
        let value = if input.value.is_empty() {
            Span::styled("—", Style::new().fg(theme.border))
        } else {
            Span::styled(
                truncate_width(&input.value, max_width),
                Style::new().fg(Color::Reset),
            )
        };
        spans.push(value);
    }
    Line::from(spans)
}

fn input_spans(input: &TextInput, theme: &ResolvedTheme) -> Vec<Span<'static>> {
    let chars: Vec<char> = input.value.chars().collect();
    let cursor = input.cursor.min(chars.len());
    let before: String = chars[..cursor].iter().collect();
    let mut spans = vec![Span::styled(before, Style::new().fg(Color::Reset))];
    if cursor < chars.len() {
        spans.push(Span::styled(
            chars[cursor].to_string(),
            Style::new()
                .fg(theme.accent)
                .add_modifier(Modifier::REVERSED),
        ));
        let after: String = chars[cursor + 1..].iter().collect();
        spans.push(Span::styled(after, Style::new().fg(Color::Reset)));
    } else {
        spans.push(Span::styled(
            " ",
            Style::new()
                .fg(theme.accent)
                .add_modifier(Modifier::REVERSED),
        ));
    }
    spans
}

/// Render a text input within `max_width` characters, keeping the cursor
/// visible by sliding the window. Used for long URLs and form fields.
fn input_spans_clipped(
    input: &TextInput,
    theme: &ResolvedTheme,
    max_width: usize,
) -> Vec<Span<'static>> {
    if max_width == 0 {
        return Vec::new();
    }
    let chars: Vec<char> = input.value.chars().collect();
    let cursor = input.cursor.min(chars.len());
    let cursor_at_end = cursor >= chars.len();
    if chars.len() + usize::from(cursor_at_end) <= max_width {
        return input_spans(input, theme);
    }

    // Reserve one cell for the trailing cursor when the caret sits after the
    // last character.
    let budget = max_width.saturating_sub(usize::from(cursor_at_end));
    if budget == 0 {
        return vec![Span::styled(
            " ",
            Style::new()
                .fg(theme.accent)
                .add_modifier(Modifier::REVERSED),
        )];
    }

    let mut start = if cursor_at_end {
        chars.len().saturating_sub(budget)
    } else if cursor >= budget {
        cursor.saturating_sub(budget.saturating_sub(1))
    } else {
        0
    };
    let mut end = (start + budget).min(chars.len());
    if start > 0 || end < chars.len() {
        let ellipses = usize::from(start > 0) + usize::from(end < chars.len());
        let capacity = budget.saturating_sub(ellipses).max(1);
        if cursor_at_end {
            start = chars.len().saturating_sub(capacity);
        } else {
            if cursor < start {
                start = cursor;
            }
            if cursor >= start + capacity {
                start = cursor + 1 - capacity;
            }
        }
        end = (start + capacity).min(chars.len());
    }
    let start = start.min(chars.len());
    let end = end.max(start).min(chars.len());

    let mut spans = Vec::new();
    let mut used = 0usize;
    if start > 0 && used + 1 + (end - start) + usize::from(cursor_at_end) <= max_width {
        spans.push(Span::styled("…", Style::new().fg(theme.border)));
        used += 1;
    }
    for (offset, ch) in chars[start..end].iter().enumerate() {
        let position = start + offset;
        let style = if position == cursor {
            Style::new()
                .fg(theme.accent)
                .add_modifier(Modifier::REVERSED)
        } else {
            Style::new().fg(Color::Reset)
        };
        spans.push(Span::styled(ch.to_string(), style));
        used += 1;
    }
    if cursor_at_end {
        spans.push(Span::styled(
            " ",
            Style::new()
                .fg(theme.accent)
                .add_modifier(Modifier::REVERSED),
        ));
        used += 1;
    }
    if end < chars.len() && used < max_width {
        spans.push(Span::styled("…", Style::new().fg(theme.border)));
    }
    spans
}

fn confirm_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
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

fn help_key_text(app: &App, action: Action) -> String {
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

fn keymap_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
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

fn help_modal(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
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
        ":suggest [options] <prompt>  rank matching assets for a prompt",
        ":duplicates        list duplicate asset groups",
        ":sync [asset]      copy an asset into its other visible roots",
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

fn lint_modal(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
    let Some(view) = app.lint_view.as_ref() else {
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
    let max_scroll = lines
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    app.lint_max_scroll = max_scroll;
    let scroll = {
        let view = app.lint_view.as_mut().expect("lint view present");
        if view.scroll == u16::MAX || view.scroll > max_scroll {
            view.scroll = max_scroll;
        }
        view.scroll
    };
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    f.render_widget(paragraph, inner);
}

fn history_modal(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
    let Some(view) = app.history_view.as_ref() else {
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

    let visible = (inner.height as usize).saturating_sub(2).max(1);
    let entry_count = view.entries.len();
    let max_top = entry_count.saturating_sub(visible);
    let mut top = app.history_top.min(max_top);
    if view.selected < top {
        top = view.selected;
    }
    if view.selected >= top + visible {
        top = view.selected + 1 - visible;
    }
    let top = top.min(max_top);
    app.history_top = top;
    let end = (top + visible).min(entry_count);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, entry) in view.entries.iter().enumerate().skip(top).take(end - top) {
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

fn import_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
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
    let source_text = if form.all_sources {
        let count = app
            .cfg
            .sources
            .iter()
            .filter(|source| source.kind == form.kind && app.cfg.source_visible(source))
            .count();
        format!("all matching sources ({count})")
    } else {
        form.source(&app.cfg)
            .map(|source| source.display())
            .unwrap_or_else(|| "no destination".into())
    };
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

fn picker_modal(f: &mut Frame, area: Rect, app: &App, theme: &ResolvedTheme) {
    let Some(state) = &app.picker else {
        return;
    };
    let width = (area.width.saturating_sub(4)).min(100);
    let height = (state.items.len().max(1) as u16 + 5).min(area.height.saturating_sub(2));
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(Span::styled(
            format!(" {} ", state.title),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let visible = inner.height.saturating_sub(2).max(1) as usize;
    let start = state
        .selected
        .saturating_sub(visible / 2)
        .min(state.items.len().saturating_sub(visible));
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (offset, item) in state.items.iter().enumerate().skip(start).take(visible) {
        let index = start + offset;
        let selected = index == state.selected;
        let marker = if selected { "› " } else { "  " };
        let style = if selected {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Reset)
        };
        lines.push(Line::from(Span::styled(
            truncate_width(&format!("{marker}{}", item.label), inner.width as usize),
            style,
        )));
    }
    if state.items.is_empty() {
        lines.push(Line::from(Span::styled(
            "  no items",
            Style::new().fg(theme.muted),
        )));
    }
    lines.push(Line::from(Span::styled(
        "j/k select · enter reveal · esc close",
        Style::new().fg(theme.muted),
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

fn truncate_width(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.width() <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if used + width + 1 > max {
            break;
        }
        out.push(ch);
        used += width;
    }
    out.push('…');
    out
}

fn truncate_path_width(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.width() <= max {
        return text.to_string();
    }
    let mut width = 1;
    let mut start = text.len();
    for (index, ch) in text.char_indices().rev() {
        let ch_width = ch.width().unwrap_or(0);
        if width + ch_width > max {
            break;
        }
        width += ch_width;
        start = index;
    }
    format!("…{}", &text[start..])
}

fn compact_path(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    let home = crate::config::home_dir().display().to_string();
    if !home.is_empty() && text.starts_with(&home) {
        format!("~{}", &text[home.len()..])
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::app::{App, BundledState, HistoryState, LintState, Mode};
    use crate::bundled::{self, BundledStatus, Destination, SKILLS};
    use crate::config::{Config, Source};
    use crate::lint::{Diagnostic, Severity};

    fn test_app(root: &Path, sources: Vec<Source>) -> App {
        let cfg = Config {
            sources,
            ..Config::default()
        };
        App::new(cfg, root.join("config.toml"), Vec::new(), String::new())
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let width = buffer.area.width as usize;
        buffer
            .content()
            .chunks(width)
            .map(|row| {
                row.iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn skill_source(root: &Path) -> Source {
        Source::new(Kind::Skill, root.to_string_lossy().into_owned())
    }

    fn agent_source(root: &Path) -> Source {
        Source::new(Kind::Agent, root.to_string_lossy().into_owned())
    }

    #[test]
    fn suggest_and_duplicates_render_picker_states() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        fs::create_dir_all(skills.join("deploy")).unwrap();
        fs::write(
            skills.join("deploy/SKILL.md"),
            "---\nname: deploy\ndescription: Deploy production services safely\n---\n",
        )
        .unwrap();
        let mut app = test_app(dir.path(), vec![skill_source(&skills)]);

        app.run_command("suggest deploy production services");
        assert_eq!(app.mode, Mode::Picker);
        let screen = render(&mut app, 100, 30);
        assert!(screen.contains("Suggestions · deploy"), "{screen}");
        assert!(screen.contains("deploy"), "{screen}");
        assert!(
            screen.contains("j/k select · enter reveal · esc close"),
            "{screen}"
        );

        app.on_key(key(KeyCode::Esc));
        app.run_command("duplicates");
        assert_eq!(app.mode, Mode::Normal);
        let screen = render(&mut app, 100, 30);
        assert!(screen.contains("No duplicate assets"), "{screen}");

        let agents_a = dir.path().join("agents-a");
        let agents_b = dir.path().join("agents-b");
        fs::create_dir_all(&agents_a).unwrap();
        fs::create_dir_all(&agents_b).unwrap();
        let content = "---\nname: dup\ndescription: Duplicate agent\n---\n";
        fs::write(agents_a.join("dup.md"), content).unwrap();
        fs::write(agents_b.join("dup.md"), content).unwrap();
        let mut dup_app = test_app(
            dir.path(),
            vec![agent_source(&agents_a), agent_source(&agents_b)],
        );

        dup_app.run_command("duplicates");
        assert_eq!(dup_app.mode, Mode::Picker);
        let screen = render(&mut dup_app, 100, 40);
        assert!(screen.contains("Duplicate assets"), "{screen}");
        assert!(screen.contains("group 1"), "{screen}");
        assert!(screen.contains("agent"), "{screen}");
        assert!(screen.contains("dup"), "{screen}");
    }

    #[test]
    fn install_and_import_forms_render_all_matching_sources() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("skills-a");
        let root_b = dir.path().join("skills-b");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();
        let mut app = test_app(
            dir.path(),
            vec![skill_source(&root_a), skill_source(&root_b)],
        );

        app.run_command("install");
        assert_eq!(app.mode, Mode::Install);
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Char('a')));
        let screen = render(&mut app, 100, 30);
        assert!(screen.contains("Install from git"), "{screen}");
        assert!(screen.contains("all matching sources (2)"), "{screen}");

        app.on_key(key(KeyCode::Esc));
        app.run_command("import");
        assert_eq!(app.mode, Mode::Import);
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Char('a')));
        let screen = render(&mut app, 100, 30);
        assert!(screen.contains("Import"), "{screen}");
        assert!(screen.contains("all matching sources (2)"), "{screen}");
    }

    #[test]
    fn bundled_modal_renders_status_badges_and_hint() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current-skills");
        let outdated = dir.path().join("outdated-skills");
        let missing = dir.path().join("missing-skills");
        for skill in SKILLS {
            bundled::install(skill, &current, false).unwrap();
            bundled::install(skill, &outdated, false).unwrap();
        }
        fs::write(
            outdated.join(SKILLS[0].name).join("SKILL.md"),
            "old content",
        )
        .unwrap();

        let destination = |integration: &'static str, root: &str, path: PathBuf| Destination {
            integration,
            root: root.to_string(),
            exists: path.is_dir(),
            status: bundled::destination_bundle_status(&path),
            path,
        };
        let destinations = vec![
            destination("current-agent", "~/.current/skills", current),
            destination("outdated-agent", "~/.outdated/skills", outdated),
            destination("missing-agent", "~/.missing/skills", missing),
        ];
        assert_eq!(destinations[0].status, BundledStatus::Current);
        assert_eq!(destinations[1].status, BundledStatus::Outdated);
        assert_eq!(destinations[2].status, BundledStatus::Missing);

        let mut app = test_app(dir.path(), Vec::new());
        app.bundled = Some(BundledState {
            destinations,
            selected: 0,
            error: None,
        });
        app.mode = Mode::Bundled;
        let screen = render(&mut app, 100, 30);
        assert!(screen.contains("Install bundled skills"), "{screen}");
        assert!(
            screen.contains("Choose an integration for bundled skills:"),
            "{screen}"
        );
        assert!(
            screen.contains("enter installs/updates · f forces reinstall · esc closes"),
            "{screen}"
        );
        for (name, status) in [
            ("current-agent", "current"),
            ("outdated-agent", "outdated"),
            ("missing-agent", "missing"),
        ] {
            let line = screen
                .lines()
                .find(|line| line.contains(name))
                .unwrap_or_else(|| panic!("missing row for {name} in:\n{screen}"));
            assert!(line.contains(status), "expected {status} in `{line}`");
        }
    }

    #[test]
    fn sources_view_respects_show_missing_sources() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("visible-root");
        let missing = dir.path().join("missing-integration-root");
        fs::create_dir_all(&existing).unwrap();
        let mut visible_source = skill_source(&existing);
        visible_source.label = Some("Visible Integration".into());
        let mut hidden_source = skill_source(&missing);
        hidden_source.label = Some("Hidden Integration".into());
        let mut app = test_app(dir.path(), vec![visible_source, hidden_source]);
        app.show_preview = false;

        app.run_command("sources");
        assert_eq!(app.view, View::Sources);
        let screen = render(&mut app, 100, 30);
        assert!(screen.contains("Visible Integration"), "{screen}");
        assert!(!screen.contains("Hidden Integration"), "{screen}");
        assert!(!screen.contains("missing-integration-root"), "{screen}");

        app.cfg.behavior.show_missing_sources = true;
        let screen = render(&mut app, 100, 30);
        assert!(screen.contains("Hidden Integration"), "{screen}");
        assert!(screen.contains("missing-integration-root"), "{screen}");
    }

    fn version(version: u32) -> crate::history::Snapshot {
        crate::history::Snapshot {
            version,
            at: 0,
            summary: format!("version {version}"),
            hash: String::new(),
            files: Vec::new(),
            dirs: Vec::new(),
            root_mode: None,
        }
    }

    #[test]
    fn history_modal_scrolls_long_version_list_and_keeps_prompt_visible() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(dir.path(), Vec::new());
        app.history_view = Some(HistoryState {
            label: "skill demo".into(),
            path: dir.path().join("demo/SKILL.md"),
            bundle: true,
            entries: (1..=50).map(version).collect(),
            selected: 0,
            confirm_restore: false,
        });
        app.mode = Mode::History;

        let screen = render(&mut app, 100, 18);
        assert!(screen.contains("› v1 "), "{screen}");
        assert!(
            screen.contains("j/k select · r restore · esc close"),
            "{screen}"
        );

        for _ in 0..45 {
            app.on_key(key(KeyCode::Char('j')));
        }
        assert_eq!(app.history_view.as_ref().unwrap().selected, 45);
        let screen = render(&mut app, 100, 18);
        assert!(
            screen
                .lines()
                .any(|line| line.contains('›') && line.contains("v46")),
            "{screen}"
        );
        assert!(
            screen.contains("j/k select · r restore · esc close"),
            "{screen}"
        );
        assert!(app.history_top > 0);
        assert!(!screen.contains("› v1 "), "{screen}");

        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.history_view.as_ref().unwrap().selected, 46);
        let screen = render(&mut app, 100, 18);
        assert!(
            screen
                .lines()
                .any(|line| line.contains('›') && line.contains("v47")),
            "{screen}"
        );
        assert!(
            screen.contains("j/k select · r restore · esc close"),
            "{screen}"
        );

        for _ in 0..50 {
            app.on_key(key(KeyCode::Char('k')));
        }
        let screen = render(&mut app, 100, 18);
        assert!(screen.contains("› v1 "), "{screen}");
        assert_eq!(app.history_top, 0);
        assert!(
            screen.contains("j/k select · r restore · esc close"),
            "{screen}"
        );
    }

    #[test]
    fn lint_modal_clamps_bottom_scroll_and_recovers_with_k() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(dir.path(), Vec::new());
        let diagnostics = (0..30)
            .map(|index| Diagnostic {
                severity: Severity::Warning,
                field: "body".into(),
                message: format!("finding {index}"),
            })
            .collect();
        app.lint_view = Some(LintState {
            label: "skill demo".into(),
            diagnostics,
            scroll: 0,
        });
        app.mode = Mode::Lint;

        let screen = render(&mut app, 90, 16);
        assert!(screen.contains("finding 0"), "{screen}");

        app.on_key(key(KeyCode::Char('G')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, u16::MAX);
        let screen = render(&mut app, 90, 16);
        let max_scroll = app.lint_max_scroll;
        assert!(max_scroll > 0);
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, max_scroll);
        assert!(screen.contains("finding 29"), "{screen}");
        assert!(screen.contains("j/k scroll · esc close"), "{screen}");
        assert!(!screen.contains("finding 0"), "{screen}");

        app.on_key(key(KeyCode::Char('k')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, max_scroll - 1);
        let screen = render(&mut app, 90, 16);
        assert!(screen.contains("j/k scroll · esc close"), "{screen}");

        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, max_scroll);
        app.on_key(key(KeyCode::Char('G')));
        let _ = render(&mut app, 90, 16);
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, max_scroll);

        app.on_key(key(KeyCode::Char('g')));
        assert_eq!(app.lint_view.as_ref().unwrap().scroll, 0);
        let screen = render(&mut app, 90, 16);
        assert!(screen.contains("finding 0"), "{screen}");
    }

    #[test]
    fn form_fields_clip_long_text_and_keep_cursor_visible() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        fs::create_dir_all(&skills).unwrap();
        let mut app = test_app(dir.path(), vec![skill_source(&skills)]);
        app.on_key(key(KeyCode::Char('a')));
        assert_eq!(app.mode, Mode::Form);

        let long_name = format!("skill-{}{}", "n".repeat(120), "NAMEEND");
        for ch in long_name.chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        let screen = render(&mut app, 80, 24);
        let name_line = screen
            .lines()
            .find(|line| line.contains("name"))
            .unwrap_or_else(|| panic!("missing name field in:\n{screen}"));
        assert!(name_line.contains("NAMEEND"), "{screen}");
        assert!(name_line.contains('…'), "{screen}");

        app.on_key(key(KeyCode::Tab));
        let long_description = format!("desc-{}{}", "d".repeat(120), "DESCEND");
        for ch in long_description.chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        let screen = render(&mut app, 80, 24);
        let description_line = screen
            .lines()
            .find(|line| line.contains("description"))
            .unwrap_or_else(|| panic!("missing description field in:\n{screen}"));
        assert!(description_line.contains("DESCEND"), "{screen}");
        assert!(description_line.contains('…'), "{screen}");
    }
}
