#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum TrayAction {
    Restore,
    TogglePlay,
    Next,
    Quit,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct TrayLabels {
    pub open: String,
    pub play_pause: String,
    pub next: String,
    pub quit: String,
}

impl Default for TrayLabels {
    fn default() -> Self {
        Self {
            open: "Open GoyMusic".into(),
            play_pause: "Play / Pause".into(),
            next: "Next".into(),
            quit: "Quit".into(),
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        ffi::OsStr,
        hash::{Hash, Hasher},
        mem::size_of,
        os::windows::ffi::OsStrExt,
        ptr,
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc, Mutex,
        },
        thread::{self, JoinHandle},
    };
    use tokio::sync::{mpsc, Mutex as AsyncMutex};

    use image::imageops::FilterType;
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{
            CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
            DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                NOTIFYICONDATAW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
                DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos,
                GetMessageW, GetSystemMetrics, GetWindowLongPtrW, LoadIconW, PostMessageW,
                PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
                SetWindowLongPtrW, TrackPopupMenu, TranslateMessage, UnregisterClassW, CREATESTRUCTW,
                GWLP_USERDATA, HICON, ICONINFO, IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG,
                SM_CXSMICON, SM_CYSMICON, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY,
                TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
                WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_NULL, WM_RBUTTONUP,
                WNDCLASSW, WS_EX_TOOLWINDOW,
            },
        },
    };

    use super::{TrayAction, TrayLabels};

    const TRAY_ICON_ID: u32 = 1;
    const WM_TRAYICON: u32 = WM_APP + 1;
    const TOOLTIP: &str = "GoyMusic";

    pub(super) const ID_OPEN: u32 = 1;
    pub(super) const ID_PLAY_PAUSE: u32 = 2;
    pub(super) const ID_NEXT: u32 = 3;
    pub(super) const ID_QUIT: u32 = 4;

    static CLASS_SEQ: AtomicUsize = AtomicUsize::new(1);

    struct TrayState {
        tx: mpsc::UnboundedSender<TrayAction>,
        labels: Arc<Mutex<TrayLabels>>,
        available: Arc<AtomicBool>,
        taskbar_created: u32,
        icon: HICON,
    }

    struct TraySubscriptionKey(usize, Arc<AsyncMutex<mpsc::UnboundedReceiver<TrayAction>>>);

    impl Hash for TraySubscriptionKey {
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.0.hash(state);
        }
    }

    pub struct TrayController {
        rx: Arc<AsyncMutex<mpsc::UnboundedReceiver<TrayAction>>>,
        labels: Arc<Mutex<TrayLabels>>,
        hwnd: isize,
        thread: Option<JoinHandle<()>>,
        available: Arc<AtomicBool>,
    }

    impl TrayController {
        pub fn start(icon_png: &[u8], labels: TrayLabels) -> Result<Self, String> {
            let icon_bytes = icon_png.to_vec();
            let labels = Arc::new(Mutex::new(labels));
            let thread_labels = Arc::clone(&labels);
            let available = Arc::new(AtomicBool::new(false));
            let registration = Arc::clone(&available);
            let (action_tx, action_rx) = mpsc::unbounded_channel();
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<isize, String>>(1);

            let thread = thread::Builder::new()
                .name("goymusic-tray".into())
                .spawn(move || {
                    run_tray_thread(icon_bytes, thread_labels, action_tx, registration, ready_tx)
                })
                .map_err(|err| format!("Could not spawn tray thread: {err}"))?;

            match ready_rx.recv() {
                Ok(Ok(hwnd)) => Ok(Self {
                    rx: Arc::new(AsyncMutex::new(action_rx)),
                    labels,
                    hwnd,
                    thread: Some(thread),
                    available,
                }),
                Ok(Err(err)) => {
                    let _ = thread.join();
                    Err(err)
                }
                Err(_) => {
                    let _ = thread.join();
                    Err("Tray thread exited before reporting readiness".into())
                }
            }
        }

        pub fn try_recv(&self) -> Option<TrayAction> {
            self.rx.try_lock().ok()?.try_recv().ok()
        }

        pub fn receiver(&self) -> &Arc<AsyncMutex<mpsc::UnboundedReceiver<TrayAction>>> {
            &self.rx
        }

        pub fn subscription(&self) -> iced::Subscription<TrayAction> {
            let rx = Arc::clone(&self.rx);
            iced::Subscription::run_with(
                TraySubscriptionKey(Arc::as_ptr(&rx) as usize, rx),
                |key| {
                    let rx = Arc::clone(&key.1);
                    iced::futures::stream::unfold(rx, |rx| async move {
                        let action = {
                            let mut guard = rx.lock().await;
                            guard.recv().await
                        };
                        action.map(|a| (a, rx))
                    })
                },
            )
        }

        pub fn is_available(&self) -> bool {
            self.available.load(Ordering::Acquire)
        }

        pub fn set_labels(&self, labels: TrayLabels) {
            if let Ok(mut guard) = self.labels.lock() {
                *guard = labels;
            }
        }
    }

    impl Drop for TrayController {
        fn drop(&mut self) {
            if self.hwnd != 0 {
                unsafe {
                    let _ = PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
                }
                self.hwnd = 0;
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    pub(super) fn to_wide_null(text: &str) -> Vec<u16> {
        OsStr::new(text).encode_wide().chain(Some(0)).collect()
    }

    pub(super) fn copy_tip(target: &mut [u16; 128], text: &str) {
        target.fill(0);
        for (dst, src) in target.iter_mut().take(127).zip(text.encode_utf16()) {
            *dst = src;
        }
    }

    pub(super) fn command_to_action(command: u32) -> Option<TrayAction> {
        match command {
            ID_OPEN => Some(TrayAction::Restore),
            ID_PLAY_PAUSE => Some(TrayAction::TogglePlay),
            ID_NEXT => Some(TrayAction::Next),
            ID_QUIT => Some(TrayAction::Quit),
            _ => None,
        }
    }

    fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
        let mut bgra = rgba.to_vec();
        for pixel in bgra.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        bgra
    }

    /// Creates a 32-bit BGRA HICON from encoded PNG bytes, returning `(hicon, owned)`.
    /// Falls back to the system `IDI_APPLICATION` icon (`owned = false`) on failure.
    unsafe fn create_tray_icon(icon_png: &[u8]) -> (HICON, bool) {
        if let Some(hicon) = unsafe { create_hicon_from_png(icon_png) } {
            return (hicon, true);
        }
        let fallback = unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) };
        (fallback, false)
    }

    unsafe fn create_hicon_from_png(icon_png: &[u8]) -> Option<HICON> {
        let decoded = image::load_from_memory(icon_png).ok()?;
        let cx = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let cy = unsafe { GetSystemMetrics(SM_CYSMICON) };
        let w = if cx > 0 { cx as u32 } else { 32 };
        let h = if cy > 0 { cy as u32 } else { 32 };
        let resized = decoded.resize_exact(w, h, FilterType::Lanczos3).into_rgba8();
        let bgra = rgba_to_bgra(resized.as_raw());

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Negative height creates a top-down DIB matching image crate row order.
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let color_bmp: HBITMAP = unsafe {
            CreateDIBSection(
                ptr::null_mut(),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                ptr::null_mut(),
                0,
            )
        };
        if color_bmp.is_null() || bits.is_null() {
            if !color_bmp.is_null() {
                unsafe { DeleteObject(color_bmp as HGDIOBJ) };
            }
            return None;
        }
        unsafe {
            ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len());
        }

        // 1-bpp AND mask scanlines are WORD-aligned; all zeros let the alpha channel control transparency.
        let mask_stride = ((w as usize + 15) / 16) * 2;
        let mask = vec![0u8; mask_stride * h as usize];
        let mask_bmp: HBITMAP =
            unsafe { CreateBitmap(w as i32, h as i32, 1, 1, mask.as_ptr().cast()) };
        if mask_bmp.is_null() {
            unsafe { DeleteObject(color_bmp as HGDIOBJ) };
            return None;
        }

        let icon_info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = unsafe { CreateIconIndirect(&icon_info) };
        unsafe {
            DeleteObject(mask_bmp as HGDIOBJ);
            DeleteObject(color_bmp as HGDIOBJ);
        }
        (!hicon.is_null()).then_some(hicon)
    }

    fn run_tray_thread(
        icon_png: Vec<u8>,
        labels: Arc<Mutex<TrayLabels>>,
        tx: mpsc::UnboundedSender<TrayAction>,
        available: Arc<AtomicBool>,
        ready_tx: std::sync::mpsc::SyncSender<Result<isize, String>>,
    ) {
        unsafe {
            let taskbar_created = RegisterWindowMessageW(to_wide_null("TaskbarCreated").as_ptr());
            if taskbar_created == 0 {
                let _ = ready_tx.send(Err("RegisterWindowMessageW failed for TaskbarCreated".into()));
                return;
            }
            let hinstance = GetModuleHandleW(ptr::null());
            let seq = CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
            let class_name = to_wide_null(&format!("GoyMusicTray_{}_{}", std::process::id(), seq));

            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name.as_ptr(),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                let _ = ready_tx.send(Err("RegisterClassW failed for tray window".into()));
                return;
            }

            let (hicon, owns_icon) = create_tray_icon(&icon_png);
            let state_ptr = Box::into_raw(Box::new(TrayState {
                tx,
                labels,
                available: Arc::clone(&available),
                taskbar_created,
                icon: hicon,
            }));
            // TaskbarCreated приходит широковещательно только обычным верхнеуровневым окнам.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                to_wide_null(TOOLTIP).as_ptr(),
                0,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinstance,
                state_ptr.cast(),
            );
            if hwnd.is_null() {
                if owns_icon && !hicon.is_null() {
                    let _ = DestroyIcon(hicon);
                }
                drop(Box::from_raw(state_ptr));
                let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
                let _ = ready_tx.send(Err("CreateWindowExW failed for tray window".into()));
                return;
            }

            let nid = icon_registration(hwnd, hicon);
            if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
                if owns_icon && !hicon.is_null() {
                    let _ = DestroyIcon(hicon);
                }
                drop(Box::from_raw(state_ptr));
                let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
                let _ = ready_tx.send(Err("Shell_NotifyIconW(NIM_ADD) failed".into()));
                return;
            }

            available.store(true, Ordering::Release);
            let _ = ready_tx.send(Ok(hwnd as isize));

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            available.store(false, Ordering::Release);
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if owns_icon && !hicon.is_null() {
                let _ = DestroyIcon(hicon);
            }
            drop(Box::from_raw(state_ptr));
            let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
        }
    }

    fn icon_registration(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: icon,
            ..Default::default()
        };
        copy_tip(&mut data.szTip, TOOLTIP);
        data
    }

    fn recover_icon(hwnd: HWND, state: &TrayState) {
        let data = icon_registration(hwnd, state.icon);
        let registered = unsafe {
            Shell_NotifyIconW(NIM_ADD, &data) != 0 || Shell_NotifyIconW(NIM_MODIFY, &data) != 0
        };
        let was_available = state.available.swap(registered, Ordering::AcqRel);
        if was_available && !registered {
            let _ = state.tx.send(TrayAction::Restore);
        }
    }

    unsafe fn show_context_menu(hwnd: HWND, state: &TrayState) {
        let labels = state
            .labels
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();

        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }

        let open_w = to_wide_null(&labels.open);
        let play_w = to_wide_null(&labels.play_pause);
        let next_w = to_wide_null(&labels.next);
        let quit_w = to_wide_null(&labels.quit);

        unsafe {
            let _ = AppendMenuW(menu, MF_STRING, ID_OPEN as usize, open_w.as_ptr());
            let _ = AppendMenuW(menu, MF_STRING, ID_PLAY_PAUSE as usize, play_w.as_ptr());
            let _ = AppendMenuW(menu, MF_STRING, ID_NEXT as usize, next_w.as_ptr());
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            let _ = AppendMenuW(menu, MF_STRING, ID_QUIT as usize, quit_w.as_ptr());

            let mut pt = POINT::default();
            if GetCursorPos(&mut pt) != 0 {
                // Foreground + trailing WM_NULL ensure the popup dismisses on outside clicks.
                let _ = SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD
                        | TPM_RIGHTBUTTON
                        | TPM_NONOTIFY
                        | TPM_BOTTOMALIGN
                        | TPM_LEFTALIGN,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    ptr::null(),
                );
                let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
                if let Some(action) = command_to_action(cmd as u32) {
                    let _ = state.tx.send(action);
                }
            }
            let _ = DestroyMenu(menu);
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg >= 0xC000 {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState };
            let state = unsafe { ptr.as_ref() };
            if let Some(state) = state.filter(|state| msg == state.taskbar_created) {
                recover_icon(hwnd, state);
                return 0;
            }
        }

        match msg {
            WM_NCCREATE => {
                let cs = unsafe { &*(lparam as *const CREATESTRUCTW) };
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_TRAYICON => {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState };
                if !ptr.is_null() {
                    let state = unsafe { &*ptr };
                    let event = (lparam as u32) & 0xffff;
                    match event {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                            let _ = state.tx.send(TrayAction::Restore);
                        }
                        WM_RBUTTONUP | WM_CONTEXTMENU => {
                            unsafe { show_context_menu(hwnd, state) };
                        }
                        _ => {}
                    }
                }
                0
            }
            WM_CLOSE => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::sync::Arc;
    use tokio::sync::{mpsc, Mutex as AsyncMutex};

    use super::{TrayAction, TrayLabels};

    pub struct TrayController {
        rx: Arc<AsyncMutex<mpsc::UnboundedReceiver<TrayAction>>>,
    }

    impl TrayController {
        pub fn start(_icon_png: &[u8], _labels: TrayLabels) -> Result<Self, String> {
            Err("System tray is only supported on Windows".into())
        }

        pub fn try_recv(&self) -> Option<TrayAction> {
            self.rx.try_lock().ok()?.try_recv().ok()
        }

        pub fn receiver(&self) -> &Arc<AsyncMutex<mpsc::UnboundedReceiver<TrayAction>>> {
            &self.rx
        }

        pub fn subscription(&self) -> iced::Subscription<TrayAction> {
            iced::Subscription::none()
        }

        pub fn set_labels(&self, _labels: TrayLabels) {}
    }
}

pub use platform::TrayController;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_labels_match_expected_english_copy() {
        let labels = TrayLabels::default();
        assert_eq!(labels.open, "Open GoyMusic");
        assert_eq!(labels.play_pause, "Play / Pause");
        assert_eq!(labels.next, "Next");
        assert_eq!(labels.quit, "Quit");
    }

    #[cfg(windows)]
    #[test]
    fn command_ids_map_to_expected_actions() {
        assert_eq!(platform::command_to_action(platform::ID_OPEN), Some(TrayAction::Restore));
        assert_eq!(platform::command_to_action(platform::ID_PLAY_PAUSE), Some(TrayAction::TogglePlay));
        assert_eq!(platform::command_to_action(platform::ID_NEXT), Some(TrayAction::Next));
        assert_eq!(platform::command_to_action(platform::ID_QUIT), Some(TrayAction::Quit));
        assert_eq!(platform::command_to_action(0), None);
        assert_eq!(platform::command_to_action(99), None);
    }

    #[cfg(windows)]
    #[test]
    fn copy_tip_truncates_and_null_terminates() {
        let mut buf = [1u16; 128];
        platform::copy_tip(&mut buf, "GoyMusic");
        let end = buf.iter().position(|&c| c == 0).unwrap();
        assert_eq!(String::from_utf16(&buf[..end]).unwrap(), "GoyMusic");

        let long = "a".repeat(200);
        platform::copy_tip(&mut buf, &long);
        assert_eq!(buf[127], 0);
        assert_eq!(buf[126], b'a' as u16);
    }
}
