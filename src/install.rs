//! OS-level commands for the update flow: F8 manual fallback and the actual
//! Windows / Linux package installation (spec §5.3, §6, §7).
//!
//! On Linux the GUI never runs as root: `pkexec` invokes the root helper with
//! the directory containing the verified package; the helper re-verifies
//! everything before calling apt/pacman.

use std::{path::Path, process::Command};
#[cfg(any(target_os = "linux", test))]
use std::process::ExitStatus;

use vidcraft_update::Kind;

/// Open the public GitHub Releases page in the user's browser (F8).
pub fn open_releases() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let result = Command::new("cmd")
        .args(["/C", "start", "", vidcraft_update::RELEASES])
        .spawn();
    #[cfg(target_os = "linux")]
    let result = Command::new("xdg-open")
        .arg(vidcraft_update::RELEASES)
        .spawn();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let result = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "unsupported platform",
    ));
    result
        .map(|_| ())
        .map_err(|e| format!("không mở được trang Releases: {e}"))
}

/// Map the `pkexec` exit status to a user-facing message.
/// `126` is pkexec's authentication cancellation code.
#[cfg(any(target_os = "linux", test))]
pub fn map_pkexec_status(status: ExitStatus, package: &Path) -> Result<(), String> {
    match status.code() {
        Some(0) => Ok(()),
        Some(126) => Err("Bạn đã hủy xác thực".to_string()),
        _ => Err(format!(
            "Không cài được. Hãy cài tay gói tại {}",
            package.display()
        )),
    }
}

/// Windows: launch the Inno Setup installer silently. It waits for the app to
/// exit, replaces it, and relaunches it as the original user (`/RELAUNCH=1`).
#[cfg(target_os = "windows")]
pub fn install(kind: Kind, package: &Path) -> Result<(), String> {
    if kind != Kind::Windows {
        return Err("bộ cài Windows chỉ áp dụng cho bản Windows".to_string());
    }
    Command::new(package)
        .args([
            "/SP-",
            "/SILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/RELAUNCH=1",
        ])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Không chạy được bộ cài: {e}"))
}

/// Linux: ask polkit to run the root helper on the staged package directory.
/// `pkexec` blocks until installation finishes, so this must run on a worker.
#[cfg(target_os = "linux")]
pub fn install(kind: Kind, package: &Path) -> Result<(), String> {
    install_with(
        kind,
        package,
        "pkexec",
        Path::new("/usr/lib/vidcraft/vidcraft-updater"),
    )
}

/// Injectable command variant for deterministic tests (fake `pkexec` / helper).
#[cfg(target_os = "linux")]
pub fn install_with(kind: Kind, package: &Path, pkexec: &str, helper: &Path) -> Result<(), String> {
    if kind == Kind::Windows {
        return Err("helper Linux chỉ áp dụng cho bản deb/arch".to_string());
    }
    let dir = package
        .parent()
        .ok_or_else(|| "đường dẫn gói không hợp lệ".to_string())?;
    let status = Command::new(pkexec)
        .arg(helper)
        .arg(dir)
        .status()
        .map_err(|e| format!("Không chạy được pkexec: {e}"))?;
    map_pkexec_status(status, package)
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn install(_kind: Kind, _package: &Path) -> Result<(), String> {
    Err("nền tảng không hỗ trợ cập nhật tự động".to_string())
}

/// Called after a successful install: Windows installer already relaunched the
/// app; Linux starts the newly installed `/usr/bin/vidcraft` before the old
/// window closes.
pub fn relaunch_after_install(kind: Kind) -> Result<(), String> {
    if kind == Kind::Windows {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("/usr/bin/vidcraft")
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Không khởi động lại VidCraft: {e}"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = kind;
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests/install.rs"]
mod tests;
