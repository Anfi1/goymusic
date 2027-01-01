use std::path::Path;

#[cfg(not(windows))]
pub(crate) fn open_browser(_: &Path) -> Option<std::fs::File> {
    None
}

#[cfg(windows)]
pub(crate) use windows::open_browser;

#[cfg(not(windows))]
pub(crate) fn scope(_: &Path) -> Option<String> {
    None
}

#[cfg(windows)]
pub(crate) fn scope(dir: &Path) -> Option<String> {
    let interface = match std::env::var("GOYMUSIC_DIRECT_IFINDEX") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(std::env::VarError::NotUnicode(_)) => return None,
    };
    windows::format_scope(dir, &interface)
}

#[cfg(windows)]
mod windows {
    use std::{
        fs::{self, OpenOptions},
        mem::{size_of, MaybeUninit},
        os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        },
        path::Path,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        Storage::FileSystem::{
            FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
        },
    };

    #[derive(PartialEq, Eq)]
    struct Stamp {
        id: u128,
        mtime_ns: i128,
        size: u64,
    }

    fn stamp(path: &Path) -> Option<Option<Stamp>> {
        let opened = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path);
        let file = match opened {
            Ok(file) => file,
            Err(error)
                if matches!(
                    error.raw_os_error().map(|code| code as u32),
                    Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
                ) =>
            {
                return Some(None);
            }
            Err(_) => return None,
        };
        from_file(&file).map(Some)
    }

    pub(crate) fn open_browser(dir: &Path) -> Option<fs::File> {
        let path = dir.join("browser.json");
        let file = OpenOptions::new()
            .read(true)
            .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .ok()?;
        if Some(from_file(&file)?) != stamp(&path)? {
            return None;
        }
        Some(file)
    }

    fn from_file(file: &fs::File) -> Option<Stamp> {
        let handle = file.as_raw_handle();
        let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        let mut id = MaybeUninit::<FILE_ID_INFO>::uninit();
        unsafe {
            if GetFileInformationByHandle(handle, info.as_mut_ptr()) == 0
                || GetFileInformationByHandleEx(
                    handle,
                    FileIdInfo,
                    id.as_mut_ptr().cast(),
                    size_of::<FILE_ID_INFO>() as u32,
                ) == 0
            {
                return None;
            }
            let info = info.assume_init();
            if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
            {
                return None;
            }
            let id = u128::from_le_bytes(id.assume_init().FileId.Identifier);
            if id == 0 {
                return None;
            }
            let mtime = pair(
                info.ftLastWriteTime.dwHighDateTime,
                info.ftLastWriteTime.dwLowDateTime,
            );
            // FILETIME измеряется интервалами по 100 нс с 1601 года.
            let mtime_ns = (i128::from(mtime) - 116_444_736_000_000_000) * 100;
            let size = pair(info.nFileSizeHigh, info.nFileSizeLow);
            Some(Stamp { id, mtime_ns, size })
        }
    }

    fn pair(high: u32, low: u32) -> u64 {
        u64::from(high) << 32 | u64::from(low)
    }

    fn repr(value: Option<Stamp>) -> String {
        match value {
            Some(Stamp { id, mtime_ns, size }) => format!("({id}, {mtime_ns}, {size})"),
            None => "None".to_owned(),
        }
    }

    pub(super) fn format_scope(dir: &Path, interface: &str) -> Option<String> {
        if !interface.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let dir_info = fs::symlink_metadata(dir).ok()?;
        if !dir_info.is_dir() || dir_info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        let browser_path = dir.join("browser.json");
        let oauth_path = dir.join("oauth.json");
        let browser = stamp(&browser_path)?;
        let oauth = stamp(&oauth_path)?;
        if browser != stamp(&browser_path)? || oauth != stamp(&oauth_path)? {
            return None;
        }
        Some(format!(
            "['{interface}', {}, {}]",
            repr(browser),
            repr(oauth)
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn python_scope_repr_for_missing_paths_and_interface() {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(
                format_scope(dir.path(), "").as_deref(),
                Some("['', None, None]")
            );
            assert_eq!(
                format_scope(dir.path(), "003").as_deref(),
                Some("['003', None, None]")
            );
            assert!(format_scope(dir.path(), "3'4").is_none());
            assert!(format_scope(&dir.path().join("missing"), "").is_none());
        }

        #[test]
        fn python_scope_tracks_file_size_mtime_and_identity() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("browser.json");
            fs::write(&path, b"{}").unwrap();
            let original = stamp(&path).unwrap().unwrap();
            assert_eq!(original.size, 2);
            let opened = open_browser(dir.path()).unwrap();
            assert!(from_file(&opened).unwrap() == original);
            drop(opened);
            assert_eq!(
                format_scope(dir.path(), "7").unwrap(),
                format!("['7', ({}, {}, 2), None]", original.id, original.mtime_ns)
            );
            fs::write(&path, b"null").unwrap();
            assert_eq!(stamp(&path).unwrap().unwrap().size, 4);
            fs::rename(&path, dir.path().join("old.json")).unwrap();
            fs::write(&path, b"{}").unwrap();
            assert_ne!(stamp(&path).unwrap().unwrap().id, original.id);
            fs::create_dir(dir.path().join("oauth.json")).unwrap();
            assert!(format_scope(dir.path(), "").is_none());
        }
    }
}
