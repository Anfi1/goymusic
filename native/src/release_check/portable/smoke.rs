use super::super::{download, feed, Transfer, VERSION};
use super::{tests::initial, APP, PREFIX};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs::{self, File},
    path::{Path, PathBuf},
};

mod desktop;

fn isolated(base: &Path) -> BTreeMap<&'static str, OsString> {
    let mut vars = BTreeMap::new();
    for key in [
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "PROCESSOR_IDENTIFIER",
        "GOYMUSIC_TEST_PACKAGE",
        "GOYMUSIC_EXPECTED_VERSION",
    ] {
        if let Some(value) = env::var_os(key) {
            vars.insert(key, value);
        }
    }
    let system = PathBuf::from(&vars["SYSTEMROOT"]);
    vars.insert(
        "PATH",
        env::join_paths([system.join("System32"), system]).unwrap(),
    );
    for (key, folder) in [
        ("TMP", "temp"),
        ("TEMP", "temp"),
        ("USERPROFILE", "home"),
        ("HOME", "home"),
        ("LOCALAPPDATA", "local"),
        ("APPDATA", "roaming"),
        ("GOYMUSIC_USER_DATA", "profile"),
        ("GOYMUSIC_ELECTRON_PROFILE", "empty-electron"),
    ] {
        let path = base.join(folder);
        fs::create_dir_all(&path).unwrap();
        vars.insert(key, path.into_os_string());
    }
    for (key, value) in [
        ("GOYMUSIC_ISOLATED_CHECK", "1"),
        ("GOYMUSIC_QA_NO_YANDEX", "1"),
        ("GOYMUSIC_NO_ACTIVATE", "1"),
        ("TOKIO_WORKER_THREADS", "4"),
        ("RAYON_NUM_THREADS", "4"),
        ("HTTP_PROXY", "http://127.0.0.1:1"),
        ("HTTPS_PROXY", "http://127.0.0.1:1"),
    ] {
        vars.insert(key, value.into());
    }
    let profile = base.join("local/GoyMusic-Native");
    fs::create_dir(&profile).unwrap();
    fs::write(profile.join("appearance.json"), br#"{"volume":0.0,"yandex_enabled":false,"soundcloud_enabled":false,"privacy":{"history":false,"mirror_likes":false}}"#).unwrap();
    let script = base.join("qa.txt");
    fs::write(&script, format!(
        "lang:en\nresize:1152x860\nwait:1600\npage:settings\nwait:600\nscroll_settings:9999\nwait:800\nscreenshot:{}\nperf_report:{}\nwait:600\nquit\n",
        base.join("settings.png").display(), base.join("result.json").display()
    )).unwrap();
    vars.insert("GOYMUSIC_QA_SCRIPT", script.into_os_string());
    vars
}

fn predecessor(package: &Path, doc: &str, target: &feed::Package) {
    let base = env::current_dir().unwrap();
    let root = super::install_dir().unwrap();
    assert_eq!(base.join("Goy Music").canonicalize().unwrap(), root);
    assert_eq!(fs::read(root.join("queue.sqlite3")).unwrap(), b"private");
    let cache = base.join("cache");
    fs::create_dir(&cache).unwrap();
    let transfer = Transfer::default();
    let state = download::prepare(&cache, doc, VERSION, &target.version, &transfer, |url| {
        assert_eq!(
            url,
            format!(
                "https://github.com/Anfi1/goymusic/releases/download/v{}/{}",
                target.version, target.filename
            )
        );
        File::open(package.join(&target.filename)).map_err(|_| ())
    })
    .unwrap();
    let download::Outcome::Ready(mut verified) = state else {
        panic!("no update")
    };
    verified.stage(&target.version, &transfer).unwrap();
    verified.launch().unwrap();
}

#[test]
#[ignore = "requires a new standalone archive from verify-standalone.ps1"]
fn generated_package_updates_and_starts() {
    assert_eq!(VERSION, "0.0.0");
    let package = PathBuf::from(env::var_os("GOYMUSIC_TEST_PACKAGE").unwrap());
    assert!(package.is_absolute());
    let doc = fs::read_to_string(package.join("latest-native.yml")).unwrap();
    let target = feed::package(&doc).unwrap();
    assert_eq!(
        target.version,
        env::var("GOYMUSIC_EXPECTED_VERSION").unwrap()
    );
    if let Some(name) = env::var_os("GOYMUSIC_CHECK_DESKTOP") {
        desktop::assert_private(&name);
        return predecessor(&package, &doc, &target);
    }

    // Копия тестового EXE имитирует предыдущую версию. После замены из ZIP
    // запускается обычный плеер с чистым профилем без тестовых модулей.
    let (temp, root) = initial();
    let base = temp.path();
    let exe = root.join(APP);
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();
    desktop::run(
        &exe,
        base,
        std::thread::current().name().unwrap(),
        isolated(base),
    )
    .unwrap();
    super::validate_dir(&root, &target.version).unwrap();
    assert_eq!(fs::read(root.join("queue.sqlite3")).unwrap(), b"private");
    assert!(!root.read_dir().unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(PREFIX)));
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(base.join("result.json")).unwrap()).unwrap();
    assert_eq!(report["page"], "Settings");
    assert_eq!(report["volume"].as_f64(), Some(0.0));
    assert_eq!(report["sc_connected"], false);
    assert_eq!(report["yt_connected"], false);
    for key in ["queue_count", "library_count", "sc_import_count"] {
        assert_eq!(report[key], 0, "unexpected profile data in {key}");
    }
    let image = base.join("settings.png");
    let frame = image::open(&image).unwrap().into_luma8();
    assert!(frame.width() >= 1024 && frame.height() >= 700);
    assert!(
        frame.iter().filter(|&&c| c > 150).count() > 1000,
        "blank settings frame"
    );
    fs::copy(image, package.join("settings.png")).unwrap();
}
