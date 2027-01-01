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
use base64::{engine::general_purpose::STANDARD, Engine as _};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use slh_dsa::{Sha2_128s, Signature as SlhSignature, VerifyingKey};
use ureq::tls::{RootCerts, TlsConfig};

/// Public GitHub Releases endpoint (single source of truth for release identity).
pub const RELEASES: &str = "https://github.com/keworld/vidcraft/releases";

/// Minisign 2 SLH-DSA public key for stable releases (line 2 of `vidcraft-release.pub`).
///
/// The matching private key stays outside the repo/offline. Verification fails
/// closed for signatures made with any other key or algorithm.
pub const PUBLIC_KEY: &str = "U0x4r4YrAGQmY24RX2LzX485M6kvHCPVf+/JpYDUzYuDgQlS3rKyvcfY";

/// Default minisign 2 signature file name for `latest.json` (SLH-DSA).
pub const SIGNATURE_NAME: &str = "latest.json.minisig2";

pub const MAX_META: u64 = 1 << 20;
pub const MAX_PACKAGE: u64 = 1 << 30;

const KEY_ALG: &[u8; 2] = b"SL";
const SLH_CONTEXT: &[u8] = b"minisign";
const KEYNUM_LEN: usize = 8;
const PUBKEY_LEN: usize = 2 + KEYNUM_LEN + 32;
const SLH_SIG_LEN: usize = 7856;
const SIG_STRUCT_LEN: usize = 2 + KEYNUM_LEN + SLH_SIG_LEN;
const UNTRUSTED_PREFIX: &str = "untrusted comment: ";
const TRUSTED_PREFIX: &str = "trusted comment: ";
const MAX_UNTRUSTED_LEN: usize = 1024;
const MAX_TRUSTED_LEN: usize = 8192 - TRUSTED_PREFIX.len() - 2;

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

/// Verify a minisign 2 SLH-DSA-SHA2-128s signature over `body` and its trusted
/// comment, using an explicit standard-base64 public key.
///
/// Minisign 2 signs `SHA-256(body) || trusted_comment` with context `"minisign"`;
/// the trusted comment is covered by the signature (no separate global sig).
fn verify_signature(key_b64: &str, body: &[u8], signature: &str) -> Result<()> {
    let pubkey = STANDARD
        .decode(key_b64)
        .context("khóa công khai không phải base64 hợp lệ")?;
    ensure!(
        pubkey.len() == PUBKEY_LEN && &pubkey[..2] == KEY_ALG,
        "khóa công khai không phải SLH-DSA/minisign 2"
    );
    let key = VerifyingKey::<Sha2_128s>::try_from(&pubkey[2 + KEYNUM_LEN..])
        .context("khóa công khai SLH-DSA không hợp lệ")?;

    let mut lines = signature.split('\n');
    let untrusted = lines.next().unwrap_or_default().trim_end_matches('\r');
    ensure!(
        untrusted.starts_with(UNTRUSTED_PREFIX) && untrusted.len() <= MAX_UNTRUSTED_LEN,
        "comment chữ ký không hợp lệ"
    );
    let sig_line = lines.next().context("thiếu chữ ký")?.trim_end_matches('\r');
    let sig_struct = STANDARD
        .decode(sig_line)
        .context("chữ ký không phải base64 hợp lệ")?;
    ensure!(
        sig_struct.len() == SIG_STRUCT_LEN && &sig_struct[..2] == KEY_ALG,
        "chữ ký không phải SLH-DSA/minisign 2"
    );
    ensure!(
        sig_struct[2..2 + KEYNUM_LEN] == pubkey[2..2 + KEYNUM_LEN],
        "mã khóa trong chữ ký không khớp khóa công khai"
    );

    let trusted_line = lines
        .next()
        .context("thiếu trusted comment")?
        .trim_end_matches('\r');
    ensure!(
        trusted_line.starts_with(TRUSTED_PREFIX),
        "trusted comment không hợp lệ"
    );
    let trusted = &trusted_line[TRUSTED_PREFIX.len()..];
    ensure!(
        trusted.len() <= MAX_TRUSTED_LEN
            && trusted
                .bytes()
                .all(|b| b == b'\t' || (0x20..=0x7e).contains(&b)),
        "trusted comment chứa ký tự không in được hoặc quá dài"
    );
    if let Some(extra) = lines.next() {
        ensure!(
            extra.is_empty() && lines.next().is_none(),
            "chữ ký có dòng thừa"
        );
    }

    let mut message = Vec::with_capacity(32 + trusted.len());
    message.extend_from_slice(&Sha256::digest(body));
    message.extend_from_slice(trusted.as_bytes());
    let sig = SlhSignature::<Sha2_128s>::try_from(&sig_struct[2 + KEYNUM_LEN..])
        .context("chữ ký SLH-DSA không hợp lệ")?;
    key.try_verify_with_context(&message, SLH_CONTEXT, &sig)
        .context("xác minh chữ ký manifest thất bại")?;
    Ok(())
}

/// Verify a signed manifest against an explicit public key (unit-test fixtures).
pub fn verify_with_key(key_b64: &str, body: &[u8], signature: &str) -> Result<Manifest> {
    ensure!(body.len() as u64 <= MAX_META, "manifest quá lớn");
    verify_signature(key_b64, body, signature)?;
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
        String::from_utf8(get_small(SIGNATURE_NAME)?).context("chữ ký không phải UTF-8")?;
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
    fs::write(dir.join(SIGNATURE_NAME), &release.signature)?;
    Ok(target)
}

#[cfg(test)]
#[path = "../tests/common/fixtures.rs"]
mod fixtures;

#[cfg(test)]
mod tests {
    use super::*;
    use fixtures::{KEY as TEST_KEY, VALID_BODY as TEST_BODY, VALID_SIG as TEST_SIG};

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
        assert_eq!(SIGNATURE_NAME, "latest.json.minisig2");
        assert_eq!(MAX_META, 1 << 20);
        assert_eq!(MAX_PACKAGE, 1 << 30);
        let pubkey = STANDARD.decode(PUBLIC_KEY).unwrap();
        assert_eq!(pubkey.len(), PUBKEY_LEN);
        assert_eq!(&pubkey[..2], KEY_ALG);
        // The stable minisign 2 SLH-DSA release key is embedded. Fixtures signed
        // with the test key must not verify under it, and malformed input fails closed.
        assert_ne!(PUBLIC_KEY, TEST_KEY);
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
        assert!(verify_with_key(TEST_KEY, &vec![b'x'; (MAX_META + 1) as usize], TEST_SIG).is_err());
        // Wrong key (production key) must be rejected due to key id mismatch.
        assert!(verify_with_key(PUBLIC_KEY, TEST_BODY.as_bytes(), TEST_SIG).is_err());
        // Legacy Ed25519 key is rejected; only SLH-DSA/minisign 2 is accepted.
        let ed25519 = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        assert!(verify_with_key(ed25519, TEST_BODY.as_bytes(), TEST_SIG).is_err());
    }

    #[test]
    fn verify_rejects_modified_trusted_comment_and_extra_lines() {
        let modified = TEST_SIG.replace("timestamp:1700000000", "timestamp:1700000001");
        assert!(verify_with_key(TEST_KEY, TEST_BODY.as_bytes(), &modified).is_err());
        let extra = format!("{TEST_SIG}extra line\n");
        assert!(verify_with_key(TEST_KEY, TEST_BODY.as_bytes(), &extra).is_err());
        let no_trusted = TEST_SIG.lines().take(2).collect::<Vec<_>>().join("\n") + "\n";
        assert!(verify_with_key(TEST_KEY, TEST_BODY.as_bytes(), &no_trusted).is_err());
    }

    #[test]
    fn production_verify_rejects_fixture_signed_with_other_key() {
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
