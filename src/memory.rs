//! Working-set memory trimming when the main window is minimized or hidden to tray.
//!
//! Calls `SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0)`
//! once per hide/minimize transition so Windows reclaims unused UI/texture pages while
//! the audio feeder thread keeps playing uninterrupted.

use std::sync::atomic::{AtomicBool, Ordering};

static WAS_HIDDEN: AtomicBool = AtomicBool::new(false);

/// Call once per frame with `hidden = self.hidden_to_tray || minimized`.
/// Trims the Windows working set on the `false -> true` edge only.
pub fn on_visibility_change(hidden: bool) {
    let prev = WAS_HIDDEN.swap(hidden, Ordering::Relaxed);
    if hidden && !prev {
        trim_working_set();
    }
}

#[cfg(windows)]
pub fn trim_working_set() {
    use windows::Win32::System::Memory::{SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx};
    use windows::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let proc = GetCurrentProcess();
        let _ = SetProcessWorkingSetSizeEx(proc, usize::MAX, usize::MAX, SETPROCESSWORKINGSETSIZEEX_FLAGS(0));
    }
}

#[cfg(not(windows))]
pub fn trim_working_set() {}
