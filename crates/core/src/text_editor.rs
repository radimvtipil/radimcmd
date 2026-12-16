use std::fs;
use std::path::{Path, PathBuf};

use crate::ops::FsError;

/// Maximum file size opened in the lightweight internal editor (10 MiB).
pub const MAX_EDITOR_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_UNDO_HISTORY: usize = 200;

/// 0-based `(line, char_column)` position inside a text document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct TextPos {
    pub line: usize,
    pub col: usize,
}

impl TextPos {
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

#[derive(Debug, Clone)]
struct Snapshot {
    lines: Vec<String>,
    cursor: TextPos,
    anchor: Option<TextPos>,
}

/// Lightweight, UTF-8 safe Notepad-style text buffer shared by TUI and future GUI.
#[derive(Debug, Clone)]
pub struct TextDocument {
    pub path: PathBuf,
    pub lines: Vec<String>,
    pub cursor: TextPos,
    pub anchor: Option<TextPos>,
    pub dirty: bool,
    pub crlf: bool,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
}

impl TextDocument {
    /// Load an existing UTF-8 text file, or initialize an empty buffer if `path` does not exist yet.
    pub fn load_or_new(path: &Path) -> Result<Self, FsError> {
        if !path.exists() {
            return Ok(Self::empty(path.to_path_buf()));
        }

        let meta = fs::metadata(path).map_err(|source| FsError::Io {
            action: "inspect file",
            path: path.to_path_buf(),
            source,
        })?;

        if meta.is_dir() {
            return Err(FsError::InvalidName(format!(
                "'{}' is a directory",
                path.display()
            )));
        }

        if meta.len() > MAX_EDITOR_FILE_BYTES {
            return Err(FsError::InvalidName(
                "file is larger than 10 MB — use F3 Viewer or Ctrl+E external editor".into(),
            ));
        }

        let bytes = fs::read(path).map_err(|source| FsError::Io {
            action: "read file",
            path: path.to_path_buf(),
            source,
        })?;

        let sample_len = bytes.len().min(8192);
        if bytes[..sample_len].contains(&0) {
            return Err(FsError::InvalidName(
                "binary file cannot be edited in text editor — use F3 Hex viewer".into(),
            ));
        }

        let content = String::from_utf8(bytes).map_err(|_| {
            FsError::InvalidName(
                "file is not valid UTF-8 — use F3 Viewer or Ctrl+E external editor".into(),
            )
        })?;

        let crlf = content.contains("\r\n");
        let lines = split_into_lines(&content);

        Ok(Self {
            path: path.to_path_buf(),
            lines,
            cursor: TextPos::default(),
            anchor: None,
            dirty: false,
            crlf,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    pub fn empty(path: PathBuf) -> Self {
        Self {
            path,
            lines: vec![String::new()],
            cursor: TextPos::default(),
            anchor: None,
            dirty: false,
            crlf: cfg!(windows),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn save(&mut self) -> Result<(), FsError> {
        let sep = if self.crlf { "\r\n" } else { "\n" };
        let mut out = self.lines.join(sep);
        if !(self.lines.len() == 1 && self.lines[0].is_empty()) {
            out.push_str(sep);
        }

        fs::write(&self.path, out.as_bytes()).map_err(|source| FsError::Io {
            action: "save file",
            path: self.path.clone(),
            source,
        })?;
        self.dirty = false;
        Ok(())
    }

    pub fn line_len(&self, line: usize) -> usize {
        self.lines.get(line).map_or(0, |s| s.chars().count())
    }

    /// Ordered `(start, end)` selection range if a non-empty selection exists.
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

    pub fn has_selection(&self) -> bool {
        self.selection_range().is_some()
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(TextPos::new(0, 0));
        let last_line = self.lines.len().saturating_sub(1);
        self.cursor = TextPos::new(last_line, self.line_len(last_line));
    }

    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection_range()?;
        if start.line == end.line {
            let line = &self.lines[start.line];
            let s = char_to_byte(line, start.col);
            let e = char_to_byte(line, end.col);
            return Some(line[s..e].to_string());
        }

        let mut out = String::new();
        let first = &self.lines[start.line];
        out.push_str(&first[char_to_byte(first, start.col)..]);
        for line in &self.lines[(start.line + 1)..end.line] {
            out.push('\n');
            out.push_str(line);
        }
        out.push('\n');
        let last = &self.lines[end.line];
        out.push_str(&last[..char_to_byte(last, end.col)]);
        Some(out)
    }

    pub fn set_cursor(&mut self, pos: TextPos, extend_selection: bool) {
        let clamped_line = pos.line.min(self.lines.len().saturating_sub(1));
        let clamped_col = pos.col.min(self.line_len(clamped_line));
        let target = TextPos::new(clamped_line, clamped_col);

        if extend_selection {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = target;
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some((start, _)) = self.selection_range() {
            self.cursor = start;
            self.anchor = None;
            return;
        }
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

    pub fn move_right(&mut self, extend: bool) {
        if !extend && let Some((_, end)) = self.selection_range() {
            self.cursor = end;
            self.anchor = None;
            return;
        }
        let len = self.line_len(self.cursor.line);
        let target = if self.cursor.col < len {
            TextPos::new(self.cursor.line, self.cursor.col + 1)
        } else if self.cursor.line + 1 < self.lines.len() {
            TextPos::new(self.cursor.line + 1, 0)
        } else {
            self.cursor
        };
        self.set_cursor(target, extend);
    }

    pub fn move_up(&mut self, rows: usize, extend: bool) {
        let next_line = self.cursor.line.saturating_sub(rows);
        self.set_cursor(TextPos::new(next_line, self.cursor.col), extend);
    }

    pub fn move_down(&mut self, rows: usize, extend: bool) {
        let max_line = self.lines.len().saturating_sub(1);
        let next_line = (self.cursor.line + rows).min(max_line);
        self.set_cursor(TextPos::new(next_line, self.cursor.col), extend);
    }

    pub fn move_home(&mut self, extend: bool) {
        self.set_cursor(TextPos::new(self.cursor.line, 0), extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        let end_col = self.line_len(self.cursor.line);
        self.set_cursor(TextPos::new(self.cursor.line, end_col), extend);
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.set_cursor(TextPos::new(0, 0), extend);
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        let last = self.lines.len().saturating_sub(1);
        self.set_cursor(TextPos::new(last, self.line_len(last)), extend);
    }

    pub fn insert_char(&mut self, ch: char) {
        self.push_undo();
        self.remove_selection_inner();
        let line = &mut self.lines[self.cursor.line];
        let byte_idx = char_to_byte(line, self.cursor.col);
        line.insert(byte_idx, ch);
        self.cursor.col += 1;
        self.dirty = true;
    }

    pub fn insert_tab(&mut self) {
        self.insert_text("    ");
    }

    pub fn insert_newline(&mut self) {
        self.push_undo();
        self.remove_selection_inner();
        let line = &mut self.lines[self.cursor.line];
        let split_byte = char_to_byte(line, self.cursor.col);
        let tail = line.split_off(split_byte);
        self.cursor.line += 1;
        self.cursor.col = 0;
        self.lines.insert(self.cursor.line, tail);
        self.dirty = true;
    }

    pub fn insert_text(&mut self, raw: &str) {
        if raw.is_empty() {
            return;
        }
        self.push_undo();
        self.remove_selection_inner();

        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
        let parts: Vec<&str> = normalized.split('\n').collect();

        if parts.len() == 1 {
            let text = parts[0];
            let line = &mut self.lines[self.cursor.line];
            let byte_idx = char_to_byte(line, self.cursor.col);
            line.insert_str(byte_idx, text);
            self.cursor.col += text.chars().count();
        } else {
            let line = &mut self.lines[self.cursor.line];
            let split_byte = char_to_byte(line, self.cursor.col);
            let tail = line.split_off(split_byte);
            line.push_str(parts[0]);

            let last_idx = parts.len() - 1;
            let mut insert_at = self.cursor.line + 1;
            for mid in &parts[1..last_idx] {
                self.lines.insert(insert_at, (*mid).to_string());
                insert_at += 1;
            }
            let last_part = parts[last_idx];
            let final_col = last_part.chars().count();
            let mut final_line = last_part.to_string();
            final_line.push_str(&tail);
            self.lines.insert(insert_at, final_line);

            self.cursor = TextPos::new(insert_at, final_col);
        }

        self.dirty = true;
    }

    pub fn backspace(&mut self) {
        if self.has_selection() {
            self.push_undo();
            self.remove_selection_inner();
            self.dirty = true;
            return;
        }
        if self.cursor.line == 0 && self.cursor.col == 0 {
            return;
        }

        self.push_undo();
        if self.cursor.col > 0 {
            let line = &mut self.lines[self.cursor.line];
            let end = char_to_byte(line, self.cursor.col);
            let start = char_to_byte(line, self.cursor.col - 1);
            line.replace_range(start..end, "");
            self.cursor.col -= 1;
        } else {
            let current = self.lines.remove(self.cursor.line);
            self.cursor.line -= 1;
            let prev_len = self.line_len(self.cursor.line);
            self.lines[self.cursor.line].push_str(&current);
            self.cursor.col = prev_len;
        }
        self.dirty = true;
    }

    pub fn delete(&mut self) {
        if self.has_selection() {
            self.push_undo();
            self.remove_selection_inner();
            self.dirty = true;
            return;
        }

        let line_len = self.line_len(self.cursor.line);
        if self.cursor.col == line_len && self.cursor.line + 1 >= self.lines.len() {
            return;
        }

        self.push_undo();
        if self.cursor.col < line_len {
            let line = &mut self.lines[self.cursor.line];
            let start = char_to_byte(line, self.cursor.col);
            let end = char_to_byte(line, self.cursor.col + 1);
            line.replace_range(start..end, "");
        } else {
            let next = self.lines.remove(self.cursor.line + 1);
            self.lines[self.cursor.line].push_str(&next);
        }
        self.dirty = true;
    }

    /// Cut the current selection (if any) and return the removed text.
    pub fn cut_selection(&mut self) -> Option<String> {
        let text = self.selected_text()?;
        self.push_undo();
        self.remove_selection_inner();
        self.dirty = true;
        Some(text)
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.redo_stack.push(current);
        self.apply_snapshot(prev);
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.undo_stack.push(current);
        self.apply_snapshot(next);
        self.dirty = true;
        true
    }

    /// Case-insensitive search starting after the current cursor, wrapping around the document.
    /// When found, selects the matched text and returns `true`.
    pub fn find_next(&mut self, query: &str) -> bool {
        let needle = query.to_lowercase();
        if needle.is_empty() {
            return false;
        }
        let needle_chars = needle.chars().count();
        let total_lines = self.lines.len();

        for step in 0..=total_lines {
            let line_idx = (self.cursor.line + step) % total_lines;
            let line_lower = self.lines[line_idx].to_lowercase();
            let start_char = if step == 0 {
                self.cursor.col
            } else {
                0
            };

            let chars: Vec<char> = line_lower.chars().collect();
            let needle_vec: Vec<char> = needle.chars().collect();

            if chars.len() >= needle_chars && start_char + needle_chars <= chars.len() {
                for col in start_char..=(chars.len() - needle_chars) {
                    if chars[col..col + needle_chars] == needle_vec[..] {
                        // On wrap-around back to cursor line, don't stop past original cursor
                        if step == total_lines && col > self.cursor.col {
                            break;
                        }
                        self.anchor = Some(TextPos::new(line_idx, col));
                        self.cursor = TextPos::new(line_idx, col + needle_chars);
                        return true;
                    }
                }
            }
        }

        false
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            lines: self.lines.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    fn apply_snapshot(&mut self, snap: Snapshot) {
        self.lines = snap.lines;
        self.cursor = snap.cursor;
        self.anchor = snap.anchor;
    }

    fn push_undo(&mut self) {
        let snap = self.snapshot();
        self.undo_stack.push(snap);
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn remove_selection_inner(&mut self) {
        let Some((start, end)) = self.selection_range() else {
            self.anchor = None;
            return;
        };

        if start.line == end.line {
            let line = &mut self.lines[start.line];
            let s = char_to_byte(line, start.col);
            let e = char_to_byte(line, end.col);
            line.replace_range(s..e, "");
        } else {
            let start_byte = char_to_byte(&self.lines[start.line], start.col);
            let end_byte = char_to_byte(&self.lines[end.line], end.col);
            let tail = self.lines[end.line][end_byte..].to_string();
            self.lines[start.line].truncate(start_byte);
            self.lines[start.line].push_str(&tail);
            self.lines.drain((start.line + 1)..=end.line);
        }

        self.cursor = start;
        self.anchor = None;
    }
}

fn split_into_lines(content: &str) -> Vec<String> {
    if content.is_empty() {
        return vec![String::new()];
    }
    let normalized = content.replace("\r\n", "\n");
    let trimmed = normalized.strip_suffix('\n').unwrap_or(&normalized);
    let mut lines: Vec<String> = trimmed
        .split('\n')
        .map(|l| l.replace('\t', "    "))
        .collect();
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(idx, _)| idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static DOC_COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn edit_select_copy_cut_paste_and_undo() {
        let mut doc = TextDocument::empty(PathBuf::from("test.txt"));
        doc.insert_text("Ahoj světe!\nDruhý řádek");
        assert_eq!(doc.lines, vec!["Ahoj světe!", "Druhý řádek"]);
        assert!(doc.dirty);

        // Select "světe" on line 0
        doc.set_cursor(TextPos::new(0, 5), false);
        doc.set_cursor(TextPos::new(0, 10), true);
        assert_eq!(doc.selected_text().as_deref(), Some("světe"));

        // Cut selection
        let cut = doc.cut_selection().unwrap();
        assert_eq!(cut, "světe");
        assert_eq!(doc.lines[0], "Ahoj !");

        // Paste back
        doc.insert_text("Radime");
        assert_eq!(doc.lines[0], "Ahoj Radime!");

        // Undo paste -> back to "Ahoj !"
        assert!(doc.undo());
        assert_eq!(doc.lines[0], "Ahoj !");

        // Undo cut -> back to "Ahoj světe!"
        assert!(doc.undo());
        assert_eq!(doc.lines[0], "Ahoj světe!");

        // Redo cut
        assert!(doc.redo());
        assert_eq!(doc.lines[0], "Ahoj !");
    }

    #[test]
    fn multiline_selection_delete_and_find() {
        let mut doc = TextDocument::empty(PathBuf::from("multi.txt"));
        doc.insert_text("one two\nthree four\nfive six");

        doc.set_cursor(TextPos::new(0, 4), false);
        doc.set_cursor(TextPos::new(2, 5), true);
        assert_eq!(
            doc.selected_text().as_deref(),
            Some("two\nthree four\nfive ")
        );

        doc.backspace();
        assert_eq!(doc.lines, vec!["one six"]);

        doc.move_doc_start(false);
        assert!(doc.find_next("SIX"));
        assert_eq!(doc.selected_text().as_deref(), Some("six"));
    }

    #[test]
    fn saves_and_preserves_line_endings() {
        let id = DOC_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "radimcmd_doc_{}_{id}.txt",
            std::process::id()
        ));
        fs::write(&path, "first\r\nsecond\r\n").unwrap();

        let mut doc = TextDocument::load_or_new(&path).unwrap();
        assert!(doc.crlf);
        assert_eq!(doc.lines, vec!["first", "second"]);

        doc.move_doc_end(false);
        doc.insert_newline();
        doc.insert_text("third");
        doc.save().unwrap();
        assert!(!doc.dirty);

        let saved = fs::read_to_string(&path).unwrap();
        assert_eq!(saved, "first\r\nsecond\r\nthird\r\n");

        let _ = fs::remove_file(&path);
    }
}
