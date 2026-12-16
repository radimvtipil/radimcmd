use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::entry::{FileEntry, format_size};
use crate::ops::{FsError, compute_dir_size};

/// Which side of the dual-pane layout is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelSide {
    Left,
    Right,
}

impl PanelSide {
    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// Column used to sort entries within a panel (directories always come first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    Name,
    Size,
    Modified,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// State of a single file manager panel.
#[derive(Debug, Clone)]
pub struct PanelState {
    pub current_dir: PathBuf,
    pub entries: Vec<FileEntry>,
    pub cursor: usize,
    pub marked: BTreeSet<PathBuf>,
    /// Cached recursive byte sizes for directories calculated on demand (e.g. via Space).
    pub dir_sizes: BTreeMap<PathBuf, u64>,
    pub show_hidden: bool,
    pub sort_field: SortField,
    pub sort_direction: SortDirection,
    pub filter: String,
}

impl PanelState {
    pub fn new(start_dir: PathBuf) -> Result<Self, FsError> {
        let dir = fs::canonicalize(&start_dir).unwrap_or(start_dir);
        let mut panel = Self {
            current_dir: dir,
            entries: Vec::new(),
            cursor: 0,
            marked: BTreeSet::new(),
            dir_sizes: BTreeMap::new(),
            show_hidden: true,
            sort_field: SortField::Name,
            sort_direction: SortDirection::Ascending,
            filter: String::new(),
        };
        panel.refresh(None)?;
        Ok(panel)
    }

    /// Reload entries from disk, optionally focusing `focus_path` (or keeping the
    /// previously focused item selected).
    pub fn refresh(&mut self, focus_path: Option<&Path>) -> Result<(), FsError> {
        let previous_focus = focus_path
            .map(Path::to_path_buf)
            .or_else(|| self.current_entry().map(|e| e.path.clone()));

        let read_dir = fs::read_dir(&self.current_dir).map_err(|source| FsError::Io {
            action: "open directory",
            path: self.current_dir.clone(),
            source,
        })?;

        let filter_lower = self.filter.trim().to_lowercase();
        let mut items = Vec::new();
        for dir_entry in read_dir.flatten() {
            if let Ok(entry) = FileEntry::from_dir_entry(&dir_entry)
                && (self.show_hidden || !entry.is_hidden)
                && (filter_lower.is_empty() || entry.name.to_lowercase().contains(&filter_lower))
            {
                items.push(entry);
            }
        }

        let sort_field = self.sort_field;
        let sort_dir = self.sort_direction;
        let dir_sizes = &self.dir_sizes;
        items.sort_by(|a, b| compare_entries(a, b, sort_field, sort_dir, dir_sizes));

        let mut entries = Vec::with_capacity(items.len() + 1);
        if let Some(parent) = self.current_dir.parent() {
            entries.push(FileEntry::parent(parent.to_path_buf()));
        }
        entries.extend(items);

        // Drop any marked paths or cached dir sizes that no longer exist in this listing.
        let valid_paths: BTreeSet<&PathBuf> = entries
            .iter()
            .filter(|e| !e.is_parent())
            .map(|e| &e.path)
            .collect();
        self.marked.retain(|p| valid_paths.contains(p));
        self.dir_sizes.retain(|p, _| valid_paths.contains(p));

        self.entries = entries;

        if let Some(target) = previous_focus
            && let Some(idx) = self.entries.iter().position(|e| e.path == target)
        {
            self.cursor = idx;
        } else if self.entries.is_empty() {
            self.cursor = 0;
        } else {
            self.cursor = self.cursor.min(self.entries.len() - 1);
        }

        Ok(())
    }

    pub fn current_entry(&self) -> Option<&FileEntry> {
        self.entries.get(self.cursor)
    }

    pub fn move_cursor(&mut self, delta: isize) {
        if self.entries.is_empty() {
            self.cursor = 0;
            return;
        }
        let max_idx = self.entries.len() - 1;
        let next = (self.cursor as isize + delta).clamp(0, max_idx as isize) as usize;
        self.cursor = next;
    }

    pub fn cursor_home(&mut self) {
        self.cursor = 0;
    }

    pub fn cursor_end(&mut self) {
        if !self.entries.is_empty() {
            self.cursor = self.entries.len() - 1;
        }
    }

    /// Navigate into `path`. Clears selection marks for the old directory.
    pub fn navigate_to(&mut self, path: PathBuf, focus_path: Option<&Path>) -> Result<(), FsError> {
        let target = fs::canonicalize(&path).unwrap_or(path);
        let prev_dir = self.current_dir.clone();
        self.current_dir = target;
        self.marked.clear();
        self.dir_sizes.clear();
        self.filter.clear();
        self.cursor = 0;
        if let Err(err) = self.refresh(focus_path) {
            self.current_dir = prev_dir;
            let _ = self.refresh(None);
            return Err(err);
        }
        Ok(())
    }

    /// Open the currently highlighted directory (or go up if `..` is highlighted).
    /// Returns `Ok(true)` if navigation occurred, `Ok(false)` if the current item is a file.
    pub fn enter_selected(&mut self) -> Result<bool, FsError> {
        let Some(entry) = self.current_entry().cloned() else {
            return Ok(false);
        };
        if entry.is_parent() {
            return self.go_parent();
        }
        if entry.is_dir() {
            self.navigate_to(entry.path, None)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Navigate to the parent directory and position the cursor on the directory we just left.
    pub fn go_parent(&mut self) -> Result<bool, FsError> {
        let Some(parent) = self.current_dir.parent().map(Path::to_path_buf) else {
            return Ok(false);
        };
        let previous = self.current_dir.clone();
        self.navigate_to(parent, Some(&previous))?;
        Ok(true)
    }

    /// Toggle selection mark on the current entry (skipping `..`) and advance cursor by 1.
    ///
    /// When marking a directory, computes and caches its recursive size (Total Commander style).
    pub fn toggle_mark_and_advance(&mut self) {
        if let Some(entry) = self.current_entry().cloned()
            && !entry.is_parent()
        {
            let is_real_dir = entry.is_dir() && !entry.is_symlink();
            let path = entry.path;
            if !self.marked.remove(&path) {
                if is_real_dir {
                    let size = compute_dir_size(&path);
                    self.dir_sizes.insert(path.clone(), size);
                }
                self.marked.insert(path);
            }
        }
        self.move_cursor(1);
    }

    /// Size string for `entry`, showing the calculated recursive size for folders when available.
    pub fn entry_display_size(&self, entry: &FileEntry) -> String {
        if !entry.is_parent()
            && entry.is_dir()
            && let Some(&bytes) = self.dir_sizes.get(&entry.path)
        {
            return format_size(bytes);
        }
        entry.display_size()
    }

    pub fn clear_marks(&mut self) {
        self.marked.clear();
    }

    pub fn is_marked(&self, path: &Path) -> bool {
        self.marked.contains(path)
    }

    /// Returns the paths to act on for Copy / Move / Delete:
    /// all marked entries if any are marked, otherwise the highlighted entry (excluding `..`).
    pub fn action_targets(&self) -> Vec<PathBuf> {
        if !self.marked.is_empty() {
            // Preserve panel display order for predictable feedback.
            return self
                .entries
                .iter()
                .filter(|e| !e.is_parent() && self.marked.contains(&e.path))
                .map(|e| e.path.clone())
                .collect();
        }
        self.current_entry()
            .filter(|e| !e.is_parent())
            .map(|e| vec![e.path.clone()])
            .unwrap_or_default()
    }

    pub fn toggle_hidden(&mut self) -> Result<(), FsError> {
        self.show_hidden = !self.show_hidden;
        self.refresh(None)
    }

    pub fn set_filter(&mut self, query: impl Into<String>) -> Result<(), FsError> {
        self.filter = query.into();
        self.refresh(None)
    }

    pub fn clear_filter(&mut self) -> Result<(), FsError> {
        if self.filter.is_empty() {
            return Ok(());
        }
        self.filter.clear();
        self.refresh(None)
    }

    pub fn cycle_sort(&mut self) -> Result<(), FsError> {
        let (next_field, next_dir) = match (self.sort_field, self.sort_direction) {
            (SortField::Name, SortDirection::Ascending) => {
                (SortField::Name, SortDirection::Descending)
            }
            (SortField::Name, SortDirection::Descending) => {
                (SortField::Size, SortDirection::Descending)
            }
            (SortField::Size, _) => (SortField::Modified, SortDirection::Descending),
            (SortField::Modified, _) => (SortField::Name, SortDirection::Ascending),
        };
        self.sort_field = next_field;
        self.sort_direction = next_dir;
        self.refresh(None)
    }

    pub fn sort_label(&self) -> &'static str {
        match (self.sort_field, self.sort_direction) {
            (SortField::Name, SortDirection::Ascending) => "Name ↑",
            (SortField::Name, SortDirection::Descending) => "Name ↓",
            (SortField::Size, SortDirection::Descending) => "Size ↓",
            (SortField::Size, SortDirection::Ascending) => "Size ↑",
            (SortField::Modified, SortDirection::Descending) => "Date ↓",
            (SortField::Modified, SortDirection::Ascending) => "Date ↑",
        }
    }

    /// Count of real items (excluding `..`) and total file size in bytes (including calculated folders).
    pub fn stats(&self) -> (usize, u64) {
        let mut count = 0usize;
        let mut bytes = 0u64;
        for entry in &self.entries {
            if !entry.is_parent() {
                count += 1;
                if entry.is_dir() {
                    if let Some(&dir_bytes) = self.dir_sizes.get(&entry.path) {
                        bytes = bytes.saturating_add(dir_bytes);
                    }
                } else {
                    bytes = bytes.saturating_add(entry.size);
                }
            }
        }
        (count, bytes)
    }

    /// Count of marked items and total size of marked files and calculated folders.
    pub fn marked_stats(&self) -> (usize, u64) {
        let mut count = 0usize;
        let mut bytes = 0u64;
        for entry in &self.entries {
            if self.marked.contains(&entry.path) {
                count += 1;
                if entry.is_dir() {
                    if let Some(&dir_bytes) = self.dir_sizes.get(&entry.path) {
                        bytes = bytes.saturating_add(dir_bytes);
                    }
                } else {
                    bytes = bytes.saturating_add(entry.size);
                }
            }
        }
        (count, bytes)
    }
}

/// Complete dual-panel state shared by both TUI and future GUI frontends.
#[derive(Debug, Clone)]
pub struct CommanderState {
    pub left: PanelState,
    pub right: PanelState,
    pub active: PanelSide,
}

impl CommanderState {
    pub fn new(left_dir: PathBuf, right_dir: PathBuf) -> Result<Self, FsError> {
        Ok(Self {
            left: PanelState::new(left_dir)?,
            right: PanelState::new(right_dir)?,
            active: PanelSide::Left,
        })
    }

    pub fn active_panel(&self) -> &PanelState {
        match self.active {
            PanelSide::Left => &self.left,
            PanelSide::Right => &self.right,
        }
    }

    pub fn active_panel_mut(&mut self) -> &mut PanelState {
        match self.active {
            PanelSide::Left => &mut self.left,
            PanelSide::Right => &mut self.right,
        }
    }

    pub fn inactive_panel(&self) -> &PanelState {
        match self.active {
            PanelSide::Left => &self.right,
            PanelSide::Right => &self.left,
        }
    }

    pub fn inactive_panel_mut(&mut self) -> &mut PanelState {
        match self.active {
            PanelSide::Left => &mut self.right,
            PanelSide::Right => &mut self.left,
        }
    }

    pub fn switch_panel(&mut self) {
        self.active = self.active.opposite();
    }

    pub fn swap_panels(&mut self) {
        std::mem::swap(&mut self.left, &mut self.right);
    }

    pub fn sync_inactive_to_active(&mut self) -> Result<(), FsError> {
        let dir = self.active_panel().current_dir.clone();
        self.inactive_panel_mut().navigate_to(dir, None)
    }

    pub fn refresh_both(&mut self, active_focus: Option<&Path>) -> Result<(), FsError> {
        self.active_panel_mut().refresh(active_focus)?;
        self.inactive_panel_mut().refresh(None)?;
        Ok(())
    }
}

fn compare_entries(
    a: &FileEntry,
    b: &FileEntry,
    field: SortField,
    dir: SortDirection,
    dir_sizes: &BTreeMap<PathBuf, u64>,
) -> Ordering {
    // Directories always come before files, like Norton Commander & Total Commander.
    match (a.is_dir(), b.is_dir()) {
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }

    let primary = match field {
        SortField::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        SortField::Size => {
            let size_a = if a.is_dir() {
                dir_sizes.get(&a.path).copied().unwrap_or(0)
            } else {
                a.size
            };
            let size_b = if b.is_dir() {
                dir_sizes.get(&b.path).copied().unwrap_or(0)
            } else {
                b.size
            };
            size_a.cmp(&size_b)
        }
        SortField::Modified => a.modified.cmp(&b.modified),
    };

    let ordered = match dir {
        SortDirection::Ascending => primary,
        SortDirection::Descending => primary.reverse(),
    };

    ordered.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    static PANEL_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempWorkspace(PathBuf);

    impl TempWorkspace {
        fn new() -> Self {
            let id = PANEL_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "radimcmd_panel_{}_{}",
                std::process::id(),
                id
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sorts_dirs_first_and_navigates_with_parent_focus() {
        let ws = TempWorkspace::new();
        fs::create_dir_all(ws.0.join("b_dir/sub")).unwrap();
        fs::create_dir_all(ws.0.join("a_dir")).unwrap();
        fs::write(ws.0.join("z_file.txt"), b"123").unwrap();
        fs::write(ws.0.join(".hidden"), b"secret").unwrap();

        let mut panel = PanelState::new(ws.0.clone()).unwrap();
        let names: Vec<&str> = panel.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "a_dir", "b_dir", ".hidden", "z_file.txt"]);

        // Enter b_dir and go back up — cursor should land on b_dir
        panel.cursor = 2;
        assert!(panel.enter_selected().unwrap());
        assert_eq!(
            panel.current_dir.file_name().unwrap().to_string_lossy(),
            "b_dir"
        );

        assert!(panel.go_parent().unwrap());
        assert_eq!(panel.current_entry().unwrap().name, "b_dir");

        // Toggle hidden files off
        panel.toggle_hidden().unwrap();
        assert!(!panel.entries.iter().any(|e| e.name == ".hidden"));
    }

    #[test]
    fn marking_and_action_targets() {
        let ws = TempWorkspace::new();
        fs::write(ws.0.join("one.txt"), b"a").unwrap();
        fs::write(ws.0.join("two.txt"), b"bb").unwrap();

        let mut panel = PanelState::new(ws.0.clone()).unwrap();
        // Cursor starts on "..", so action_targets is empty
        assert!(panel.action_targets().is_empty());

        // Move to one.txt and mark it
        panel.move_cursor(1);
        panel.toggle_mark_and_advance();
        assert_eq!(panel.marked_stats(), (1, 1));
        assert_eq!(panel.current_entry().unwrap().name, "two.txt");

        // Action targets return marked item even though cursor is on two.txt
        let targets = panel.action_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].file_name().unwrap(), "one.txt");

        // Filter narrows entries while keeping ".."
        panel.set_filter("TWO").unwrap();
        let names: Vec<&str> = panel.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "two.txt"]);

        panel.clear_filter().unwrap();
        assert_eq!(panel.entries.len(), 3);
    }

    #[test]
    fn marking_folder_calculates_and_displays_recursive_size() {
        let ws = TempWorkspace::new();
        fs::create_dir_all(ws.0.join("folder/sub")).unwrap();
        fs::write(ws.0.join("folder/a.bin"), vec![0u8; 600]).unwrap();
        fs::write(ws.0.join("folder/sub/b.bin"), vec![0u8; 424]).unwrap();

        let mut panel = PanelState::new(ws.0.clone()).unwrap();
        // Move from ".." onto "folder"
        panel.move_cursor(1);
        assert_eq!(panel.entry_display_size(&panel.entries[1]), "<DIR>");

        panel.toggle_mark_and_advance();
        assert_eq!(panel.entry_display_size(&panel.entries[1]), "1.00 K");
        assert_eq!(panel.marked_stats(), (1, 1024));
    }
}
