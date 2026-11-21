use super::*;
use crate::RELEASES_URL;
use std::fs;

const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn asset() -> Asset {
    Asset {
        name: "windows-amd64.zip".into(),
        url: format!("{RELEASES_URL}/download/v1.2.0/windows-amd64.zip"),
        size: 3,
        sha256: Some(ABC_SHA256.into()),
    }
}

#[test]
fn asset_metadata_requires_digest_size_and_repository_route() {
    assert!(asset().can_download());
    assert!(!Asset {
        sha256: None,
        ..asset()
    }
    .can_download());
    assert!(!Asset {
        size: MAX_ASSET_BYTES + 1,
        ..asset()
    }
    .can_download());
    assert!(!Asset { size: 0, ..asset() }.can_download());
    assert!(!Asset {
        name: "not-this-asset.zip".into(),
        ..asset()
    }
    .can_download());
    for url in [
        "http://github.com/sakucyber/Velmira/releases/download/v1.2.0/windows-amd64.zip",
        "https://github.com/sakucyber/Velmira-old/releases/download/v1.2.0/windows-amd64.zip",
        "https://github.com/sakucyber/Velmira/releases/download/v1.2.0/windows-amd64.zip?q=1",
        "https://user@github.com/sakucyber/Velmira/releases/download/v1.2.0/windows-amd64.zip",
        "https://github.com:8443/sakucyber/Velmira/releases/download/v1.2.0/windows-amd64.zip",
        "https://github.com/sakucyber/Velmira/releases/download/v1.2.0/%2Fwindows-amd64.zip",
    ] {
        assert!(
            !Asset {
                url: url.into(),
                ..asset()
            }
            .can_download(),
            "{url}"
        );
    }
}

#[test]
fn redirect_cannot_leave_github_asset_cdn() {
    let base = Url::parse(&asset().url).unwrap();
    assert!(redirect_url(
        &base,
        "https://release-assets.githubusercontent.com/github-production-release-asset/1/key?s=secret",
    )
    .is_ok());
    for allowed in [
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
    ] {
        let location =
            format!("https://{allowed}/github-production-release-asset-2e65be/1/key?s=secret");
        assert!(redirect_url(&base, &location).is_ok());
    }
    for disallowed in [
        "http://release-assets.githubusercontent.com/github-production-release-asset-2e65be/1/key",
        "https://release-assets.githubusercontent.com.example.org/github-production-release-asset-2e65be/1/key",
        "https://avatars.githubusercontent.com/github-production-release-asset-2e65be/1/key",
        "https://release-assets.githubusercontent.com/github-production-release-asset-2e65be/1/key#fragment",
        "https://release-assets.githubusercontent.com:8443/github-production-release-asset-2e65be/1/key",
        "/sakucyber/Velmira-old/releases/download/v1.2.0/windows-amd64.zip",
        "https://release-assets.githubusercontent.com/private/other",
    ] {
        assert!(matches!(redirect_url(&base, disallowed), Err(Error::InvalidRedirect)), "{disallowed}");
    }
}

#[test]
fn verified_transfer_is_staged_and_reports_progress() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("download.zip");
    let mut staged = stage(&output).unwrap();
    let mut progress = Vec::new();
    transfer(
        b"abc".as_slice(),
        &mut staged,
        3,
        ABC_SHA256,
        |done, total| {
            progress.push((done, total));
            assert!(!output.exists());
        },
    )
    .unwrap();
    assert_eq!(progress, [(0, 3), (3, 3)]);
    publish(staged, &output).unwrap();
    assert_eq!(fs::read(&output).unwrap(), b"abc");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn transfer_rejects_bad_length_or_checksum_and_cleans_up() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("download.zip");
    for (source, expected) in [(b"ab".as_slice(), 2), (b"abcd", 4)] {
        let mut staged = stage(&output).unwrap();
        let result = transfer(source, &mut staged, 3, ABC_SHA256, |_, _| {});
        assert!(
            matches!(result, Err(Error::SizeMismatch { expected: 3, actual }) if actual == expected)
        );
    }
    {
        let mut staged = stage(&output).unwrap();
        let result = transfer(b"foo".as_slice(), &mut staged, 3, ABC_SHA256, |_, _| {});
        assert!(matches!(result, Err(Error::ChecksumMismatch)));
    }
    assert!(!output.exists());
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
fn competing_publish_preserves_existing_file() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("download.zip");
    let mut staged = stage(&output).unwrap();
    transfer(b"abc".as_slice(), &mut staged, 3, ABC_SHA256, |_, _| {}).unwrap();
    fs::write(&output, b"existing").unwrap();
    assert!(
        matches!(publish(staged, &output), Err(Error::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
    );
    assert!(
        matches!(asset().download(&output, |_, _| {}), Err(Error::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
    );
    assert_eq!(fs::read(&output).unwrap(), b"existing");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}
