//! Rejection and install-command tests for the Linux root helper.
#![cfg(target_os = "linux")]

use std::fs;

use semver::Version;
use vidcraft_update::{helper, Kind, SIGNATURE_NAME};

#[path = "common/fixtures.rs"]
mod fixtures;
use fixtures::{
    BADHASH_BODY, BADHASH_SIG, KEY, OLD_BODY, OLD_SIG, OVERSIZE_BODY, OVERSIZE_SIG, VALID_BODY,
    VALID_SIG,
};

fn current() -> Version {
    Version::parse("0.11.1").unwrap()
}

fn source(dir: &std::path::Path, body: &str, sig: &str, pkg: &[u8]) {
    fs::write(dir.join("latest.json"), body).unwrap();
    fs::write(dir.join(SIGNATURE_NAME), sig).unwrap();
    fs::write(dir.join("vidcraft.deb"), pkg).unwrap();
}

#[test]
fn valid_package_is_staged_in_private_temp_dir() {
    let src = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    source(src.path(), VALID_BODY, VALID_SIG, b"TEST");
    let staged = helper::stage_in(src.path(), &current(), KEY, Kind::Deb, base.path()).unwrap();
    assert_eq!(staged.manifest.version, Version::parse("0.12.0").unwrap());
    assert_eq!(fs::read(&staged.package).unwrap(), b"TEST");
    assert_eq!(staged.package.file_name().unwrap(), "vidcraft.deb");
}

#[test]
fn helper_rejects_empty_key_downgrade_bad_signature_and_wrong_hash() {
    let src = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();

    source(src.path(), VALID_BODY, VALID_SIG, b"TEST");
    assert!(helper::stage_in(src.path(), &current(), "", Kind::Deb, base.path()).is_err());
    assert!(helper::stage_in(src.path(), &current(), KEY, Kind::Windows, base.path()).is_err());
    // Equal version is also a downgrade attempt (no reinstall / no downgrade).
    let equal = Version::parse("0.12.0").unwrap();
    assert!(helper::stage_in(src.path(), &equal, KEY, Kind::Deb, base.path()).is_err());

    let tampered = VALID_BODY.replace("0.12.0", "0.13.0");
    fs::write(src.path().join("latest.json"), tampered).unwrap();
    assert!(helper::stage_in(src.path(), &current(), KEY, Kind::Deb, base.path()).is_err());

    source(src.path(), OLD_BODY, OLD_SIG, b"TEST");
    assert!(helper::stage_in(src.path(), &current(), KEY, Kind::Deb, base.path()).is_err());

    source(src.path(), BADHASH_BODY, BADHASH_SIG, b"TEST");
    assert!(helper::stage_in(src.path(), &current(), KEY, Kind::Deb, base.path()).is_err());

    fs::write(src.path().join("vidcraft.deb"), b"WXYZ").unwrap();
    assert!(helper::stage_in(src.path(), &current(), KEY, Kind::Deb, base.path()).is_err());
}

#[test]
fn helper_rejects_oversize_and_symlinks() {
    let src = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    source(src.path(), VALID_BODY, VALID_SIG, b"TEST");
    assert!(helper::take_regular(
        &src.path().join("latest.json"),
        &base.path().join("copy.json"),
        4,
    )
    .is_err());

    // Package larger than the declared size is rejected before installation.
    source(src.path(), OVERSIZE_BODY, OVERSIZE_SIG, b"TEST");
    assert!(helper::stage_in(src.path(), &current(), KEY, Kind::Deb, base.path()).is_err());
    source(src.path(), VALID_BODY, VALID_SIG, b"TOO LONG");
    assert!(helper::stage_in(src.path(), &current(), KEY, Kind::Deb, base.path()).is_err());

    // Symlinked package is refused (O_NOFOLLOW + is_file check on metadata).
    fs::remove_file(src.path().join("vidcraft.deb")).unwrap();
    let target = src.path().join("payload");
    fs::write(&target, b"TEST").unwrap();
    std::os::unix::fs::symlink(&target, src.path().join("vidcraft.deb")).unwrap();
    assert!(helper::stage_in(src.path(), &current(), KEY, Kind::Deb, base.path()).is_err());
}

#[test]
fn package_manager_commands_match_spec_and_never_full_upgrade() {
    assert_eq!(
        helper::install_command(Kind::Deb).unwrap(),
        ("/usr/bin/apt-get", &["install", "-y"][..])
    );
    assert_eq!(
        helper::install_command(Kind::Arch).unwrap(),
        ("/usr/bin/pacman", &["-U", "--noconfirm"][..])
    );
    assert!(helper::install_command(Kind::Windows).is_err());
}
