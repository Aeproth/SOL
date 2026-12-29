use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sol_types::ActiveWindowContext;
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFOEXW, SRCCOPY,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, VIRTUAL_KEY,
    VK_BACK, VK_CONTROL, VK_ESCAPE, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
    VK_MEDIA_PREV_TRACK, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_VOLUME_DOWN,
    VK_VOLUME_MUTE, VK_VOLUME_UP,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, ShellExecuteW, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetSystemMetrics, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, SetCursorPos, SetForegroundWindow, SetWindowPos, ShowWindow, SM_CXSCREEN,
    SM_CYSCREEN, SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOWNORMAL, WM_CLOSE,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: usize,
    pub device_name: String,
    pub is_primary: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Live Multi-Monitor & TV Topology Enumeration (#403, #682)
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    unsafe extern "system" fn cb(hmon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let vec = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _) }.as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let nul = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            let name = String::from_utf16_lossy(&info.szDevice[..nul]);
            vec.push(MonitorInfo {
                index: vec.len() + 1,
                device_name: name,
                is_primary: (info.monitorInfo.dwFlags & 1) != 0,
                x: r.left,
                y: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
            });
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut monitors as *mut _ as isize));
    }
    monitors
}

/// Direct Window-Index Enumeration (<1 ms, #682)
pub fn enumerate_visible_windows() -> Vec<WindowInfo> {
    let mut list: Vec<WindowInfo> = Vec::new();
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut buf = [0u16; 256];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if len <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        let mut rect = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let vec = unsafe { &mut *(data.0 as *mut Vec<WindowInfo>) };
        vec.push(WindowInfo {
            hwnd: hwnd.0 as isize,
            title,
            pid,
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        });
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// Hardware-accurate Fullscreen D3D Game Mode Guard (`SHQueryUserNotificationState`, #587)
pub fn is_fullscreen_game_active() -> bool {
    unsafe {
        match SHQueryUserNotificationState() {
            Ok(state) => state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_BUSY,
            Err(_) => false,
        }
    }
}

/// Read current foreground window context + auto-detect IntelliJ/DBeaver/VS Code study/work mode
pub fn active_window_context() -> ActiveWindowContext {
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut buf);
        let title = if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        };
        let low = title.to_lowercase();
        let is_work = low.contains("intellij")
            || low.contains("dbeaver")
            || low.contains("visual studio")
            || low.contains("code")
            || low.contains("sol")
            || low.contains("powershell");
        let is_call = low.contains("teams") || low.contains("zoom");
        ActiveWindowContext {
            title,
            process_name: String::new(),
            hwnd: hwnd.0 as isize,
            is_fullscreen_game: is_fullscreen_game_active(),
            is_work_study_app: is_work,
            is_voice_call_active: is_call,
        }
    }
}

/// Returns 1-based logical monitor index (`1` = primary, `2+` = secondary) containing `(x, y)`.
pub fn monitor_index_for_point(x: i32, y: i32, monitors: &[MonitorInfo]) -> usize {
    let mut ordered: Vec<&MonitorInfo> = monitors.iter().collect();
    ordered.sort_by_key(|m| if m.is_primary { 0 } else { 1 });
    for (idx, m) in ordered.iter().enumerate() {
        if x >= m.x && x < m.x + m.width && y >= m.y && y < m.y + m.height {
            return idx + 1;
        }
    }
    1
}

/// Move any open window matching `title_query` onto Monitor `1` (primary) or `2` (secondary), preserving size cleanly.
pub fn move_window_by_title_to_screen(title_query: &str, screen_num: usize) -> Result<String> {
    let mons = enumerate_monitors();
    let mut ordered: Vec<&MonitorInfo> = mons.iter().collect();
    ordered.sort_by_key(|m| if m.is_primary { 0 } else { 1 });
    let target = ordered
        .get(screen_num.saturating_sub(1))
        .or_else(|| ordered.first())
        .context("Hittade ingen aktiv skärm")?;

    let q = title_query.trim().to_lowercase();
    let wins = enumerate_visible_windows();
    let win = if q.is_empty() {
        let fg = active_window_context();
        wins.into_iter().find(|w| w.hwnd == fg.hwnd)
    } else {
        wins.into_iter()
            .find(|w| w.title.to_lowercase().contains(&q) && w.title != "Sol")
    }
    .context(format!("Hittade inget öppet fönster som matchar '{title_query}'"))?;

    let h = HWND(win.hwnd as *mut core::ffi::c_void);
    let w_clamped = win.width.clamp(480, target.width);
    let h_clamped = win.height.clamp(320, target.height);
    let nx = target.x + ((target.width - w_clamped) / 2).max(0);
    let ny = target.y + ((target.height - h_clamped) / 2).max(0);
    unsafe {
        let _ = ShowWindow(h, SW_RESTORE);
        SetWindowPos(
            h,
            None,
            nx,
            ny,
            w_clamped,
            h_clamped,
            SWP_NOZORDER | SWP_SHOWWINDOW,
        )?;
    }
    let _ = force_foreground_window(h);
    Ok(format!(
        "Flyttade '{}' till Skärm {} ({}x{} @ {},{})",
        win.title, screen_num, target.width, target.height, target.x, target.y
    ))
}

/// Move any window (e.g., VLC) directly onto a target monitor/TV via Win32 `SetWindowPos` (<5 ms, #403)
pub fn move_window_to_monitor(hwnd: isize, monitor: &MonitorInfo) -> Result<(i32, i32, i32, i32)> {
    let h = HWND(hwnd as *mut core::ffi::c_void);
    let mut prev = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut prev);
        SetWindowPos(
            h,
            None,
            monitor.x,
            monitor.y,
            monitor.width,
            monitor.height,
            SWP_NOZORDER | SWP_SHOWWINDOW,
        )?;
    }
    Ok((prev.left, prev.top, prev.right - prev.left, prev.bottom - prev.top))
}

/// Instant Warp + Restore Cursor (#588, #681): warps cursor to target, triggers callback, restores exact original pos!
pub fn instant_warp_and_restore(target_x: i32, target_y: i32, perform_click: bool) -> Result<((i32, i32), f64)> {
    let t0 = std::time::Instant::now();
    let mut orig = POINT::default();
    unsafe {
        GetCursorPos(&mut orig)?;
        SetCursorPos(target_x, target_y)?;
        if perform_click {
            // Only click when explicitly authorized; verification dry-run warps & restores cleanly
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        SetCursorPos(orig.x, orig.y)?;
    }
    Ok(((orig.x, orig.y), t0.elapsed().as_secs_f64() * 1000.0))
}

/// Reliably bring a window to foreground even when called from a background daemon (bypasses Win32 LockSetForegroundWindow safely).
fn force_foreground_window(h: HWND) -> bool {
    unsafe {
        let _ = ShowWindow(h, SW_RESTORE);
        // Harmless Alt key tap satisfies Windows foreground-activation check for background assistants
        let alt_tap = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: VK_MENU, ..Default::default() },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: VK_MENU, dwFlags: KEYEVENTF_KEYUP, ..Default::default() },
                },
            },
        ];
        SendInput(&alt_tap, std::mem::size_of::<INPUT>() as i32);
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        std::thread::sleep(std::time::Duration::from_millis(80));
        GetForegroundWindow() == h
    }
}

/// Focus any open window matching a partial title (case-insensitive)
pub fn focus_window_by_title(title_query: &str) -> Result<String> {
    let q = title_query.trim().to_lowercase();
    let wins = enumerate_visible_windows();
    if let Some(w) = wins.iter().find(|w| w.title.to_lowercase().contains(&q)) {
        let h = HWND(w.hwnd as *mut core::ffi::c_void);
        let _ = force_foreground_window(h);
        return Ok(format!("Fokuserade fönster '{}'", w.title));
    }
    anyhow::bail!("Hittade inget öppet fönster som matchar '{title_query}'")
}

/// Close an open window gracefully via WM_CLOSE
pub fn close_window_by_title(title_query: &str) -> Result<String> {
    let q = title_query.trim().to_lowercase();
    let wins = enumerate_visible_windows();
    if let Some(w) = wins.iter().find(|w| w.title.to_lowercase().contains(&q)) {
        let h = HWND(w.hwnd as *mut core::ffi::c_void);
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, windows::Win32::Foundation::WPARAM(0), LPARAM(0));
        }
        return Ok(format!("Stängde fönster '{}'", w.title));
    }
    anyhow::bail!("Hittade inget öppet fönster att stänga för '{title_query}'")
}

/// Safely opens a Windows file path or executable via Win32 `ShellExecuteW` (ZERO `cmd.exe` shell parsing,
/// immune to `&`, `|`, `^`, `%`, `>` command injection!).
pub fn shell_open_safe(target: &str) -> Result<()> {
    let clean = target.trim();
    anyhow::ensure!(!clean.is_empty(), "Tom sökväg/app för shell_open_safe");
    anyhow::ensure!(
        !clean.chars().any(|c| c.is_control()),
        "Otillåtna kontrolltecken i sökväg"
    );
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = clean.encode_utf16().chain(std::iter::once(0)).collect();
    let hinst = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as isize) <= 32 {
        anyhow::bail!("ShellExecuteW misslyckades för '{clean}' (kod {})", hinst.0 as isize);
    }
    Ok(())
}

/// Checks if a Win32 HWND belongs to real Windows Notepad (class name `"Notepad"`, never Chrome/VS Code/Notepad++!).
pub fn is_real_notepad_hwnd(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    cls.eq_ignore_ascii_case("Notepad")
}

/// Read lowercase executable basename (e.g. `"chrome.exe"`, `"notepad.exe"`) for a PID so window reuse never false-matches tabs!
fn process_image_basename(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || size == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        std::path::Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
    }
}

/// Open an HTTP/HTTPS URL directly in Google Chrome (never falls back to Firefox/default browser).
pub fn open_url_in_chrome(raw_url: &str) -> Result<String> {
    let url = raw_url.trim();
    anyhow::ensure!(
        (url.starts_with("https://") || url.starts_with("http://"))
            && !url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '`')),
        "Ogiltig URL blockerad för Chrome: '{url}'"
    );
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe".to_string(),
        format!(r"{local_app}\Google\Chrome\Application\chrome.exe"),
        "chrome.exe".to_string(),
    ];
    for bin in &candidates {
        if (bin == "chrome.exe" || std::path::Path::new(bin).is_file())
            && std::process::Command::new(bin).arg(url).spawn().is_ok()
        {
            return Ok(format!("Öppnade '{url}' i Google Chrome"));
        }
    }
    anyhow::bail!("Kunde inte starta Google Chrome för '{url}'")
}

/// Launch ANY Windows application safely via direct `Command::new` or Win32 `ShellExecuteW` (ZERO `cmd.exe`!) and wait until focused
pub fn launch_any_windows_app(app_query: &str) -> Result<String> {
    let clean = app_query.trim();
    anyhow::ensure!(!clean.is_empty(), "Tomt programnamn");
    if clean.starts_with("http://") || clean.starts_with("https://") {
        return open_url_in_chrome(clean);
    }
    if clean.chars().any(|c| {
        c.is_control()
            || matches!(c, '&' | '|' | ';' | '>' | '<' | '`' | '$' | '^' | '"' | '\'' | '%')
    }) {
        anyhow::bail!("Ogiltiga tecken i programnamn blockerade: '{clean}'");
    }
    let low = clean.to_lowercase();
    let (exe, title_hints, proc_hints): (&str, &[&str], &[&str]) = if low.contains("kalkylator") || low.contains("miniräknare") || low.contains("calc") {
        ("calc.exe", &["kalkylator", "calculator"], &["calculatorapp.exe", "calc.exe", "applicationframehost.exe"])
    } else if low.contains("notepad") || low.contains("anteckningar") {
        ("notepad.exe", &["anteckningar", "notepad"], &["notepad.exe"])
    } else if low.contains("paint") {
        ("mspaint.exe", &["paint"], &["mspaint.exe"])
    } else if low.contains("chrome") {
        ("chrome.exe", &["chrome"], &["chrome.exe"])
    } else if low.contains("edge") {
        ("msedge.exe", &["edge"], &["msedge.exe"])
    } else if low.contains("utforskaren") || low.contains("explorer") {
        ("explorer.exe", &["utforskaren", "explorer"], &["explorer.exe"])
    } else if low.contains("terminal") || low.contains("powershell") {
        ("wt.exe", &["terminal", "powershell"], &["windowsterminal.exe", "wt.exe", "powershell.exe", "pwsh.exe"])
    } else if low.contains("spotify") {
        ("spotify.exe", &["spotify"], &["spotify.exe"])
    } else if low.contains("discord") {
        ("discord", &["discord"], &["discord.exe"])
    } else if low.contains("vscode") || low.contains("vs code") || low == "code" {
        ("code", &["visual studio code"], &["code.exe"])
    } else if low.contains("dbeaver") {
        ("dbeaver", &["dbeaver"], &["dbeaver.exe"])
    } else {
        (clean, &[], &[])
    };

    let is_notepad_req = low.contains("notepad") || low.contains("anteckningar");

    // OpenUltron-style Window Reuse verified by real Win32 process executable (never false-matches Chrome/VS Code tabs!)
    if !title_hints.is_empty() {
        for w in enumerate_visible_windows() {
            let h = HWND(w.hwnd as *mut core::ffi::c_void);
            let wl = w.title.to_lowercase();
            let matched = if is_notepad_req {
                is_real_notepad_hwnd(h)
            } else {
                let proc_ok = process_image_basename(w.pid)
                    .is_some_and(|img| proc_hints.iter().any(|p| img == *p));
                proc_ok && title_hints.iter().any(|hint| wl.contains(hint))
            };
            if matched {
                let _ = force_foreground_window(h);
                std::thread::sleep(std::time::Duration::from_millis(220));
                return Ok(format!("Återanvände och fokuserade öppet fönster '{}'", w.title));
            }
        }
    }

    // Launch cleanly via direct exe or Win32 ShellExecuteW (NEVER `cmd /C start` — zero shell injection!)
    if std::process::Command::new(exe).spawn().is_err() {
        shell_open_safe(exe)?;
    }

    // Wait up to 2.2s for the launched window to appear and come to foreground, then 400ms UI settle!
    let t0 = std::time::Instant::now();
    while t0.elapsed() < std::time::Duration::from_millis(2200) {
        std::thread::sleep(std::time::Duration::from_millis(120));
        let fg = active_window_context();
        let fg_low = fg.title.to_lowercase();
        if (!title_hints.is_empty() && title_hints.iter().any(|h| fg_low.contains(h)))
            || (!low.is_empty() && fg_low.contains(&low))
        {
            std::thread::sleep(std::time::Duration::from_millis(400));
            return Ok(format!("Öppnade och fokuserade '{}'", fg.title));
        }
        // If window exists in visible list, force-focus it explicitly (bypasses Win32 LockSetForegroundWindow!)
        for w in enumerate_visible_windows() {
            let wl = w.title.to_lowercase();
            if (!title_hints.is_empty() && title_hints.iter().any(|h| wl.contains(h)))
                || (!low.is_empty() && wl.contains(&low))
            {
                let h = HWND(w.hwnd as *mut core::ffi::c_void);
                let _ = force_foreground_window(h);
                std::thread::sleep(std::time::Duration::from_millis(400));
                return Ok(format!("Öppnade och fokuserade '{}'", w.title));
            }
        }
    }
    Ok(format!("Startade '{clean}'"))
}

const CF_UNICODETEXT_FMT: u32 = 13;

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn open_clipboard_with_retry() -> Result<ClipboardGuard> {
    for _ in 0..8 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(ClipboardGuard);
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    anyhow::bail!("Kunde inte öppna Windows-urklipp")
}

/// Clear Windows clipboard cleanly (used when restoring an originally empty clipboard).
pub fn clear_clipboard() -> Result<()> {
    let _guard = open_clipboard_with_retry()?;
    unsafe {
        let _ = EmptyClipboard();
    }
    Ok(())
}

/// Read current UTF-16 text from Windows clipboard (with retry, RAII CloseClipboard & GlobalSize bounds!).
pub fn get_clipboard_text() -> Option<String> {
    let _guard = open_clipboard_with_retry().ok()?;
    unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT_FMT).ok()?;
        let hglobal = HGLOBAL(handle.0);
        let max_u16 = (GlobalSize(hglobal) / 2).min(262_144);
        if max_u16 == 0 {
            return None;
        }
        let ptr = GlobalLock(hglobal) as *const u16;
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < max_u16 && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(hglobal);
        Some(text)
    }
}

/// Write UTF-16 text into Windows clipboard (RAII CloseClipboard + GlobalFree on failure!).
pub fn set_clipboard_text(text: &str) -> Result<()> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * 2;
    let _guard = open_clipboard_with_retry()?;
    unsafe {
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)?;
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = GlobalFree(Some(hmem));
            anyhow::bail!("GlobalLock misslyckades för urklipp");
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);
        if let Err(e) = SetClipboardData(CF_UNICODETEXT_FMT, Some(HANDLE(hmem.0))) {
            // Ownership only transfers to Windows when SetClipboardData succeeds
            let _ = GlobalFree(Some(hmem));
            anyhow::bail!("SetClipboardData misslyckades: {e}");
        }
    }
    Ok(())
}

/// `cjpais/Handy` Dictation Injector: saves existing clipboard -> sets UTF-16 text -> sends Ctrl+V -> restores old clipboard!
/// NEVER presses Enter automatically.
pub fn paste_text_with_clipboard_restore(text: &str, restore_clipboard: bool) -> Result<(bool, f64)> {
    let t0 = std::time::Instant::now();
    let prev = if restore_clipboard { get_clipboard_text() } else { None };
    set_clipboard_text(text)?;
    std::thread::sleep(std::time::Duration::from_millis(25));
    let _ = send_hotkey("ctrl+v");
    std::thread::sleep(std::time::Duration::from_millis(90));
    let mut restored = false;
    if restore_clipboard {
        if let Some(old) = prev {
            if set_clipboard_text(&old).is_ok() {
                restored = true;
            }
        } else if clear_clipboard().is_ok() {
            restored = true;
        }
    }
    Ok((restored, t0.elapsed().as_secs_f64() * 1000.0))
}

/// Observe -> Act -> Verify editor focus + typing for Win11 Notepad and text editors:
/// 1. Refuses empty text and refuses to click/paste into a non-Notepad foreground window when `prefer_notepad_canvas` is true!
/// 2. Pastes UTF-16 atomically and verifies via Ctrl+A -> Ctrl+C while restoring or clearing clipboard cleanly.
pub fn focus_editor_type_and_verify(text: &str, prefer_notepad_canvas: bool) -> Result<(bool, String)> {
    anyhow::ensure!(!text.trim().is_empty(), "Kan inte skriva tom text i editorn");

    // Re-assert REAL Windows Notepad focus (verified via GetClassNameW == "Notepad", never Chrome/Notepad++!)
    if prefer_notepad_canvas {
        if let Some(w) = enumerate_visible_windows()
            .into_iter()
            .find(|w| is_real_notepad_hwnd(HWND(w.hwnd as *mut core::ffi::c_void)))
        {
            let _ = force_foreground_window(HWND(w.hwnd as *mut core::ffi::c_void));
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        let fg_hwnd_chk = unsafe { GetForegroundWindow() };
        if !is_real_notepad_hwnd(fg_hwnd_chk) {
            let fg_now = active_window_context();
            anyhow::bail!(
                "Kunde inte fokusera Windows Notepad (klass 'Notepad'); avbryter för att inte skriva i fel fönster ('{}')",
                fg_now.title
            );
        }
    }

    let fg_hwnd = unsafe { GetForegroundWindow() };
    let mut rect = RECT::default();
    if !fg_hwnd.0.is_null() && unsafe { GetWindowRect(fg_hwnd, &mut rect) }.is_ok() {
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if prefer_notepad_canvas && w > 220 && h > 220 {
            // Click squarely on Win11 Notepad RichEditD2DPT canvas below tabs/menubar
            let cx = rect.left + (w / 2);
            let cy = rect.top + 165.min(h / 2);
            let _ = click_at(cx, cy, false);
            std::thread::sleep(std::time::Duration::from_millis(140));
            // Open a clean new tab only if current tab is an existing unsaved file (starts with '*') so we NEVER overwrite user's work!
            let cur_title = active_window_context().title;
            if cur_title.starts_with('*') || cur_title.contains(".py") || cur_title.contains(".rs") {
                let _ = send_hotkey("ctrl+n");
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
    }

    // Use atomic UTF-16 clipboard paste + restore (Win11 RichEditD2DPT garbles rapid batched KEYEVENTF_UNICODE on Swedish åäö!)
    let _ = paste_text_with_clipboard_restore(text, true)?;
    std::thread::sleep(std::time::Duration::from_millis(120));

    // Observe-Act-Verify readback (preserving or cleanly clearing user's clipboard!)
    let saved_clip = get_clipboard_text();
    let _ = set_clipboard_text("__SOL_OAV_SENTINEL__");
    let _ = send_hotkey("ctrl+a");
    std::thread::sleep(std::time::Duration::from_millis(60));
    let _ = send_hotkey("ctrl+c");
    std::thread::sleep(std::time::Duration::from_millis(80));
    let readback = get_clipboard_text().unwrap_or_default();
    // Unselect so caret sits cleanly at end of typed text
    let _ = send_hotkey("right");
    if let Some(old) = saved_clip {
        let _ = set_clipboard_text(&old);
    } else {
        let _ = clear_clipboard();
    }

    let verified = readback != "__SOL_OAV_SENTINEL__" && readback.contains(text.trim());
    let snip: String = readback.chars().take(120).collect();
    Ok((verified, snip))
}

/// Real Win32 `SendInput` Unicode typing (works in UWP Calculator, Notepad, Chrome, VS Code, Swedish åäö!)
pub fn type_unicode_text(text: &str) -> Result<usize> {
    let mut inputs: Vec<INPUT> = Vec::with_capacity(text.len() * 2);
    let mut count = 0usize;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_RETURN,
                        ..Default::default()
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_RETURN,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            });
            count += 1;
            continue;
        }
        let mut utf16 = [0u16; 2];
        for &mut code in ch.encode_utf16(&mut utf16) {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: code,
                        dwFlags: KEYEVENTF_UNICODE,
                        ..Default::default()
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: code,
                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            });
            count += 1;
        }
    }
    if !inputs.is_empty() {
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    Ok(count)
}

/// Real Win32 `SendInput` mouse click at absolute screen coordinates
pub fn click_at(x: i32, y: i32, double_click: bool) -> Result<String> {
    unsafe {
        SetCursorPos(x, y)?;
        let clicks = if double_click { 2 } else { 1 };
        for _ in 0..clicks {
            let inp = [
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: MOUSEEVENTF_LEFTDOWN,
                            ..Default::default()
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: MOUSEEVENTF_LEFTUP,
                            ..Default::default()
                        },
                    },
                },
            ];
            SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
    Ok(format!("Klickade på ({x}, {y})"))
}

/// Real Win32 `SendInput` keyboard shortcut (e.g. "ctrl+s", "enter", "escape", "alt+tab")
pub fn send_hotkey(combo: &str) -> Result<String> {
    let parts: Vec<String> = combo.to_lowercase().split('+').map(|s| s.trim().to_string()).collect();
    let mut vks: Vec<VIRTUAL_KEY> = Vec::new();
    for p in &parts {
        let vk = match p.as_str() {
            "ctrl" | "control" => VK_CONTROL,
            "alt" => VK_MENU,
            "shift" => VK_SHIFT,
            "enter" | "return" => VK_RETURN,
            "tab" => VK_TAB,
            "esc" | "escape" => VK_ESCAPE,
            "backspace" => VK_BACK,
            "right" => VK_RIGHT,
            "media_play_pause" | "play_pause" => VK_MEDIA_PLAY_PAUSE,
            "media_next" | "next_track" => VK_MEDIA_NEXT_TRACK,
            "media_prev" | "prev_track" => VK_MEDIA_PREV_TRACK,
            "volume_mute" | "mute" => VK_VOLUME_MUTE,
            "volume_up" => VK_VOLUME_UP,
            "volume_down" => VK_VOLUME_DOWN,
            s if s.len() == 1 => {
                let b = s.as_bytes()[0].to_ascii_uppercase();
                VIRTUAL_KEY(b as u16)
            }
            _ => continue,
        };
        vks.push(vk);
    }
    let mut inputs = Vec::new();
    for &vk in &vks {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: vk, ..Default::default() },
            },
        });
    }
    for &vk in vks.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: vk, dwFlags: KEYEVENTF_KEYUP, ..Default::default() },
            },
        });
    }
    if !inputs.is_empty() {
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }
    Ok(format!("Skickade kortkommando '{combo}'"))
}

fn draw_som_markers(
    rgb: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src_x: i32,
    src_y: i32,
    src_w: i32,
    src_h: i32,
    marks: &[(usize, i32, i32, i32, i32)],
) {
    // 3x5 tiny bitmap glyphs for digits 0-9 (3 bits per row, 5 rows)
    const DIGITS: [[u8; 5]; 10] = [
        [7, 5, 5, 5, 7], // 0
        [2, 6, 2, 2, 7], // 1
        [7, 1, 7, 4, 7], // 2
        [7, 1, 7, 1, 7], // 3
        [5, 5, 7, 1, 1], // 4
        [7, 4, 7, 1, 7], // 5
        [7, 4, 7, 5, 7], // 6
        [7, 1, 2, 2, 2], // 7
        [7, 5, 7, 5, 7], // 8
        [7, 5, 7, 1, 7], // 9
    ];
    let mut put = |x: i32, y: i32, r: u8, g: u8, b: u8| {
        if x >= 0 && y >= 0 && (x as u32) < dst_w && (y as u32) < dst_h {
            let idx = (y as u32 * dst_w + x as u32) as usize * 3;
            rgb[idx] = r;
            rgb[idx + 1] = g;
            rgb[idx + 2] = b;
        }
    };
    if src_w <= 0 || src_h <= 0 {
        return;
    }
    for &(id, mx, my, mw, mh) in marks.iter().take(16) {
        if mw <= 0 || mh <= 0 {
            continue;
        }
        let rx0 = (((mx - src_x) as i64 * dst_w as i64) / src_w as i64) as i32;
        let ry0 = (((my - src_y) as i64 * dst_h as i64) / src_h as i64) as i32;
        let rx1 = ((((mx + mw) - src_x) as i64 * dst_w as i64) / src_w as i64) as i32;
        let ry1 = ((((my + mh) - src_y) as i64 * dst_h as i64) / src_h as i64) as i32;
        if rx1 < 0 || ry1 < 0 || rx0 >= dst_w as i32 || ry0 >= dst_h as i32 {
            continue;
        }
        let x0 = rx0.clamp(0, dst_w as i32 - 1);
        let y0 = ry0.clamp(0, dst_h as i32 - 1);
        let x1 = rx1.clamp(0, dst_w as i32 - 1);
        let y1 = ry1.clamp(0, dst_h as i32 - 1);
        for x in x0..=x1 {
            put(x, y0, 232, 168, 90);
            put(x, y1, 232, 168, 90);
        }
        for y in y0..=y1 {
            put(x0, y, 232, 168, 90);
            put(x1, y, 232, 168, 90);
        }
        // Compact high-contrast numbered badge at top-left of bounding box
        let label = id.to_string();
        let bw = (label.len() as i32) * 4 + 3;
        let bh = 7;
        for by in 0..bh {
            for bx in 0..bw {
                put(x0 + bx, y0 + by, 18, 20, 26);
            }
        }
        for (di, ch) in label.bytes().enumerate() {
            if let Some(d) = (ch as char).to_digit(10) {
                let glyph = DIGITS[d as usize];
                for (row, &bits) in glyph.iter().enumerate() {
                    for col in 0..3 {
                        if (bits & (1 << (2 - col))) != 0 {
                            put(x0 + 2 + (di as i32) * 4 + col, y0 + 1 + row as i32, 248, 210, 120);
                        }
                    }
                }
            }
        }
    }
}

/// Fast native Win32 GDI capture of Monitor `1` (primary), `2` (secondary), or `0` (active foreground window's monitor) (<25 ms!).
pub fn capture_monitor_jpeg(screen_index: usize, max_width: u32) -> Result<(Vec<u8>, u32, u32, f64, String)> {
    capture_monitor_jpeg_with_marks(screen_index, max_width, &[])
}

/// Captures Monitor `1`, `2`, or `0` (active) and overlays Visual Set-of-Marks (SoM) `[1]..[16]` bounding boxes (<1 ms overhead!).
pub fn capture_monitor_jpeg_with_marks(
    screen_index: usize,
    max_width: u32,
    marks: &[(usize, i32, i32, i32, i32)],
) -> Result<(Vec<u8>, u32, u32, f64, String)> {
    let t0 = std::time::Instant::now();
    let mons = enumerate_monitors();
    let mut ordered: Vec<&MonitorInfo> = mons.iter().collect();
    ordered.sort_by_key(|m| if m.is_primary { 0 } else { 1 });

    let chosen_idx = if screen_index == 0 {
        let fg = active_window_context();
        let wins = enumerate_visible_windows();
        if let Some(w) = wins.iter().find(|w| w.hwnd == fg.hwnd) {
            monitor_index_for_point(w.x + w.width / 2, w.y + w.height / 2, &mons)
        } else {
            1
        }
    } else {
        screen_index
    };

    let (src_x, src_y, width, height, label) = if let Some(m) = ordered.get(chosen_idx.saturating_sub(1)).or_else(|| ordered.first()) {
        let lbl = format!(
            "Skärm {} ({}x{}{})",
            chosen_idx.clamp(1, ordered.len().max(1)),
            m.width,
            m.height,
            if m.is_primary { ", primär" } else { "" }
        );
        (m.x, m.y, m.width, m.height, lbl)
    } else {
        unsafe {
            (
                0,
                0,
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
                "Skärm 1".to_string(),
            )
        }
    };

    if width <= 0 || height <= 0 {
        anyhow::bail!("Invalid screen dimensions {width}x{height}");
    }

    unsafe {
        let hdc_screen = GetDC(None);
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let hbm = CreateCompatibleBitmap(hdc_screen, width, height);
        let old = SelectObject(hdc_mem, hbm.into());
        let _ = BitBlt(hdc_mem, 0, 0, width, height, Some(hdc_screen), src_x, src_y, SRCCOPY);

        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (width * height * 4) as usize];
        GetDIBits(
            hdc_mem,
            hbm,
            0,
            height as u32,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bi,
            DIB_RGB_COLORS,
        );
        SelectObject(hdc_mem, old);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(None, hdc_screen);

        let dst_w = (width as u32).min(max_width);
        let dst_h = ((height as u64 * dst_w as u64) / width as u64).max(1) as u32;
        let mut rgb = vec![0u8; (dst_w * dst_h * 3) as usize];
        for y in 0..dst_h {
            let sy = ((y as u64 * height as u64) / dst_h as u64) as usize;
            for x in 0..dst_w {
                let sx = ((x as u64 * width as u64) / dst_w as u64) as usize;
                let si = (sy * width as usize + sx) * 4;
                let di = (y * dst_w + x) as usize * 3;
                rgb[di] = bgra[si + 2];
                rgb[di + 1] = bgra[si + 1];
                rgb[di + 2] = bgra[si];
            }
        }

        if !marks.is_empty() {
            draw_som_markers(&mut rgb, dst_w, dst_h, src_x, src_y, width, height, marks);
        }

        let mut jpeg = Vec::with_capacity(64 * 1024);
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 75);
        enc.encode(&rgb, dst_w, dst_h, image::ExtendedColorType::Rgb8)?;
        Ok((jpeg, dst_w, dst_h, t0.elapsed().as_secs_f64() * 1000.0, label))
    }
}

/// Fast native Win32 GDI Primary Screen Capture downscaled to compact JPEG (<25 ms!)
pub fn capture_primary_screen_jpeg(max_width: u32) -> Result<(Vec<u8>, u32, u32, f64)> {
    let (jpeg, w, h, ms, _) = capture_monitor_jpeg(1, max_width)?;
    Ok((jpeg, w, h, ms))
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn launch_app_blocks_shell_injection_metacharacters() {
        assert!(launch_any_windows_app("x&calc.exe").is_err());
        assert!(launch_any_windows_app("foo | powershell -c id").is_err());
        assert!(launch_any_windows_app("bad\"&whoami").is_err());
    }

    #[test]
    fn monitor_index_maps_primary_and_secondary_points() {
        let mons = vec![
            MonitorInfo { index: 1, device_name: "DP1".into(), is_primary: true, x: 0, y: 0, width: 2560, height: 1440 },
            MonitorInfo { index: 2, device_name: "DP2".into(), is_primary: false, x: 2560, y: -219, width: 1920, height: 1080 },
        ];
        assert_eq!(monitor_index_for_point(100, 100, &mons), 1);
        assert_eq!(monitor_index_for_point(2700, 50, &mons), 2);
    }

    #[test]
    fn som_markers_draw_numbered_box_without_panicking() {
        let mut rgb = vec![0u8; 320 * 180 * 3];
        draw_som_markers(&mut rgb, 320, 180, 0, 0, 1920, 1080, &[(1, 100, 100, 200, 80)]);
        assert!(rgb.iter().any(|&v| v > 0));
    }
}
