use super::*;
use serde_json::{json, Value};
use std::io::Write;
use tempfile::NamedTempFile;

const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn release(tag: &str, draft: bool, prerelease: bool) -> GitHubRelease {
    serde_json::from_value(json!({
        "tag_name": tag,
        "draft": draft,
        "prerelease": prerelease,
        "body": null,
        "published_at": "2026-11-21T03:00:00Z",
    }))
    .unwrap()
}

#[test]
fn stable_and_beta_use_semver_precedence() {
    let releases = || {
        vec![
            release("v1.1.0", false, false),
            release("v2.0.0-alpha.1", false, true),
            release("v9.0.0", true, false),
            release("v1.0.0+other", false, false),
            release("v1.2.0-beta.9", false, true),
            release("v1.2.0-beta.10", false, true),
            release("v5.0.0", false, true),
            release("v0.9.0", false, false),
            release("2026.11.21-nightly", false, true),
            release("nightly", false, false),
        ]
    };
    let current = Version::parse("1.0.0+local").unwrap();
    let stable = select_release(releases(), &current, Channel::Stable).unwrap();
    assert_eq!(stable.tag, "v1.1.0");
    assert_eq!(stable.published_at.as_deref(), Some("2026-11-21T03:00:00Z"));
    assert_eq!(stable.url, format!("{RELEASES_URL}/tag/v1.1.0"));
    let beta = select_release(releases(), &current, Channel::Beta).unwrap();
    assert_eq!(beta.tag, "v1.2.0-beta.10");
    assert!(select_release(
        vec![release("v1.0.0+other", false, false)],
        &current,
        Channel::Stable,
    )
    .is_none());
}

#[test]
fn stable_final_release_upgrades_a_beta() {
    let current = Version::parse("1.2.0-beta.10").unwrap();
    let release = select_release(
        vec![
            release("v1.2.0", false, false),
            release("v1.2.0-beta.11", false, true),
        ],
        &current,
        Channel::Beta,
    )
    .unwrap();
    assert_eq!(release.tag, "v1.2.0");
}

#[test]
fn redirect_fallback_is_limited_to_velmiras_stable_tags() {
    let current = Version::parse("1.0.2").unwrap();
    let relative = "/sakucyber/Velmira/releases/tag/v1.0.3";
    let release = redirect_release(relative, &current).unwrap().unwrap();
    assert_eq!(release.tag, "v1.0.3");
    assert!(release.assets.is_empty());
    assert!(redirect_release(RELEASES_URL, &current).unwrap().is_none());
    for tag in ["v1.0.2", "v0.9.0", "v1.1.0-beta.1"] {
        let url = format!("{RELEASES_URL}/tag/{tag}");
        assert!(redirect_release(&url, &current).unwrap().is_none());
    }
    for url in [
        "https://example.org/sakucyber/Velmira/releases/tag/v1.0.3",
        "https://github.com/sakucyber/Velmira-old/releases/tag/v1.0.3",
        "https://github.com/sakucyber/Velmira/releases/tag/v1.0.3?anything=1",
    ] {
        assert!(matches!(
            redirect_release(url, &current),
            Err(Error::InvalidRedirect)
        ));
    }
}

fn asset(name: &str, digest: Option<&str>) -> Value {
    json!({"name": name, "size": 3, "state": "uploaded", "digest": digest})
}

fn release_with_assets(notes: &str, assets: Vec<Value>) -> Release {
    let wire: GitHubRelease = serde_json::from_value(json!({
        "tag_name": "v1.2.0",
        "draft": false,
        "prerelease": false,
        "body": notes,
        "assets": assets,
    }))
    .unwrap();
    wire.into_release(Version::parse("1.2.0").unwrap())
}

#[test]
fn packages_match_operating_system_architecture_and_format() {
    use Arch::*;
    use Platform::*;

    let windows_zip = "Velmira-Native-1.2.0-windows-amd64-portable.zip";
    let linux_image = "Velmira-Native-v1.2.0-linux-x86_64.AppImage";
    let assets = [
        "windows-amd64.msi",
        windows_zip,
        "windows-386.zip",
        "windows-arm64.zip",
        "windows-arm64.zip.sha256",
        "linux-i686.AppImage",
        linux_image,
        "linux-amd64.deb",
        "linux-amd64.pkg.tar.zst",
        "linux-aarch64.tar.gz",
        "macos-universal.dmg",
        "macos-aarch64.zip",
        "android-universal.apk",
        "android-arm64-v8a.apk",
        "Velmira-Native-9.0.0-linux-armv7.tar.gz",
    ];
    let release = release_with_assets("", assets.map(|name| asset(name, None)).to_vec());
    let pick = |target| release.asset_for(target).map(|asset| asset.name.as_str());
    for (target, expected) in [
        (Target::new(Windows, X64), windows_zip),
        (
            Target::new(Windows, X64).with_format(PackageFormat::Msi),
            "windows-amd64.msi",
        ),
        (Target::new(Windows, X86), "windows-386.zip"),
        (Target::new(Windows, Arm64), "windows-arm64.zip"),
        (Target::new(Linux, X64), linux_image),
        (
            Target::new(Linux, X64).with_format(PackageFormat::Deb),
            "linux-amd64.deb",
        ),
        (
            Target::new(Linux, X64).with_format(PackageFormat::ArchLinux),
            "linux-amd64.pkg.tar.zst",
        ),
        (Target::new(Linux, X86), "linux-i686.AppImage"),
        (Target::new(Linux, Arm64), "linux-aarch64.tar.gz"),
        (Target::new(MacOs, Arm64), "macos-aarch64.zip"),
        (Target::new(MacOs, X64), "macos-universal.dmg"),
        (Target::new(Android, Arm64), "android-arm64-v8a.apk"),
        (Target::new(Android, Arm32), "android-universal.apk"),
    ] {
        assert_eq!(pick(target), Some(expected));
    }
    assert_eq!(pick(Target::new(Android, X86)), None);
    assert_eq!(pick(Target::new(Windows, Arm32)), None);
    assert_eq!(pick(Target::new(Linux, Arm32)), None);
}

#[test]
fn published_digest_takes_priority_and_invalid_metadata_fails_closed() {
    let safe = "windows-amd64.zip";
    let bad = "windows-arm64.zip";
    let fallback = "linux-amd64.AppImage";
    let conflict = "linux-arm64.tar.gz";
    let no_hash = "windows-386.zip";
    let different = "7".repeat(64);
    let notes = format!(
        "### SHA256\n```text\n{different}  {safe}\n{ABC_SHA256}  *{fallback}\n{ABC_SHA256} {bad}\n{ABC_SHA256}  {conflict}\n{different}  {conflict}\n```"
    );
    let digest = format!("sha256:{ABC_SHA256}");
    let release = release_with_assets(
        &notes,
        vec![
            asset(safe, Some(&digest)),
            asset(fallback, None),
            asset(bad, Some("malformed")),
            asset(conflict, None),
            asset(no_hash, None),
            asset("../../../faux.zip", None),
            json!({"name": "linux-i686.AppImage", "size": 3, "state": "starter"}),
        ],
    );
    assert_eq!(release.assets.len(), 5);
    let mut file = NamedTempFile::new().unwrap();
    file.write_all(b"abc").unwrap();
    for expected in [safe, fallback] {
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == expected)
            .unwrap();
        assert_eq!(
            asset.url,
            format!("{RELEASES_URL}/download/v1.2.0/{expected}")
        );
        assert_eq!(asset.sha256(), Some(ABC_SHA256));
        asset.verify(file.path()).unwrap();
    }
    for expected in [bad, conflict] {
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == expected)
            .unwrap();
        assert!(matches!(
            asset.verify(file.path()),
            Err(Error::InvalidChecksum)
        ));
    }
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == no_hash)
        .unwrap();
    assert!(matches!(
        asset.verify(file.path()),
        Err(Error::MissingChecksum)
    ));
}

#[test]
fn checksum_rejects_corruption_and_malformed_hashes() {
    let mut file = NamedTempFile::new().unwrap();
    file.write_all(b"abc").unwrap();
    verify_file(file.path(), &ABC_SHA256.to_uppercase()).unwrap();
    file.write_all(b"!").unwrap();
    assert!(matches!(
        verify_file(file.path(), ABC_SHA256),
        Err(Error::ChecksumMismatch)
    ));
    assert!(matches!(
        verify_file(file.path(), "abc"),
        Err(Error::InvalidChecksum)
    ));
    assert!(matches!(
        verify_file(file.path(), &"o".repeat(64)),
        Err(Error::InvalidChecksum)
    ));
}
