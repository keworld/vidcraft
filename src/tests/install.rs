//! Tests for `src/install.rs` command construction and exit mapping.
#[cfg(target_os = "linux")]
use std::path::PathBuf;

use super::*;

#[test]
fn pkexec_status_maps_success_cancel_and_failure() {
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    let package = Path::new("/tmp/vidcraft-update/vidcraft.deb");
    #[cfg(unix)]
    let (ok, cancel, fail) = (0, 126 << 8, 1 << 8);
    #[cfg(windows)]
    let (ok, cancel, fail) = (0u32, 126u32, 1u32);
    assert!(map_pkexec_status(ExitStatus::from_raw(ok), package).is_ok());
    let cancelled = map_pkexec_status(ExitStatus::from_raw(cancel), package).unwrap_err();
    assert_eq!(cancelled, "Bạn đã hủy xác thực");
    let failed = map_pkexec_status(ExitStatus::from_raw(fail), package).unwrap_err();
    assert!(failed.contains("/tmp/vidcraft-update/vidcraft.deb"));
}

#[cfg(target_os = "linux")]
fn fake_pkexec(exit_code: i32) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.path().join("args.log");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\nexit {exit_code}\n",
        log.display()
    );
    let pkexec = bin.join("pkexec");
    std::fs::write(&pkexec, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&pkexec, std::fs::Permissions::from_mode(0o755)).unwrap();
    (dir, pkexec, log)
}

#[cfg(target_os = "linux")]
#[test]
fn install_invokes_helper_with_package_dir_and_maps_exit_codes() {
    let (_dir, pkexec, log) = fake_pkexec(0);
    let helper = Path::new("/usr/lib/vidcraft/vidcraft-updater");
    let package = Path::new("/tmp/vidcraft-update/vidcraft.deb");
    assert!(install_with(Kind::Deb, package, pkexec.to_str().unwrap(), helper).is_ok());
    let args = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        args,
        "/usr/lib/vidcraft/vidcraft-updater\n/tmp/vidcraft-update\n"
    );

    let (_dir, pkexec, _) = fake_pkexec(126);
    assert_eq!(
        install_with(Kind::Arch, package, pkexec.to_str().unwrap(), helper).unwrap_err(),
        "Bạn đã hủy xác thực"
    );

    let (_dir, pkexec, _) = fake_pkexec(2);
    assert!(
        install_with(Kind::Deb, package, pkexec.to_str().unwrap(), helper)
            .unwrap_err()
            .contains("cài tay")
    );
    assert!(install_with(Kind::Windows, package, pkexec.to_str().unwrap(), helper).is_err());
}
