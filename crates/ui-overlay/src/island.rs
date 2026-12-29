use crate::apply_stealth_to_all_own_windows;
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
    icon_pos: Option<[f32; 2]>,
    bubble_pos: Option<[f32; 2]>,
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
    vram_total_mib: u64,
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
            vram_total_mib: 8192,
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

/// Skydive-Inspired Movable SOL Companion:
/// - Root Viewport: Refined movable Sol floating trigger pill (drag anywhere, click icon to toggle bubble)
/// - Independent Secondary Viewport: Movable Skydive streaming text bubble with live `[ Text | Voice ]` toggle,
///   `EN / SV` language pill, hybrid text input bar, and screen callout hints!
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
    icon_pos: Option<egui::Pos2>,
    bubble_pos: Option<egui::Pos2>,
    re_dock_requested: bool,
    last_layout_save: Instant,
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
                            if let Some(t) = v["vram_total_mib"].as_u64() {
                                g.vram_total_mib = t;
                            }
                            if let Some(tc) = v["gpu_temp_c"].as_u64() {
                                g.gpu_temp_c = tc as u32;
                            }
                            is_active = g.streaming
                                || !matches!(g.state, UiPillState::Idle);
                        }
                    }
                } else if let Ok(mut g) = sync_bg.lock() {
                    g.daemon_online = false;
                }
                // 55 ms fast polling during streaming/speech so Skydive text flows smoothly word-by-word!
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
            icon_pos: saved.icon_pos.map(|[x, y]| egui::pos2(x, y)),
            bubble_pos: saved.bubble_pos.map(|[x, y]| egui::pos2(x, y)),
            re_dock_requested: false,
            last_layout_save: Instant::now(),
        }
    }

    fn clean_status_label(raw: &str) -> String {
        let stripped = raw
            .trim()
            .trim_start_matches("Sol — ")
            .trim_start_matches("Sol - ")
            .trim();
        match stripped {
            "Lyssnar lokalt" | "Redo" | "Ready" => "Ready".into(),
            "Tänker..." | "Thinking..." => "Thinking".into(),
            "Streaming" => "Streaming".into(),
            "Pratar..." | "Speaking" => "Speaking".into(),
            "Lyssnar..." | "Listening" => "Listening".into(),
            "Väntar på fortsättning..." => "Listening".into(),
            "" => "Ready".into(),
            other => other.trim_end_matches("...").to_string(),
        }
    }

    pub fn launch(persona_path: PathBuf, persona: PersonaConfig) -> Result<()> {
        let workspace_root = persona_path
            .parent()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(sol_types::workspace_root);
        let saved: SavedUiLayout = std::fs::read_to_string(workspace_root.join("data").join("ui_layout.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let mut vp = egui::ViewportBuilder::default()
            .with_title("Sol")
            .with_inner_size([ICON_PILL_W, ICON_PILL_H])
            .with_min_inner_size([ICON_PILL_W, ICON_PILL_H])
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top();
        if let Some([x, y]) = saved.icon_pos {
            vp = vp.with_position([x, y]);
        } else {
            // Default neat Skydive top-center-ish anchor (user can drag anywhere immediately!)
            vp = vp.with_position([760.0, 24.0]);
        }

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

    fn save_layout_throttled(&mut self) {
        if self.last_layout_save.elapsed() < Duration::from_millis(600) {
            return;
        }
        self.last_layout_save = Instant::now();
        let data = SavedUiLayout {
            icon_pos: self.icon_pos.map(|p| [p.x, p.y]),
            bubble_pos: self.bubble_pos.map(|p| [p.x, p.y]),
        };
        if let Some(parent) = self.layout_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&data) {
            let _ = std::fs::write(&self.layout_path, json);
        }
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

    /// Bespoke Precision Geometric SOL Mark (replaces ugly pulsing orb with crisp Scandinavian solar glyph + 4-bar waveform).
    fn paint_sol_emblem(painter: &egui::Painter, center: egui::Pos2, radius: f32, state: UiPillState, accent: egui::Color32, phase: f32) {
        // Tactile matte coin base with crisp 1px rim (zero neon glow!)
        painter.circle_filled(center, radius, egui::Color32::from_rgb(24, 26, 32));
        painter.circle_stroke(center, radius, egui::Stroke::new(1.0, BORDER_HAIRLINE));

        match state {
            UiPillState::Listening | UiPillState::Speaking => {
                // Skydive crisp 4-bar audio micro-waveform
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
                // Smooth minimal orbiting arc segment on solar ring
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
                // Crisp geometric Sol emblem: solid inner sun dot + concentric ring + 8 calibrated solar ticks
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

    /// Draws subtle 6-dot drag grip indicating movable surface.
    fn paint_drag_grip(painter: &egui::Painter, rect: egui::Rect) {
        let cx = rect.center().x;
        let cy = rect.center().y;
        for row in [-1.0_f32, 0.0, 1.0] {
            for col in [-0.5_f32, 0.5] {
                painter.circle_filled(
                    egui::pos2(cx + col * 4.0, cy + row * 4.0),
                    1.0,
                    TEXT_MUTED.gamma_multiply(0.85),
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

        // Compute clean default position anchored right below the Sol Icon pill (or use user's independently dragged spot!)
        let anchor_pos = if let Some(pos) = self.bubble_pos.filter(|_| !self.re_dock_requested) {
            pos
        } else {
            let base = self.icon_pos.unwrap_or(egui::pos2(760.0, 24.0));
            let docked = egui::pos2((base.x - (BUBBLE_W - ICON_PILL_W) * 0.5).max(16.0), base.y + ICON_PILL_H + 10.0);
            self.bubble_pos = Some(docked);
            docked
        };

        let mut vp = egui::ViewportBuilder::default()
            .with_title("Sol Bubble")
            .with_inner_size([BUBBLE_W, desired_h])
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top()
            .with_position(anchor_pos);

        if self.re_dock_requested {
            vp = vp.with_position(anchor_pos);
        }

        let bubble_id = egui::ViewportId::from_hash_of("sol_skydive_bubble");
        let re_dock = self.re_dock_requested;
        self.re_dock_requested = false;

        ctx.show_viewport_immediate(bubble_id, vp, |bctx, _class| {
            Self::configure_visuals(bctx);
            if re_dock {
                bctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(anchor_pos));
            }
            bctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(BUBBLE_W, desired_h)));

            if let Some(outer) = bctx.input(|i| i.viewport().outer_rect) {
                let p = outer.min;
                if self.bubble_pos.is_none_or(|prev| prev.distance(p) > 2.0) {
                    self.bubble_pos = Some(p);
                    self.save_layout_throttled();
                }
            }

            let accent = self.accent_color();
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

                            // 1. HEADER ROW (Independent Drag Handle + Live Status + [Text | Voice] Segmented Control + Lang + Dock/Close)
                            let header_resp = ui
                                .horizontal(|ui| {
                                    let (grip_rect, grip_resp) = ui.allocate_exact_size(egui::vec2(12.0, 22.0), egui::Sense::drag());
                                    Self::paint_drag_grip(ui.painter(), grip_rect);
                                    if grip_resp.drag_started() {
                                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                                    }

                                    let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 22.0), egui::Sense::hover());
                                    ui.painter().circle_filled(dot_rect.center(), 3.2, accent);

                                    let status_txt = if self.snap.daemon_online {
                                        self.snap.status_line.as_str()
                                    } else {
                                        "Offline"
                                    };
                                    let drag_lbl = ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(format!("Sol · {status_txt}"))
                                                .color(TEXT_PRIMARY)
                                                .size(12.5)
                                                .strong(),
                                        )
                                        .sense(egui::Sense::drag()),
                                    );
                                    if drag_lbl.drag_started() {
                                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                                    }

                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        // Close bubble button
                                        if ui
                                            .add(
                                                egui::Button::new(egui::RichText::new("×").color(TEXT_SECONDARY).size(14.0))
                                                    .fill(egui::Color32::TRANSPARENT)
                                                    .stroke(egui::Stroke::NONE)
                                                    .min_size(egui::vec2(22.0, 22.0)),
                                            )
                                            .on_hover_text("Hide bubble")
                                            .clicked()
                                        {
                                            self.bubble_open = false;
                                            self.bubble_user_closed = true;
                                        }

                                        // Snap bubble back under Sol icon
                                        if ui
                                            .add(
                                                egui::Button::new(egui::RichText::new("Dock").color(TEXT_MUTED).size(11.0))
                                                    .fill(egui::Color32::TRANSPARENT)
                                                    .stroke(egui::Stroke::NONE)
                                                    .min_size(egui::vec2(34.0, 22.0)),
                                            )
                                            .on_hover_text("Snap bubble under Sol icon")
                                            .clicked()
                                        {
                                            self.re_dock_requested = true;
                                        }

                                        // Language pill (EN / SV)
                                        let lang_lbl = self.snap.active_language.to_uppercase();
                                        if ui
                                            .add(
                                                egui::Button::new(egui::RichText::new(lang_lbl).color(TEXT_SECONDARY).size(11.0))
                                                    .fill(BG_CONTROL)
                                                    .stroke(egui::Stroke::new(1.0, BORDER_HAIRLINE))
                                                    .corner_radius(egui::CornerRadius::same(7))
                                                    .min_size(egui::vec2(28.0, 22.0)),
                                            )
                                            .on_hover_text("Switch language (EN / SV)")
                                            .clicked()
                                        {
                                            self.toggle_language();
                                        }

                                        // Segmented [ Text | Voice ] toggle (right-to-left layout draws Voice first, then Text)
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
                                                if t_btn.clicked() && is_voice {
                                                    self.toggle_mode(ResponseMode::Text);
                                                }
                                            });
                                    });
                                })
                                .response;
                            if header_resp.drag_started() {
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                            }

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

                            // 3. LIVE STREAMING CONVERSATION CARD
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

                            // 4. SKYDIVE HYBRID TEXT INPUT BAR (seamless typing + voice switching)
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
                                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    self.submit_input();
                                }
                                let busy = self.snap.streaming
                                    || matches!(self.snap.state, UiPillState::Speaking | UiPillState::Thinking);
                                if busy {
                                    if ui
                                        .add(
                                            egui::Button::new(egui::RichText::new("Stop").color(TEXT_PRIMARY).size(12.0))
                                                .fill(egui::Color32::from_rgb(138, 52, 52))
                                                .corner_radius(egui::CornerRadius::same(8))
                                                .min_size(egui::vec2(54.0, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        self.trigger_stop();
                                    }
                                } else if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("Send")
                                                .color(egui::Color32::from_rgb(18, 18, 22))
                                                .size(12.0),
                                        )
                                        .fill(TEXT_PRIMARY)
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .min_size(egui::vec2(54.0, 30.0)),
                                    )
                                    .clicked()
                                {
                                    self.submit_input();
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
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(if self.show_mixer { "Hide mix" } else { "Mix" })
                                                    .color(TEXT_MUTED)
                                                    .size(10.5),
                                            )
                                            .fill(egui::Color32::TRANSPARENT)
                                            .stroke(egui::Stroke::NONE),
                                        )
                                        .clicked()
                                    {
                                        self.show_mixer = !self.show_mixer;
                                    }
                                });
                            });

                            if self.show_mixer {
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                                let mut changed = false;
                                changed |= ui.add(egui::Slider::new(&mut self.persona.sliders.behaglig, 0..=100).text("Warm")).changed();
                                changed |= ui.add(egui::Slider::new(&mut self.persona.sliders.bestamd, 0..=100).text("Direct")).changed();
                                changed |= ui.add(egui::Slider::new(&mut self.persona.sliders.flortig, 0..=100).text("Playful")).changed();
                                changed |= ui.add(egui::Slider::new(&mut self.persona.sliders.sexig, 0..=100).text("Sultry")).changed();
                                changed |= ui.add(egui::Slider::new(&mut self.persona.sliders.rolig, 0..=100).text("Witty")).changed();
                                if changed {
                                    let _ = self.persona.save_to(&self.persona_path);
                                }
                            }
                        });
                });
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

        // Auto-pop the Skydive bubble whenever a fresh reply/stream/annotation arrives!
        let new_activity = self.snap.streaming
            || self.active_annotation().is_some()
            || (!self.snap.last_reply.is_empty() && self.snap.last_reply != self.last_seen_reply);
        if new_activity {
            self.last_seen_reply = self.snap.last_reply.clone();
            if !self.bubble_open && !self.bubble_user_closed {
                self.bubble_open = true;
            } else if self.snap.streaming || self.active_annotation().is_some() {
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

        // Persist user-dragged Sol Icon position automatically
        if let Some(outer) = ctx.input(|i| i.viewport().outer_rect) {
            let p = outer.min;
            if self.icon_pos.is_none_or(|prev| prev.distance(p) > 2.0) {
                self.icon_pos = Some(p);
                self.save_layout_throttled();
            }
        }

        let dt = self.last_frame.elapsed().as_secs_f32().min(0.1);
        self.last_frame = Instant::now();
        self.phase += dt;

        let accent = self.accent_color();

        // ROOT VIEWPORT: Compact Movable SOL Trigger Pill (Skydive-grade hardware polish)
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

                            // Clickable + Draggable bespoke geometric Sol emblem
                            let (orb_rect, orb_resp) =
                                ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::click_and_drag());
                            Self::paint_sol_emblem(
                                ui.painter(),
                                orb_rect.center(),
                                15.5,
                                self.snap.state,
                                accent,
                                self.phase,
                            );
                            if orb_resp.drag_started() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                            } else if orb_resp.clicked() {
                                self.bubble_open = !self.bubble_open;
                                self.bubble_user_closed = !self.bubble_open;
                            }

                            // Center label acts as effortless drag handle + click-to-toggle
                            let lbl_resp = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&self.snap.status_line)
                                        .color(TEXT_PRIMARY)
                                        .size(12.5),
                                )
                                .sense(egui::Sense::click_and_drag()),
                            );
                            if lbl_resp.drag_started() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                            } else if lbl_resp.clicked() {
                                self.bubble_open = !self.bubble_open;
                                self.bubble_user_closed = !self.bubble_open;
                            }

                            // Right-aligned quick Text / Voice pill switch right on the trigger icon!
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

        // INDEPENDENT MOVABLE SKYDIVE TEXT BUBBLE VIEWPORT
        if self.bubble_open {
            self.render_skydive_bubble(&ctx);
        }

        // Smooth 60 FPS repaint when animating waveform/thinking, calm 120 ms tick when idle (low GPU/CPU!)
        if self.snap.streaming || !matches!(self.snap.state, UiPillState::Idle) {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }
}
