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
const BG_SURFACE: egui::Color32 = egui::Color32::from_rgba_premultiplied(16, 17, 21, 242);
const BG_RAISED: egui::Color32 = egui::Color32::from_rgba_premultiplied(24, 26, 32, 246);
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

const ICON_PILL_W: f32 = 164.0;
const ICON_PILL_H: f32 = 48.0;
const BUBBLE_W: f32 = 408.0;
const BUBBLE_H_COMPACT: f32 = 248.0;
const BUBBLE_H_MIXER: f32 = 388.0;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SavedUiLayout {
    icon_px: Option<[i32; 2]>,
    bubble_px: Option<[i32; 2]>,
}

/// Hardware-locked 1:1 Win32 window drag tracker (works anywhere on Pill or Bubble without fighting egui!).
#[derive(Debug, Clone, Copy, Default)]
struct WinDragTracker {
    active: bool,
    is_bubble: bool,
    hwnd: isize,
    start_cursor: [i32; 2],
    start_win: [i32; 2],
    moved: bool,
    toggle_bubble_on_click: bool,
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

fn default_corner_positions() -> ([i32; 2], [i32; 2]) {
    let sw = primary_screen_width_px();
    let icon_x = (sw - 204).max(24);
    let icon_y = 24;
    let bubble_x = (sw - 444).max(16);
    let bubble_y = 84;
    ([icon_x, icon_y], [bubble_x, bubble_y])
}

/// Skydive-Inspired Movable SOL Companion:
/// - Both the Sol Icon Pill AND the Skydive Text Bubble can be clicked-and-dragged from ANY empty/card/header area
///   using direct 1:1 Win32 `GetCursorPos` + `SetWindowPos` tracking (zero snapping back, zero modal freeze!).
pub struct SolDynamicIslandApp {
    workspace_root: PathBuf,
    layout_path: PathBuf,
    persona_path: PathBuf,
    persona: PersonaConfig,
    live_sync: Arc<Mutex<LiveUiSnapshot>>,
    snap: LiveUiSnapshot,
    bubble_open: bool,
    bubble_user_closed: bool,
    show_mixer: bool,
    input_draft: String,
    last_seen_reply: String,
    last_stealth_check: Instant,
    stealth_windows_applied: usize,
    last_frame: Instant,
    phase: f32,
    icon_hwnd: isize,
    bubble_hwnd: isize,
    icon_px: [i32; 2],
    bubble_px: [i32; 2],
    icon_positioned_once: bool,
    bubble_positioned_once: bool,
    last_sent_bubble_h: f32,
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
        let (def_icon, def_bubble) = default_corner_positions();

        let live_sync = Arc::new(Mutex::new(LiveUiSnapshot::default()));
        let sync_bg = live_sync.clone();
        std::thread::spawn(move || {
            loop {
                let mut is_active = false;
                if let Ok(mut stream) = TcpStream::connect_timeout(
                    &"127.0.0.1:8080".parse().unwrap(),
                    Duration::from_millis(120),
                ) {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(160)));
                    let req = b"GET /api/ui-state HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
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
                            is_active = g.streaming || !matches!(g.state, UiPillState::Idle);
                        }
                    }
                } else if let Ok(mut g) = sync_bg.lock() {
                    g.daemon_online = false;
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
            bubble_open: true,
            bubble_user_closed: false,
            show_mixer: false,
            input_draft: String::new(),
            last_seen_reply: String::new(),
            last_stealth_check: Instant::now() - Duration::from_secs(10),
            stealth_windows_applied: 0,
            last_frame: Instant::now(),
            phase: 0.0,
            icon_hwnd: 0,
            bubble_hwnd: 0,
            icon_px: saved.icon_px.unwrap_or(def_icon),
            bubble_px: saved.bubble_px.unwrap_or(def_bubble),
            icon_positioned_once: false,
            bubble_positioned_once: false,
            last_sent_bubble_h: 0.0,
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
        let (def_icon, _) = default_corner_positions();
        let vp = egui::ViewportBuilder::default()
            .with_title("Sol")
            .with_inner_size([ICON_PILL_W, ICON_PILL_H])
            .with_min_inner_size([ICON_PILL_W, ICON_PILL_H])
            .with_position([def_icon[0] as f32, def_icon[1] as f32])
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
            icon_px: Some(self.icon_px),
            bubble_px: Some(self.bubble_px),
        };
        if let Some(parent) = self.layout_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&data) {
            let _ = std::fs::write(&self.layout_path, json);
        }
    }

    fn begin_win_drag(&mut self, is_bubble: bool, toggle_bubble_on_click: bool) {
        let hwnd = if is_bubble {
            if !is_valid_window(self.bubble_hwnd) {
                self.bubble_hwnd = find_own_window_by_title("Sol Bubble");
            }
            self.bubble_hwnd
        } else {
            if !is_valid_window(self.icon_hwnd) {
                self.icon_hwnd = find_own_window_by_title("Sol");
            }
            self.icon_hwnd
        };
        if hwnd == 0 {
            return;
        }
        if let (Some((cur, _)), Some(win_xy)) = (get_cursor_and_lbutton(), get_window_top_left_px(hwnd)) {
            self.drag = WinDragTracker {
                active: true,
                is_bubble,
                hwnd,
                start_cursor: cur,
                start_win: win_xy,
                moved: false,
                toggle_bubble_on_click,
            };
        }
    }

    /// Runs every frame: tracks hardware cursor in physical screen pixels and moves the dragged HWND 1:1 via `SetWindowPos`!
    fn step_win_drag(&mut self) -> bool {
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
            if self.drag.is_bubble {
                self.bubble_px = [nx, ny];
            } else {
                self.icon_px = [nx, ny];
            }
        }
        if !lbutton_down {
            let finished = self.drag;
            self.drag.active = false;
            if finished.moved {
                self.save_layout_now();
            } else if finished.toggle_bubble_on_click {
                self.bubble_open = !self.bubble_open;
                self.bubble_user_closed = !self.bubble_open;
                if self.bubble_open {
                    self.bubble_positioned_once = false;
                    self.last_sent_bubble_h = 0.0;
                }
            }
            return false;
        }
        true
    }

    fn snap_bubble_under_icon(&mut self) {
        if is_valid_window(self.icon_hwnd)
            && let Some(ixy) = get_window_top_left_px(self.icon_hwnd)
        {
            self.icon_px = ixy;
        }
        let sw = primary_screen_width_px();
        let bx = (self.icon_px[0] - 122).clamp(12, (sw - 420).max(12));
        let by = (self.icon_px[1] + 58).max(12);
        self.bubble_px = [bx, by];
        if !is_valid_window(self.bubble_hwnd) {
            self.bubble_hwnd = find_own_window_by_title("Sol Bubble");
        }
        if self.bubble_hwnd != 0 {
            move_window_px(self.bubble_hwnd, bx, by);
        }
        self.save_layout_now();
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
            _ => {
                if self.snap.response_mode == ResponseMode::Voice {
                    ACCENT_SOLAR
                } else {
                    TEXT_PRIMARY
                }
            }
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

    fn paint_drag_grip(painter: &egui::Painter, rect: egui::Rect) {
        let cx = rect.center().x;
        let cy = rect.center().y;
        for row in [-1.0_f32, 0.0, 1.0] {
            for col in [-0.5_f32, 0.5] {
                painter.circle_filled(
                    egui::pos2(cx + col * 4.0, cy + row * 4.0),
                    1.1,
                    TEXT_SECONDARY.gamma_multiply(0.75),
                );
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
        self.bubble_open = true;
        self.bubble_user_closed = false;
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

    fn render_skydive_bubble(&mut self, ctx: &egui::Context) {
        let desired_h = if self.show_mixer {
            BUBBLE_H_MIXER
        } else if self.active_annotation().is_some() {
            BUBBLE_H_COMPACT + 76.0
        } else {
            BUBBLE_H_COMPACT
        };

        // IMPORTANT: NEVER pass `.with_position(...)` every frame — that fights user dragging!
        let vp = egui::ViewportBuilder::default()
            .with_title("Sol Bubble")
            .with_inner_size([BUBBLE_W, desired_h])
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top();

        let bubble_id = egui::ViewportId::from_hash_of("sol_skydive_bubble");
        ctx.show_viewport_immediate(bubble_id, vp, |bctx, _class| {
            Self::configure_visuals(bctx);
            if self.drag.active && self.step_win_drag() {
                bctx.request_repaint();
            }

            // Position bubble ONCE on open at saved physical pixel coordinates (never fighting live mouse drags!)
            if !self.bubble_positioned_once {
                if !is_valid_window(self.bubble_hwnd) {
                    self.bubble_hwnd = find_own_window_by_title("Sol Bubble");
                }
                if self.bubble_hwnd != 0 {
                    move_window_px(self.bubble_hwnd, self.bubble_px[0], self.bubble_px[1]);
                    self.bubble_positioned_once = true;
                }
            }
            if (self.last_sent_bubble_h - desired_h).abs() > 0.5 {
                bctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(BUBBLE_W, desired_h)));
                self.last_sent_bubble_h = desired_h;
            }

            let accent = self.accent_color();
            let mut over_interactive_control = false;
            let mut dock_clicked = false;

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(egui::Color32::TRANSPARENT))
                .show(bctx, |ui| {
                    egui::Frame::NONE
                        .fill(BG_SURFACE)
                        .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                        .corner_radius(egui::CornerRadius::same(16))
                        .inner_margin(egui::Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.set_min_size(egui::vec2(BUBBLE_W - 28.0, desired_h - 24.0));

                            // 1. HEADER ROW
                            ui.horizontal(|ui| {
                                let (grip_rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 22.0), egui::Sense::hover());
                                Self::paint_drag_grip(ui.painter(), grip_rect);

                                let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 22.0), egui::Sense::hover());
                                ui.painter().circle_filled(dot_rect.center(), 3.2, accent);

                                let status_txt = if self.snap.daemon_online {
                                    self.snap.status_line.as_str()
                                } else {
                                    "Offline"
                                };
                                ui.label(
                                    egui::RichText::new(format!("Sol · {status_txt}"))
                                        .color(TEXT_PRIMARY)
                                        .size(12.5)
                                        .strong(),
                                );

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let close_btn = ui
                                        .add(
                                            egui::Button::new(egui::RichText::new("×").color(TEXT_SECONDARY).size(14.0))
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE)
                                                .min_size(egui::vec2(22.0, 22.0)),
                                        )
                                        .on_hover_text("Hide bubble (click Sol icon to reopen)");
                                    over_interactive_control |= close_btn.hovered() || close_btn.is_pointer_button_down_on();
                                    if close_btn.clicked() {
                                        self.bubble_open = false;
                                        self.bubble_user_closed = true;
                                        self.bubble_hwnd = 0;
                                    }

                                    let dock_btn = ui
                                        .add(
                                            egui::Button::new(egui::RichText::new("Dock").color(TEXT_MUTED).size(11.0))
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE)
                                                .min_size(egui::vec2(34.0, 22.0)),
                                        )
                                        .on_hover_text("Snap bubble under Sol icon");
                                    over_interactive_control |= dock_btn.hovered() || dock_btn.is_pointer_button_down_on();
                                    if dock_btn.clicked() {
                                        dock_clicked = true;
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
                                    over_interactive_control |= lang_btn.hovered() || lang_btn.is_pointer_button_down_on();
                                    if lang_btn.clicked() {
                                        self.toggle_language();
                                    }

                                    let is_voice = self.snap.response_mode == ResponseMode::Voice;
                                    egui::Frame::NONE
                                        .fill(BG_RAISED)
                                        .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .inner_margin(egui::Margin::same(2))
                                        .show(ui, |ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            let v_btn = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Voice")
                                                            .color(if is_voice { egui::Color32::from_rgb(18, 18, 22) } else { TEXT_SECONDARY })
                                                            .size(11.0),
                                                    )
                                                    .fill(if is_voice { ACCENT_SOLAR } else { egui::Color32::TRANSPARENT })
                                                    .stroke(egui::Stroke::NONE)
                                                    .corner_radius(egui::CornerRadius::same(6))
                                                    .min_size(egui::vec2(44.0, 20.0)),
                                                )
                                                .on_hover_text("Direct Gemini Voice");
                                            over_interactive_control |= v_btn.hovered() || v_btn.is_pointer_button_down_on();
                                            if v_btn.clicked() && !is_voice {
                                                self.toggle_mode(ResponseMode::Voice);
                                            }
                                            let t_btn = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Text")
                                                            .color(if !is_voice { TEXT_PRIMARY } else { TEXT_SECONDARY })
                                                            .size(11.0),
                                                    )
                                                    .fill(if !is_voice { BG_CONTROL_ACTIVE } else { egui::Color32::TRANSPARENT })
                                                    .stroke(egui::Stroke::NONE)
                                                    .corner_radius(egui::CornerRadius::same(6))
                                                    .min_size(egui::vec2(40.0, 20.0)),
                                                )
                                                .on_hover_text("Instant Skydive text");
                                            over_interactive_control |= t_btn.hovered() || t_btn.is_pointer_button_down_on();
                                            if t_btn.clicked() && is_voice {
                                                self.toggle_mode(ResponseMode::Text);
                                            }
                                        });
                                });
                            });

                            ui.add_space(8.0);

                            // 2. SKYDIVE LIVE PEDAGOGICAL CALLOUT (when active)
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

                            // 3. LIVE STREAMING CONVERSATION CARD (also click-and-draggable directly!)
                            egui::Frame::NONE
                                .fill(BG_RAISED)
                                .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(egui::CornerRadius::same(12))
                                .inner_margin(egui::Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.set_min_width(BUBBLE_W - 52.0);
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

                            // 4. SKYDIVE HYBRID TEXT INPUT BAR
                            ui.horizontal(|ui| {
                                let edit = ui.add(
                                    egui::TextEdit::singleline(&mut self.input_draft)
                                        .hint_text(if self.snap.active_language == "sv" {
                                            "Skriv till Sol..."
                                        } else {
                                            "Ask Sol..."
                                        })
                                        .desired_width(BUBBLE_W - 118.0)
                                        .margin(egui::Margin::symmetric(10, 7)),
                                );
                                over_interactive_control |= edit.hovered() || edit.has_focus() || edit.is_pointer_button_down_on();
                                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    self.submit_input();
                                }
                                let busy = self.snap.streaming
                                    || matches!(self.snap.state, UiPillState::Speaking | UiPillState::Thinking);
                                if busy {
                                    let stop_btn = ui.add(
                                        egui::Button::new(egui::RichText::new("Stop").color(TEXT_PRIMARY).size(12.0))
                                            .fill(egui::Color32::from_rgb(138, 52, 52))
                                            .corner_radius(egui::CornerRadius::same(8))
                                            .min_size(egui::vec2(54.0, 30.0)),
                                    );
                                    over_interactive_control |= stop_btn.hovered() || stop_btn.is_pointer_button_down_on();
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
                                    over_interactive_control |= send_btn.hovered() || send_btn.is_pointer_button_down_on();
                                    if send_btn.clicked() {
                                        self.submit_input();
                                    }
                                }
                            });

                            ui.add_space(6.0);

                            // 5. QUIET TELEMETRY FOOTER + OPTIONAL PERSONALITY MIXER
                            ui.horizontal(|ui| {
                                let mode_note = if self.snap.response_mode == ResponseMode::Voice {
                                    format!("Gemini Voice ({})", self.snap.gemini_voice)
                                } else {
                                    "Skydive Text".into()
                                };
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{mode_note} · {} MiB · {}°C",
                                        self.snap.vram_used_mib, self.snap.gpu_temp_c
                                    ))
                                    .color(TEXT_MUTED)
                                    .monospace()
                                    .size(10.5),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let mix_btn = ui.add(
                                        egui::Button::new(
                                            egui::RichText::new(if self.show_mixer { "Hide mix" } else { "Mix" })
                                                .color(TEXT_MUTED)
                                                .size(10.5),
                                        )
                                        .fill(egui::Color32::TRANSPARENT)
                                        .stroke(egui::Stroke::NONE),
                                    );
                                    over_interactive_control |= mix_btn.hovered() || mix_btn.is_pointer_button_down_on();
                                    if mix_btn.clicked() {
                                        self.show_mixer = !self.show_mixer;
                                    }
                                });
                            });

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
                                    over_interactive_control |= r.hovered() || r.dragged() || r.is_pointer_button_down_on();
                                    changed |= r.changed();
                                }
                                if changed {
                                    let _ = self.persona.save_to(&self.persona_path);
                                }
                            }
                        });
                });

            if dock_clicked {
                self.snap_bubble_under_icon();
            }

            // Effortless click-and-drag ANYWHERE on the Bubble (header, card, reply area, background, footer)!
            if !self.drag.active && !over_interactive_control {
                if bctx.input(|i| i.pointer.has_pointer()) {
                    bctx.set_cursor_icon(egui::CursorIcon::Grab);
                }
                if bctx.input(|i| i.pointer.primary_pressed()) {
                    self.begin_win_drag(true, false);
                }
            } else if self.drag.active && self.drag.is_bubble {
                bctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        });
    }
}

impl eframe::App for SolDynamicIslandApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Ok(s) = self.live_sync.lock() {
            self.snap = s.clone();
        }

        // Position root Sol Icon Pill ONCE at saved physical pixel coordinates (top-right corner by default!)
        if !self.icon_positioned_once {
            if !is_valid_window(self.icon_hwnd) {
                self.icon_hwnd = find_own_window_by_title("Sol");
            }
            if self.icon_hwnd != 0 {
                move_window_px(self.icon_hwnd, self.icon_px[0], self.icon_px[1]);
                self.icon_positioned_once = true;
            }
        }

        // Step active Win32 1:1 hardware drag for whichever window (Icon or Bubble) the user is holding!
        let actively_dragging = self.step_win_drag();

        // Auto-pop the Skydive bubble whenever a fresh reply/stream/annotation arrives
        let new_activity = self.snap.streaming
            || self.active_annotation().is_some()
            || (!self.snap.last_reply.is_empty() && self.snap.last_reply != self.last_seen_reply);
        if new_activity {
            self.last_seen_reply = self.snap.last_reply.clone();
            if !self.bubble_open && !self.bubble_user_closed {
                self.bubble_open = true;
                self.bubble_positioned_once = false;
            } else if self.snap.streaming || self.active_annotation().is_some() {
                if !self.bubble_open {
                    self.bubble_positioned_once = false;
                }
                self.bubble_open = true;
                self.bubble_user_closed = false;
            }
        }

        // Apply WDA_EXCLUDEFROMCAPTURE stealth to BOTH floating viewports (Icon + Bubble)
        let target_wins = if self.bubble_open { 2 } else { 1 };
        if self.stealth_windows_applied < target_wins
            && self.last_stealth_check.elapsed() > Duration::from_millis(600)
        {
            self.last_stealth_check = Instant::now();
            self.stealth_windows_applied = apply_stealth_to_all_own_windows();
        }

        let dt = self.last_frame.elapsed().as_secs_f32().min(0.1);
        self.last_frame = Instant::now();
        self.phase += dt;

        let accent = self.accent_color();
        let mut over_pill_button = false;

        // ROOT VIEWPORT: Compact Movable SOL Trigger Pill (click anywhere to toggle bubble, drag anywhere to move!)
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::TRANSPARENT))
            .show(ui, |ui| {
                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                    .corner_radius(egui::CornerRadius::same(24))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(ICON_PILL_W - 16.0, ICON_PILL_H - 12.0));
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;

                            let (orb_rect, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                            Self::paint_sol_emblem(
                                ui.painter(),
                                orb_rect.center(),
                                15.5,
                                self.snap.state,
                                accent,
                                self.phase,
                            );

                            ui.label(
                                egui::RichText::new(&self.snap.status_line)
                                    .color(TEXT_PRIMARY)
                                    .size(12.5),
                            );

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let is_voice = self.snap.response_mode == ResponseMode::Voice;
                                let chip_txt = if is_voice { "Voice" } else { "Text" };
                                let btn = ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(chip_txt)
                                                .color(if is_voice {
                                                    egui::Color32::from_rgb(18, 18, 22)
                                                } else {
                                                    TEXT_SECONDARY
                                                })
                                                .size(11.0),
                                        )
                                        .fill(if is_voice { ACCENT_SOLAR } else { BG_CONTROL })
                                        .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                        .corner_radius(egui::CornerRadius::same(12))
                                        .min_size(egui::vec2(44.0, 24.0)),
                                    )
                                    .on_hover_text("Toggle Skydive Text / Gemini Voice");
                                over_pill_button |= btn.hovered() || btn.is_pointer_button_down_on();
                                if btn.clicked() {
                                    self.toggle_mode(if is_voice {
                                        ResponseMode::Text
                                    } else {
                                        ResponseMode::Voice
                                    });
                                }
                            });
                        });
                    });
            });

        // Effortless click-and-drag ANYWHERE on the Sol Icon Pill (short click toggles bubble, drag >=3px moves pill 1:1!)
        if !self.drag.active && !over_pill_button {
            if ctx.input(|i| i.pointer.has_pointer()) {
                ctx.set_cursor_icon(egui::CursorIcon::Grab);
            }
            if ctx.input(|i| i.pointer.primary_pressed()) {
                self.begin_win_drag(false, true);
            }
        } else if self.drag.active && !self.drag.is_bubble {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }

        // INDEPENDENT MOVABLE SKYDIVE TEXT BUBBLE VIEWPORT
        if self.bubble_open {
            self.render_skydive_bubble(&ctx);
        } else {
            self.bubble_positioned_once = false;
            self.last_sent_bubble_h = 0.0;
        }

        // Continuous full-rate repaint while dragging so movement is 120+ Hz silky smooth!
        if actively_dragging || self.drag.active {
            ctx.request_repaint();
        } else if self.snap.streaming || !matches!(self.snap.state, UiPillState::Idle) {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(90));
        }
    }
}
