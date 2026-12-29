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
pub fn scan_foreground_quick(max_depth: usize, max_items: usize) -> Result<UiaScanReport> {
    static SHARED_UIA: std::sync::OnceLock<OpenSkyUiaClient> = std::sync::OnceLock::new();
    let client = SHARED_UIA.get_or_init(|| OpenSkyUiaClient::spawn(250));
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
    let t0 = Instant::now();
    let Ok(auto) = automation_res else {
        bail!("UIAutomation COM failed to initialize");
    };
    let fg_hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let root = if !fg_hwnd.0.is_null() {
        auto.element_from_handle(uiautomation::types::Handle::from(fg_hwnd.0 as isize))
            .or_else(|_| auto.get_focused_element())
            .or_else(|_| auto.get_root_element())
    } else {
        auto.get_focused_element().or_else(|_| auto.get_root_element())
    }
    .map_err(|e| anyhow::anyhow!("UIA root error: {e}"))?;
    let window_title = root.get_name().unwrap_or_else(|_| "Focused".into());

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
    let mut stack = vec![(root, 0_usize)];

    // Strict Tree-Pruning (#693) + Time-Budgeted Traversal so huge Electron trees always return under 150 ms!
    while let Some((elem, depth)) = stack.pop() {
        if controls.len() >= max_items || t0.elapsed() >= soft_budget {
            break;
        }
        let offscreen = elem.is_offscreen().unwrap_or(false);
        if !offscreen
            && let Ok(rect) = elem.get_bounding_rectangle()
        {
            let w = rect.get_width();
            let h = rect.get_height();
            if w > 0 && h > 0 {
                let name = elem.get_name().unwrap_or_default();
                let ctype = elem
                    .get_control_type()
                    .map(|c| format!("{c:?}"))
                    .unwrap_or_else(|_| "Control".into());
                let low_name = name.to_lowercase();
                // Never scrape password fields (#388) — also flag window so JPEG screenshot capture is blocked!
                let is_pw = elem.is_password().unwrap_or(false)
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
        if depth < max_depth
            && t0.elapsed() < soft_budget
            && let Ok(mut child) = walker.get_first_child(&elem)
        {
            let mut siblings = 0;
            loop {
                stack.push((child.clone(), depth + 1));
                siblings += 1;
                if siblings >= 12 || t0.elapsed() >= soft_budget {
                    break;
                }
                match walker.get_next_sibling(&child) {
                    Ok(next) => child = next,
                    Err(_) => break,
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

fn invoke_element_by_name(
    automation_res: &uiautomation::Result<UIAutomation>,
    target_name: &str,
) -> Result<bool> {
    let Ok(auto) = automation_res else {
        bail!("UIAutomation unavailable");
    };
    let root = auto
        .get_focused_element()
        .map_err(|e| anyhow::anyhow!("Focused element error: {e}"))?;
    let matcher = auto
        .create_matcher()
        .from(root)
        .depth(5)
        .timeout(120)
        .contains_name(target_name);
    if let Ok(el) = matcher.find_first() {
        if let Ok(inv) = el.get_pattern::<uiautomation::patterns::UIInvokePattern>() {
            let _ = inv.invoke();
            return Ok(true);
        }
    }
    Ok(false)
}
