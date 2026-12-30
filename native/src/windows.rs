use std::{mem::size_of, ptr, time::Duration};

use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::{
        Dwm::{
            DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
            DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
        },
        Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, ScreenToClient, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        },
    },
    UI::{HiDpi::{GetDpiForMonitor, GetDpiForWindow, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI}, WindowsAndMessaging::{
        GetCursorPos, GetWindowPlacement, GetWindowRect, IsIconic, IsZoomed, SetForegroundWindow, SetWindowPos,
        ShowWindow, SM_CXDOUBLECLK, SM_CYDOUBLECLK, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED, SW_SHOWNOACTIVATE,
        WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    }},
};

use crate::{appearance::WindowMaterial, preferences::WindowState};

const DWMWA_MICA_EFFECT: u32 = 1029;
const DWMWA_USE_IMMERSIVE_DARK_MODE_OLD: u32 = 19;

fn handle(hwnd: isize) -> HWND { hwnd as HWND }

thread_local! {
    static PAN_WINDOW: std::cell::Cell<(isize, f32)> = const { std::cell::Cell::new((0, 1.0)) };
}

pub fn set_pan_window(hwnd: isize, scale: f32) {
    PAN_WINDOW.set((hwnd, scale));
}

pub fn pan_cursor() -> Option<iced::Point> {
    let (hwnd, scale) = PAN_WINDOW.get();
    if hwnd == 0 { return None; }
    let mut point = POINT::default();
    let hwnd = handle(hwnd);
    unsafe {
        if GetCursorPos(&mut point) == 0 || ScreenToClient(hwnd, &mut point) == 0 {
            return None;
        }
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 { return None; }
        // Даже на другом мониторе смещение измеряем в логических единицах окна плеера.
        let factor = dpi as f32 / 96.0 * scale;
        Some(iced::Point::new(point.x as f32 / factor, point.y as f32 / factor))
    }
}

pub fn pan_window_has_capture() -> bool {
    let (hwnd, _) = PAN_WINDOW.get();
    hwnd != 0 && unsafe { GetCapture() } == handle(hwnd)
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetCapture() -> HWND;
    fn GetDoubleClickTime() -> u32;
}

pub fn title_double_click_metrics(hwnd: isize, application_scale: f32) -> (Duration, iced::Size) {
    unsafe {
        let dpi = match GetDpiForWindow(handle(hwnd)) {
            0 => 96,
            dpi => dpi,
        };
        let scale = dpi as f32 / 96.0 * application_scale;
        // Win32 возвращает полный размер прямоугольника вокруг первого клика.
        let half_extent = |metric| (GetSystemMetricsForDpi(metric, dpi).max(1) as f32 / 2.0) / scale;
        (
            Duration::from_millis(u64::from(GetDoubleClickTime())),
            iced::Size::new(half_extent(SM_CXDOUBLECLK), half_extent(SM_CYDOUBLECLK)),
        )
    }
}

pub fn apply_app_icons(hwnd: isize) {
    use windows_sys::Win32::{
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            WindowsAndMessaging::{
                LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED,
                SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
            },
        },
    };

    let owner = handle(hwnd);
    if owner.is_null() { return; }
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        if module.is_null() { return; }
        let dpi = GetDpiForWindow(owner);
        if dpi == 0 { return; }
        // Iced задает только малый значок. Windows берет отдельный ICON_BIG для панели задач.
        for (kind, cx, cy) in [(ICON_SMALL, SM_CXSMICON, SM_CYSMICON), (ICON_BIG, SM_CXICON, SM_CYICON)] {
            let icon = LoadImageW(
                module,
                1usize as *const u16,
                IMAGE_ICON,
                GetSystemMetricsForDpi(cx, dpi),
                GetSystemMetricsForDpi(cy, dpi),
                LR_SHARED,
            );
            if !icon.is_null() {
                // LR_SHARED оставляет время жизни ресурса за системой.
                SendMessageW(owner, WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}

unsafe fn attribute(hwnd: HWND, attribute: u32, value: i32) -> bool {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute,
            (&value as *const i32).cast(),
            size_of::<i32>() as u32,
        ) >= 0
    }
}

/// Requests the real DWM backdrop. The software renderer still paints its own
/// opaque, readable client surface; a failed request therefore needs no CSS imitation.
pub fn apply_material(hwnd: isize, material: WindowMaterial) -> bool {
    if hwnd == 0 { return false; }
    let hwnd = handle(hwnd);
    unsafe {
        if !attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, 1) {
            let _ = attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE_OLD, 1);
        }
        let _ = attribute(hwnd, DWMWA_MICA_EFFECT, 0);
        let none = |hwnd| attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE as u32, DWMSBT_NONE);
        match material {
            WindowMaterial::Solid => none(hwnd),
            WindowMaterial::Mica => {
                if attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE as u32, DWMSBT_MAINWINDOW) {
                    true
                } else if attribute(hwnd, DWMWA_MICA_EFFECT, 1) {
                    true
                } else {
                    none(hwnd)
                }
            }
            WindowMaterial::Acrylic => {
                if attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE as u32, DWMSBT_TRANSIENTWINDOW) {
                    true
                } else {
                    none(hwnd)
                }
            }
        }
    }
}

fn clamp_to_work(rect: RECT, work: RECT) -> RECT {
    let work_width = (work.right - work.left).max(1);
    let work_height = (work.bottom - work.top).max(1);
    let width = (rect.right - rect.left).clamp(1, work_width);
    let height = (rect.bottom - rect.top).clamp(1, work_height);
    let left = rect.left.clamp(work.left, work.right - width);
    let top = rect.top.clamp(work.top, work.bottom - height);
    RECT { left, top, right: left + width, bottom: top + height }
}

fn login_bounds(owner: RECT, work: RECT, dpi: u32) -> [i32; 4] {
    let px = |dip: i32| (dip * dpi.max(96) as i32 + 48) / 96;
    let (width, height) = (px(980), px(760));
    let left = owner.left + (owner.right - owner.left - width) / 2;
    let top = owner.top + (owner.bottom - owner.top - height) / 2;
    let rect = clamp_to_work(RECT { left, top, right: left + width, bottom: top + height }, work);
    [rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top]
}

pub fn soundcloud_login_bounds(hwnd: isize) -> Option<[i32; 4]> {
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    let owner = handle(hwnd);
    let mut rect = RECT::default();
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        if owner.is_null() || GetWindowRect(owner, &mut rect) == 0 { return None; }
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 { return None; }
        Some(login_bounds(rect, info.rcWork, GetDpiForWindow(owner)))
    }
}

fn saved_rect(state: WindowState) -> Option<RECT> {
    let (x, y) = state.x.zip(state.y)?;
    let (left, top) = (x.round() as i32, y.round() as i32);
    Some(RECT { left, top, right: left + state.width.round() as i32, bottom: top + state.height.round() as i32 })
}

fn monitor_dpi(monitor: HMONITOR) -> u32 {
    let (mut x, mut y) = (0, 0);
    let result = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    if result >= 0 && x > 0 { x } else { 96 }
}

fn restored_bounds(state: WindowState, screen: RECT, work: RECT, target_dpi: u32, qa_position: bool) -> RECT {
    let saved = saved_rect(state);
    // У старых настроек с сохраненной позицией размеры уже заданы в физических пикселях.
    let source_dpi = state.dpi.unwrap_or(if saved.is_some() { target_dpi } else { 96 });
    let factor = if qa_position { 1.0 } else { target_dpi as f32 / source_dpi as f32 };
    let width = (state.width * factor).round() as i32;
    let height = (state.height * factor).round() as i32;
    let (left, top) = saved.map_or_else(
        || (screen.left + (screen.right - screen.left - width) / 2,
            screen.top + (screen.bottom - screen.top - height) / 2),
        |rect| (rect.left, rect.top),
    );
    clamp_to_work(RECT { left, top, right: left + width, bottom: top + height }, work)
}

fn restore(hwnd: HWND, state: WindowState, qa_position: bool) {
    if hwnd.is_null() { return; }
    let state = state.sanitized();
    unsafe {
        let target = if let Some(rect) = saved_rect(state) {
            if qa_position {
                MonitorFromPoint(POINT { x: rect.left, y: rect.top }, MONITOR_DEFAULTTONEAREST)
            } else {
                MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST)
            }
        } else {
            let mut cursor = POINT::default();
            if GetCursorPos(&mut cursor) != 0 {
                MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
            } else {
                let mut current = RECT::default();
                if GetWindowRect(hwnd, &mut current) == 0 { return; }
                MonitorFromRect(&current, MONITOR_DEFAULTTONEAREST)
            }
        };
        if target.is_null() { return; }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(target, &mut info) == 0 { return; }
        let area = if qa_position { info.rcMonitor } else { info.rcWork };
        let rect = restored_bounds(state, info.rcMonitor, area, monitor_dpi(target), qa_position);
        let previous_dpi = GetDpiForWindow(hwnd);
        SetWindowPos(hwnd, ptr::null_mut(), rect.left, rect.top,
            rect.right - rect.left, rect.bottom - rect.top, SWP_NOZORDER | SWP_NOACTIVATE);
        if GetDpiForWindow(hwnd) != previous_dpi {
            // При переходе между мониторами winit может применить свой предложенный WM_DPICHANGED rect.
            let mut actual = RECT::default();
            if GetWindowRect(hwnd, &mut actual) != 0
                && (actual.left, actual.top, actual.right, actual.bottom)
                    != (rect.left, rect.top, rect.right, rect.bottom)
            {
                SetWindowPos(hwnd, ptr::null_mut(), rect.left, rect.top,
                    rect.right - rect.left, rect.bottom - rect.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }
}

pub fn initialize(hwnd: isize, material: WindowMaterial, state: WindowState, qa_position: bool, qa: bool) {
    let _ = apply_material(hwnd, material);
    let hwnd = handle(hwnd);
    if hwnd.is_null() { return; }
    restore(hwnd, state, qa_position);
    let show = if std::env::var_os("GOYMUSIC_NO_ACTIVATE").is_some() { SW_SHOWNOACTIVATE }
        else if state.maximized { SW_SHOWMAXIMIZED } else if qa { SW_SHOWNOACTIVATE } else { SW_SHOW };
    unsafe { ShowWindow(hwnd, show); }
}

/// Normal windows are captured directly in physical screen coordinates. For a
/// maximized/minimized window, retain the last normal frame instead of reading
/// WINDOWPLACEMENT's workspace coordinates into a screen-coordinate API.
pub fn capture(hwnd: isize, previous: WindowState) -> Option<WindowState> {
    if hwnd == 0 { return None; }
    let hwnd = handle(hwnd);
    unsafe {
        let minimized = IsIconic(hwnd) != 0;
        let maximized = if IsZoomed(hwnd) != 0 {
            true
        } else if minimized {
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(hwnd, &mut placement) == 0 {
                previous.maximized
            } else {
                placement.flags & WPF_RESTORETOMAXIMIZED != 0
            }
        } else {
            false
        };
        if minimized || maximized {
            return Some(WindowState { maximized, ..previous });
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 { return None; }
        Some(WindowState {
            x: Some(rect.left as f32),
            y: Some(rect.top as f32),
            width: (rect.right - rect.left).max(1) as f32,
            height: (rect.bottom - rect.top).max(1) as f32,
            maximized: false,
            dpi: Some(GetDpiForWindow(hwnd)).filter(|dpi| *dpi > 0),
        })
    }
}

pub fn hide_to_tray(hwnd: isize) {
    if hwnd == 0 { return; }
    unsafe {
        let _ = ShowWindow(handle(hwnd), SW_HIDE);
    }
}

pub fn restore_from_tray(hwnd: isize) {
    if hwnd == 0 { return; }
    let hwnd = handle(hwnd);
    unsafe {
        if IsIconic(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

fn handoff_window_property(root: &std::path::Path) -> Vec<u16> {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let path = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let mut hasher = DefaultHasher::new();
    path.to_string_lossy().to_lowercase().hash(&mut hasher);
    format!("GoyMusic.Native.Handoff.{:016x}\0", hasher.finish()).encode_utf16().collect()
}

const HANDOFF_LINK_PROPERTY: windows_sys::core::PCWSTR = windows_sys::w!("GoyMusic.Native.Handoff.Link");

pub fn register_handoff_window(hwnd: isize, root: &std::path::Path) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SetPropW};

    let property = handoff_window_property(root);
    let hwnd = handle(hwnd);
    unsafe { IsWindow(hwnd) != 0 && SetPropW(hwnd, property.as_ptr(), hwnd) != 0 }
}

pub fn unregister_handoff_window(hwnd: isize, root: &std::path::Path) {
    use windows_sys::Win32::UI::WindowsAndMessaging::RemovePropW;

    let property = handoff_window_property(root);
    unsafe { RemovePropW(handle(hwnd), property.as_ptr()); }
}

pub fn handoff_link_signaled(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::RemovePropW;

    unsafe { !RemovePropW(handle(hwnd), HANDOFF_LINK_PROPERTY).is_null() }
}

pub fn activate_handoff_window(root: &std::path::Path, link: Option<&str>) -> bool {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::{
        Foundation::LPARAM,
        UI::WindowsAndMessaging::{EnumWindows, GetPropW, GetWindowThreadProcessId, IsWindow, SetPropW, ShowWindowAsync},
    };

    struct Lookup {
        property: Vec<u16>,
        hwnd: HWND,
        owner: u32,
    }

    unsafe extern "system" fn find(hwnd: HWND, context: LPARAM) -> BOOL {
        unsafe {
            let context = &mut *(context as *mut Lookup);
            if GetPropW(hwnd, context.property.as_ptr()) != hwnd
                || GetWindowThreadProcessId(hwnd, &mut context.owner) == 0 { return 1; }
            context.hwnd = hwnd;
        }
        0
    }

    let mut lookup = Lookup { property: handoff_window_property(root), hwnd: ptr::null_mut(), owner: 0 };
    unsafe {
        EnumWindows(Some(find), &mut lookup as *mut Lookup as LPARAM);
        let hwnd = lookup.hwnd;
        if IsWindow(hwnd) == 0 || GetPropW(hwnd, lookup.property.as_ptr()) != hwnd { return false; }
        if let Some(link) = link {
            if crate::electron_handoff::send_link(root, lookup.owner, link).is_err()
                || GetPropW(hwnd, lookup.property.as_ptr()) != hwnd
                || SetPropW(hwnd, HANDOFF_LINK_PROPERTY, hwnd) == 0 { return false; }
        }
        let mode = if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW };
        ShowWindowAsync(hwnd, mode);
        SetForegroundWindow(hwnd);
    }
    true
}

pub fn should_hide_on_close(close_to_tray: bool, quit_on_close: bool, force_quit: bool) -> bool {
    close_to_tray && !quit_on_close && !force_quit
}

pub fn parse_quit_on_close_flag(args: impl IntoIterator<Item = String>) -> bool {
    args.into_iter().any(|arg| arg == "--quit-on-close")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(rect: RECT) -> (i32, i32, i32, i32) {
        (rect.left, rect.top, rect.right, rect.bottom)
    }

    #[test]
    fn soundcloud_centers_on_left_display_and_clamps_scaled_login() {
        let work = RECT { left: -1920, top: 392, right: 0, bottom: 1440 };
        assert_eq!(login_bounds(work, work, 96), [-1450, 536, 980, 760]);
        let owner = RECT { left: -2010, top: 250, right: -1200, bottom: 800 };
        assert_eq!(login_bounds(owner, work, 144), [-1920, 392, 1470, 1048]);
    }

    #[test]
    fn physical_clamp_handles_negative_monitor_origins() {
        let rect = RECT { left: -3000, top: -200, right: -1900, bottom: 520 };
        let work = RECT { left: -2560, top: 0, right: -640, bottom: 1040 };
        assert_eq!(parts(clamp_to_work(rect, work)), (-2560, 0, -1460, 720));
    }

    #[test]
    fn restore_rescales_to_destination_dpi_and_stays_on_the_remaining_screen() {
        let state = WindowState {
            x: Some(-1800.0), y: Some(40.0), width: 1536.0, height: 1050.0, dpi: Some(144),
            ..WindowState::default()
        };
        let remaining = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        assert_eq!(parts(restored_bounds(state, remaining, remaining, 96, false)), (0, 40, 1024, 740));
        let left = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        assert_eq!(parts(restored_bounds(state, left, left, 144, false)), (-1800, 30, -264, 1080));
    }

    #[test]
    fn qa_and_legacy_windows_keep_saved_physical_geometry() {
        let left = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        let state = WindowState { x: Some(-1900.0), y: Some(10.0), width: 1100.0, height: 720.0, ..WindowState::default() };
        assert_eq!(parts(restored_bounds(state, left, left, 144, false)), (-1900, 10, -800, 730));
        let state = WindowState { dpi: Some(96), ..state };
        assert_eq!(parts(restored_bounds(state, left, left, 144, true)), (-1900, 10, -800, 730));
        assert_eq!(parts(restored_bounds(WindowState::default(), left, left, 144, false)),
            (-1728, 15, -192, 1065));
    }

    #[test]
    fn first_window_centers_over_the_display_and_clamps_to_the_work_area() {
        let screen = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let work = RECT { top: 40, ..screen };
        let state = WindowState::default();
        assert_eq!(parts(restored_bounds(state, screen, work, 96, false)), (448, 190, 1472, 890));
        assert_eq!(parts(restored_bounds(state, screen, work, 144, false)), (192, 40, 1728, 1080));
    }

    #[test]
    fn physical_clamp_accounts_for_top_and_left_taskbar_without_creep() {
        let rect = RECT { left: 0, top: 0, right: 1100, bottom: 720 };
        let work = RECT { left: 48, top: 40, right: 1920, bottom: 1080 };
        assert_eq!(parts(clamp_to_work(rect, work)), (48, 40, 1148, 760));
    }

    #[test]
    fn should_hide_on_close_covers_all_combinations() {
        assert!(should_hide_on_close(true, false, false));
        assert!(!should_hide_on_close(true, false, true));
        assert!(!should_hide_on_close(true, true, false));
        assert!(!should_hide_on_close(true, true, true));
        assert!(!should_hide_on_close(false, false, false));
        assert!(!should_hide_on_close(false, false, true));
        assert!(!should_hide_on_close(false, true, false));
        assert!(!should_hide_on_close(false, true, true));
    }

    #[test]
    fn parse_quit_on_close_flag_matches_exact_argument() {
        assert!(!parse_quit_on_close_flag(Vec::<String>::new()));
        assert!(!parse_quit_on_close_flag(["goymusic.exe", "--quit", "--quit-on-close=1"].map(String::from)));
        assert!(parse_quit_on_close_flag(["goymusic.exe", "--quit-on-close"].map(String::from)));
        assert!(parse_quit_on_close_flag(["--other", "--quit-on-close", "file.mp3"].map(String::from)));
    }
}
