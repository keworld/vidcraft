//! Rejection and install-command tests for the Linux root helper.
#![cfg(target_os = "linux")]

use std::fs;

use semver::Version;
use vidcraft_update::{helper, Kind};

// Fixture keypair used only by these tests; never used in production builds.
const KEY: &str = "RWRWSURDUkFGVIz0nLndLHYd2BxpDiRSxxQV/tFOgy9M95ywCX92cVj1";
const VALID_BODY: &str = r#"{"version": "0.12.0", "notes": "- Fixture release", "assets": {"windows": {"size": 4, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}, "deb": {"size": 4, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}, "arch": {"size": 4, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}}}"#;
const VALID_SIG: &str = "untrusted comment: signature from minisign test key\nRURWSURDUkFGVEkshgvvNKcDC57Tz6xCWxwLWCQnn/uf2t01369EX0UDQW9zjmVwrNGEQBoI8RayLJCLI9Jx577Grv/kRVCcvAs=\ntrusted comment: timestamp:1700000000\tfile:latest.json\tprehashed\n4vXX9/vyta835GdPyx8JRt00DZAonpdeECOmP6bSVbZafWNBaC9njTvwr4r0AOcxbHZoqrudYMCEeAj2vr77Ag==\n";
const OLD_BODY: &str = r#"{"version": "0.11.1", "notes": "- Fixture release", "assets": {"windows": {"size": 4, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}, "deb": {"size": 4, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}, "arch": {"size": 4, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}}}"#;
const OLD_SIG: &str = "untrusted comment: signature from minisign test key\nRURWSURDUkFGVNzPgKVoc4LroPkb3YXkxn16GYuzYmABctqTsd5PMw0yhuPwj6vCeGOyEF5HA/b0V4AcU1U82PM4xSElA0aHLwE=\ntrusted comment: timestamp:1700000000\tfile:latest.json\tprehashed\nrq321uBqya6OosGRhaV2WvEzv55O09ok03fg6KqnNrxngmKtAFjt69+fsvpAbMwr59YWX175KNoCbw7mJaHdDA==\n";
const BADHASH_BODY: &str = r#"{"version": "0.12.0", "notes": "- Fixture release", "assets": {"windows": {"size": 4, "sha256": "0000000000000000000000000000000000000000000000000000000000000000"}, "deb": {"size": 4, "sha256": "0000000000000000000000000000000000000000000000000000000000000000"}, "arch": {"size": 4, "sha256": "0000000000000000000000000000000000000000000000000000000000000000"}}}"#;
const BADHASH_SIG: &str = "untrusted comment: signature from minisign test key\nRURWSURDUkFGVEcUns62T1xL5ZV5Dzd66KMxvWGwbW8XJFo6p2jXoICngQyCLat0q9MgiNEI4i/DcCPGY12Mf9B+ZUSc+c0rJQI=\ntrusted comment: timestamp:1700000000\tfile:latest.json\tprehashed\n8PtgiVCB6QjdRL63lXxaAd5vrEEd+n3cx1I7IlLV7C3U8CBgvIBdcnIo4/3su6ojnWTjNkNqhpxd1Nq3NRW7BQ==\n";
const OVERSIZE_BODY: &str = r#"{"version": "0.12.0", "notes": "- Fixture release", "assets": {"windows": {"size": 5, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}, "deb": {"size": 5, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}, "arch": {"size": 5, "sha256": "94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}}}"#;
const OVERSIZE_SIG: &str = "untrusted comment: signature from minisign test key\nRURWSURDUkFGVEkkM9CSAUuCufVuQC4Pkw6WeJ3F4j70P17kED3PHpJVmNl0xzxQfYXfO7u+lCrBu/cifZmj6puS8aC5nWJ1Hgg=\ntrusted comment: timestamp:1700000000\tfile:latest.json\tprehashed\nKVVZTw3NEUPk5CI664BZxDwGGtAGUxdEBksTzpAxtnYTOHU4bNvfTI/LkdxUSqxSM9W+UUY6RLdr7bRaM5g7BQ==\n";

fn current() -> Version {
    Version::parse("0.11.1").unwrap()
}

fn source(dir: &std::path::Path, body: &str, sig: &str, pkg: &[u8]) {
    fs::write(dir.join("latest.json"), body).unwrap();
    fs::write(dir.join("latest.json.minisig"), sig).unwrap();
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
