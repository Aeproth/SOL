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
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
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
pub(crate) fn process_image_basename(pid: u32) -> Option<String> {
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

/// Steam installed game metadata parsed directly from `libraryfolders.vdf` + `appmanifest_*.acf` (<3 ms!).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteamGame {
    pub appid: String,
    pub name: String,
    pub library_path: String,
}

fn extract_vdf_value(line: &str, key: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut in_q = false;
    let mut cur = String::new();
    let mut esc = false;
    for ch in line.chars() {
        if esc {
            cur.push(ch);
            esc = false;
            continue;
        }
        if ch == '\\' && in_q {
            esc = true;
            continue;
        }
        if ch == '"' {
            if in_q {
                parts.push(std::mem::take(&mut cur));
                in_q = false;
            } else {
                in_q = true;
            }
        } else if in_q {
            cur.push(ch);
        }
    }
    if parts.len() >= 2 && parts[0].eq_ignore_ascii_case(key) {
        Some(parts[1].clone())
    } else {
        None
    }
}

/// Scans all local Steam library folders (`libraryfolders.vdf` + `appmanifest_*.acf`) in <3 ms.
pub fn discover_steam_games() -> Vec<SteamGame> {
    let mut lib_roots: Vec<std::path::PathBuf> = vec![
        std::path::PathBuf::from(r"C:\Program Files (x86)\Steam"),
        std::path::PathBuf::from(r"C:\Program Files\Steam"),
    ];
    if let Ok(custom_steam) = std::env::var("STEAM_PATH")
        && !custom_steam.trim().is_empty()
    {
        lib_roots.push(std::path::PathBuf::from(custom_steam.trim()));
    }
    let vdf_candidates: Vec<std::path::PathBuf> = lib_roots
        .iter()
        .map(|r| r.join("steamapps").join("libraryfolders.vdf"))
        .collect();
    for vdf_path in vdf_candidates {
        if let Ok(txt) = std::fs::read_to_string(&vdf_path) {
            for line in txt.lines() {
                if let Some(p) = extract_vdf_value(line, "path") {
                    let pb = std::path::PathBuf::from(p);
                    if !lib_roots.iter().any(|x| x == &pb) {
                        lib_roots.push(pb);
                    }
                }
            }
        }
    }
    let mut games = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in lib_roots {
        let apps_dir = root.join("steamapps");
        let Ok(rd) = std::fs::read_dir(&apps_dir) else { continue };
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if !(fname.starts_with("appmanifest_") && fname.ends_with(".acf")) {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(entry.path()) else { continue };
            let mut appid = String::new();
            let mut name = String::new();
            for line in raw.lines() {
                if appid.is_empty()
                    && let Some(v) = extract_vdf_value(line, "appid")
                {
                    appid = v;
                } else if name.is_empty()
                    && let Some(v) = extract_vdf_value(line, "name")
                {
                    name = v;
                }
                if !appid.is_empty() && !name.is_empty() {
                    break;
                }
            }
            if !appid.is_empty()
                && !name.is_empty()
                && appid != "228980"
                && seen.insert(appid.clone())
            {
                games.push(SteamGame {
                    appid,
                    name,
                    library_path: root.to_string_lossy().to_string(),
                });
            }
        }
    }
    games.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    games
}

fn match_steam_game_in_list<'a>(query: &str, games: &'a [SteamGame]) -> Option<&'a SteamGame> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    // Common gamer shorthand aliases -> canonical name fragment
    let canonical = match q.as_str() {
        "cs" | "cs2" | "csgo" | "cs:go" | "counter strike" | "counter-strike" | "counter strike 2" => "counter-strike 2",
        "bg3" | "baldurs gate" | "baldur's gate" => "baldur's gate 3",
        "r6" | "siege" | "rainbow six" => "rainbow six siege",
        "cod" | "call of duty" | "warzone" => "call of duty",
        "bf6" | "battlefield" | "battlefield 6" => "battlefield",
        "rivals" | "marvel rivals" => "marvel rivals",
        "repo" | "r.e.p.o" | "r.e.p.o." => "r.e.p.o.",
        "finals" | "the finals" => "the finals",
        "battlefront" | "battlefront 2" | "swbf2" => "battlefront",
        "splitgate" => "splitgate",
        _ => q.as_str(),
    };
    // 1. Exact AppID or exact name match
    if let Some(g) = games.iter().find(|g| g.appid == canonical || g.name.to_lowercase() == canonical) {
        return Some(g);
    }
    // 2. Word-bounded substring match (requires len >= 4 so `"ea"`, `"the"`, `"it"`, `"in"` NEVER hijack into Steam games!)
    let wants_test = canonical.contains("test");
    if canonical.len() >= 4
        && let Some(g) = games
            .iter()
            .filter(|g| {
                let nl = g.name.to_lowercase();
                if !wants_test && nl.contains("test server") {
                    return false;
                }
                let nl_words: String = nl.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
                let nl_pad = format!(" {} ", nl_words.split_whitespace().collect::<Vec<_>>().join(" "));
                let c_words: String = canonical.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
                let c_pad = format!(" {} ", c_words.split_whitespace().collect::<Vec<_>>().join(" "));
                nl_pad.contains(&c_pad)
            })
            .min_by_key(|g| g.name.len())
    {
        return Some(g);
    }
    // 3. Whole-word token overlap scoring (ignores stop-words and prevents `"ea app"` -> `"PEAK"` false matches!)
    const STOP: &[&str] = &["the", "of", "and", "in", "to", "for", "app", "my", "open", "start", "launch", "play"];
    let q_tokens: Vec<&str> = canonical
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2 && !STOP.contains(t))
        .collect();
    if q_tokens.is_empty() || !q_tokens.iter().any(|t| t.len() >= 3) {
        return None;
    }
    let min_needed = q_tokens.len().div_ceil(2);
    games
        .iter()
        .filter_map(|g| {
            let nl = g.name.to_lowercase();
            if !wants_test && nl.contains("test server") {
                return None;
            }
            let title_words: Vec<&str> = nl.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
            let hits = q_tokens.iter().filter(|t| title_words.iter().any(|w| w == *t)).count();
            if hits >= min_needed {
                Some((hits, g))
            } else {
                None
            }
        })
        .max_by_key(|(hits, _)| *hits)
        .map(|(_, g)| g)
}

/// Matches a game query against installed Steam games using the strict word-bounded matcher.
pub fn match_steam_game_for_query(query: &str) -> Option<SteamGame> {
    let games = discover_steam_games();
    match_steam_game_in_list(query, &games).cloned()
}

/// Launches an installed Steam game deterministically via `steam://rungameid/<appid>` (<20 ms!).
pub fn launch_steam_game(query: &str) -> Result<String> {
    let games = discover_steam_games();
    let Some(game) = match_steam_game_in_list(query, &games) else {
        let sample: Vec<String> = games.iter().take(10).map(|g| g.name.clone()).collect();
        anyhow::bail!(
            "Hittade inget installerat Steam-spel för '{}'. Installerade spel ({}): {}",
            query.trim(),
            games.len(),
            sample.join(", ")
        );
    };
    let uri = format!("steam://rungameid/{}", game.appid);
    shell_open_safe(&uri)?;
    Ok(format!("Startade Steam-spelet '{}' (AppID {}) via {}", game.name, game.appid, uri))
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
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();

    // Direct DeskDive-style launch for installed Claude Desktop, Antigravity IDE, Discord Desktop, and Steam
    let (custom_bin, custom_args, title_hints, proc_hints): (String, Vec<String>, &[&str], &[&str]) =
        if low.contains("kalkylator") || low.contains("miniräknare") || low.contains("calc") {
            ("calc.exe".into(), vec![], &["kalkylator", "calculator"], &["calculatorapp.exe", "calc.exe", "applicationframehost.exe"])
        } else if low.contains("notepad") || low.contains("anteckningar") {
            ("notepad.exe".into(), vec![], &["anteckningar", "notepad"], &["notepad.exe"])
        } else if low.contains("paint") {
            ("mspaint.exe".into(), vec![], &["paint"], &["mspaint.exe"])
        } else if low.contains("chrome") {
            ("chrome.exe".into(), vec![], &["chrome"], &["chrome.exe"])
        } else if low.contains("edge") {
            ("msedge.exe".into(), vec![], &["edge"], &["msedge.exe"])
        } else if low.contains("utforskaren") || low.contains("explorer") {
            ("explorer.exe".into(), vec![], &["utforskaren", "explorer"], &["explorer.exe"])
        } else if low.contains("terminal") || low.contains("powershell") {
            ("wt.exe".into(), vec![], &["terminal", "powershell"], &["windowsterminal.exe", "wt.exe", "powershell.exe", "pwsh.exe"])
        } else if low.contains("spotify") {
            ("spotify.exe".into(), vec![], &["spotify"], &["spotify.exe"])
        } else if low.contains("discord") {
            let upd = format!(r"{local_app}\Discord\Update.exe");
            if std::path::Path::new(&upd).is_file() {
                (upd, vec!["--processStart".into(), "Discord.exe".into()], &["discord"], &["discord.exe"])
            } else {
                ("discord".into(), vec![], &["discord"], &["discord.exe"])
            }
        } else if low.contains("antigravity") || low == "agy" {
            let agy = format!(r"{local_app}\Programs\antigravity\Antigravity.exe");
            let bin = if std::path::Path::new(&agy).is_file() { agy } else { "antigravity".into() };
            (bin, vec![], &["antigravity"], &["antigravity.exe"])
        } else if low.contains("claude") || low.contains("cloude") {
            let cexe = format!(r"{local_app}\Microsoft\WindowsApps\claude-desktop.exe");
            if std::path::Path::new(&cexe).is_file() {
                (cexe, vec![], &["claude"], &["claude.exe", "claude-desktop.exe"])
            } else {
                ("explorer.exe".into(), vec![r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude".into()], &["claude"], &["claude.exe", "claude-desktop.exe"])
            }
        } else if low == "steam" {
            let st = r"C:\Program Files (x86)\Steam\steam.exe";
            let bin = if std::path::Path::new(st).is_file() { st.into() } else { "steam.exe".into() };
            (bin, vec![], &["steam"], &["steam.exe", "steamwebhelper.exe"])
        } else if low.contains("vscode") || low.contains("vs code") || low == "code" {
            ("code".into(), vec![], &["visual studio code"], &["code.exe"])
        } else if low.contains("dbeaver") {
            ("dbeaver".into(), vec![], &["dbeaver"], &["dbeaver.exe"])
        } else {
            // Check if query matches an installed Steam game automatically!
            if let Ok(launched) = launch_steam_game(clean) {
                return Ok(launched);
            }
            (clean.to_string(), vec![], &[], &[])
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
                let title_ok = title_hints.iter().any(|hint| wl.contains(hint));
                if proc_hints.is_empty() {
                    title_ok
                } else {
                    proc_ok && title_ok
                }
            };
            if matched {
                let _ = force_foreground_window(h);
                std::thread::sleep(std::time::Duration::from_millis(220));
                return Ok(format!("Återanvände och fokuserade öppet fönster '{}'", w.title));
            }
        }
    }

    // Launch cleanly via direct exe or Win32 ShellExecuteW (NEVER `cmd /C start` — zero shell injection!)
    let mut cmd = std::process::Command::new(&custom_bin);
    if !custom_args.is_empty() {
        cmd.args(&custom_args);
    }
    if cmd.spawn().is_err() {
        shell_open_safe(&custom_bin)?;
    }

    // Wait up to 2.2s for the launched window to appear and come to foreground (matching `proc_hints` too so Chrome tabs never fool Claude/Antigravity!), then 400ms UI settle!
    let t0 = std::time::Instant::now();
    while t0.elapsed() < std::time::Duration::from_millis(2200) {
        std::thread::sleep(std::time::Duration::from_millis(120));
        let fg = active_window_context();
        let fg_low = fg.title.to_lowercase();
        let fg_proc_ok = if proc_hints.is_empty() {
            true
        } else {
            let mut fg_pid = 0u32;
            unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut fg_pid)) };
            process_image_basename(fg_pid).is_some_and(|img| proc_hints.iter().any(|p| img == *p))
        };
        if fg_proc_ok
            && ((!title_hints.is_empty() && title_hints.iter().any(|h| fg_low.contains(h)))
                || (title_hints.is_empty() && !low.is_empty() && fg_low.contains(&low)))
        {
            std::thread::sleep(std::time::Duration::from_millis(400));
            return Ok(format!("Öppnade och fokuserade '{}'", fg.title));
        }
        // If window exists in visible list, force-focus it explicitly (bypasses Win32 LockSetForegroundWindow!)
        for w in enumerate_visible_windows() {
            let wl = w.title.to_lowercase();
            let w_proc_ok = if proc_hints.is_empty() {
                true
            } else {
                process_image_basename(w.pid).is_some_and(|img| proc_hints.iter().any(|p| img == *p))
            };
            if w_proc_ok
                && ((!title_hints.is_empty() && title_hints.iter().any(|h| wl.contains(h)))
                    || (title_hints.is_empty() && !low.is_empty() && wl.contains(&low)))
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

/// Reads `(text, was_private)` atomically inside ONE `OpenClipboard` lock so restoring a
/// password-manager secret NEVER strips its Windows privacy exclusion markers!
fn save_clipboard_snapshot() -> Option<(String, bool)> {
    let _guard = open_clipboard_with_retry().ok()?;
    let was_private = unsafe { crate::clipboard_ring::clipboard_is_excluded_locked() };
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
        Some((text, was_private))
    }
}

/// Write UTF-16 text into Windows clipboard; when `mark_private` is true, attaches standard Windows
/// exclusion formats (`ExcludeClipboardContentFromMonitorProcessing`, `Clipboard Viewer Ignore`,
/// `CanIncludeInClipboardHistory = 0`) so Win+V and `ClipboardRing` ignore transient/secret text!
fn set_clipboard_text_with_privacy(text: &str, mark_private: bool) -> Result<()> {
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
        if mark_private {
            for fmt_name in [
                "ExcludeClipboardContentFromMonitorProcessing\0",
                "Clipboard Viewer Ignore\0",
                "CanIncludeInClipboardHistory\0",
            ] {
                let fw: Vec<u16> = fmt_name.encode_utf16().collect();
                let fmt = RegisterClipboardFormatW(PCWSTR(fw.as_ptr()));
                if fmt != 0
                    && let Ok(hpriv) = GlobalAlloc(GMEM_MOVEABLE, 4)
                {
                    let p = GlobalLock(hpriv) as *mut u32;
                    if !p.is_null() {
                        *p = 0; // DWORD(0) disables Clipboard History & monitor capture!
                        let _ = GlobalUnlock(hpriv);
                        if SetClipboardData(fmt, Some(HANDLE(hpriv.0))).is_err() {
                            let _ = GlobalFree(Some(hpriv));
                        }
                    } else {
                        let _ = GlobalFree(Some(hpriv));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Write UTF-16 text into Windows clipboard (RAII CloseClipboard + GlobalFree on failure!).
pub fn set_clipboard_text(text: &str) -> Result<()> {
    set_clipboard_text_with_privacy(text, false)
}

fn restore_clipboard_snapshot(snap: Option<(String, bool)>) -> bool {
    if let Some((old, was_private)) = snap {
        set_clipboard_text_with_privacy(&old, was_private).is_ok()
    } else {
        clear_clipboard().is_ok()
    }
}

/// `cjpais/Handy` Dictation Injector: saves existing clipboard (preserving OS privacy markers!) ->
/// sets private transient UTF-16 text -> sends Ctrl+V -> restores old clipboard with its exact privacy flags!
/// NEVER presses Enter automatically.
pub fn paste_text_with_clipboard_restore(text: &str, restore_clipboard: bool) -> Result<(bool, f64)> {
    let t0 = std::time::Instant::now();
    let prev = if restore_clipboard { save_clipboard_snapshot() } else { None };
    set_clipboard_text_with_privacy(text, true)?;
    std::thread::sleep(std::time::Duration::from_millis(25));
    let _ = send_hotkey("ctrl+v");
    std::thread::sleep(std::time::Duration::from_millis(90));
    let restored = if restore_clipboard {
        restore_clipboard_snapshot(prev)
    } else {
        false
    };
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

    // Observe-Act-Verify readback (preserving user's clipboard AND any OS password-manager privacy flags!)
    let saved_clip = save_clipboard_snapshot();
    let _ = set_clipboard_text_with_privacy("__SOL_OAV_SENTINEL__", true);
    let _ = send_hotkey("ctrl+a");
    std::thread::sleep(std::time::Duration::from_millis(60));
    let _ = send_hotkey("ctrl+c");
    std::thread::sleep(std::time::Duration::from_millis(80));
    let readback = get_clipboard_text().unwrap_or_default();
    // Unselect so caret sits cleanly at end of typed text
    let _ = send_hotkey("right");
    let _ = restore_clipboard_snapshot(saved_clip);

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

/// Fast 64-bit FNV-1a stride hash for DeskDive/Skydive frame-change detection (skips unchanged frames!).
pub fn compute_frame_hash_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let step = (bytes.len() / 2048).max(1);
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += step;
    }
    h
}

/// Captures a compact screen JPEG + 64-bit pixel-change hash for Skydive Live Duplex video streaming.
pub fn capture_fast_screen_jpeg_with_hash(screen_index: usize, max_width: u32) -> Result<(Vec<u8>, u32, u32, u64, f64, String)> {
    let (jpeg, w, h, ms, label) = capture_monitor_jpeg(screen_index, max_width)?;
    let hash = compute_frame_hash_64(&jpeg);
    Ok((jpeg, w, h, hash, ms, label))
}

/// Ensures Discord Desktop (`Discord.exe`) is open and focused, returning its window rect.
fn ensure_discord_desktop_focused() -> Result<(HWND, RECT, String)> {
    let find_discord = || {
        enumerate_visible_windows().into_iter().find(|w| {
            process_image_basename(w.pid).is_some_and(|p| p == "discord.exe") && w.width > 300 && w.height > 200
        })
    };
    let win = if let Some(w) = find_discord() {
        w
    } else {
        let _ = launch_any_windows_app("discord")?;
        let t0 = std::time::Instant::now();
        let mut found = None;
        while t0.elapsed() < std::time::Duration::from_secs(6) {
            if let Some(w) = find_discord() {
                found = Some(w);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        found.context("Discord Desktop-fönstret öppnades inte i tid — kontrollera att Discord är inloggat")?
    };
    let hwnd = HWND(win.hwnd as *mut core::ffi::c_void);
    let mut focused_ok = force_foreground_window(hwnd);
    std::thread::sleep(std::time::Duration::from_millis(220));
    let mut fg_pid = 0u32;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut fg_pid)) };
    if !focused_ok || !process_image_basename(fg_pid).is_some_and(|p| p == "discord.exe") {
        focused_ok = force_foreground_window(hwnd);
        std::thread::sleep(std::time::Duration::from_millis(220));
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut fg_pid)) };
    }
    anyhow::ensure!(
        focused_ok && process_image_basename(fg_pid).is_some_and(|p| p == "discord.exe"),
        "Kunde inte flytta fokus till Discord Desktop (annat fönster behöll fokus — skickar ingen input för säkerhets skull)"
    );
    let mut rect = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
    Ok((hwnd, rect, active_window_context().title))
}

fn discord_title_matches_target(title: &str, target: &str) -> bool {
    const IGNORE: &[&str] = &["discord", "dm", "chat", "chatt", "channel", "kanal", "med", "till", "to"];
    let tl_full = title.to_lowercase();
    let tl = tl_full.strip_suffix(" - discord").unwrap_or(&tl_full).trim();
    let raw = target.trim().to_lowercase();
    let stripped = raw.trim_start_matches(['@', '#', ' ']);
    let cleaned_target = stripped.strip_prefix("discord ").unwrap_or(stripped).trim();
    if cleaned_target.len() < 2 || IGNORE.contains(&cleaned_target) {
        return false;
    }
    if tl.contains(cleaned_target) {
        return true;
    }
    cleaned_target
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|tok| tok.len() >= 3 && !IGNORE.contains(tok))
        .any(|tok| tl.contains(tok))
}

fn ensure_discord_still_foreground() -> Result<()> {
    let fg_hwnd = unsafe { GetForegroundWindow() };
    let mut fg_pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg_hwnd, Some(&mut fg_pid)) };
    anyhow::ensure!(
        process_image_basename(fg_pid).is_some_and(|p| p == "discord.exe"),
        "Discord tappade fokus — avbryter input för säkerhets skull"
    );
    Ok(())
}

/// Verified confirmation of a previously drafted Discord Desktop message:
/// verifies `discord.exe` foreground focus, matching channel title, visible UIA composer, AND
/// verifies the actual text inside the composer still matches `expected_text` BEFORE sending Enter!
pub fn confirm_discord_desktop_send(expected_channel: &str, expected_text: &str) -> Result<String> {
    let (_hwnd, rect, title) = ensure_discord_desktop_focused()?;
    if !expected_channel.trim().is_empty() {
        anyhow::ensure!(
            discord_title_matches_target(&title, expected_channel),
            "Discord visar nu '{}' istället för '{}' — avbryter sändning för säkerhets skull!",
            title,
            expected_channel
        );
    }
    let snap = crate::uia_sta::scan_foreground_quick(8, 84)?;
    let composer = snap
        .controls
        .iter()
        .filter(|c| {
            let ct = c.control_type.to_lowercase();
            let nm = c.name.to_lowercase();
            (ct.contains("edit") || ct.contains("document") || nm.contains("message") || nm.contains("meddelande"))
                && c.width > 120
                && c.height > 14
                && c.y > rect.top + ((rect.bottom - rect.top) / 2)
        })
        .max_by_key(|c| c.y);
    let Some(box_ctrl) = composer else {
        anyhow::bail!("Hittade inget Discord-skrivfält i '{}' — avbryter sändning för säkerhets skull!", title);
    };
    ensure_discord_still_foreground()?;
    let _ = click_at(box_ctrl.x, box_ctrl.y, false)?;
    std::thread::sleep(std::time::Duration::from_millis(90));

    // Read back composer text cleanly via Ctrl+A -> Ctrl+C while preserving Levi's clipboard & OS privacy flags!
    let prev_clip = save_clipboard_snapshot();
    let _ = clear_clipboard();
    let _ = send_hotkey("ctrl+a");
    std::thread::sleep(std::time::Duration::from_millis(45));
    let _ = send_hotkey("ctrl+c");
    std::thread::sleep(std::time::Duration::from_millis(75));
    let actual_text = get_clipboard_text().unwrap_or_default();
    let _ = restore_clipboard_snapshot(prev_clip);
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let want_norm = norm(expected_text);
    let got_norm = norm(&actual_text);
    anyhow::ensure!(
        !want_norm.is_empty() && got_norm == want_norm,
        "Texten i Discord-rutan ('{}') matchar inte utkastet ('{}') — avbryter sändning för säkerhets skull!",
        got_norm.chars().take(60).collect::<String>(),
        want_norm.chars().take(60).collect::<String>()
    );

    ensure_discord_still_foreground()?;
    send_hotkey("enter")?;
    Ok(format!("Verifierade kanal '{}' och utkaststext — skickade i Discord Desktop.", title))
}

/// Direct Discord Desktop automation (`Discord.exe`):
/// - Uses Discord's built-in `Ctrl+K` Quick Switcher to jump to ANY friend/DM/channel in ~0.5 s!
/// - Reads messages via UIA tree (`read`)
/// - Writes UTF-16 message directly into the Discord composer (`write` / `send`, verified focused!)
/// - Starts or hangs up Voice Calls via Discord UIA button matching (`call` / `hangup`)!
pub fn discord_desktop_control(
    action: &str,
    target: Option<&str>,
    message: Option<&str>,
    send_immediately: bool,
) -> Result<(bool, String)> {
    let act = action.trim().to_ascii_lowercase();
    let (_hwnd, rect, mut title) = ensure_discord_desktop_focused()?;

    // 1. Navigate to friend / DM / channel using Discord's universal Ctrl+K Quick Switcher
    if let Some(t) = target.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = send_hotkey("esc");
        std::thread::sleep(std::time::Duration::from_millis(80));
        let _ = send_hotkey("ctrl+k");
        std::thread::sleep(std::time::Duration::from_millis(260));
        let _ = paste_text_with_clipboard_restore(t, true)?;
        std::thread::sleep(std::time::Duration::from_millis(420));
        let _ = send_hotkey("enter");
        std::thread::sleep(std::time::Duration::from_millis(480));
        title = active_window_context().title;
        if matches!(act.as_str(), "call" | "voice_call" | "ring" | "write" | "draft" | "send") {
            anyhow::ensure!(
                discord_title_matches_target(&title, t),
                "SAFETY_ABORT: Discord bytte inte till '{}' (visar '{}') — avbryter '{}' för att inte råka kontakta fel person!",
                t,
                title,
                act
            );
        }
    }

    match act.as_str() {
        "open" | "navigate" => Ok((
            true,
            format!("Discord Desktop fokuserad på '{}' (navigerade till '{}')", title, target.unwrap_or("aktuell vy")),
        )),
        "read" => {
            ensure_discord_still_foreground()?;
            let snap = crate::uia_sta::scan_foreground_quick(8, 80)?;
            Ok((
                true,
                format!(
                    "Discord Desktop '{}' ({} UIA-kontroller):\n{}",
                    title,
                    snap.controls.len(),
                    snap.format_compact(3200)
                ),
            ))
        }
        "call" | "voice_call" | "ring" => {
            ensure_discord_still_foreground()?;
            let snap = crate::uia_sta::scan_foreground_quick(8, 96)?;
            let call_btn = snap.controls.iter().find(|c| {
                let ct = c.control_type.to_lowercase();
                let is_btn = ct.contains("button") || ct.contains("menuitem");
                let n = c.name.to_lowercase();
                is_btn
                    && (n.contains("start voice call")
                        || n.contains("starta röstsamtal")
                        || n.contains("voice call")
                        || n.contains("röstsamtal")
                        || n.contains("join voice")
                        || n.contains("anslut röst"))
                    && !n.contains("video")
                    && c.width > 0
                    && c.height > 0
            });
            if let Some(btn) = call_btn {
                ensure_discord_still_foreground()?;
                let (cx, cy) = (btn.x, btn.y);
                let _ = click_at(cx, cy, false)?;
                Ok((
                    true,
                    format!("Ringde på Discord i '{}' genom att klicka '{}' @({cx},{cy})!", title, btn.name),
                ))
            } else {
                anyhow::bail!(
                    "Hittade inte 'Start Voice Call / Starta röstsamtal'-knappen i '{}' via UIA — kontrollera att en DM-chatt med vännen är öppen.",
                    title
                )
            }
        }
        "hangup" | "disconnect" | "leave_call" => {
            ensure_discord_still_foreground()?;
            let snap = crate::uia_sta::scan_foreground_quick(8, 96)?;
            let btn = snap.controls.iter().find(|c| {
                let ct = c.control_type.to_lowercase();
                let is_btn = ct.contains("button") || ct.contains("menuitem");
                let n = c.name.to_lowercase();
                is_btn
                    && (n.contains("disconnect") || n.contains("koppla från") || n.contains("leave call") || n.contains("lämna samtal"))
                    && c.width > 0
                    && c.height > 0
            });
            if let Some(b) = btn {
                ensure_discord_still_foreground()?;
                let (cx, cy) = (b.x, b.y);
                let _ = click_at(cx, cy, false)?;
                Ok((true, format!("La på Discord-samtalet ('{}' @({cx},{cy}))", b.name)))
            } else {
                anyhow::bail!("Hittade inget aktivt Discord-samtal att lägga på i '{title}'")
            }
        }
        "write" | "draft" | "send" => {
            let raw_msg = message.unwrap_or("").trim();
            anyhow::ensure!(!raw_msg.is_empty(), "Inget meddelande angivet att skriva i Discord");
            // Strip newlines when drafting without send so Enter cannot sneak through!
            let safe_msg = if send_immediately {
                raw_msg.to_string()
            } else {
                raw_msg.replace(['\r', '\n'], " ")
            };

            // Verify Discord is still genuinely foreground before touching input!
            let fg_hwnd = unsafe { GetForegroundWindow() };
            let mut fg_pid = 0u32;
            unsafe { GetWindowThreadProcessId(fg_hwnd, Some(&mut fg_pid)) };
            anyhow::ensure!(
                process_image_basename(fg_pid).is_some_and(|p| p == "discord.exe"),
                "Discord tappade fokus innan texten skrevs — avbryter för säkerhets skull"
            );

            // Focus Discord's message composer: UIA Edit/Document box near bottom FIRST, fallback to composer geometry
            let mut focused_box = false;
            if let Ok(snap) = crate::uia_sta::scan_foreground_quick(8, 84)
                && let Some(box_ctrl) = snap
                    .controls
                    .iter()
                    .filter(|c| {
                        let ct = c.control_type.to_lowercase();
                        let nm = c.name.to_lowercase();
                        (ct.contains("edit") || ct.contains("document") || nm.contains("message") || nm.contains("meddelande"))
                            && c.width > 120
                            && c.height > 14
                            && c.y > rect.top + ((rect.bottom - rect.top) / 2)
                    })
                    .max_by_key(|c| c.y)
            {
                // Re-verify Discord Desktop still holds foreground AFTER ~300ms UIA scan before clicking/pasting!
                ensure_discord_still_foreground()?;
                let _ = click_at(box_ctrl.x, box_ctrl.y, false);
                std::thread::sleep(std::time::Duration::from_millis(120));
                focused_box = true;
            }
            if !focused_box {
                return Ok((
                    false,
                    format!(
                        "Hittade inget öppet Discord-skrivfält i '{}' (är rätt DM/kanal öppen?). Inget utkast sparades.",
                        title
                    ),
                ));
            }

            ensure_discord_still_foreground()?;
            let _ = paste_text_with_clipboard_restore(&safe_msg, true)?;
            std::thread::sleep(std::time::Duration::from_millis(140));
            if send_immediately {
                ensure_discord_still_foreground()?;
                send_hotkey("enter")?;
                std::thread::sleep(std::time::Duration::from_millis(120));
                Ok((
                    true,
                    format!("Skrev och skickade i Discord Desktop ('{}'): \"{}\"", title, safe_msg),
                ))
            } else {
                Ok((
                    true,
                    format!(
                        "Skrev in meddelandet synligt i Discord Desktop ('{}'): \"{}\" — ej skickat ännu (säg 'Ja' eller 'Skicka' för att skicka).",
                        title, safe_msg
                    ),
                ))
            }
        }
        other => anyhow::bail!("Okänd Discord-åtgärd '{other}' (använd open/navigate/read/write/send/call/hangup)"),
    }
}

/// Direct control for local coding apps (**Antigravity** and **Claude Desktop**):
/// opens/focuses the app, reads its live UIA state, or injects a coding prompt cleanly!
pub fn coding_app_control(
    app: &str,
    action: &str,
    prompt: Option<&str>,
    submit: bool,
) -> Result<String> {
    let app_low = app.trim().to_ascii_lowercase();
    let target_app = if app_low.contains("claude") || app_low.contains("cloude") {
        "claude"
    } else {
        "antigravity"
    };
    let launch_msg = launch_any_windows_app(target_app)?;
    let act = action.trim().to_ascii_lowercase();
    if act == "open" || act == "focus" {
        return Ok(launch_msg);
    }
    // Verify foreground process genuinely belongs to the target coding app for BOTH `read` and `prompt`!
    let fg_hwnd = unsafe { GetForegroundWindow() };
    let mut fg_pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg_hwnd, Some(&mut fg_pid)) };
    let fg_proc = process_image_basename(fg_pid).unwrap_or_default();
    let expected_ok = if target_app == "claude" {
        fg_proc.contains("claude")
    } else {
        fg_proc.contains("antigravity")
    };
    anyhow::ensure!(
        expected_ok,
        "{target_app} har inte fokus (aktiv process: '{fg_proc}') — väntar tills appen är i förgrunden innan '{act}' körs!"
    );
    let snap = crate::uia_sta::scan_foreground_quick(8, 84)?;
    if act == "read" || act == "status" {
        return Ok(format!(
            "{} ({} UIA-kontroller):\n{}",
            launch_msg,
            snap.controls.len(),
            snap.format_compact(3200)
        ));
    }
    if act == "prompt" || act == "write" || act == "send" {
        let p = prompt.unwrap_or("").trim();
        anyhow::ensure!(!p.is_empty(), "Ingen prompt angiven för {target_app}");
        let mut rect = RECT::default();
        let _ = unsafe { GetWindowRect(fg_hwnd, &mut rect) };
        if let Some(box_ctrl) = snap
            .controls
            .iter()
            .filter(|c| {
                let ct = c.control_type.to_lowercase();
                (ct.contains("edit") || ct.contains("document")) && c.width > 140 && c.height > 16
            })
            .max_by_key(|c| c.y)
        {
            let _ = click_at(box_ctrl.x, box_ctrl.y, false);
            std::thread::sleep(std::time::Duration::from_millis(120));
        } else if rect.right > rect.left + 200 && rect.bottom > rect.top + 200 {
            let cx = rect.left + (rect.right - rect.left) / 2;
            let cy = rect.bottom - 95;
            let _ = click_at(cx, cy, false);
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        let _ = paste_text_with_clipboard_restore(p, true)?;
        std::thread::sleep(std::time::Duration::from_millis(120));
        if submit {
            let _ = send_hotkey("enter");
        }
        return Ok(format!(
            "Skrev prompt i {target_app} (skickad={submit}): \"{}\"",
            p.chars().take(120).collect::<String>()
        ));
    }
    anyhow::bail!("Okänd coding_apps-åtgärd '{act}' (använd open/read/prompt)")
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn steam_vdf_parser_and_game_aliases_work() {
        assert_eq!(
            extract_vdf_value("\t\"appid\"\t\t\"730\"", "appid").as_deref(),
            Some("730")
        );
        let sample = vec![
            SteamGame { appid: "730".into(), name: "Counter-Strike 2".into(), library_path: "C:\\Steam".into() },
            SteamGame { appid: "359550".into(), name: "Tom Clancy's Rainbow Six Siege".into(), library_path: "C:\\Steam".into() },
            SteamGame { appid: "623990".into(), name: "Tom Clancy's Rainbow Six Siege - Test Server".into(), library_path: "C:\\Steam".into() },
            SteamGame { appid: "3527290".into(), name: "PEAK".into(), library_path: "C:\\Steam".into() },
            SteamGame { appid: "2073850".into(), name: "THE FINALS".into(), library_path: "C:\\Steam".into() },
        ];
        assert_eq!(match_steam_game_in_list("cs2", &sample).unwrap().appid, "730");
        assert_eq!(match_steam_game_in_list("Counter Strike", &sample).unwrap().appid, "730");
        assert_eq!(match_steam_game_in_list("siege", &sample).unwrap().appid, "359550");
        // Unrelated app names & short substrings MUST NEVER false-match Steam games!
        assert!(match_steam_game_in_list("ea", &sample).is_none());
        assert!(match_steam_game_in_list("ea app", &sample).is_none());
        assert!(match_steam_game_in_list("the", &sample).is_none());
        assert!(match_steam_game_in_list("The GIMP", &sample).is_none());
        // Discord title matcher rejects stop-word prefixes & bare "Discord" against any DM/channel title!
        assert!(!discord_title_matches_target("@Stelzebub - Discord", "Discord"));
        assert!(!discord_title_matches_target("@Stelzebub - Discord", "@discord"));
        assert!(!discord_title_matches_target("@Stelzebub - Discord", "Discord Tim"));
        assert!(!discord_title_matches_target("@Stelzebub - Discord", "@ Tim"));
        assert!(discord_title_matches_target("@Stelzebub - Discord", "@Stelzebub"));
        assert!(discord_title_matches_target("#general - Discord", "# general"));
        assert_ne!(compute_frame_hash_64(b"frame-a"), compute_frame_hash_64(b"frame-b"));
    }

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
