pub mod island;
pub mod spring;
pub mod tui;

pub use island::*;
pub use spring::*;
pub use tui::*;

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetCursorPos, GetForegroundWindow, GetSystemMetrics,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, SM_CXSCREEN,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, WDA_EXCLUDEFROMCAPTURE,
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

/// Applies `WDA_EXCLUDEFROMCAPTURE` to EVERY visible top-level window owned by the current `sol ui` process.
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

/// Finds a visible top-level HWND owned by this `sol ui` process matching `exact_title` (`"Sol"` or `"Sol Bubble"`).
pub fn find_own_window_by_title(exact_title: &str) -> isize {
    struct Query<'a> {
        pid: u32,
        title: &'a str,
        found: isize,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, data: LPARAM) -> BOOL {
        let q = unsafe { &mut *(data.0 as *mut Query<'_>) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut wpid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut wpid)) };
        if wpid != q.pid {
            return BOOL(1);
        }
        let mut buf = [0u16; 128];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            if title == q.title {
                q.found = hwnd.0 as isize;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut q = Query {
        pid: unsafe { GetCurrentProcessId() },
        title: exact_title,
        found: 0,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut q as *mut _ as isize));
    }
    q.found
}

pub fn is_valid_window(hwnd: isize) -> bool {
    hwnd != 0 && unsafe { IsWindow(Some(HWND(hwnd as *mut core::ffi::c_void))) }.as_bool()
}

pub fn get_cursor_and_lbutton() -> Option<([i32; 2], bool)> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt).ok()? };
    let down = (unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000) != 0;
    Some(([pt.x, pt.y], down))
}

pub fn get_window_top_left_px(hwnd: isize) -> Option<[i32; 2]> {
    if hwnd == 0 {
        return None;
    }
    let mut rc = RECT::default();
    unsafe { GetWindowRect(HWND(hwnd as *mut core::ffi::c_void), &mut rc).ok()? };
    Some([rc.left, rc.top])
}

pub fn move_window_px(hwnd: isize, x: i32, y: i32) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            HWND(hwnd as *mut core::ffi::c_void),
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub fn primary_screen_width_px() -> i32 {
    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    if w > 640 { w } else { 1920 }
}

/// Brings our own `sol ui` window cleanly to the Windows foreground (so `Alt+Space` immediately lets Levi type!).
pub fn force_foreground_hwnd(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let h = HWND(hwnd as *mut core::ffi::c_void);
    unsafe {
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = ShowWindow(h, SW_SHOW);
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}
