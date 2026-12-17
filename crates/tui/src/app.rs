use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use radimcmd_core::{
    AppClipboard, ArchiveError, ArchiveSummary, BgTask, CommanderState, DEFAULT_VIEWER_MAX_BYTES,
    DriveLocation, FilePreview, FsError, PackFormat, PanelSide, TextDocument, TransferSummary,
    copy_entries_with_progress, create_dir, default_archive_path, delete_entries_with_progress,
    detect_unpack_format, find_transfer_conflicts, format_size, home_dir, list_drives,
    move_entries_with_progress, pack_entries_with_progress, rename_entry, resolve_new_file_path,
    unpack_archive_with_progress,
};
use ratatui::layout::Rect;

use crate::editor::{EditorAction, EditorState};
use crate::viewer::{ViewerAction, ViewerState};

/// Severity of the status bar message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub text: String,
    pub kind: StatusKind,
}

/// UTF-8 safe single-line text input box for modal dialogs and inline search/filter bars.
#[derive(Debug, Clone)]
pub struct InputBox {
    pub value: String,
    /// Cursor position measured in Unicode scalar values (`char` count).
    pub cursor: usize,
}

impl InputBox {
    pub fn new(initial: impl Into<String>) -> Self {
        let value = initial.into();
        let cursor = value.chars().count();
        Self { value, cursor }
    }

    pub fn insert_char(&mut self, ch: char) {
        let byte_idx = self.byte_index(self.cursor);
        self.value.insert(byte_idx, ch);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = self.byte_index(self.cursor);
        let start = self.byte_index(self.cursor - 1);
        self.value.replace_range(start..end, "");
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        let len = self.value.chars().count();
        if self.cursor >= len {
            return;
        }
        let start = self.byte_index(self.cursor);
        let end = self.byte_index(self.cursor + 1);
        self.value.replace_range(start..end, "");
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let len = self.value.chars().count();
        if self.cursor < len {
            self.cursor += 1;
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.value.chars().count();
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => self.clear(),
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => self.home(),
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => self.end(),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.insert_char(c)
            }
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.move_left(),
            KeyCode::Right => self.move_right(),
            KeyCode::Home => self.home(),
            KeyCode::End => self.end(),
            _ => {}
        }
    }

    fn byte_index(&self, char_idx: usize) -> usize {
        self.value
            .char_indices()
            .nth(char_idx)
            .map_or(self.value.len(), |(idx, _)| idx)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferOp {
    Copy,
    Move,
}

impl TransferOp {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Move => "Move",
        }
    }

    pub fn past_tense(self) -> &'static str {
        match self {
            Self::Copy => "Copied",
            Self::Move => "Moved",
        }
    }
}

/// Active modal dialog displayed on top of the dual panels.
#[derive(Debug, Clone)]
pub enum Dialog {
    CreateDir {
        input: InputBox,
    },
    NewFile {
        input: InputBox,
    },
    Rename {
        target: PathBuf,
        input: InputBox,
    },
    Transfer {
        op: TransferOp,
        sources: Vec<PathBuf>,
        input: InputBox,
    },
    ConfirmOverwrite {
        op: TransferOp,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        conflicts: Vec<PathBuf>,
    },
    ConfirmRenameOverwrite {
        target: PathBuf,
        new_name: String,
    },
    ConfirmDelete {
        targets: Vec<PathBuf>,
    },
    Pack {
        sources: Vec<PathBuf>,
        dest_input: InputBox,
        password_input: InputBox,
        focus_password: bool,
    },
    ConfirmPackOverwrite {
        sources: Vec<PathBuf>,
        archive_path: PathBuf,
        password: Option<String>,
    },
    Unpack {
        archive_path: PathBuf,
        format_label: &'static str,
        dest_input: InputBox,
    },
    UnpackPassword {
        archive_path: PathBuf,
        dest_dir: PathBuf,
        password_input: InputBox,
        wrong_password: bool,
    },
    SelectDrive {
        side: PanelSide,
        locations: Vec<DriveLocation>,
        cursor: usize,
    },
    Help,
}

/// Cached layout rectangles from the last rendered frame (for mouse hit-testing & scrolling).
#[derive(Debug, Default, Clone, Copy)]
pub struct LayoutGeometry {
    pub left_list: Rect,
    pub right_list: Rect,
    pub visible_rows: usize,
}

struct LastClick {
    side: PanelSide,
    index: usize,
    at: Instant,
}

pub enum TaskOutcome {
    Transfer {
        op: TransferOp,
        dest: PathBuf,
        result: Result<TransferSummary, FsError>,
    },
    Delete {
        result: Result<usize, FsError>,
    },
    Pack {
        sources: Vec<PathBuf>,
        archive_path: PathBuf,
        password: Option<String>,
        overwrite: bool,
        result: Result<ArchiveSummary, ArchiveError>,
    },
    Unpack {
        archive_path: PathBuf,
        dest_dir: PathBuf,
        result: Result<ArchiveSummary, ArchiveError>,
    },
}

pub struct App {
    pub commander: CommanderState,
    pub clipboard: AppClipboard,
    pub viewer: Option<ViewerState>,
    pub editor: Option<EditorState>,
    pub dialog: Option<Dialog>,
    pub active_task: Option<BgTask<TaskOutcome>>,
    pub filter_input: Option<InputBox>,
    pub pending_edit: Option<PathBuf>,
    pub status: Option<StatusMessage>,
    pub should_quit: bool,
    pub left_scroll: usize,
    pub right_scroll: usize,
    pub geometry: LayoutGeometry,
    last_click: Option<LastClick>,
}

impl App {
    pub fn new(left_dir: PathBuf, right_dir: PathBuf) -> Result<Self, FsError> {
        let commander = CommanderState::new(left_dir, right_dir)?;
        Ok(Self {
            commander,
            clipboard: AppClipboard::new(),
            viewer: None,
            editor: None,
            dialog: None,
            active_task: None,
            filter_input: None,
            pending_edit: None,
            status: Some(StatusMessage {
                text: "Ready — F1 Help | F3 View | F4 Edit | / Filter | Tab Switch | F10 Quit"
                    .into(),
                kind: StatusKind::Info,
            }),
            should_quit: false,
            left_scroll: 0,
            right_scroll: 0,
            geometry: LayoutGeometry::default(),
            last_click: None,
        })
    }

    pub fn poll_task(&mut self) -> bool {
        let Some(outcome) = self.active_task.as_ref().and_then(BgTask::try_finish) else {
            return false;
        };
        self.active_task = None;

        match outcome {
            TaskOutcome::Transfer { op, dest, result } => match result {
                Ok(summary) => {
                    self.commander.active_panel_mut().clear_marks();
                    let _ = self.commander.refresh_both(None);
                    let bytes_note = if summary.bytes_copied > 0 {
                        format!(" ({})", format_size(summary.bytes_copied))
                    } else {
                        String::new()
                    };
                    self.set_status(
                        format!(
                            "{} {} item(s){bytes_note} -> {}",
                            op.past_tense(),
                            summary.items_processed,
                            dest.display()
                        ),
                        StatusKind::Success,
                    );
                }
                Err(FsError::Cancelled) => {
                    let _ = self.commander.refresh_both(None);
                    self.set_status(format!("{} cancelled", op.verb()), StatusKind::Info);
                }
                Err(err) => {
                    let _ = self.commander.refresh_both(None);
                    self.set_status(err.to_string(), StatusKind::Error);
                }
            },
            TaskOutcome::Delete { result } => match result {
                Ok(count) => {
                    self.commander.active_panel_mut().clear_marks();
                    let _ = self.commander.refresh_both(None);
                    self.set_status(format!("Deleted {count} item(s)"), StatusKind::Success);
                }
                Err(FsError::Cancelled) => {
                    let _ = self.commander.refresh_both(None);
                    self.set_status("Delete cancelled", StatusKind::Info);
                }
                Err(err) => {
                    let _ = self.commander.refresh_both(None);
                    self.set_status(err.to_string(), StatusKind::Error);
                }
            },
            TaskOutcome::Pack {
                sources,
                archive_path,
                password,
                overwrite,
                result,
            } => match result {
                Ok(summary) => {
                    self.commander.active_panel_mut().clear_marks();
                    let _ = self.commander.refresh_both(None);
                    let enc = if password.as_deref().is_some_and(|p| !p.is_empty()) {
                        " [AES-256]"
                    } else {
                        ""
                    };
                    self.set_status(
                        format!(
                            "Packed {} file(s){enc} ({}) -> {}",
                            summary.files,
                            format_size(summary.bytes),
                            archive_path.display()
                        ),
                        StatusKind::Success,
                    );
                }
                Err(ArchiveError::AlreadyExists(_)) if !overwrite => {
                    self.dialog = Some(Dialog::ConfirmPackOverwrite {
                        sources,
                        archive_path,
                        password,
                    });
                }
                Err(ArchiveError::Cancelled) => {
                    let _ = self.commander.refresh_both(None);
                    self.set_status("Pack cancelled", StatusKind::Info);
                }
                Err(err) => {
                    let _ = self.commander.refresh_both(None);
                    self.set_status(err.to_string(), StatusKind::Error);
                }
            },
            TaskOutcome::Unpack {
                archive_path,
                dest_dir,
                result,
            } => match result {
                Ok(summary) => {
                    let _ = self.commander.refresh_both(None);
                    let vol_note = if summary.volumes > 1 {
                        format!(" from {} volumes", summary.volumes)
                    } else {
                        String::new()
                    };
                    self.set_status(
                        format!(
                            "Unpacked {} file(s){vol_note} ({}) -> {}",
                            summary.files,
                            format_size(summary.bytes),
                            dest_dir.display()
                        ),
                        StatusKind::Success,
                    );
                }
                Err(ArchiveError::PasswordRequired) => {
                    self.dialog = Some(Dialog::UnpackPassword {
                        archive_path,
                        dest_dir,
                        password_input: InputBox::new(""),
                        wrong_password: false,
                    });
                }
                Err(ArchiveError::WrongPassword) => {
                    self.dialog = Some(Dialog::UnpackPassword {
                        archive_path,
                        dest_dir,
                        password_input: InputBox::new(""),
                        wrong_password: true,
                    });
                }
                Err(ArchiveError::Cancelled) => {
                    let _ = self.commander.refresh_both(None);
                    self.set_status("Unpack cancelled", StatusKind::Info);
                }
                Err(err) => {
                    let _ = self.commander.refresh_both(None);
                    self.set_status(err.to_string(), StatusKind::Error);
                }
            },
        }
        true
    }

    pub fn set_status(&mut self, text: impl Into<String>, kind: StatusKind) {
        self.status = Some(StatusMessage {
            text: text.into(),
            kind,
        });
    }

    pub fn ensure_scroll_in_bounds(&mut self, visible_rows: usize) {
        let rows = visible_rows.max(1);
        self.left_scroll = adjust_scroll(self.commander.left.cursor, self.left_scroll, rows);
        self.right_scroll = adjust_scroll(self.commander.right.cursor, self.right_scroll, rows);
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if let Some(task) = &self.active_task {
            if key.code == KeyCode::Esc
                || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
            {
                task.cancel();
            }
            return;
        }

        if let Some(mut editor) = self.editor.take() {
            match editor.handle_key(key, &mut self.clipboard) {
                EditorAction::Continue => {
                    self.editor = Some(editor);
                }
                EditorAction::Close { saved_path } => {
                    let focus = saved_path
                        .as_deref()
                        .filter(|p| p.exists())
                        .or_else(|| editor.doc.path.exists().then_some(editor.doc.path.as_path()));
                    let _ = self.commander.refresh_both(focus);
                    if let Some(path) = saved_path {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        self.set_status(format!("Saved '{name}'"), StatusKind::Success);
                    }
                }
                EditorAction::OpenExternal(path) => {
                    self.pending_edit = Some(path);
                }
            }
            return;
        }

        if let Some(mut viewer) = self.viewer.take() {
            match viewer.handle_key(key, &mut self.clipboard) {
                ViewerAction::Continue => {
                    self.viewer = Some(viewer);
                }
                ViewerAction::Close => {}
                ViewerAction::OpenInternalEditor(path) => {
                    self.open_internal_editor(&path);
                }
                ViewerAction::OpenExternalEditor(path) => {
                    self.pending_edit = Some(path);
                }
            }
            return;
        }

        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return;
        }

        if self.filter_input.is_some() {
            self.handle_filter_key(key);
            return;
        }

        if self.dialog.is_some() {
            self.handle_dialog_key(key);
            return;
        }

        let page = self.geometry.visible_rows.saturating_sub(1).max(1) as isize;

        match key.code {
            // Quit (F10, q, or Ctrl+Q)
            KeyCode::F(10) | KeyCode::Char('q') => self.should_quit = true,

            // Drive / Mount switcher (Alt+F1 Left, Alt+F2 Right, d Active)
            KeyCode::F(1) if key.modifiers.contains(KeyModifiers::ALT) => {
                self.open_drive_dialog(PanelSide::Left);
            }
            KeyCode::F(2) if key.modifiers.contains(KeyModifiers::ALT) => {
                self.open_drive_dialog(PanelSide::Right);
            }
            KeyCode::Char('d') => {
                self.open_drive_dialog(self.commander.active);
            }

            // Help
            KeyCode::F(1) | KeyCode::Char('?') => {
                self.dialog = Some(Dialog::Help);
            }

            // Panel switching & layout
            KeyCode::Tab | KeyCode::BackTab => {
                self.commander.switch_panel();
            }
            KeyCode::F(9) if key.modifiers.contains(KeyModifiers::ALT) => {
                self.open_unpack_dialog();
            }
            KeyCode::F(9) => {
                self.commander.swap_panels();
                std::mem::swap(&mut self.left_scroll, &mut self.right_scroll);
                self.set_status("Swapped left and right panels", StatusKind::Info);
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.commander.swap_panels();
                std::mem::swap(&mut self.left_scroll, &mut self.right_scroll);
                self.set_status("Swapped left and right panels", StatusKind::Info);
            }
            KeyCode::Char('=') => match self.commander.sync_inactive_to_active() {
                Ok(()) => {
                    self.set_status("Synced opposite panel to active directory", StatusKind::Info)
                }
                Err(err) => self.set_status(err.to_string(), StatusKind::Error),
            },
            KeyCode::Char('~') => {
                let home = home_dir();
                match self.commander.active_panel_mut().navigate_to(home, None) {
                    Ok(()) => self.set_status("Navigated to home directory", StatusKind::Info),
                    Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                }
            }
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                match self.commander.refresh_both(None) {
                    Ok(()) => self.set_status("Refreshed both panels", StatusKind::Info),
                    Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                }
            }

            // Cursor movement
            KeyCode::Up | KeyCode::Char('k') => self.commander.active_panel_mut().move_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.commander.active_panel_mut().move_cursor(1),
            KeyCode::PageUp => self.commander.active_panel_mut().move_cursor(-page),
            KeyCode::PageDown => self.commander.active_panel_mut().move_cursor(page),
            KeyCode::Home => self.commander.active_panel_mut().cursor_home(),
            KeyCode::End => self.commander.active_panel_mut().cursor_end(),

            // Navigation
            KeyCode::Enter => match self.commander.active_panel_mut().enter_selected() {
                Ok(true) => self.status = None,
                Ok(false) => {
                    if let Some(entry) = self.commander.active_panel().current_entry() {
                        self.set_status(
                            format!(
                                "File: {} ({}) — press F3 to view, F4 to edit",
                                entry.name,
                                entry.display_size()
                            ),
                            StatusKind::Info,
                        );
                    }
                }
                Err(err) => self.set_status(err.to_string(), StatusKind::Error),
            },
            KeyCode::Backspace => match self.commander.active_panel_mut().go_parent() {
                Ok(true) => self.status = None,
                Ok(false) => self.open_drive_dialog(self.commander.active),
                Err(err) => self.set_status(err.to_string(), StatusKind::Error),
            },

            // Quick filter
            KeyCode::Char('/') => {
                let current = self.commander.active_panel().filter.clone();
                self.filter_input = Some(InputBox::new(current));
            }

            // Selection / marking / clear filter
            KeyCode::Char(' ') | KeyCode::Insert => {
                self.commander.active_panel_mut().toggle_mark_and_advance();
            }
            KeyCode::Esc => {
                if !self.commander.active_panel().marked.is_empty() {
                    self.commander.active_panel_mut().clear_marks();
                    self.set_status("Cleared selection marks", StatusKind::Info);
                } else if !self.commander.active_panel().filter.is_empty() {
                    let _ = self.commander.active_panel_mut().clear_filter();
                    self.set_status("Cleared panel filter", StatusKind::Info);
                }
            }

            // Hidden files & sorting
            KeyCode::Char('.') => self.toggle_hidden(),
            KeyCode::Char('h') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.toggle_hidden();
            }
            KeyCode::Char('s') => match self.commander.active_panel_mut().cycle_sort() {
                Ok(()) => {
                    let label = self.commander.active_panel().sort_label();
                    self.set_status(format!("Sorted by {label}"), StatusKind::Info);
                }
                Err(err) => self.set_status(err.to_string(), StatusKind::Error),
            },

            // Built-in Viewer, Internal Editor & External Editor
            KeyCode::F(3) => self.open_viewer(),
            KeyCode::F(4) if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.open_new_file_dialog();
            }
            KeyCode::F(16) | KeyCode::Char('n') => self.open_new_file_dialog(),
            KeyCode::F(4) => self.open_editor_for_selected(false),
            KeyCode::Char('e' | 'E') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.open_editor_for_selected(true);
            }

            // File operations & Archives
            KeyCode::F(2) | KeyCode::Char('r') => self.open_rename_dialog(),
            KeyCode::F(6) if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.open_rename_dialog();
            }
            KeyCode::F(18) => self.open_rename_dialog(),
            KeyCode::F(5) if key.modifiers.contains(KeyModifiers::ALT) => {
                self.open_pack_dialog();
            }
            KeyCode::Char('p') => self.open_pack_dialog(),
            KeyCode::Char('u') => self.open_unpack_dialog(),
            KeyCode::F(5) => self.open_transfer_dialog(TransferOp::Copy),
            KeyCode::F(6) => self.open_transfer_dialog(TransferOp::Move),
            KeyCode::F(7) => {
                self.dialog = Some(Dialog::CreateDir {
                    input: InputBox::new(""),
                });
            }
            KeyCode::F(8) | KeyCode::Delete => self.open_delete_dialog(),

            _ => {}
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.active_task.is_some() {
            return;
        }
        if let Some(editor) = &mut self.editor {
            editor.handle_mouse(mouse);
            return;
        }
        if let Some(viewer) = &mut self.viewer {
            viewer.handle_mouse(mouse);
            return;
        }
        if self.dialog.is_some() || self.filter_input.is_some() {
            return;
        }

        let col = mouse.column;
        let row = mouse.row;
        let target_panel = if rect_contains(self.geometry.left_list, col, row) {
            Some((PanelSide::Left, self.geometry.left_list, self.left_scroll))
        } else if rect_contains(self.geometry.right_list, col, row) {
            Some((PanelSide::Right, self.geometry.right_list, self.right_scroll))
        } else {
            None
        };

        let Some((side, area, scroll)) = target_panel else {
            return;
        };

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.commander.active = side;
                let clicked_row = (row - area.y) as usize;
                let idx = scroll + clicked_row;
                let len = self.commander.active_panel().entries.len();
                if idx < len {
                    let is_double = self.last_click.as_ref().is_some_and(|prev| {
                        prev.side == side
                            && prev.index == idx
                            && prev.at.elapsed() < Duration::from_millis(450)
                    });
                    self.commander.active_panel_mut().cursor = idx;
                    if is_double {
                        self.last_click = None;
                        match self.commander.active_panel_mut().enter_selected() {
                            Ok(true) => {}
                            Ok(false) => self.open_viewer(),
                            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                        }
                    } else {
                        self.last_click = Some(LastClick {
                            side,
                            index: idx,
                            at: Instant::now(),
                        });
                    }
                }
            }
            MouseEventKind::ScrollUp => {
                self.commander.active = side;
                self.commander.active_panel_mut().move_cursor(-3);
            }
            MouseEventKind::ScrollDown => {
                self.commander.active = side;
                self.commander.active_panel_mut().move_cursor(3);
            }
            _ => {}
        }
    }

    fn handle_filter_key(&mut self, key: KeyEvent) {
        let Some(mut input) = self.filter_input.take() else {
            return;
        };

        match key.code {
            KeyCode::Esc => {
                let _ = self.commander.active_panel_mut().clear_filter();
                self.set_status("Filter cleared", StatusKind::Info);
            }
            KeyCode::Enter => {
                let active_filter = self.commander.active_panel().filter.clone();
                if active_filter.is_empty() {
                    self.status = None;
                } else {
                    self.set_status(
                        format!("Filter active: '{active_filter}' (press Esc to clear)"),
                        StatusKind::Info,
                    );
                }
            }
            _ => {
                input.handle_key(key);
                let query = input.value.clone();
                if let Err(err) = self.commander.active_panel_mut().set_filter(query) {
                    self.set_status(err.to_string(), StatusKind::Error);
                }
                self.filter_input = Some(input);
            }
        }
    }

    fn toggle_hidden(&mut self) {
        match self.commander.active_panel_mut().toggle_hidden() {
            Ok(()) => {
                let state = if self.commander.active_panel().show_hidden {
                    "shown"
                } else {
                    "hidden"
                };
                self.set_status(format!("Hidden files: {state}"), StatusKind::Info);
            }
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn open_viewer(&mut self) {
        let Some(entry) = self.commander.active_panel().current_entry().cloned() else {
            return;
        };
        if entry.is_dir() {
            self.set_status("Cannot view a directory — select a file", StatusKind::Info);
            return;
        }
        match FilePreview::load(&entry.path, DEFAULT_VIEWER_MAX_BYTES) {
            Ok(preview) => {
                self.viewer = Some(ViewerState::new(preview));
            }
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn open_editor_for_selected(&mut self, external: bool) {
        let Some(entry) = self.commander.active_panel().current_entry().cloned() else {
            return;
        };
        if entry.is_dir() {
            self.set_status(
                "Select a file to edit, or press Shift+F4 / n to create a new file",
                StatusKind::Info,
            );
            return;
        }
        if external {
            self.pending_edit = Some(entry.path);
        } else {
            self.open_internal_editor(&entry.path);
        }
    }

    fn open_internal_editor(&mut self, path: &Path) {
        match TextDocument::load_or_new(path) {
            Ok(doc) => {
                self.editor = Some(EditorState::new(doc));
            }
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn open_new_file_dialog(&mut self) {
        self.dialog = Some(Dialog::NewFile {
            input: InputBox::new(""),
        });
    }

    fn open_rename_dialog(&mut self) {
        let Some(entry) = self.commander.active_panel().current_entry() else {
            return;
        };
        if entry.is_parent() {
            self.set_status("Cannot rename '..'", StatusKind::Error);
            return;
        }
        self.dialog = Some(Dialog::Rename {
            target: entry.path.clone(),
            input: InputBox::new(entry.name.clone()),
        });
    }

    fn open_transfer_dialog(&mut self, op: TransferOp) {
        let sources = self.commander.active_panel().action_targets();
        if sources.is_empty() {
            self.set_status(
                format!("Nothing selected to {}", op.verb().to_lowercase()),
                StatusKind::Error,
            );
            return;
        }
        let default_dest = self
            .commander
            .inactive_panel()
            .current_dir
            .to_string_lossy()
            .into_owned();
        self.dialog = Some(Dialog::Transfer {
            op,
            sources,
            input: InputBox::new(default_dest),
        });
    }

    fn open_delete_dialog(&mut self) {
        let targets = self.commander.active_panel().action_targets();
        if targets.is_empty() {
            self.set_status("Nothing selected to delete", StatusKind::Error);
            return;
        }
        self.dialog = Some(Dialog::ConfirmDelete { targets });
    }

    fn open_pack_dialog(&mut self) {
        let sources = self.commander.active_panel().action_targets();
        if sources.is_empty() {
            self.set_status("Nothing selected to pack", StatusKind::Error);
            return;
        }
        let dest_dir = self.commander.inactive_panel().current_dir.clone();
        let default_path = default_archive_path(&sources, &dest_dir, PackFormat::Zip);
        self.dialog = Some(Dialog::Pack {
            sources,
            dest_input: InputBox::new(default_path.to_string_lossy().into_owned()),
            password_input: InputBox::new(""),
            focus_password: false,
        });
    }

    fn open_unpack_dialog(&mut self) {
        let Some(entry) = self.commander.active_panel().current_entry().cloned() else {
            return;
        };
        if entry.is_dir() {
            self.set_status(
                "Select a .zip, .7z, or .rar archive to unpack",
                StatusKind::Info,
            );
            return;
        }
        let Some(format) = detect_unpack_format(&entry.path) else {
            self.set_status(
                "Not a supported archive (.zip, .7z, .rar, or split volume)",
                StatusKind::Error,
            );
            return;
        };
        let default_dest = self
            .commander
            .inactive_panel()
            .current_dir
            .to_string_lossy()
            .into_owned();
        self.dialog = Some(Dialog::Unpack {
            archive_path: entry.path,
            format_label: format.label(),
            dest_input: InputBox::new(default_dest),
        });
    }

    fn open_drive_dialog(&mut self, side: PanelSide) {
        let locations = list_drives();
        if locations.is_empty() {
            self.set_status("No drives or mount points found", StatusKind::Error);
            return;
        }
        let panel_dir = match side {
            PanelSide::Left => &self.commander.left.current_dir,
            PanelSide::Right => &self.commander.right.current_dir,
        };
        let initial_cursor = locations
            .iter()
            .position(|loc| panel_dir.starts_with(&loc.path) && loc.path != Path::new("/"))
            .unwrap_or(0);
        self.dialog = Some(Dialog::SelectDrive {
            side,
            locations,
            cursor: initial_cursor,
        });
    }

    fn handle_dialog_key(&mut self, key: KeyEvent) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };

        match &mut dialog {
            Dialog::Help => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Enter | KeyCode::F(1) | KeyCode::Char('q' | '?')
                ) {
                    return;
                }
                self.dialog = Some(dialog);
            }
            Dialog::CreateDir { input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let name = input.value.clone();
                    self.execute_create_dir(&name);
                }
                _ => {
                    input.handle_key(key);
                    self.dialog = Some(dialog);
                }
            },
            Dialog::NewFile { input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let name = input.value.clone();
                    let parent = self.commander.active_panel().current_dir.clone();
                    match resolve_new_file_path(&parent, &name) {
                        Ok(path) => self.open_internal_editor(&path),
                        Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                    }
                }
                _ => {
                    input.handle_key(key);
                    self.dialog = Some(dialog);
                }
            },
            Dialog::Rename { target, input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let target_path = target.clone();
                    let new_name = input.value.clone();
                    self.execute_rename(&target_path, &new_name, false);
                }
                _ => {
                    input.handle_key(key);
                    self.dialog = Some(dialog);
                }
            },
            Dialog::Transfer { op, sources, input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let op = *op;
                    let sources = sources.clone();
                    let dest_raw = input.value.trim().to_string();
                    if dest_raw.is_empty() {
                        self.set_status("Destination path cannot be empty", StatusKind::Error);
                        return;
                    }
                    let dest_path = self.resolve_user_path(&dest_raw);
                    self.initiate_transfer(op, sources, dest_path);
                }
                _ => {
                    input.handle_key(key);
                    self.dialog = Some(dialog);
                }
            },
            Dialog::ConfirmOverwrite {
                op,
                sources,
                dest,
                ..
            } => match key.code {
                KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
                    let op = *op;
                    let sources = sources.clone();
                    let dest = dest.clone();
                    self.execute_transfer(op, &sources, &dest, true);
                }
                KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                    self.set_status("Operation cancelled", StatusKind::Info);
                }
                _ => self.dialog = Some(dialog),
            },
            Dialog::ConfirmRenameOverwrite { target, new_name } => match key.code {
                KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
                    let target = target.clone();
                    let new_name = new_name.clone();
                    self.execute_rename(&target, &new_name, true);
                }
                KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                    self.set_status("Rename cancelled", StatusKind::Info);
                }
                _ => self.dialog = Some(dialog),
            },
            Dialog::ConfirmDelete { targets } => match key.code {
                KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
                    let targets = targets.clone();
                    self.execute_delete(&targets);
                }
                KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                    self.set_status("Delete cancelled", StatusKind::Info);
                }
                _ => self.dialog = Some(dialog),
            },
            Dialog::Pack {
                sources,
                dest_input,
                password_input,
                focus_password,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                    *focus_password = !*focus_password;
                    self.dialog = Some(dialog);
                }
                KeyCode::F(2) => {
                    // Quick toggle between .zip and .7z extensions
                    let toggled = toggle_pack_extension(&dest_input.value);
                    *dest_input = InputBox::new(toggled);
                    self.dialog = Some(dialog);
                }
                KeyCode::Enter => {
                    let sources = sources.clone();
                    let dest_raw = dest_input.value.trim().to_string();
                    if dest_raw.is_empty() {
                        self.set_status("Archive path cannot be empty", StatusKind::Error);
                        return;
                    }
                    let archive_path = self.resolve_user_path(&dest_raw);
                    let password = (!password_input.value.is_empty())
                        .then(|| password_input.value.clone());
                    self.execute_pack(&sources, &archive_path, password.as_deref(), false);
                }
                _ => {
                    if *focus_password {
                        password_input.handle_key(key);
                    } else {
                        dest_input.handle_key(key);
                    }
                    self.dialog = Some(dialog);
                }
            },
            Dialog::ConfirmPackOverwrite {
                sources,
                archive_path,
                password,
            } => match key.code {
                KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
                    let sources = sources.clone();
                    let archive_path = archive_path.clone();
                    let password = password.clone();
                    self.execute_pack(&sources, &archive_path, password.as_deref(), true);
                }
                KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                    self.set_status("Pack cancelled", StatusKind::Info);
                }
                _ => self.dialog = Some(dialog),
            },
            Dialog::Unpack {
                archive_path,
                dest_input,
                ..
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let archive_path = archive_path.clone();
                    let dest_raw = dest_input.value.trim().to_string();
                    if dest_raw.is_empty() {
                        self.set_status("Destination path cannot be empty", StatusKind::Error);
                        return;
                    }
                    let dest_dir = self.resolve_user_path(&dest_raw);
                    self.execute_unpack(&archive_path, &dest_dir, None);
                }
                _ => {
                    dest_input.handle_key(key);
                    self.dialog = Some(dialog);
                }
            },
            Dialog::UnpackPassword {
                archive_path,
                dest_dir,
                password_input,
                ..
            } => match key.code {
                KeyCode::Esc => {
                    self.set_status("Unpack cancelled", StatusKind::Info);
                }
                KeyCode::Enter => {
                    let archive_path = archive_path.clone();
                    let dest_dir = dest_dir.clone();
                    let pwd = password_input.value.clone();
                    self.execute_unpack(&archive_path, &dest_dir, Some(&pwd));
                }
                _ => {
                    password_input.handle_key(key);
                    self.dialog = Some(dialog);
                }
            },
            Dialog::SelectDrive {
                side,
                locations,
                cursor,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Up | KeyCode::Char('k') => {
                    *cursor = cursor.saturating_sub(1);
                    self.dialog = Some(dialog);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *cursor + 1 < locations.len() {
                        *cursor += 1;
                    }
                    self.dialog = Some(dialog);
                }
                KeyCode::Enter => {
                    if let Some(loc) = locations.get(*cursor).cloned() {
                        self.switch_panel_drive(*side, loc);
                    }
                }
                KeyCode::Char(c) => {
                    let target = c.to_ascii_lowercase();
                    if let Some(loc) = locations
                        .iter()
                        .find(|l| l.shortcut == Some(target))
                        .cloned()
                    {
                        self.switch_panel_drive(*side, loc);
                    } else {
                        self.dialog = Some(dialog);
                    }
                }
                _ => self.dialog = Some(dialog),
            },
        }
    }

    fn switch_panel_drive(&mut self, side: PanelSide, loc: DriveLocation) {
        self.commander.active = side;
        match self.commander.active_panel_mut().navigate_to(loc.path.clone(), None) {
            Ok(()) => self.set_status(
                format!("Switched to {}", loc.path.display()),
                StatusKind::Info,
            ),
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn resolve_user_path(&self, raw: &str) -> PathBuf {
        let path = PathBuf::from(raw);
        if path.is_absolute() {
            path
        } else {
            self.commander.active_panel().current_dir.join(path)
        }
    }

    fn execute_create_dir(&mut self, name: &str) {
        let parent = self.commander.active_panel().current_dir.clone();
        match create_dir(&parent, name) {
            Ok(created) => {
                let _ = self.commander.refresh_both(Some(&created));
                self.set_status(
                    format!("Created directory '{}'", name.trim()),
                    StatusKind::Success,
                );
            }
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn execute_rename(&mut self, target: &Path, new_name: &str, overwrite: bool) {
        match rename_entry(target, new_name, overwrite) {
            Ok(renamed) => {
                let _ = self.commander.refresh_both(Some(&renamed));
                self.set_status(
                    format!("Renamed to '{}'", new_name.trim()),
                    StatusKind::Success,
                );
            }
            Err(FsError::AlreadyExists(_)) if !overwrite => {
                self.dialog = Some(Dialog::ConfirmRenameOverwrite {
                    target: target.to_path_buf(),
                    new_name: new_name.to_string(),
                });
            }
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn initiate_transfer(&mut self, op: TransferOp, sources: Vec<PathBuf>, dest: PathBuf) {
        match find_transfer_conflicts(&sources, &dest) {
            Ok(conflicts) if !conflicts.is_empty() => {
                self.dialog = Some(Dialog::ConfirmOverwrite {
                    op,
                    sources,
                    dest,
                    conflicts,
                });
            }
            Ok(_) => self.execute_transfer(op, &sources, &dest, false),
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn execute_transfer(
        &mut self,
        op: TransferOp,
        sources: &[PathBuf],
        dest: &Path,
        overwrite: bool,
    ) {
        let sources_owned = sources.to_vec();
        let dest_owned = dest.to_path_buf();
        let title = format!("{}ing...", op.verb().trim_end_matches('e'));
        self.active_task = Some(BgTask::spawn(title, move |progress| {
            let result = match op {
                TransferOp::Copy => {
                    copy_entries_with_progress(&sources_owned, &dest_owned, overwrite, &progress)
                }
                TransferOp::Move => {
                    move_entries_with_progress(&sources_owned, &dest_owned, overwrite, &progress)
                }
            };
            TaskOutcome::Transfer {
                op,
                dest: dest_owned,
                result,
            }
        }));
    }

    fn execute_delete(&mut self, targets: &[PathBuf]) {
        let targets_owned = targets.to_vec();
        self.active_task = Some(BgTask::spawn("Deleting...", move |progress| {
            let result = delete_entries_with_progress(&targets_owned, &progress);
            TaskOutcome::Delete { result }
        }));
    }

    fn execute_pack(
        &mut self,
        sources: &[PathBuf],
        archive_path: &Path,
        password: Option<&str>,
        overwrite: bool,
    ) {
        let sources_owned = sources.to_vec();
        let archive_owned = archive_path.to_path_buf();
        let password_owned = password.map(str::to_string);
        self.active_task = Some(BgTask::spawn("Packing archive...", move |progress| {
            let result = pack_entries_with_progress(
                &sources_owned,
                &archive_owned,
                password_owned.as_deref(),
                overwrite,
                &progress,
            );
            TaskOutcome::Pack {
                sources: sources_owned,
                archive_path: archive_owned,
                password: password_owned,
                overwrite,
                result,
            }
        }));
    }

    fn execute_unpack(&mut self, archive_path: &Path, dest_dir: &Path, password: Option<&str>) {
        let archive_owned = archive_path.to_path_buf();
        let dest_owned = dest_dir.to_path_buf();
        let password_owned = password.map(str::to_string);
        self.active_task = Some(BgTask::spawn("Unpacking archive...", move |progress| {
            let result = unpack_archive_with_progress(
                &archive_owned,
                &dest_owned,
                password_owned.as_deref(),
                &progress,
            );
            TaskOutcome::Unpack {
                archive_path: archive_owned,
                dest_dir: dest_owned,
                result,
            }
        }));
    }
}

fn toggle_pack_extension(raw: &str) -> String {
    let lower = raw.to_lowercase();
    if lower.ends_with(".zip") {
        format!("{}.7z", &raw[..raw.len() - 4])
    } else if lower.ends_with(".7z") {
        format!("{}.zip", &raw[..raw.len() - 3])
    } else {
        format!("{raw}.7z")
    }
}

fn adjust_scroll(cursor: usize, scroll: usize, visible_rows: usize) -> usize {
    if cursor < scroll {
        cursor
    } else if cursor >= scroll + visible_rows {
        cursor + 1 - visible_rows
    } else {
        scroll
    }
}

fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x
        && col < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use radimcmd_core::ViewMode;

    fn wait_for_task(app: &mut App) {
        let start = Instant::now();
        while app.active_task.is_some() {
            app.poll_task();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "background task timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn input_box_handles_utf8_editing() {
        let mut input = InputBox::new("šárka");
        assert_eq!(input.cursor, 5);

        input.move_left();
        input.move_left();
        input.insert_char('č');
        assert_eq!(input.value, "šárčka");

        input.backspace();
        assert_eq!(input.value, "šárka");

        input.home();
        input.delete();
        assert_eq!(input.value, "árka");

        input.end();
        input.insert_char('!');
        assert_eq!(input.value, "árka!");
    }

    #[test]
    fn key_flow_creates_renames_and_deletes_dir() {
        let root = std::env::temp_dir().join(format!("radimcmd_tui_test_{}", std::process::id()));
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut app = App::new(left.clone(), right.clone()).unwrap();

        // F7 -> type "notes" -> Enter
        app.handle_key(KeyEvent::new(KeyCode::F(7), KeyModifiers::NONE));
        assert!(matches!(app.dialog, Some(Dialog::CreateDir { .. })));
        for ch in "notes".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(left.join("notes").is_dir());
        assert_eq!(
            app.commander.active_panel().current_entry().unwrap().name,
            "notes"
        );

        // F2 -> clear -> type "docs" -> Enter
        app.handle_key(KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in "docs".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!left.join("notes").exists());
        assert!(left.join("docs").is_dir());

        // F5 Copy to opposite panel -> Enter
        app.handle_key(KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        wait_for_task(&mut app);
        assert!(right.join("docs").is_dir());

        // F8 Delete -> 'y'
        app.handle_key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE));
        assert!(matches!(app.dialog, Some(Dialog::ConfirmDelete { .. })));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        wait_for_task(&mut app);
        assert!(!left.join("docs").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn viewer_and_editor_triggers_work() {
        let root = std::env::temp_dir().join(format!(
            "radimcmd_tui_view_edit_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("readme.txt");
        std::fs::write(&file, "alpha\nbeta\ngamma\n").unwrap();

        let mut app = App::new(root.clone(), root.clone()).unwrap();
        // Move off ".." onto readme.txt
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));

        // F3 opens built-in viewer in Text mode
        app.handle_key(KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE));
        assert!(app.viewer.is_some());
        assert_eq!(app.viewer.as_ref().unwrap().mode, ViewMode::Text);

        // 'x' toggles Hex mode
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.viewer.as_ref().unwrap().mode, ViewMode::Hex);

        // 'e' closes viewer and opens internal Notepad-style editor
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
        assert!(app.viewer.is_none());
        assert!(app.editor.is_some());

        // Select all, copy with Ctrl+C, append newline, paste with Ctrl+V, save with Ctrl+S
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.editor.is_none());

        let updated = std::fs::read_to_string(&file).unwrap();
        assert!(updated.contains("alpha\nbeta\ngamma\nalpha\nbeta\ngamma"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tui_pack_and_unpack_password_protected_7z() {
        let root = std::env::temp_dir().join(format!(
            "radimcmd_tui_archive_{}",
            std::process::id()
        ));
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("secret.txt"), "top secret data").unwrap();

        let mut app = App::new(left.clone(), right.clone()).unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));

        // Open Pack dialog with 'p', toggle to .7z with F2, tab to password, type "pass", Enter
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(matches!(app.dialog, Some(Dialog::Pack { .. })));
        app.handle_key(KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        for ch in "pass".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        wait_for_task(&mut app);
        assert!(right.join("secret.7z").is_file());

        // Switch to right panel, select secret.7z, press 'u' to unpack -> Enter
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
        assert!(matches!(app.dialog, Some(Dialog::Unpack { .. })));
        // Change unpack dest to a fresh folder so it doesn't collide with source
        let out = root.join("extracted");
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in out.to_string_lossy().chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        wait_for_task(&mut app);

        // Should prompt for password automatically
        assert!(matches!(
            app.dialog,
            Some(Dialog::UnpackPassword {
                wrong_password: false,
                ..
            })
        ));
        for ch in "pass".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        wait_for_task(&mut app);
        assert!(app.dialog.is_none());
        assert_eq!(
            std::fs::read_to_string(out.join("secret.txt")).unwrap(),
            "top secret data"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
