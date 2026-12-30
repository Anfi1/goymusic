const DAY_MS: u64 = 86_400_000;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CalendarDate {
    pub(super) year: i32,
    pub(super) month: u32,
    pub(super) day: u32,
}

impl CalendarDate {
    pub fn today() -> Self {
        Self::at_timestamp(crate::now_secs().saturating_mul(1000))
    }

    pub(super) fn at_timestamp(ms: u64) -> Self {
        local::date(ms).unwrap_or_else(|| {
            let (year, month, day) = crate::civil_from_days((ms / DAY_MS) as i64);
            Self {
                year: year as i32,
                month,
                day,
            }
        })
    }

    fn timestamp(self, second: u32) -> u64 {
        local::timestamp(self, second).unwrap_or_else(|| {
            (self.days() * DAY_MS as i64 + i64::from(second) * 1000).max(0) as u64
        })
    }

    pub(super) fn month_start(self) -> Self {
        Self { day: 1, ..self }
    }

    pub(super) fn offset_month(self, delta: i32) -> Self {
        let month =
            (self.year * 12 + self.month as i32 - 1 + delta).clamp(1601 * 12, 9999 * 12 + 11);
        Self {
            year: month / 12,
            month: (month % 12 + 1) as u32,
            day: 1,
        }
    }

    pub(super) fn month_days(self) -> u32 {
        const DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let leap = self.year % 4 == 0 && (self.year % 100 != 0 || self.year % 400 == 0);
        DAYS[self.month as usize - 1] + u32::from(self.month == 2 && leap)
    }

    pub(super) fn weekday(self) -> usize {
        (self.days() + 3).rem_euclid(7) as usize
    }

    fn days(self) -> i64 {
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let era = year.div_euclid(400);
        let year = year.rem_euclid(400);
        let month = if self.month > 2 {
            self.month - 3
        } else {
            self.month + 9
        };
        let day_of_year = i64::from((153 * month + 2) / 5 + self.day - 1);
        era * 146_097 + year * 365 + year / 4 - year / 100 + day_of_year - 719_468
    }
}

pub(crate) fn timestamp_bounds(start: CalendarDate, end: Option<CalendarDate>) -> (u64, u64) {
    (
        start.timestamp(0),
        end.map_or(u64::MAX, |end| end.timestamp(86_399)),
    )
}

#[cfg(windows)]
mod local {
    use super::CalendarDate;
    use std::{ffi::c_void, ptr};
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};

    const EPOCH_MS: u64 = 11_644_473_600_000;

    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToSystemTime(file: *const FILETIME, system: *mut SYSTEMTIME) -> i32;
        fn SystemTimeToFileTime(system: *const SYSTEMTIME, file: *mut FILETIME) -> i32;
        fn SystemTimeToTzSpecificLocalTimeEx(
            zone: *const c_void,
            utc: *const SYSTEMTIME,
            local: *mut SYSTEMTIME,
        ) -> i32;
        fn TzSpecificLocalTimeToSystemTimeEx(
            zone: *const c_void,
            local: *const SYSTEMTIME,
            utc: *mut SYSTEMTIME,
        ) -> i32;
    }

    pub(super) fn date(ms: u64) -> Option<CalendarDate> {
        let ticks = ms.checked_add(EPOCH_MS)?.checked_mul(10_000)?;
        let file = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        // Пустой указатель выбирает системную зону с правилами для даты записи.
        if unsafe {
            FileTimeToSystemTime(&file, &mut utc) == 0
                || SystemTimeToTzSpecificLocalTimeEx(ptr::null(), &utc, &mut local) == 0
        } {
            return None;
        }
        Some(CalendarDate {
            year: i32::from(local.wYear),
            month: u32::from(local.wMonth),
            day: u32::from(local.wDay),
        })
    }

    pub(super) fn timestamp(date: CalendarDate, second: u32) -> Option<u64> {
        let local = SYSTEMTIME {
            wYear: date.year as u16,
            wMonth: date.month as u16,
            wDay: date.day as u16,
            wHour: (second / 3600) as u16,
            wMinute: (second / 60 % 60) as u16,
            wSecond: (second % 60) as u16,
            ..SYSTEMTIME::default()
        };
        let mut utc = SYSTEMTIME::default();
        let mut file = FILETIME::default();
        if unsafe {
            TzSpecificLocalTimeToSystemTimeEx(ptr::null(), &local, &mut utc) == 0
                || SystemTimeToFileTime(&utc, &mut file) == 0
        } {
            return None;
        }
        let ticks = (u64::from(file.dwHighDateTime) << 32) | u64::from(file.dwLowDateTime);
        Some((ticks / 10_000).saturating_sub(EPOCH_MS))
    }
}

#[cfg(all(unix, target_pointer_width = "64"))]
mod local {
    use super::CalendarDate;
    use std::{
        ffi::{c_char, c_int, c_long},
        ptr,
    };

    #[repr(C)]
    struct Tm {
        sec: c_int,
        min: c_int,
        hour: c_int,
        mday: c_int,
        mon: c_int,
        year: c_int,
        wday: c_int,
        yday: c_int,
        isdst: c_int,
        gmtoff: c_long,
        zone: *const c_char,
    }

    extern "C" {
        fn localtime_r(seconds: *const c_long, result: *mut Tm) -> *mut Tm;
        fn mktime(result: *mut Tm) -> c_long;
    }

    pub(super) fn date(ms: u64) -> Option<CalendarDate> {
        let seconds = c_long::try_from(ms / 1000).ok()?;
        let mut tm = std::mem::MaybeUninit::uninit();
        if unsafe { localtime_r(&seconds, tm.as_mut_ptr()) }.is_null() {
            return None;
        }
        let tm = unsafe { tm.assume_init() };
        Some(CalendarDate {
            year: tm.year + 1900,
            month: (tm.mon + 1) as u32,
            day: tm.mday as u32,
        })
    }

    pub(super) fn timestamp(date: CalendarDate, second: u32) -> Option<u64> {
        let mut tm = Tm {
            sec: (second % 60) as c_int,
            min: (second / 60 % 60) as c_int,
            hour: (second / 3600) as c_int,
            mday: date.day as c_int,
            mon: date.month as c_int - 1,
            year: date.year - 1900,
            wday: 0,
            yday: 0,
            isdst: -1,
            gmtoff: 0,
            zone: ptr::null(),
        };
        Some(unsafe { mktime(&mut tm) }.max(0) as u64 * 1000)
    }
}

#[cfg(not(any(windows, all(unix, target_pointer_width = "64"))))]
mod local {
    use super::CalendarDate;

    pub(super) fn date(_: u64) -> Option<CalendarDate> {
        None
    }
    pub(super) fn timestamp(_: CalendarDate, _: u32) -> Option<u64> {
        None
    }
}
