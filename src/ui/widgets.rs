use super::*;

pub(super) fn source_list(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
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
                format!("{} ", app.cfg.sources.len()),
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
        let path_budget = width
            .saturating_sub(badge.width() + meta.width() + 3)
            .max(8);
        let path = truncate_width(&row.path, path_budget);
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
        if let Some(label) = &row.label {
            spans.push(Span::styled(
                format!("  [{label}]"),
                Style::new().fg(theme.accent),
            ));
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

pub(super) fn source_preview(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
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

pub(super) fn asset_list(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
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

pub(super) fn preview(f: &mut Frame, area: Rect, app: &mut App, theme: &ResolvedTheme) {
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
