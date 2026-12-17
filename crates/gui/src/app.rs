use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{
    self, Color32, Frame, Key, Margin, ProgressBar, RichText, ScrollArea, Sense, Stroke, TextEdit,
    Vec2, ViewportCommand,
};
use radimcmd_core::{
    ArchiveError, ArchiveSummary, BgTask, CommanderState, DEFAULT_VIEWER_MAX_BYTES, DriveLocation,
    EntryKind, FilePreview, FsError, PackFormat, PanelSide, SortDirection, SortField, TextDocument,
    TransferSummary, copy_entries_with_progress, create_dir, default_archive_path,
    delete_entries_with_progress, detect_unpack_format, find_transfer_conflicts, format_size,
    home_dir, list_drives, move_entries_with_progress, pack_entries_with_progress, rename_entry,
    resolve_new_file_path, unpack_archive_with_progress,
};

use crate::overlays::{EditorOutcome, GuiEditor, GuiViewer, ViewerOutcome};
use crate::theme::{Palette, ThemeKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferOp {
    Copy,
    Move,
}

impl TransferOp {
    fn verb(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Move => "Move",
        }
    }

    fn past_tense(self) -> &'static str {
        match self {
            Self::Copy => "Copied",
            Self::Move => "Moved",
        }
    }
}

enum Modal {
    CreateDir {
        name: String,
    },
    NewFile {
        name: String,
    },
    Rename {
        target: PathBuf,
        old_name: String,
        new_name: String,
    },
    ConfirmRenameOverwrite {
        target: PathBuf,
        new_name: String,
    },
    Transfer {
        op: TransferOp,
        sources: Vec<PathBuf>,
        dest: String,
    },
    ConfirmOverwrite {
        op: TransferOp,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        conflicts: Vec<PathBuf>,
    },
    ConfirmDelete {
        targets: Vec<PathBuf>,
    },
    Pack {
        sources: Vec<PathBuf>,
        format: PackFormat,
        dest: String,
        password: String,
    },
    ConfirmPackOverwrite {
        sources: Vec<PathBuf>,
        archive_path: PathBuf,
        password: Option<String>,
    },
    Unpack {
        archive_path: PathBuf,
        format_label: &'static str,
        dest: String,
    },
    UnpackPassword {
        archive_path: PathBuf,
        dest_dir: PathBuf,
        password: String,
        wrong_password: bool,
    },
    SelectDrive {
        side: PanelSide,
        locations: Vec<DriveLocation>,
    },
    Help,
}

enum TaskOutcome {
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

pub struct GuiApp {
    commander: CommanderState,
    theme: ThemeKind,
    drives: Vec<DriveLocation>,
    left_path_input: String,
    right_path_input: String,
    left_filter_input: String,
    right_filter_input: String,
    viewer: Option<GuiViewer>,
    editor: Option<GuiEditor>,
    modal: Option<Modal>,
    active_task: Option<BgTask<TaskOutcome>>,
    status: Option<(String, StatusKind)>,
    focus_modal_input: bool,
    scroll_active_to_cursor: bool,
    left_scroll_y: f32,
    right_scroll_y: f32,
    panel_viewport_h: f32,
    text_box_focused: bool,
}

impl GuiApp {
    pub fn new(left_dir: PathBuf, right_dir: PathBuf) -> Result<Self, FsError> {
        let commander = CommanderState::new(left_dir, right_dir)?;
        let left_path_input = commander.left.current_dir.to_string_lossy().into_owned();
        let right_path_input = commander.right.current_dir.to_string_lossy().into_owned();
        let drives = list_drives();
        Ok(Self {
            commander,
            theme: ThemeKind::NcBlue,
            drives,
            left_path_input,
            right_path_input,
            left_filter_input: String::new(),
            right_filter_input: String::new(),
            viewer: None,
            editor: None,
            modal: None,
            active_task: None,
            status: Some((
                "Ready — Tab switch panel | Space mark + folder size | F3 View | F4 Edit | Alt+F5 Pack | Alt+F9 Unpack"
                    .into(),
                StatusKind::Info,
            )),
            focus_modal_input: false,
            scroll_active_to_cursor: false,
            left_scroll_y: 0.0,
            right_scroll_y: 0.0,
            panel_viewport_h: 400.0,
            text_box_focused: false,
        })
    }

    fn poll_task(&mut self) {
        let Some(outcome) = self.active_task.as_ref().and_then(BgTask::try_finish) else {
            return;
        };
        self.active_task = None;

        match outcome {
            TaskOutcome::Transfer { op, dest, result } => match result {
                Ok(summary) => {
                    self.commander.active_panel_mut().clear_marks();
                    self.refresh_both(None);
                    let size_note = if summary.bytes_copied > 0 {
                        format!(" ({})", format_size(summary.bytes_copied))
                    } else {
                        String::new()
                    };
                    self.set_status(
                        format!(
                            "{} {} item(s){size_note} -> {}",
                            op.past_tense(),
                            summary.items_processed,
                            dest.display()
                        ),
                        StatusKind::Success,
                    );
                }
                Err(FsError::Cancelled) => {
                    self.refresh_both(None);
                    self.set_status(format!("{} cancelled", op.verb()), StatusKind::Info);
                }
                Err(err) => {
                    self.refresh_both(None);
                    self.set_status(err.to_string(), StatusKind::Error);
                }
            },
            TaskOutcome::Delete { result } => match result {
                Ok(count) => {
                    self.commander.active_panel_mut().clear_marks();
                    self.refresh_both(None);
                    self.set_status(format!("Deleted {count} item(s)"), StatusKind::Success);
                }
                Err(FsError::Cancelled) => {
                    self.refresh_both(None);
                    self.set_status("Delete cancelled", StatusKind::Info);
                }
                Err(err) => {
                    self.refresh_both(None);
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
                    self.refresh_both(None);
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
                    self.modal = Some(Modal::ConfirmPackOverwrite {
                        sources,
                        archive_path,
                        password,
                    });
                }
                Err(ArchiveError::Cancelled) => {
                    self.refresh_both(None);
                    self.set_status("Pack cancelled", StatusKind::Info);
                }
                Err(err) => {
                    self.refresh_both(None);
                    self.set_status(err.to_string(), StatusKind::Error);
                }
            },
            TaskOutcome::Unpack {
                archive_path,
                dest_dir,
                result,
            } => match result {
                Ok(summary) => {
                    self.refresh_both(None);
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
                    self.modal = Some(Modal::UnpackPassword {
                        archive_path,
                        dest_dir,
                        password: String::new(),
                        wrong_password: false,
                    });
                    self.focus_modal_input = true;
                }
                Err(ArchiveError::WrongPassword) => {
                    self.modal = Some(Modal::UnpackPassword {
                        archive_path,
                        dest_dir,
                        password: String::new(),
                        wrong_password: true,
                    });
                    self.focus_modal_input = true;
                }
                Err(ArchiveError::Cancelled) => {
                    self.refresh_both(None);
                    self.set_status("Unpack cancelled", StatusKind::Info);
                }
                Err(err) => {
                    self.refresh_both(None);
                    self.set_status(err.to_string(), StatusKind::Error);
                }
            },
        }
    }

    fn set_status(&mut self, text: impl Into<String>, kind: StatusKind) {
        self.status = Some((text.into(), kind));
    }

    fn sync_path_inputs(&mut self) {
        self.left_path_input = self
            .commander
            .left
            .current_dir
            .to_string_lossy()
            .into_owned();
        self.right_path_input = self
            .commander
            .right
            .current_dir
            .to_string_lossy()
            .into_owned();
        self.left_filter_input = self.commander.left.filter.clone();
        self.right_filter_input = self.commander.right.filter.clone();
    }

    fn refresh_both(&mut self, focus: Option<&Path>) {
        if let Err(err) = self.commander.refresh_both(focus) {
            self.set_status(err.to_string(), StatusKind::Error);
        }
        self.drives = list_drives();
        self.sync_path_inputs();
    }

    fn open_viewer_for_selected(&mut self) {
        let Some(entry) = self.commander.active_panel().current_entry().cloned() else {
            return;
        };
        if entry.is_dir() {
            self.set_status("Select a file to view (F3)", StatusKind::Info);
            return;
        }
        match FilePreview::load(&entry.path, DEFAULT_VIEWER_MAX_BYTES) {
            Ok(preview) => self.viewer = Some(GuiViewer::new(preview)),
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn open_editor_for_path(&mut self, path: &Path) {
        match TextDocument::load_or_new(path) {
            Ok(doc) => self.editor = Some(GuiEditor::from_document(doc)),
            Err(err) => self.set_status(err.to_string(), StatusKind::Error),
        }
    }

    fn open_editor_for_selected(&mut self) {
        let Some(entry) = self.commander.active_panel().current_entry().cloned() else {
            return;
        };
        if entry.is_dir() {
            self.set_status(
                "Select a file to edit, or click New File (Shift+F4)",
                StatusKind::Info,
            );
            return;
        }
        self.open_editor_for_path(&entry.path);
    }

    fn open_rename_modal(&mut self) {
        let Some(entry) = self.commander.active_panel().current_entry().cloned() else {
            return;
        };
        if entry.is_parent() {
            self.set_status("Cannot rename '..'", StatusKind::Error);
            return;
        }
        self.modal = Some(Modal::Rename {
            target: entry.path,
            old_name: entry.name.clone(),
            new_name: entry.name,
        });
        self.focus_modal_input = true;
    }

    fn open_transfer_modal(&mut self, op: TransferOp) {
        let sources = self.commander.active_panel().action_targets();
        if sources.is_empty() {
            self.set_status(
                format!("Nothing selected to {}", op.verb().to_lowercase()),
                StatusKind::Error,
            );
            return;
        }
        let dest = self
            .commander
            .inactive_panel()
            .current_dir
            .to_string_lossy()
            .into_owned();
        self.modal = Some(Modal::Transfer { op, sources, dest });
        self.focus_modal_input = true;
    }

    fn open_mkdir_modal(&mut self) {
        self.modal = Some(Modal::CreateDir {
            name: String::new(),
        });
        self.focus_modal_input = true;
    }

    fn open_new_file_modal(&mut self) {
        self.modal = Some(Modal::NewFile {
            name: String::new(),
        });
        self.focus_modal_input = true;
    }

    fn open_delete_modal(&mut self) {
        let targets = self.commander.active_panel().action_targets();
        if targets.is_empty() {
            self.set_status("Nothing selected to delete", StatusKind::Error);
            return;
        }
        self.modal = Some(Modal::ConfirmDelete { targets });
    }

    fn open_pack_modal(&mut self) {
        let sources = self.commander.active_panel().action_targets();
        if sources.is_empty() {
            self.set_status("Nothing selected to pack", StatusKind::Error);
            return;
        }
        let dest_dir = self.commander.inactive_panel().current_dir.clone();
        let default_path = default_archive_path(&sources, &dest_dir, PackFormat::Zip);
        self.modal = Some(Modal::Pack {
            sources,
            format: PackFormat::Zip,
            dest: default_path.to_string_lossy().into_owned(),
            password: String::new(),
        });
        self.focus_modal_input = true;
    }

    fn open_unpack_modal(&mut self) {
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
        let Some(fmt) = detect_unpack_format(&entry.path) else {
            self.set_status(
                "Not a supported archive (.zip, .7z, .rar, or split volume)",
                StatusKind::Error,
            );
            return;
        };
        let dest = self
            .commander
            .inactive_panel()
            .current_dir
            .to_string_lossy()
            .into_owned();
        self.modal = Some(Modal::Unpack {
            archive_path: entry.path,
            format_label: fmt.label(),
            dest,
        });
        self.focus_modal_input = true;
    }

    fn open_drive_modal(&mut self, side: PanelSide) {
        self.drives = list_drives();
        self.modal = Some(Modal::SelectDrive {
            side,
            locations: self.drives.clone(),
        });
    }

    fn resolve_user_path(&self, raw: &str) -> PathBuf {
        let p = PathBuf::from(raw.trim());
        if p.is_absolute() {
            p
        } else {
            self.commander.active_panel().current_dir.join(p)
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

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.active_task.is_some()
            || self.viewer.is_some()
            || self.editor.is_some()
            || self.modal.is_some()
        {
            return;
        }
        if self.text_box_focused {
            return;
        }

        // Prevent egui's built-in Tab/Arrow focus cycling from jumping onto toolbar/footer buttons.
        ctx.memory_mut(|m| {
            m.move_focus(egui::FocusDirection::None);
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });

        let (
            tab,
            up,
            down,
            pgup,
            pgdn,
            home,
            end,
            enter,
            backspace,
            space,
            insert,
            esc,
            f1,
            alt_f1,
            f2,
            alt_f2,
            f3,
            f4,
            shift_f4,
            f5,
            alt_f5,
            f6,
            shift_f6,
            f7,
            f8,
            del,
            f9,
            alt_f9,
            f10,
            ctrl_r,
            ctrl_u,
            ctrl_h,
        ) = ctx.input(|i| {
            let m = i.modifiers;
            (
                i.key_pressed(Key::Tab),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::PageUp),
                i.key_pressed(Key::PageDown),
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::Backspace),
                i.key_pressed(Key::Space),
                i.key_pressed(Key::Insert),
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::F1) && !m.alt,
                i.key_pressed(Key::F1) && m.alt,
                i.key_pressed(Key::F2) && !m.alt,
                i.key_pressed(Key::F2) && m.alt,
                i.key_pressed(Key::F3),
                i.key_pressed(Key::F4) && !m.shift,
                i.key_pressed(Key::F4) && m.shift,
                i.key_pressed(Key::F5) && !m.alt,
                i.key_pressed(Key::F5) && m.alt,
                i.key_pressed(Key::F6) && !m.shift,
                i.key_pressed(Key::F6) && m.shift,
                i.key_pressed(Key::F7),
                i.key_pressed(Key::F8),
                i.key_pressed(Key::Delete),
                i.key_pressed(Key::F9) && !m.alt,
                i.key_pressed(Key::F9) && m.alt,
                i.key_pressed(Key::F10),
                i.key_pressed(Key::R) && m.command,
                i.key_pressed(Key::U) && m.command,
                i.key_pressed(Key::H) && m.command,
            )
        });

        if tab {
            ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, Key::Tab);
                i.consume_key(egui::Modifiers::SHIFT, Key::Tab);
            });
            self.commander.switch_panel();
            self.scroll_active_to_cursor = true;
        }
        if up {
            self.commander.active_panel_mut().move_cursor(-1);
            self.scroll_active_to_cursor = true;
        }
        if down {
            self.commander.active_panel_mut().move_cursor(1);
            self.scroll_active_to_cursor = true;
        }
        let page_rows = ((self.panel_viewport_h / 24.0) as isize - 1).max(5);
        if pgup {
            self.commander.active_panel_mut().move_cursor(-page_rows);
            self.scroll_active_to_cursor = true;
        }
        if pgdn {
            self.commander.active_panel_mut().move_cursor(page_rows);
            self.scroll_active_to_cursor = true;
        }
        if home {
            self.commander.active_panel_mut().cursor_home();
            self.scroll_active_to_cursor = true;
        }
        if end {
            self.commander.active_panel_mut().cursor_end();
            self.scroll_active_to_cursor = true;
        }
        if enter {
            match self.commander.active_panel_mut().enter_selected() {
                Ok(true) => {
                    self.sync_path_inputs();
                    self.scroll_active_to_cursor = true;
                }
                Ok(false) => self.open_viewer_for_selected(),
                Err(err) => self.set_status(err.to_string(), StatusKind::Error),
            }
        }
        if backspace {
            match self.commander.active_panel_mut().go_parent() {
                Ok(true) => {
                    self.sync_path_inputs();
                    self.scroll_active_to_cursor = true;
                }
                Ok(false) => self.open_drive_modal(self.commander.active),
                Err(err) => self.set_status(err.to_string(), StatusKind::Error),
            }
        }
        if space || insert {
            self.commander.active_panel_mut().toggle_mark_and_advance();
            self.scroll_active_to_cursor = true;
        }
        if esc {
            if !self.commander.active_panel().marked.is_empty() {
                self.commander.active_panel_mut().clear_marks();
                self.set_status("Cleared selection marks", StatusKind::Info);
            } else if !self.commander.active_panel().filter.is_empty() {
                let _ = self.commander.active_panel_mut().clear_filter();
                self.sync_path_inputs();
                self.set_status("Cleared panel filter", StatusKind::Info);
            }
        }

        if f1 {
            self.modal = Some(Modal::Help);
        }
        if alt_f1 {
            self.open_drive_modal(PanelSide::Left);
        }
        if alt_f2 {
            self.open_drive_modal(PanelSide::Right);
        }
        if f2 || shift_f6 {
            self.open_rename_modal();
        }
        if f3 {
            self.open_viewer_for_selected();
        }
        if shift_f4 {
            self.open_new_file_modal();
        }
        if f4 {
            self.open_editor_for_selected();
        }
        if alt_f5 {
            self.open_pack_modal();
        }
        if f5 {
            self.open_transfer_modal(TransferOp::Copy);
        }
        if f6 {
            self.open_transfer_modal(TransferOp::Move);
        }
        if f7 {
            self.open_mkdir_modal();
        }
        if f8 || del {
            self.open_delete_modal();
        }
        if alt_f9 {
            self.open_unpack_modal();
        }
        if f9 || ctrl_u {
            self.commander.swap_panels();
            self.sync_path_inputs();
            self.set_status("Swapped left and right panels", StatusKind::Info);
        }
        if f10 {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if ctrl_r {
            self.refresh_both(None);
            self.set_status("Refreshed both panels", StatusKind::Info);
        }
        if ctrl_h
            && let Err(err) = self.commander.active_panel_mut().toggle_hidden()
        {
            self.set_status(err.to_string(), StatusKind::Error);
        }
    }

    fn render_top_toolbar(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(" radimcmd ")
                    .strong()
                    .color(Color32::BLACK)
                    .background_color(palette.border_active),
            );
            ui.separator();

            if ui.button("Refresh").clicked() {
                self.refresh_both(None);
                self.set_status("Refreshed both panels", StatusKind::Info);
            }
            if ui.button("Swap").clicked() {
                self.commander.swap_panels();
                self.sync_path_inputs();
            }
            if ui.button("Sync (=)").clicked() {
                match self.commander.sync_inactive_to_active() {
                    Ok(()) => {
                        self.sync_path_inputs();
                        self.set_status("Synced opposite panel", StatusKind::Info);
                    }
                    Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                }
            }
            if ui.button("Home (~)").clicked() {
                let home = home_dir();
                match self.commander.active_panel_mut().navigate_to(home, None) {
                    Ok(()) => self.sync_path_inputs(),
                    Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                }
            }

            ui.separator();
            let show_hidden = self.commander.active_panel().show_hidden;
            if ui
                .selectable_label(show_hidden, if show_hidden { "Hidden: ON" } else { "Hidden: OFF" })
                .clicked()
                && let Err(err) = self.commander.active_panel_mut().toggle_hidden()
            {
                self.set_status(err.to_string(), StatusKind::Error);
            }

            let sort_lbl = format!("Sort: {}", self.commander.active_panel().sort_label());
            if ui
                .button(RichText::new(sort_lbl).monospace())
                .clicked()
                && let Err(err) = self.commander.active_panel_mut().cycle_sort()
            {
                self.set_status(err.to_string(), StatusKind::Error);
            }

            ui.separator();
            if ui.button("New File").clicked() {
                self.open_new_file_modal();
            }
            if ui.button("Pack").clicked() {
                self.open_pack_modal();
            }
            if ui.button("Unpack").clicked() {
                self.open_unpack_modal();
            }

            ui.separator();
            if ui.button(self.theme.label()).on_hover_text("Toggle theme").clicked() {
                self.theme = self.theme.toggle();
                self.theme.apply(ui.ctx());
            }
            if ui.button("Help (F1)").clicked() {
                self.modal = Some(Modal::Help);
            }
        });
    }

    fn render_panel(&mut self, ui: &mut egui::Ui, side: PanelSide, palette: &Palette) {
        let is_active = self.commander.active == side;
        let border_color = if is_active {
            palette.border_active
        } else {
            palette.border_inactive
        };

        let frame = Frame::new()
            .fill(palette.panel_bg)
            .stroke(Stroke::new(if is_active { 1.8 } else { 1.0 }, border_color))
            .inner_margin(Margin::same(6));

        let mut pending_nav: Option<PathBuf> = None;
        let mut pending_enter: Option<usize> = None;
        let mut pending_select_row: Option<usize> = None;
        let mut pending_toggle_mark: Option<usize> = None;
        let mut pending_context_action: Option<(usize, ContextAction)> = None;
        let mut pending_sort_col: Option<SortField> = None;
        let mut pending_filter: Option<String> = None;
        let mut go_parent = false;
        let mut panel_text_focused = false;
        let mut new_scroll_y = match side {
            PanelSide::Left => self.left_scroll_y,
            PanelSide::Right => self.right_scroll_y,
        };
        let mut measured_viewport_h = self.panel_viewport_h;

        let drives_snapshot = self.drives.clone();

        frame.show(ui, |ui| {
            ui.set_min_size(ui.available_size());

            // 1. Inline Drive / Mount Quick Bar (Total Commander style)
            ui.horizontal_wrapped(|ui| {
                for loc in &drives_snapshot {
                    let short = short_drive_label(loc);
                    let active_dir = match side {
                        PanelSide::Left => &self.commander.left.current_dir,
                        PanelSide::Right => &self.commander.right.current_dir,
                    };
                    let is_current = active_dir == &loc.path;
                    if ui
                        .selectable_label(is_current, RichText::new(short).small())
                        .on_hover_text(loc.path.display().to_string())
                        .clicked()
                    {
                        self.commander.active = side;
                        pending_nav = Some(loc.path.clone());
                    }
                }
            });

            // 2. Path Bar + Up button + Quick Filter
            let header_bg = if is_active {
                palette.panel_header_active
            } else {
                palette.panel_header_inactive
            };
            Frame::new()
                .fill(header_bg)
                .inner_margin(Margin::symmetric(6, 3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.small_button("..").on_hover_text("Parent directory").clicked() {
                            self.commander.active = side;
                            go_parent = true;
                        }

                        let path_input = match side {
                            PanelSide::Left => &mut self.left_path_input,
                            PanelSide::Right => &mut self.right_path_input,
                        };
                        let avail_w = (ui.available_width() - 140.0).max(80.0);
                        let path_resp = ui.add(
                            TextEdit::singleline(path_input)
                                .desired_width(avail_w)
                                .font(egui::TextStyle::Monospace),
                        );
                        if path_resp.gained_focus() {
                            self.commander.active = side;
                        }
                        if path_resp.has_focus() {
                            panel_text_focused = true;
                            if ui.input(|i| i.key_pressed(Key::Escape)) {
                                path_resp.surrender_focus();
                                panel_text_focused = false;
                            }
                        }
                        if path_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            pending_nav = Some(PathBuf::from(path_input.trim()));
                        }

                        let filter_input = match side {
                            PanelSide::Left => &mut self.left_filter_input,
                            PanelSide::Right => &mut self.right_filter_input,
                        };
                        let filter_resp = ui.add(
                            TextEdit::singleline(filter_input)
                                .desired_width(95.0)
                                .hint_text("filter..."),
                        );
                        if filter_resp.has_focus() {
                            panel_text_focused = true;
                            if ui.input(|i| i.key_pressed(Key::Escape) || i.key_pressed(Key::Enter))
                            {
                                filter_resp.surrender_focus();
                                panel_text_focused = false;
                            }
                        }
                        if filter_resp.changed() {
                            self.commander.active = side;
                            pending_filter = Some(filter_input.clone());
                        }
                        if !filter_input.is_empty() && ui.small_button("×").clicked() {
                            filter_input.clear();
                            pending_filter = Some(String::new());
                        }
                    });
                });

            ui.add_space(3.0);

            // 3. Column Headers (clickable to sort)
            let panel = match side {
                PanelSide::Left => &self.commander.left,
                PanelSide::Right => &self.commander.right,
            };
            let total_w = ui.available_width();
            let date_w = if total_w >= 380.0 { 125.0 } else { 0.0 };
            let size_w = 82.0;
            let name_w = (total_w - size_w - date_w - 16.0).max(80.0);

            ui.horizontal(|ui| {
                let name_hdr = sort_header("Name", SortField::Name, panel.sort_field, panel.sort_direction);
                if ui
                    .add_sized(
                        [name_w, 18.0],
                        egui::Button::new(
                            RichText::new(name_hdr)
                                .monospace()
                                .strong()
                                .color(palette.fg_header),
                        )
                        .frame(false),
                    )
                    .clicked()
                {
                    pending_sort_col = Some(SortField::Name);
                }

                let size_hdr = sort_header("Size", SortField::Size, panel.sort_field, panel.sort_direction);
                if ui
                    .add_sized(
                        [size_w, 18.0],
                        egui::Button::new(
                            RichText::new(size_hdr)
                                .monospace()
                                .strong()
                                .color(palette.fg_header),
                        )
                        .frame(false),
                    )
                    .clicked()
                {
                    pending_sort_col = Some(SortField::Size);
                }

                if date_w > 0.0 {
                    let mod_hdr = sort_header(
                        "Modified",
                        SortField::Modified,
                        panel.sort_field,
                        panel.sort_direction,
                    );
                    if ui
                        .add_sized(
                            [date_w, 18.0],
                            egui::Button::new(
                                RichText::new(mod_hdr)
                                    .monospace()
                                    .strong()
                                    .color(palette.fg_header),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        pending_sort_col = Some(SortField::Modified);
                    }
                }
            });

            ui.separator();

            // 4. Virtualized File List
            let footer_h = 24.0;
            let list_h = (ui.available_height() - footer_h).max(60.0);
            let row_h = 21.0;
            let entry_count = panel.entries.len();
            let scroll_id = match side {
                PanelSide::Left => "left_panel_scroll",
                PanelSide::Right => "right_panel_scroll",
            };

            let scroll_to_cursor = is_active && self.scroll_active_to_cursor;
            let stride = row_h + ui.spacing().item_spacing.y;

            let mut scroll_area = ScrollArea::vertical()
                .id_salt(scroll_id)
                .max_height(list_h)
                .auto_shrink([false, false]);

            if scroll_to_cursor {
                let cursor_top = panel.cursor as f32 * stride;
                let cursor_bottom = cursor_top + row_h;
                let view_h = measured_viewport_h.min(list_h).max(row_h);
                if cursor_top < new_scroll_y {
                    scroll_area = scroll_area.vertical_scroll_offset(cursor_top);
                } else if cursor_bottom > new_scroll_y + view_h {
                    scroll_area =
                        scroll_area.vertical_scroll_offset((cursor_bottom - view_h).max(0.0));
                }
            }

            let scroll_out = scroll_area.show_rows(ui, row_h, entry_count, |ui, row_range| {
                    for idx in row_range {
                        let entry = &panel.entries[idx];
                        let is_cursor = idx == panel.cursor;
                        let is_marked = !entry.is_parent() && panel.is_marked(&entry.path);

                        let (rect, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), row_h),
                            Sense::click(),
                        );

                        let bg = if is_cursor && is_active {
                            palette.row_active_bg
                        } else if is_cursor {
                            palette.row_inactive_bg
                        } else if resp.hovered() {
                            palette.row_hover_bg
                        } else {
                            Color32::TRANSPARENT
                        };

                        if bg != Color32::TRANSPARENT {
                            ui.painter().rect_filled(rect, 2.0, bg);
                        }

                        let fg = if is_cursor && is_active {
                            if is_marked {
                                Color32::from_rgb(255, 250, 140)
                            } else {
                                palette.row_active_fg
                            }
                        } else if is_marked {
                            palette.fg_marked
                        } else {
                            match entry.kind {
                                EntryKind::ParentDir | EntryKind::Directory => palette.fg_dir,
                                EntryKind::Symlink { .. } => palette.fg_symlink,
                                EntryKind::File => palette.fg_text,
                            }
                        };

                        let prefix = if is_marked {
                            "* "
                        } else if entry.is_parent() {
                            "↑ "
                        } else if entry.is_dir() {
                            "/ "
                        } else if entry.is_symlink() {
                            "@ "
                        } else {
                            "  "
                        };

                        let font = egui::FontId::monospace(13.0);
                        let name_text = format!("{prefix}{}", entry.name);
                        let size_text = panel.entry_display_size(entry);

                        let y_center = rect.center().y;
                        let painter = ui.painter().with_clip_rect(rect);

                        // Clip name column cleanly so long filenames don't overlap Size
                        let name_clip = egui::Rect::from_min_max(
                            rect.min,
                            egui::pos2((rect.left() + name_w).min(rect.right()), rect.bottom()),
                        );
                        ui.painter().with_clip_rect(name_clip).text(
                            egui::pos2(rect.left() + 4.0, y_center),
                            egui::Align2::LEFT_CENTER,
                            name_text,
                            font.clone(),
                            fg,
                        );

                        painter.text(
                            egui::pos2(rect.left() + name_w + size_w, y_center),
                            egui::Align2::RIGHT_CENTER,
                            size_text,
                            font.clone(),
                            fg,
                        );

                        if date_w > 0.0 {
                            painter.text(
                                egui::pos2(rect.right() - 4.0, y_center),
                                egui::Align2::RIGHT_CENTER,
                                entry.display_modified(),
                                font,
                                if is_cursor && is_active {
                                    fg
                                } else {
                                    palette.fg_dim
                                },
                            );
                        }

                        if resp.clicked() {
                            if ui.input(|i| i.modifiers.shift) {
                                pending_toggle_mark = Some(idx);
                            } else {
                                pending_select_row = Some(idx);
                            }
                        }
                        if resp.double_clicked() {
                            pending_enter = Some(idx);
                        }

                        // Right-click context menu
                        let is_archive = !entry.is_dir() && detect_unpack_format(&entry.path).is_some();
                        let is_parent = entry.is_parent();
                        let is_dir = entry.is_dir();
                        resp.context_menu(|ui| {
                            if !is_parent {
                                if !is_dir {
                                    if ui.button("View (F3)").clicked() {
                                        pending_context_action = Some((idx, ContextAction::View));
                                        ui.close();
                                    }
                                    if ui.button("Edit (F4)").clicked() {
                                        pending_context_action = Some((idx, ContextAction::Edit));
                                        ui.close();
                                    }
                                    ui.separator();
                                }
                                if ui.button("Copy to Opposite Panel (F5)").clicked() {
                                    pending_context_action = Some((idx, ContextAction::Copy));
                                    ui.close();
                                }
                                if ui.button("Move to Opposite Panel (F6)").clicked() {
                                    pending_context_action = Some((idx, ContextAction::Move));
                                    ui.close();
                                }
                                if ui.button("Rename (F2)").clicked() {
                                    pending_context_action = Some((idx, ContextAction::Rename));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Pack Archive (Alt+F5)").clicked() {
                                    pending_context_action = Some((idx, ContextAction::Pack));
                                    ui.close();
                                }
                                if is_archive && ui.button("Unpack Archive (Alt+F9)").clicked() {
                                    pending_context_action = Some((idx, ContextAction::Unpack));
                                    ui.close();
                                }
                                ui.separator();
                                if ui
                                    .button(RichText::new("Delete (F8)").color(palette.error))
                                    .clicked()
                                {
                                    pending_context_action = Some((idx, ContextAction::Delete));
                                    ui.close();
                                }
                            }
                        });
                    }
                });
            new_scroll_y = scroll_out.state.clamped_offset().y;
            if scroll_out.inner_rect.height() > row_h {
                measured_viewport_h = scroll_out.inner_rect.height();
            }

            // 5. Panel Footer
            ui.separator();
            let (marked_count, marked_bytes) = panel.marked_stats();
            let footer_text = if marked_count > 0 {
                format!(
                    "Selected: {marked_count} item(s), {}",
                    format_size(marked_bytes)
                )
            } else {
                let (total_count, total_bytes) = panel.stats();
                format!("{total_count} item(s), {}", format_size(total_bytes))
            };
            let footer_color = if marked_count > 0 {
                palette.fg_marked
            } else {
                palette.fg_dim
            };
            ui.label(RichText::new(footer_text).color(footer_color).small());
        });

        // Apply deferred panel mutations cleanly
        if panel_text_focused {
            self.text_box_focused = true;
        }
        match side {
            PanelSide::Left => self.left_scroll_y = new_scroll_y,
            PanelSide::Right => self.right_scroll_y = new_scroll_y,
        }
        self.panel_viewport_h = measured_viewport_h;

        if is_active && self.scroll_active_to_cursor {
            self.scroll_active_to_cursor = false;
        }

        if go_parent {
            match self.commander.active_panel_mut().go_parent() {
                Ok(true) => {
                    self.sync_path_inputs();
                    self.scroll_active_to_cursor = true;
                }
                Ok(false) => self.open_drive_modal(side),
                Err(err) => self.set_status(err.to_string(), StatusKind::Error),
            }
        }
        if let Some(target_dir) = pending_nav {
            self.commander.active = side;
            match self
                .commander
                .active_panel_mut()
                .navigate_to(target_dir, None)
            {
                Ok(()) => {
                    self.sync_path_inputs();
                    self.scroll_active_to_cursor = true;
                }
                Err(err) => {
                    self.sync_path_inputs();
                    self.set_status(err.to_string(), StatusKind::Error);
                }
            }
        }
        if let Some(filter) = pending_filter {
            self.commander.active = side;
            if let Err(err) = self.commander.active_panel_mut().set_filter(filter) {
                self.set_status(err.to_string(), StatusKind::Error);
            }
        }
        if let Some(col) = pending_sort_col {
            self.commander.active = side;
            let p = self.commander.active_panel_mut();
            if p.sort_field == col {
                p.sort_direction = match p.sort_direction {
                    SortDirection::Ascending => SortDirection::Descending,
                    SortDirection::Descending => SortDirection::Ascending,
                };
            } else {
                p.sort_field = col;
                p.sort_direction = match col {
                    SortField::Name => SortDirection::Ascending,
                    SortField::Size | SortField::Modified => SortDirection::Descending,
                };
            }
            let _ = p.refresh(None);
        }
        if let Some(idx) = pending_select_row {
            self.commander.active = side;
            self.commander.active_panel_mut().cursor = idx;
        }
        if let Some(idx) = pending_toggle_mark {
            self.commander.active = side;
            self.commander.active_panel_mut().cursor = idx;
            self.commander.active_panel_mut().toggle_mark_and_advance();
        }
        if let Some(idx) = pending_enter {
            self.commander.active = side;
            self.commander.active_panel_mut().cursor = idx;
            match self.commander.active_panel_mut().enter_selected() {
                Ok(true) => self.sync_path_inputs(),
                Ok(false) => self.open_viewer_for_selected(),
                Err(err) => self.set_status(err.to_string(), StatusKind::Error),
            }
        }
        if let Some((idx, action)) = pending_context_action {
            self.commander.active = side;
            self.commander.active_panel_mut().cursor = idx;
            match action {
                ContextAction::View => self.open_viewer_for_selected(),
                ContextAction::Edit => self.open_editor_for_selected(),
                ContextAction::Copy => self.open_transfer_modal(TransferOp::Copy),
                ContextAction::Move => self.open_transfer_modal(TransferOp::Move),
                ContextAction::Rename => self.open_rename_modal(),
                ContextAction::Pack => self.open_pack_modal(),
                ContextAction::Unpack => self.open_unpack_modal(),
                ContextAction::Delete => self.open_delete_modal(),
            }
        }
    }

    fn render_bottom_bar(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        // Status line
        if let Some((msg, kind)) = &self.status {
            let color = match kind {
                StatusKind::Info => palette.fg_dim,
                StatusKind::Success => palette.success,
                StatusKind::Error => palette.error,
            };
            ui.label(RichText::new(msg).color(color).small());
        }

        ui.separator();

        // Classic Total Commander F-key button strip
        ui.horizontal_wrapped(|ui| {
            if ui.button("F2 Rename").clicked() {
                self.open_rename_modal();
            }
            if ui.button("F3 View").clicked() {
                self.open_viewer_for_selected();
            }
            if ui.button("F4 Edit").clicked() {
                self.open_editor_for_selected();
            }
            if ui.button("F5 Copy").clicked() {
                self.open_transfer_modal(TransferOp::Copy);
            }
            if ui.button("F6 Move").clicked() {
                self.open_transfer_modal(TransferOp::Move);
            }
            if ui.button("F7 MkDir").clicked() {
                self.open_mkdir_modal();
            }
            if ui.button("F8 Delete").clicked() {
                self.open_delete_modal();
            }
            if ui.button("Alt+F5 Pack").clicked() {
                self.open_pack_modal();
            }
            if ui.button("Alt+F9 Unpack").clicked() {
                self.open_unpack_modal();
            }
            if ui.button("F10 Quit").clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        });
    }

    fn render_modal(&mut self, ctx: &egui::Context, palette: &Palette) {
        let Some(mut modal) = self.modal.take() else {
            return;
        };

        let is_confirm = matches!(
            modal,
            Modal::ConfirmDelete { .. }
                | Modal::ConfirmOverwrite { .. }
                | Modal::ConfirmRenameOverwrite { .. }
                | Modal::ConfirmPackOverwrite { .. }
        );
        if !is_confirm && ctx.input(|i| i.key_pressed(Key::Escape)) {
            return;
        }

        let mut keep_open = true;
        let should_focus = std::mem::take(&mut self.focus_modal_input);

        match &mut modal {
            Modal::CreateDir { name } => {
                let mut submit = false;
                egui::Window::new("Create Directory (F7)")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label("New directory name (supports nested paths like a/b):");
                        let resp = ui.add(
                            TextEdit::singleline(name)
                                .desired_width(360.0)
                                .hint_text("folder_name"),
                        );
                        if should_focus {
                            resp.request_focus();
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Create").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });

                if submit {
                    keep_open = false;
                    let parent = self.commander.active_panel().current_dir.clone();
                    match create_dir(&parent, name) {
                        Ok(created) => {
                            self.refresh_both(Some(&created));
                            self.set_status(
                                format!("Created directory '{}'", name.trim()),
                                StatusKind::Success,
                            );
                        }
                        Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                    }
                }
            }

            Modal::NewFile { name } => {
                let mut submit = false;
                egui::Window::new("New File & Edit (Shift+F4)")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label("Filename to create and open in built-in editor:");
                        let resp = ui.add(
                            TextEdit::singleline(name)
                                .desired_width(360.0)
                                .hint_text("notes.txt"),
                        );
                        if should_focus {
                            resp.request_focus();
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Open Editor").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });

                if submit {
                    keep_open = false;
                    let parent = self.commander.active_panel().current_dir.clone();
                    match resolve_new_file_path(&parent, name) {
                        Ok(path) => self.open_editor_for_path(&path),
                        Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                    }
                }
            }

            Modal::Rename {
                target,
                old_name,
                new_name,
            } => {
                let mut submit = false;
                egui::Window::new("Rename (F2)")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(format!("Rename '{old_name}' to:"));
                        let resp = ui.add(TextEdit::singleline(new_name).desired_width(360.0));
                        if should_focus {
                            resp.request_focus();
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Rename").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });

                if submit {
                    keep_open = false;
                    match rename_entry(target, new_name, false) {
                        Ok(renamed) => {
                            self.refresh_both(Some(&renamed));
                            self.set_status(
                                format!("Renamed to '{}'", new_name.trim()),
                                StatusKind::Success,
                            );
                        }
                        Err(FsError::AlreadyExists(_)) => {
                            self.modal = Some(Modal::ConfirmRenameOverwrite {
                                target: target.clone(),
                                new_name: new_name.clone(),
                            });
                            return;
                        }
                        Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                    }
                }
            }

            Modal::ConfirmRenameOverwrite { target, new_name } => {
                let (mut confirm, mut cancel) = take_confirm_keys(ctx);
                egui::Window::new("Confirm Rename Overwrite")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "'{}' already exists. Overwrite it?",
                            new_name.trim()
                        ));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui
                                .button(RichText::new("Overwrite (Enter / Y)").color(palette.error))
                                .clicked()
                            {
                                confirm = true;
                            }
                            if ui.button("Cancel (Esc / N)").clicked() {
                                cancel = true;
                            }
                        });
                    });

                if confirm {
                    keep_open = false;
                    match rename_entry(target, new_name, true) {
                        Ok(renamed) => {
                            self.refresh_both(Some(&renamed));
                            self.set_status(
                                format!("Renamed to '{}'", new_name.trim()),
                                StatusKind::Success,
                            );
                        }
                        Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                    }
                } else if cancel {
                    keep_open = false;
                    self.set_status("Rename cancelled", StatusKind::Info);
                }
            }

            Modal::Transfer { op, sources, dest } => {
                let mut submit = false;
                let prompt = if sources.len() == 1 {
                    let name = sources[0]
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| sources[0].display().to_string());
                    format!("{} '{}' to:", op.verb(), name)
                } else {
                    format!("{} {} selected items to:", op.verb(), sources.len())
                };
                egui::Window::new(op.verb())
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(prompt);
                        let resp = ui.add(TextEdit::singleline(dest).desired_width(420.0));
                        if should_focus {
                            resp.request_focus();
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button(op.verb()).clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });

                if submit {
                    keep_open = false;
                    let dest_path = self.resolve_user_path(dest);
                    match find_transfer_conflicts(sources, &dest_path) {
                        Ok(conflicts) if !conflicts.is_empty() => {
                            self.modal = Some(Modal::ConfirmOverwrite {
                                op: *op,
                                sources: sources.clone(),
                                dest: dest_path,
                                conflicts,
                            });
                            return;
                        }
                        Ok(_) => self.execute_transfer(*op, sources, &dest_path, false),
                        Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                    }
                }
            }

            Modal::ConfirmOverwrite {
                op,
                sources,
                dest,
                conflicts,
            } => {
                let (mut confirm, mut cancel) = take_confirm_keys(ctx);
                let sample = conflicts
                    .first()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                egui::Window::new(format!("Confirm {} Overwrite", op.verb()))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        if conflicts.len() == 1 {
                            ui.label(format!("Destination already exists:\n{sample}\n\nOverwrite?"));
                        } else {
                            ui.label(format!(
                                "{} destination items already exist (e.g. {sample}).\n\nOverwrite all?",
                                conflicts.len()
                            ));
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui
                                .button(RichText::new("Overwrite (Enter / Y)").color(palette.error))
                                .clicked()
                            {
                                confirm = true;
                            }
                            if ui.button("Cancel (Esc / N)").clicked() {
                                cancel = true;
                            }
                        });
                    });

                if confirm {
                    keep_open = false;
                    self.execute_transfer(*op, sources, dest, true);
                } else if cancel {
                    keep_open = false;
                    self.set_status("Operation cancelled", StatusKind::Info);
                }
            }

            Modal::ConfirmDelete { targets } => {
                let (mut confirm, mut cancel) = take_confirm_keys(ctx);
                egui::Window::new("Confirm Delete (F8)")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        if targets.len() == 1 {
                            let name = targets[0]
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| targets[0].display().to_string());
                            ui.label(format!("Permanently delete '{name}'?"));
                        } else {
                            ui.label(format!("Permanently delete {} selected items?", targets.len()));
                        }
                        ui.label(
                            RichText::new("This action cannot be undone.")
                                .color(palette.error)
                                .small(),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui
                                .button(
                                    RichText::new("Delete (Enter / Y)")
                                        .strong()
                                        .color(palette.error),
                                )
                                .clicked()
                            {
                                confirm = true;
                            }
                            if ui.button("Cancel (Esc / N)").clicked() {
                                cancel = true;
                            }
                        });
                    });

                if confirm {
                    keep_open = false;
                    self.execute_delete(targets);
                } else if cancel {
                    keep_open = false;
                    self.set_status("Delete cancelled", StatusKind::Info);
                }
            }

            Modal::Pack {
                sources,
                format,
                dest,
                password,
            } => {
                let mut submit = false;
                egui::Window::new("Pack Archive (Alt+F5)")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(format!("Pack {} item(s) to:", sources.len()));
                        ui.horizontal(|ui| {
                            ui.label("Format:");
                            if ui.radio_value(format, PackFormat::Zip, ".zip").clicked() {
                                *dest = replace_archive_ext(dest, PackFormat::Zip);
                            }
                            if ui.radio_value(format, PackFormat::SevenZ, ".7z").clicked() {
                                *dest = replace_archive_ext(dest, PackFormat::SevenZ);
                            }
                        });
                        let resp = ui.add(TextEdit::singleline(dest).desired_width(420.0));
                        if should_focus {
                            resp.request_focus();
                        }
                        ui.add_space(4.0);
                        ui.label("Password (optional, AES-256):");
                        let pwd_resp = ui.add(
                            TextEdit::singleline(password)
                                .password(true)
                                .desired_width(420.0)
                                .hint_text("leave empty for no encryption"),
                        );
                        if (resp.lost_focus() || pwd_resp.lost_focus())
                            && ui.input(|i| i.key_pressed(Key::Enter))
                        {
                            submit = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Pack").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });

                if submit {
                    let archive_path = self.resolve_user_path(dest);
                    let pwd = (!password.is_empty()).then_some(password.as_str());
                    self.execute_pack(sources, &archive_path, pwd, false);
                    return;
                }
            }

            Modal::ConfirmPackOverwrite {
                sources,
                archive_path,
                password,
            } => {
                let (mut confirm, mut cancel) = take_confirm_keys(ctx);
                egui::Window::new("Confirm Archive Overwrite")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "Archive already exists:\n{}\n\nOverwrite?",
                            archive_path.display()
                        ));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui
                                .button(RichText::new("Overwrite (Enter / Y)").color(palette.error))
                                .clicked()
                            {
                                confirm = true;
                            }
                            if ui.button("Cancel (Esc / N)").clicked() {
                                cancel = true;
                            }
                        });
                    });

                if confirm {
                    keep_open = false;
                    self.execute_pack(sources, archive_path, password.as_deref(), true);
                } else if cancel {
                    keep_open = false;
                    self.set_status("Pack cancelled", StatusKind::Info);
                }
            }

            Modal::Unpack {
                archive_path,
                format_label,
                dest,
            } => {
                let mut submit = false;
                let name = archive_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| archive_path.display().to_string());
                egui::Window::new(format!("Unpack {format_label} (Alt+F9)"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(format!("Extract '{name}' into:"));
                        let resp = ui.add(TextEdit::singleline(dest).desired_width(420.0));
                        if should_focus {
                            resp.request_focus();
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Extract").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });

                if submit {
                    let dest_dir = self.resolve_user_path(dest);
                    self.execute_unpack(archive_path, &dest_dir, None);
                    return;
                }
            }

            Modal::UnpackPassword {
                archive_path,
                dest_dir,
                password,
                wrong_password,
            } => {
                let mut submit = false;
                let name = archive_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| archive_path.display().to_string());
                egui::Window::new("Archive Password")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        if *wrong_password {
                            ui.label(
                                RichText::new(format!(
                                    "Incorrect password for '{name}' — try again:"
                                ))
                                .color(palette.error),
                            );
                        } else {
                            ui.label(format!("Enter password for '{name}':"));
                        }
                        let resp = ui.add(
                            TextEdit::singleline(password)
                                .password(true)
                                .desired_width(340.0),
                        );
                        if should_focus {
                            resp.request_focus();
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Unlock & Extract").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });

                if submit {
                    self.execute_unpack(archive_path, dest_dir, Some(password));
                    return;
                }
            }

            Modal::SelectDrive { side, locations } => {
                let mut chosen: Option<PathBuf> = None;
                let title = match side {
                    PanelSide::Left => "Switch Drive — Left Panel (Alt+F1)",
                    PanelSide::Right => "Switch Drive — Right Panel (Alt+F2)",
                };
                egui::Window::new(title)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        for loc in locations.iter() {
                            if ui.button(&loc.label).clicked() {
                                chosen = Some(loc.path.clone());
                            }
                        }
                        ui.add_space(6.0);
                        if ui.button("Cancel").clicked() {
                            keep_open = false;
                        }
                    });

                if let Some(path) = chosen {
                    keep_open = false;
                    self.commander.active = *side;
                    match self.commander.active_panel_mut().navigate_to(path, None) {
                        Ok(()) => self.sync_path_inputs(),
                        Err(err) => self.set_status(err.to_string(), StatusKind::Error),
                    }
                }
            }

            Modal::Help => {
                egui::Window::new("radimcmd — Keyboard Shortcuts")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        let shortcuts = [
                            ("Tab", "Switch active panel"),
                            ("Arrows / PgUp / PgDn / Home / End", "Move cursor"),
                            ("Enter / Double-click", "Open folder or view file"),
                            ("Backspace", "Parent directory (or Drive Switcher at root)"),
                            ("Space / Insert / Shift+Click", "Mark item & calculate folder size"),
                            ("F2 / Shift+F6", "Rename item"),
                            ("F3", "Built-in Viewer (Text/Hex, Search, Copy, E to Edit)"),
                            ("F4 / Shift+F4", "Built-in Notepad Editor / New File & Edit"),
                            ("F5 / F6", "Copy / Move to opposite panel"),
                            ("F7 / F8 / Delete", "Create directory / Delete item(s)"),
                            ("Alt+F5 / Alt+F9", "Pack (.zip/.7z) / Unpack (.zip/.7z/.rar)"),
                            ("Alt+F1 / Alt+F2", "Switch drive / mount (Left / Right)"),
                            ("Ctrl+H / Ctrl+R / Ctrl+U", "Toggle hidden / Refresh / Swap panels"),
                            ("Right-click", "Context menu on any item"),
                            ("F10", "Quit"),
                        ];
                        egui::Grid::new("help_grid").striped(true).show(ui, |ui| {
                            for (k, desc) in shortcuts {
                                ui.label(RichText::new(k).monospace().strong().color(palette.fg_header));
                                ui.label(desc);
                                ui.end_row();
                            }
                        });
                        ui.add_space(8.0);
                        if ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Q))
                            || ui.button("Close (Esc / Enter)").clicked()
                        {
                            keep_open = false;
                        }
                    });
            }
        }

        if keep_open {
            self.modal = Some(modal);
        }
    }
    fn render_progress_window(&mut self, ctx: &egui::Context, palette: &Palette) {
        let Some(task) = &self.active_task else {
            return;
        };

        ctx.request_repaint_after(Duration::from_millis(33));

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            task.cancel();
        }

        let snap = task.snapshot();
        let mut cancel_clicked = false;

        egui::Window::new(&snap.title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([440.0, 120.0])
            .show(ctx, |ui| {
                let item_label = if snap.current_item.is_empty() {
                    "Preparing...".to_string()
                } else {
                    snap.current_item.clone()
                };
                ui.label(
                    RichText::new(item_label)
                        .monospace()
                        .color(palette.fg_text),
                );
                ui.add_space(6.0);

                if let Some(frac) = snap.fraction() {
                    ui.add(
                        ProgressBar::new(frac)
                            .show_percentage()
                            .animate(true)
                            .desired_width(420.0),
                    );
                } else {
                    // Animated indeterminate progress bar when total size is unknown
                    let t = (snap.started_at.elapsed().as_secs_f32() * 0.7) % 1.0;
                    ui.add(
                        ProgressBar::new(t)
                            .text("Working...")
                            .animate(true)
                            .desired_width(420.0),
                    );
                }

                ui.add_space(6.0);

                let mut parts = Vec::new();
                if snap.bytes_total > 0 {
                    parts.push(format!(
                        "{} / {}",
                        format_size(snap.bytes_done),
                        format_size(snap.bytes_total)
                    ));
                } else if snap.bytes_done > 0 {
                    parts.push(format_size(snap.bytes_done));
                }
                if snap.items_total > 0 {
                    parts.push(format!("{} / {} items", snap.items_done, snap.items_total));
                }
                let speed = snap.bytes_per_sec();
                if speed > 0 {
                    parts.push(format!("{}/s", format_size(speed)));
                }
                ui.label(
                    RichText::new(parts.join("   |   "))
                        .color(palette.fg_dim)
                        .small(),
                );

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let btn_label = if snap.cancelling {
                        "Cancelling..."
                    } else {
                        "Cancel (Esc)"
                    };
                    if ui
                        .add_enabled(
                            !snap.cancelling,
                            egui::Button::new(RichText::new(btn_label).color(palette.error)),
                        )
                        .clicked()
                    {
                        cancel_clicked = true;
                    }
                });
            });

        if cancel_clicked {
            task.cancel();
        }
    }
}

impl eframe::App for GuiApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let palette = self.theme.palette();

        // Poll background operation completion on every frame
        self.poll_task();

        // Handle global shortcuts for dual-pane mode
        self.handle_shortcuts(ui.ctx());

        // Full-window Viewer overlay
        if let Some(mut viewer) = self.viewer.take() {
            egui::CentralPanel::default()
                .frame(Frame::new().fill(palette.panel_bg).inner_margin(Margin::same(8)))
                .show(ui, |ui| match viewer.show(ui, &palette) {
                    ViewerOutcome::Open => self.viewer = Some(viewer),
                    ViewerOutcome::Closed => {}
                    ViewerOutcome::SwitchToEditor(path) => self.open_editor_for_path(&path),
                });
            return;
        }

        // Full-window Notepad Editor overlay
        if let Some(mut editor) = self.editor.take() {
            egui::CentralPanel::default()
                .frame(Frame::new().fill(palette.panel_bg).inner_margin(Margin::same(8)))
                .show(ui, |ui| match editor.show(ui, &palette) {
                    EditorOutcome::Open => self.editor = Some(editor),
                    EditorOutcome::Closed { saved_path } => {
                        let focus = saved_path
                            .as_deref()
                            .filter(|p| p.exists())
                            .or_else(|| editor.path.exists().then_some(editor.path.as_path()));
                        self.refresh_both(focus);
                        if let Some(p) = saved_path {
                            let name = p
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| p.display().to_string());
                            self.set_status(format!("Saved '{name}'"), StatusKind::Success);
                        }
                    }
                });
            return;
        }

        // Top toolbar
        egui::Panel::top("top_toolbar")
            .frame(Frame::new().fill(palette.window_bg).inner_margin(Margin::symmetric(8, 5)))
            .show(ui, |ui| {
                self.render_top_toolbar(ui, &palette);
            });

        // Bottom status + F-key bar
        egui::Panel::bottom("bottom_bar")
            .frame(Frame::new().fill(palette.window_bg).inner_margin(Margin::symmetric(8, 5)))
            .show(ui, |ui| {
                self.render_bottom_bar(ui, &palette);
            });

        // Main dual-pane area (50% Left | 50% Right)
        self.text_box_focused = false;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(palette.window_bg).inner_margin(Margin::symmetric(6, 4)))
            .show(ui, |ui| {
                ui.columns(2, |cols| {
                    self.render_panel(&mut cols[0], PanelSide::Left, &palette);
                    self.render_panel(&mut cols[1], PanelSide::Right, &palette);
                });
            });

        // Active progress window or modal dialog (if any)
        if self.active_task.is_some() {
            self.render_progress_window(ui.ctx(), &palette);
        } else {
            self.render_modal(ui.ctx(), &palette);
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ContextAction {
    View,
    Edit,
    Copy,
    Move,
    Rename,
    Pack,
    Unpack,
    Delete,
}

fn sort_header(
    label: &str,
    field: SortField,
    active_field: SortField,
    dir: SortDirection,
) -> String {
    if field == active_field {
        let arrow = match dir {
            SortDirection::Ascending => "↑",
            SortDirection::Descending => "↓",
        };
        format!("{label} {arrow}")
    } else {
        label.to_string()
    }
}

fn short_drive_label(loc: &DriveLocation) -> String {
    if let Some(ch) = loc.shortcut {
        if ch.is_ascii_alphabetic() {
            return format!("{}:", ch.to_ascii_uppercase());
        }
        return ch.to_string();
    }
    loc.path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| loc.path.display().to_string())
}

fn take_confirm_keys(ctx: &egui::Context) -> (bool, bool) {
    // Prevent egui focus cycling from activating the wrong button on Enter.
    ctx.memory_mut(|m| {
        m.move_focus(egui::FocusDirection::None);
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });

    ctx.input_mut(|i| {
        let no_cmd = !i.modifiers.command && !i.modifiers.alt && !i.modifiers.ctrl;
        let esc = i.consume_key(i.modifiers, Key::Escape);
        let n = no_cmd && i.consume_key(i.modifiers, Key::N);
        let enter = no_cmd && i.consume_key(i.modifiers, Key::Enter);
        let y = no_cmd && i.consume_key(i.modifiers, Key::Y);
        if esc || n {
            (false, true)
        } else {
            (enter || y, false)
        }
    })
}

fn replace_archive_ext(raw: &str, fmt: PackFormat) -> String {
    let lower = raw.to_lowercase();
    let base = if lower.ends_with(".zip") {
        &raw[..raw.len() - 4]
    } else if lower.ends_with(".7z") {
        &raw[..raw.len() - 3]
    } else {
        raw
    };
    format!("{base}.{}", fmt.extension())
}
