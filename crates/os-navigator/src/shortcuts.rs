//! Teachable Multi-Step Shortcuts & Live Demonstration Recorder
//! Inspired by `saadkamal/opensky` workflows (MIT) & `lymvista/DeskDive` aliases (MIT/Apache-2.0).
//! Allows the user to show Sol how to open/navigate apps once and save it as a deterministic
//! <0.5s replayable shortcut ("Spara detta som ett snabbkommando: ...").

use crate::display::{
    active_window_context, click_at, enumerate_visible_windows, focus_window_by_title,
    launch_any_windows_app, launch_steam_game, open_url_in_chrome, paste_text_with_clipboard_restore,
    send_hotkey,
};
use crate::uia_sta::scan_foreground_quick;
use anyhow::{Context, Result};
use chrono::Utc;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_MENU, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, GetWindowRect};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ShortcutStep {
    LaunchApp { app: String },
    SteamLaunch { game: String },
    OpenUrl { url: String },
    FocusWindow { title: String },
    ClickUiaOrRel {
        window_title: String,
        #[serde(default)]
        uia_name: String,
        /// Relative position inside the target window (0.0..=1.0) so replay survives window moves!
        rel_x: f32,
        rel_y: f32,
        #[serde(default)]
        abs_x: i32,
        #[serde(default)]
        abs_y: i32,
        #[serde(default)]
        double_click: bool,
    },
    Hotkey { combo: String },
    TypeText { text: String },
    WaitMs { ms: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedShortcut {
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub triggers: Vec<String>,
    pub steps: Vec<ShortcutStep>,
    pub created_at: String,
    #[serde(default)]
    pub run_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ShortcutFile {
    #[serde(default)]
    shortcuts: Vec<SavedShortcut>,
}

pub struct ShortcutTrainer {
    path: PathBuf,
    io_lock: Mutex<()>,
    recording: Arc<AtomicBool>,
    rec_session_id: Arc<AtomicU64>,
    cached_count: AtomicUsize,
    recorded_steps: Arc<Mutex<Vec<ShortcutStep>>>,
    last_executed_steps: Mutex<Vec<ShortcutStep>>,
}

impl ShortcutTrainer {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let initial_count = if path.is_file() {
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str::<ShortcutFile>(&s).ok())
                .map(|f| f.shortcuts.len())
                .unwrap_or(0)
        } else {
            0
        };
        Ok(Self {
            path,
            io_lock: Mutex::new(()),
            recording: Arc::new(AtomicBool::new(false)),
            rec_session_id: Arc::new(AtomicU64::new(0)),
            cached_count: AtomicUsize::new(initial_count),
            recorded_steps: Arc::new(Mutex::new(Vec::new())),
            last_executed_steps: Mutex::new(Vec::new()),
        })
    }

    pub fn is_recording(&self) -> bool {
        self.recording.load(Ordering::Acquire)
    }

    /// O(1) lock-free cached count so hot paths (Panic Stop, PTT, Duplex sync) never do disk I/O.
    pub fn shortcut_count(&self) -> usize {
        self.cached_count.load(Ordering::Acquire)
    }

    /// Record a step executed by Sol during a normal agent turn so the user can immediately say
    /// "Spara detta som ett snabbkommando: <namn>" right afterward!
    pub fn record_agent_step(&self, step: ShortcutStep) {
        let mut g = self.last_executed_steps.lock();
        if g.len() >= 16 {
            g.remove(0);
        }
        g.push(step);
    }

    pub fn clear_last_agent_steps(&self) {
        self.last_executed_steps.lock().clear();
    }

    pub fn snapshot_last_agent_steps(&self) -> Vec<ShortcutStep> {
        self.last_executed_steps.lock().clone()
    }

    /// Starts live Win32 demonstration recording: watches real clicks (relative to active window + UIA label)
    /// and common navigation keys (`Ctrl+K`, `Ctrl+T`, `Ctrl+L`, `Enter`, `Tab`) while ignoring Sol's own overlay!
    pub fn start_recording(&self) -> Result<String> {
        if self.recording.swap(true, Ordering::AcqRel) {
            return Ok("Spelar redan in ett snabbkommando — visa stegen och säg sedan 'spara detta som ett snabbkommando <namn>'.".into());
        }
        let my_session = self.rec_session_id.fetch_add(1, Ordering::AcqRel) + 1;
        self.recorded_steps.lock().clear();
        let rec_flag = self.recording.clone();
        let sess_id = self.rec_session_id.clone();
        let steps_buf = self.recorded_steps.clone();
        std::thread::spawn(move || {
            let mut lbtn_was_down = false;
            let mut enter_was_down = false;
            let mut tab_was_down = false;
            let mut last_event = Instant::now();
            let mut last_click_at = Instant::now() - Duration::from_secs(5);
            let mut last_click_pos = (0i32, 0i32);
            let mut last_window = String::new();
            let mut combo_cooldown = Instant::now() - Duration::from_secs(2);

            while rec_flag.load(Ordering::Acquire) && sess_id.load(Ordering::Acquire) == my_session {
                if steps_buf.lock().len() >= 24 {
                    break;
                }
                unsafe {
                    let lbtn = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
                    let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                    let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                    let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                    let enter = (GetAsyncKeyState(VK_RETURN.0 as i32) as u16 & 0x8000) != 0;
                    let tab = (GetAsyncKeyState(VK_TAB.0 as i32) as u16 & 0x8000) != 0;

                    if lbtn && !lbtn_was_down {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let fg_hwnd = GetForegroundWindow();
                        let fg = active_window_context();
                        let title_low = fg.title.trim().to_lowercase();
                        // Never record clicks on Sol's own HUD overlay!
                        if !title_low.is_empty() && title_low != "sol" {
                            let mut rect = RECT::default();
                            let (rel_x, rel_y) = if !fg_hwnd.0.is_null() && GetWindowRect(fg_hwnd, &mut rect).is_ok() {
                                let w = (rect.right - rect.left).max(1) as f32;
                                let h = (rect.bottom - rect.top).max(1) as f32;
                                (
                                    ((pt.x - rect.left) as f32 / w).clamp(0.0, 1.0),
                                    ((pt.y - rect.top) as f32 / h).clamp(0.0, 1.0),
                                )
                            } else {
                                (0.5, 0.5)
                            };

                            // Match nearest UIA control under cursor (UiControlItem.x/y are already box centers!)
                            let uia_name = scan_foreground_quick(6, 48)
                                .ok()
                                .and_then(|snap| {
                                    snap.controls
                                        .into_iter()
                                        .filter(|c| {
                                            !c.name.trim().is_empty()
                                                && c.width > 0
                                                && c.height > 0
                                                && (pt.x - c.x).abs() * 2 <= c.width
                                                && (pt.y - c.y).abs() * 2 <= c.height
                                        })
                                        .min_by_key(|c| (c.width as i64) * (c.height as i64))
                                        .map(|c| c.name)
                                })
                                .unwrap_or_default();

                            if sess_id.load(Ordering::Acquire) != my_session {
                                break;
                            }
                            let mut g = steps_buf.lock();
                            let gap_ms = last_event.elapsed().as_millis() as u64;
                            let is_dbl = last_click_at.elapsed() < Duration::from_millis(420)
                                && (pt.x - last_click_pos.0).abs() <= 8
                                && (pt.y - last_click_pos.1).abs() <= 8;
                            if is_dbl {
                                if let Some(ShortcutStep::ClickUiaOrRel { double_click, .. }) = g.last_mut() {
                                    *double_click = true;
                                }
                            } else {
                                if !last_window.eq_ignore_ascii_case(&fg.title) {
                                    g.push(ShortcutStep::FocusWindow {
                                        title: fg.title.chars().take(64).collect(),
                                    });
                                    last_window = fg.title.clone();
                                }
                                if gap_ms > 450 && !g.is_empty() {
                                    g.push(ShortcutStep::WaitMs {
                                        ms: gap_ms.clamp(250, 2500),
                                    });
                                }
                                g.push(ShortcutStep::ClickUiaOrRel {
                                    window_title: fg.title.chars().take(64).collect(),
                                    uia_name: uia_name.chars().take(64).collect(),
                                    rel_x,
                                    rel_y,
                                    abs_x: pt.x,
                                    abs_y: pt.y,
                                    double_click: false,
                                });
                            }
                            last_click_at = Instant::now();
                            last_click_pos = (pt.x, pt.y);
                            last_event = Instant::now();
                        }
                    }
                    lbtn_was_down = lbtn;

                    // Capture common keyboard navigation shortcuts (always emits FocusWindow on window change first!)
                    let mut record_key = |combo: String, last_win: &mut String| {
                        let fg = active_window_context();
                        if !fg.title.trim().is_empty() && !fg.title.eq_ignore_ascii_case("sol") {
                            let mut g = steps_buf.lock();
                            if !last_win.eq_ignore_ascii_case(&fg.title) {
                                g.push(ShortcutStep::FocusWindow {
                                    title: fg.title.chars().take(64).collect(),
                                });
                                *last_win = fg.title.clone();
                            }
                            g.push(ShortcutStep::Hotkey { combo });
                            last_event = Instant::now();
                        }
                    };
                    if enter && !enter_was_down && !ctrl && !alt {
                        record_key("enter".into(), &mut last_window);
                    }
                    enter_was_down = enter;

                    if tab && !tab_was_down && !ctrl && !alt {
                        record_key("tab".into(), &mut last_window);
                    }
                    tab_was_down = tab;

                    if ctrl && !alt && !shift && combo_cooldown.elapsed() > Duration::from_millis(350) {
                        for ch in ['K', 'T', 'L', 'F', 'N', 'W'] {
                            if (GetAsyncKeyState(ch as i32) as u16 & 0x8000) != 0 {
                                record_key(format!("ctrl+{}", ch.to_ascii_lowercase()), &mut last_window);
                                combo_cooldown = Instant::now();
                                break;
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            // Clear recording flag cleanly on 24-step cap exit (only if we are still the active session!)
            if sess_id.load(Ordering::Acquire) == my_session {
                rec_flag.store(false, Ordering::Release);
            }
        });
        Ok("Inspelning av snabbkommando startad! Visa nu stegen på skärmen och säg 'spara detta som ett snabbkommando <namn>' när du är klar.".into())
    }

    pub fn cancel_recording(&self) {
        self.rec_session_id.fetch_add(1, Ordering::AcqRel);
        self.recording.store(false, Ordering::Release);
        self.recorded_steps.lock().clear();
    }

    pub fn stop_recording_and_save(&self, name: &str, extra_triggers: Vec<String>) -> Result<SavedShortcut> {
        self.rec_session_id.fetch_add(1, Ordering::AcqRel);
        self.recording.store(false, Ordering::Release);
        std::thread::sleep(Duration::from_millis(40));
        let steps = {
            let mut g = self.recorded_steps.lock();
            std::mem::take(&mut *g)
        };
        if steps.is_empty() {
            // Fallback: if user didn't record live clicks, try saving the last executed Sol steps!
            let recent = self.snapshot_last_agent_steps();
            anyhow::ensure!(
                !recent.is_empty(),
                "Inga inspelade steg hittades — starta inspelning först eller gör ett steg som Sol ska spara."
            );
            return self.save_shortcut(name, extra_triggers, recent);
        }
        self.save_shortcut(name, extra_triggers, steps)
    }

    pub fn slugify(name: &str) -> String {
        let mut out = String::new();
        let mut prev_dash = false;
        for ch in name.trim().to_lowercase().chars() {
            let mapped = match ch {
                'å' | 'ä' => 'a',
                'ö' => 'o',
                c if c.is_ascii_alphanumeric() => c,
                _ => '-',
            };
            if mapped == '-' {
                if !prev_dash && !out.is_empty() {
                    out.push('-');
                }
                prev_dash = true;
            } else {
                out.push(mapped);
                prev_dash = false;
            }
            if out.len() >= 48 {
                break;
            }
        }
        let s = out.trim_matches('-').to_string();
        if s.is_empty() { "shortcut".into() } else { s }
    }

    pub fn save_shortcut(
        &self,
        name: &str,
        extra_triggers: Vec<String>,
        steps: Vec<ShortcutStep>,
    ) -> Result<SavedShortcut> {
        let clean_name = name.trim();
        anyhow::ensure!(!clean_name.is_empty(), "Snabbkommandot behöver ett namn");
        anyhow::ensure!(!steps.is_empty(), "Kan inte spara ett tomt snabbkommando");
        let slug = Self::slugify(clean_name);
        let mut triggers: Vec<String> = vec![clean_name.to_lowercase(), slug.replace('-', " ")];
        for t in extra_triggers {
            let tl = t.trim().to_lowercase();
            if !tl.is_empty() && !triggers.contains(&tl) {
                triggers.push(tl);
            }
        }
        let rec = SavedShortcut {
            name: clean_name.to_string(),
            slug: slug.clone(),
            triggers,
            steps,
            created_at: Utc::now().format("%Y-%m-%d %H:%M UTC").to_string(),
            run_count: 0,
        };
        let _g = self.io_lock.lock();
        let mut file = self.load_unlocked();
        file.shortcuts.retain(|s| s.slug != slug);
        file.shortcuts.push(rec.clone());
        self.save_unlocked(&file)?;
        self.cached_count.store(file.shortcuts.len(), Ordering::Release);
        Ok(rec)
    }

    pub fn list_shortcuts(&self) -> Vec<SavedShortcut> {
        let _g = self.io_lock.lock();
        let list = self.load_unlocked().shortcuts;
        self.cached_count.store(list.len(), Ordering::Release);
        list
    }

    pub fn delete_shortcut(&self, name_or_slug: &str) -> Result<bool> {
        let q = Self::slugify(name_or_slug);
        let _g = self.io_lock.lock();
        let mut file = self.load_unlocked();
        let before = file.shortcuts.len();
        file.shortcuts.retain(|s| s.slug != q && !s.name.eq_ignore_ascii_case(name_or_slug.trim()));
        if file.shortcuts.len() != before {
            self.save_unlocked(&file)?;
            self.cached_count.store(file.shortcuts.len(), Ordering::Release);
            return Ok(true);
        }
        Ok(false)
    }

    /// Match a user spoken/typed phrase to a saved shortcut deterministically.
    /// Never hijacks questions, delete/list/save commands, or arbitrary conversational substrings!
    pub fn find_matching_shortcut(&self, user_text: &str) -> Option<SavedShortcut> {
        let trimmed = user_text.trim();
        if trimmed.is_empty() || trimmed.ends_with('?') {
            return None;
        }
        let low = trimmed
            .trim_matches(|c: char| matches!(c, '.' | '!' | '?' | ','))
            .to_lowercase();
        if low.is_empty() {
            return None;
        }
        // Never hijack management commands or conversational questions!
        for block in [
            "ta bort", "radera", "delete", "remove", "lista", "list ", "spara", "save ",
            "spela in", "record ", "avbryt", "cancel", "hur ", "vad ", "varför", "har jag",
            "kan du förklara", "what ", "how ", "why ", "do i ",
        ] {
            if low.contains(block) {
                return None;
            }
        }
        let stripped = low
            .strip_prefix("kör snabbkommando ")
            .or_else(|| low.strip_prefix("kör snabbkommandot "))
            .or_else(|| low.strip_prefix("run shortcut "))
            .or_else(|| low.strip_prefix("kör "))
            .or_else(|| low.strip_prefix("run "))
            .unwrap_or(&low)
            .trim();
        let shortcuts = self.list_shortcuts();
        for sc in &shortcuts {
            if sc.slug == Self::slugify(stripped) || sc.name.eq_ignore_ascii_case(stripped) {
                return Some(sc.clone());
            }
            for tr in &sc.triggers {
                if tr == stripped {
                    return Some(sc.clone());
                }
            }
        }
        None
    }

    /// Direct lookup by exact slug, name, or trigger (used by explicit `replay_shortcut` so valid saved names
    /// like "Lista morgonmail" or "Spara rapport" are ALWAYS replayable via API or `shortcut_trainer(action="run")`!).
    pub fn find_by_slug_or_name(&self, name_or_slug: &str) -> Option<SavedShortcut> {
        let q = name_or_slug.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        let slug_q = Self::slugify(&q);
        self.list_shortcuts().into_iter().find(|sc| {
            sc.slug == slug_q
                || sc.name.eq_ignore_ascii_case(&q)
                || sc.triggers.iter().any(|t| t == &q)
        })
    }

    /// Deterministically replays a saved shortcut with UIA-first targeting, strict window focus verification,
    /// and relative-window fallback!
    pub fn replay_shortcut(&self, name_or_slug: &str, cancel: &AtomicBool) -> Result<String> {
        let sc = self
            .find_by_slug_or_name(name_or_slug)
            .or_else(|| self.find_matching_shortcut(name_or_slug))
            .with_context(|| format!("Hittade inget snabbkommando som matchar '{name_or_slug}'"))?;
        let mut log = Vec::new();
        for (idx, step) in sc.steps.iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                anyhow::bail!("Snabbkommando '{}' avbrutet av nödstopp vid steg {}", sc.name, idx + 1);
            }
            match step {
                ShortcutStep::LaunchApp { app } => {
                    log.push(launch_any_windows_app(app)?);
                }
                ShortcutStep::SteamLaunch { game } => {
                    log.push(launch_steam_game(game)?);
                }
                ShortcutStep::OpenUrl { url } => {
                    log.push(open_url_in_chrome(url)?);
                }
                ShortcutStep::FocusWindow { title } => {
                    focus_window_by_title(title).with_context(|| {
                        format!("Snabbkommando '{}' avbrutet: kunde inte fokusera fönstret '{title}'", sc.name)
                    })?;
                    std::thread::sleep(Duration::from_millis(160));
                    let fg_check = active_window_context();
                    let want_prefix: String = title.to_lowercase().chars().take(18).collect();
                    anyhow::ensure!(
                        fg_check.title.to_lowercase().contains(&want_prefix),
                        "Snabbkommando '{}' avbrutet: aktivt fönster '{}' matchar inte '{}'",
                        sc.name,
                        fg_check.title,
                        title
                    );
                    log.push(format!("Fokuserade '{title}'"));
                }
                ShortcutStep::ClickUiaOrRel {
                    window_title,
                    uia_name,
                    rel_x,
                    rel_y,
                    abs_x,
                    abs_y,
                    double_click,
                } => {
                    if !window_title.is_empty() {
                        focus_window_by_title(window_title).with_context(|| {
                            format!("Snabbkommando '{}' avbrutet: mål-fönstret '{window_title}' kunde inte fokuseras", sc.name)
                        })?;
                        std::thread::sleep(Duration::from_millis(150));
                        let fg_check = active_window_context();
                        let want_prefix: String = window_title.to_lowercase().chars().take(18).collect();
                        anyhow::ensure!(
                            fg_check.title.to_lowercase().contains(&want_prefix),
                            "Snabbkommando '{}' avbrutet: aktivt fönster '{}' matchar inte '{}'",
                            sc.name,
                            fg_check.title,
                            window_title
                        );
                    }
                    // 1. Try UIA semantic name match first (UiControlItem.x/y are already center coordinates!)
                    let mut clicked = false;
                    if !uia_name.trim().is_empty()
                        && let Ok(snap) = scan_foreground_quick(6, 56)
                        && let Some(ctrl) = snap
                            .controls
                            .into_iter()
                            .find(|c| c.name.eq_ignore_ascii_case(uia_name) || c.name.to_lowercase().contains(&uia_name.to_lowercase()))
                    {
                        let (cx, cy) = (ctrl.x, ctrl.y);
                        let _ = click_at(cx, cy, *double_click);
                        log.push(format!("UIA-klickade '{}' @({cx},{cy})", ctrl.name));
                        clicked = true;
                    }
                    // 2. Fallback: relative window geometry (matches target window first, never an unrelated foreground window!)
                    if !clicked {
                        let fg = active_window_context();
                        let target_win = enumerate_visible_windows()
                            .into_iter()
                            .find(|w| {
                                if !window_title.is_empty() {
                                    w.title.to_lowercase().contains(&window_title.to_lowercase())
                                } else {
                                    w.hwnd == fg.hwnd
                                }
                            });
                        let (cx, cy) = if let Some(w) = target_win
                            && w.width > 40
                            && w.height > 40
                        {
                            (
                                w.x + (w.width as f32 * rel_x.clamp(0.0, 1.0)).round() as i32,
                                w.y + (w.height as f32 * rel_y.clamp(0.0, 1.0)).round() as i32,
                            )
                        } else {
                            (*abs_x, *abs_y)
                        };
                        let _ = click_at(cx, cy, *double_click);
                        log.push(format!("Klickade @({cx},{cy})"));
                    }
                    std::thread::sleep(Duration::from_millis(120));
                }
                ShortcutStep::Hotkey { combo } => {
                    let _ = send_hotkey(combo);
                    std::thread::sleep(Duration::from_millis(90));
                    log.push(format!("Tangent '{combo}'"));
                }
                ShortcutStep::TypeText { text } => {
                    let _ = paste_text_with_clipboard_restore(text, true)?;
                    std::thread::sleep(Duration::from_millis(100));
                    log.push(format!("Skrev '{}'", text.chars().take(32).collect::<String>()));
                }
                ShortcutStep::WaitMs { ms } => {
                    let capped = (*ms).min(4000);
                    let deadline = Instant::now() + Duration::from_millis(capped);
                    while Instant::now() < deadline {
                        if cancel.load(Ordering::Acquire) {
                            anyhow::bail!("Snabbkommando '{}' avbrutet under väntan", sc.name);
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        }
        // Increment run count
        {
            let _g = self.io_lock.lock();
            let mut file = self.load_unlocked();
            if let Some(item) = file.shortcuts.iter_mut().find(|s| s.slug == sc.slug) {
                item.run_count += 1;
            }
            let _ = self.save_unlocked(&file);
        }
        Ok(format!(
            "Körde snabbkommando '{}' ({} steg): {}",
            sc.name,
            sc.steps.len(),
            log.join(" -> ")
        ))
    }

    fn load_unlocked(&self) -> ShortcutFile {
        if !self.path.is_file() {
            return ShortcutFile::default();
        }
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save_unlocked(&self, file: &ShortcutFile) -> Result<()> {
        let json = serde_json::to_string_pretty(file)?;
        if let Some(p) = Path::new(&self.path).parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&self.path, json)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_persist_match_and_delete() {
        let path = std::env::temp_dir().join(format!("sol_shortcuts_{}.json", uuid::Uuid::new_v4()));
        let tr = ShortcutTrainer::open(&path).unwrap();
        let saved = tr
            .save_shortcut(
                "Starta CS2 träning",
                vec!["cs träning".into()],
                vec![
                    ShortcutStep::SteamLaunch { game: "Counter-Strike 2".into() },
                    ShortcutStep::WaitMs { ms: 200 },
                ],
            )
            .unwrap();
        assert_eq!(saved.slug, "starta-cs2-traning");
        assert!(tr.find_matching_shortcut("kör cs träning").is_some());
        // Management commands & conversational questions MUST NEVER hijack into shortcut replay!
        assert!(tr.find_matching_shortcut("ta bort snabbkommandot cs träning").is_none());
        assert!(tr.find_matching_shortcut("hur funkar cs träning?").is_none());
        // Direct slug lookup ALWAYS resolves valid saved shortcuts even if name starts with "Lista" / "Spara"!
        let saved2 = tr
            .save_shortcut("Lista morgonmail", vec![], vec![ShortcutStep::WaitMs { ms: 10 }])
            .unwrap();
        assert!(tr.find_by_slug_or_name(&saved2.slug).is_some());
        assert_eq!(tr.shortcut_count(), 2);
        assert!(tr.delete_shortcut(&saved2.slug).unwrap());
        assert_eq!(tr.shortcut_count(), 1);
        assert_eq!(tr.list_shortcuts().len(), 1);
        assert!(tr.delete_shortcut("starta-cs2-traning").unwrap());
        assert_eq!(tr.shortcut_count(), 0);
        assert_eq!(tr.list_shortcuts().len(), 0);
        let _ = std::fs::remove_file(&path);
    }
}
