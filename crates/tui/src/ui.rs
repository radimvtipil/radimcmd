use radimcmd_core::{
    DriveLocation, EntryKind, PanelSide, PanelState, ProgressSnapshot, TextPos, ViewMode,
    format_size,
};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::app::{App, Dialog, InputBox, StatusKind};
use crate::editor::EditorState;
use crate::viewer::ViewerState;

// Classic Norton Commander / Total Commander color palette
const BG_PANEL: Color = Color::Rgb(12, 34, 88);
const BG_BAR: Color = Color::Rgb(6, 18, 48);
const BG_ACTIVE_ROW: Color = Color::Rgb(0, 175, 204);
const BG_INACTIVE_ROW: Color = Color::Rgb(30, 58, 120);
const BG_DIALOG: Color = Color::Rgb(210, 218, 230);
const BG_DANGER_DIALOG: Color = Color::Rgb(145, 28, 36);
const BG_INPUT: Color = Color::Rgb(12, 34, 88);
const BG_MATCH_LINE: Color = Color::Rgb(42, 74, 136);
const BG_ACTIVE_MATCH: Color = Color::Rgb(190, 145, 20);

const FG_TEXT: Color = Color::Rgb(220, 232, 248);
const FG_DIR: Color = Color::Rgb(255, 255, 255);
const FG_SYMLINK: Color = Color::Rgb(115, 240, 255);
const FG_MARKED: Color = Color::Rgb(255, 224, 92);
const FG_DIM: Color = Color::Rgb(138, 162, 204);
const FG_BORDER_ACTIVE: Color = Color::Rgb(100, 228, 255);
const FG_BORDER_INACTIVE: Color = Color::Rgb(84, 112, 168);
const FG_HEADER: Color = Color::Rgb(255, 224, 92);

pub fn render(frame: &mut Frame, app: &mut App) {
    let area = frame.area();

    if let Some(editor) = &mut app.editor {
        render_editor(frame, area, editor);
        return;
    }

    if let Some(viewer) = &mut app.viewer {
        render_viewer(frame, area, viewer);
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Top info bar
            Constraint::Min(5),    // Dual file panels
            Constraint::Length(1), // Status / filter bar
            Constraint::Length(1), // Classic F1-F10 key bar
        ])
        .split(area);

    render_top_bar(frame, chunks[0], app);

    let panels = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(chunks[1]);

    // Calculate visible entry rows inside panel (minus top/bottom border, column header, footer)
    let inner_height = panels[0].height.saturating_sub(2);
    let visible_rows = inner_height.saturating_sub(2) as usize;
    app.geometry.visible_rows = visible_rows;
    app.ensure_scroll_in_bounds(visible_rows);

    app.geometry.left_list = render_panel(
        frame,
        panels[0],
        &app.commander.left,
        app.commander.active == PanelSide::Left,
        app.left_scroll,
    );
    app.geometry.right_list = render_panel(
        frame,
        panels[1],
        &app.commander.right,
        app.commander.active == PanelSide::Right,
        app.right_scroll,
    );

    render_status_or_filter_bar(frame, chunks[2], app);
    render_fkey_bar(frame, chunks[3]);

    if let Some(task) = &app.active_task {
        render_progress_dialog(frame, area, &task.snapshot());
    } else if let Some(dialog) = &app.dialog {
        render_dialog(frame, area, dialog);
    }
}

fn render_progress_dialog(frame: &mut Frame, area: Rect, snap: &ProgressSnapshot) {
    let popup = centered_rect(area, 68.min(area.width.saturating_sub(4)), 10);
    frame.render_widget(Clear, popup);

    let title = format!(" {} ", snap.title);
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Black)
                .bg(BG_DIALOG)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Black).bg(BG_DIALOG))
        .style(Style::default().bg(BG_DIALOG).fg(Color::Black));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([
            Constraint::Length(1), // Current item
            Constraint::Length(1), // Spacer
            Constraint::Length(1), // Progress bar
            Constraint::Length(1), // Stats (bytes / items / speed)
            Constraint::Length(1), // Spacer
            Constraint::Length(1), // Cancel hint
        ])
        .split(inner);

    let item_label = if snap.current_item.is_empty() {
        "Preparing...".to_string()
    } else {
        snap.current_item.clone()
    };
    frame.render_widget(
        Paragraph::new(truncate_right(&item_label, rows[0].width as usize))
            .style(Style::default().fg(Color::Black).bg(BG_DIALOG)),
        rows[0],
    );

    // Classic Norton Commander block progress bar
    let bar_width = (rows[2].width as usize).saturating_sub(7).max(6);
    let (bar_str, pct_label) = if let Some(frac) = snap.fraction() {
        let filled = ((frac * bar_width as f32).round() as usize).min(bar_width);
        let empty = bar_width.saturating_sub(filled);
        let pct = (frac * 100.0).round() as usize;
        (
            format!("{}{}", "█".repeat(filled), "░".repeat(empty)),
            format!(" {pct:>3}%"),
        )
    } else {
        // Animated bouncing indicator when total size isn't known upfront
        let pulse = (bar_width / 4).max(3);
        let span = bar_width.saturating_sub(pulse).max(1);
        let tick = (snap.started_at.elapsed().as_millis() / 80) as usize;
        let cycle = tick % (span * 2);
        let pos = if cycle < span {
            cycle
        } else {
            span * 2 - cycle
        };
        let left = "░".repeat(pos);
        let mid = "█".repeat(pulse.min(bar_width.saturating_sub(pos)));
        let right = "░".repeat(bar_width.saturating_sub(pos + mid.chars().count()));
        (format!("{left}{mid}{right}"), "  ...".to_string())
    };

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(bar_str, Style::default().fg(BG_INPUT).bg(BG_DIALOG)),
            Span::styled(
                pct_label,
                Style::default()
                    .fg(Color::Black)
                    .bg(BG_DIALOG)
                    .add_modifier(Modifier::BOLD),
            ),
        ])),
        rows[2],
    );

    let mut stats_parts = Vec::new();
    if snap.bytes_total > 0 {
        stats_parts.push(format!(
            "{} / {}",
            format_size(snap.bytes_done),
            format_size(snap.bytes_total)
        ));
    } else if snap.bytes_done > 0 {
        stats_parts.push(format_size(snap.bytes_done));
    }
    if snap.items_total > 0 {
        stats_parts.push(format!("{} / {} items", snap.items_done, snap.items_total));
    }
    let speed = snap.bytes_per_sec();
    if speed > 0 {
        stats_parts.push(format!("{}/s", format_size(speed)));
    }
    let stats_line = stats_parts.join("   |   ");
    frame.render_widget(
        Paragraph::new(truncate_right(&stats_line, rows[3].width as usize))
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Rgb(40, 50, 70)).bg(BG_DIALOG)),
        rows[3],
    );

    let hint = if snap.cancelling {
        " Cancelling... "
    } else {
        " [Esc] Cancel "
    };
    frame.render_widget(
        Paragraph::new(hint)
            .alignment(Alignment::Center)
            .style(
                Style::default()
                    .fg(if snap.cancelling {
                        BG_DANGER_DIALOG
                    } else {
                        Color::Black
                    })
                    .bg(BG_DIALOG)
                    .add_modifier(Modifier::BOLD),
            ),
        rows[5],
    );
}

fn render_viewer(frame: &mut Frame, area: Rect, viewer: &mut ViewerState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Viewer header
            Constraint::Min(3),    // File contents
            Constraint::Length(1), // Search bar or viewer F-key bar
        ])
        .split(area);

    let content_area = chunks[1];
    viewer.content_area = content_area;
    viewer.visible_rows = content_area.height.max(1) as usize;
    viewer.clamp_scroll();

    // Header bar
    let mode_tag = match viewer.mode {
        ViewMode::Text => "TEXT",
        ViewMode::Hex => "HEX",
    };
    let trunc_tag = if viewer.preview.truncated {
        " [TRUNCATED]"
    } else {
        ""
    };
    let total_lines = viewer.total_lines();
    let current_line = (viewer.scroll_y + 1).min(total_lines);
    let pct = if total_lines <= 1 {
        100
    } else {
        ((viewer.scroll_y + viewer.visible_rows).min(total_lines) * 100) / total_lines
    };

    let match_info = if let Some(status) = &viewer.status_msg {
        format!("  |  {status}")
    } else if !viewer.search_query.is_empty() {
        if viewer.matches.is_empty() {
            format!("  |  /{} (0 matches)", viewer.search_query)
        } else {
            let pos = viewer.current_match.map_or(1, |i| i + 1);
            format!(
                "  |  /{} ({pos}/{})",
                viewer.search_query,
                viewer.matches.len()
            )
        }
    } else {
        String::new()
    };

    let right_info = format!(
        " [{mode_tag}]{trunc_tag}  {}  Line {current_line}/{total_lines} ({pct}%){match_info} ",
        format_size(viewer.preview.total_size),
    );
    let max_left = (area.width as usize).saturating_sub(right_info.chars().count() + 2);
    let title_path = truncate_left(&viewer.preview.path.to_string_lossy(), max_left.max(8));
    let left_info = format!(" VIEW: {title_path} ");
    let spacer = (area.width as usize)
        .saturating_sub(left_info.chars().count() + right_info.chars().count());

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                left_info,
                Style::default()
                    .fg(Color::Black)
                    .bg(FG_BORDER_ACTIVE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ".repeat(spacer), Style::default().bg(BG_BAR)),
            Span::styled(right_info, Style::default().fg(FG_MARKED).bg(BG_BAR)),
        ])),
        chunks[0],
    );

    // File content area
    let visible = content_area.height as usize;
    let width = content_area.width as usize;
    let selection = viewer.selection_range();

    if viewer.mode == ViewMode::Text && viewer.wrap {
        let gutter_width = if viewer.show_line_numbers {
            total_lines.to_string().len().max(3) + 2
        } else {
            0
        };
        viewer.gutter_width = gutter_width;
        let mut lines = Vec::with_capacity(visible);
        let end_idx = (viewer.scroll_y + visible).min(viewer.preview.text_lines.len());
        for idx in viewer.scroll_y..end_idx {
            let text = &viewer.preview.text_lines[idx];
            let (bg, fg) = line_colors(viewer, idx);
            let mut spans = Vec::new();
            if viewer.show_line_numbers {
                spans.push(Span::styled(
                    format!("{:>w$} ", idx + 1, w = gutter_width - 1),
                    Style::default().fg(FG_DIM).bg(bg),
                ));
            }
            spans.push(Span::styled(text.clone(), Style::default().fg(fg).bg(bg)));
            lines.push(Line::from(spans));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .style(Style::default().bg(BG_PANEL))
                .wrap(Wrap { trim: false }),
            content_area,
        );
    } else {
        let mut lines = Vec::with_capacity(visible);
        let gutter_width = if viewer.mode == ViewMode::Text && viewer.show_line_numbers {
            total_lines.to_string().len().max(3) + 2
        } else {
            0
        };
        viewer.gutter_width = gutter_width;
        let text_budget = width.saturating_sub(gutter_width);

        for row in 0..visible {
            let idx = viewer.scroll_y + row;
            if idx < total_lines {
                let (bg, fg) = line_colors(viewer, idx);
                let raw_line = viewer.line_text(idx);

                let mut spans = Vec::new();
                if gutter_width > 0 {
                    spans.push(Span::styled(
                        format!("{:>w$} ", idx + 1, w = gutter_width - 1),
                        Style::default().fg(FG_DIM).bg(bg),
                    ));
                }
                spans.extend(build_selectable_line_spans(
                    &raw_line,
                    idx,
                    viewer.scroll_x,
                    text_budget,
                    Style::default().fg(fg).bg(bg),
                    selection,
                ));
                lines.push(Line::from(spans));
            } else {
                lines.push(Line::from(Span::styled(
                    " ".repeat(width),
                    Style::default().bg(BG_PANEL),
                )));
            }
        }
        frame.render_widget(Paragraph::new(lines), content_area);
    }

    // Bottom bar: search input or viewer controls
    if let Some(input) = &viewer.search_input {
        render_inline_bar(frame, chunks[2], " Search: /", input);
    } else {
        let wrap_lbl = if viewer.wrap { "Wrap:ON" } else { "Wrap:OFF" };
        let keys: [(&str, &str); 7] = [
            ("F4/X", "Hex"),
            ("W", wrap_lbl),
            ("L", "Lines"),
            ("/", "Search"),
            ("Ctrl+C", "Copy"),
            ("E", "Edit"),
            ("Esc/F3", "Close"),
        ];

        let mut spans = Vec::new();
        for (k, label) in keys {
            spans.push(Span::styled(
                format!(" {k} "),
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Black)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!(" {label} "),
                Style::default().fg(Color::Black).bg(BG_ACTIVE_ROW),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(BG_ACTIVE_ROW)),
            chunks[2],
        );
    }
}

fn render_editor(frame: &mut Frame, area: Rect, editor: &mut EditorState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Editor header
            Constraint::Min(3),    // Editable text area
            Constraint::Length(1), // Find bar / status / shortcuts
        ])
        .split(area);

    let content_area = chunks[1];
    let total_lines = editor.doc.lines.len();
    let gutter_width = total_lines.to_string().len().max(3) + 2;
    let text_budget = (content_area.width as usize).saturating_sub(gutter_width).max(1);

    editor.content_area = content_area;
    editor.gutter_width = gutter_width;
    editor.visible_rows = content_area.height.max(1) as usize;
    editor.visible_cols = text_budget;
    editor.ensure_cursor_visible();

    // Header bar
    let dirty_mark = if editor.doc.dirty { " [*]" } else { "" };
    let eol = if editor.doc.crlf { "CRLF" } else { "LF" };
    let right_info = format!(
        " Ln {}, Col {}  |  {} lines  |  {eol}  |  Ctrl+S Save ",
        editor.doc.cursor.line + 1,
        editor.doc.cursor.col + 1,
        total_lines,
    );
    let max_left = (area.width as usize).saturating_sub(right_info.chars().count() + 10);
    let title_path = truncate_left(&editor.doc.path.to_string_lossy(), max_left.max(8));
    let left_info = format!(" EDIT: {title_path}{dirty_mark} ");
    let spacer = (area.width as usize)
        .saturating_sub(left_info.chars().count() + right_info.chars().count());

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                left_info,
                Style::default()
                    .fg(Color::Black)
                    .bg(if editor.doc.dirty {
                        FG_MARKED
                    } else {
                        FG_BORDER_ACTIVE
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ".repeat(spacer), Style::default().bg(BG_BAR)),
            Span::styled(right_info, Style::default().fg(FG_TEXT).bg(BG_BAR)),
        ])),
        chunks[0],
    );

    // Editor lines with line numbers & selection highlight
    let visible = content_area.height as usize;
    let width = content_area.width as usize;
    let selection = editor.doc.selection_range();
    let mut lines = Vec::with_capacity(visible);

    for row in 0..visible {
        let idx = editor.scroll_y + row;
        if let Some(raw_line) = editor.doc.lines.get(idx) {
            let is_cur_line = idx == editor.doc.cursor.line;
            let line_bg = if is_cur_line {
                Color::Rgb(18, 46, 110)
            } else {
                BG_PANEL
            };
            let gutter_fg = if is_cur_line { FG_MARKED } else { FG_DIM };

            let mut spans = vec![Span::styled(
                format!("{:>w$} ", idx + 1, w = gutter_width - 1),
                Style::default().fg(gutter_fg).bg(line_bg),
            )];
            spans.extend(build_selectable_line_spans(
                raw_line,
                idx,
                editor.scroll_x,
                text_budget,
                Style::default().fg(FG_TEXT).bg(line_bg),
                selection,
            ));
            lines.push(Line::from(spans));
        } else {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{:>w$} ", "~", w = gutter_width - 1),
                    Style::default().fg(FG_BORDER_INACTIVE).bg(BG_PANEL),
                ),
                Span::styled(
                    " ".repeat(width.saturating_sub(gutter_width)),
                    Style::default().bg(BG_PANEL),
                ),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(lines), content_area);

    // Bottom bar
    if let Some(input) = &editor.find_input {
        render_inline_bar(frame, chunks[2], " Find: ", input);
    } else if let Some(msg) = &editor.status_msg {
        let padded = pad_right(&format!(" {msg}"), chunks[2].width as usize);
        frame.render_widget(
            Paragraph::new(Span::styled(
                padded,
                Style::default()
                    .fg(Color::Rgb(110, 235, 131))
                    .bg(BG_BAR)
                    .add_modifier(Modifier::BOLD),
            )),
            chunks[2],
        );
    } else {
        let keys: [(&str, &str); 8] = [
            ("^S", "Save"),
            ("^C", "Copy"),
            ("^X", "Cut"),
            ("^V", "Paste"),
            ("^Z/^Y", "Undo"),
            ("^A", "All"),
            ("^F", "Find"),
            ("Esc", "Close"),
        ];
        let mut spans = Vec::new();
        for (k, label) in keys {
            spans.push(Span::styled(
                format!(" {k} "),
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Black)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!(" {label} "),
                Style::default().fg(Color::Black).bg(BG_ACTIVE_ROW),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(BG_ACTIVE_ROW)),
            chunks[2],
        );
    }

    // Place terminal cursor when no modal or inline prompt owns it
    if editor.confirm_close {
        let name = editor
            .doc
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| editor.doc.path.display().to_string());
        render_unsaved_dialog(frame, area, &name);
    } else if editor.find_input.is_none() {
        let rel_y = editor.doc.cursor.line.saturating_sub(editor.scroll_y);
        let rel_x = editor.doc.cursor.col.saturating_sub(editor.scroll_x);
        if rel_y < editor.visible_rows && rel_x < text_budget {
            let cx = content_area.x + gutter_width as u16 + rel_x as u16;
            let cy = content_area.y + rel_y as u16;
            frame.set_cursor_position((cx, cy));
        }
    }
}

fn render_unsaved_dialog(frame: &mut Frame, area: Rect, filename: &str) {
    let popup = centered_rect(area, 62.min(area.width.saturating_sub(4)), 9);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            " Unsaved Changes ",
            Style::default()
                .fg(Color::Black)
                .bg(BG_DIALOG)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Black).bg(BG_DIALOG))
        .style(Style::default().bg(BG_DIALOG).fg(Color::Black));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([Constraint::Min(2), Constraint::Length(1)])
        .split(inner);

    frame.render_widget(
        Paragraph::new(format!("Save changes to '{filename}' before closing?"))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(Color::Black).bg(BG_DIALOG)),
        rows[0],
    );

    frame.render_widget(
        Paragraph::new(" [Y / Enter] Save & Close   [N] Discard   [Esc] Cancel ")
            .alignment(Alignment::Center)
            .style(
                Style::default()
                    .fg(Color::Black)
                    .bg(BG_DIALOG)
                    .add_modifier(Modifier::BOLD),
            ),
        rows[1],
    );
}

fn build_selectable_line_spans(
    raw_line: &str,
    line_idx: usize,
    scroll_x: usize,
    budget: usize,
    base_style: Style,
    selection: Option<(TextPos, TextPos)>,
) -> Vec<Span<'static>> {
    let chars: Vec<char> = raw_line.chars().collect();
    let vis_start = scroll_x;
    let vis_end = scroll_x + budget;

    let sel_cols = selection.and_then(|(s, e)| {
        if line_idx < s.line || line_idx > e.line {
            return None;
        }
        let start_col = if line_idx == s.line { s.col } else { 0 };
        // Extend selection highlight by 1 cell across line break for multi-line selections
        let end_col = if line_idx == e.line {
            e.col
        } else {
            chars.len() + 1
        };
        if start_col < end_col {
            Some((start_col, end_col))
        } else {
            None
        }
    });

    let Some((sel_start, sel_end)) = sel_cols else {
        let visible: String = chars.iter().skip(vis_start).take(budget).collect();
        return vec![Span::styled(pad_right(&visible, budget), base_style)];
    };

    let sel_style = Style::default()
        .fg(Color::Black)
        .bg(BG_ACTIVE_ROW)
        .add_modifier(Modifier::BOLD);

    let mut before = String::new();
    let mut selected = String::new();
    let mut after = String::new();

    for col in vis_start..vis_end {
        let ch = chars.get(col).copied().unwrap_or(' ');
        if col < sel_start {
            before.push(ch);
        } else if col < sel_end {
            selected.push(ch);
        } else {
            after.push(ch);
        }
    }

    let mut spans = Vec::with_capacity(3);
    if !before.is_empty() {
        spans.push(Span::styled(before, base_style));
    }
    if !selected.is_empty() {
        spans.push(Span::styled(selected, sel_style));
    }
    if !after.is_empty() {
        spans.push(Span::styled(after, base_style));
    }
    spans
}

fn line_colors(viewer: &ViewerState, line_idx: usize) -> (Color, Color) {
    if viewer.is_active_match_line(line_idx) {
        (BG_ACTIVE_MATCH, Color::Black)
    } else if viewer.is_match_line(line_idx) {
        (BG_MATCH_LINE, FG_MARKED)
    } else {
        (BG_PANEL, FG_TEXT)
    }
}

fn render_top_bar(frame: &mut Frame, area: Rect, app: &App) {
    let active = app.commander.active_panel();
    let hidden_label = if active.show_hidden { "ON" } else { "OFF" };
    let left_text = " radimcmd ";
    let filter_tag = if active.filter.is_empty() {
        String::new()
    } else {
        format!("  |  Filter: {}", active.filter)
    };
    let right_text = format!(
        " Sort(s): {}  |  Hidden(.): {}{filter_tag}  |  / Filter  |  F1 Help ",
        active.sort_label(),
        hidden_label
    );

    let spacer_len = (area.width as usize)
        .saturating_sub(left_text.chars().count() + right_text.chars().count());

    let line = Line::from(vec![
        Span::styled(
            left_text,
            Style::default()
                .fg(Color::Black)
                .bg(FG_BORDER_ACTIVE)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ".repeat(spacer_len), Style::default().bg(BG_BAR)),
        Span::styled(right_text, Style::default().fg(FG_TEXT).bg(BG_BAR)),
    ]);

    frame.render_widget(Paragraph::new(line), area);
}

fn render_panel(
    frame: &mut Frame,
    area: Rect,
    panel: &PanelState,
    is_active: bool,
    scroll: usize,
) -> Rect {
    let border_color = if is_active {
        FG_BORDER_ACTIVE
    } else {
        FG_BORDER_INACTIVE
    };

    let title_budget = area.width.saturating_sub(6) as usize;
    let raw_path = panel.current_dir.to_string_lossy();
    let display_path = truncate_left(&raw_path, title_budget.max(4));

    let title_style = if is_active {
        Style::default()
            .fg(Color::Black)
            .bg(FG_BORDER_ACTIVE)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(FG_TEXT).bg(BG_PANEL)
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color).bg(BG_PANEL))
        .style(Style::default().bg(BG_PANEL))
        .title(Span::styled(format!(" {display_path} "), title_style));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 2 || inner.width < 10 {
        return Rect::default();
    }

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Column headers
            Constraint::Min(1),    // Entry list
            Constraint::Length(1), // Panel footer
        ])
        .split(inner);

    let show_modified = inner.width >= 42;
    let date_width = if show_modified { 17 } else { 0 };
    let size_width = 10usize;
    let name_width = (inner.width as usize).saturating_sub(size_width + date_width + 2);

    // Column header line
    let mut header_spans = vec![
        Span::styled(
            format!(" {:<width$}", "Name", width = name_width),
            Style::default()
                .fg(FG_HEADER)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{:>width$}", "Size", width = size_width),
            Style::default()
                .fg(FG_HEADER)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if show_modified {
        header_spans.push(Span::styled(
            format!(" {:>16}", "Modified"),
            Style::default()
                .fg(FG_HEADER)
                .bg(BG_PANEL)
                .add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(header_spans)), sections[0]);

    // File list rows
    let list_area = sections[1];
    let visible = list_area.height as usize;
    let mut lines = Vec::with_capacity(visible);

    for row_idx in 0..visible {
        let entry_idx = scroll + row_idx;
        if let Some(entry) = panel.entries.get(entry_idx) {
            let is_cursor = entry_idx == panel.cursor;
            let is_marked = !entry.is_parent() && panel.is_marked(&entry.path);

            let (fg, bg, modifier) = if is_cursor && is_active {
                let fg = if is_marked {
                    Color::Rgb(255, 250, 140)
                } else {
                    Color::Black
                };
                (fg, BG_ACTIVE_ROW, Modifier::BOLD)
            } else if is_cursor {
                let fg = if is_marked { FG_MARKED } else { FG_DIR };
                (fg, BG_INACTIVE_ROW, Modifier::BOLD)
            } else if is_marked {
                (FG_MARKED, BG_PANEL, Modifier::BOLD)
            } else {
                match entry.kind {
                    EntryKind::ParentDir | EntryKind::Directory => {
                        (FG_DIR, BG_PANEL, Modifier::BOLD)
                    }
                    EntryKind::Symlink { .. } => (FG_SYMLINK, BG_PANEL, Modifier::empty()),
                    EntryKind::File => (FG_TEXT, BG_PANEL, Modifier::empty()),
                }
            };

            let prefix = if is_marked {
                "*"
            } else if entry.is_dir() && !entry.is_parent() {
                "/"
            } else if entry.is_symlink() {
                "@"
            } else {
                " "
            };

            let display_name = truncate_right(&entry.name, name_width.saturating_sub(1));
            let name_col = format!("{prefix}{display_name}");
            let padded_name = pad_right(&name_col, name_width);
            let size_col = format!(
                "{:>width$}",
                panel.entry_display_size(entry),
                width = size_width
            );

            let row_style = Style::default().fg(fg).bg(bg).add_modifier(modifier);
            let mut spans = vec![
                Span::styled(format!(" {padded_name}"), row_style),
                Span::styled(size_col, row_style),
            ];
            if show_modified {
                spans.push(Span::styled(
                    format!(" {:>16}", entry.display_modified()),
                    row_style,
                ));
            }
            lines.push(Line::from(spans));
        } else {
            lines.push(Line::from(Span::styled(
                " ".repeat(list_area.width as usize),
                Style::default().bg(BG_PANEL),
            )));
        }
    }
    frame.render_widget(Paragraph::new(lines), list_area);

    // Panel footer summary
    let (marked_count, marked_bytes) = panel.marked_stats();
    let filter_note = if panel.filter.is_empty() {
        String::new()
    } else {
        format!("  [filter: {}]", panel.filter)
    };
    let footer_text = if marked_count > 0 {
        format!(
            " Selected: {marked_count} item(s), {}{filter_note} ",
            format_size(marked_bytes)
        )
    } else {
        let (total_count, total_bytes) = panel.stats();
        format!(
            " {total_count} item(s), {}{filter_note} ",
            format_size(total_bytes)
        )
    };
    let footer_style = if marked_count > 0 {
        Style::default()
            .fg(FG_MARKED)
            .bg(BG_BAR)
            .add_modifier(Modifier::BOLD)
    } else if !panel.filter.is_empty() {
        Style::default()
            .fg(FG_BORDER_ACTIVE)
            .bg(BG_BAR)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(FG_DIM).bg(BG_BAR)
    };
    let padded_footer = pad_right(&footer_text, sections[2].width as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(padded_footer, footer_style)),
        sections[2],
    );

    list_area
}

fn render_status_or_filter_bar(frame: &mut Frame, area: Rect, app: &App) {
    if let Some(input) = &app.filter_input {
        render_inline_bar(frame, area, " Filter: /", input);
        return;
    }

    let (text, style) = if let Some(msg) = &app.status {
        let fg = match msg.kind {
            StatusKind::Info => FG_TEXT,
            StatusKind::Success => Color::Rgb(110, 235, 131),
            StatusKind::Error => Color::Rgb(255, 120, 120),
        };
        (
            format!(" {}", msg.text),
            Style::default()
                .fg(fg)
                .bg(BG_BAR)
                .add_modifier(Modifier::BOLD),
        )
    } else if let Some(entry) = app.commander.active_panel().current_entry() {
        let size = app.commander.active_panel().entry_display_size(entry);
        (
            format!(" {}  [{size}]", entry.path.display()),
            Style::default().fg(FG_DIM).bg(BG_BAR),
        )
    } else {
        (" ".to_string(), Style::default().fg(FG_DIM).bg(BG_BAR))
    };

    let clipped = truncate_right(&text, area.width as usize);
    let padded = pad_right(&clipped, area.width as usize);
    frame.render_widget(Paragraph::new(Span::styled(padded, style)), area);
}

fn render_inline_bar(frame: &mut Frame, area: Rect, prefix: &str, input: &InputBox) {
    let prefix_len = prefix.chars().count();
    let field_width = (area.width as usize).saturating_sub(prefix_len).max(1);
    let chars: Vec<char> = input.value.chars().collect();
    let scroll_offset = if input.cursor >= field_width {
        input.cursor + 1 - field_width
    } else {
        0
    };
    let visible_text: String = chars
        .iter()
        .skip(scroll_offset)
        .take(field_width)
        .collect();
    let padded_input = pad_right(&visible_text, field_width);

    let line = Line::from(vec![
        Span::styled(
            prefix,
            Style::default()
                .fg(Color::Black)
                .bg(FG_MARKED)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            padded_input,
            Style::default()
                .fg(Color::White)
                .bg(BG_BAR)
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    frame.render_widget(Paragraph::new(line), area);

    let cursor_x = area.x + prefix_len as u16 + (input.cursor - scroll_offset) as u16;
    frame.set_cursor_position((cursor_x.min(area.x + area.width.saturating_sub(1)), area.y));
}

fn render_fkey_bar(frame: &mut Frame, area: Rect) {
    const KEYS: [(&str, &str); 10] = [
        ("1", "Help"),
        ("2", "Rename"),
        ("3", "View"),
        ("4", "Edit"),
        ("5", "Copy"),
        ("6", "Move"),
        ("7", "MkDir"),
        ("8", "Delete"),
        ("9", "Swap"),
        ("10", "Quit"),
    ];

    let slot_width = (area.width as usize / KEYS.len()).max(6);
    let mut spans = Vec::with_capacity(KEYS.len() * 2);

    for (num, label) in KEYS {
        spans.push(Span::styled(
            num,
            Style::default()
                .fg(Color::White)
                .bg(Color::Black)
                .add_modifier(Modifier::BOLD),
        ));
        let label_budget = slot_width.saturating_sub(num.len());
        let clipped_label = truncate_right(label, label_budget);
        let padded_label = pad_right(&clipped_label, label_budget);
        spans.push(Span::styled(
            padded_label,
            Style::default().fg(Color::Black).bg(BG_ACTIVE_ROW),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(BG_ACTIVE_ROW)),
        area,
    );
}

fn render_dialog(frame: &mut Frame, area: Rect, dialog: &Dialog) {
    match dialog {
        Dialog::CreateDir { input } => {
            render_input_dialog(
                frame,
                area,
                " Create Directory (F7) ",
                "New directory name (supports nested paths like a/b):",
                input,
            );
        }
        Dialog::NewFile { input } => {
            render_input_dialog(
                frame,
                area,
                " New File & Edit (Shift+F4) ",
                "Filename to create and open in editor:",
                input,
            );
        }
        Dialog::Rename { target, input } => {
            let old_name = target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| target.display().to_string());
            render_input_dialog(
                frame,
                area,
                " Rename (F2) ",
                &format!("Rename '{old_name}' to:"),
                input,
            );
        }
        Dialog::Transfer { op, sources, input } => {
            let prompt = if sources.len() == 1 {
                let name = sources[0]
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| sources[0].display().to_string());
                format!("{} '{}' to:", op.verb(), name)
            } else {
                format!("{} {} selected items to:", op.verb(), sources.len())
            };
            let title = format!(" {} ", op.verb());
            render_input_dialog(frame, area, &title, &prompt, input);
        }
        Dialog::ConfirmOverwrite { op, conflicts, .. } => {
            let sample = conflicts
                .first()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let body = if conflicts.len() == 1 {
                format!("Destination already exists:\n{sample}\n\nOverwrite it?")
            } else {
                format!(
                    "{} destination items already exist (e.g. {sample}).\n\nOverwrite existing items?",
                    conflicts.len()
                )
            };
            render_confirm_dialog(
                frame,
                area,
                &format!(" Confirm {} Overwrite ", op.verb()),
                &body,
                true,
            );
        }
        Dialog::ConfirmRenameOverwrite { new_name, .. } => {
            let body = format!(
                "'{}' already exists in this directory.\n\nOverwrite it?",
                new_name.trim()
            );
            render_confirm_dialog(frame, area, " Confirm Rename Overwrite ", &body, true);
        }
        Dialog::ConfirmDelete { targets } => {
            let body = if targets.len() == 1 {
                let name = targets[0]
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| targets[0].display().to_string());
                format!("Permanently delete '{name}'?\n\nThis cannot be undone.")
            } else {
                format!(
                    "Permanently delete {} selected items?\n\nThis cannot be undone.",
                    targets.len()
                )
            };
            render_confirm_dialog(frame, area, " Confirm Delete (F8) ", &body, true);
        }
        Dialog::Pack {
            sources,
            dest_input,
            password_input,
            focus_password,
        } => {
            render_pack_dialog(frame, area, sources.len(), dest_input, password_input, *focus_password);
        }
        Dialog::ConfirmPackOverwrite { archive_path, .. } => {
            let body = format!(
                "Archive already exists:\n{}\n\nOverwrite it?",
                archive_path.display()
            );
            render_confirm_dialog(frame, area, " Confirm Archive Overwrite ", &body, true);
        }
        Dialog::Unpack {
            archive_path,
            format_label,
            dest_input,
        } => {
            let name = archive_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| archive_path.display().to_string());
            render_input_dialog(
                frame,
                area,
                &format!(" Unpack {format_label} (Alt+F9 / u) "),
                &format!("Extract '{name}' into:"),
                dest_input,
            );
        }
        Dialog::UnpackPassword {
            archive_path,
            password_input,
            wrong_password,
            ..
        } => {
            let name = archive_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| archive_path.display().to_string());
            let prompt = if *wrong_password {
                format!("Incorrect password for '{name}' — try again:")
            } else {
                format!("Enter password for '{name}':")
            };
            render_masked_input_dialog(frame, area, " Archive Password ", &prompt, password_input);
        }
        Dialog::SelectDrive {
            side,
            locations,
            cursor,
        } => {
            render_drive_dialog(frame, area, *side, locations, *cursor);
        }
        Dialog::Help => render_help_dialog(frame, area),
    }
}

fn render_drive_dialog(
    frame: &mut Frame,
    area: Rect,
    side: PanelSide,
    locations: &[DriveLocation],
    cursor: usize,
) {
    let side_name = match side {
        PanelSide::Left => "Left Panel",
        PanelSide::Right => "Right Panel",
    };
    let desired_height = (locations.len() as u16 + 6).clamp(8, 18);
    let popup = centered_rect(
        area,
        62.min(area.width.saturating_sub(4)),
        desired_height.min(area.height.saturating_sub(2)),
    );
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            format!(" Switch Drive / Mount — {side_name} "),
            Style::default()
                .fg(Color::Black)
                .bg(BG_DIALOG)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Black).bg(BG_DIALOG))
        .style(Style::default().bg(BG_DIALOG).fg(Color::Black));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([Constraint::Min(2), Constraint::Length(1)])
        .split(inner);

    let visible = rows[0].height as usize;
    let scroll = if cursor >= visible {
        cursor + 1 - visible
    } else {
        0
    };
    let width = rows[0].width as usize;

    let mut lines = Vec::with_capacity(visible);
    for i in 0..visible {
        let idx = scroll + i;
        if let Some(loc) = locations.get(idx) {
            let is_sel = idx == cursor;
            let text = pad_right(&truncate_right(&format!(" {}", loc.label), width), width);
            let style = if is_sel {
                Style::default()
                    .fg(Color::White)
                    .bg(BG_INPUT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Black).bg(BG_DIALOG)
            };
            lines.push(Line::from(Span::styled(text, style)));
        }
    }
    frame.render_widget(Paragraph::new(lines), rows[0]);

    frame.render_widget(
        Paragraph::new(" [↑/↓] Choose   [Letter] Jump   [Enter] Open   [Esc] Cancel ")
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Rgb(50, 60, 80)).bg(BG_DIALOG)),
        rows[1],
    );
}

fn render_pack_dialog(
    frame: &mut Frame,
    area: Rect,
    source_count: usize,
    dest_input: &InputBox,
    password_input: &InputBox,
    focus_password: bool,
) {
    let popup = centered_rect(area, 72.min(area.width.saturating_sub(4)), 13);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            " Pack Archive (Alt+F5 / p) ",
            Style::default()
                .fg(Color::Black)
                .bg(BG_DIALOG)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Black).bg(BG_DIALOG))
        .style(Style::default().bg(BG_DIALOG).fg(Color::Black));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([
            Constraint::Length(1), // Dest label
            Constraint::Length(1), // Dest input
            Constraint::Length(1), // Spacer
            Constraint::Length(1), // Password label
            Constraint::Length(1), // Password input
            Constraint::Length(1), // Spacer
            Constraint::Length(1), // Hints
        ])
        .split(inner);

    let item_label = if source_count == 1 {
        "Pack 1 item to (.zip or .7z — press F2 to toggle):".to_string()
    } else {
        format!("Pack {source_count} items to (.zip or .7z — press F2 to toggle):")
    };
    frame.render_widget(
        Paragraph::new(truncate_right(&item_label, rows[0].width as usize))
            .style(Style::default().fg(Color::Black).bg(BG_DIALOG)),
        rows[0],
    );

    render_field_box(frame, rows[1], dest_input, false, !focus_password);

    frame.render_widget(
        Paragraph::new("Password (optional, AES-256 — leave empty for none):")
            .style(Style::default().fg(Color::Black).bg(BG_DIALOG)),
        rows[3],
    );

    render_field_box(frame, rows[4], password_input, true, focus_password);

    frame.render_widget(
        Paragraph::new(" [Tab] Switch Field   [F2] .zip/.7z   [Enter] Pack   [Esc] Cancel ")
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Rgb(50, 60, 80)).bg(BG_DIALOG)),
        rows[6],
    );
}

fn render_masked_input_dialog(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    prompt: &str,
    input: &InputBox,
) {
    let popup = centered_rect(area, 64.min(area.width.saturating_sub(4)), 9);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Black)
                .bg(BG_DIALOG)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Black).bg(BG_DIALOG))
        .style(Style::default().bg(BG_DIALOG).fg(Color::Black));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(inner);

    frame.render_widget(
        Paragraph::new(truncate_right(prompt, rows[0].width as usize))
            .style(Style::default().fg(Color::Black).bg(BG_DIALOG)),
        rows[0],
    );

    render_field_box(frame, rows[2], input, true, true);

    frame.render_widget(
        Paragraph::new(" [Enter] Unlock & Extract    [Esc] Cancel ")
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Rgb(50, 60, 80)).bg(BG_DIALOG)),
        rows[4],
    );
}

fn render_field_box(
    frame: &mut Frame,
    rect: Rect,
    input: &InputBox,
    masked: bool,
    focused: bool,
) {
    let field_width = rect.width.max(1) as usize;
    let char_count = input.value.chars().count();
    let scroll_offset = if input.cursor >= field_width {
        input.cursor + 1 - field_width
    } else {
        0
    };

    let visible_text: String = if masked {
        let vis_len = char_count.saturating_sub(scroll_offset).min(field_width);
        "•".repeat(vis_len)
    } else {
        input
            .value
            .chars()
            .skip(scroll_offset)
            .take(field_width)
            .collect()
    };
    let padded = pad_right(&visible_text, field_width);

    let (fg, bg) = if focused {
        (Color::White, BG_INPUT)
    } else {
        (Color::Rgb(200, 210, 225), Color::Rgb(58, 72, 102))
    };

    frame.render_widget(
        Paragraph::new(Span::styled(
            padded,
            Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
        )),
        rect,
    );

    if focused {
        let cursor_x = rect.x + (input.cursor - scroll_offset) as u16;
        frame.set_cursor_position((cursor_x.min(rect.x + rect.width.saturating_sub(1)), rect.y));
    }
}

fn render_input_dialog(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    prompt: &str,
    input: &InputBox,
) {
    let popup = centered_rect(area, 68.min(area.width.saturating_sub(4)), 9);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Black)
                .bg(BG_DIALOG)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Black).bg(BG_DIALOG))
        .style(Style::default().bg(BG_DIALOG).fg(Color::Black));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([
            Constraint::Length(1), // Prompt
            Constraint::Length(1), // Spacer
            Constraint::Length(1), // Input field
            Constraint::Length(1), // Spacer
            Constraint::Length(1), // Hint
        ])
        .split(inner);

    frame.render_widget(
        Paragraph::new(truncate_right(prompt, rows[0].width as usize))
            .style(Style::default().fg(Color::Black).bg(BG_DIALOG)),
        rows[0],
    );

    let field_width = rows[2].width.max(1) as usize;
    let chars: Vec<char> = input.value.chars().collect();
    let scroll_offset = if input.cursor >= field_width {
        input.cursor + 1 - field_width
    } else {
        0
    };
    let visible_text: String = chars
        .iter()
        .skip(scroll_offset)
        .take(field_width)
        .collect();
    let padded_input = pad_right(&visible_text, field_width);

    frame.render_widget(
        Paragraph::new(Span::styled(
            padded_input,
            Style::default()
                .fg(Color::White)
                .bg(BG_INPUT)
                .add_modifier(Modifier::BOLD),
        )),
        rows[2],
    );

    let cursor_x = rows[2].x + (input.cursor - scroll_offset) as u16;
    let cursor_y = rows[2].y;
    frame.set_cursor_position((cursor_x.min(rows[2].x + rows[2].width - 1), cursor_y));

    frame.render_widget(
        Paragraph::new(" [Enter] Confirm    [Esc] Cancel    [Ctrl+U] Clear ")
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Rgb(50, 60, 80)).bg(BG_DIALOG)),
        rows[4],
    );
}

fn render_confirm_dialog(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    body: &str,
    danger: bool,
) {
    let popup = centered_rect(area, 64.min(area.width.saturating_sub(4)), 10);
    frame.render_widget(Clear, popup);

    let (bg, fg) = if danger {
        (BG_DANGER_DIALOG, Color::White)
    } else {
        (BG_DIALOG, Color::Black)
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(fg).bg(bg))
        .style(Style::default().bg(bg).fg(fg));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(inner);

    frame.render_widget(
        Paragraph::new(body)
            .wrap(Wrap { trim: false })
            .alignment(Alignment::Center)
            .style(Style::default().fg(fg).bg(bg)),
        rows[0],
    );

    frame.render_widget(
        Paragraph::new(" [Enter / Y] Yes    [Esc / N] No ")
            .alignment(Alignment::Center)
            .style(
                Style::default()
                    .fg(FG_MARKED)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
        rows[1],
    );
}

fn render_help_dialog(frame: &mut Frame, area: Rect) {
    let popup = centered_rect(
        area,
        68.min(area.width.saturating_sub(4)),
        25.min(area.height.saturating_sub(2)),
    );
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            " radimcmd — Keyboard Shortcuts ",
            Style::default()
                .fg(Color::Black)
                .bg(BG_DIALOG)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Black).bg(BG_DIALOG))
        .style(Style::default().bg(BG_DIALOG).fg(Color::Black));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let help_lines = vec![
        "  Tab                 Switch active panel",
        "  Up/Down / j/k       Move cursor (PgUp/PgDn/Home/End)",
        "  Enter               Open directory",
        "  Backspace           Go to parent directory",
        "  Space / Insert      Mark / unmark item (Esc clears)",
        "  /                   Quick-filter active panel (Esc clears)",
        "  F2 / Shift+F6 / r   Rename item",
        "  F3                  View file (Text/Hex, Shift+Arr/^C Copy)",
        "  F4                  Built-in Notepad editor (^S/^C/^X/^V/^Z)",
        "  Shift+F4 / n        Create & edit new file",
        "  Ctrl+E              Open file in external $EDITOR",
        "  F5                  Copy to opposite panel",
        "  F6                  Move to opposite panel",
        "  F7                  Create directory (supports a/b)",
        "  F8 / Delete         Delete selected item(s)",
        "  Alt+F5 / p          Pack to .zip or .7z (optional AES-256)",
        "  Alt+F9 / u          Unpack .zip/.7z/.rar (+ split & password)",
        "  F9 / Ctrl+U         Swap left and right panels",
        "  Alt+F1 / F2 / d     Switch drive / mount (Left / Right / Active)",
        "  . / Ctrl+H          Toggle hidden files",
        "  s                   Cycle sort (Name / Size / Date)",
        "  =  /  ~  /  Ctrl+R  Sync panels / Home / Refresh",
        "  F10 / q             Quit",
        "",
        "             Press Esc or Enter to close",
    ];

    let text: Vec<Line> = help_lines.into_iter().map(Line::from).collect();
    frame.render_widget(
        Paragraph::new(text).style(Style::default().fg(Color::Black).bg(BG_DIALOG)),
        inner,
    );
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

fn truncate_left(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let tail: String = s.chars().skip(count - (max_chars - 1)).collect();
    format!("…{tail}")
}

fn truncate_right(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let head: String = s.chars().take(max_chars - 1).collect();
    format!("{head}…")
}

fn pad_right(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width {
        s.chars().take(width).collect()
    } else {
        format!("{s}{}", " ".repeat(width - len))
    }
}
