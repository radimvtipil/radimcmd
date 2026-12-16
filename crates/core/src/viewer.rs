use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::ops::FsError;

/// Maximum bytes loaded into memory for the built-in viewer (2 MiB).
pub const DEFAULT_VIEWER_MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Text,
    Hex,
}

/// Loaded file snapshot shared by TUI and GUI built-in viewers.
#[derive(Debug, Clone)]
pub struct FilePreview {
    pub path: PathBuf,
    pub total_size: u64,
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub is_binary: bool,
    pub text_lines: Vec<String>,
}

impl FilePreview {
    pub fn load(path: &Path, max_bytes: usize) -> Result<Self, FsError> {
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

        let total_size = meta.len();
        let file = File::open(path).map_err(|source| FsError::Io {
            action: "open file",
            path: path.to_path_buf(),
            source,
        })?;

        let to_read = (total_size as usize).min(max_bytes);
        let mut bytes = Vec::with_capacity(to_read);
        file.take(max_bytes as u64)
            .read_to_end(&mut bytes)
            .map_err(|source| FsError::Io {
                action: "read file",
                path: path.to_path_buf(),
                source,
            })?;

        let truncated = total_size > bytes.len() as u64;
        let is_binary = detect_binary(&bytes);
        let text_lines = decode_text_lines(&bytes);

        Ok(Self {
            path: path.to_path_buf(),
            total_size,
            bytes,
            truncated,
            is_binary,
            text_lines,
        })
    }

    pub fn default_mode(&self) -> ViewMode {
        if self.is_binary {
            ViewMode::Hex
        } else {
            ViewMode::Text
        }
    }

    pub fn hex_line_count(&self) -> usize {
        if self.bytes.is_empty() {
            1
        } else {
            self.bytes.len().div_ceil(16)
        }
    }

    pub fn line_count(&self, mode: ViewMode) -> usize {
        match mode {
            ViewMode::Text => self.text_lines.len().max(1),
            ViewMode::Hex => self.hex_line_count(),
        }
    }

    /// Format a single 16-byte row for Hex view (`OFFSET  HEX BYTES  |ASCII|`).
    pub fn format_hex_line(&self, row_idx: usize) -> String {
        let offset = row_idx * 16;
        if offset >= self.bytes.len() {
            return if row_idx == 0 {
                "00000000  (empty file)".to_string()
            } else {
                String::new()
            };
        }

        let end = (offset + 16).min(self.bytes.len());
        let slice = &self.bytes[offset..end];

        let mut hex_part = String::with_capacity(49);
        let mut ascii_part = String::with_capacity(16);

        for i in 0..16 {
            if i == 8 {
                hex_part.push(' ');
            }
            if let Some(&b) = slice.get(i) {
                hex_part.push_str(&format!("{b:02x} "));
                let ch = if b.is_ascii_graphic() || b == b' ' {
                    b as char
                } else {
                    '.'
                };
                ascii_part.push(ch);
            } else {
                hex_part.push_str("   ");
                ascii_part.push(' ');
            }
        }

        format!("{offset:08x}  {hex_part} |{ascii_part}|")
    }

    /// Find all 0-based line indices matching `query` (case-insensitive) in the given mode.
    pub fn find_matches(&self, query: &str, mode: ViewMode) -> Vec<usize> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }

        match mode {
            ViewMode::Text => self
                .text_lines
                .iter()
                .enumerate()
                .filter_map(|(idx, line)| {
                    if line.to_lowercase().contains(&needle) {
                        Some(idx)
                    } else {
                        None
                    }
                })
                .collect(),
            ViewMode::Hex => (0..self.hex_line_count())
                .filter(|&row| self.format_hex_line(row).to_lowercase().contains(&needle))
                .collect(),
        }
    }
}

fn detect_binary(bytes: &[u8]) -> bool {
    let sample_len = bytes.len().min(8192);
    if sample_len == 0 {
        return false;
    }
    let sample = &bytes[..sample_len];
    if sample.contains(&0) {
        return true;
    }
    let control_count = sample
        .iter()
        .filter(|&&b| b < 0x09 || (b > 0x0d && b < 0x20) || b == 0x7f)
        .count();
    control_count * 10 > sample_len
}

fn decode_text_lines(bytes: &[u8]) -> Vec<String> {
    if bytes.is_empty() {
        return vec![String::new()];
    }
    let lossy = String::from_utf8_lossy(bytes);
    lossy
        .lines()
        .map(|line| line.replace('\t', "    "))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static VIEW_COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn loads_text_file_and_finds_matches() {
        let id = VIEW_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("radimcmd_view_txt_{}_{id}.txt", std::process::id()));
        fs::write(&path, "First line\nHello World\nthird line\nhello again\n").unwrap();

        let preview = FilePreview::load(&path, DEFAULT_VIEWER_MAX_BYTES).unwrap();
        assert!(!preview.is_binary);
        assert!(!preview.truncated);
        assert_eq!(preview.default_mode(), ViewMode::Text);
        assert_eq!(preview.text_lines.len(), 4);
        assert_eq!(preview.find_matches("hello", ViewMode::Text), vec![1, 3]);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn detects_binary_and_formats_hex() {
        let id = VIEW_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("radimcmd_view_bin_{}_{id}.bin", std::process::id()));
        fs::write(&path, [0x7f, b'E', b'L', b'F', 0x00, 0x02, 0x01, 0x01]).unwrap();

        let preview = FilePreview::load(&path, DEFAULT_VIEWER_MAX_BYTES).unwrap();
        assert!(preview.is_binary);
        assert_eq!(preview.default_mode(), ViewMode::Hex);
        let row = preview.format_hex_line(0);
        assert!(row.starts_with("00000000  7f 45 4c 46 00 02 01 01"));
        assert!(row.contains("|.ELF...."));

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn truncates_files_larger_than_limit() {
        let id = VIEW_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("radimcmd_view_big_{}_{id}.txt", std::process::id()));
        fs::write(&path, vec![b'A'; 1024]).unwrap();

        let preview = FilePreview::load(&path, 128).unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.total_size, 1024);
        assert_eq!(preview.bytes.len(), 128);

        let _ = fs::remove_file(&path);
    }
}
