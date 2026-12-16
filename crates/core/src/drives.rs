use std::path::PathBuf;

use crate::ops::home_dir;

/// A selectable root location (Windows drive letter or Unix mount point / home).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveLocation {
    pub label: String,
    pub path: PathBuf,
    /// Optional single-key quick-jump letter (e.g. `'c'` for `C:\`).
    pub shortcut: Option<char>,
}

/// Discover available drives (Windows) or mounted volumes & standard roots (Linux/macOS).
pub fn list_drives() -> Vec<DriveLocation> {
    #[cfg(windows)]
    {
        list_windows_drives()
    }
    #[cfg(target_os = "macos")]
    {
        list_macos_volumes()
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        list_linux_mounts()
    }
}

#[cfg(windows)]
fn list_windows_drives() -> Vec<DriveLocation> {
    let mut locations = Vec::new();
    for letter in 'A'..='Z' {
        let root = PathBuf::from(format!("{letter}:\\"));
        if root.exists() {
            locations.push(DriveLocation {
                label: format!("{letter}:\\  (Drive {letter})"),
                path: root,
                shortcut: Some(letter.to_ascii_lowercase()),
            });
        }
    }

    let home = home_dir();
    locations.push(DriveLocation {
        label: format!("Home  ({})", home.display()),
        path: home,
        shortcut: Some('~'),
    });

    locations
}

#[cfg(target_os = "macos")]
fn list_macos_volumes() -> Vec<DriveLocation> {
    let mut locations = vec![
        DriveLocation {
            label: "/  (Root)".to_string(),
            path: PathBuf::from("/"),
            shortcut: Some('/'),
        },
        DriveLocation {
            label: format!("~  (Home: {})", home_dir().display()),
            path: home_dir(),
            shortcut: Some('~'),
        },
    ];

    if let Ok(entries) = std::fs::read_dir("/Volumes") {
        let mut vols: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        vols.sort();
        for vol in vols {
            let name = vol
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| vol.display().to_string());
            locations.push(DriveLocation {
                label: format!("{name}  ({})", vol.display()),
                path: vol,
                shortcut: None,
            });
        }
    }

    locations
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn list_linux_mounts() -> Vec<DriveLocation> {
    use std::collections::BTreeSet;

    let home = home_dir();
    let mut seen = BTreeSet::new();
    let mut locations = Vec::new();

    seen.insert(PathBuf::from("/"));
    locations.push(DriveLocation {
        label: "/  (Root)".to_string(),
        path: PathBuf::from("/"),
        shortcut: Some('/'),
    });

    if seen.insert(home.clone()) {
        locations.push(DriveLocation {
            label: format!("~  (Home: {})", home.display()),
            path: home,
            shortcut: Some('~'),
        });
    }

    if let Ok(contents) = std::fs::read_to_string("/proc/mounts") {
        let mut mounts = parse_linux_proc_mounts(&contents);
        mounts.sort_by(|a, b| a.1.cmp(&b.1));
        for (fstype, mount_path) in mounts {
            if seen.insert(mount_path.clone()) && mount_path.is_dir() {
                let name = mount_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| mount_path.display().to_string());
                locations.push(DriveLocation {
                    label: format!("{name}  ({} — {fstype})", mount_path.display()),
                    path: mount_path,
                    shortcut: None,
                });
            }
        }
    }

    locations
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn parse_linux_proc_mounts(contents: &str) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        let Some(device) = fields.next() else {
            continue;
        };
        let Some(raw_mount) = fields.next() else {
            continue;
        };
        let Some(fstype) = fields.next() else {
            continue;
        };

        let mount = unescape_mount_path(raw_mount);
        let is_user_mount = mount.starts_with("/mnt/")
            || mount.starts_with("/media/")
            || mount.starts_with("/run/media/");
        let is_real_block = device.starts_with("/dev/")
            && !device.starts_with("/dev/loop")
            && !mount.starts_with("/boot")
            && !mount.starts_with("/snap")
            && mount != "/";

        if is_user_mount || is_real_block {
            out.push((fstype.to_string(), PathBuf::from(mount)));
        }
    }
    out
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn unescape_mount_path(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\134", "\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_drives_returns_at_least_one_root() {
        let drives = list_drives();
        assert!(!drives.is_empty());
    }

    #[cfg(all(not(windows), not(target_os = "macos")))]
    #[test]
    fn parses_linux_proc_mounts_and_unescapes_spaces() {
        let sample = "\
/dev/nvme0n1p2 / btrfs rw 0 0
/dev/nvme0n1p1 /boot/efi vfat rw 0 0
/dev/sda1 /run/media/radim/My\\040USB exfat rw 0 0
/dev/nvme1n1p1 /mnt/data ext4 rw 0 0
tmpfs /tmp tmpfs rw 0 0
";
        let mounts = parse_linux_proc_mounts(sample);
        assert_eq!(
            mounts,
            vec![
                ("exfat".to_string(), PathBuf::from("/run/media/radim/My USB")),
                ("ext4".to_string(), PathBuf::from("/mnt/data")),
            ]
        );
    }
}
