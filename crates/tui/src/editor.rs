use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use radimcmd_core::{AppClipboard, TextDocument, TextPos};
use ratatui::layout::Rect;

use crate::app::InputBox;

/// Outcome of handling a key event inside the built-in Notepad-style editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorAction {
    Continue,
    Close { saved_path: Option<PathBuf> },
    OpenExternal(PathBuf),
}

/// Interactive state for the full-screen built-in text editor (`F4`).
#[derive(Debug, Clone)]
pub struct EditorState {
    pub doc: TextDocument,
    pub scroll_y: usize,
    pub scroll_x: usize,
    pub visible_rows: usize,
    pub visible_cols: usize,
    pub content_area: Rect,
    pub gutter_width: usize,
    pub find_input: Option<InputBox>,
    pub last_find: String,
    pub confirm_close: bool,
    pub status_msg: Option<String>,
}

impl EditorState {
    pub fn new(doc: TextDocument) -> Self {
        Self {
            doc,
            scroll_y: 0,
            scroll_x: 0,
            visible_rows: 20,
            visible_cols: 80,
            content_area: Rect::default(),
            gutter_width: 5,
            find_input: None,
            last_find: String::new(),
            confirm_close: false,
            status_msg: None,
        }
    }

    pub fn ensure_cursor_visible(&mut self) {
        let rows = self.visible_rows.max(1);
        if self.doc.cursor.line < self.scroll_y {
            self.scroll_y = self.doc.cursor.line;
        } else if self.doc.cursor.line >= self.scroll_y + rows {
            self.scroll_y = self.doc.cursor.line + 1 - rows;
        }

        let cols = self.visible_cols.max(1);
        if self.doc.cursor.col < self.scroll_x {
            self.scroll_x = self.doc.cursor.col;
        } else if self.doc.cursor.col >= self.scroll_x + cols {
            self.scroll_x = self.doc.cursor.col + 1 - cols;
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent, clipboard: &mut AppClipboard) -> EditorAction {
        if self.confirm_close {
            return self.handle_confirm_close_key(key);
        }

        if let Some(mut input) = self.find_input.take() {
            match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let query = input.value.clone();
                    self.last_find = query.clone();
                    if !query.is_empty() {
                        if self.doc.find_next(&query) {
                            self.status_msg = Some(format!("Found '{query}'"));
                            self.ensure_cursor_visible();
                        } else {
                            self.status_msg = Some(format!("Not found: '{query}'"));
                        }
                    }
                }
                _ => {
                    input.handle_key(key);
                    self.find_input = Some(input);
                }
            }
            return EditorAction::Continue;
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let page = self.visible_rows.saturating_sub(1).max(1);

        // Clear transient status on new keypress
        self.status_msg = None;

        match key.code {
            // Close editor
            KeyCode::Esc | KeyCode::F(10) => {
                if self.doc.dirty {
                    self.confirm_close = true;
                    return EditorAction::Continue;
                }
                return EditorAction::Close { saved_path: None };
            }

            // Save (Ctrl+S or F2)
            KeyCode::Char('s' | 'S') if ctrl => self.save_file(),
            KeyCode::F(2) => self.save_file(),

            // Open in external $EDITOR (Ctrl+E)
            KeyCode::Char('e' | 'E') if ctrl => {
                if self.doc.dirty {
                    self.status_msg =
                        Some("Save changes first (Ctrl+S) before opening external editor".into());
                } else {
                    return EditorAction::OpenExternal(self.doc.path.clone());
                }
            }

            // Clipboard: Copy / Cut / Paste
            KeyCode::Char('c' | 'C') if ctrl => {
                if let Some(text) = self.doc.selected_text() {
                    let chars = text.chars().count();
                    let os = clipboard.set_text(&text);
                    self.status_msg = Some(format_copy_status(chars, false, os));
                } else if let Some(line) = self.doc.lines.get(self.doc.cursor.line) {
                    let chars = line.chars().count();
                    let os = clipboard.set_text(line);
                    self.status_msg = Some(format_copy_status(chars, true, os));
                }
            }
            KeyCode::Char('x' | 'X') if ctrl => {
                if let Some(text) = self.doc.cut_selection() {
                    let chars = text.chars().count();
                    let _ = clipboard.set_text(&text);
                    self.status_msg = Some(format!("Cut {chars} char(s)"));
                } else {
                    self.status_msg = Some("Select text first to cut (Shift+Arrows)".into());
                }
            }
            KeyCode::Char('v' | 'V') if ctrl => {
                if let Some(text) = clipboard.get_text() {
                    let chars = text.chars().count();
                    self.doc.insert_text(&text);
                    self.status_msg = Some(format!("Pasted {chars} char(s)"));
                } else {
                    self.status_msg = Some("Clipboard is empty".into());
                }
            }

            // Select All (Ctrl+A)
            KeyCode::Char('a' | 'A') if ctrl => {
                self.doc.select_all();
                self.status_msg = Some("Selected all text".into());
            }

            // Undo / Redo
            KeyCode::Char('z' | 'Z') if ctrl && shift => {
                if self.doc.redo() {
                    self.status_msg = Some("Redo".into());
                }
            }
            KeyCode::Char('z' | 'Z') if ctrl => {
                if self.doc.undo() {
                    self.status_msg = Some("Undo".into());
                }
            }
            KeyCode::Char('y' | 'Y') if ctrl => {
                if self.doc.redo() {
                    self.status_msg = Some("Redo".into());
                }
            }

            // Find (Ctrl+F) and Find Next (F3)
            KeyCode::Char('f' | 'F') if ctrl => {
                self.find_input = Some(InputBox::new(self.last_find.clone()));
            }
            KeyCode::F(3) => {
                if self.last_find.is_empty() {
                    self.find_input = Some(InputBox::new(""));
                } else {
                    let query = self.last_find.clone();
                    if self.doc.find_next(&query) {
                        self.status_msg = Some(format!("Found '{query}'"));
                    } else {
                        self.status_msg = Some(format!("Not found: '{query}'"));
                    }
                }
            }

            // Navigation & Shift-Selection
            KeyCode::Left => self.doc.move_left(shift),
            KeyCode::Right => self.doc.move_right(shift),
            KeyCode::Up => self.doc.move_up(1, shift),
            KeyCode::Down => self.doc.move_down(1, shift),
            KeyCode::PageUp => self.doc.move_up(page, shift),
            KeyCode::PageDown => self.doc.move_down(page, shift),
            KeyCode::Home if ctrl => self.doc.move_doc_start(shift),
            KeyCode::End if ctrl => self.doc.move_doc_end(shift),
            KeyCode::Home => self.doc.move_home(shift),
            KeyCode::End => self.doc.move_end(shift),

            // Editing
            KeyCode::Enter => self.doc.insert_newline(),
            KeyCode::Backspace => self.doc.backspace(),
            KeyCode::Delete => self.doc.delete(),
            KeyCode::Tab => self.doc.insert_tab(),
            KeyCode::Char(c) if !ctrl && !alt => self.doc.insert_char(c),

            _ => {}
        }

        self.ensure_cursor_visible();
        EditorAction::Continue
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.confirm_close || self.find_input.is_some() {
            return;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.scroll_y = self.scroll_y.saturating_sub(3);
            }
            MouseEventKind::ScrollDown => {
                let max_y = self.doc.lines.len().saturating_sub(1);
                self.scroll_y = (self.scroll_y + 3).min(max_y);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(pos) = self.screen_to_pos(mouse.column, mouse.row) {
                    let extend = mouse.modifiers.contains(KeyModifiers::SHIFT);
                    self.doc.set_cursor(pos, extend);
                    self.ensure_cursor_visible();
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(pos) = self.screen_to_pos(mouse.column, mouse.row) {
                    self.doc.set_cursor(pos, true);
                    self.ensure_cursor_visible();
                }
            }
            _ => {}
        }
    }

    fn handle_confirm_close_key(&mut self, key: KeyEvent) -> EditorAction {
        match key.code {
            KeyCode::Enter | KeyCode::Char('y' | 'Y') => match self.doc.save() {
                Ok(()) => EditorAction::Close {
                    saved_path: Some(self.doc.path.clone()),
                },
                Err(err) => {
                    self.confirm_close = false;
                    self.status_msg = Some(err.to_string());
                    EditorAction::Continue
                }
            },
            KeyCode::Char('n' | 'N') => EditorAction::Close { saved_path: None },
            KeyCode::Esc => {
                self.confirm_close = false;
                EditorAction::Continue
            }
            _ => EditorAction::Continue,
        }
    }

    fn save_file(&mut self) {
        match self.doc.save() {
            Ok(()) => {
                let name = self
                    .doc
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.doc.path.display().to_string());
                self.status_msg = Some(format!("Saved '{name}'"));
            }
            Err(err) => {
                self.status_msg = Some(err.to_string());
            }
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
}

pub fn format_copy_status(chars: usize, whole_line: bool, os_clipboard: bool) -> String {
    let target = if os_clipboard {
        "clipboard"
    } else {
        "internal clipboard"
    };
    if whole_line {
        format!("Copied line ({chars} chars) to {target}")
    } else {
        format!("Copied {chars} char(s) to {target}")
    }
}
