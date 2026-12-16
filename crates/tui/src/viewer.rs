use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use radimcmd_core::{AppClipboard, FilePreview, TextPos, ViewMode};
use ratatui::layout::Rect;

use crate::app::InputBox;
use crate::editor::format_copy_status;

/// Outcome of handling a key event inside the built-in file viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerAction {
    Continue,
    Close,
    OpenInternalEditor(PathBuf),
    OpenExternalEditor(PathBuf),
}

/// Interactive state for the full-screen built-in file viewer (`F3`).
#[derive(Debug, Clone)]
pub struct ViewerState {
    pub preview: FilePreview,
    pub mode: ViewMode,
    pub scroll_y: usize,
    pub scroll_x: usize,
    pub cursor: TextPos,
    pub anchor: Option<TextPos>,
    pub show_line_numbers: bool,
    pub wrap: bool,
    pub search_input: Option<InputBox>,
    pub search_query: String,
    pub matches: Vec<usize>,
    pub current_match: Option<usize>,
    pub visible_rows: usize,
    pub content_area: Rect,
    pub gutter_width: usize,
    pub status_msg: Option<String>,
}

impl ViewerState {
    pub fn new(preview: FilePreview) -> Self {
        let mode = preview.default_mode();
        Self {
            preview,
            mode,
            scroll_y: 0,
            scroll_x: 0,
            cursor: TextPos::default(),
            anchor: None,
            show_line_numbers: true,
            wrap: false,
            search_input: None,
            search_query: String::new(),
            matches: Vec::new(),
            current_match: None,
            visible_rows: 20,
            content_area: Rect::default(),
            gutter_width: 0,
            status_msg: None,
        }
    }

    pub fn total_lines(&self) -> usize {
        self.preview.line_count(self.mode)
    }

    pub fn max_scroll_y(&self) -> usize {
        self.total_lines().saturating_sub(self.visible_rows.max(1))
    }

    pub fn clamp_scroll(&mut self) {
        self.scroll_y = self.scroll_y.min(self.max_scroll_y());
    }

    pub fn line_text(&self, idx: usize) -> String {
        match self.mode {
            ViewMode::Text => self.preview.text_lines.get(idx).cloned().unwrap_or_default(),
            ViewMode::Hex => self.preview.format_hex_line(idx),
        }
    }

    pub fn line_len(&self, idx: usize) -> usize {
        self.line_text(idx).chars().count()
    }

    pub fn selection_range(&self) -> Option<(TextPos, TextPos)> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            None
        } else if anchor < self.cursor {
            Some((anchor, self.cursor))
        } else {
            Some((self.cursor, anchor))
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection_range()?;
        if start.line == end.line {
            let line = self.line_text(start.line);
            let slice: String = line
                .chars()
                .skip(start.col)
                .take(end.col.saturating_sub(start.col))
                .collect();
            return Some(slice);
        }

        let mut out = String::new();
        let first = self.line_text(start.line);
        out.extend(first.chars().skip(start.col));
        for idx in (start.line + 1)..end.line {
            out.push('\n');
            out.push_str(&self.line_text(idx));
        }
        out.push('\n');
        let last = self.line_text(end.line);
        out.extend(last.chars().take(end.col));
        Some(out)
    }

    pub fn is_match_line(&self, line_idx: usize) -> bool {
        self.matches.binary_search(&line_idx).is_ok()
    }

    pub fn is_active_match_line(&self, line_idx: usize) -> bool {
        self.current_match
            .and_then(|idx| self.matches.get(idx))
            .is_some_and(|&m| m == line_idx)
    }

    pub fn handle_key(&mut self, key: KeyEvent, clipboard: &mut AppClipboard) -> ViewerAction {
        if let Some(mut input) = self.search_input.take() {
            match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let query = input.value.trim().to_string();
                    self.apply_search(query);
                }
                _ => {
                    input.handle_key(key);
                    self.search_input = Some(input);
                }
            }
            return ViewerAction::Continue;
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let page = self.visible_rows.saturating_sub(1).max(1);

        self.status_msg = None;

        match key.code {
            // Copy selection (or current line) with Ctrl+C
            KeyCode::Char('c' | 'C') if ctrl => {
                if let Some(text) = self.selected_text() {
                    let chars = text.chars().count();
                    let os = clipboard.set_text(&text);
                    self.status_msg = Some(format_copy_status(chars, false, os));
                } else {
                    let line = self.line_text(self.cursor.line);
                    let chars = line.chars().count();
                    let os = clipboard.set_text(&line);
                    self.status_msg = Some(format_copy_status(chars, true, os));
                }
            }

            // Select All (Ctrl+A)
            KeyCode::Char('a' | 'A') if ctrl => {
                let last_line = self.total_lines().saturating_sub(1);
                self.anchor = Some(TextPos::new(0, 0));
                self.cursor = TextPos::new(last_line, self.line_len(last_line));
                self.status_msg = Some("Selected entire file — press Ctrl+C to copy".into());
            }

            // Close viewer (Esc clears selection first if active)
            KeyCode::Esc => {
                if self.selection_range().is_some() {
                    self.anchor = None;
                } else {
                    return ViewerAction::Close;
                }
            }
            KeyCode::F(3) | KeyCode::F(10) | KeyCode::Char('q') => {
                return ViewerAction::Close;
            }

            // Switch to external or internal editor
            KeyCode::Char('e' | 'E') if ctrl => {
                return ViewerAction::OpenExternalEditor(self.preview.path.clone());
            }
            KeyCode::Char('e' | 'E') => {
                return ViewerAction::OpenInternalEditor(self.preview.path.clone());
            }

            // View options
            KeyCode::F(4) | KeyCode::Char('x' | 'X') => {
                self.toggle_mode();
            }
            KeyCode::Char('w' | 'W') => {
                self.wrap = !self.wrap;
                if self.wrap {
                    self.scroll_x = 0;
                    self.anchor = None;
                }
            }
            KeyCode::Char('l' | 'L') if !ctrl => {
                self.show_line_numbers = !self.show_line_numbers;
            }
            KeyCode::Char('/') => {
                self.search_input = Some(InputBox::new(self.search_query.clone()));
            }
            KeyCode::Char('n') => self.jump_match(true),
            KeyCode::Char('N') => self.jump_match(false),

            // Selection & cursor movement
            KeyCode::Left if shift => self.move_cursor_left(true),
            KeyCode::Right if shift => self.move_cursor_right(true),
            KeyCode::Up if shift => {
                let line = self.cursor.line.saturating_sub(1);
                self.set_cursor(TextPos::new(line, self.cursor.col), true);
            }
            KeyCode::Down if shift => {
                let line = (self.cursor.line + 1).min(self.total_lines().saturating_sub(1));
                self.set_cursor(TextPos::new(line, self.cursor.col), true);
            }
            KeyCode::Home if shift => self.set_cursor(TextPos::new(self.cursor.line, 0), true),
            KeyCode::End if shift => {
                let end = self.line_len(self.cursor.line);
                self.set_cursor(TextPos::new(self.cursor.line, end), true);
            }

            // Normal scrolling
            KeyCode::Up | KeyCode::Char('k') => {
                self.anchor = None;
                self.scroll_y = self.scroll_y.saturating_sub(1);
                self.cursor.line = self.scroll_y;
                self.cursor.col = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.anchor = None;
                self.scroll_y = (self.scroll_y + 1).min(self.max_scroll_y());
                self.cursor.line = self.scroll_y;
                self.cursor.col = 0;
            }
            KeyCode::Left => {
                self.scroll_x = self.scroll_x.saturating_sub(4);
            }
            KeyCode::Right => {
                if !self.wrap {
                    self.scroll_x = self.scroll_x.saturating_add(4);
                }
            }
            KeyCode::PageUp | KeyCode::Char('b') => {
                self.anchor = None;
                self.scroll_y = self.scroll_y.saturating_sub(page);
                self.cursor.line = self.scroll_y;
                self.cursor.col = 0;
            }
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.anchor = None;
                self.scroll_y = (self.scroll_y + page).min(self.max_scroll_y());
                self.cursor.line = self.scroll_y;
                self.cursor.col = 0;
            }
            KeyCode::Home | KeyCode::Char('g') => {
                self.anchor = None;
                self.scroll_y = 0;
                self.scroll_x = 0;
                self.cursor = TextPos::default();
            }
            KeyCode::End | KeyCode::Char('G') => {
                self.anchor = None;
                self.scroll_y = self.max_scroll_y();
                self.cursor = TextPos::new(self.total_lines().saturating_sub(1), 0);
            }
            _ => {}
        }

        ViewerAction::Continue
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.search_input.is_some() {
            return;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.scroll_y = self.scroll_y.saturating_sub(3);
            }
            MouseEventKind::ScrollDown => {
                self.scroll_y = (self.scroll_y + 3).min(self.max_scroll_y());
            }
            MouseEventKind::Down(MouseButton::Left) if !self.wrap => {
                if let Some(pos) = self.screen_to_pos(mouse.column, mouse.row) {
                    let extend = mouse.modifiers.contains(KeyModifiers::SHIFT);
                    self.set_cursor(pos, extend);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if !self.wrap => {
                if let Some(pos) = self.screen_to_pos(mouse.column, mouse.row) {
                    self.set_cursor(pos, true);
                }
            }
            _ => {}
        }
    }

    fn set_cursor(&mut self, pos: TextPos, extend: bool) {
        let line = pos.line.min(self.total_lines().saturating_sub(1));
        let col = pos.col.min(self.line_len(line));
        let clamped = TextPos::new(line, col);
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = clamped;
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
        self.ensure_cursor_visible();
    }

    fn move_cursor_left(&mut self, extend: bool) {
        let target = if self.cursor.col > 0 {
            TextPos::new(self.cursor.line, self.cursor.col - 1)
        } else if self.cursor.line > 0 {
            let prev = self.cursor.line - 1;
            TextPos::new(prev, self.line_len(prev))
        } else {
            self.cursor
        };
        self.set_cursor(target, extend);
    }

    fn move_cursor_right(&mut self, extend: bool) {
        let len = self.line_len(self.cursor.line);
        let target = if self.cursor.col < len {
            TextPos::new(self.cursor.line, self.cursor.col + 1)
        } else if self.cursor.line + 1 < self.total_lines() {
            TextPos::new(self.cursor.line + 1, 0)
        } else {
            self.cursor
        };
        self.set_cursor(target, extend);
    }

    fn ensure_cursor_visible(&mut self) {
        let rows = self.visible_rows.max(1);
        if self.cursor.line < self.scroll_y {
            self.scroll_y = self.cursor.line;
        } else if self.cursor.line >= self.scroll_y + rows {
            self.scroll_y = self.cursor.line + 1 - rows;
        }
    }

    fn screen_to_pos(&self, col: u16, row: u16) -> Option<TextPos> {
        let area = self.content_area;
        if col < area.x
            || col >= area.x.saturating_add(area.width)
            || row < area.y
            || row >= area.y.saturating_add(area.height)
        {
            return None;
        }
        let line = self.scroll_y + (row - area.y) as usize;
        let text_x = (col - area.x) as usize;
        let doc_col = self.scroll_x + text_x.saturating_sub(self.gutter_width);
        Some(TextPos::new(line, doc_col))
    }

    fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            ViewMode::Text => ViewMode::Hex,
            ViewMode::Hex => ViewMode::Text,
        };
        self.scroll_y = 0;
        self.scroll_x = 0;
        self.cursor = TextPos::default();
        self.anchor = None;
        if !self.search_query.is_empty() {
            let query = self.search_query.clone();
            self.apply_search(query);
        }
    }

    fn apply_search(&mut self, query: String) {
        self.search_query = query;
        self.matches = self.preview.find_matches(&self.search_query, self.mode);
        if self.matches.is_empty() {
            self.current_match = None;
        } else {
            let first = self
                .matches
                .iter()
                .position(|&line| line >= self.scroll_y)
                .unwrap_or(0);
            self.current_match = Some(first);
            let target = self.matches[first];
            self.cursor = TextPos::new(target, 0);
            self.center_on_line(target);
        }
    }

    fn jump_match(&mut self, forward: bool) {
        if self.matches.is_empty() {
            return;
        }
        let len = self.matches.len();
        let next = match self.current_match {
            Some(idx) if forward => (idx + 1) % len,
            Some(idx) => (idx + len - 1) % len,
            None => 0,
        };
        self.current_match = Some(next);
        let target = self.matches[next];
        self.cursor = TextPos::new(target, 0);
        self.center_on_line(target);
    }

    fn center_on_line(&mut self, line: usize) {
        let half = self.visible_rows / 2;
        self.scroll_y = line.saturating_sub(half).min(self.max_scroll_y());
    }
}
