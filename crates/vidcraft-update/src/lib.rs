//! Shared auto-update logic: release identity, manifest verification, HTTPS fetch
//! and package download. Intentionally free of libmpv/egui so the Linux root
//! helper can link this crate without pulling in the GUI or playback stack.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::tls::{RootCerts, TlsConfig};

/// Public GitHub Releases endpoint (single source of truth for release identity).
pub const RELEASES: &str = "https://github.com/keworld/vidcraft/releases";

/// Minisign public key for stable releases (line 2 of `vidcraft-release.pub`).
///
/// The matching private key stays outside the repo/offline. Verification fails
/// closed for signatures made with any other key.
pub const PUBLIC_KEY: &str = "U0x4r4YrAGQmY24RX2LzX485M6kvHCPVf+/JpYDUzYuDgQlS3rKyvcfY";

pub const MAX_META: u64 = 1 << 20;
pub const MAX_PACKAGE: u64 = 1 << 30;

#[cfg(target_os = "linux")]
pub mod helper;

const CHUNK: usize = 64 * 1024;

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

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub size: u64,
    pub sha256: String,
}

impl Asset {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "SHA-256 không hợp lệ trong manifest"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub version: Version,
    #[serde(default)]
    pub notes: String,
    assets: HashMap<String, Asset>,
}

impl Manifest {
    pub fn asset(&self, kind: Kind) -> Result<&Asset> {
        self.assets
            .get(kind.key())
            .context("manifest thiếu gói cho nền tảng này")
    }

    /// Any declared asset, for displaying a size when the installed kind is
    /// unknown (e.g. `cargo run`, where F8 prevents automatic installation).
    pub fn first_asset(&self) -> Option<&Asset> {
        self.assets.values().next()
    }
}

#[derive(Clone, Debug)]
pub struct Release {
    pub manifest: Manifest,
    body: Vec<u8>,
    signature: String,
}

impl Release {
    /// Raw signed manifest bytes and signature, for the Linux root helper.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn signature(&self) -> &str {
        &self.signature
    }

    /// Construct a release from already-verified parts (for tests / helpers).
    pub fn from_parts(manifest: Manifest, body: Vec<u8>, signature: String) -> Self {
        Self {
            manifest,
            body,
            signature,
        }
    }
}

/// Verify a signed manifest against an explicit public key (unit-test fixtures).
pub fn verify_with_key(key_b64: &str, body: &[u8], signature: &str) -> Result<Manifest> {
    ensure!(body.len() as u64 <= MAX_META, "manifest quá lớn");
    let key = PublicKey::from_base64(key_b64).context("khóa công khai không hợp lệ")?;
    let sig = Signature::decode(signature).context("chữ ký không hợp lệ")?;
    key.verify(body, &sig, false)
        .context("xác minh chữ ký manifest thất bại")?;
    let manifest: Manifest = serde_json::from_slice(body).context("manifest JSON không hợp lệ")?;
    for asset in manifest.assets.values() {
        asset.validate()?;
    }
    Ok(manifest)
}

/// Verify a signed manifest against the embedded stable release public key.
pub fn verify(body: &[u8], signature: &str) -> Result<Manifest> {
    ensure!(
        !PUBLIC_KEY.is_empty(),
        "chưa cấu hình khóa công khai phát hành; từ chối cập nhật"
    );
    verify_with_key(PUBLIC_KEY, body, signature)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .build()
        .into()
}

fn get_small(name: &str) -> Result<Vec<u8>> {
    agent()
        .get(format!("{RELEASES}/latest/download/{name}"))
        .config()
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .call()
        .with_context(|| format!("không tải được {name}"))?
        .body_mut()
        .with_config()
        .limit(MAX_META)
        .read_to_vec()
        .with_context(|| format!("{name} vượt giới hạn hoặc đọc thất bại"))
}

/// Fetch and verify the latest release manifest over HTTPS.
pub fn fetch() -> Result<Release> {
    ensure!(
        !PUBLIC_KEY.is_empty(),
        "chưa cấu hình khóa công khai phát hành; từ chối cập nhật"
    );
    let body = get_small("latest.json")?;
    let signature =
        String::from_utf8(get_small("latest.json.minisig")?).context("chữ ký không phải UTF-8")?;
    let manifest = verify(&body, &signature)?;
    Ok(Release {
        manifest,
        body,
        signature,
    })
}

/// Check exact size and SHA-256 of a downloaded package.
pub fn check_file(path: &Path, asset: &Asset) -> Result<()> {
    asset.validate()?;
    let mut file = File::open(path)?;
    ensure!(
        file.metadata()?.len() == asset.size,
        "sai kích thước gói (kỳ vọng {} byte)",
        asset.size
    );
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    ensure!(
        format!("{:x}", hasher.finalize()) == asset.sha256,
        "sai SHA-256 gói"
    );
    Ok(())
}

/// Stream a bounded response into a writer, enforcing the declared size and
/// reporting whole-percent progress only when the percentage changes.
fn write_stream<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    asset: &Asset,
    mut progress: impl FnMut(u8),
) -> Result<()> {
    ensure!(
        asset.size > 0 && asset.size <= MAX_PACKAGE,
        "kích thước gói bất thường"
    );
    let mut buf = vec![0u8; CHUNK];
    let (mut done, mut last) = (0u64, 0u8);
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        done = done
            .checked_add(n as u64)
            .context("kích thước tải vượt quá u64")?;
        ensure!(done <= asset.size, "gói lớn hơn khai báo");
        writer.write_all(&buf[..n])?;
        let percent = (done * 100 / asset.size) as u8;
        if percent != last {
            last = percent;
            progress(percent);
        }
    }
    ensure!(done == asset.size, "gói ngắn hơn khai báo");
    Ok(())
}

/// Download the verified package into `dir` as `download.part`, check it and
/// rename it to the fixed asset name alongside the signed manifest.
pub fn download(
    release: &Release,
    kind: Kind,
    dir: &Path,
    progress: impl FnMut(u8),
) -> Result<PathBuf> {
    let asset = release.manifest.asset(kind)?;
    fs::create_dir_all(dir)?;

    let url = format!(
        "{RELEASES}/download/v{}/{}",
        release.manifest.version,
        kind.file_name()
    );
    let part = dir.join("download.part");
    let mut response = agent()
        .get(url)
        .config()
        .timeout_global(Some(Duration::from_secs(900)))
        .build()
        .call()
        .context("không tải được gói cập nhật")?;
    let mut reader = response.body_mut().as_reader();
    let mut file = File::create(&part)?;
    let result = write_stream(&mut reader, &mut file, asset, progress);
    drop(file);
    result?;
    check_file(&part, asset)?;

    let target = dir.join(kind.file_name());
    fs::rename(&part, &target)?;
    fs::write(dir.join("latest.json"), &release.body)?;
    fs::write(dir.join("latest.json.minisig"), &release.signature)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixture keypair generated for unit tests only; never used by production builds.
    const TEST_KEY: &str = "RWRWSURDUkFGVAFpRe/Yg3zlqIjSQV6kjkh5Ai2PWElXM2eXbas4zJNE";
    const TEST_BODY: &str = "{\n  \"version\": \"0.12.0\",\n  \"notes\": \"- Fixture release\",\n  \"assets\": {\n    \"windows\": {\n      \"size\": 4,\n      \"sha256\": \"94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2\"\n    },\n    \"deb\": {\n      \"size\": 4,\n      \"sha256\": \"94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2\"\n    },\n    \"arch\": {\n      \"size\": 4,\n      \"sha256\": \"94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2\"\n    }\n  }\n}";
    const TEST_SIG: &str = "untrusted comment: signature from minisign test key\nRURWSURDUkFGVG/EedFJKizpZQZhfx1+wFkBQGFmsd4yRWo5JC2kSoL2pnIYvIOukpfwqvhB2jVtBuKPJuEhTZx2C96pf0WwYQE=\ntrusted comment: timestamp:1700000000\tfile:latest.json\tprehashed\n4DKEO+rcCo+gmiL4HY+BYvQKM/f45s/bVwPGWjC8AMKwX3KEeGxai+qJyTUbWbKgH0wcYHkB3tH/p2LvoHchDQ==\n";

    fn fixture_release() -> Release {
        let manifest = verify_with_key(TEST_KEY, TEST_BODY.as_bytes(), TEST_SIG).unwrap();
        Release {
            manifest,
            body: TEST_BODY.as_bytes().to_vec(),
            signature: TEST_SIG.to_string(),
        }
    }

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
            assert_eq!(
                Kind::detect_kind_file(&file),
                expected,
                "content={content:?}"
            );
        }
        assert_eq!(Kind::detect_kind_file(&dir.join("missing")), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn release_identity_is_https_and_limits_are_set() {
        assert!(RELEASES.starts_with("https://github.com/keworld/vidcraft/releases"));
        assert_eq!(MAX_META, 1 << 20);
        assert_eq!(MAX_PACKAGE, 1 << 30);
        // The stable release key is embedded. Fixtures signed with the test key
        // must not verify under it, and malformed input must fail closed.
        assert!(!PUBLIC_KEY.is_empty());
    }

    #[test]
    fn verify_accepts_valid_signed_manifest_and_rejects_tampering() {
        let manifest = verify_with_key(TEST_KEY, TEST_BODY.as_bytes(), TEST_SIG).unwrap();
        assert_eq!(manifest.version, Version::parse("0.12.0").unwrap());
        assert_eq!(manifest.notes, "- Fixture release");
        assert_eq!(manifest.asset(Kind::Arch).unwrap().size, 4);

        let tampered = TEST_BODY.replace("0.12.0", "0.99.0");
        assert!(verify_with_key(TEST_KEY, tampered.as_bytes(), TEST_SIG).is_err());
        assert!(verify_with_key(TEST_KEY, TEST_BODY.as_bytes(), "not a signature").is_err());
        // Wrong key (crate doc vector) must be rejected due to key id mismatch.
        let other = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        assert!(verify_with_key(other, TEST_BODY.as_bytes(), TEST_SIG).is_err());
    }

    #[test]
    fn production_verify_rejects_fixture_signed_with_other_key() {
        assert!(!PUBLIC_KEY.is_empty());
        assert!(verify(TEST_BODY.as_bytes(), TEST_SIG).is_err());
        assert!(verify(b"not json", "not a signature").is_err());
    }

    #[test]
    fn check_file_accepts_exact_payload_and_rejects_size_or_hash_mismatch() {
        let release = fixture_release();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vidcraft.deb");
        fs::write(&file, b"TEST").unwrap();
        check_file(&file, release.manifest.asset(Kind::Deb).unwrap()).unwrap();

        fs::write(&file, b"TEST!").unwrap();
        assert!(check_file(&file, release.manifest.asset(Kind::Deb).unwrap()).is_err());
        fs::write(&file, b"WXYZ").unwrap();
        assert!(check_file(&file, release.manifest.asset(Kind::Deb).unwrap()).is_err());
    }

    #[test]
    fn write_stream_enforces_size_and_reports_monotonic_percent() {
        let asset = Asset {
            size: 4,
            sha256: "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2".to_string(),
        };
        struct ByteReader<'a>(&'a [u8]);
        impl Read for ByteReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() || buf.is_empty() {
                    return Ok(0);
                }
                buf[0] = self.0[0];
                self.0 = &self.0[1..];
                Ok(1)
            }
        }

        let mut out = Vec::new();
        let mut seen = Vec::new();
        write_stream(&mut ByteReader(b"TEST"), &mut out, &asset, |p| seen.push(p)).unwrap();
        assert_eq!(out, b"TEST");
        assert_eq!(seen, vec![25, 50, 75, 100]);

        out.clear();
        assert!(write_stream(&mut io::Cursor::new(b"TOO LONG"), &mut out, &asset, |_| {}).is_err());
        out.clear();
        assert!(write_stream(&mut io::Cursor::new(b"AB"), &mut out, &asset, |_| {}).is_err());
        let zero = Asset {
            size: 0,
            ..asset.clone()
        };
        assert!(write_stream(&mut io::Cursor::new(b""), &mut out, &zero, |_| {}).is_err());
    }
}
