// RAR extraction is provided via `unrar-rs`.
//
// UnRAR source code may be used in any software to handle
// RAR archives without limitations free of charge, but cannot be
// used to develop RAR (WinRAR) compatible archiver and to
// re-create RAR compression algorithm, which is proprietary.
// Distribution of modified UnRAR source code in separate form
// or as a part of other software is permitted, provided that
// full text of this paragraph, starting from "UnRAR source code"
// words, is included in license, or in documentation if license
// is not available, and in source code comments of resulting package.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use sevenz_rust2::encoder_options::AesEncoderOptions;
use sevenz_rust2::{ArchiveEntry, ArchiveReader, ArchiveWriter, EncoderMethod, Password};
use unrar_rs::{RarArchive, RarError};
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

use crate::progress::{ProgressReader, ProgressReporter};

/// Archive formats supported for packing (creating archives).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackFormat {
    Zip,
    SevenZ,
}

impl PackFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZ => "7z",
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        match ext.as_str() {
            "zip" => Some(Self::Zip),
            "7z" => Some(Self::SevenZ),
            _ => None,
        }
    }
}

/// Archive formats supported for unpacking (extracting archives).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnpackFormat {
    Zip,
    SevenZ,
    Rar,
}

impl UnpackFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::SevenZ => "7Z",
            Self::Rar => "RAR",
        }
    }
}

/// Summary returned after packing or unpacking an archive.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveSummary {
    pub files: usize,
    pub dirs: usize,
    pub bytes: u64,
    pub volumes: usize,
}

/// Errors produced by archive operations.
#[derive(Debug)]
pub enum ArchiveError {
    PasswordRequired,
    WrongPassword,
    UnsupportedFormat(String),
    UnsafePath(String),
    EmptySources,
    AlreadyExists(PathBuf),
    Cancelled,
    Message(String),
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PasswordRequired => write!(f, "Archive is password-protected"),
            Self::WrongPassword => write!(f, "Incorrect password for archive"),
            Self::UnsupportedFormat(msg) => write!(f, "Unsupported archive format: {msg}"),
            Self::UnsafePath(p) => write!(f, "Refused unsafe archive entry path: '{p}'"),
            Self::EmptySources => write!(f, "No files or folders selected to pack"),
            Self::AlreadyExists(p) => {
                write!(f, "Archive destination already exists: '{}'", p.display())
            }
            Self::Cancelled => write!(f, "Archive operation cancelled"),
            Self::Message(msg) => write!(f, "{msg}"),
            Self::Io {
                action,
                path,
                source,
            } => write!(f, "Failed to {action} '{}': {source}", path.display()),
        }
    }
}

impl std::error::Error for ArchiveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Detect whether `path` is a supported archive (including split/multi-volume archives).
pub fn detect_unpack_format(path: &Path) -> Option<UnpackFormat> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();

    if name.ends_with(".zip") || split_base_with_ext(&name, ".zip.").is_some() {
        return Some(UnpackFormat::Zip);
    }
    if name.ends_with(".7z") || split_base_with_ext(&name, ".7z.").is_some() {
        return Some(UnpackFormat::SevenZ);
    }
    if name.ends_with(".rar") || is_legacy_rar_part(&name) {
        return Some(UnpackFormat::Rar);
    }
    None
}

/// Suggest a default archive filename for `sources` inside `dest_dir`.
pub fn default_archive_path(sources: &[PathBuf], dest_dir: &Path, format: PackFormat) -> PathBuf {
    let stem = if sources.len() == 1 {
        sources[0]
            .file_stem()
            .or_else(|| sources[0].file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "archive".to_string())
    } else {
        sources
            .first()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "archive".to_string())
    };
    dest_dir.join(format!("{stem}.{}", format.extension()))
}

/// Pack one or more files/directories into a `.zip` or `.7z` archive, optionally encrypted
/// with AES-256 when `password` is `Some(non_empty)`.
pub fn pack_entries(
    sources: &[PathBuf],
    archive_path: &Path,
    password: Option<&str>,
    overwrite: bool,
) -> Result<ArchiveSummary, ArchiveError> {
    pack_entries_with_progress(
        sources,
        archive_path,
        password,
        overwrite,
        &ProgressReporter::noop(),
    )
}

/// Pack one or more files/directories with live progress reporting and cancellation support.
pub fn pack_entries_with_progress(
    sources: &[PathBuf],
    archive_path: &Path,
    password: Option<&str>,
    overwrite: bool,
    progress: &ProgressReporter,
) -> Result<ArchiveSummary, ArchiveError> {
    if sources.is_empty() {
        return Err(ArchiveError::EmptySources);
    }

    let format = PackFormat::from_path(archive_path).ok_or_else(|| {
        ArchiveError::UnsupportedFormat(
            "destination must end with .zip or .7z (RAR creation is proprietary)".into(),
        )
    })?;

    if archive_path.exists() && !overwrite {
        return Err(ArchiveError::AlreadyExists(archive_path.to_path_buf()));
    }

    let pwd = password.map(str::trim).filter(|s| !s.is_empty());

    let result = match format {
        PackFormat::Zip => pack_zip(sources, archive_path, pwd, progress),
        PackFormat::SevenZ => pack_7z(sources, archive_path, pwd, progress),
    };

    if result.is_err() {
        let _ = fs::remove_file(archive_path);
    }
    result
}

/// Unpack a `.zip`, `.7z`, or `.rar` archive (including split/multi-volume and password-protected
/// archives) into `dest_dir` with Zip-Slip path-traversal protection.
pub fn unpack_archive(
    archive_path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
) -> Result<ArchiveSummary, ArchiveError> {
    unpack_archive_with_progress(archive_path, dest_dir, password, &ProgressReporter::noop())
}

/// Unpack an archive with live progress reporting and cancellation support.
pub fn unpack_archive_with_progress(
    archive_path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    progress: &ProgressReporter,
) -> Result<ArchiveSummary, ArchiveError> {
    let format = detect_unpack_format(archive_path).ok_or_else(|| {
        ArchiveError::UnsupportedFormat(format!(
            "'{}' is not a .zip, .7z, or .rar archive",
            archive_path.display()
        ))
    })?;

    fs::create_dir_all(dest_dir).map_err(|source| ArchiveError::Io {
        action: "create destination directory",
        path: dest_dir.to_path_buf(),
        source,
    })?;

    let pwd = password.filter(|s| !s.is_empty());

    match format {
        UnpackFormat::Zip => unpack_zip(archive_path, dest_dir, pwd, progress),
        UnpackFormat::SevenZ => unpack_7z(archive_path, dest_dir, pwd, progress),
        UnpackFormat::Rar => unpack_rar(archive_path, dest_dir, pwd, progress),
    }
}

// ---------------------------------------------------------------------------
// ZIP pack & unpack
// ---------------------------------------------------------------------------

fn pack_zip(
    sources: &[PathBuf],
    archive_path: &Path,
    password: Option<&str>,
    progress: &ProgressReporter,
) -> Result<ArchiveSummary, ArchiveError> {
    let out_file = File::create(archive_path).map_err(|source| ArchiveError::Io {
        action: "create archive",
        path: archive_path.to_path_buf(),
        source,
    })?;
    let mut writer = ZipWriter::new(out_file);
    let mut summary = ArchiveSummary {
        volumes: 1,
        ..Default::default()
    };

    let items = collect_pack_items(sources)?;
    let canon_archive = fs::canonicalize(archive_path).ok();
    let (total_files, total_bytes) = pack_items_totals(&items, canon_archive.as_deref());
    progress.set_totals(total_files, total_bytes);

    for item in items {
        if progress.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }
        // Avoid recursively archiving the output archive itself if packing into same directory.
        if let (Some(ca), Ok(cs)) = (&canon_archive, fs::canonicalize(&item.disk_path))
            && ca == &cs
        {
            continue;
        }

        let base_opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(unix_mode(&item.disk_path, item.is_dir));

        if item.is_dir {
            let dir_name = format!("{}/", item.archive_name.trim_end_matches('/'));
            writer
                .add_directory(&dir_name, base_opts)
                .map_err(|e| ArchiveError::Message(format!("ZIP write error: {e}")))?;
            summary.dirs += 1;
        } else {
            progress.set_current_item(item.archive_name.clone());
            let opts = if let Some(pwd) = password {
                base_opts.with_aes_encryption(AesMode::Aes256, pwd)
            } else {
                base_opts
            };
            writer
                .start_file(&item.archive_name, opts)
                .map_err(|e| ArchiveError::Message(format!("ZIP write error: {e}")))?;
            let src_file = File::open(&item.disk_path).map_err(|source| ArchiveError::Io {
                action: "read file",
                path: item.disk_path.clone(),
                source,
            })?;
            let mut reader = ProgressReader::new(src_file, progress.clone());
            let copied = io::copy(&mut reader, &mut writer).map_err(|source| {
                if progress.is_cancelled() {
                    ArchiveError::Cancelled
                } else {
                    ArchiveError::Io {
                        action: "write into ZIP",
                        path: item.disk_path.clone(),
                        source,
                    }
                }
            })?;
            summary.files += 1;
            summary.bytes += copied;
            progress.inc_items();
        }
    }

    if progress.is_cancelled() {
        return Err(ArchiveError::Cancelled);
    }

    writer
        .finish()
        .map_err(|e| ArchiveError::Message(format!("Failed to finalize ZIP archive: {e}")))?;
    Ok(summary)
}

fn unpack_zip(
    archive_path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    progress: &ProgressReporter,
) -> Result<ArchiveSummary, ArchiveError> {
    let volumes = discover_numbered_volumes(archive_path, ".zip.");
    let volume_count = volumes.len();
    let reader = MultiVolumeReader::open(&volumes)?;
    let mut archive = ZipArchive::new(reader).map_err(map_zip_error)?;

    let mut total_files = 0usize;
    let mut total_bytes = 0u64;
    for idx in 0..archive.len() {
        if let Ok(meta) = archive.by_index_data(idx)
            && !meta.is_dir()
        {
            total_files += 1;
            total_bytes = total_bytes.saturating_add(meta.size());
        }
    }
    progress.set_totals(total_files, total_bytes);

    let mut summary = ArchiveSummary {
        volumes: volume_count,
        ..Default::default()
    };

    for idx in 0..archive.len() {
        if progress.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }
        let entry = match password {
            Some(pwd) => archive
                .by_index_decrypt(idx, pwd.as_bytes())
                .map_err(map_zip_error)?,
            None => archive.by_index(idx).map_err(map_zip_error)?,
        };

        let raw_name = entry
            .name()
            .map(|s| s.into_owned())
            .unwrap_or_else(|_| "<invalid name>".to_string());
        let rel = entry
            .enclosed_name()
            .ok_or_else(|| ArchiveError::UnsafePath(raw_name.clone()))?;
        let out_path = dest_dir.join(rel);

        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|source| ArchiveError::Io {
                action: "create directory",
                path: out_path,
                source,
            })?;
            summary.dirs += 1;
        } else {
            progress.set_current_item(raw_name);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|source| ArchiveError::Io {
                    action: "create directory",
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            let mut out_file = File::create(&out_path).map_err(|source| ArchiveError::Io {
                action: "create extracted file",
                path: out_path.clone(),
                source,
            })?;
            let mut reader = ProgressReader::new(entry, progress.clone());
            let copied = io::copy(&mut reader, &mut out_file).map_err(|err| {
                if progress.is_cancelled() {
                    let _ = fs::remove_file(&out_path);
                    ArchiveError::Cancelled
                } else if password.is_some() && err.kind() == io::ErrorKind::InvalidData {
                    // AES MAC/auth failures surface as InvalidData IO errors on read end.
                    ArchiveError::WrongPassword
                } else {
                    ArchiveError::Io {
                        action: "extract file",
                        path: out_path,
                        source: err,
                    }
                }
            })?;
            summary.files += 1;
            summary.bytes += copied;
            progress.inc_items();
        }
    }

    Ok(summary)
}

fn map_zip_error(err: ZipError) -> ArchiveError {
    match err {
        ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) => ArchiveError::PasswordRequired,
        ZipError::InvalidPassword => ArchiveError::WrongPassword,
        other => ArchiveError::Message(format!("ZIP error: {other}")),
    }
}

// ---------------------------------------------------------------------------
// 7Z pack & unpack
// ---------------------------------------------------------------------------

fn pack_7z(
    sources: &[PathBuf],
    archive_path: &Path,
    password: Option<&str>,
    progress: &ProgressReporter,
) -> Result<ArchiveSummary, ArchiveError> {
    let mut writer = ArchiveWriter::create(archive_path)
        .map_err(|e| ArchiveError::Message(format!("Failed to create 7z archive: {e}")))?;

    if let Some(pwd) = password {
        writer.set_content_methods(vec![
            AesEncoderOptions::new(Password::from(pwd)).into(),
            EncoderMethod::LZMA2.into(),
        ]);
    }

    let items = collect_pack_items(sources)?;
    let canon_archive = fs::canonicalize(archive_path).ok();
    let (total_files, total_bytes) = pack_items_totals(&items, canon_archive.as_deref());
    progress.set_totals(total_files, total_bytes);

    let mut summary = ArchiveSummary {
        volumes: 1,
        ..Default::default()
    };

    for item in items {
        if progress.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }
        if let (Some(ca), Ok(cs)) = (&canon_archive, fs::canonicalize(&item.disk_path))
            && ca == &cs
        {
            continue;
        }

        let entry = ArchiveEntry::from_path(&item.disk_path, item.archive_name.clone());
        if item.is_dir {
            writer
                .push_archive_entry::<File>(entry, None)
                .map_err(|e| ArchiveError::Message(format!("7z write error: {e}")))?;
            summary.dirs += 1;
        } else {
            progress.set_current_item(item.archive_name.clone());
            let file_size = fs::metadata(&item.disk_path).map_or(0, |m| m.len());
            let file = File::open(&item.disk_path).map_err(|source| ArchiveError::Io {
                action: "read file",
                path: item.disk_path.clone(),
                source,
            })?;
            let reader = ProgressReader::new(file, progress.clone());
            writer.push_archive_entry(entry, Some(reader)).map_err(|e| {
                if progress.is_cancelled() {
                    ArchiveError::Cancelled
                } else {
                    ArchiveError::Message(format!("7z write error: {e}"))
                }
            })?;
            summary.files += 1;
            summary.bytes += file_size;
            progress.inc_items();
        }
    }

    if progress.is_cancelled() {
        return Err(ArchiveError::Cancelled);
    }

    writer
        .finish()
        .map_err(|e| ArchiveError::Message(format!("Failed to finalize 7z archive: {e}")))?;
    Ok(summary)
}

fn unpack_7z(
    archive_path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    progress: &ProgressReporter,
) -> Result<ArchiveSummary, ArchiveError> {
    let volumes = discover_numbered_volumes(archive_path, ".7z.");
    let volume_count = volumes.len();
    let reader = MultiVolumeReader::open(&volumes)?;
    let had_password = password.is_some();
    let pwd = password.map(Password::from).unwrap_or_else(Password::empty);

    let mut archive = ArchiveReader::new(reader, pwd).map_err(|e| map_7z_error(e, had_password))?;

    let mut total_files = 0usize;
    let mut total_bytes = 0u64;
    for entry in &archive.archive().files {
        if !entry.is_directory() {
            total_files += 1;
            total_bytes = total_bytes.saturating_add(entry.size());
        }
    }
    progress.set_totals(total_files, total_bytes);

    let mut summary = ArchiveSummary {
        volumes: volume_count,
        ..Default::default()
    };

    let mut inner_error: Option<ArchiveError> = None;

    let res = archive.for_each_entries(|entry, data| {
        if progress.is_cancelled() {
            inner_error = Some(ArchiveError::Cancelled);
            return Ok(false);
        }

        let out_path = match safe_join(dest_dir, entry.name()) {
            Ok(p) => p,
            Err(err) => {
                inner_error = Some(err);
                return Ok(false);
            }
        };

        if entry.is_directory() {
            if let Err(source) = fs::create_dir_all(&out_path) {
                inner_error = Some(ArchiveError::Io {
                    action: "create directory",
                    path: out_path,
                    source,
                });
                return Ok(false);
            }
            summary.dirs += 1;
        } else {
            progress.set_current_item(entry.name().to_string());
            if let Some(parent) = out_path.parent()
                && let Err(source) = fs::create_dir_all(parent)
            {
                inner_error = Some(ArchiveError::Io {
                    action: "create directory",
                    path: parent.to_path_buf(),
                    source,
                });
                return Ok(false);
            }
            let mut out_file = match File::create(&out_path) {
                Ok(f) => f,
                Err(source) => {
                    inner_error = Some(ArchiveError::Io {
                        action: "create extracted file",
                        path: out_path,
                        source,
                    });
                    return Ok(false);
                }
            };
            let mut reader = ProgressReader::new(data, progress.clone());
            match io::copy(&mut reader, &mut out_file) {
                Ok(copied) => {
                    summary.files += 1;
                    summary.bytes += copied;
                    progress.inc_items();
                }
                Err(source) => {
                    if progress.is_cancelled() {
                        let _ = fs::remove_file(&out_path);
                        inner_error = Some(ArchiveError::Cancelled);
                    } else {
                        inner_error = Some(if had_password {
                            ArchiveError::WrongPassword
                        } else {
                            ArchiveError::Io {
                                action: "extract file",
                                path: out_path,
                                source,
                            }
                        });
                    }
                    return Ok(false);
                }
            }
        }
        Ok(true)
    });

    if let Some(err) = inner_error {
        return Err(err);
    }
    res.map_err(|e| map_7z_error(e, had_password))?;
    Ok(summary)
}

fn map_7z_error(err: sevenz_rust2::Error, had_password: bool) -> ArchiveError {
    match err {
        sevenz_rust2::Error::PasswordRequired => {
            if had_password {
                ArchiveError::WrongPassword
            } else {
                ArchiveError::PasswordRequired
            }
        }
        sevenz_rust2::Error::MaybeBadPassword(_) => {
            if had_password {
                ArchiveError::WrongPassword
            } else {
                ArchiveError::PasswordRequired
            }
        }
        sevenz_rust2::Error::ChecksumVerificationFailed
        | sevenz_rust2::Error::NextHeaderCrcMismatch
            if had_password =>
        {
            ArchiveError::WrongPassword
        }
        other => ArchiveError::Message(format!("7z error: {other}")),
    }
}

// ---------------------------------------------------------------------------
// RAR unpack (single & multi-volume, RAR4 & RAR5, password-protected)
// ---------------------------------------------------------------------------

fn unpack_rar(
    archive_path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    progress: &ProgressReporter,
) -> Result<ArchiveSummary, ArchiveError> {
    let volumes = discover_rar_volumes(archive_path);
    let volume_count = volumes.len();

    let first_file = File::open(&volumes[0]).map_err(|source| ArchiveError::Io {
        action: "open RAR volume",
        path: volumes[0].clone(),
        source,
    })?;

    let mut archive = match password {
        Some(pwd) => RarArchive::open_with_password(first_file, pwd).map_err(map_rar_error)?,
        None => RarArchive::open(first_file).map_err(map_rar_error)?,
    };

    for (idx, vol_path) in volumes.iter().enumerate().skip(1) {
        let vol_file = File::open(vol_path).map_err(|source| ArchiveError::Io {
            action: "open RAR volume",
            path: vol_path.clone(),
            source,
        })?;
        archive
            .add_volume(idx, Box::new(vol_file))
            .map_err(map_rar_error)?;
    }

    let mut summary = ArchiveSummary {
        volumes: volume_count,
        ..Default::default()
    };

    let members: Vec<(String, bool, u64)> = archive
        .entries()
        .map(|m| (m.name.clone(), m.is_directory, m.unpacked_size.unwrap_or(0)))
        .collect();

    let total_files = members.iter().filter(|m| !m.1).count();
    let total_bytes: u64 = members
        .iter()
        .filter(|m| !m.1)
        .fold(0u64, |acc, m| acc.saturating_add(m.2));
    progress.set_totals(total_files, total_bytes);

    for (idx, (entry_name, is_dir, _)) in members.into_iter().enumerate() {
        if progress.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }

        let out_path = safe_join(dest_dir, &entry_name)?;

        if is_dir {
            fs::create_dir_all(&out_path).map_err(|source| ArchiveError::Io {
                action: "create directory",
                path: out_path,
                source,
            })?;
            let _ = archive.by_index(idx).map_err(map_rar_error)?.skip();
            summary.dirs += 1;
        } else {
            progress.set_current_item(entry_name);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|source| ArchiveError::Io {
                    action: "create directory",
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            let out_file = File::create(&out_path).map_err(|source| ArchiveError::Io {
                action: "create extracted file",
                path: out_path.clone(),
                source,
            })?;
            let mut writer = ProgressWriter {
                inner: out_file,
                progress: progress.clone(),
            };
            let copied = archive
                .by_index(idx)
                .map_err(map_rar_error)?
                .copy_to(&mut writer)
                .map_err(|e| {
                    if progress.is_cancelled() {
                        let _ = fs::remove_file(&out_path);
                        ArchiveError::Cancelled
                    } else {
                        map_rar_error(e)
                    }
                })?;
            summary.files += 1;
            summary.bytes += copied;
            progress.inc_items();
        }
    }

    Ok(summary)
}

struct ProgressWriter<W> {
    inner: W,
    progress: ProgressReporter,
}

impl<W: Write> Write for ProgressWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.progress.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "operation cancelled",
            ));
        }
        let n = self.inner.write(buf)?;
        self.progress.add_bytes(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn pack_items_totals(items: &[PackItem], skip_canonical: Option<&Path>) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    for item in items {
        if item.is_dir {
            continue;
        }
        if let (Some(ca), Ok(cs)) = (skip_canonical, fs::canonicalize(&item.disk_path))
            && ca == cs
        {
            continue;
        }
        files += 1;
        if let Ok(meta) = fs::metadata(&item.disk_path) {
            bytes = bytes.saturating_add(meta.len());
        }
    }
    (files, bytes)
}

fn map_rar_error(err: RarError) -> ArchiveError {
    match err {
        RarError::EncryptedArchive | RarError::EncryptedMember { .. } => {
            ArchiveError::PasswordRequired
        }
        RarError::InvalidPassword | RarError::WrongPassword { .. } => ArchiveError::WrongPassword,
        other => ArchiveError::Message(format!("RAR error: {other}")),
    }
}

// ---------------------------------------------------------------------------
// Multi-volume discovery & virtual Read+Seek concatenation (.001/.002, .part1.rar, .r00)
// ---------------------------------------------------------------------------

struct MultiVolumeReader {
    files: Vec<(File, u64)>,
    offsets: Vec<u64>,
    total_len: u64,
    pos: u64,
}

impl MultiVolumeReader {
    fn open(paths: &[PathBuf]) -> Result<Self, ArchiveError> {
        let mut files = Vec::with_capacity(paths.len());
        let mut offsets = Vec::with_capacity(paths.len());
        let mut total_len = 0u64;

        for path in paths {
            let file = File::open(path).map_err(|source| ArchiveError::Io {
                action: "open archive volume",
                path: path.clone(),
                source,
            })?;
            let len = file
                .metadata()
                .map_err(|source| ArchiveError::Io {
                    action: "read metadata for",
                    path: path.clone(),
                    source,
                })?
                .len();
            offsets.push(total_len);
            total_len = total_len.saturating_add(len);
            files.push((file, len));
        }

        Ok(Self {
            files,
            offsets,
            total_len,
            pos: 0,
        })
    }

    fn locate(&self, pos: u64) -> Option<(usize, u64)> {
        if pos >= self.total_len {
            return None;
        }
        let idx = match self.offsets.binary_search(&pos) {
            Ok(mut i) => {
                // Skip zero-length parts if any exist.
                while i + 1 < self.files.len() && self.files[i].1 == 0 {
                    i += 1;
                }
                i
            }
            Err(next) => next.saturating_sub(1),
        };
        let local = pos - self.offsets[idx];
        Some((idx, local))
    }
}

impl Read for MultiVolumeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total_len {
            return Ok(0);
        }

        let Some((idx, local)) = self.locate(self.pos) else {
            return Ok(0);
        };
        let (file, _) = &mut self.files[idx];
        file.seek(SeekFrom::Start(local))?;
        let n = file.read(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for MultiVolumeReader {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let target: i128 = match style {
            SeekFrom::Start(n) => i128::from(n),
            SeekFrom::End(n) => i128::from(self.total_len) + i128::from(n),
            SeekFrom::Current(n) => i128::from(self.pos) + i128::from(n),
        };

        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek to negative position",
            ));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

/// Discover sequential numbered split volumes like `data.7z.001`, `data.7z.002`, ...
/// or `data.zip.001`, `data.zip.002`, ... even if the user selected a middle volume.
pub fn discover_numbered_volumes(path: &Path, marker: &str) -> Vec<PathBuf> {
    let Some(file_name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return vec![path.to_path_buf()];
    };
    let lower = file_name.to_lowercase();
    let Some((prefix_len, digits_len)) = split_base_with_ext(&lower, marker) else {
        return vec![path.to_path_buf()];
    };

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let prefix = &file_name[..prefix_len];

    let mut volumes = Vec::new();
    for num in 1..=9999usize {
        let candidate = parent.join(format!("{prefix}{num:0digits_len$}"));
        if candidate.is_file() {
            volumes.push(candidate);
        } else {
            break;
        }
    }

    if volumes.is_empty() {
        vec![path.to_path_buf()]
    } else {
        volumes
    }
}

/// Discover multi-volume RAR sets:
/// - New style: `foo.part1.rar`, `foo.part2.rar` (or `part01`, `part001`)
/// - Legacy style: `foo.rar`, `foo.r00`, `foo.r01`, ...
pub fn discover_rar_volumes(path: &Path) -> Vec<PathBuf> {
    let Some(file_name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return vec![path.to_path_buf()];
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let lower = file_name.to_lowercase();

    // Check `*.part<N>.rar`
    if lower.ends_with(".rar")
        && let Some(part_idx) = lower.rfind(".part")
    {
        let digits_start = part_idx + ".part".len();
        let digits_end = lower.len() - ".rar".len();
        let digits = &lower[digits_start..digits_end];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            let width = digits.len();
            let prefix = &file_name[..digits_start];
            let suffix = &file_name[digits_end..];
            let mut volumes = Vec::new();
            for num in 1..=9999usize {
                let candidate = parent.join(format!("{prefix}{num:0width$}{suffix}"));
                if candidate.is_file() {
                    volumes.push(candidate);
                } else if num > 1 {
                    break;
                }
            }
            if !volumes.is_empty() {
                return volumes;
            }
        }
    }

    // Check legacy `foo.rar` + `foo.r00`, `foo.r01`, ...
    let stem = if lower.ends_with(".rar") || is_legacy_rar_part(&lower) {
        Some(&file_name[..file_name.len() - 4])
    } else {
        None
    };

    if let Some(stem) = stem {
        let first = parent.join(format!("{stem}.rar"));
        if first.is_file() {
            let mut volumes = vec![first];
            for num in 0..=99usize {
                let candidate = parent.join(format!("{stem}.r{num:02}"));
                if candidate.is_file() {
                    volumes.push(candidate);
                } else {
                    break;
                }
            }
            if volumes.len() > 1 {
                return volumes;
            }
        }
    }

    vec![path.to_path_buf()]
}

fn split_base_with_ext(lower_name: &str, marker: &str) -> Option<(usize, usize)> {
    let idx = lower_name.rfind(marker)?;
    let digits_start = idx + marker.len();
    let digits = &lower_name[digits_start..];
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        Some((digits_start, digits.len()))
    } else {
        None
    }
}

fn is_legacy_rar_part(lower_name: &str) -> bool {
    let bytes = lower_name.as_bytes();
    bytes.len() > 4
        && bytes[bytes.len() - 4] == b'.'
        && bytes[bytes.len() - 3] == b'r'
        && bytes[bytes.len() - 2].is_ascii_digit()
        && bytes[bytes.len() - 1].is_ascii_digit()
}

// ---------------------------------------------------------------------------
// Helpers: recursive item collection & Zip-Slip safe path joining
// ---------------------------------------------------------------------------

struct PackItem {
    disk_path: PathBuf,
    archive_name: String,
    is_dir: bool,
}

fn collect_pack_items(sources: &[PathBuf]) -> Result<Vec<PackItem>, ArchiveError> {
    let mut items = Vec::new();
    for src in sources {
        let root_name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| {
                ArchiveError::Message(format!("Cannot determine filename for '{}'", src.display()))
            })?;
        collect_recursive(src, &root_name, &mut items)?;
    }
    Ok(items)
}

fn collect_recursive(
    path: &Path,
    archive_name: &str,
    out: &mut Vec<PackItem>,
) -> Result<(), ArchiveError> {
    let meta = fs::symlink_metadata(path).map_err(|source| ArchiveError::Io {
        action: "inspect",
        path: path.to_path_buf(),
        source,
    })?;

    if meta.file_type().is_dir() {
        out.push(PackItem {
            disk_path: path.to_path_buf(),
            archive_name: archive_name.to_string(),
            is_dir: true,
        });
        let mut children: Vec<fs::DirEntry> = fs::read_dir(path)
            .map_err(|source| ArchiveError::Io {
                action: "read directory",
                path: path.to_path_buf(),
                source,
            })?
            .flatten()
            .collect();
        children.sort_by_key(fs::DirEntry::file_name);

        for child in children {
            let child_name = child.file_name().to_string_lossy().into_owned();
            let nested = format!("{archive_name}/{child_name}");
            collect_recursive(&child.path(), &nested, out)?;
        }
    } else if meta.file_type().is_file() {
        out.push(PackItem {
            disk_path: path.to_path_buf(),
            archive_name: archive_name.to_string(),
            is_dir: false,
        });
    }
    Ok(())
}

/// Safely join an archive entry path onto `dest_dir`, blocking Zip-Slip (`..` / absolute paths).
fn safe_join(dest_dir: &Path, raw_entry: &str) -> Result<PathBuf, ArchiveError> {
    let normalized = raw_entry.replace('\\', "/");
    let rel = Path::new(&normalized);
    let mut out = dest_dir.to_path_buf();
    let mut has_component = false;

    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                out.push(part);
                has_component = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ArchiveError::UnsafePath(raw_entry.to_string()));
            }
        }
    }

    if !has_component {
        return Err(ArchiveError::UnsafePath(raw_entry.to_string()));
    }
    Ok(out)
}

fn unix_mode(path: &Path, is_dir: bool) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            return meta.permissions().mode();
        }
    }
    let _ = path;
    if is_dir { 0o755 } else { 0o644 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static ARCHIVE_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = ARCHIVE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "radimcmd_arch_{tag}_{}_{id}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn zip_pack_unpack_with_password_and_split_volumes() {
        let ws = TempDir::new("zip");
        let src_dir = ws.0.join("src");
        fs::create_dir_all(src_dir.join("sub")).unwrap();
        fs::write(src_dir.join("hello.txt"), b"Hello ZIP world!").unwrap();
        fs::write(src_dir.join("sub/nested.txt"), vec![b'X'; 4096]).unwrap();

        let archive_path = ws.0.join("secret.zip");
        let packed = pack_entries(
            std::slice::from_ref(&src_dir),
            &archive_path,
            Some("my-secret-pass"),
            false,
        )
        .unwrap();
        assert_eq!(packed.files, 2);

        // Missing password -> PasswordRequired
        let out_dir = ws.0.join("out");
        assert!(matches!(
            unpack_archive(&archive_path, &out_dir, None),
            Err(ArchiveError::PasswordRequired)
        ));

        // Wrong password -> WrongPassword
        assert!(matches!(
            unpack_archive(&archive_path, &out_dir, Some("wrong")),
            Err(ArchiveError::WrongPassword)
        ));

        // Correct password -> succeeds
        let unpacked = unpack_archive(&archive_path, &out_dir, Some("my-secret-pass")).unwrap();
        assert_eq!(unpacked.files, 2);
        assert_eq!(
            fs::read(out_dir.join("src/hello.txt")).unwrap(),
            b"Hello ZIP world!"
        );

        // Split archive into .zip.001 + .zip.002 and verify multi-volume unpack
        let raw_bytes = fs::read(&archive_path).unwrap();
        let mid = raw_bytes.len() / 2;
        let part1 = ws.0.join("split.zip.001");
        let part2 = ws.0.join("split.zip.002");
        fs::write(&part1, &raw_bytes[..mid]).unwrap();
        fs::write(&part2, &raw_bytes[mid..]).unwrap();

        assert_eq!(detect_unpack_format(&part2), Some(UnpackFormat::Zip));
        let split_out = ws.0.join("split_out");
        // Even starting from .zip.002 should discover .001 + .002 and unpack!
        let split_summary =
            unpack_archive(&part2, &split_out, Some("my-secret-pass")).unwrap();
        assert_eq!(split_summary.volumes, 2);
        assert_eq!(
            fs::read(split_out.join("src/hello.txt")).unwrap(),
            b"Hello ZIP world!"
        );
    }

    #[test]
    fn sevenz_pack_unpack_with_password_and_split_volumes() {
        let ws = TempDir::new("7z");
        let src_dir = ws.0.join("docs");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(src_dir.join("notes.txt"), "Ahoj 7-Zip světe!").unwrap();

        let archive_path = ws.0.join("docs.7z");
        let packed = pack_entries(
            std::slice::from_ref(&src_dir),
            &archive_path,
            Some("tajne123"),
            false,
        )
        .unwrap();
        assert_eq!(packed.files, 1);

        let out_dir = ws.0.join("out");
        assert!(matches!(
            unpack_archive(&archive_path, &out_dir, None),
            Err(ArchiveError::PasswordRequired)
        ));
        assert!(matches!(
            unpack_archive(&archive_path, &out_dir, Some("badpass")),
            Err(ArchiveError::WrongPassword)
        ));

        let unpacked = unpack_archive(&archive_path, &out_dir, Some("tajne123")).unwrap();
        assert_eq!(unpacked.files, 1);
        assert_eq!(
            fs::read_to_string(out_dir.join("docs/notes.txt")).unwrap(),
            "Ahoj 7-Zip světe!"
        );

        // Split into .7z.001 + .7z.002
        let raw = fs::read(&archive_path).unwrap();
        let mid = raw.len() / 2;
        let p1 = ws.0.join("bundle.7z.001");
        let p2 = ws.0.join("bundle.7z.002");
        fs::write(&p1, &raw[..mid]).unwrap();
        fs::write(&p2, &raw[mid..]).unwrap();

        let split_out = ws.0.join("split_7z");
        let split_res = unpack_archive(&p1, &split_out, Some("tajne123")).unwrap();
        assert_eq!(split_res.volumes, 2);
        assert_eq!(
            fs::read_to_string(split_out.join("docs/notes.txt")).unwrap(),
            "Ahoj 7-Zip světe!"
        );
    }

    #[test]
    fn blocks_zip_slip_paths_and_detects_rar_volumes() {
        let ws = TempDir::new("safety");
        assert!(matches!(
            safe_join(&ws.0, "../evil.txt"),
            Err(ArchiveError::UnsafePath(_))
        ));
        assert!(matches!(
            safe_join(&ws.0, "/etc/passwd"),
            Err(ArchiveError::UnsafePath(_))
        ));

        let p1 = ws.0.join("movie.part1.rar");
        let p2 = ws.0.join("movie.part2.rar");
        fs::write(&p1, b"1").unwrap();
        fs::write(&p2, b"2").unwrap();
        assert_eq!(detect_unpack_format(&p2), Some(UnpackFormat::Rar));
        assert_eq!(discover_rar_volumes(&p2), vec![p1, p2]);
    }
}
