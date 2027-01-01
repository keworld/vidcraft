//! Root-side staging logic for the Linux update helper. Kept in the library so
//! its rejection rules (signature, no downgrade, symlinks, size, hash) are
//! deterministically unit-testable without root privileges or polkit.

use std::{
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{bail, ensure, Context, Result};
use semver::Version;

use crate::{check_file, verify_with_key, Kind, Manifest, MAX_META, MAX_PACKAGE, SIGNATURE_NAME};

/// Copy a regular file without following symlinks, refusing anything larger
/// than `limit` bytes. The destination is created with `create_new`, so an
/// existing symlink at `to` cannot redirect the copy either.
pub fn take_regular(from: &Path, to: &Path, limit: u64) -> Result<()> {
    let input = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(from)
        .with_context(|| format!("không mở được {}", from.display()))?;
    ensure!(input.metadata()?.is_file(), "không phải file thường");
    let mut output = File::create_new(to)?;
    let copied = io::copy(&mut input.take(limit.saturating_add(1)), &mut output)?;
    ensure!(copied <= limit, "file vượt giới hạn kích thước");
    Ok(())
}

/// Verified package staged in a private root-owned temp directory.
pub struct Staged {
    pub dir: tempfile::TempDir,
    pub manifest: Manifest,
    pub package: PathBuf,
}

/// Verify the signed manifest, refuse downgrades, copy the package privately
/// and re-check its exact size and SHA-256 before any package-manager command.
///
/// `current` is the running helper's version (equal to the app version).
/// `key_b64` is the release public key; an empty key fails closed.
pub fn stage_in(
    source: &Path,
    current: &Version,
    key_b64: &str,
    kind: Kind,
    base: &Path,
) -> Result<Staged> {
    ensure!(
        !key_b64.is_empty(),
        "chưa cấu hình khóa công khai phát hành"
    );
    ensure!(kind != Kind::Windows, "helper chỉ dành cho Linux");
    let dir = tempfile::Builder::new()
        .prefix("vidcraft-")
        .tempdir_in(base)
        .context("không tạo được thư mục tạm")?;

    for name in ["latest.json", SIGNATURE_NAME] {
        take_regular(&source.join(name), &dir.path().join(name), MAX_META)?;
    }
    let manifest = verify_with_key(
        key_b64,
        &fs::read(dir.path().join("latest.json"))?,
        &fs::read_to_string(dir.path().join(SIGNATURE_NAME))?,
    )?;
    ensure!(
        manifest.version > *current,
        "không cho hạ cấp hoặc cài lại bản hiện tại"
    );

    let asset = manifest.asset(kind)?;
    ensure!(asset.size <= MAX_PACKAGE, "gói vượt giới hạn kích thước");
    let package = dir.path().join(kind.file_name());
    take_regular(&source.join(kind.file_name()), &package, asset.size)?;
    check_file(&package, asset)?;

    Ok(Staged {
        dir,
        manifest,
        package,
    })
}

/// Stage with the helper's production root temp directory.
pub fn stage(source: &Path, current: &Version, key_b64: &str) -> Result<Staged> {
    let kind = Kind::detect().context("không rõ loại bản cài")?;
    stage_in(source, current, key_b64, kind, Path::new("/var/tmp"))
}

/// Exact package-manager command for each Linux package kind (no `pacman -Sy`).
pub fn install_command(kind: Kind) -> Result<(&'static str, &'static [&'static str])> {
    match kind {
        Kind::Deb => Ok(("/usr/bin/apt-get", &["install", "-y"])),
        Kind::Arch => Ok(("/usr/bin/pacman", &["-U", "--noconfirm"])),
        Kind::Windows => bail!("chỉ dành cho Linux"),
    }
}

/// Install an already staged and verified package.
pub fn install_package(kind: Kind, package: &Path) -> Result<()> {
    let (program, args) = install_command(kind)?;
    let status = Command::new(program)
        .args(args)
        .arg(package)
        .env("DEBIAN_FRONTEND", "noninteractive")
        .status()
        .with_context(|| format!("không chạy được {program}"))?;
    ensure!(status.success(), "trình quản lý gói báo lỗi");
    Ok(())
}
