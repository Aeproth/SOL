pub mod island;
pub mod spring;
pub mod tui;

pub use island::*;
pub use spring::*;
pub use tui::*;

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, SetWindowDisplayAffinity,
    WDA_EXCLUDEFROMCAPTURE,
};

/// Stealth Screen-Share Guard (`WDA_EXCLUDEFROMCAPTURE`, #265):
/// Keeps SOL's Skydive Icon & Bubble visible locally while 100% invisible on Discord/Teams/Zoom screen shares!
pub fn apply_stealth_exclude_from_capture(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        SetWindowDisplayAffinity(HWND(hwnd as *mut core::ffi::c_void), WDA_EXCLUDEFROMCAPTURE).is_ok()
    }
}

/// Applies `WDA_EXCLUDEFROMCAPTURE` to EVERY visible top-level window owned by the current `sol ui` process
/// (covering both the floating Sol Icon viewport and the independent movable Skydive Text Bubble viewport!).
pub fn apply_stealth_to_all_own_windows() -> usize {
    struct State {
        pid: u32,
        count: usize,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, data: LPARAM) -> BOOL {
        let st = unsafe { &mut *(data.0 as *mut State) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut wpid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut wpid)) };
        if wpid == st.pid && apply_stealth_exclude_from_capture(hwnd.0 as isize) {
            st.count += 1;
        }
        BOOL(1)
    }
    let mut state = State {
        pid: unsafe { GetCurrentProcessId() },
        count: 0,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut state as *mut _ as isize));
    }
    state.count
}
