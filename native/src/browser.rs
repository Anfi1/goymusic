use iced::widget::image::Handle;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Browser {
    pub name: &'static str,
    pub path: PathBuf,
    pub icon: Option<Handle>,
    pub default: bool,
}

#[derive(Clone, Debug)]
pub enum Route {
    Integrated(Option<PathBuf>),
    External(PathBuf),
    Unavailable,
}

fn name(path: &Path) -> Option<&'static str> {
    Some(
        match path.file_name()?.to_str()?.to_ascii_lowercase().as_str() {
            "chrome.exe" => "Google Chrome",
            "brave.exe" => "Brave",
            "msedge.exe" => "Microsoft Edge",
            "vivaldi.exe" => "Vivaldi",
            "opera.exe" => "Opera",
            "zen.exe" => "Zen",
            "firefox.exe" => "Mozilla Firefox",
            "librewolf.exe" => "LibreWolf",
            _ => return None,
        },
    )
}

pub fn external(path: &Path) -> bool {
    matches!(name(path), Some("Zen" | "Mozilla Firefox" | "LibreWolf"))
}

fn classify(path: PathBuf) -> Route {
    if name(&path).is_none() {
        Route::Unavailable
    } else if external(&path) {
        Route::External(path)
    } else {
        Route::Integrated(Some(path))
    }
}

#[derive(Clone, Default)]
pub struct LoginAttempt {
    state: std::sync::Arc<std::sync::atomic::AtomicU8>,
    pub call: crate::catalog::CatalogCall,
}

impl LoginAttempt {
    pub fn cancel(&self) -> bool {
        use std::sync::atomic::Ordering;
        if self.state.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return false;
        }
        self.call.cancel();
        true
    }

    pub fn cancelled(&self) -> bool {
        self.state.load(std::sync::atomic::Ordering::Acquire) == 1
    }

    pub fn can_cancel(&self) -> bool {
        self.state.load(std::sync::atomic::Ordering::Acquire) == 0
    }

    pub fn begin_save(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.state.compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum DefaultChoice {
    System { name: &'static str, external: bool },
    Fallback { name: &'static str, external: bool },
    Unavailable,
}

impl DefaultChoice {
    pub fn external(self) -> bool {
        matches!(self, Self::System { external: true, .. } | Self::Fallback { external: true, .. })
    }
}

fn integrated_path(paths: Vec<PathBuf>) -> Option<PathBuf> {
    paths.into_iter().find(|p| name(p).is_some() && !external(p))
}

pub fn choices() -> (DefaultChoice, Option<PathBuf>) {
    #[cfg(windows)]
    {
        let default_path = windows::default_path();
        let paths = windows::paths(default_path.as_deref());
        let choice = match paths.first() {
            Some(path) => {
                let Some(name) = name(path) else { return (DefaultChoice::Unavailable, None); };
                let external = external(path);
                if Some(path) == default_path.as_ref() {
                    DefaultChoice::System { name, external }
                } else {
                    DefaultChoice::Fallback { name, external }
                }
            }
            None => DefaultChoice::Unavailable,
        };
        (choice, integrated_path(paths))
    }
    #[cfg(not(windows))]
    { (DefaultChoice::Unavailable, None) }
}

pub const CHOOSE_ID: &str = "settings.soundcloud.browser.choose";
pub const SIGN_IN_ID: &str = "settings.soundcloud.browser.sign-in";
pub const CANCEL_ID: &str = "settings.soundcloud.browser.cancel";

pub fn row_id(index: usize) -> iced::widget::Id {
    iced::widget::Id::from(format!("browser-choice-{index}"))
}

pub const LIST_ID: &str = "browser-list";

#[derive(Debug)]
pub struct Picker {
    pub started: std::time::Instant,
    pub entries: Option<Vec<Browser>>,
    pub focus: usize,
}

impl Picker {
    pub fn step(&mut self, forward: bool, tab: bool) {
        let n = self.entries.as_ref().map_or(0, Vec::len);
        let count = if tab { n + 1 } else { n.max(1) };
        self.focus = if forward { (self.focus + 1) % count } else { (self.focus + count - 1) % count };
    }
}

#[cfg(windows)]
fn installed_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        && path.is_absolute() && name(path).is_some() && path.is_file()
}

pub fn route(preferred: Option<PathBuf>) -> Route {
    #[cfg(windows)]
    {
        if let Some(path) = preferred {
            if installed_path(&path) {
                return classify(path);
            }
            return Route::Unavailable;
        }
        if let Some(path) = windows::default_path() {
            if name(&path).is_some() {
                return classify(path);
            }
        }
        windows::paths(None)
            .into_iter()
            .next()
            .map_or(Route::Unavailable, classify)
    }
    #[cfg(not(windows))]
    Route::Integrated(preferred)
}

pub fn installed() -> Vec<Browser> {
    #[cfg(windows)]
    {
        windows::installed()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

pub fn display_name(path: &Path) -> &str {
    name(path)
        .or_else(|| path.file_name().and_then(|n| n.to_str()))
        .unwrap_or("")
}

pub fn open_site(path: PathBuf) -> bool {
    if !external(&path) || !path.is_file() {
        return false;
    }
    std::process::Command::new(path)
        .arg("https://soundcloud.com/signin")
        .spawn()
        .is_ok()
}

#[cfg(any(windows, test))]
fn command_path(value: &str) -> Option<PathBuf> {
    let line = value.trim();
    let path = if let Some(start) = line.strip_prefix('"') {
        start.split_once('"')?.0
    } else {
        let end = line
            .as_bytes()
            .windows(4)
            .enumerate()
            .find(|(i, part)| {
                part.eq_ignore_ascii_case(b".exe")
                    && line
                        .as_bytes()
                        .get(i + 4)
                        .is_none_or(u8::is_ascii_whitespace)
            })?
            .0;
        &line[..end + 4]
    };
    (name(Path::new(path)).is_some() && !path.starts_with(r"\\")).then(|| path.into())
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        ffi::OsStr,
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        Graphics::Gdi::{
            DeleteObject, GetDC, GetDIBits, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
        },
        System::Registry::*,
        UI::{
            Shell::ExtractIconExW,
            WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO},
        },
    };

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain([0]).collect()
    }

    fn value(root: HKEY, path: &str, property: &str) -> Option<String> {
        let mut data = [0u16; 4096];
        let mut size = size_of_val(&data) as u32;
        let result = unsafe {
            RegGetValueW(
                root,
                wide(path).as_ptr(),
                wide(property).as_ptr(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                null_mut(),
                data.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if result != ERROR_SUCCESS {
            return None;
        }
        String::from_utf16(&data[..(size as usize / 2).saturating_sub(1)]).ok()
    }

    fn executable(root: HKEY, key: &str) -> Option<PathBuf> {
        let command = value(root, &format!(r"{}\shell\open\command", key), "")?;
        command_path(&command).filter(|path| installed_path(path))
    }

    pub(super) fn default_path() -> Option<PathBuf> {
        let program = value(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
            "ProgId",
        )?;
        executable(HKEY_CLASSES_ROOT, &program)
    }

    fn clients(root: HKEY, paths: &mut Vec<PathBuf>) {
        const CLIENTS: &str = r"Software\Clients\StartMenuInternet";
        unsafe {
            let mut key = null_mut();
            if RegOpenKeyExW(
                root,
                wide(CLIENTS).as_ptr(),
                0,
                KEY_ENUMERATE_SUB_KEYS,
                &mut key,
            ) != ERROR_SUCCESS
            {
                return;
            }
            for index in 0..128 {
                let mut data = [0u16; 256];
                let mut size = data.len() as u32;
                if RegEnumKeyExW(
                    key,
                    index,
                    data.as_mut_ptr(),
                    &mut size,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ) != ERROR_SUCCESS
                {
                    break;
                }
                let key_name = String::from_utf16_lossy(&data[..size as usize]);
                if let Some(path) = executable(root, &format!(r"{CLIENTS}\{key_name}")) {
                    paths.push(path);
                }
            }
            RegCloseKey(key);
        }
    }

    pub(super) fn paths(default_path: Option<&Path>) -> Vec<PathBuf> {
        let mut paths: Vec<_> = default_path.into_iter().map(Path::to_owned).collect();
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            clients(root, &mut paths);
            for file in [
                "chrome.exe",
                "zen.exe",
                "firefox.exe",
                "brave.exe",
                "msedge.exe",
                "vivaldi.exe",
                "opera.exe",
                "librewolf.exe",
            ] {
                if let Some(raw) = value(
                    root,
                    &format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{file}"),
                    "",
                ) {
                    if let Some(path) =
                        command_path(&raw).filter(|p| installed_path(p))
                    {
                        paths.push(path);
                    }
                }
            }
        }
        for var in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(dir) = std::env::var_os(var) {
                for relative in [
                    r"Google\Chrome\Application\chrome.exe",
                    r"BraveSoftware\Brave-Browser\Application\brave.exe",
                    r"Microsoft\Edge\Application\msedge.exe",
                    r"Zen Browser\zen.exe",
                    r"Mozilla Firefox\firefox.exe",
                ] {
                    let path = Path::new(&dir).join(relative);
                    if path.is_file() {
                        paths.push(path);
                    }
                }
            }
        }
        let mut names = std::collections::HashSet::new();
        paths.retain(|path| name(path).is_some_and(|name| names.insert(name)));
        paths.sort_by_key(|path| (Some(path.as_path()) != default_path, name(path)));
        paths
    }

    pub(super) fn installed() -> Vec<Browser> {
        let default_path = default_path();
        paths(default_path.as_deref()).into_iter().filter_map(|path| {
            Some(Browser {
                name: name(&path)?,
                icon: icon(&path),
                default: Some(&path) == default_path.as_ref(),
                path,
            })
        }).collect()
    }

    fn icon(path: &Path) -> Option<Handle> {
        unsafe {
            let mut handle = null_mut();
            if ExtractIconExW(wide(path).as_ptr(), 0, &mut handle, null_mut(), 1) != 1
                || handle.is_null()
            {
                return None;
            }
            let mut info = ICONINFO::default();
            let valid = GetIconInfo(handle, &mut info);
            DestroyIcon(handle);
            if valid == 0 {
                return None;
            }
            if !info.hbmMask.is_null() {
                DeleteObject(info.hbmMask);
            }
            if info.hbmColor.is_null() {
                return None;
            }
            let dc = GetDC(null_mut());
            let mut bitmap = BITMAPINFO::default();
            bitmap.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            let result = if !dc.is_null()
                && GetDIBits(
                    dc,
                    info.hbmColor,
                    0,
                    0,
                    null_mut(),
                    &mut bitmap,
                    DIB_RGB_COLORS,
                ) != 0
                && (1..=256).contains(&bitmap.bmiHeader.biWidth)
                && (1..=256).contains(&bitmap.bmiHeader.biHeight)
            {
                let width = bitmap.bmiHeader.biWidth as u32;
                let height = bitmap.bmiHeader.biHeight as u32;
                bitmap.bmiHeader.biHeight *= -1;
                bitmap.bmiHeader.biBitCount = 32;
                bitmap.bmiHeader.biCompression = 0;
                let mut pixels = vec![0u8; (width * height * 4) as usize];
                let lines = GetDIBits(
                    dc,
                    info.hbmColor,
                    0,
                    height,
                    pixels.as_mut_ptr().cast(),
                    &mut bitmap,
                    DIB_RGB_COLORS,
                );
                for rgba in pixels.chunks_exact_mut(4) {
                    rgba.swap(0, 2);
                }
                (lines == height as i32).then(|| Handle::from_rgba(width, height, pixels))
            } else {
                None
            };
            if !dc.is_null() {
                ReleaseDC(null_mut(), dc);
            }
            DeleteObject(info.hbmColor);
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_login_skips_site_only_browsers_and_keeps_default_priority() {
        let pick = |items: &[&str]| integrated_path(items.iter().map(PathBuf::from).collect());
        assert_eq!(pick(&["zen.exe", "brave.exe", "chrome.exe"]), Some("brave.exe".into()));
        assert_eq!(pick(&["chrome.exe", "brave.exe"]), Some("chrome.exe".into()));
        assert_eq!(pick(&["zen.exe", "firefox.exe", "unknown.exe"]), None);
    }

    #[test]
    fn login_cancel_is_shared_and_excludes_saving() {
        let attempt = LoginAttempt::default();
        let worker = attempt.clone();
        assert!(attempt.can_cancel());
        assert!(attempt.cancel());
        assert!(worker.cancelled());
        assert!(!worker.begin_save());
        assert!(!attempt.cancel());

        let next = LoginAttempt::default();
        assert!(next.begin_save());
        assert!(!next.can_cancel());
        assert!(!next.cancel());
        assert!(!next.cancelled());
    }

    #[test]
    fn browser_focus_wraps_without_leaving_the_dialog() {
        let entry = Browser { name: "Zen", path: "zen.exe".into(), default: true, icon: None };
        let mut picker = Picker {
            started: std::time::Instant::now(),
            entries: Some(vec![entry.clone(),entry]),
            focus: 0,
        };
        picker.step(false, true);
        assert_eq!(picker.focus, 2);
        picker.step(false, false);
        assert_eq!(picker.focus, 1);
        picker.step(true, false);
        assert_eq!(picker.focus, 0);
        picker.entries = None;
        picker.step(true, true);
        assert_eq!(picker.focus, 0);
    }

    #[test]
    fn resolves_registered_browser_commands_without_forwarding_switches() {
        assert_eq!(
            command_path(r#""C:/Program Files/Zen Browser/zen.exe" -osint -url "%1""#).unwrap(),
            Path::new("C:/Program Files/Zen Browser/zen.exe")
        );
        assert_eq!(
            command_path("C:/App Folder/Chrome.EXE -- %1").unwrap(),
            Path::new("C:/App Folder/Chrome.EXE")
        );
        assert!(command_path("cmd.exe /c start %1").is_none());
        assert!(command_path(r#"\\server\share\zen.exe"#).is_none());
        assert!(command_path(r#""C:/bad file.exe" "%1""#).is_none());
    }

    #[test]
    fn firefox_families_open_the_site_and_chromium_uses_the_integrated_flow() {
        for file in ["zen.exe", "firefox.exe", "librewolf.exe"] {
            assert!(matches!(classify(file.into()), Route::External(_)));
        }
        for file in [
            "chrome.exe",
            "brave.exe",
            "msedge.exe",
            "opera.exe",
            "vivaldi.exe",
        ] {
            assert!(matches!(classify(file.into()), Route::Integrated(Some(_))));
        }
    }
}
