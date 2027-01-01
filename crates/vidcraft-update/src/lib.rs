//! Shared auto-update logic: release identity, manifest verification, HTTPS fetch
//! and package download. Intentionally free of libmpv/egui so the Linux root
//! helper can link this crate without pulling in the GUI or playback stack.

use std::{fs, path::Path};

/// Public GitHub Releases endpoint (single source of truth for release identity).
pub const RELEASES: &str = "https://github.com/keworld/vidcraft/releases";

/// Minisign public key for stable releases (line 2 of `vidcraft.pub`).
///
/// Empty until the maintainer generates the release keypair. Verification fails
/// closed while empty: no unsigned or test-key package can ever be installed.
pub const PUBLIC_KEY: &str = "";

pub const MAX_META: u64 = 1 << 20;
pub const MAX_PACKAGE: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Windows,
    Deb,
    Arch,
}

impl Kind {
    /// Fixed asset name; never read from the manifest (prevents path traversal).
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Windows => "vidcraft-setup.exe",
            Self::Deb => "vidcraft.deb",
            Self::Arch => "vidcraft.pkg.tar.zst",
        }
    }

    /// Key of this platform inside `latest.json`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Deb => "deb",
            Self::Arch => "arch",
        }
    }

    /// Detect the installed package kind. `None` for builds not installed from a
    /// package (e.g. `cargo run`), which must trigger the manual-install fallback.
    pub fn detect() -> Option<Self> {
        if cfg!(windows) {
            let exe = std::env::current_exe().ok()?;
            return exe
                .with_file_name("unins000.exe")
                .exists()
                .then_some(Self::Windows);
        }
        if cfg!(target_os = "linux") {
            return Self::detect_kind_file(Path::new("/usr/share/vidcraft/install-kind"));
        }
        None
    }

    fn detect_kind_file(path: &Path) -> Option<Self> {
        match fs::read_to_string(path).ok()?.trim() {
            "deb" => Some(Self::Deb),
            "arch" => Some(Self::Arch),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_asset_names_match_release_contract() {
        assert_eq!(Kind::Windows.file_name(), "vidcraft-setup.exe");
        assert_eq!(Kind::Deb.file_name(), "vidcraft.deb");
        assert_eq!(Kind::Arch.file_name(), "vidcraft.pkg.tar.zst");
    }

    #[test]
    fn manifest_keys_match_release_contract() {
        assert_eq!(Kind::Windows.key(), "windows");
        assert_eq!(Kind::Deb.key(), "deb");
        assert_eq!(Kind::Arch.key(), "arch");
    }

    #[test]
    fn kind_file_detection_is_exact() {
        let dir = std::env::temp_dir().join(format!("vidcraft-update-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("install-kind");
        for (content, expected) in [
            ("deb\n", Some(Kind::Deb)),
            ("arch", Some(Kind::Arch)),
            ("rpm", None),
            ("", None),
        ] {
            fs::write(&file, content).unwrap();
            assert_eq!(Kind::detect_kind_file(&file), expected, "content={content:?}");
        }
        assert_eq!(Kind::detect_kind_file(&dir.join("missing")), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn release_identity_is_https_and_limits_are_set() {
        assert!(RELEASES.starts_with("https://github.com/keworld/vidcraft/releases"));
        assert_eq!(MAX_META, 1 << 20);
        assert_eq!(MAX_PACKAGE, 1 << 30);
        // Fail closed until the stable keypair is configured.
        assert!(PUBLIC_KEY.is_empty());
    }
}
