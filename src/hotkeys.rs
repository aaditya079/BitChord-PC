//! Global system hotkeys (Windows): control playback, track navigation, volume,
//! and track rating while gaming or running BitChord minimized.

use crossbeam_channel::Receiver;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalKey {
    TogglePlay,
    Next,
    Prev,
    VolumeUp,
    VolumeDown,
    Like,
    DesktopLyrics,
    CycleEq,
    ToggleEdgeGlow,
    ToggleLyricsView,
}

pub struct HotkeysManager {
    rx: Receiver<GlobalKey>,
    #[cfg(target_os = "windows")]
    thread_id: u32,
    #[cfg(target_os = "windows")]
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl HotkeysManager {
    pub fn rx(&self) -> &Receiver<GlobalKey> {
        &self.rx
    }

    #[cfg(target_os = "windows")]
    pub fn new() -> Option<Self> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);

        let join_handle = std::thread::Builder::new()
            .name("global-hotkeys".into())
            .spawn(move || {
                let tid = unsafe { win::GetCurrentThreadId() };
                let mut msg = win::MSG {
                    hwnd: std::ptr::null_mut(),
                    message: 0,
                    wParam: 0,
                    lParam: 0,
                    time: 0,
                    pt: win::POINT { x: 0, y: 0 },
                };
                // Force creation of the thread message queue before signaling readiness.
                unsafe {
                    win::PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, win::PM_NOREMOVE);
                }
                ready_tx.send(tid).ok();

                let mods = win::MOD_CONTROL | win::MOD_ALT | win::MOD_NOREPEAT;
                unsafe {
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 1, mods, win::VK_SPACE);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 2, mods, win::VK_RIGHT);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 3, mods, win::VK_LEFT);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 4, mods, win::VK_UP);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 5, mods, win::VK_DOWN);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 6, mods, win::VK_L);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 7, mods, win::VK_D);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 8, mods, win::VK_E);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 9, mods, win::VK_G);
                    let _ = win::RegisterHotKey(std::ptr::null_mut(), 10, mods, win::VK_P);
                }

                while unsafe { win::GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                    if msg.message == win::WM_HOTKEY {
                        let key = match msg.wParam {
                            1 => Some(GlobalKey::TogglePlay),
                            2 => Some(GlobalKey::Next),
                            3 => Some(GlobalKey::Prev),
                            4 => Some(GlobalKey::VolumeUp),
                            5 => Some(GlobalKey::VolumeDown),
                            6 => Some(GlobalKey::Like),
                            7 => Some(GlobalKey::DesktopLyrics),
                            8 => Some(GlobalKey::CycleEq),
                            9 => Some(GlobalKey::ToggleEdgeGlow),
                            10 => Some(GlobalKey::ToggleLyricsView),
                            _ => None,
                        };
                        if let Some(k) = key
                            && tx.send(k).is_err() {
                                break;
                            }
                    }
                }

                unsafe {
                    for id in 1..=10 {
                        win::UnregisterHotKey(std::ptr::null_mut(), id);
                    }
                }
            })
            .ok()?;

        let thread_id = ready_rx.recv().ok()?;
        Some(Self {
            rx,
            thread_id,
            join_handle: Some(join_handle),
        })
    }

    #[cfg(not(target_os = "windows"))]
    pub fn new() -> Option<Self> {
        let (_tx, rx) = crossbeam_channel::unbounded();
        Some(Self { rx })
    }
}

#[cfg(target_os = "windows")]
impl Drop for HotkeysManager {
    fn drop(&mut self) {
        unsafe {
            for _ in 0..10 {
                if win::PostThreadMessageW(self.thread_id, win::WM_QUIT, 0, 0) != 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        if let Some(h) = self.join_handle.take() {
            // Never block the main UI thread during shutdown or settings toggles with an untimed .join().
            // Doing so causes Windows to flag the process as unresponsive (Cross-thread hang 1002).
            let _ = std::thread::Builder::new()
                .name("hotkeys-cleanup".into())
                .spawn(move || {
                    let _ = h.join();
                });
        }
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::ffi::c_void;

    pub const MOD_ALT: u32 = 0x0001;
    pub const MOD_CONTROL: u32 = 0x0002;
    pub const MOD_NOREPEAT: u32 = 0x4000;
    pub const WM_HOTKEY: u32 = 0x0312;
    pub const WM_QUIT: u32 = 0x0012;
    pub const PM_NOREMOVE: u32 = 0x0000;

    pub const VK_SPACE: u32 = 0x20;
    pub const VK_LEFT: u32 = 0x25;
    pub const VK_UP: u32 = 0x26;
    pub const VK_RIGHT: u32 = 0x27;
    pub const VK_DOWN: u32 = 0x28;
    pub const VK_D: u32 = 0x44;
    pub const VK_E: u32 = 0x45;
    pub const VK_G: u32 = 0x47;
    pub const VK_L: u32 = 0x4C;
    pub const VK_P: u32 = 0x50;

    #[repr(C)]
    #[allow(clippy::upper_case_acronyms)]
    pub struct POINT {
        pub x: i32,
        pub y: i32,
    }

    #[repr(C)]
    #[allow(non_snake_case, clippy::upper_case_acronyms)]
    pub struct MSG {
        pub hwnd: *mut c_void,
        pub message: u32,
        pub wParam: usize,
        pub lParam: isize,
        pub time: u32,
        pub pt: POINT,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn RegisterHotKey(hWnd: *mut c_void, id: i32, fsModifiers: u32, vk: u32) -> i32;
        pub fn UnregisterHotKey(hWnd: *mut c_void, id: i32) -> i32;
        pub fn PeekMessageW(lpMsg: *mut MSG, hWnd: *mut c_void, wMsgFilterMin: u32, wMsgFilterMax: u32, wRemoveMsg: u32) -> i32;
        pub fn GetMessageW(lpMsg: *mut MSG, hWnd: *mut c_void, wMsgFilterMin: u32, wMsgFilterMax: u32) -> i32;
        pub fn PostThreadMessageW(idThread: u32, Msg: u32, wParam: usize, lParam: isize) -> i32;
        pub fn GetCurrentThreadId() -> u32;
    }
}
