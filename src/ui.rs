//! Rendering: header, asset list, preview, statusline, and modal dialogs.

use ratatui::prelude::*;
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Gauge, List, ListItem, Paragraph, Scrollbar,
    ScrollbarOrientation, ScrollbarState, Wrap,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Focus, FormField, InstallField, Mode, SourceField, TextInput, View};
use crate::asset::{Kind, format_age, format_size};
use crate::config::{Level, ResolvedTheme};
use crate::install::Phase;
use crate::keys::Action;
use crate::search;

mod modals;
mod widgets;

use modals::*;
use widgets::*;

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
        app.cfg.sources.len(),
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
        format!("{}/{} sources ", app.source_count(), app.cfg.sources.len())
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
                " tab next · ←/→ change · enter install · esc cancel",
                Style::new().fg(theme.muted),
            ));
        }
        Mode::InstallProgress => {
            spans.push(Span::styled(
                " cloning in the background · esc cancels",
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
                " tab next · ←/→ change · enter import · esc cancel",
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
/// visible by sliding the window. Used for long URLs.
fn input_spans_clipped(
    input: &TextInput,
    theme: &ResolvedTheme,
    max_width: usize,
) -> Vec<Span<'static>> {
    if max_width == 0 {
        return Vec::new();
    }
    let chars: Vec<char> = input.value.chars().collect();
    if chars.len() <= max_width {
        return input_spans(input, theme);
    }
    let cursor = input.cursor.min(chars.len());
    let start = cursor.saturating_sub(max_width.saturating_sub(1));
    let end = (start + max_width).min(chars.len());
    let mut spans = Vec::new();
    if start > 0 {
        spans.push(Span::styled("…", Style::new().fg(theme.border)));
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
    }
    if cursor >= chars.len() {
        spans.push(Span::styled(
            " ",
            Style::new()
                .fg(theme.accent)
                .add_modifier(Modifier::REVERSED),
        ));
    }
    if end < chars.len() {
        spans.push(Span::styled("…", Style::new().fg(theme.border)));
    }
    spans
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

fn compact_path(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    let home = crate::config::home_dir().display().to_string();
    if !home.is_empty() && text.starts_with(&home) {
        format!("~{}", &text[home.len()..])
    } else {
        text
    }
}
