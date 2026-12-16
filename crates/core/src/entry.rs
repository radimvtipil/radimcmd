use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use chrono::{DateTime, Local};

/// Classification of an entry displayed in a file panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    ParentDir,
    Directory,
    File,
    Symlink { points_to_dir: bool },
}

/// Metadata for a single row in a directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub is_hidden: bool,
}

impl FileEntry {
    pub fn parent(path: PathBuf) -> Self {
        Self {
            name: "..".to_string(),
            path,
            kind: EntryKind::ParentDir,
            size: 0,
            modified: None,
            is_hidden: false,
        }
    }

    pub fn from_dir_entry(entry: &fs::DirEntry) -> std::io::Result<Self> {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let sym_meta = fs::symlink_metadata(&path)?;
        let file_type = sym_meta.file_type();

        let (kind, size, modified) = if file_type.is_symlink() {
            let target_meta = fs::metadata(&path).ok();
            let points_to_dir = target_meta.as_ref().is_some_and(fs::Metadata::is_dir);
            let size = target_meta.as_ref().map_or(0, fs::Metadata::len);
            let modified = target_meta
                .and_then(|m| m.modified().ok())
                .or_else(|| sym_meta.modified().ok());
            (EntryKind::Symlink { points_to_dir }, size, modified)
        } else if file_type.is_dir() {
            (EntryKind::Directory, 0, sym_meta.modified().ok())
        } else {
            (EntryKind::File, sym_meta.len(), sym_meta.modified().ok())
        };

        let is_hidden = is_hidden_entry(&name, &sym_meta);

        Ok(Self {
            name,
            path,
            kind,
            size,
            modified,
            is_hidden,
        })
    }

    pub fn is_parent(&self) -> bool {
        self.kind == EntryKind::ParentDir
    }

    pub fn is_dir(&self) -> bool {
        matches!(
            self.kind,
            EntryKind::ParentDir | EntryKind::Directory | EntryKind::Symlink { points_to_dir: true }
        )
    }

    pub fn is_symlink(&self) -> bool {
        matches!(self.kind, EntryKind::Symlink { .. })
    }

    pub fn display_size(&self) -> String {
        match self.kind {
            EntryKind::ParentDir => "UP--DIR".to_string(),
            EntryKind::Directory => "<DIR>".to_string(),
            EntryKind::Symlink {
                points_to_dir: true,
            } => "<LNK-D>".to_string(),
            EntryKind::Symlink {
                points_to_dir: false,
            } => format_size(self.size),
            EntryKind::File => format_size(self.size),
        }
    }

    pub fn display_modified(&self) -> String {
        match self.modified {
            Some(time) => {
                let dt: DateTime<Local> = time.into();
                dt.format("%Y-%m-%d %H:%M").to_string()
            }
            None => String::new(),
        }
    }
}

/// Format a byte count into a compact human-readable string.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }

    let mut value = bytes as f64;
    let mut unit_idx = 0;
    while value >= 1024.0 && unit_idx < UNITS.len() - 1 {
        value /= 1024.0;
        unit_idx += 1;
    }

    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit_idx])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit_idx])
    } else {
        format!("{value:.2} {}", UNITS[unit_idx])
    }
}

#[cfg(windows)]
fn is_hidden_entry(name: &str, metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    (metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0 || name.starts_with('.')
}

#[cfg(not(windows))]
fn is_hidden_entry(name: &str, _metadata: &fs::Metadata) -> bool {
    name.starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes_compactly() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1.00 K");
        assert_eq!(format_size(1536), "1.50 K");
        assert_eq!(format_size(12 * 1024), "12.0 K");
        assert_eq!(format_size(256 * 1024), "256 K");
        assert_eq!(format_size(5 * 1024 * 1024), "5.00 M");
    }
}
