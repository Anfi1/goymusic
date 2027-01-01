use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{JobObjects::*, StationsAndDesktops::*, Threading::*};

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

struct Desktop(HDESK);

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe { CloseDesktop(self.0) };
    }
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(super) fn assert_private(expected: &OsStr) {
    let mut name = [0u16; 128];
    let mut written = 0;
    unsafe {
        check(GetUserObjectInformationW(
            GetThreadDesktop(GetCurrentThreadId()),
            UOI_NAME,
            name.as_mut_ptr().cast(),
            size_of_val(&name) as u32,
            &mut written,
        ))
        .unwrap();
    }
    assert_eq!(&name[..written as usize / 2], wide(expected));
}

pub(super) fn run(
    exe: &Path,
    directory: &Path,
    test: &str,
    mut env: BTreeMap<&str, OsString>,
) -> io::Result<()> {
    let name = format!(
        "GoyMusicTest-{}",
        directory.file_name().unwrap().to_string_lossy()
    );
    let mut desktop = wide(&name);
    env.insert("GOYMUSIC_CHECK_DESKTOP", name.into());
    let mut block = Vec::new();
    for (key, value) in env {
        block.extend(key.encode_utf16());
        block.push(b'=' as u16);
        block.extend(wide(value));
    }
    block.push(0);
    let mut args = wide(format!("{} --ignored --exact {test}", super::APP));
    // Создаем отдельный рабочий стол без переключения фокуса. Процесс обновления
    // должен попасть в задачу до старта, чтобы его потомок не пережил таймаут.
    unsafe {
        let handle = CreateDesktopW(desktop.as_ptr(), null(), null(), 0, 0x000f01ff, null());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let _desktop = Desktop(handle);
        let handle = CreateJobObjectW(null(), null());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        check(SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;

        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        check(CreateProcessW(
            wide(exe).as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            block.as_ptr().cast(),
            wide(directory).as_ptr(),
            &startup,
            &mut info,
        ))?;
        let process = OwnedHandle::from_raw_handle(info.hProcess);
        let thread = OwnedHandle::from_raw_handle(info.hThread);
        if let Err(e) = check(AssignProcessToJobObject(
            job.as_raw_handle(),
            process.as_raw_handle(),
        )) {
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(e);
        }
        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        let mut player = None;
        let start = Instant::now();
        let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        loop {
            check(QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut counts).cast(),
                size_of_val(&counts) as u32,
                null_mut(),
            ))?;
            if counts.ActiveProcesses == 0 {
                break;
            }
            if player.is_none() && counts.TotalProcesses == 2 && counts.ActiveProcesses == 1 {
                // Сохраняем дескриптор нового плеера до его выхода для проверки кода завершения.
                let mut ids = JOBOBJECT_BASIC_PROCESS_ID_LIST::default();
                check(QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    (&raw mut ids).cast(),
                    size_of_val(&ids) as u32,
                    null_mut(),
                ))?;
                assert_eq!(ids.NumberOfProcessIdsInList, 1);
                let pid = ids.ProcessIdList[0] as u32;
                assert_ne!(pid, info.dwProcessId);
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                player = Some(OwnedHandle::from_raw_handle(handle));
            }
            if start.elapsed() > Duration::from_secs(90) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut code = 0;
        check(GetExitCodeProcess(process.as_raw_handle(), &mut code))?;
        assert_eq!(code, 0, "predecessor exited with {code}");
        let player = player.expect("updated player did not stay alive");
        check(GetExitCodeProcess(player.as_raw_handle(), &mut code))?;
        assert_eq!(code, 0, "updated player exited with {code}");
        assert_eq!(
            counts.TotalProcesses, 2,
            "expected predecessor and updated player only"
        );
    }
    Ok(())
}
