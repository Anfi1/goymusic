use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::fs;

fn doc(v: &str, data: &[u8]) -> String {
    let filename = feed::filename(v);
    let hash = STANDARD.encode(ring::digest::digest(&ring::digest::SHA512, data).as_ref());
    let size = data.len();
    format!("version: {v}\nfiles:\n  - url: {filename}\n    sha512: {hash}\n    size: {size}\npath: {filename}\nsha512: {hash}\nreleaseDate: '2027-01-01T00:00:00.000Z'\n")
}

#[test]
fn refreshed_release_replaces_stale_offer_and_verifies_cache_before_reuse() {
    let data = vec![42; 130_000];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(download::CACHE);
    let feed = doc("7.1.54", &data);
    let transfer = Transfer::default();
    let prepare =
        |fetch| download::prepare(dir.path(), &feed, "7.1.51", "7.1.52", &transfer, fetch);
    let fetch = |url: &str| {
        assert_eq!(
            url,
            format!(
                "https://github.com/Anfi1/goymusic/releases/download/v7.1.54/{}",
                feed::filename("7.1.54")
            )
        );
        Ok(&data[..])
    };
    fs::write(&path, vec![1; data.len()]).unwrap();
    let held = prepare(fetch).unwrap();
    assert!(matches!(held, Outcome::Ready(_)));
    assert_eq!(transfer.percent.load(Ordering::Relaxed), 100);
    assert_eq!(fs::read(&path).unwrap(), data);
    #[cfg(windows)]
    assert!(fs::write(&path, b"swap").is_err());
    drop(held);
    assert!(matches!(
        download::prepare(dir.path(), &feed, "7.1.51", "7.1.52", &transfer, no_request),
        Ok(Outcome::Ready(_))
    ));
}

fn no_request(_: &str) -> Result<&'static [u8], ()> {
    panic!("unexpected download")
}

#[test]
fn rollback_never_installs_a_withdrawn_or_older_version() {
    let dir = tempfile::tempdir().unwrap();
    let offer = |v: &str| {
        download::prepare(
            dir.path(),
            &doc(v, b"data"),
            "7.1.51",
            "7.1.54",
            &Transfer::default(),
            no_request,
        )
    };
    assert!(matches!(offer("7.1.53"), Ok(Outcome::Changed(v)) if v=="7.1.53"));
    assert!(matches!(offer("7.1.51"), Ok(Outcome::Current)));
    assert!(matches!(offer("7.1.50"), Ok(Outcome::Current)));
}

#[test]
fn partial_or_modified_package_never_replaces_cache() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(download::CACHE);
    fs::write(&path, b"previous").unwrap();
    for data in [b"sho".as_slice(), b"broken", b"toolong"] {
        assert!(download::prepare(
            dir.path(),
            &doc("7.1.52", b"actual"),
            "7.1.51",
            "7.1.52",
            &Transfer::default(),
            |_| Ok(data)
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"previous");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn cancellation_during_read_discards_the_partial_file() {
    struct Cancel<'a>(&'a Transfer);
    impl io::Read for Cancel<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.cancelled.store(true, Ordering::Release);
            buf[0] = 1;
            Ok(1)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let transfer = Transfer::default();
    assert!(download::prepare(
        dir.path(),
        &doc("7.1.52", &[1]),
        "7.1.51",
        "7.1.52",
        &transfer,
        |_| Ok(Cancel(&transfer))
    )
    .is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn rejects_ambiguous_external_or_unbounded_assets() {
    let s = doc("7.1.52", b"abc");
    assert!(feed::package(&s).is_ok());
    let (own, other) = if cfg!(feature = "standalone") {
        (
            "GoyMusic-Standalone-7.1.52.zip",
            "GoyMusic-Setup-7.1.52.exe",
        )
    } else {
        (
            "GoyMusic-Setup-7.1.52.exe",
            "GoyMusic-Standalone-7.1.52.zip",
        )
    };
    assert!(s.contains(own));
    for bad in [
        s.replace(own, other),
        s.replace("url: ", "url: https://example.invalid/"),
        s.replace("path: ", "path: ../"),
        s.replace("size: 3", "size: 0"),
        s.replace("size: 3", "size: 1099511627776"),
        s.replace("size: 3", "size: 3\n    size: 3"),
        s.replace("sha512: ", "sha512: --"),
        s.replace("files:", "files:\n  - url: extra.exe"),
    ] {
        assert!(feed::package(&bad).is_err());
    }
}

#[test]
#[ignore = "Проверяет публичный установщик GitHub без запуска"]
fn public_stable_download_only() {
    let agent = download::agent();
    let manifest = download::manifest(&agent).expect("manifest");
    let package = feed::package(&manifest).expect("stable package");
    let tmp = tempfile::tempdir().unwrap();
    let prepared = download::prepare(
        tmp.path(),
        &manifest,
        "0.0.0",
        "0.0.1",
        &Transfer::default(),
        |url| Ok(download::get(&agent, url)?.into_body().into_reader()),
    )
    .expect("download");
    assert!(matches!(prepared, download::Outcome::Ready(_)));
    println!("Verified {} {} bytes", package.filename, package.bytes);
}
