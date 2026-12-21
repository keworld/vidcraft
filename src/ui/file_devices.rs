//! File-dialog devices: only the user's data/video mounts, shown by
//! filesystem label, never the system drive.
//!
//! egui-file-dialog lists every `sysinfo` disk as `/dev/sdX` (system disk
//! included). VidCraft plugs in its own [`FileSystem`] that keeps only mounts
//! under the user mount roots - where data drives and removable media live -
//! and displays just the filesystem label, e.g. `DATA1`.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui_file_dialog::{
    Disk, Disks, FileSystem, Metadata, NativeFileSystem, UserDirectories,
};

/// Where user data drives are mounted (FHS/udisks conventions). System
/// filesystems are at `/`, `/boot`, `/home`, ... and are therefore skipped.
const USER_MOUNT_ROOTS: [&str; 3] = ["/media", "/run/media", "/mnt"];

/// The native file system, except for the device list.
pub struct VidCraftFileSystem {
    native: NativeFileSystem,
}

impl VidCraftFileSystem {
    /// The dialog's file system, ready to plug into egui-file-dialog.
    pub fn shared() -> Arc<dyn FileSystem + Send + Sync> {
        Arc::new(Self::default())
    }
}

impl Default for VidCraftFileSystem {
    fn default() -> Self {
        Self {
            native: NativeFileSystem,
        }
    }
}

impl FileSystem for VidCraftFileSystem {
    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.native.metadata(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.native.is_dir(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        self.native.is_file(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        self.native.read_dir(path)
    }

    /// The only override: labelled user mounts instead of every sysinfo disk.
    fn get_disks(&self, canonicalize_paths: bool) -> Disks {
        video_devices(canonicalize_paths)
    }

    fn is_path_hidden(&self, path: &Path) -> bool {
        self.native.is_path_hidden(path)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.native.create_dir(path)
    }

    fn user_dirs(&self, canonicalize_paths: bool) -> Option<UserDirectories> {
        self.native.user_dirs(canonicalize_paths)
    }

    fn current_dir(&self) -> io::Result<PathBuf> {
        self.native.current_dir()
    }

    fn load_text_file_preview(&self, path: &Path, max_chars: usize) -> io::Result<String> {
        self.native.load_text_file_preview(path, max_chars)
    }
}

/// One mount of a real block device.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MountEntry {
    device: PathBuf,
    mount_point: PathBuf,
}

/// Data-drive mounts from `/proc/self/mounts`: real block devices only, and
/// never a system filesystem (those are not under a user mount root).
fn parse_mounts(text: &str) -> Vec<MountEntry> {
    let mut entries: Vec<MountEntry> = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let (Some(device), Some(mount_point)) = (fields.next(), fields.next()) else {
            continue;
        };
        if !device.starts_with("/dev/") {
            continue;
        }
        let device = PathBuf::from(unescape_mount(device));
        let mount_point = PathBuf::from(unescape_mount(mount_point));
        if !is_user_mount(&mount_point) {
            continue;
        }
        // Bind mounts and duplicates: one entry per mount point.
        if entries.iter().any(|entry| entry.mount_point == mount_point) {
            continue;
        }
        entries.push(MountEntry {
            device,
            mount_point,
        });
    }
    entries.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    entries
}

/// `/proc/mounts` escapes spaces, tabs, newlines and backslashes.
fn unescape_mount(field: &str) -> String {
    field
        .replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

fn is_user_mount(mount_point: &Path) -> bool {
    USER_MOUNT_ROOTS.iter().any(|root| {
        let root = Path::new(root);
        mount_point.starts_with(root) && mount_point != root
    })
}

/// Mounted data drives, labelled when the filesystem has a label, split into
/// "Devices" (fixed) and "Removable Devices" (removable disk).
pub fn video_devices(canonicalize_paths: bool) -> Disks {
    let Ok(mounts) = std::fs::read_to_string("/proc/self/mounts") else {
        return Disks::new_empty();
    };
    let labels = device_labels();
    let disks = parse_mounts(&mounts)
        .into_iter()
        .filter(|entry| entry.mount_point.is_dir())
        .map(|entry| {
            let device =
                std::fs::canonicalize(&entry.device).unwrap_or_else(|_| entry.device.clone());
            let label = labels.get(&device).cloned().unwrap_or_else(|| {
                device
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            // Only the label is shown; the mount point is still what the
            // entry navigates to.
            Disk::new(
                Some(&label),
                &entry.mount_point,
                is_removable(&device),
                canonicalize_paths,
            )
        })
        .collect();
    Disks::new(disks)
}

/// Filesystem labels: `/dev/disk/by-label/<label>` points at the device.
fn device_labels() -> HashMap<PathBuf, String> {
    let mut labels = HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/dev/disk/by-label") {
        for entry in entries.flatten() {
            // udev encodes spaces and special characters.
            let label = entry.file_name().to_string_lossy().replace("\\x20", " ");
            if let Ok(device) = std::fs::canonicalize(entry.path()) {
                labels.entry(device).or_insert(label);
            }
        }
    }
    labels
}

/// Whether the disk behind `device` is removable (USB sticks, ...). Follows
/// device-mapper (LUKS) slaves down to the real disk; unknown means fixed.
fn is_removable(device: &Path) -> bool {
    let Some(name) = std::fs::canonicalize(device)
        .ok()
        .and_then(|path| path.file_name().map(|name| name.to_owned()))
    else {
        return false;
    };
    let mut block = PathBuf::from("/sys/class/block").join(name);
    // dm-0 -> slaves/sdb1 -> sdb1 (a few levels are plenty).
    for _ in 0..4 {
        let Ok(real) = std::fs::canonicalize(&block) else {
            return false;
        };
        let Ok(mut slaves) = std::fs::read_dir(real.join("slaves")) else {
            break;
        };
        let Some(Ok(slave)) = slaves.next() else {
            break;
        };
        block = PathBuf::from("/sys/class/block").join(slave.file_name());
    }
    let Ok(real) = std::fs::canonicalize(&block) else {
        return false;
    };
    // A partition sits under its disk: /sys/.../block/sdb/sdb1.
    let disk = if real.join("partition").exists() {
        real.parent().map(Path::to_path_buf).unwrap_or(real)
    } else {
        real
    };
    std::fs::read_to_string(disk.join("removable")).is_ok_and(|value| value.trim() == "1")
}

#[cfg(test)]
#[path = "../tests/ui/file_devices.rs"]
mod tests;
