//! Tests for `src/ui/file_devices`.
use super::*;

#[test]
fn mounts_keep_user_data_drives_and_drop_system_ones() {
    let mounts = "\
/dev/sdd2 / ext4 rw 0 0
/dev/sdd1 /boot vfat rw 0 0
proc /proc proc rw 0 0
/dev/sdb1 /media/keworld/DATA1 xfs rw 0 0
/dev/mapper/luks-drive /media/keworld/DATA2 xfs rw 0 0
/dev/sdc1 /run/media/keworld/ARCH_202608 vfat rw 0 0
tmpfs /tmp tmpfs rw 0 0
/dev/sdb1 /media/keworld/DATA1 xfs rw 0 0
";
    let points: Vec<String> = parse_mounts(mounts)
        .into_iter()
        .map(|entry| entry.mount_point.display().to_string())
        .collect();
    assert_eq!(
        points,
        vec![
            "/media/keworld/DATA1",
            "/media/keworld/DATA2",
            "/run/media/keworld/ARCH_202608",
        ]
    );
}

#[test]
fn mount_fields_are_unescaped_and_devices_show_only_the_label() {
    assert_eq!(unescape_mount("/media/My\\040Disk"), "/media/My Disk");
    let disk = Disk::new(
        Some("DATA1"),
        Path::new("/media/keworld/DATA1"),
        false,
        false,
    );
    assert_eq!(disk.display_name(), "DATA1");
    // The mount point is still what the entry navigates to.
    assert_eq!(disk.mount_point(), Path::new("/media/keworld/DATA1"));
    let entries = parse_mounts("/dev/sdb1 /mnt/My\\040Disk xfs rw 0 0\n");
    assert_eq!(entries[0].mount_point, PathBuf::from("/mnt/My Disk"));
}

#[test]
fn the_system_drive_is_never_a_user_mount() {
    for system in ["/", "/boot", "/boot/efi", "/home", "/var", "/usr"] {
        assert!(!is_user_mount(Path::new(system)), "{system}");
    }
    for user in [
        "/media/keworld/DATA1",
        "/run/media/keworld/USB",
        "/mnt/backup",
    ] {
        assert!(is_user_mount(Path::new(user)), "{user}");
    }
    // The root itself is not a drive entry.
    assert!(!is_user_mount(Path::new("/media")));
}
