use std::{
    env,
    ffi::OsString,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

fn nonempty_env(name: &str) -> Option<OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

fn electron_path(explicit: Option<OsString>, appdata: Option<OsString>) -> Option<PathBuf> {
    explicit
        .map(PathBuf::from)
        .or_else(|| appdata.map(|path| PathBuf::from(path).join("GoyMusic")))
}

pub(crate) fn electron_dir() -> Option<PathBuf> {
    electron_path(
        nonempty_env("GOYMUSIC_ELECTRON_PROFILE"),
        nonempty_env("APPDATA"),
    )
}

fn missing(path: &Path) -> bool {
    path.is_absolute()
        && matches!(fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
}

fn missing_all(root: &Path, names: &[&str]) -> bool {
    names.iter().all(|name| missing(&root.join(name)))
}

fn no_google_source(user_data: &Path, electron: Option<&Path>) -> bool {
    const FILES: &[&str] = &["browser.json", "oauth.json"];
    missing_all(user_data, FILES) && electron.is_none_or(|root| missing_all(root, FILES))
}

fn google_electron_dir() -> Option<PathBuf> {
    let explicit = nonempty_env("GOYMUSIC_ELECTRON_PROFILE");
    let appdata = if nonempty_env("GOYMUSIC_USER_DATA").is_none() {
        nonempty_env("APPDATA")
    } else {
        None
    };
    electron_path(explicit, appdata)
}

pub(crate) fn can_skip_load_auth(user_data: &Path) -> bool {
    no_google_source(user_data, google_electron_dir().as_deref())
}

fn browser_root<'a>(local: &'a Path, electron: Option<&'a Path>) -> Option<&'a Path> {
    // При любой неопределенности в локальном профиле выбор оставляем штатному загрузчику.
    let root = if no_google_source(local, None) { electron? } else { local };
    (root.is_absolute() && root.join("browser.json").is_file()).then_some(root)
}

pub(crate) fn google_browser_root(user_data: &Path) -> Option<PathBuf> {
    browser_root(user_data, google_electron_dir().as_deref()).map(Path::to_path_buf)
}

fn no_yandex_source(
    user_data: &Path,
    native_token: Option<&Path>,
    electron: Option<&Path>,
) -> bool {
    if let Some(path) = native_token {
        if !path.is_absolute() {
            return false;
        }
        match fs::symlink_metadata(path) {
            // Пустой нативный файл фиксирует явный выход и блокирует миграцию.
            Ok(metadata) => return metadata.is_file() && metadata.len() == 0,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return false,
        }
        if electron.is_some_and(|root| !missing(&root.join("yandex.json"))) {
            return false;
        }
    }
    missing(&user_data.join("yandex.json"))
}

pub(crate) fn can_skip_yandex_auth_status(user_data: &Path, native_token: Option<&Path>) -> bool {
    no_yandex_source(user_data, native_token, electron_dir().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_electron_path_overrides_appdata_without_disk_checks() {
        let explicit = PathBuf::from("fixture-explicit");
        let appdata = OsString::from("fixture-appdata");
        assert_eq!(
            electron_path(
                Some(explicit.clone().into_os_string()),
                Some(appdata.clone())
            ),
            Some(explicit),
        );
        assert_eq!(
            electron_path(None, Some(appdata.clone())),
            Some(PathBuf::from(appdata).join("GoyMusic")),
        );
        assert_eq!(electron_path(None, None), None);
    }

    #[test]
    fn browser_priority_matches_worker_even_with_two_profiles() {
        let local = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let pick = || browser_root(local.path(), Some(other.path()));
        assert_eq!(pick(), None);
        fs::File::create(other.path().join("browser.json")).unwrap();
        assert_eq!(browser_root(local.path(), None), None);
        assert_eq!(pick(), Some(other.path()));
        fs::File::create(local.path().join("oauth.json")).unwrap();
        assert_eq!(pick(), None);
        fs::File::create(local.path().join("browser.json")).unwrap();
        assert_eq!(pick(), Some(local.path()));
        assert_eq!(browser_root(Path::new("relative"), Some(other.path())), None);
    }

    #[test]
    fn google_auth_considers_both_profile_roots() {
        let native = tempfile::tempdir().unwrap();
        let electron = tempfile::tempdir().unwrap();
        assert!(no_google_source(native.path(), Some(electron.path())));
        fs::File::create(electron.path().join("oauth.json")).unwrap();
        assert!(!no_google_source(native.path(), Some(electron.path())));
        assert!(no_google_source(native.path(), None));
        fs::File::create(native.path().join("browser.json")).unwrap();
        assert!(!no_google_source(native.path(), None));
    }

    #[test]
    fn yandex_empty_native_marker_blocks_migration_only_when_applicable() {
        let native = tempfile::tempdir().unwrap();
        let electron = tempfile::tempdir().unwrap();
        let marker = native.path().join("fixture.txt");
        assert!(no_yandex_source(
            native.path(),
            Some(&marker),
            Some(electron.path())
        ));
        fs::File::create(electron.path().join("yandex.json")).unwrap();
        assert!(!no_yandex_source(
            native.path(),
            Some(&marker),
            Some(electron.path())
        ));
        assert!(no_yandex_source(native.path(), None, Some(electron.path())));
        fs::File::create(&marker).unwrap();
        assert!(no_yandex_source(
            native.path(),
            Some(&marker),
            Some(electron.path())
        ));
        fs::write(&marker, b"fixture").unwrap();
        assert!(!no_yandex_source(native.path(), Some(&marker), None));
        fs::File::create(native.path().join("yandex.json")).unwrap();
        assert!(!no_yandex_source(native.path(), None, None));
    }

    #[test]
    fn relative_paths_keep_python_resolution() {
        let relative = Path::new("fixture-relative");
        assert!(!no_google_source(relative, None));
        assert!(!no_yandex_source(relative, Some(relative), None));
    }
}
