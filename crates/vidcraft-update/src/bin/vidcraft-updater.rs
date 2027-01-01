//! Linux root helper installed at `/usr/lib/vidcraft/vidcraft-updater` and
//! invoked through `pkexec`. Re-verifies the signed manifest and package in a
//! root-private temp directory before handing it to apt/pacman.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::{path::Path, process::ExitCode};

    use semver::Version;
    use vidcraft_update::{helper, Kind, PUBLIC_KEY};

    let source = match std::env::args_os().nth(1) {
        Some(arg) => Path::new(&arg).to_path_buf(),
        None => {
            eprintln!("vidcraft-updater: thiếu thư mục gói");
            return ExitCode::from(1);
        }
    };
    let current: Version = match env!("CARGO_PKG_VERSION").parse() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("vidcraft-updater: phiên bản không hợp lệ: {e}");
            return ExitCode::from(1);
        }
    };
    let kind = match Kind::detect() {
        Some(k) => k,
        None => {
            eprintln!("vidcraft-updater: không rõ loại bản cài");
            return ExitCode::from(1);
        }
    };
    let staged = match helper::stage(&source, &current, PUBLIC_KEY) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("vidcraft-updater: từ chối gói: {e:#}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = helper::install_package(kind, &staged.package) {
        eprintln!("vidcraft-updater: cài đặt thất bại: {e:#}");
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}

#[cfg(not(target_os = "linux"))]
fn main() {}
