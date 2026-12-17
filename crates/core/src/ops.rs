use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::progress::ProgressReporter;

/// Structured error returned by filesystem operations.
#[derive(Debug)]
pub enum FsError {
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    InvalidName(String),
    AlreadyExists(PathBuf),
    SamePath(PathBuf),
    IntoSelf {
        src: PathBuf,
        dst: PathBuf,
    },
    DestinationNotDir(PathBuf),
    MissingParent(PathBuf),
    Cancelled,
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                action,
                path,
                source,
            } => write!(f, "Failed to {action} '{}': {source}", path.display()),
            Self::InvalidName(msg) => write!(f, "Invalid name: {msg}"),
            Self::AlreadyExists(path) => {
                write!(f, "Destination already exists: '{}'", path.display())
            }
            Self::SamePath(path) => {
                write!(f, "Source and destination are the same: '{}'", path.display())
            }
            Self::IntoSelf { src, dst } => write!(
                f,
                "Cannot copy or move '{}' into its own subdirectory '{}'",
                src.display(),
                dst.display()
            ),
            Self::DestinationNotDir(path) => write!(
                f,
                "Destination '{}' must be an existing directory when transferring multiple items",
                path.display()
            ),
            Self::MissingParent(path) => write!(
                f,
                "Destination parent directory does not exist for '{}'",
                path.display()
            ),
            Self::Cancelled => write!(f, "Operation cancelled"),
        }
    }
}

impl std::error::Error for FsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Summary returned after copying or moving entries.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TransferSummary {
    pub items_processed: usize,
    pub bytes_copied: u64,
}

/// Resolve the user's home directory across Linux, macOS, and Windows.
pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    let env_home = std::env::var_os("USERPROFILE").or_else(|| {
        let drive = std::env::var_os("HOMEDRIVE")?;
        let path = std::env::var_os("HOMEPATH")?;
        let mut combined = drive;
        combined.push(path);
        Some(combined)
    });

    #[cfg(not(windows))]
    let env_home = std::env::var_os("HOME");

    env_home
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Create a new directory (or nested relative directories like `a/b`) inside `parent`.
///
/// Returns the path of the created top-level directory entry inside `parent` so the
/// caller can focus it in the active panel.
pub fn create_dir(parent: &Path, raw_name: &str) -> Result<PathBuf, FsError> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return Err(FsError::InvalidName("directory name cannot be empty".into()));
    }
    if trimmed.contains('\0') {
        return Err(FsError::InvalidName("name cannot contain NUL bytes".into()));
    }

    let rel = Path::new(trimmed);
    let mut first_component: Option<PathBuf> = None;
    let mut component_count = 0usize;

    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                if first_component.is_none() {
                    first_component = Some(parent.join(part));
                }
                component_count += 1;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FsError::InvalidName(
                    "directory name must be a relative path without '..'".into(),
                ));
            }
        }
    }

    let Some(focus_target) = first_component else {
        return Err(FsError::InvalidName("directory name cannot be empty".into()));
    };

    let full_target = parent.join(rel);
    if path_exists_including_symlink(&full_target) {
        return Err(FsError::AlreadyExists(full_target));
    }

    if component_count > 1 {
        fs::create_dir_all(&full_target).map_err(|source| FsError::Io {
            action: "create directory",
            path: full_target,
            source,
        })?;
    } else {
        fs::create_dir(&full_target).map_err(|source| FsError::Io {
            action: "create directory",
            path: full_target,
            source,
        })?;
    }

    Ok(focus_target)
}

/// Validate and resolve a new file path inside `parent` for "Create & Edit" (`Shift+F4`).
///
/// Does not overwrite existing files; if the file already exists, returns its path so the
/// editor opens it directly (matching Total Commander / Midnight Commander behavior).
pub fn resolve_new_file_path(parent: &Path, raw_name: &str) -> Result<PathBuf, FsError> {
    let name = raw_name.trim();
    validate_single_name(name)?;
    let target = parent.join(name);
    if fs::metadata(&target).is_ok_and(|m| m.is_dir()) {
        return Err(FsError::InvalidName(format!(
            "'{name}' is an existing directory"
        )));
    }
    Ok(target)
}

/// Rename a single file, directory, or symlink within its parent directory.
pub fn rename_entry(src: &Path, raw_new_name: &str, overwrite: bool) -> Result<PathBuf, FsError> {
    let new_name = raw_new_name.trim();
    validate_single_name(new_name)?;

    let parent = src
        .parent()
        .ok_or_else(|| FsError::MissingParent(src.to_path_buf()))?;
    let dst = parent.join(new_name);

    if dst == src {
        return Ok(dst);
    }

    if path_exists_including_symlink(&dst) {
        if !overwrite {
            return Err(FsError::AlreadyExists(dst));
        }
        remove_path(&dst)?;
    }

    fs::rename(src, &dst).map_err(|source| FsError::Io {
        action: "rename",
        path: src.to_path_buf(),
        source,
    })?;

    Ok(dst)
}

/// Compute `(source, destination)` pairs for a copy or move operation.
pub fn resolve_transfer_targets(
    sources: &[PathBuf],
    dest_input: &Path,
) -> Result<Vec<(PathBuf, PathBuf)>, FsError> {
    if sources.is_empty() {
        return Ok(Vec::new());
    }

    let dest_is_dir = fs::metadata(dest_input).is_ok_and(|m| m.is_dir());

    if dest_is_dir {
        let mut pairs = Vec::with_capacity(sources.len());
        for src in sources {
            let file_name = src.file_name().ok_or_else(|| {
                FsError::InvalidName(format!("cannot determine name for '{}'", src.display()))
            })?;
            pairs.push((src.clone(), dest_input.join(file_name)));
        }
        Ok(pairs)
    } else if sources.len() == 1 {
        let parent = dest_input
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !parent.is_dir() {
            return Err(FsError::MissingParent(dest_input.to_path_buf()));
        }
        Ok(vec![(sources[0].clone(), dest_input.to_path_buf())])
    } else {
        Err(FsError::DestinationNotDir(dest_input.to_path_buf()))
    }
}

/// Return any destination paths that already exist and would be overwritten by a transfer.
pub fn find_transfer_conflicts(
    sources: &[PathBuf],
    dest_input: &Path,
) -> Result<Vec<PathBuf>, FsError> {
    let pairs = resolve_transfer_targets(sources, dest_input)?;
    let mut conflicts = Vec::new();
    for (src, dst) in pairs {
        validate_transfer_pair(&src, &dst)?;
        if path_exists_including_symlink(&dst) {
            conflicts.push(dst);
        }
    }
    Ok(conflicts)
}

/// Copy one or more files/directories to `dest_input`.
pub fn copy_entries(
    sources: &[PathBuf],
    dest_input: &Path,
    overwrite: bool,
) -> Result<TransferSummary, FsError> {
    copy_entries_with_progress(sources, dest_input, overwrite, &ProgressReporter::noop())
}

/// Copy one or more files/directories with live byte/item progress and cancellation support.
pub fn copy_entries_with_progress(
    sources: &[PathBuf],
    dest_input: &Path,
    overwrite: bool,
    progress: &ProgressReporter,
) -> Result<TransferSummary, FsError> {
    let pairs = resolve_transfer_targets(sources, dest_input)?;
    let (total_items, total_bytes) = scan_sources_totals(sources, progress)?;
    progress.set_totals(total_items, total_bytes);

    let mut summary = TransferSummary::default();

    for (src, dst) in pairs {
        if progress.is_cancelled() {
            return Err(FsError::Cancelled);
        }
        validate_transfer_pair(&src, &dst)?;
        if path_exists_including_symlink(&dst) && !overwrite {
            return Err(FsError::AlreadyExists(dst));
        }
        let copied = copy_path_recursive(&src, &dst, overwrite, progress)?;
        summary.items_processed += 1;
        summary.bytes_copied += copied;
    }

    Ok(summary)
}

/// Move one or more files/directories to `dest_input`.
///
/// Uses atomic `fs::rename` when on the same filesystem, falling back to a recursive
/// copy followed by deleting the source when moving across devices/filesystems.
pub fn move_entries(
    sources: &[PathBuf],
    dest_input: &Path,
    overwrite: bool,
) -> Result<TransferSummary, FsError> {
    move_entries_with_progress(sources, dest_input, overwrite, &ProgressReporter::noop())
}

/// Move one or more files/directories with live progress and cancellation support.
pub fn move_entries_with_progress(
    sources: &[PathBuf],
    dest_input: &Path,
    overwrite: bool,
    progress: &ProgressReporter,
) -> Result<TransferSummary, FsError> {
    let pairs = resolve_transfer_targets(sources, dest_input)?;
    let (total_items, total_bytes) = scan_sources_totals(sources, progress)?;
    progress.set_totals(total_items, total_bytes);

    let mut summary = TransferSummary::default();

    for (src, dst) in pairs {
        if progress.is_cancelled() {
            return Err(FsError::Cancelled);
        }
        validate_transfer_pair(&src, &dst)?;
        if path_exists_including_symlink(&dst) {
            if !overwrite {
                return Err(FsError::AlreadyExists(dst));
            }
            remove_path(&dst)?;
        }

        let name = display_file_name(&src);
        progress.set_current_item(name);

        match fs::rename(&src, &dst) {
            Ok(()) => {
                // Fast atomic rename — mark its items/bytes completed immediately.
                let (item_cnt, item_bytes) = count_single_source(&src_or_dst_meta(&dst));
                for _ in 0..item_cnt.max(1) {
                    progress.inc_items();
                }
                progress.add_bytes(item_bytes);
                summary.items_processed += 1;
            }
            Err(err) if is_cross_device_error(&err) => {
                let bytes = copy_path_recursive(&src, &dst, overwrite, progress)?;
                remove_path(&src)?;
                summary.items_processed += 1;
                summary.bytes_copied += bytes;
            }
            Err(source) => {
                return Err(FsError::Io {
                    action: "move",
                    path: src,
                    source,
                });
            }
        }
    }

    Ok(summary)
}

/// Permanently delete the provided files, symlinks, or directories.
///
/// Symlinks are unlinked directly without deleting their target contents.
pub fn delete_entries(targets: &[PathBuf]) -> Result<usize, FsError> {
    delete_entries_with_progress(targets, &ProgressReporter::noop())
}

/// Permanently delete files/directories with live item progress and cancellation support.
pub fn delete_entries_with_progress(
    targets: &[PathBuf],
    progress: &ProgressReporter,
) -> Result<usize, FsError> {
    progress.set_totals(targets.len(), 0);
    let mut deleted = 0usize;
    for target in targets {
        if progress.is_cancelled() {
            return Err(FsError::Cancelled);
        }
        progress.set_current_item(display_file_name(target));
        remove_path(target)?;
        progress.inc_items();
        deleted += 1;
    }
    Ok(deleted)
}

/// Recursively compute total file size (in bytes) inside `root` without following symlinks.
///
/// Unreadable subdirectories or files are skipped gracefully so permission-restricted
/// folders never fail the calculation.
pub fn compute_dir_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }

    total
}

fn validate_single_name(name: &str) -> Result<(), FsError> {
    if name.is_empty() {
        return Err(FsError::InvalidName("name cannot be empty".into()));
    }
    if name == "." || name == ".." {
        return Err(FsError::InvalidName(format!("'{name}' is reserved")));
    }
    if name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(FsError::InvalidName(
            "name cannot contain path separators".into(),
        ));
    }
    Ok(())
}

fn path_exists_including_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn validate_transfer_pair(src: &Path, dst: &Path) -> Result<(), FsError> {
    let canon_src = fs::canonicalize(src).ok();
    let canon_dst = fs::canonicalize(dst).ok();

    if let (Some(cs), Some(cd)) = (&canon_src, &canon_dst)
        && cs == cd
    {
        return Err(FsError::SamePath(src.to_path_buf()));
    }
    if src == dst {
        return Err(FsError::SamePath(src.to_path_buf()));
    }

    // Prevent copying/moving a directory into itself or any of its descendants.
    let src_is_real_dir = fs::symlink_metadata(src).is_ok_and(|m| m.file_type().is_dir());
    if src_is_real_dir && let Some(cs) = canon_src {
        if let Some(dst_parent) = dst.parent()
            && let Ok(canon_parent) = fs::canonicalize(dst_parent)
            && (canon_parent == cs || canon_parent.starts_with(&cs))
        {
            return Err(FsError::IntoSelf {
                src: src.to_path_buf(),
                dst: dst.to_path_buf(),
            });
        }
        if let Some(cd) = canon_dst
            && cd.starts_with(&cs)
        {
            return Err(FsError::IntoSelf {
                src: src.to_path_buf(),
                dst: dst.to_path_buf(),
            });
        }
    }

    Ok(())
}

fn copy_path_recursive(
    src: &Path,
    dst: &Path,
    overwrite: bool,
    progress: &ProgressReporter,
) -> Result<u64, FsError> {
    if progress.is_cancelled() {
        return Err(FsError::Cancelled);
    }

    let meta = fs::symlink_metadata(src).map_err(|source| FsError::Io {
        action: "read metadata for",
        path: src.to_path_buf(),
        source,
    })?;
    let ft = meta.file_type();

    if ft.is_symlink() {
        progress.set_current_item(display_file_name(src));
        if path_exists_including_symlink(dst) {
            if !overwrite {
                return Err(FsError::AlreadyExists(dst.to_path_buf()));
            }
            remove_path(dst)?;
        }
        copy_symlink(src, dst)?;
        progress.inc_items();
        return Ok(0);
    }

    if ft.is_dir() {
        if path_exists_including_symlink(dst) {
            let dst_meta = fs::symlink_metadata(dst).map_err(|source| FsError::Io {
                action: "read metadata for",
                path: dst.to_path_buf(),
                source,
            })?;
            if !dst_meta.file_type().is_dir() {
                if !overwrite {
                    return Err(FsError::AlreadyExists(dst.to_path_buf()));
                }
                remove_path(dst)?;
                fs::create_dir(dst).map_err(|source| FsError::Io {
                    action: "create directory",
                    path: dst.to_path_buf(),
                    source,
                })?;
            }
        } else {
            fs::create_dir(dst).map_err(|source| FsError::Io {
                action: "create directory",
                path: dst.to_path_buf(),
                source,
            })?;
        }

        let mut total_bytes = 0u64;
        let entries = fs::read_dir(src).map_err(|source| FsError::Io {
            action: "read directory",
            path: src.to_path_buf(),
            source,
        })?;
        for entry in entries {
            if progress.is_cancelled() {
                return Err(FsError::Cancelled);
            }
            let entry = entry.map_err(|source| FsError::Io {
                action: "iterate directory",
                path: src.to_path_buf(),
                source,
            })?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            total_bytes += copy_path_recursive(&child_src, &child_dst, overwrite, progress)?;
        }
        return Ok(total_bytes);
    }

    if path_exists_including_symlink(dst) {
        if !overwrite {
            return Err(FsError::AlreadyExists(dst.to_path_buf()));
        }
        let dst_meta = fs::symlink_metadata(dst).map_err(|source| FsError::Io {
            action: "read metadata for",
            path: dst.to_path_buf(),
            source,
        })?;
        if dst_meta.file_type().is_dir() || dst_meta.file_type().is_symlink() {
            remove_path(dst)?;
        }
    }

    progress.set_current_item(display_file_name(src));
    let copied = copy_file_chunked(src, dst, &meta, progress)?;
    progress.inc_items();
    Ok(copied)
}

fn copy_file_chunked(
    src: &Path,
    dst: &Path,
    src_meta: &fs::Metadata,
    progress: &ProgressReporter,
) -> Result<u64, FsError> {
    const CHUNK_SIZE: usize = 128 * 1024;
    let mut reader = File::open(src).map_err(|source| FsError::Io {
        action: "open",
        path: src.to_path_buf(),
        source,
    })?;
    let mut writer = File::create(dst).map_err(|source| FsError::Io {
        action: "create",
        path: dst.to_path_buf(),
        source,
    })?;

    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut copied = 0u64;

    loop {
        if progress.is_cancelled() {
            drop(writer);
            let _ = fs::remove_file(dst);
            return Err(FsError::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(|source| FsError::Io {
            action: "read",
            path: src.to_path_buf(),
            source,
        })?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n]).map_err(|source| FsError::Io {
            action: "write",
            path: dst.to_path_buf(),
            source,
        })?;
        copied += n as u64;
        progress.add_bytes(n as u64);
    }

    let _ = fs::set_permissions(dst, src_meta.permissions());
    Ok(copied)
}

fn scan_sources_totals(
    sources: &[PathBuf],
    progress: &ProgressReporter,
) -> Result<(usize, u64), FsError> {
    let mut total_items = 0usize;
    let mut total_bytes = 0u64;
    let mut stack: Vec<PathBuf> = sources.to_vec();

    while let Some(path) = stack.pop() {
        if progress.is_cancelled() {
            return Err(FsError::Cancelled);
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            total_items += 1;
        } else if ft.is_dir() {
            if let Ok(entries) = fs::read_dir(&path) {
                for entry in entries.flatten() {
                    stack.push(entry.path());
                }
            }
        } else if ft.is_file() {
            total_items += 1;
            total_bytes = total_bytes.saturating_add(meta.len());
        }
    }

    Ok((total_items, total_bytes))
}

fn src_or_dst_meta(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn count_single_source(path: &Path) -> (usize, u64) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (1, 0);
    };
    if meta.file_type().is_dir() {
        let mut items = 0usize;
        let mut bytes = 0u64;
        let mut stack = vec![path.to_path_buf()];
        while let Some(dir) = stack.pop() {
            if let Ok(entries) = fs::read_dir(&dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    if let Ok(m) = fs::symlink_metadata(&p) {
                        if m.file_type().is_dir() {
                            stack.push(p);
                        } else if m.file_type().is_file() {
                            items += 1;
                            bytes = bytes.saturating_add(m.len());
                        }
                    }
                }
            }
        }
        (items.max(1), bytes)
    } else {
        (1, meta.len())
    }
}

fn display_file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn copy_symlink(src: &Path, dst: &Path) -> Result<(), FsError> {
    let target = fs::read_link(src).map_err(|source| FsError::Io {
        action: "read symlink",
        path: src.to_path_buf(),
        source,
    })?;

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, dst).map_err(|source| FsError::Io {
            action: "create symlink",
            path: dst.to_path_buf(),
            source,
        })
    }

    #[cfg(windows)]
    {
        let is_dir_link = fs::metadata(src).is_ok_and(|m| m.is_dir());
        let res = if is_dir_link {
            std::os::windows::fs::symlink_dir(&target, dst)
        } else {
            std::os::windows::fs::symlink_file(&target, dst)
        };
        res.map_err(|source| FsError::Io {
            action: "create symlink",
            path: dst.to_path_buf(),
            source,
        })
    }
}

fn remove_path(path: &Path) -> Result<(), FsError> {
    let meta = fs::symlink_metadata(path).map_err(|source| FsError::Io {
        action: "read metadata for",
        path: path.to_path_buf(),
        source,
    })?;

    if meta.file_type().is_symlink() {
        #[cfg(windows)]
        {
            if fs::remove_file(path).is_err() {
                fs::remove_dir(path).map_err(|source| FsError::Io {
                    action: "remove symlink",
                    path: path.to_path_buf(),
                    source,
                })?;
            }
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            return fs::remove_file(path).map_err(|source| FsError::Io {
                action: "remove symlink",
                path: path.to_path_buf(),
                source,
            });
        }
    }

    if meta.file_type().is_dir() {
        fs::remove_dir_all(path).map_err(|source| FsError::Io {
            action: "delete directory",
            path: path.to_path_buf(),
            source,
        })
    } else {
        fs::remove_file(path).map_err(|source| FsError::Io {
            action: "delete file",
            path: path.to_path_buf(),
            source,
        })
    }
}

fn is_cross_device_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(18) {
        return true;
    }
    #[cfg(windows)]
    if err.raw_os_error() == Some(17) {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "radimcmd_test_{label}_{}_{}",
                std::process::id(),
                id
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn create_and_delete_directories() {
        let root = TestDir::new("mkdir");
        let created = create_dir(root.path(), "alpha/beta").unwrap();
        assert_eq!(created, root.path().join("alpha"));
        assert!(root.path().join("alpha/beta").is_dir());

        // Duplicate should fail
        assert!(matches!(
            create_dir(root.path(), "alpha/beta"),
            Err(FsError::AlreadyExists(_))
        ));

        // Traversal should fail
        assert!(matches!(
            create_dir(root.path(), "../escape"),
            Err(FsError::InvalidName(_))
        ));

        let deleted = delete_entries(&[created]).unwrap();
        assert_eq!(deleted, 1);
        assert!(!root.path().join("alpha").exists());
    }

    #[test]
    fn copy_and_move_files_and_dirs() {
        let root = TestDir::new("copy_move");
        let left = root.path().join("left");
        let right = root.path().join("right");
        fs::create_dir_all(left.join("nested")).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(left.join("hello.txt"), b"hello world").unwrap();
        fs::write(left.join("nested/inner.txt"), b"inner").unwrap();

        let summary = copy_entries(
            &[left.join("hello.txt"), left.join("nested")],
            &right,
            false,
        )
        .unwrap();
        assert_eq!(summary.items_processed, 2);
        assert_eq!(fs::read(right.join("hello.txt")).unwrap(), b"hello world");
        assert_eq!(fs::read(right.join("nested/inner.txt")).unwrap(), b"inner");

        // Conflict detected when overwrite is false
        assert!(matches!(
            copy_entries(&[left.join("hello.txt")], &right, false),
            Err(FsError::AlreadyExists(_))
        ));

        // Overwrite succeeds
        fs::write(left.join("hello.txt"), b"updated").unwrap();
        copy_entries(&[left.join("hello.txt")], &right, true).unwrap();
        assert_eq!(fs::read(right.join("hello.txt")).unwrap(), b"updated");

        // Move file with new name
        move_entries(
            &[left.join("hello.txt")],
            &right.join("moved.txt"),
            false,
        )
        .unwrap();
        assert!(!left.join("hello.txt").exists());
        assert_eq!(fs::read(right.join("moved.txt")).unwrap(), b"updated");
    }

    #[test]
    fn prevents_copying_directory_into_itself() {
        let root = TestDir::new("into_self");
        let parent = root.path().join("parent");
        let child = parent.join("child");
        fs::create_dir_all(&child).unwrap();

        assert!(matches!(
            copy_entries(std::slice::from_ref(&parent), &child, true),
            Err(FsError::IntoSelf { .. })
        ));
    }

    #[test]
    fn rename_entry_validates_and_moves() {
        let root = TestDir::new("rename");
        let file = root.path().join("old.txt");
        fs::write(&file, b"data").unwrap();

        assert!(matches!(
            rename_entry(&file, "bad/name.txt", false),
            Err(FsError::InvalidName(_))
        ));

        let renamed = rename_entry(&file, "new.txt", false).unwrap();
        assert_eq!(renamed, root.path().join("new.txt"));
        assert!(!file.exists());
        assert_eq!(fs::read(&renamed).unwrap(), b"data");
    }

    #[cfg(unix)]
    #[test]
    fn deleting_dir_symlink_does_not_delete_target() {
        let root = TestDir::new("symlink_delete");
        let real_dir = root.path().join("real");
        fs::create_dir_all(&real_dir).unwrap();
        fs::write(real_dir.join("keep.txt"), b"safe").unwrap();

        let link = root.path().join("link_to_real");
        std::os::unix::fs::symlink(&real_dir, &link).unwrap();

        delete_entries(std::slice::from_ref(&link)).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(real_dir.join("keep.txt").is_file());
    }

    #[test]
    fn copy_with_progress_reports_bytes_and_honors_cancel() {
        let root = TestDir::new("progress_copy");
        let src = root.path().join("big.bin");
        let dst = root.path().join("out");
        fs::create_dir_all(&dst).unwrap();
        fs::write(&src, vec![42u8; 300 * 1024]).unwrap();

        let reporter = ProgressReporter::new("Copying");
        let summary = copy_entries_with_progress(
            std::slice::from_ref(&src),
            &dst,
            false,
            &reporter,
        )
        .unwrap();
        assert_eq!(summary.bytes_copied, 300 * 1024);
        let snap = reporter.snapshot();
        assert_eq!(snap.bytes_done, 300 * 1024);
        assert_eq!(snap.bytes_total, 300 * 1024);
        assert_eq!(snap.items_done, 1);

        // Pre-cancelled reporter aborts cleanly with FsError::Cancelled
        let cancelled = ProgressReporter::new("Copying");
        cancelled.request_cancel();
        assert!(matches!(
            copy_entries_with_progress(std::slice::from_ref(&src), &dst, true, &cancelled),
            Err(FsError::Cancelled)
        ));
    }
}
