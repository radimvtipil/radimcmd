use std::path::PathBuf;

use eframe::egui::{self, Color32, Key, RichText, ScrollArea, TextEdit};
use radimcmd_core::{FilePreview, TextDocument, ViewMode, format_size};

use crate::theme::Palette;

// ---------------------------------------------------------------------------
// Built-in File Viewer Overlay (F3)
// ---------------------------------------------------------------------------

pub enum ViewerOutcome {
    Open,
    Closed,
    SwitchToEditor(PathBuf),
}

pub struct GuiViewer {
    pub preview: FilePreview,
    pub mode: ViewMode,
    pub wrap: bool,
    pub show_line_numbers: bool,
    pub search_query: String,
    pub matches: Vec<usize>,
    pub current_match: Option<usize>,
    pub cached_display: String,
    pub scroll_to_line: Option<usize>,
    pub status_msg: Option<String>,
}

impl GuiViewer {
    pub fn new(preview: FilePreview) -> Self {
        let mode = preview.default_mode();
        let mut viewer = Self {
            preview,
            mode,
            wrap: false,
            show_line_numbers: true,
            search_query: String::new(),
            matches: Vec::new(),
            current_match: None,
            cached_display: String::new(),
            scroll_to_line: None,
            status_msg: None,
        };
        viewer.rebuild_cache();
        viewer
    }

    fn rebuild_cache(&mut self) {
        let total = self.preview.line_count(self.mode);
        let width = total.to_string().len().max(3);
        let mut out = String::new();

        match self.mode {
            ViewMode::Text => {
                for (i, line) in self.preview.text_lines.iter().enumerate() {
                    if i > 0 {
                        out.push('\n');
                    }
                    if self.show_line_numbers {
                        out.push_str(&format!("{:>width$} | {line}", i + 1));
                    } else {
                        out.push_str(line);
                    }
                }
            }
            ViewMode::Hex => {
                for i in 0..self.preview.hex_line_count() {
                    if i > 0 {
                        out.push('\n');
                    }
                    out.push_str(&self.preview.format_hex_line(i));
                }
            }
        }
        self.cached_display = out;
    }

    fn run_search(&mut self) {
        self.matches = self.preview.find_matches(&self.search_query, self.mode);
        if self.matches.is_empty() {
            self.current_match = None;
        } else {
            self.current_match = Some(0);
            self.scroll_to_line = Some(self.matches[0]);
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
        self.scroll_to_line = Some(self.matches[next]);
    }

    pub fn show(&mut self, ui: &mut egui::Ui, palette: &Palette) -> ViewerOutcome {
        let mut outcome = ViewerOutcome::Open;
        let typing_in_search = ui.ctx().egui_wants_keyboard_input();

        if !typing_in_search {
            if ui.input(|i| i.key_pressed(Key::Escape) || i.key_pressed(Key::F3)) {
                return ViewerOutcome::Closed;
            }
            if ui.input(|i| i.key_pressed(Key::E)) {
                return ViewerOutcome::SwitchToEditor(self.preview.path.clone());
            }
        } else if ui.input(|i| i.key_pressed(Key::Escape)) {
            return ViewerOutcome::Closed;
        }

        // Viewer toolbar
        ui.horizontal_wrapped(|ui| {
            let trunc = if self.preview.truncated {
                " [TRUNCATED]"
            } else {
                ""
            };
            ui.label(
                RichText::new(format!(
                    "VIEW: {} ({}){trunc}",
                    self.preview.path.display(),
                    format_size(self.preview.total_size)
                ))
                .strong()
                .color(palette.fg_header),
            );
            ui.separator();

            let text_btn = ui.selectable_label(self.mode == ViewMode::Text, "Text");
            let hex_btn = ui.selectable_label(self.mode == ViewMode::Hex, "Hex");
            if text_btn.clicked() && self.mode != ViewMode::Text {
                self.mode = ViewMode::Text;
                self.rebuild_cache();
                self.run_search();
            }
            if hex_btn.clicked() && self.mode != ViewMode::Hex {
                self.mode = ViewMode::Hex;
                self.rebuild_cache();
                self.run_search();
            }

            if self.mode == ViewMode::Text {
                if ui.checkbox(&mut self.show_line_numbers, "Lines").changed() {
                    self.rebuild_cache();
                }
                ui.checkbox(&mut self.wrap, "Wrap");
            }

            ui.separator();
            ui.label("Search:");
            let resp = ui.add(
                TextEdit::singleline(&mut self.search_query)
                    .desired_width(150.0)
                    .hint_text("find text..."),
            );
            if resp.changed() {
                self.run_search();
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.jump_match(true);
            }
            if !self.search_query.is_empty() {
                let label = if self.matches.is_empty() {
                    "0 matches".to_string()
                } else {
                    format!(
                        "{}/{}",
                        self.current_match.map_or(1, |m| m + 1),
                        self.matches.len()
                    )
                };
                ui.label(RichText::new(label).color(palette.fg_marked));
                if ui.button("Prev").clicked() {
                    self.jump_match(false);
                }
                if ui.button("Next").clicked() {
                    self.jump_match(true);
                }
            }

            ui.separator();
            if ui.button("Copy All").clicked() {
                ui.ctx().copy_text(self.cached_display.clone());
                self.status_msg = Some("Copied entire view to clipboard".into());
            }
            if ui.button("Edit (E)").clicked() {
                outcome = ViewerOutcome::SwitchToEditor(self.preview.path.clone());
            }
            if ui.button("Close (Esc)").clicked() {
                outcome = ViewerOutcome::Closed;
            }
        });

        if let Some(msg) = &self.status_msg {
            ui.label(RichText::new(msg).color(palette.success).small());
        } else if let Some(idx) = self.current_match
            && let Some(&line_no) = self.matches.get(idx)
        {
            ui.label(
                RichText::new(format!("Match on line {} — drag text and press Ctrl+C to copy", line_no + 1))
                    .color(palette.fg_dim)
                    .small(),
            );
        } else {
            ui.label(
                RichText::new("Tip: Drag to select text and press Ctrl+C to copy, or press E to edit")
                    .color(palette.fg_dim)
                    .small(),
            );
        }

        ui.separator();

        // Read-only selectable text view (Ctrl+C works natively in egui!)
        let scroll = if self.wrap && self.mode == ViewMode::Text {
            ScrollArea::vertical()
        } else {
            ScrollArea::both()
        };

        let mut scroll_area = scroll.auto_shrink([false, false]);
        if let Some(line) = self.scroll_to_line.take() {
            let approx_row_h = ui.text_style_height(&egui::TextStyle::Monospace);
            scroll_area = scroll_area.vertical_scroll_offset(line as f32 * approx_row_h);
        }

        scroll_area.show(ui, |ui| {
            let mut readonly_buf = self.cached_display.as_str();
            let mut editor = TextEdit::multiline(&mut readonly_buf)
                .code_editor()
                .desired_width(if self.wrap && self.mode == ViewMode::Text {
                    ui.available_width()
                } else {
                    f32::INFINITY
                })
                .frame(egui::Frame::NONE);
            if !self.wrap || self.mode == ViewMode::Hex {
                editor = editor.desired_rows(30);
            }
            ui.add(editor);
        });

        outcome
    }
}

// ---------------------------------------------------------------------------
// Built-in Notepad-style Editor Overlay (F4 / Shift+F4)
// ---------------------------------------------------------------------------

pub enum EditorOutcome {
    Open,
    Closed { saved_path: Option<PathBuf> },
}

pub struct GuiEditor {
    pub path: PathBuf,
    pub text: String,
    pub original_text: String,
    pub crlf: bool,
    pub dirty: bool,
    pub find_query: String,
    pub find_info: Option<String>,
    pub status_msg: Option<(String, bool)>,
    pub confirm_close: bool,
}

impl GuiEditor {
    pub fn from_document(doc: TextDocument) -> Self {
        let joined = doc.lines.join("\n");
        Self {
            path: doc.path,
            original_text: joined.clone(),
            text: joined,
            crlf: doc.crlf,
            dirty: false,
            find_query: String::new(),
            find_info: None,
            status_msg: None,
            confirm_close: false,
        }
    }

    fn save(&mut self) -> bool {
        let mut doc = TextDocument::empty(self.path.clone());
        doc.crlf = self.crlf;
        doc.lines = if self.text.is_empty() {
            vec![String::new()]
        } else {
            self.text
                .replace("\r\n", "\n")
                .split('\n')
                .map(str::to_string)
                .collect()
        };
        match doc.save() {
            Ok(()) => {
                self.original_text = self.text.clone();
                self.dirty = false;
                let name = self
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.path.display().to_string());
                self.status_msg = Some((format!("Saved '{name}'"), false));
                true
            }
            Err(err) => {
                self.status_msg = Some((err.to_string(), true));
                false
            }
        }
    }

    fn update_find(&mut self) {
        let q = self.find_query.trim().to_lowercase();
        if q.is_empty() {
            self.find_info = None;
            return;
        }
        let matching_lines: Vec<usize> = self
            .text
            .lines()
            .enumerate()
            .filter_map(|(i, l)| l.to_lowercase().contains(&q).then_some(i + 1))
            .collect();
        if matching_lines.is_empty() {
            self.find_info = Some("0 matches".into());
        } else {
            let preview: Vec<String> = matching_lines
                .iter()
                .take(5)
                .map(ToString::to_string)
                .collect();
            let suffix = if matching_lines.len() > 5 { ", …" } else { "" };
            self.find_info = Some(format!(
                "{} line(s): {}{suffix}",
                matching_lines.len(),
                preview.join(", ")
            ));
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, palette: &Palette) -> EditorOutcome {
        let mut outcome = EditorOutcome::Open;

        // Handle Unsaved Changes confirmation keys before TextEdit can consume them
        if self.confirm_close {
            ui.ctx().memory_mut(|m| {
                m.move_focus(egui::FocusDirection::None);
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
            let (save_key, discard_key, cancel_key) = ui.ctx().input_mut(|i| {
                let no_cmd = !i.modifiers.command && !i.modifiers.alt && !i.modifiers.ctrl;
                let esc = i.consume_key(i.modifiers, Key::Escape);
                let n = no_cmd && i.consume_key(i.modifiers, Key::N);
                let enter = no_cmd && i.consume_key(i.modifiers, Key::Enter);
                let y = no_cmd && i.consume_key(i.modifiers, Key::Y);
                (enter || y, n, esc)
            });
            if cancel_key {
                self.confirm_close = false;
            } else if discard_key {
                self.confirm_close = false;
                return EditorOutcome::Closed { saved_path: None };
            } else if save_key && self.save() {
                self.confirm_close = false;
                return EditorOutcome::Closed {
                    saved_path: Some(self.path.clone()),
                };
            }
        } else {
            // Keyboard shortcuts: Ctrl+S save, Esc close
            let ctrl_s = ui.input(|i| i.modifiers.command && i.key_pressed(Key::S));
            if ctrl_s {
                self.save();
            }
            if ui.input_mut(|i| i.consume_key(i.modifiers, Key::Escape)) {
                if self.dirty {
                    self.confirm_close = true;
                } else {
                    return EditorOutcome::Closed { saved_path: None };
                }
            }
        }

        // Toolbar
        ui.horizontal_wrapped(|ui| {
            let dirty_mark = if self.dirty { " [*]" } else { "" };
            let eol = if self.crlf { "CRLF" } else { "LF" };
            let line_count = self.text.lines().count().max(1);
            ui.label(
                RichText::new(format!("EDIT: {}{dirty_mark}", self.path.display()))
                    .strong()
                    .color(if self.dirty {
                        palette.fg_marked
                    } else {
                        palette.fg_header
                    }),
            );
            ui.separator();
            ui.label(
                RichText::new(format!("{line_count} lines | {eol}"))
                    .color(palette.fg_dim)
                    .small(),
            );
            ui.separator();

            if ui.button("Save (Ctrl+S)").clicked() {
                self.save();
            }

            ui.separator();
            ui.label("Find:");
            let find_resp = ui.add(
                TextEdit::singleline(&mut self.find_query)
                    .desired_width(140.0)
                    .hint_text("search..."),
            );
            if find_resp.changed() {
                self.update_find();
            }
            if let Some(info) = &self.find_info {
                ui.label(RichText::new(info).color(palette.fg_marked).small());
            }

            ui.separator();
            if ui.button("Close (Esc)").clicked() {
                if self.dirty {
                    self.confirm_close = true;
                } else {
                    outcome = EditorOutcome::Closed { saved_path: None };
                }
            }
        });

        if let Some((msg, is_err)) = &self.status_msg {
            let color = if *is_err {
                palette.error
            } else {
                palette.success
            };
            ui.label(RichText::new(msg).color(color).small());
        } else {
            ui.label(
                RichText::new("Ctrl+S Save  |  Ctrl+C/X/V Copy/Cut/Paste  |  Ctrl+Z Undo  |  Ctrl+A Select All")
                    .color(palette.fg_dim)
                    .small(),
            );
        }

        ui.separator();

        // Multiline monospace editor with native OS clipboard & undo support
        ui.add_enabled_ui(!self.confirm_close, |ui| {
            ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let avail = ui.available_size();
                    let resp = ui.add_sized(
                        avail,
                        TextEdit::multiline(&mut self.text)
                            .code_editor()
                            .lock_focus(true)
                            .desired_width(f32::INFINITY),
                    );
                    if resp.changed() {
                        self.dirty = self.text != self.original_text;
                        self.status_msg = None;
                    }
                });
        });

        // Unsaved changes confirmation modal
        if self.confirm_close {
            let file_name = self
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.path.display().to_string());

            egui::Window::new("Unsaved Changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui.ctx(), |ui| {
                    ui.label(format!("Save changes to '{file_name}' before closing?"));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save & Close (Enter / Y)").clicked() && self.save() {
                            self.confirm_close = false;
                            outcome = EditorOutcome::Closed {
                                saved_path: Some(self.path.clone()),
                            };
                        }
                        if ui
                            .button(
                                RichText::new("Discard (N)")
                                    .color(Color32::from_rgb(255, 130, 130)),
                            )
                            .clicked()
                        {
                            self.confirm_close = false;
                            outcome = EditorOutcome::Closed { saved_path: None };
                        }
                        if ui.button("Cancel (Esc)").clicked() {
                            self.confirm_close = false;
                        }
                    });
                });
        }

        outcome
    }
}
