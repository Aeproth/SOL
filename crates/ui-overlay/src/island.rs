use crate::{
    apply_stealth_to_all_own_windows, find_own_window_by_title, get_cursor_and_lbutton,
    get_window_top_left_px, is_valid_window, move_window_px, primary_screen_width_px,
};
use anyhow::Result;
use eframe::egui;
use serde::{Deserialize, Serialize};
use sol_types::{PersonaConfig, ResponseMode, ScreenAnnotation, UiPillState};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Precision obsidian desktop palette (single neutral ramp, 3 text roles, 1 warm solar accent)
const BG_SURFACE: egui::Color32 = egui::Color32::from_rgba_premultiplied(16, 17, 21, 244);
const BG_RAISED: egui::Color32 = egui::Color32::from_rgba_premultiplied(24, 26, 32, 248);
const BG_CONTROL: egui::Color32 = egui::Color32::from_rgba_premultiplied(34, 37, 45, 255);
const BG_CONTROL_ACTIVE: egui::Color32 = egui::Color32::from_rgba_premultiplied(50, 54, 65, 255);
const BORDER_HAIRLINE: egui::Color32 = egui::Color32::from_rgba_premultiplied(24, 24, 24, 24);
const BORDER_FOCUS: egui::Color32 = egui::Color32::from_rgba_premultiplied(109, 79, 42, 120);
const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(242, 244, 248);
const TEXT_SECONDARY: egui::Color32 = egui::Color32::from_rgb(156, 163, 178);
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(106, 113, 128);
const ACCENT_SOLAR: egui::Color32 = egui::Color32::from_rgb(232, 168, 90);
const ACCENT_LISTEN: egui::Color32 = egui::Color32::from_rgb(124, 183, 245);
const ACCENT_WORK: egui::Color32 = egui::Color32::from_rgb(124, 212, 168);

const PILL_W: f32 = 176.0;
const PILL_H: f32 = 48.0;
const EXPANDED_W: f32 = 432.0;
const EXPANDED_H_COMPACT: f32 = 268.0;
const EXPANDED_H_MIXER: f32 = 408.0;
const EXPANDED_H_PLAN: f32 = 432.0;

#[derive(Debug, Clone, Default)]
struct PlanMiniItem {
    id: String,
    time: String,
    title: String,
    priority: String,
    status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SavedUiLayout {
    pos_px: Option<[i32; 2]>,
}

/// Hardware-locked 1:1 Win32 drag tracker for the single unified Skydive window.
#[derive(Debug, Clone, Copy, Default)]
struct WinDragTracker {
    active: bool,
    hwnd: isize,
    start_cursor: [i32; 2],
    start_win: [i32; 2],
    moved: bool,
    toggle_on_click: bool,
}

#[derive(Debug, Clone)]
struct LiveUiSnapshot {
    state: UiPillState,
    status_line: String,
    last_user: String,
    last_reply: String,
    streaming: bool,
    active_tools: Vec<String>,
    response_mode: ResponseMode,
    active_language: String,
    gemini_voice: String,
    annotation: Option<ScreenAnnotation>,
    vram_used_mib: u64,
    gpu_temp_c: u32,
    daemon_online: bool,
    move_seq: u64,
    target_pos: Option<[i32; 2]>,
    shutdown: bool,
    running_tasks: usize,
    meeting_recording: bool,
    duplex_active: bool,
    duplex_backend: String,
    proactive_alert: String,
    ptt_enabled: bool,
    ptt_active: bool,
    recording_shortcut: bool,
    shortcut_count: usize,
    focus_input_seq: u64,
    plan_headline: String,
    plan_done: usize,
    plan_total: usize,
    focus_task: String,
    focus_remaining_secs: u64,
    plan_items: Vec<PlanMiniItem>,
}

impl Default for LiveUiSnapshot {
    fn default() -> Self {
        Self {
            state: UiPillState::Idle,
            status_line: "Ready".into(),
            last_user: String::new(),
            last_reply: "Say \"Hey Sol\" or type below.".into(),
            streaming: false,
            active_tools: Vec::new(),
            response_mode: ResponseMode::Text,
            active_language: "en".into(),
            gemini_voice: "Sulafat".into(),
            annotation: None,
            vram_used_mib: 0,
            gpu_temp_c: 0,
            daemon_online: false,
            move_seq: 0,
            target_pos: None,
            shutdown: false,
            running_tasks: 0,
            meeting_recording: false,
            duplex_active: false,
            duplex_backend: String::new(),
            proactive_alert: String::new(),
            ptt_enabled: false,
            ptt_active: false,
            recording_shortcut: false,
            shortcut_count: 0,
            focus_input_seq: 0,
            plan_headline: String::new(),
            plan_done: 0,
            plan_total: 0,
            focus_task: String::new(),
            focus_remaining_secs: 0,
            plan_items: Vec::new(),
        }
    }
}

fn read_local_pin(workspace_root: &Path) -> Option<String> {
    std::fs::read_to_string(workspace_root.join("data").join(".session_pin"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn post_daemon_json(workspace_root: &Path, path: &str, payload: serde_json::Value) {
    let root = workspace_root.to_path_buf();
    let path_s = path.to_string();
    std::thread::spawn(move || {
        let Some(pin) = read_local_pin(&root) else {
            return;
        };
        let body = payload.to_string();
        if let Ok(mut stream) = TcpStream::connect_timeout(
            &"127.0.0.1:8080".parse().unwrap(),
            Duration::from_millis(500),
        ) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(45)));
            let req = format!(
                "POST {path_s} HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nContent-Type: application/json\r\nX-Sol-Pin: {pin}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            if stream.write_all(req.as_bytes()).is_ok() {
                let mut sink = [0u8; 512];
                while let Ok(n) = stream.read(&mut sink) {
                    if n == 0 {
                        break;
                    }
                }
            }
        }
    });
}

fn default_top_right_pos(width_px: i32) -> [i32; 2] {
    let sw = primary_screen_width_px();
    [(sw - width_px - 24).max(16), 24]
}

fn compute_toggle_x_px(cur_x: i32, next_expanded: bool, right_anchored: bool, ppp: f32, sw: i32) -> (i32, bool) {
    let delta_w_px = ((EXPANDED_W - PILL_W) * ppp).round() as i32;
    if !next_expanded {
        let expanded_right = cur_x + (EXPANDED_W * ppp).round() as i32;
        if expanded_right > sw / 2 {
            let x = (cur_x + delta_w_px).min(sw - (PILL_W * ppp).round() as i32 - 8);
            (x, true)
        } else {
            (cur_x, false)
        }
    } else {
        let expanded_w_px = (EXPANDED_W * ppp).round() as i32;
        if right_anchored || (cur_x + expanded_w_px > sw - 12) {
            ((cur_x - delta_w_px).max(12), true)
        } else {
            (cur_x, false)
        }
    }
}

/// Single Unified Skydive Movable Companion (`Sol`):
/// - ONE transparent always-on-top window — Sol icon bar and streaming text bubble are fused together!
/// - Click-and-drag ANYWHERE (outside buttons/input) to move everything at once in 1:1 hardware pixels.
/// - Click the Sol emblem (or `×`) to fold cleanly into a compact `168×48` corner pill and back again.
pub struct SolDynamicIslandApp {
    workspace_root: PathBuf,
    layout_path: PathBuf,
    persona_path: PathBuf,
    persona: PersonaConfig,
    live_sync: Arc<Mutex<LiveUiSnapshot>>,
    snap: LiveUiSnapshot,
    expanded: bool,
    user_collapsed: bool,
    show_mixer: bool,
    show_plan: bool,
    input_draft: String,
    last_seen_reply: String,
    stealth_applied: bool,
    last_stealth_check: Instant,
    last_frame: Instant,
    phase: f32,
    hwnd: isize,
    pos_px: [i32; 2],
    positioned_once: bool,
    last_sent_size: [f32; 2],
    right_anchored: bool,
    last_move_seq: u64,
    last_focus_seq: u64,
    focus_seq_synced: bool,
    pending_focus_input: bool,
    drag: WinDragTracker,
}

impl SolDynamicIslandApp {
    pub fn new(persona_path: PathBuf, persona: PersonaConfig) -> Self {
        let workspace_root = persona_path
            .parent()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(sol_types::workspace_root);
        let layout_path = workspace_root.join("data").join("ui_layout.json");
        let saved: SavedUiLayout = std::fs::read_to_string(&layout_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let def_pos = default_top_right_pos(EXPANDED_W as i32);

        let live_sync = Arc::new(Mutex::new(LiveUiSnapshot::default()));
        let sync_bg = live_sync.clone();
        let ws_bg = workspace_root.clone();
        std::thread::spawn(move || {
            let mut fetched_plan_ver: u64 = u64::MAX;
            loop {
                let mut is_active = false;
                let mut need_plan_fetch_ver: Option<u64> = None;
                if let Ok(mut stream) = TcpStream::connect_timeout(
                    &"127.0.0.1:8080".parse().unwrap(),
                    Duration::from_millis(120),
                ) {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(160)));
                    let req = b"GET /api/ui-state HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nConnection: close\r\n\r\n";
                    if stream.write_all(req).is_ok() {
                        let mut raw = String::new();
                        let _ = stream.read_to_string(&mut raw);
                        if let Some(idx) = raw.find("\r\n\r\n")
                            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw[idx + 4..])
                            && let Ok(mut g) = sync_bg.lock()
                        {
                            g.daemon_online = true;
                            g.state = match v["state"].as_str().unwrap_or("idle") {
                                "listening" => UiPillState::Listening,
                                "thinking" => UiPillState::Thinking,
                                "speaking" => UiPillState::Speaking,
                                "working" => UiPillState::Working,
                                _ => UiPillState::Idle,
                            };
                            if let Some(s) = v["status_line"].as_str() {
                                g.status_line = Self::clean_status_label(s);
                            }
                            if let Some(u) = v["last_user"].as_str() {
                                g.last_user = u.to_string();
                            }
                            if let Some(r) = v["last_reply"].as_str() {
                                g.last_reply = r.to_string();
                            }
                            g.streaming = v["streaming"].as_bool().unwrap_or(false);
                            g.active_tools = v["active_tools"]
                                .as_array()
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|x| x.as_str().map(str::to_string))
                                        .collect()
                                })
                                .unwrap_or_default();
                            if let Some(m) = v["response_mode"].as_str().and_then(ResponseMode::from_str_loose) {
                                g.response_mode = m;
                            }
                            if let Some(l) = v["active_language"].as_str()
                                && !l.is_empty()
                            {
                                g.active_language = l.to_string();
                            }
                            if let Some(gv) = v["gemini_voice"].as_str()
                                && !gv.is_empty()
                            {
                                g.gemini_voice = gv.to_string();
                            }
                            g.annotation = v
                                .get("annotation")
                                .filter(|a| !a.is_null())
                                .and_then(|a| serde_json::from_value::<ScreenAnnotation>(a.clone()).ok());
                            if let Some(u) = v["vram_used_mib"].as_u64() {
                                g.vram_used_mib = u;
                            }
                            if let Some(tc) = v["gpu_temp_c"].as_u64() {
                                g.gpu_temp_c = tc as u32;
                            }
                            if let Some(ms) = v["move_seq"].as_u64()
                                && let Some(tp) = v["target_pos"].as_array()
                                && tp.len() == 2
                                && let (Some(tx), Some(ty)) = (tp[0].as_i64(), tp[1].as_i64())
                            {
                                g.move_seq = ms;
                                g.target_pos = Some([tx as i32, ty as i32]);
                            }
                            if v["shutdown"].as_bool() == Some(true) {
                                g.shutdown = true;
                            }
                            g.running_tasks = v["running_tasks"].as_u64().unwrap_or(0) as usize;
                            g.meeting_recording = v["meeting_recording"].as_bool().unwrap_or(false);
                            g.duplex_active = v["duplex_active"].as_bool().unwrap_or(false);
                            if let Some(db) = v["duplex_backend"].as_str() {
                                g.duplex_backend = db.to_string();
                            }
                            if let Some(pa) = v["proactive_alert"].as_str() {
                                g.proactive_alert = pa.to_string();
                            }
                            g.ptt_enabled = v["ptt_enabled"].as_bool().unwrap_or(false);
                            g.ptt_active = v["ptt_active"].as_bool().unwrap_or(false);
                            g.recording_shortcut = v["recording_shortcut"].as_bool().unwrap_or(false);
                            g.shortcut_count = v["shortcut_count"].as_u64().unwrap_or(0) as usize;
                            if let Some(fs) = v["focus_input_seq"].as_u64() {
                                g.focus_input_seq = fs;
                            }
                            if let Some(pl) = v.get("plan").filter(|p| p.is_object()) {
                                g.plan_done = pl["done"].as_u64().unwrap_or(0) as usize;
                                g.plan_total = pl["total"].as_u64().unwrap_or(0) as usize;
                                g.focus_remaining_secs = pl["focus_remaining_secs"].as_u64().unwrap_or(0);
                                let ver = pl["version"].as_u64().unwrap_or(0);
                                if ver != fetched_plan_ver {
                                    need_plan_fetch_ver = Some(ver);
                                }
                            }
                            is_active = g.streaming || g.duplex_active || g.ptt_active || g.recording_shortcut || !matches!(g.state, UiPillState::Idle);
                        }
                    }
                } else if let Ok(mut g) = sync_bg.lock() {
                    g.daemon_online = false;
                    // Force fresh PIN-authenticated `/api/plan` sync when daemon reconnects after restart!
                    fetched_plan_ver = u64::MAX;
                }
                // Fetch private plan titles ONLY over PIN-authenticated `GET /api/plan` when plan version changes!
                if let Some(ver) = need_plan_fetch_ver
                    && let Some(pin) = read_local_pin(&ws_bg)
                    && let Ok(mut stream) = TcpStream::connect_timeout(
                        &"127.0.0.1:8080".parse().unwrap(),
                        Duration::from_millis(160),
                    )
                {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                    let req = format!(
                        "GET /api/plan HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nX-Sol-Pin: {pin}\r\nConnection: close\r\n\r\n"
                    );
                    if stream.write_all(req.as_bytes()).is_ok() {
                        let mut raw = String::new();
                        let _ = stream.read_to_string(&mut raw);
                        if let Some(idx) = raw.find("\r\n\r\n")
                            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw[idx + 4..])
                            && let Some(pl) = v.get("plan").filter(|p| p.is_object())
                            && let Ok(mut g) = sync_bg.lock()
                        {
                            fetched_plan_ver = ver;
                            g.plan_headline = pl["headline"].as_str().unwrap_or("").to_string();
                            g.focus_task = pl["focus_timer"]["task_title"].as_str().unwrap_or("").to_string();
                            g.plan_items = pl["blocks"]
                                .as_array()
                                .map(|arr| {
                                    arr.iter()
                                        .take(8)
                                        .map(|it| PlanMiniItem {
                                            id: it["id"].as_str().unwrap_or("").to_string(),
                                            time: format!(
                                                "{}-{}",
                                                it["start_hhmm"].as_str().unwrap_or(""),
                                                it["end_hhmm"].as_str().unwrap_or("")
                                            ),
                                            title: it["title"].as_str().unwrap_or("").to_string(),
                                            priority: it["priority"].as_str().unwrap_or("P2").to_string(),
                                            status: it["status"].as_str().unwrap_or("todo").to_string(),
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(if is_active { 55 } else { 180 }));
            }
        });

        Self {
            workspace_root,
            layout_path,
            persona_path,
            persona,
            live_sync,
            snap: LiveUiSnapshot::default(),
            expanded: true,
            user_collapsed: false,
            show_mixer: false,
            show_plan: false,
            input_draft: String::new(),
            last_seen_reply: String::new(),
            stealth_applied: false,
            last_stealth_check: Instant::now() - Duration::from_secs(10),
            last_frame: Instant::now(),
            phase: 0.0,
            hwnd: 0,
            pos_px: saved.pos_px.unwrap_or(def_pos),
            positioned_once: false,
            last_sent_size: [EXPANDED_W, EXPANDED_H_COMPACT],
            right_anchored: false,
            last_move_seq: 0,
            last_focus_seq: 0,
            focus_seq_synced: false,
            pending_focus_input: false,
            drag: WinDragTracker::default(),
        }
    }

    fn clean_status_label(raw: &str) -> String {
        let stripped = raw
            .trim()
            .trim_start_matches("Sol — ")
            .trim_start_matches("Sol - ")
            .trim();
        match stripped {
            "Lyssnar lokalt" | "Redo" | "Ready" | "" => "Ready".into(),
            "Tänker..." | "Thinking..." => "Thinking".into(),
            "Streaming" => "Streaming".into(),
            "Pratar..." | "Speaking" => "Speaking".into(),
            "Lyssnar..." | "Listening" | "Väntar på fortsättning..." => "Listening".into(),
            other => other.trim_end_matches("...").to_string(),
        }
    }

    pub fn launch(persona_path: PathBuf, persona: PersonaConfig) -> Result<()> {
        let def = default_top_right_pos(EXPANDED_W as i32);
        let vp = egui::ViewportBuilder::default()
            .with_title("Sol")
            .with_inner_size([EXPANDED_W, EXPANDED_H_COMPACT])
            .with_min_inner_size([PILL_W, PILL_H])
            .with_position([def[0] as f32, def[1] as f32])
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top();

        let options = eframe::NativeOptions {
            viewport: vp,
            ..Default::default()
        };
        eframe::run_native(
            "Sol",
            options,
            Box::new(move |cc| {
                Self::configure_visuals(&cc.egui_ctx);
                Ok(Box::new(SolDynamicIslandApp::new(persona_path, persona)))
            }),
        )
        .map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;
        Ok(())
    }

    fn configure_visuals(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();
        visuals.window_fill = egui::Color32::TRANSPARENT;
        visuals.panel_fill = egui::Color32::TRANSPARENT;
        visuals.widgets.inactive.bg_fill = BG_CONTROL;
        visuals.widgets.inactive.weak_bg_fill = BG_CONTROL;
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, BORDER_HAIRLINE);
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, TEXT_PRIMARY);
        visuals.widgets.hovered.bg_fill = BG_CONTROL_ACTIVE;
        visuals.widgets.hovered.weak_bg_fill = BG_CONTROL_ACTIVE;
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, BORDER_FOCUS);
        visuals.widgets.active.bg_fill = BG_CONTROL_ACTIVE;
        visuals.selection.bg_fill = ACCENT_SOLAR.gamma_multiply(0.32);
        visuals.selection.stroke = egui::Stroke::new(1.0, ACCENT_SOLAR);
        ctx.set_visuals(visuals);
    }

    fn save_layout_now(&self) {
        let data = SavedUiLayout {
            pos_px: Some(self.pos_px),
        };
        if let Some(parent) = self.layout_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&data) {
            let _ = std::fs::write(&self.layout_path, json);
        }
    }

    fn ensure_hwnd(&mut self) -> isize {
        if !is_valid_window(self.hwnd) {
            self.hwnd = find_own_window_by_title("Sol");
        }
        self.hwnd
    }

    fn desired_size(&self) -> [f32; 2] {
        let w = if self.expanded { EXPANDED_W } else { PILL_W };
        let h = if !self.expanded {
            PILL_H
        } else if self.show_plan {
            EXPANDED_H_PLAN
        } else if self.show_mixer {
            EXPANDED_H_MIXER
        } else if self.active_annotation().is_some() {
            EXPANDED_H_COMPACT + 76.0
        } else {
            EXPANDED_H_COMPACT
        };
        [w, h]
    }

    fn set_expanded(&mut self, ctx: &egui::Context, next: bool, by_user: bool, ppp: f32) {
        if self.expanded == next {
            return;
        }
        let hwnd = self.ensure_hwnd();
        if let Some(cur) = get_window_top_left_px(hwnd) {
            self.pos_px = cur;
        }
        let sw = primary_screen_width_px();
        let (nx, anchored) = compute_toggle_x_px(self.pos_px[0], next, self.right_anchored, ppp, sw);
        self.pos_px[0] = nx;
        self.right_anchored = anchored;
        self.expanded = next;
        if by_user {
            self.user_collapsed = !next;
        }
        let sz = self.desired_size();
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(sz[0], sz[1])));
        self.last_sent_size = sz;
        if hwnd != 0 {
            move_window_px(hwnd, self.pos_px[0], self.pos_px[1]);
        }
        self.save_layout_now();
    }

    fn begin_win_drag(&mut self, toggle_on_click: bool) {
        let hwnd = self.ensure_hwnd();
        if hwnd == 0 {
            return;
        }
        if let (Some((cur, _)), Some(win_xy)) = (get_cursor_and_lbutton(), get_window_top_left_px(hwnd)) {
            self.drag = WinDragTracker {
                active: true,
                hwnd,
                start_cursor: cur,
                start_win: win_xy,
                moved: false,
                toggle_on_click,
            };
        }
    }

    fn step_win_drag(&mut self, ctx: &egui::Context, ppp: f32) -> bool {
        if !self.drag.active {
            return false;
        }
        let Some((cur, lbutton_down)) = get_cursor_and_lbutton() else {
            self.drag.active = false;
            return false;
        };
        let dx = cur[0] - self.drag.start_cursor[0];
        let dy = cur[1] - self.drag.start_cursor[1];
        if !self.drag.moved && (dx.abs() >= 3 || dy.abs() >= 3) {
            self.drag.moved = true;
        }
        if self.drag.moved {
            let nx = self.drag.start_win[0] + dx;
            let ny = self.drag.start_win[1] + dy;
            move_window_px(self.drag.hwnd, nx, ny);
            self.pos_px = [nx, ny];
        }
        if !lbutton_down {
            let finished = self.drag;
            self.drag.active = false;
            if finished.moved {
                let sw = primary_screen_width_px();
                let cur_w = if self.expanded { EXPANDED_W } else { PILL_W };
                self.right_anchored = self.pos_px[0] + (cur_w * ppp).round() as i32 > sw / 2;
                self.save_layout_now();
            } else if finished.toggle_on_click {
                self.set_expanded(ctx, !self.expanded, true, ppp);
            }
            return false;
        }
        true
    }

    fn active_annotation(&self) -> Option<&ScreenAnnotation> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.snap
            .annotation
            .as_ref()
            .filter(|a| a.expires_epoch_ms > now_ms && (!a.title.is_empty() || !a.tip.is_empty()))
    }

    fn accent_color(&self) -> egui::Color32 {
        match self.snap.state {
            UiPillState::Listening => ACCENT_LISTEN,
            UiPillState::Working => ACCENT_WORK,
            UiPillState::Speaking | UiPillState::Thinking => ACCENT_SOLAR,
            _ => match self.snap.response_mode {
                ResponseMode::Voice => ACCENT_SOLAR,
                ResponseMode::Duplex => ACCENT_WORK,
                ResponseMode::Text => TEXT_PRIMARY,
            },
        }
    }

    /// Bespoke Precision Geometric SOL Mark (crisp Scandinavian solar glyph + 4-bar waveform).
    fn paint_sol_emblem(painter: &egui::Painter, center: egui::Pos2, radius: f32, state: UiPillState, accent: egui::Color32, phase: f32) {
        painter.circle_filled(center, radius, egui::Color32::from_rgb(24, 26, 32));
        painter.circle_stroke(center, radius, egui::Stroke::new(1.0, BORDER_HAIRLINE));

        match state {
            UiPillState::Listening | UiPillState::Speaking => {
                let bar_w = 2.4;
                let gap = 4.2;
                let total_w = 3.0 * gap;
                let start_x = center.x - total_w * 0.5;
                for i in 0..4 {
                    let offset = i as f32 * 1.15;
                    let amp = 0.35 + 0.65 * ((phase * 3.8 + offset).sin() * 0.5 + 0.5);
                    let half_h = (2.5 + amp * (radius * 0.42)).clamp(2.5, radius * 0.58);
                    let x = start_x + i as f32 * gap;
                    let rect = egui::Rect::from_center_size(egui::pos2(x, center.y), egui::vec2(bar_w, half_h * 2.0));
                    painter.rect_filled(rect, 1.2, accent);
                }
            }
            UiPillState::Thinking | UiPillState::Working => {
                let r = radius * 0.48;
                painter.circle_stroke(center, r, egui::Stroke::new(1.4, BORDER_HAIRLINE));
                let segments = 14usize;
                let arc_start = phase * 3.2;
                let arc_len = std::f32::consts::PI * 0.85;
                let pts: Vec<egui::Pos2> = (0..=segments)
                    .map(|i| {
                        let a = arc_start + (i as f32 / segments as f32) * arc_len;
                        egui::pos2(center.x + a.cos() * r, center.y + a.sin() * r)
                    })
                    .collect();
                painter.add(egui::Shape::line(pts, egui::Stroke::new(1.8, accent)));
                painter.circle_filled(center, 2.2, accent);
            }
            _ => {
                let ring_r = radius * 0.40;
                painter.circle_stroke(center, ring_r, egui::Stroke::new(1.4, accent.gamma_multiply(0.92)));
                painter.circle_filled(center, radius * 0.16, accent);
                for i in 0..8 {
                    let ang = (i as f32) * (std::f32::consts::TAU / 8.0);
                    let inner = radius * 0.56;
                    let outer = if i % 2 == 0 { radius * 0.78 } else { radius * 0.70 };
                    let p0 = egui::pos2(center.x + ang.cos() * inner, center.y + ang.sin() * inner);
                    let p1 = egui::pos2(center.x + ang.cos() * outer, center.y + ang.sin() * outer);
                    painter.line_segment([p0, p1], egui::Stroke::new(1.25, accent.gamma_multiply(0.75)));
                }
            }
        }
    }

    fn toggle_mode(&mut self, target: ResponseMode) {
        self.snap.response_mode = target;
        if let Ok(mut g) = self.live_sync.lock() {
            g.response_mode = target;
        }
        post_daemon_json(
            &self.workspace_root,
            "/api/response-mode",
            serde_json::json!({ "mode": target.as_str() }),
        );
    }

    fn toggle_language(&mut self) {
        let next = if self.snap.active_language == "en" { "sv" } else { "en" };
        self.snap.active_language = next.to_string();
        if let Ok(mut g) = self.live_sync.lock() {
            g.active_language = next.to_string();
        }
        post_daemon_json(
            &self.workspace_root,
            "/api/language",
            serde_json::json!({ "lang": next }),
        );
    }

    fn submit_input(&mut self) {
        let txt = self.input_draft.trim().to_string();
        if txt.is_empty() {
            return;
        }
        self.input_draft.clear();
        self.user_collapsed = false;
        let play_audio = self.snap.response_mode == ResponseMode::Voice;
        if let Ok(mut g) = self.live_sync.lock() {
            g.last_user = txt.clone();
            g.last_reply = String::new();
            g.streaming = true;
            g.state = UiPillState::Thinking;
            g.status_line = "Thinking".into();
        }
        post_daemon_json(
            &self.workspace_root,
            "/api/live-turn",
            serde_json::json!({ "text": txt, "play_audio": play_audio }),
        );
    }

    fn trigger_stop(&self) {
        post_daemon_json(
            &self.workspace_root,
            "/api/live-turn",
            serde_json::json!({ "text": "stopp sol", "play_audio": false }),
        );
    }
}

impl eframe::App for SolDynamicIslandApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        if let Ok(s) = self.live_sync.lock() {
            self.snap = s.clone();
        }
        if self.snap.shutdown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // Position ONCE at saved physical pixels (top-right corner by default, never fighting mouse drags!)
        if !self.positioned_once {
            let hwnd = self.ensure_hwnd();
            if hwnd != 0 {
                move_window_px(hwnd, self.pos_px[0], self.pos_px[1]);
                self.positioned_once = true;
            }
        }
        if self.snap.move_seq > self.last_move_seq
            && let Some(tp) = self.snap.target_pos
        {
            self.last_move_seq = self.snap.move_seq;
            self.pos_px = tp;
            let hwnd = self.ensure_hwnd();
            if hwnd != 0 {
                move_window_px(hwnd, tp[0], tp[1]);
            }
            self.save_layout_now();
        }
        // Global `Alt+Space` quick-focus trigger (handles late `sol ui` launch AND daemon restarts cleanly!)
        if !self.snap.daemon_online {
            self.focus_seq_synced = false;
        } else if !self.focus_seq_synced {
            self.last_focus_seq = self.snap.focus_input_seq;
            self.focus_seq_synced = true;
        } else {
            if self.snap.focus_input_seq < self.last_focus_seq {
                // Daemon restarted quickly between polls -> reset baseline to 0!
                self.last_focus_seq = 0;
            }
            if self.snap.focus_input_seq > self.last_focus_seq {
                self.last_focus_seq = self.snap.focus_input_seq;
                if !self.expanded {
                    self.set_expanded(&ctx, true, true, ppp);
                }
                let hwnd = self.ensure_hwnd();
                crate::force_foreground_hwnd(hwnd);
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.pending_focus_input = true;
            }
        }

        // Step active 1:1 Win32 hardware drag
        let actively_dragging = self.step_win_drag(&ctx, ppp);

        // Auto-expand cleanly when fresh streaming text or screen hint arrives
        let new_activity = self.snap.streaming
            || self.active_annotation().is_some()
            || (!self.snap.last_reply.is_empty() && self.snap.last_reply != self.last_seen_reply);
        if new_activity {
            self.last_seen_reply = self.snap.last_reply.clone();
            if !self.expanded && (!self.user_collapsed || self.snap.streaming || self.active_annotation().is_some()) {
                self.set_expanded(&ctx, true, false, ppp);
                self.user_collapsed = false;
            }
        }

        // Apply WDA_EXCLUDEFROMCAPTURE stealth once window is visible
        if !self.stealth_applied && self.last_stealth_check.elapsed() > Duration::from_millis(500) {
            self.last_stealth_check = Instant::now();
            self.stealth_applied = apply_stealth_to_all_own_windows() > 0;
        }

        // Sync window size ONLY when folded/expanded/mixer/hint height actually changes (zero per-frame resize churn!)
        let [desired_w, desired_h] = self.desired_size();
        if (self.last_sent_size[0] - desired_w).abs() > 0.5 || (self.last_sent_size[1] - desired_h).abs() > 0.5 {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(desired_w, desired_h)));
            self.last_sent_size = [desired_w, desired_h];
        }

        let dt = self.last_frame.elapsed().as_secs_f32().min(0.1);
        self.last_frame = Instant::now();
        self.phase += dt;

        let accent = self.accent_color();
        let mut over_control = false;
        let mut over_toggle_zone = false;
        let mut want_collapse = false;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::TRANSPARENT))
            .show(ui, |ui| {
                let corner = if self.expanded { 18 } else { 24 };
                let pad_x = if self.expanded { 14 } else { 8 };
                let pad_y = if self.expanded { 10 } else { 6 };

                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                    .corner_radius(egui::CornerRadius::same(corner))
                    .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(desired_w - (pad_x as f32 * 2.0), desired_h - (pad_y as f32 * 2.0)));

                        // === TOP UNIFIED BAR (Sol Mark + Status + [Text | Voice] + EN/SV + Collapse) ===
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;

                            let orb_sz = if self.expanded { 28.0 } else { 32.0 };
                            let (orb_rect, orb_resp) = ui.allocate_exact_size(egui::vec2(orb_sz, orb_sz), egui::Sense::hover());
                            Self::paint_sol_emblem(
                                ui.painter(),
                                orb_rect.center(),
                                orb_sz * 0.48,
                                self.snap.state,
                                accent,
                                self.phase,
                            );
                            over_toggle_zone |= orb_resp.hovered();

                            let status_txt = if !self.snap.daemon_online {
                                "Offline"
                            } else {
                                self.snap.status_line.as_str()
                            };
                            let lbl_resp = ui.label(
                                egui::RichText::new(if self.expanded {
                                    format!("Sol · {status_txt}")
                                } else {
                                    status_txt.to_string()
                                })
                                .color(TEXT_PRIMARY)
                                .size(12.5)
                                .strong(),
                            );
                            over_toggle_zone |= lbl_resp.hovered();

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if self.expanded {
                                    let close_btn = ui
                                        .add(
                                            egui::Button::new(egui::RichText::new("−").color(TEXT_SECONDARY).size(14.0))
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE)
                                                .min_size(egui::vec2(22.0, 22.0)),
                                        )
                                        .on_hover_text("Collapse to compact pill");
                                    over_control |= close_btn.hovered() || close_btn.is_pointer_button_down_on();
                                    if close_btn.clicked() {
                                        want_collapse = true;
                                    }

                                    let lang_lbl = self.snap.active_language.to_uppercase();
                                    let lang_btn = ui
                                        .add(
                                            egui::Button::new(egui::RichText::new(lang_lbl).color(TEXT_SECONDARY).size(11.0))
                                                .fill(BG_CONTROL)
                                                .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                                .corner_radius(egui::CornerRadius::same(7))
                                                .min_size(egui::vec2(28.0, 22.0)),
                                        )
                                        .on_hover_text("Switch language (EN / SV)");
                                    over_control |= lang_btn.hovered() || lang_btn.is_pointer_button_down_on();
                                    if lang_btn.clicked() {
                                        self.toggle_language();
                                    }

                                    let mode = self.snap.response_mode;
                                    egui::Frame::NONE
                                        .fill(BG_RAISED)
                                        .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .inner_margin(egui::Margin::same(2))
                                        .show(ui, |ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            let d_btn = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Duplex")
                                                            .color(if mode == ResponseMode::Duplex { egui::Color32::from_rgb(18, 18, 22) } else { TEXT_SECONDARY })
                                                            .size(10.5),
                                                    )
                                                    .fill(if mode == ResponseMode::Duplex { ACCENT_WORK } else { egui::Color32::TRANSPARENT })
                                                    .stroke(egui::Stroke::NONE)
                                                    .corner_radius(egui::CornerRadius::same(6))
                                                    .min_size(egui::vec2(46.0, 20.0)),
                                                )
                                                .on_hover_text("Full-Duplex: Talk/Write & Listen simultaneously (Gemini Live / PersonaPlex)");
                                            over_control |= d_btn.hovered() || d_btn.is_pointer_button_down_on();
                                            if d_btn.clicked() && mode != ResponseMode::Duplex {
                                                self.toggle_mode(ResponseMode::Duplex);
                                            }
                                            let v_btn = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Voice")
                                                            .color(if mode == ResponseMode::Voice { egui::Color32::from_rgb(18, 18, 22) } else { TEXT_SECONDARY })
                                                            .size(10.5),
                                                    )
                                                    .fill(if mode == ResponseMode::Voice { ACCENT_SOLAR } else { egui::Color32::TRANSPARENT })
                                                    .stroke(egui::Stroke::NONE)
                                                    .corner_radius(egui::CornerRadius::same(6))
                                                    .min_size(egui::vec2(40.0, 20.0)),
                                                )
                                                .on_hover_text("Direct Gemini Voice");
                                            over_control |= v_btn.hovered() || v_btn.is_pointer_button_down_on();
                                            if v_btn.clicked() && mode != ResponseMode::Voice {
                                                self.toggle_mode(ResponseMode::Voice);
                                            }
                                            let t_btn = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Text")
                                                            .color(if mode == ResponseMode::Text { TEXT_PRIMARY } else { TEXT_SECONDARY })
                                                            .size(10.5),
                                                    )
                                                    .fill(if mode == ResponseMode::Text { BG_CONTROL_ACTIVE } else { egui::Color32::TRANSPARENT })
                                                    .stroke(egui::Stroke::NONE)
                                                    .corner_radius(egui::CornerRadius::same(6))
                                                    .min_size(egui::vec2(36.0, 20.0)),
                                                )
                                                .on_hover_text("Instant Skydive text");
                                            over_control |= t_btn.hovered() || t_btn.is_pointer_button_down_on();
                                            if t_btn.clicked() && mode != ResponseMode::Text {
                                                self.toggle_mode(ResponseMode::Text);
                                            }
                                        });
                                } else {
                                    // Compact pill mode chip cycles Text -> Voice -> Duplex
                                    let (lbl, fill, fg) = match self.snap.response_mode {
                                        ResponseMode::Text => ("Text", BG_CONTROL, TEXT_SECONDARY),
                                        ResponseMode::Voice => ("Voice", ACCENT_SOLAR, egui::Color32::from_rgb(18, 18, 22)),
                                        ResponseMode::Duplex => ("Duplex", ACCENT_WORK, egui::Color32::from_rgb(18, 18, 22)),
                                    };
                                    let btn = ui
                                        .add(
                                            egui::Button::new(egui::RichText::new(lbl).color(fg).size(10.5))
                                                .fill(fill)
                                                .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                                .corner_radius(egui::CornerRadius::same(12))
                                                .min_size(egui::vec2(48.0, 24.0)),
                                        )
                                        .on_hover_text("Cycle Text / Voice / Full-Duplex");
                                    over_control |= btn.hovered() || btn.is_pointer_button_down_on();
                                    if btn.clicked() {
                                        let next = match self.snap.response_mode {
                                            ResponseMode::Text => ResponseMode::Voice,
                                            ResponseMode::Voice => ResponseMode::Duplex,
                                            ResponseMode::Duplex => ResponseMode::Text,
                                        };
                                        self.toggle_mode(next);
                                    }
                                }
                            });
                        });

                        // === EXPANDED SKYDIVE BODY (fused seamlessly in the SAME window!) ===
                        if self.expanded {
                            ui.add_space(8.0);

                            if let Some(hint) = self.active_annotation().cloned() {
                                egui::Frame::NONE
                                    .fill(egui::Color32::from_rgba_unmultiplied(124, 212, 168, 18))
                                    .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(124, 212, 168, 72)))
                                    .corner_radius(egui::CornerRadius::same(10))
                                    .inner_margin(egui::Margin::symmetric(10, 8))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(egui::RichText::new(&hint.title).color(ACCENT_WORK).size(12.0).strong());
                                            if let (Some(x), Some(y)) = (hint.x, hint.y) {
                                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                    ui.label(egui::RichText::new(format!("{x}, {y}")).color(TEXT_MUTED).monospace().size(10.5));
                                                });
                                            }
                                        });
                                        if !hint.tip.is_empty() {
                                            ui.label(egui::RichText::new(&hint.tip).color(TEXT_PRIMARY).size(12.0));
                                        }
                                    });
                                ui.add_space(8.0);
                            }

                            egui::Frame::NONE
                                .fill(BG_RAISED)
                                .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(egui::CornerRadius::same(12))
                                .inner_margin(egui::Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.set_min_width(EXPANDED_W - 52.0);
                                    egui::ScrollArea::vertical()
                                        .max_height(116.0)
                                        .stick_to_bottom(true)
                                        .show(ui, |ui| {
                                            if !self.snap.last_user.is_empty() {
                                                ui.label(
                                                    egui::RichText::new(&self.snap.last_user)
                                                        .color(TEXT_MUTED)
                                                        .size(11.5),
                                                );
                                                ui.add_space(4.0);
                                            }
                                            let display_reply = if self.snap.streaming && self.snap.last_reply.is_empty() {
                                                "Thinking...".to_string()
                                            } else if self.snap.streaming {
                                                format!("{}|", self.snap.last_reply)
                                            } else {
                                                self.snap.last_reply.clone()
                                            };
                                            ui.label(
                                                egui::RichText::new(display_reply)
                                                    .color(TEXT_PRIMARY)
                                                    .size(13.5),
                                            );
                                            if !self.snap.proactive_alert.is_empty() {
                                                ui.add_space(6.0);
                                                ui.label(
                                                    egui::RichText::new(&self.snap.proactive_alert)
                                                        .color(ACCENT_SOLAR)
                                                        .size(11.0),
                                                );
                                            }
                                            if !self.snap.active_tools.is_empty() {
                                                ui.add_space(6.0);
                                                ui.horizontal_wrapped(|ui| {
                                                    for t in &self.snap.active_tools {
                                                        egui::Frame::NONE
                                                            .fill(BG_CONTROL)
                                                            .corner_radius(egui::CornerRadius::same(6))
                                                            .inner_margin(egui::Margin::symmetric(6, 2))
                                                            .show(ui, |ui| {
                                                                ui.label(egui::RichText::new(t).color(ACCENT_WORK).monospace().size(10.5));
                                                            });
                                                    }
                                                });
                                            }
                                        });
                                });

                            ui.add_space(10.0);

                            ui.horizontal(|ui| {
                                let edit = ui.add(
                                    egui::TextEdit::singleline(&mut self.input_draft)
                                        .hint_text(if self.snap.active_language == "sv" {
                                            "Skriv till Sol..."
                                        } else {
                                            "Ask Sol..."
                                        })
                                        .desired_width(EXPANDED_W - 118.0)
                                        .margin(egui::Margin::symmetric(10, 7)),
                                );
                                over_control |= edit.hovered() || edit.is_pointer_button_down_on();
                                if self.pending_focus_input {
                                    edit.request_focus();
                                    self.pending_focus_input = false;
                                }
                                if (edit.has_focus() || edit.lost_focus())
                                    && ui.input(|i| i.key_pressed(egui::Key::Escape))
                                {
                                    want_collapse = true;
                                }
                                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    self.submit_input();
                                }
                                let busy = self.snap.streaming
                                    || matches!(self.snap.state, UiPillState::Speaking | UiPillState::Thinking);
                                let allow_send = !self.input_draft.trim().is_empty()
                                    || self.snap.response_mode == ResponseMode::Duplex
                                    || !busy;
                                if !allow_send {
                                    let stop_btn = ui.add(
                                        egui::Button::new(egui::RichText::new("Stop").color(TEXT_PRIMARY).size(12.0))
                                            .fill(egui::Color32::from_rgb(138, 52, 52))
                                            .corner_radius(egui::CornerRadius::same(8))
                                            .min_size(egui::vec2(54.0, 30.0)),
                                    );
                                    over_control |= stop_btn.hovered() || stop_btn.is_pointer_button_down_on();
                                    if stop_btn.clicked() {
                                        self.trigger_stop();
                                    }
                                } else {
                                    let send_btn = ui.add(
                                        egui::Button::new(
                                            egui::RichText::new("Send")
                                                .color(egui::Color32::from_rgb(18, 18, 22))
                                                .size(12.0),
                                        )
                                        .fill(TEXT_PRIMARY)
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .min_size(egui::vec2(54.0, 30.0)),
                                    );
                                    over_control |= send_btn.hovered() || send_btn.is_pointer_button_down_on();
                                    if send_btn.clicked() {
                                        self.submit_input();
                                    }
                                }
                            });

                            ui.add_space(6.0);

                            ui.horizontal(|ui| {
                                let mode_note = match self.snap.response_mode {
                                    ResponseMode::Voice => "Voice",
                                    ResponseMode::Duplex => "Duplex",
                                    ResponseMode::Text => "Text",
                                };
                                let mut badges = Vec::new();
                                if self.snap.running_tasks > 0 {
                                    badges.push(format!("{} bg", self.snap.running_tasks));
                                }
                                if self.snap.meeting_recording {
                                    badges.push("REC".to_string());
                                }
                                let suffix = if badges.is_empty() {
                                    String::new()
                                } else {
                                    format!(" · {}", badges.join(" · "))
                                };
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!(
                                            "{mode_note}{suffix} · {}M · {}°C",
                                            self.snap.vram_used_mib, self.snap.gpu_temp_c
                                        ))
                                        .color(TEXT_MUTED)
                                        .monospace()
                                        .size(10.0),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let mix_btn = ui.add(
                                        egui::Button::new(
                                            egui::RichText::new(if self.show_mixer { "Hide" } else { "Mix" })
                                                .color(TEXT_MUTED)
                                                .size(10.5),
                                        )
                                        .fill(egui::Color32::TRANSPARENT)
                                        .stroke(egui::Stroke::NONE),
                                    );
                                    over_control |= mix_btn.hovered() || mix_btn.is_pointer_button_down_on();
                                    if mix_btn.clicked() {
                                        self.show_mixer = !self.show_mixer;
                                        if self.show_mixer {
                                            self.show_plan = false;
                                        }
                                    }

                                    // Visual Daily Plan Drawer toggle button (`Plan` / `Plan 2/5`)
                                    let plan_lbl = if self.snap.plan_total > 0 {
                                        format!("Plan {}/{}", self.snap.plan_done, self.snap.plan_total)
                                    } else {
                                        "Plan".into()
                                    };
                                    let plan_btn = ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(plan_lbl)
                                                    .color(if self.show_plan { egui::Color32::from_rgb(16, 18, 22) } else { TEXT_SECONDARY })
                                                    .size(10.0),
                                            )
                                            .fill(if self.show_plan { ACCENT_SOLAR } else { BG_CONTROL })
                                            .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                            .corner_radius(egui::CornerRadius::same(6))
                                            .min_size(egui::vec2(42.0, 19.0)),
                                        )
                                        .on_hover_text("Visa visuell dagsplan, framsteg & fokusklocka");
                                    over_control |= plan_btn.hovered() || plan_btn.is_pointer_button_down_on();
                                    if plan_btn.clicked() {
                                        self.show_plan = !self.show_plan;
                                        if self.show_plan {
                                            self.show_mixer = false;
                                        }
                                    }

                                    // Teachable Shortcut Recorder button ("Visa Sol -> Spara snabbkommando")
                                    let rec_on = self.snap.recording_shortcut;
                                    let rec_hover = if rec_on {
                                        "Avbryt inspelning (slänger steg) — säg 'spara som snabbkommando <namn>' för att spara"
                                    } else {
                                        "Spela in snabbkommando (visa Sol hur du gör)"
                                    };
                                    let rec_btn = ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(if rec_on { "● Rec" } else { "Rec" })
                                                    .color(if rec_on { egui::Color32::from_rgb(255, 240, 240) } else { TEXT_SECONDARY })
                                                    .size(10.0),
                                            )
                                            .fill(if rec_on { egui::Color32::from_rgb(172, 48, 48) } else { BG_CONTROL })
                                            .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                            .corner_radius(egui::CornerRadius::same(6))
                                            .min_size(egui::vec2(38.0, 19.0)),
                                        )
                                        .on_hover_text(rec_hover);
                                    over_control |= rec_btn.hovered() || rec_btn.is_pointer_button_down_on();
                                    if rec_btn.clicked() {
                                        let act = if rec_on { "cancel_record" } else { "start_record" };
                                        post_daemon_json(
                                            &self.workspace_root,
                                            "/api/shortcuts",
                                            serde_json::json!({ "action": act }),
                                        );
                                    }

                                    // 1-Click Push-to-Talk (`Ctrl+Space`) toggle button!
                                    let ptt_on = self.snap.ptt_enabled;
                                    let ptt_live = self.snap.ptt_active;
                                    let (ptt_lbl, ptt_bg, ptt_fg) = if ptt_live {
                                        ("PTT LIVE", ACCENT_LISTEN, egui::Color32::from_rgb(16, 18, 22))
                                    } else if ptt_on {
                                        ("PTT ON", ACCENT_WORK, egui::Color32::from_rgb(16, 18, 22))
                                    } else {
                                        ("PTT", BG_CONTROL, TEXT_SECONDARY)
                                    };
                                    let ptt_btn = ui
                                        .add(
                                            egui::Button::new(egui::RichText::new(ptt_lbl).color(ptt_fg).size(10.0))
                                                .fill(ptt_bg)
                                                .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                                .corner_radius(egui::CornerRadius::same(6))
                                                .min_size(egui::vec2(48.0, 19.0)),
                                        )
                                        .on_hover_text("Push-to-Talk (håll Ctrl+Space för att prata)");
                                    over_control |= ptt_btn.hovered() || ptt_btn.is_pointer_button_down_on();
                                    if ptt_btn.clicked() {
                                        let next = !ptt_on;
                                        if let Ok(mut g) = self.live_sync.lock() {
                                            g.ptt_enabled = next;
                                        }
                                        post_daemon_json(
                                            &self.workspace_root,
                                            "/api/ptt",
                                            serde_json::json!({ "enabled": next }),
                                        );
                                    }
                                });
                            });

                            if self.show_plan {
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    let title = if self.snap.plan_headline.is_empty() {
                                        "Dagsplan"
                                    } else {
                                        &self.snap.plan_headline
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(title).color(ACCENT_SOLAR).size(11.5).strong(),
                                        )
                                        .truncate(),
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let open_btn = ui
                                            .add(
                                                egui::Button::new(egui::RichText::new("Board ↗").color(TEXT_PRIMARY).size(10.0))
                                                    .fill(BG_CONTROL)
                                                    .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                                    .corner_radius(egui::CornerRadius::same(6))
                                                    .min_size(egui::vec2(52.0, 18.0)),
                                            )
                                            .on_hover_text("Öppna full interaktiv plantavla & strukturdiagram i Chrome");
                                        over_control |= open_btn.hovered() || open_btn.is_pointer_button_down_on();
                                        if open_btn.clicked() {
                                            post_daemon_json(
                                                &self.workspace_root,
                                                "/api/plan",
                                                serde_json::json!({ "action": "open_board" }),
                                            );
                                        }
                                        if self.snap.focus_remaining_secs > 0 {
                                            let mm = self.snap.focus_remaining_secs / 60;
                                            let ss = self.snap.focus_remaining_secs % 60;
                                            ui.label(
                                                egui::RichText::new(format!("⏱ {mm:02}:{ss:02}"))
                                                    .color(ACCENT_WORK)
                                                    .monospace()
                                                    .size(10.5),
                                            );
                                        }
                                    });
                                });
                                if self.snap.plan_total > 0 {
                                    let frac = self.snap.plan_done as f32 / self.snap.plan_total.max(1) as f32;
                                    ui.add(
                                        egui::ProgressBar::new(frac)
                                            .desired_height(5.0)
                                            .fill(ACCENT_WORK),
                                    );
                                }
                                ui.add_space(4.0);
                                egui::ScrollArea::vertical().max_height(104.0).show(ui, |ui| {
                                    if self.snap.plan_items.is_empty() {
                                        ui.label(
                                            egui::RichText::new("Säg 'Planera min dag' eller 'Summera nya mail' så fylls tidslinjen här.")
                                                .color(TEXT_MUTED)
                                                .size(11.0),
                                        );
                                    } else {
                                        for item in self.snap.plan_items.clone() {
                                            let done = item.status == "done";
                                            let doing = item.status == "doing";
                                            let mark = if done { "[✓]" } else if doing { "[▶]" } else { "[ ]" };
                                            let color = if done { TEXT_MUTED } else if doing { ACCENT_LISTEN } else { TEXT_PRIMARY };
                                            let row_txt = format!("{mark} {} · {} ({})", item.time, item.title, item.priority);
                                            let row = ui.add(
                                                egui::Button::new(egui::RichText::new(row_txt).color(color).size(11.0))
                                                    .fill(BG_RAISED)
                                                    .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                                    .corner_radius(egui::CornerRadius::same(6))
                                                    .min_size(egui::vec2(EXPANDED_W - 44.0, 20.0)),
                                            );
                                            over_control |= row.hovered() || row.is_pointer_button_down_on();
                                            if row.clicked() {
                                                post_daemon_json(
                                                    &self.workspace_root,
                                                    "/api/plan/toggle",
                                                    serde_json::json!({ "kind": "block", "id": item.id }),
                                                );
                                            }
                                        }
                                    }
                                });
                            }

                            if self.show_mixer {
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                                let mut changed = false;
                                for (lbl, val) in [
                                    ("Warm", &mut self.persona.sliders.behaglig),
                                    ("Direct", &mut self.persona.sliders.bestamd),
                                    ("Playful", &mut self.persona.sliders.flortig),
                                    ("Sultry", &mut self.persona.sliders.sexig),
                                    ("Witty", &mut self.persona.sliders.rolig),
                                ] {
                                    let r = ui.add(egui::Slider::new(val, 0..=100).text(lbl));
                                    over_control |= r.hovered() || r.dragged() || r.is_pointer_button_down_on();
                                    changed |= r.changed();
                                }
                                if changed {
                                    let _ = self.persona.save_to(&self.persona_path);
                                }
                            }
                        }
                    });
            });

        if want_collapse {
            self.set_expanded(&ctx, false, true, ppp);
        }

        // Single unified click-and-drag ANYWHERE on the widget (short click on Sol icon/status toggles fold/expand!)
        if !self.drag.active && !over_control {
            if ctx.input(|i| i.pointer.has_pointer()) {
                ctx.set_cursor_icon(egui::CursorIcon::Grab);
            }
            if ctx.input(|i| i.pointer.primary_pressed()) {
                self.begin_win_drag(over_toggle_zone || !self.expanded);
            }
        } else if self.drag.active {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }

        if actively_dragging || self.drag.active {
            ctx.request_repaint();
        } else if self.snap.streaming || !matches!(self.snap.state, UiPillState::Idle) {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(90));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_pins_right_edge_on_right_half_and_left_edge_on_left_half() {
        let (x_collapsed, anchored) = compute_toggle_x_px(2104, false, false, 1.0, 2560);
        assert!(anchored);
        assert_eq!(x_collapsed, 2360);

        let (x_expanded, anchored2) = compute_toggle_x_px(x_collapsed, true, anchored, 1.0, 2560);
        assert!(anchored2);
        assert_eq!(x_expanded, 2104);

        let (x_left_collapsed, left_anchored) = compute_toggle_x_px(40, false, false, 1.0, 2560);
        assert!(!left_anchored);
        assert_eq!(x_left_collapsed, 40);
    }
}
