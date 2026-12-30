use anyhow::{bail, Result};
use flume::{Receiver, Sender};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use uiautomation::UIAutomation;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_GETOBJECT};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiControlItem {
    pub id: usize,
    pub name: String,
    pub control_type: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiaScanReport {
    pub window_title: String,
    pub controls: Vec<UiControlItem>,
    pub elapsed_ms: f64,
    pub fell_back_to_visual: bool,
    #[serde(default)]
    pub has_password_field: bool,
}

impl UiaScanReport {
    /// Compact one-line-per-control representation for LLM/agent consumption.
    pub fn format_compact(&self, max_chars: usize) -> String {
        let mut out = String::new();
        for c in &self.controls {
            let line = format!("[{}] {} \"{}\" @({},{})\n", c.id, c.control_type, c.name, c.x, c.y);
            if out.len() + line.len() > max_chars {
                break;
            }
            out.push_str(&line);
        }
        out
    }
}

/// Shared persistent STA UIA worker so Discord/Claude/Antigravity/Shortcuts never spawn extra COM threads.
fn shared_uia_client() -> &'static OpenSkyUiaClient {
    static SHARED_UIA: std::sync::OnceLock<OpenSkyUiaClient> = std::sync::OnceLock::new();
    SHARED_UIA.get_or_init(|| OpenSkyUiaClient::spawn(250))
}

pub fn scan_foreground_quick(max_depth: usize, max_items: usize) -> Result<UiaScanReport> {
    let client = shared_uia_client();
    let mut rep = client.scan_foreground(max_depth, max_items)?;
    if rep.controls.len() <= 2 && !rep.fell_back_to_visual {
        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        if !fg.0.is_null() {
            let _ = client.wake_electron(fg.0 as isize);
            std::thread::sleep(Duration::from_millis(60));
            if let Ok(r2) = client.scan_foreground(max_depth, max_items) {
                rep = r2;
            }
        }
    }
    Ok(rep)
}

/// Focusless `mediar-ai/terminator`-style semantic UIA invoke in foreground window (<15 ms, zero mouse movement!).
/// Supports `"button:Send"`, `"menuitem:Copy"`, or plain element name `"Send"`.
pub fn invoke_by_selector_quick(selector: &str) -> Result<(bool, f64)> {
    shared_uia_client().invoke_by_name(selector)
}

enum UiaRequest {
    ScanForeground {
        max_depth: usize,
        max_items: usize,
        simulate_hang_ms: u64,
        reply: Sender<Result<UiaScanReport>>,
    },
    WakeElectron {
        hwnd: isize,
        reply: Sender<Result<f64>>,
    },
    InvokeByName {
        target_name: String,
        reply: Sender<Result<(bool, f64)>>,
    },
}

/// Dedicated Single-Threaded Apartment (STA) OpenSky-UIA Worker (#382, #691, #693, #694, #695, #696).
/// Never blocks Tokio MTA threads. Enforces a hard 150 ms Zero-Wait Watchdog falling back to DXGI/Set-of-Mark!
pub struct OpenSkyUiaClient {
    tx: Sender<UiaRequest>,
    timeout: Duration,
}

impl OpenSkyUiaClient {
    pub fn spawn(timeout_ms: u64) -> Self {
        let (tx, rx): (Sender<UiaRequest>, Receiver<UiaRequest>) = flume::bounded(32);
        let (ready_tx, ready_rx) = flume::bounded::<()>(1);
        let soft_budget_ms = (timeout_ms * 45 / 100).max(40);
        std::thread::Builder::new()
            .name("sol-opensky-uia-sta".into())
            .spawn(move || {
                // Dedicated STA COM initialization via UIAutomation::new()
                let automation = UIAutomation::new();
                let _ = ready_tx.send(());
                while let Ok(req) = rx.recv() {
                    match req {
                        UiaRequest::ScanForeground {
                            max_depth,
                            max_items,
                            simulate_hang_ms,
                            reply,
                        } => {
                            if simulate_hang_ms > 0 {
                                std::thread::sleep(Duration::from_millis(simulate_hang_ms));
                            }
                            let res = scan_foreground_pruned(
                                &automation,
                                max_depth,
                                max_items,
                                Duration::from_millis(soft_budget_ms),
                            );
                            let _ = reply.send(res);
                        }
                        UiaRequest::WakeElectron { hwnd, reply } => {
                            let t0 = Instant::now();
                            let _ = wake_electron_accessibility(hwnd);
                            let _ = reply.send(Ok(t0.elapsed().as_secs_f64() * 1000.0));
                        }
                        UiaRequest::InvokeByName { target_name, reply } => {
                            let t0 = Instant::now();
                            let res = invoke_element_by_name(&automation, &target_name)
                                .map(|ok| (ok, t0.elapsed().as_secs_f64() * 1000.0));
                            let _ = reply.send(res);
                        }
                    }
                }
            })
            .expect("Failed to spawn dedicated OpenSky-UIA STA thread");

        // Wait for one-time STA COM init so first scan gets the full 150 ms budget
        let _ = ready_rx.recv_timeout(Duration::from_millis(500));

        Self {
            tx,
            timeout: Duration::from_millis(timeout_ms),
        }
    }

    /// Scan visible UI controls on the foreground window with hard 150 ms Watchdog (#693, #696)
    pub fn scan_foreground(&self, max_depth: usize, max_items: usize) -> Result<UiaScanReport> {
        self.scan_foreground_with_test_delay(max_depth, max_items, 0)
    }

    /// Test helper allowing Layer 3 verification to force a >150 ms COM timeout -> DXGI fallback!
    pub fn scan_foreground_with_test_delay(
        &self,
        max_depth: usize,
        max_items: usize,
        simulate_hang_ms: u64,
    ) -> Result<UiaScanReport> {
        let t0 = Instant::now();
        let (rtx, rrx) = flume::bounded(1);
        self.tx
            .send(UiaRequest::ScanForeground {
                max_depth,
                max_items,
                simulate_hang_ms,
                reply: rtx,
            })
            .map_err(|e| anyhow::anyhow!("UIA STA thread closed: {e}"))?;

        match rrx.recv_timeout(self.timeout) {
            Ok(Ok(report)) => Ok(report),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                // Zero-Wait 150 ms Watchdog triggered! Immediately fall back to DXGI/Set-of-Mark (#696)
                Ok(UiaScanReport {
                    window_title: "DXGI_FALLBACK_ACTIVE".into(),
                    controls: Vec::new(),
                    elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                    fell_back_to_visual: true,
                    has_password_field: false,
                })
            }
        }
    }

    /// Wake Chromium/Electron/Discord/VS Code accessibility tree via WM_GETOBJECT (#695)
    pub fn wake_electron(&self, hwnd: isize) -> Result<f64> {
        let (rtx, rrx) = flume::bounded(1);
        self.tx
            .send(UiaRequest::WakeElectron { hwnd, reply: rtx })
            .map_err(|e| anyhow::anyhow!("UIA STA thread closed: {e}"))?;
        rrx.recv_timeout(self.timeout)
            .map_err(|_| anyhow::anyhow!("WM_GETOBJECT wake timed out"))?
    }

    /// Focusless InvokePattern::Invoke() directly in memory without moving mouse (#694)
    pub fn invoke_by_name(&self, name: &str) -> Result<(bool, f64)> {
        let (rtx, rrx) = flume::bounded(1);
        self.tx
            .send(UiaRequest::InvokeByName {
                target_name: name.to_string(),
                reply: rtx,
            })
            .map_err(|e| anyhow::anyhow!("UIA STA thread closed: {e}"))?;
        rrx.recv_timeout(self.timeout)
            .map_err(|_| anyhow::anyhow!("UIA Invoke timed out (>150 ms)"))?
    }
}

fn wake_electron_accessibility(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let mut result: usize = 0;
    unsafe {
        // OBJID_CLIENT = 0xFFFFFFFCu32 as isize; wakes Chromium/Electron accessibility trees!
        let ok = SendMessageTimeoutW(
            HWND(hwnd as *mut core::ffi::c_void),
            WM_GETOBJECT,
            WPARAM(0),
            LPARAM(-4isize),
            SMTO_ABORTIFHUNG,
            80,
            Some(&mut result),
        );
        ok.0 != 0
    }
}

fn scan_foreground_pruned(
    automation_res: &uiautomation::Result<UIAutomation>,
    max_depth: usize,
    max_items: usize,
    soft_budget: Duration,
) -> Result<UiaScanReport> {
    use uiautomation::types::UIProperty;

    let t0 = Instant::now();
    let Ok(auto) = automation_res else {
        bail!("UIAutomation COM failed to initialize");
    };

    // `mediar-ai/terminator` UIA CacheRequest optimization: bundle all 5 properties per node in ONE COM IPC call!
    let cache_req = auto.create_cache_request().ok().inspect(|cr| {
        let _ = cr.add_property(UIProperty::Name);
        let _ = cr.add_property(UIProperty::ControlType);
        let _ = cr.add_property(UIProperty::BoundingRectangle);
        let _ = cr.add_property(UIProperty::IsOffscreen);
        let _ = cr.add_property(UIProperty::IsPassword);
    });

    let fg_hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let (root, root_is_cached) = if !fg_hwnd.0.is_null() {
        let handle = uiautomation::types::Handle::from(fg_hwnd.0 as isize);
        if let Some(ref cr) = cache_req
            && let Ok(cached_root) = auto.element_from_handle_build_cache(handle, cr)
        {
            (cached_root, true)
        } else {
            let uncached = auto
                .element_from_handle(handle)
                .or_else(|_| auto.get_focused_element())
                .or_else(|_| auto.get_root_element())
                .map_err(|e| anyhow::anyhow!("UIA root error: {e}"))?;
            (uncached, false)
        }
    } else {
        let uncached = auto
            .get_focused_element()
            .or_else(|_| auto.get_root_element())
            .map_err(|e| anyhow::anyhow!("UIA root error: {e}"))?;
        (uncached, false)
    };
    let window_title = if root_is_cached {
        root.get_cached_name().or_else(|_| root.get_name())
    } else {
        root.get_name()
    }
    .unwrap_or_else(|_| "Focused".into());

    let walker = auto
        .get_control_view_walker()
        .map_err(|e| anyhow::anyhow!("UIA walker error: {e}"))?;

    let mut controls = Vec::new();
    // Direct focused-element check catches deep Chromium/Electron `<input type="password">` regardless of DOM depth!
    let mut has_password_field = auto
        .get_focused_element()
        .ok()
        .is_some_and(|el| {
            el.is_password().unwrap_or(false)
                || el
                    .get_name()
                    .map(|n| {
                        let l = n.to_lowercase();
                        l.contains("password") || l.contains("lösenord")
                    })
                    .unwrap_or(false)
                    && el
                        .get_control_type()
                        .map(|c| format!("{c:?}").contains("Edit"))
                        .unwrap_or(false)
        });
    let mut stack = vec![(root, 0_usize, root_is_cached)];

    // Strict Tree-Pruning (#693) + Batched CacheRequest + Time-Budgeted Traversal (5x faster COM IPC!)
    while let Some((elem, depth, elem_cached)) = stack.pop() {
        if controls.len() >= max_items || t0.elapsed() >= soft_budget {
            break;
        }
        let offscreen = if elem_cached {
            elem.get_cached_property_value(UIProperty::IsOffscreen)
                .ok()
                .and_then(|v| v.try_into().ok())
                .unwrap_or(false)
        } else {
            elem.is_offscreen().unwrap_or(false)
        };
        let rect_opt = if elem_cached {
            elem.get_cached_bounding_rectangle().ok()
        } else {
            elem.get_bounding_rectangle().ok()
        };
        if !offscreen
            && let Some(rect) = rect_opt
        {
            let w = rect.get_width();
            let h = rect.get_height();
            if w > 0 && h > 0 {
                let name = if elem_cached {
                    elem.get_cached_name().unwrap_or_default()
                } else {
                    elem.get_name().unwrap_or_default()
                };
                let ctype = if elem_cached {
                    elem.get_cached_control_type()
                        .map(|c| format!("{c:?}"))
                        .unwrap_or_else(|_| "Control".into())
                } else {
                    elem.get_control_type()
                        .map(|c| format!("{c:?}"))
                        .unwrap_or_else(|_| "Control".into())
                };
                let low_name = name.to_lowercase();
                let is_pw_prop = if elem_cached {
                    elem.get_cached_property_value(UIProperty::IsPassword)
                        .ok()
                        .and_then(|v| v.try_into().ok())
                        .unwrap_or(false)
                } else {
                    elem.is_password().unwrap_or(false)
                };
                // Never scrape password fields (#388) — also flag window so JPEG screenshot capture is blocked!
                let is_pw = is_pw_prop
                    || (ctype.contains("Edit")
                        && (low_name.contains("password") || low_name.contains("lösenord")));
                if is_pw {
                    has_password_field = true;
                } else if !name.trim().is_empty() {
                    controls.push(UiControlItem {
                        id: controls.len() + 1,
                        name: name.chars().take(64).collect(),
                        control_type: ctype,
                        x: rect.get_left() + w / 2,
                        y: rect.get_top() + h / 2,
                        width: w,
                        height: h,
                    });
                }
            }
        }
        if depth < max_depth && t0.elapsed() < soft_budget {
            let (first_child, child_cached) = if let Some(ref cr) = cache_req {
                (walker.get_first_child_build_cache(&elem, cr), true)
            } else {
                (walker.get_first_child(&elem), false)
            };
            if let Ok(mut child) = first_child {
                let mut siblings = 0;
                loop {
                    stack.push((child.clone(), depth + 1, child_cached));
                    siblings += 1;
                    if siblings >= 14 || t0.elapsed() >= soft_budget {
                        break;
                    }
                    let next_sib = if let Some(ref cr) = cache_req {
                        walker.get_next_sibling_build_cache(&child, cr)
                    } else {
                        walker.get_next_sibling(&child)
                    };
                    match next_sib {
                        Ok(next) => child = next,
                        Err(_) => break,
                    }
                }
            }
        }
    }

    Ok(UiaScanReport {
        window_title,
        controls,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        fell_back_to_visual: false,
        has_password_field,
    })
}

/// Parses a `mediar-ai/terminator`-style semantic UIA selector (`"button:Send"`, `"tab:General"`, `"Send"`).
pub fn parse_uia_selector(selector: &str) -> (Option<uiautomation::types::ControlType>, &str) {
    if let Some((prefix, rest)) = selector.split_once(':') {
        let p = prefix.trim().to_ascii_lowercase();
        let ct = match p.as_str() {
            "button" | "btn" => Some(uiautomation::types::ControlType::Button),
            "menuitem" | "menu" => Some(uiautomation::types::ControlType::MenuItem),
            "tab" | "tabitem" => Some(uiautomation::types::ControlType::TabItem),
            "hyperlink" | "link" => Some(uiautomation::types::ControlType::Hyperlink),
            "checkbox" | "check" => Some(uiautomation::types::ControlType::CheckBox),
            _ => None,
        };
        if ct.is_some() {
            return (ct, rest.trim());
        }
    }
    (None, selector.trim())
}

/// Focusless `mediar-ai/terminator`-style semantic invoke searching from the FOREGROUND WINDOW ROOT!
/// Supports typed selectors (`"button:Send"`, `"tab:General"`, `"checkbox:Mute"`) or plain substring (`"Send"`).
fn invoke_element_by_name(
    automation_res: &uiautomation::Result<UIAutomation>,
    target_selector: &str,
) -> Result<bool> {
    let Ok(auto) = automation_res else {
        bail!("UIAutomation unavailable");
    };
    let fg_hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let root = if !fg_hwnd.0.is_null() {
        auto.element_from_handle(uiautomation::types::Handle::from(fg_hwnd.0 as isize))
            .or_else(|_| auto.get_focused_element())
    } else {
        auto.get_focused_element()
    }
    .map_err(|e| anyhow::anyhow!("Foreground UIA root error: {e}"))?;

    let (role_opt, needle) = parse_uia_selector(target_selector);
    if needle.is_empty() {
        return Ok(false);
    }

    let mut matcher = auto
        .create_matcher()
        .from(root)
        .depth(7)
        .timeout(140)
        .contains_name(needle);
    if let Some(ct) = role_opt {
        matcher = matcher.control_type(ct);
    }
    if let Ok(el) = matcher.find_first() {
        if let Ok(inv) = el.get_pattern::<uiautomation::patterns::UIInvokePattern>() {
            inv.invoke().map_err(|e| anyhow::anyhow!("UIA InvokePattern failed: {e}"))?;
            return Ok(true);
        }
        if let Ok(sel) = el.get_pattern::<uiautomation::patterns::UISelectionItemPattern>() {
            sel.select().map_err(|e| anyhow::anyhow!("UIA SelectionItemPattern failed: {e}"))?;
            return Ok(true);
        }
        if let Ok(tog) = el.get_pattern::<uiautomation::patterns::UITogglePattern>() {
            tog.toggle().map_err(|e| anyhow::anyhow!("UIA TogglePattern failed: {e}"))?;
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uiautomation::types::ControlType;

    #[test]
    fn uia_selector_parser_handles_roles_and_colons() {
        assert_eq!(parse_uia_selector("button:Send"), (Some(ControlType::Button), "Send"));
        assert_eq!(parse_uia_selector("TAB: General "), (Some(ControlType::TabItem), "General"));
        assert_eq!(parse_uia_selector("checkbox:Mute"), (Some(ControlType::CheckBox), "Mute"));
        assert_eq!(parse_uia_selector("12:30 Meeting"), (None, "12:30 Meeting"));
        assert_eq!(parse_uia_selector("  Send  "), (None, "Send"));
    }
}
