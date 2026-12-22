//! Windows taskbar thumbnail toolbar (`ITaskbarList3::ThumbBarAddButtons`).
//!
//! Hovering over BitChord in the Windows taskbar shows Shuffle, Previous,
//! Play/Pause, Next, and Repeat buttons directly in the thumbnail preview,
//! with light/dark theme-aware vector glyphs.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    ToggleShuffle,
    Prev,
    TogglePlay,
    Next,
    CycleRepeat,
    PowerResume,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub has_track: bool,
    pub playing: bool,
    pub has_next: bool,
    pub shuffle: bool,
    /// 0 = off, 1 = all, 2 = one
    pub repeat: u8,
}

#[cfg(not(windows))]
pub fn set_hwnd(_hwnd: *mut std::ffi::c_void, _wake: impl Fn() + Send + Sync + 'static) {}

#[cfg(not(windows))]
pub fn update(_state: State) {}

#[cfg(not(windows))]
pub fn poll() -> Option<Action> {
    None
}

#[cfg(not(windows))]
pub fn detach_owner_window(_title: &str) {}

#[cfg(not(windows))]
pub fn configure_overlay_window(_title: &str) {}

#[cfg(not(windows))]
pub fn is_cursor_inside_window(_title: &str) -> bool {
    false
}

#[cfg(windows)]
pub use imp::{configure_overlay_window, detach_owner_window, is_cursor_inside_window, poll, set_hwnd, update};

#[cfg(windows)]
mod imp {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMSBT_NONE, DWMWCP_DONOTROUND,
        DwmEnableBlurBehindWindow, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, CreateRectRgn, DIB_RGB_COLORS,
        DeleteObject, GetDC, ReleaseDC,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Controls::MARGINS;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Shell::{
        DefSubclassProc, ITaskbarList3, SetWindowSubclass, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBF_DISABLED,
        THBF_ENABLED, THBN_CLICKED, THUMBBUTTON, TaskbarList,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, FindWindowW, GWL_EXSTYLE, GWL_STYLE, GWLP_HWNDPARENT, GetCursorPos,
        GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HICON, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
        HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT, HWND_TOPMOST, ICONINFO, IsWindow,
        IsWindowVisible, LWA_COLORKEY, RegisterWindowMessageW, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, WM_COMMAND, WM_ERASEBKGND, WM_NCCALCSIZE, WM_NCHITTEST, WM_POWERBROADCAST,
        WS_CAPTION, WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
        WS_THICKFRAME,
    };
    use windows::core::w;

    use super::{Action, State};

    const ID_SHUFFLE: u32 = 0;
    const ID_PREV: u32 = 1;
    const ID_PLAY: u32 = 2;
    const ID_NEXT: u32 = 3;
    const ID_REPEAT: u32 = 4;
    const SUBCLASS_ID: usize = 0xB17C_0001;
    const OVERLAY_SUBCLASS_ID: usize = 0xB17C_0002;
    const ICON_SIZE: i32 = 32;

    static WINDOW: AtomicUsize = AtomicUsize::new(0);
    static TASKBAR_MSG: AtomicU32 = AtomicU32::new(0);
    static ADDED: AtomicBool = AtomicBool::new(false);
    static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
    static QUEUE: Mutex<VecDeque<Action>> = Mutex::new(VecDeque::new());
    static LAST_STATE: Mutex<Option<State>> = Mutex::new(None);

    pub fn set_hwnd(hwnd: *mut std::ffi::c_void, wake: impl Fn() + Send + Sync + 'static) {
        let _ = WAKE.set(Box::new(wake));
        let raw = hwnd as usize;
        if WINDOW.swap(raw, Ordering::SeqCst) == raw {
            return;
        }
        unsafe {
            let msg = RegisterWindowMessageW(w!("TaskbarButtonCreated"));
            TASKBAR_MSG.store(msg, Ordering::Relaxed);
            let _ = SetWindowSubclass(HWND(hwnd), Some(subclass_proc), SUBCLASS_ID, 0);
        }
        let st = LAST_STATE.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_default();
        apply(st);
    }

    pub fn update(state: State) {
        {
            let mut last = LAST_STATE.lock().unwrap_or_else(|e| e.into_inner());
            if *last == Some(state) && ADDED.load(Ordering::Relaxed) {
                return;
            }
            *last = Some(state);
        }
        apply(state);
    }

    pub fn poll() -> Option<Action> {
        QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }

    unsafe fn find_own_window(title: &str) -> Option<HWND> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let hwnd = unsafe { FindWindowW(None, windows::core::PCWSTR(wide.as_ptr())) }.ok()?;
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != GetCurrentProcessId() {
                return None;
            }
        }
        Some(hwnd)
    }

    unsafe fn ensure_detached_topmost(hwnd: HWND) {
        unsafe {
            let detached = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) == 0;
            let visible = IsWindowVisible(hwnd).as_bool();
            if !detached {
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, 0);
            }
            if !detached || !visible {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }

    /// Color key matching `desktop_lyrics.rs`'s clear color (`rgb(0, 0, 0)`).
    /// Using pure black avoids GPU dithering/sRGB rounding speckles and matches
    /// the OpenGL clear color `(0.0, 0.0, 0.0, 0.0)` with zero color fringing.
    const OVERLAY_COLORKEY: COLORREF = COLORREF(0x00_00_00_00);

    unsafe fn apply_transparent_overlay(hwnd: HWND) {
        unsafe {
            // Turn OFF all DWM backdrops, glass margins, and blur-behind (on Windows 11,
            // DwmEnableBlurBehindWindow with fEnable=TRUE blurs the entire WS_POPUP rect).
            let backdrop = DWMSBT_NONE.0;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const backdrop).cast(),
                size_of::<i32>() as u32,
            );
            let margins = MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 0,
                cyBottomHeight: 0,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            let bb = DWM_BLURBEHIND {
                dwFlags: DWM_BB_ENABLE,
                fEnable: false.into(),
                hRgnBlur: Default::default(),
                fTransitionOnMaximized: false.into(),
            };
            let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
            // Guarantee 100% invisible background on every Windows 10/11 GPU driver via
            // WS_EX_LAYERED + LWA_COLORKEY matching rgb(1, 0, 2).
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_LAYERED.0) == 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0) as isize);
            }
            let _ = SetLayeredWindowAttributes(hwnd, OVERLAY_COLORKEY, 255, LWA_COLORKEY);
        }
    }

    /// Detaches an `eframe` secondary viewport from the main window (`GWLP_HWNDPARENT = 0`)
    /// so Windows does not hide floating lyrics or tray popups when the main window minimizes,
    /// and configures DWM for per-pixel alpha transparency without a system backdrop.
    pub fn detach_owner_window(title: &str) {
        static CONFIGURED_HWNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
        unsafe {
            let Some(hwnd) = find_own_window(title) else {
                return;
            };
            let raw = hwnd.0 as isize;
            let first_time = {
                let mut seen = CONFIGURED_HWNDS.lock().unwrap_or_else(|e| e.into_inner());
                seen.retain(|&h| IsWindow(Some(HWND(h as *mut std::ffi::c_void))).as_bool());
                if seen.contains(&raw) {
                    false
                } else {
                    seen.push(raw);
                    true
                }
            };
            if first_time {
                let backdrop = DWMSBT_NONE.0;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    (&raw const backdrop).cast(),
                    size_of::<i32>() as u32,
                );
                let margins = MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: 0 };
                let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
                let region = CreateRectRgn(0, 0, -1, -1);
                let bb = DWM_BLURBEHIND {
                    dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
                    fEnable: true.into(),
                    hRgnBlur: region,
                    fTransitionOnMaximized: false.into(),
                };
                let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
                if !region.is_invalid() {
                    let _ = DeleteObject(region.into());
                }
            }
            ensure_detached_topmost(hwnd);
        }
    }

    /// Returns true if the OS mouse cursor is currently inside our overlay window's
    /// bounding rect (even over `LWA_COLORKEY` transparent pixels).
    pub fn is_cursor_inside_window(title: &str) -> bool {
        unsafe {
            let Some(hwnd) = find_own_window(title) else {
                return false;
            };
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() {
                pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom
            } else {
                false
            }
        }
    }

    /// Configures a frameless translucent overlay window (such as `BitChord Lyrics`):
    /// detaches owner, strips native caption/min/max/sysmenu styles, disables DWM
    /// rounded corners and border, and subclasses `WM_NCCALCSIZE` / `WM_NCHITTEST`
    /// so there are no native caption buttons or dark frame while 8px edge/corner
    /// resizing still works natively.
    pub fn configure_overlay_window(title: &str) {
        static OVERLAY_HWNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
        unsafe {
            let Some(hwnd) = find_own_window(title) else {
                return;
            };
            let raw = hwnd.0 as isize;
            let first_time = {
                let mut seen = OVERLAY_HWNDS.lock().unwrap_or_else(|e| e.into_inner());
                seen.retain(|&h| IsWindow(Some(HWND(h as *mut std::ffi::c_void))).as_bool());
                if seen.contains(&raw) {
                    false
                } else {
                    seen.push(raw);
                    true
                }
            };

            let strip_mask = WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let new_style = (style & !strip_mask) | WS_POPUP.0 | WS_THICKFRAME.0;
            let style_changed = new_style != style;
            if style_changed {
                SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
            }

            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let layered_missing = (ex_style & WS_EX_LAYERED.0) == 0;
            if first_time || layered_missing {
                apply_transparent_overlay(hwnd);
            }
            if first_time {
                let corner = DWMWCP_DONOTROUND.0;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&raw const corner).cast(),
                    size_of::<i32>() as u32,
                );
                let border_none: u32 = DWMWA_COLOR_NONE;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR,
                    (&raw const border_none).cast(),
                    size_of::<u32>() as u32,
                );
                let _ = SetWindowSubclass(hwnd, Some(overlay_subclass_proc), OVERLAY_SUBCLASS_ID, 0);
            }

            if first_time || style_changed {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = SetLayeredWindowAttributes(hwnd, OVERLAY_COLORKEY, 255, LWA_COLORKEY);
            }

            ensure_detached_topmost(hwnd);
        }
    }

    unsafe extern "system" fn overlay_subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uid: usize,
        _ref_data: usize,
    ) -> LRESULT {
        if msg == WM_NCCALCSIZE && wparam.0 != 0 {
            return LRESULT(0);
        }
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        if msg == WM_NCHITTEST {
            unsafe {
                let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                if (ex_style & WS_EX_TRANSPARENT.0) != 0 {
                    return LRESULT(HTTRANSPARENT as isize);
                }
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                    let border = (8 * dpi + 48) / 96;
                    let left = x < rect.left + border;
                    let right = x >= rect.right - border;
                    let top = y < rect.top + border;
                    let bottom = y >= rect.bottom - border;
                    let hit = match (left, right, top, bottom) {
                        (true, _, true, _) => Some(HTTOPLEFT),
                        (_, true, true, _) => Some(HTTOPRIGHT),
                        (true, _, _, true) => Some(HTBOTTOMLEFT),
                        (_, true, _, true) => Some(HTBOTTOMRIGHT),
                        (true, _, _, _) => Some(HTLEFT),
                        (_, true, _, _) => Some(HTRIGHT),
                        (_, _, true, _) => Some(HTTOP),
                        (_, _, _, true) => Some(HTBOTTOM),
                        _ => None,
                    };
                    if let Some(code) = hit {
                        return LRESULT(code as isize);
                    }
                }
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    fn push_action(a: Action) {
        QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(a);
        if let Some(w) = WAKE.get() {
            w();
        }
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uid: usize,
        _ref_data: usize,
    ) -> LRESULT {
        let tb_msg = TASKBAR_MSG.load(Ordering::Relaxed);
        if tb_msg != 0 && msg == tb_msg {
            ADDED.store(false, Ordering::Relaxed);
            let st = LAST_STATE.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_default();
            apply(st);
        } else if msg == WM_POWERBROADCAST && matches!(wparam.0 as u32, 0x0007 | 0x0012) {
            // PBT_APMRESUMESUSPEND (0x0007) / PBT_APMRESUMEAUTOMATIC (0x0012)
            push_action(Action::PowerResume);
        } else if msg == WM_COMMAND && ((wparam.0 >> 16) as u32) == THBN_CLICKED {
            match (wparam.0 & 0xFFFF) as u32 {
                ID_SHUFFLE => push_action(Action::ToggleShuffle),
                ID_PREV => push_action(Action::Prev),
                ID_PLAY => push_action(Action::TogglePlay),
                ID_NEXT => push_action(Action::Next),
                ID_REPEAT => push_action(Action::CycleRepeat),
                _ => {}
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    fn apply(state: State) {
        let raw = WINDOW.load(Ordering::Relaxed);
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut _);
        unsafe {
            let Ok(tb): windows::core::Result<ITaskbarList3> = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            else {
                return;
            };
            if tb.HrInit().is_err() {
                return;
            }
            let light = is_light_taskbar();
            let icons = [
                make_icon(Glyph::Shuffle(state.shuffle), light),
                make_icon(Glyph::Prev, light),
                make_icon(if state.playing { Glyph::Pause } else { Glyph::Play }, light),
                make_icon(Glyph::Next, light),
                make_icon(Glyph::Repeat(state.repeat), light),
            ];
            let repeat_tip = match state.repeat {
                1 => "Repeat all",
                2 => "Repeat one",
                _ => "Repeat off",
            };
            let btns = [
                btn(ID_SHUFFLE, icons[0], if state.shuffle { "Shuffle on" } else { "Shuffle off" }, state.has_track),
                btn(ID_PREV, icons[1], "Previous", state.has_track),
                btn(ID_PLAY, icons[2], if state.playing { "Pause" } else { "Play" }, state.has_track),
                btn(ID_NEXT, icons[3], "Next", state.has_track && state.has_next),
                btn(ID_REPEAT, icons[4], repeat_tip, state.has_track),
            ];
            let res = if ADDED.load(Ordering::Relaxed) {
                tb.ThumbBarUpdateButtons(hwnd, &btns)
            } else {
                let r = tb.ThumbBarAddButtons(hwnd, &btns);
                if r.is_ok() {
                    ADDED.store(true, Ordering::Relaxed);
                }
                r
            };
            if res.is_err() && ADDED.load(Ordering::Relaxed) {
                ADDED.store(false, Ordering::Relaxed);
                if tb.ThumbBarAddButtons(hwnd, &btns).is_ok() {
                    ADDED.store(true, Ordering::Relaxed);
                }
            }
            for ic in icons {
                if !ic.0.is_null() {
                    let _ = DestroyIcon(ic);
                }
            }
        }
    }

    fn btn(id: u32, icon: HICON, tip: &str, enabled: bool) -> THUMBBUTTON {
        let mut b = THUMBBUTTON {
            dwMask: THB_FLAGS | THB_ICON | THB_TOOLTIP,
            iId: id,
            hIcon: icon,
            dwFlags: if enabled { THBF_ENABLED } else { THBF_DISABLED },
            ..Default::default()
        };
        for (dst, src) in b.szTip.iter_mut().zip(tip.encode_utf16()) {
            *dst = src;
        }
        b
    }

    fn is_light_taskbar() -> bool {
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("SystemUsesLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut val).cast()),
                Some(&raw mut size),
            )
        };
        ok.is_ok() && val != 0
    }

    #[derive(Clone, Copy)]
    enum Glyph {
        Shuffle(bool),
        Prev,
        Play,
        Pause,
        Next,
        Repeat(u8),
    }

    fn make_icon(glyph: Glyph, light_bg: bool) -> HICON {
        let base: (u8, u8, u8) = if light_bg { (28, 28, 32) } else { (245, 245, 248) };
        let active: (u8, u8, u8) = if light_bg { (200, 48, 48) } else { (255, 110, 110) };
        let (r, g, b) = match glyph {
            Glyph::Shuffle(true) => active,
            Glyph::Repeat(1 | 2) => active,
            _ => base,
        };
        let mut pixels = vec![0u8; (ICON_SIZE * ICON_SIZE * 4) as usize];
        for y in 0..ICON_SIZE {
            for x in 0..ICON_SIZE {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let d = match glyph {
                    Glyph::Play => sd_tri((px, py), (10.0, 7.0), (10.0, 25.0), (25.0, 16.0)),
                    Glyph::Pause => sd_box(px, py, 11.5, 16.0, 2.2, 8.5).min(sd_box(px, py, 20.5, 16.0, 2.2, 8.5)),
                    Glyph::Prev => sd_box(px, py, 8.5, 16.0, 1.5, 8.0).min(sd_tri((px, py), (24.0, 8.0), (24.0, 24.0), (11.0, 16.0))),
                    Glyph::Next => sd_box(px, py, 23.5, 16.0, 1.5, 8.0).min(sd_tri((px, py), (8.0, 8.0), (8.0, 24.0), (21.0, 16.0))),
                    Glyph::Shuffle(_) => {
                        let s1 = sd_seg(px, py, 6.0, 10.0, 12.0, 10.0)
                            .min(sd_seg(px, py, 12.0, 10.0, 20.0, 22.0))
                            .min(sd_seg(px, py, 20.0, 22.0, 25.0, 22.0));
                        let s2 = sd_seg(px, py, 6.0, 22.0, 12.0, 22.0)
                            .min(sd_seg(px, py, 12.0, 22.0, 20.0, 10.0))
                            .min(sd_seg(px, py, 20.0, 10.0, 25.0, 10.0));
                        let a1 = sd_seg(px, py, 22.0, 7.0, 26.0, 10.0).min(sd_seg(px, py, 22.0, 13.0, 26.0, 10.0));
                        let a2 = sd_seg(px, py, 22.0, 19.0, 26.0, 22.0).min(sd_seg(px, py, 22.0, 25.0, 26.0, 22.0));
                        s1.min(s2).min(a1).min(a2) - 1.3
                    }
                    Glyph::Repeat(mode) => {
                        let top = sd_seg(px, py, 7.0, 10.0, 24.0, 10.0)
                            .min(sd_seg(px, py, 7.0, 10.0, 7.0, 15.0))
                            .min(sd_seg(px, py, 21.0, 7.0, 25.0, 10.0))
                            .min(sd_seg(px, py, 21.0, 13.0, 25.0, 10.0));
                        let bot = sd_seg(px, py, 8.0, 22.0, 25.0, 22.0)
                            .min(sd_seg(px, py, 25.0, 17.0, 25.0, 22.0))
                            .min(sd_seg(px, py, 11.0, 19.0, 7.0, 22.0))
                            .min(sd_seg(px, py, 11.0, 25.0, 7.0, 22.0));
                        let mut d = top.min(bot) - 1.3;
                        if mode == 2 {
                            d = d.min(sd_circle(px, py, 16.0, 16.0, 2.3));
                        }
                        d
                    }
                };
                let cov = (0.75 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (cov * 255.0).round() as u8;
                    let idx = ((y * ICON_SIZE + x) * 4) as usize;
                    // Premultiplied BGRA for 32-bit DIB
                    let pm = |c: u8| ((u16::from(c) * u16::from(a)) / 255) as u8;
                    pixels[idx] = pm(b);
                    pixels[idx + 1] = pm(g);
                    pixels[idx + 2] = pm(r);
                    pixels[idx + 3] = a;
                }
            }
        }

        unsafe {
            let hdc = GetDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: ICON_SIZE,
                    biHeight: -ICON_SIZE,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(hbm_color) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &raw mut bits, None, 0) else {
                let _ = ReleaseDC(None, hdc);
                return HICON::default();
            };
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
            }
            let hbm_mask = CreateBitmap(ICON_SIZE, ICON_SIZE, 1, 1, None);
            let ii = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let hicon = CreateIconIndirect(&ii).unwrap_or_default();
            let _ = DeleteObject(hbm_color.into());
            let _ = DeleteObject(hbm_mask.into());
            let _ = ReleaseDC(None, hdc);
            hicon
        }
    }

    fn sd_circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
        (px - cx).hypot(py - cy) - r
    }

    fn sd_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32) -> f32 {
        let dx = (px - cx).abs() - hw;
        let dy = (py - cy).abs() - hh;
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)
    }

    fn sd_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
        let (pax, pay) = (px - ax, py - ay);
        let (bax, bay) = (bx - ax, by - ay);
        let denom = bax * bax + bay * bay;
        let h = if denom > 0.0 { ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0) } else { 0.0 };
        (pax - bax * h).hypot(pay - bay * h)
    }

    fn sd_tri((px, py): (f32, f32), (ax, ay): (f32, f32), (bx, by): (f32, f32), (cx, cy): (f32, f32)) -> f32 {
        let d0 = sd_seg(px, py, ax, ay, bx, by);
        let d1 = sd_seg(px, py, bx, by, cx, cy);
        let d2 = sd_seg(px, py, cx, cy, ax, ay);
        let s0 = (bx - ax) * (py - ay) - (by - ay) * (px - ax);
        let s1 = (cx - bx) * (py - by) - (cy - by) * (px - bx);
        let s2 = (ax - cx) * (py - cy) - (ay - cy) * (px - cx);
        let inside = (s0 >= 0.0 && s1 >= 0.0 && s2 >= 0.0) || (s0 <= 0.0 && s1 <= 0.0 && s2 <= 0.0);
        let d = d0.min(d1).min(d2);
        if inside { -d } else { d }
    }
}
