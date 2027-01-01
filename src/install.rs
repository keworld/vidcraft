//! OS-level commands for the update flow (F8 manual fallback; package install
//! is added in the install phase).

use std::{path::Path, process::Command};

use vidcraft_update::{Kind, Release};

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

/// Install a verified, downloaded package. The real OS-specific commands are
/// introduced in the install phase; until then this fails closed so no partial
/// installer can be run (P2 ends at `Ready`).
pub fn install(_dir: &Path, _kind: Kind, _release: &Release) -> Result<(), String> {
    Err("trình cài đặt chưa được kích hoạt; hãy cài thủ công từ trang Releases".to_string())
}
