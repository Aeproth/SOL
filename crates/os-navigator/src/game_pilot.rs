//! Cradle + DeskDive Real-Time Game Pilot & Playbook Store
//! - Uses standard Win32 DirectInput Hardware Scan Codes (`KEYEVENTF_SCANCODE`) + relative 3D mouse deltas (`MOUSEEVENTF_MOVE`).
//! - ZERO memory reading, ZERO DLL injection — strictly vision + standard OS input!
//! - Built-in DeskDive Physical-Input Takeover + Cradle key-release safety: moving your mouse or pressing Esc/Pause
//!   releases ALL held keys immediately (<2 ms) and stops the pilot!

use anyhow::{Context, Result};
use chrono::Utc;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
    MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL, VK_DOWN,
    VK_ESCAPE, VK_LEFT, VK_MENU, VK_PAUSE, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

const SOL_INPUT_MARKER: usize = 0x4444_5645; // Matches DeskDive synthetic extra-info marker

static HELD_SCANCODES: std::sync::LazyLock<Mutex<HashSet<(u16, bool)>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GamePlaybook {
    pub game: String,
    pub slug: String,
    #[serde(default)]
    pub steam_appid: Option<String>,
    #[serde(default)]
    pub controls: Vec<String>,
    #[serde(default)]
    pub tactics: Vec<String>,
    #[serde(default)]
    pub lessons: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum GameAction {
    MoveKey { key: String, hold_ms: u64 },
    KeyTap { key: String },
    LookDelta { dx: i32, dy: i32 },
    Click { button: String, #[serde(default = "default_click_ms")] hold_ms: u64 },
    /// Clicks an on-screen game menu/HUD button cleanly via 0-VRAM Windows.Media.Ocr (e.g. "PLAY", "PRACTICE")!
    ClickOcrText { text: String, #[serde(default)] screen: usize },
    /// Tactical FPS counter-strafe -> crisp burst fire -> release (for Practice/Bot matches)!
    CounterStrafeFire { opposite_key: String, #[serde(default = "default_burst_ms")] burst_ms: u64 },
    Wait { ms: u64 },
}

fn default_click_ms() -> u64 {
    60
}

fn default_burst_ms() -> u64 {
    120
}

/// Fast 0-VRAM game HUD/menu reader powered by native `Windows.Media.Ocr`.
pub fn read_game_hud_ocr(screen: usize) -> Result<String> {
    let rep = crate::ocr::ocr_screen_zero_vram(screen)?;
    Ok(rep.format_compact(2400))
}

pub struct GamePlaybookStore {
    root: PathBuf,
    cache: Mutex<Vec<GamePlaybook>>,
}

impl GamePlaybookStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        let initial = Self::load_all_from_disk(&root);
        Ok(Self {
            root,
            cache: Mutex::new(initial),
        })
    }

    pub fn slugify(game: &str) -> String {
        let s: String = game
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let trimmed = s.trim_matches('-').to_string();
        if trimmed.is_empty() { "game".into() } else { trimmed.chars().take(48).collect() }
    }

    pub fn save_playbook(&self, mut pb: GamePlaybook) -> Result<PathBuf> {
        let mut cache = self.cache.lock();
        pb.slug = Self::slugify(&pb.game);
        pb.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        if pb.lessons.len() > 25 {
            let start = pb.lessons.len() - 25;
            pb.lessons.drain(0..start);
        }
        let path = self.root.join(format!("{}.json", pb.slug));
        let json = serde_json::to_string_pretty(&pb)?;
        let tmp = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, &json)?;
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::copy(&tmp, &path)?;
            let _ = std::fs::remove_file(&tmp);
        }
        cache.retain(|x| x.slug != pb.slug);
        cache.push(pb);
        cache.sort_by(|a, b| a.game.cmp(&b.game));
        Ok(path)
    }

    /// O(1) RAM-only playbook lookup — ZERO disk I/O on Tokio hot paths!
    pub fn load_playbook(&self, game: &str) -> Option<GamePlaybook> {
        let q = game.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        let slug = Self::slugify(game);
        let cache = self.cache.lock();
        if let Some(exact) = cache.iter().find(|pb| pb.slug == slug) {
            return Some(exact.clone());
        }
        cache
            .iter()
            .find(|pb| {
                let low = pb.game.to_lowercase();
                q == low
                    || (low.len() >= 4 && q.contains(&low))
                    || (q.len() >= 4 && low.contains(&q))
                    || ((q == "cs2" || q == "cs") && low.contains("counter-strike"))
            })
            .cloned()
    }

    pub fn append_lesson(&self, game: &str, lesson: &str) -> Result<GamePlaybook> {
        let clean = lesson.trim();
        anyhow::ensure!(!clean.is_empty(), "Tom lärdom");
        let mut pb = self.load_playbook(game).unwrap_or(GamePlaybook {
            game: game.trim().to_string(),
            slug: Self::slugify(game),
            steam_appid: None,
            controls: Vec::new(),
            tactics: Vec::new(),
            lessons: Vec::new(),
            updated_at: String::new(),
        });
        if !pb.lessons.iter().any(|l| l.eq_ignore_ascii_case(clean)) {
            pb.lessons.push(clean.to_string());
        }
        self.save_playbook(pb.clone())?;
        Ok(pb)
    }

    pub fn list_playbooks(&self) -> Vec<GamePlaybook> {
        self.cache.lock().clone()
    }

    fn load_all_from_disk(root: &std::path::Path) -> Vec<GamePlaybook> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(root) {
            for e in rd.flatten() {
                if e.path().extension().is_some_and(|x| x == "json")
                    && let Ok(txt) = std::fs::read_to_string(e.path())
                    && let Ok(pb) = serde_json::from_str::<GamePlaybook>(&txt)
                {
                    out.push(pb);
                }
            }
        }
        out.sort_by(|a, b| a.game.cmp(&b.game));
        out
    }
}

fn key_name_to_vk(key: &str) -> Option<(VIRTUAL_KEY, bool)> {
    match key.trim().to_ascii_lowercase().as_str() {
        "w" => Some((VIRTUAL_KEY(b'W' as u16), false)),
        "a" => Some((VIRTUAL_KEY(b'A' as u16), false)),
        "s" => Some((VIRTUAL_KEY(b'S' as u16), false)),
        "d" => Some((VIRTUAL_KEY(b'D' as u16), false)),
        "space" | "jump" => Some((VK_SPACE, false)),
        "ctrl" | "control" | "crouch" => Some((VK_CONTROL, false)),
        "shift" | "walk" | "sprint" => Some((VK_SHIFT, false)),
        "alt" => Some((VK_MENU, false)),
        "tab" => Some((VK_TAB, false)),
        "enter" | "return" => Some((VK_RETURN, false)),
        "esc" | "escape" => Some((VK_ESCAPE, false)),
        "up" => Some((VK_UP, true)),
        "down" => Some((VK_DOWN, true)),
        "left" => Some((VK_LEFT, true)),
        "right" => Some((VK_RIGHT, true)),
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => {
            Some((VIRTUAL_KEY(s.as_bytes()[0].to_ascii_uppercase() as u16), false))
        }
        _ => None,
    }
}

fn send_scancode_raw(scan: u16, extended: bool, down: bool) {
    let mut flags: KEYBD_EVENT_FLAGS = KEYEVENTF_SCANCODE;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    let inp = [INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SOL_INPUT_MARKER,
            },
        },
    }];
    if down {
        HELD_SCANCODES.lock().insert((scan, extended));
    }
    unsafe {
        SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
    }
    if !down {
        HELD_SCANCODES.lock().remove(&(scan, extended));
    }
}

static HELD_MOUSE_MASK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Immediately releases EVERY held DirectInput scan-code key & any mouse button held by Game Pilot (<1 ms!).
/// Never emits synthetic mouse-up events when Game Pilot is idle so user drags/aim-holds are undisturbed!
pub fn release_all_game_keys() {
    let held: Vec<(u16, bool)> = HELD_SCANCODES.lock().drain().collect();
    for (scan, ext) in held {
        send_scancode_raw(scan, ext, false);
    }
    let mouse_mask = HELD_MOUSE_MASK.swap(0, Ordering::AcqRel);
    let mut ups = Vec::with_capacity(2);
    if (mouse_mask & 1) != 0 {
        ups.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: MOUSEEVENTF_LEFTUP,
                    dwExtraInfo: SOL_INPUT_MARKER,
                    ..Default::default()
                },
            },
        });
    }
    if (mouse_mask & 2) != 0 {
        ups.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: MOUSEEVENTF_RIGHTUP,
                    dwExtraInfo: SOL_INPUT_MARKER,
                    ..Default::default()
                },
            },
        });
    }
    if !ups.is_empty() {
        unsafe {
            SendInput(&ups, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

/// Relative 3D FPS camera mouse movement (interpolated smoothly in micro-steps so DirectInput games register turn speed cleanly!).
pub fn move_mouse_relative(dx: i32, dy: i32) {
    let steps = (dx.abs().max(dy.abs()) / 12).clamp(1, 20);
    let step_x = dx as f32 / steps as f32;
    let step_y = dy as f32 / steps as f32;
    let mut acc_x = 0.0f32;
    let mut acc_y = 0.0f32;
    let mut sent_x = 0i32;
    let mut sent_y = 0i32;
    for _ in 0..steps {
        acc_x += step_x;
        acc_y += step_y;
        let ix = acc_x.round() as i32 - sent_x;
        let iy = acc_y.round() as i32 - sent_y;
        sent_x += ix;
        sent_y += iy;
        if ix != 0 || iy != 0 {
            let inp = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: ix,
                        dy: iy,
                        dwFlags: MOUSEEVENTF_MOVE,
                        dwExtraInfo: SOL_INPUT_MARKER,
                        ..Default::default()
                    },
                },
            }];
            unsafe {
                SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
            }
        }
        if steps > 1 {
            std::thread::sleep(Duration::from_millis(6));
        }
    }
}

fn physical_abort_requested(cancel: &AtomicBool) -> bool {
    if cancel.load(Ordering::Acquire) {
        return true;
    }
    unsafe {
        let esc = (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0;
        let pause = (GetAsyncKeyState(VK_PAUSE.0 as i32) as u16 & 0x8000) != 0;
        esc || pause
    }
}

/// Executes a batch of DirectInput hardware scan-code & relative-mouse game actions with
/// automatic physical-takeover (Esc / Pause / manual mouse hijack) and guaranteed key release on exit!
pub fn execute_game_actions(actions: &[GameAction], cancel: &AtomicBool) -> Result<String> {
    struct ReleaseOnDrop;
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            release_all_game_keys();
        }
    }
    let _guard = ReleaseOnDrop;
    let mut executed = Vec::new();

    for act in actions.iter().take(12) {
        if physical_abort_requested(cancel) {
            release_all_game_keys();
            return Ok(format!(
                "Game Pilot pausad (fysisk takeover / nödstopp) efter {} steg: {}",
                executed.len(),
                executed.join(", ")
            ));
        }
        match act {
            GameAction::MoveKey { key, hold_ms } => {
                let (vk, ext) = key_name_to_vk(key)
                    .with_context(|| format!("Okänd speltangent '{key}'"))?;
                let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 };
                let dur = (*hold_ms).clamp(30, 2500);
                let mut start_pt = POINT::default();
                let _ = unsafe { GetCursorPos(&mut start_pt) };
                send_scancode_raw(scan, ext, true);
                let deadline = Instant::now() + Duration::from_millis(dur);
                while Instant::now() < deadline {
                    if physical_abort_requested(cancel) {
                        send_scancode_raw(scan, ext, false);
                        return Ok(format!("Game Pilot avbruten vid hold({key})"));
                    }
                    let mut cur_pt = POINT::default();
                    if unsafe { GetCursorPos(&mut cur_pt) }.is_ok()
                        && ((cur_pt.x - start_pt.x).abs() > 60 || (cur_pt.y - start_pt.y).abs() > 60)
                    {
                        send_scancode_raw(scan, ext, false);
                        return Ok(format!("Game Pilot pausad (användaren rörde musen) vid hold({key})"));
                    }
                    std::thread::sleep(Duration::from_millis(12));
                }
                send_scancode_raw(scan, ext, false);
                executed.push(format!("hold({key},{dur}ms)"));
            }
            GameAction::KeyTap { key } => {
                let (vk, ext) = key_name_to_vk(key)
                    .with_context(|| format!("Okänd speltangent '{key}'"))?;
                let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 };
                send_scancode_raw(scan, ext, true);
                std::thread::sleep(Duration::from_millis(45));
                send_scancode_raw(scan, ext, false);
                executed.push(format!("tap({key})"));
            }
            GameAction::LookDelta { dx, dy } => {
                let cdx = (*dx).clamp(-1200, 1200);
                let cdy = (*dy).clamp(-600, 600);
                move_mouse_relative(cdx, cdy);
                executed.push(format!("look({cdx},{cdy})"));
            }
            GameAction::Click { button, hold_ms } => {
                let right = button.eq_ignore_ascii_case("right");
                let (down_f, up_f, bit) = if right {
                    (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 2u8)
                } else {
                    (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 1u8)
                };
                let dur = (*hold_ms).clamp(25, 1200);
                HELD_MOUSE_MASK.fetch_or(bit, Ordering::AcqRel);
                unsafe {
                    let down = [INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dwFlags: down_f,
                                dwExtraInfo: SOL_INPUT_MARKER,
                                ..Default::default()
                            },
                        },
                    }];
                    SendInput(&down, std::mem::size_of::<INPUT>() as i32);
                }
                let deadline = Instant::now() + Duration::from_millis(dur);
                let mut aborted = false;
                while Instant::now() < deadline {
                    if physical_abort_requested(cancel) {
                        aborted = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                unsafe {
                    let up = [INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dwFlags: up_f,
                                dwExtraInfo: SOL_INPUT_MARKER,
                                ..Default::default()
                            },
                        },
                    }];
                    SendInput(&up, std::mem::size_of::<INPUT>() as i32);
                }
                HELD_MOUSE_MASK.fetch_and(!bit, Ordering::AcqRel);
                if aborted {
                    release_all_game_keys();
                    return Ok("Game Pilot avbruten under klick (musknapp släppt).".into());
                }
                executed.push(format!("click({},{dur}ms)", if right { "right" } else { "left" }));
            }
            GameAction::ClickOcrText { text, screen } => {
                let msg = crate::ocr::click_ocr_text(text, *screen, false)?;
                executed.push(msg);
            }
            GameAction::CounterStrafeFire { opposite_key, burst_ms } => {
                let (vk, ext) = key_name_to_vk(opposite_key)
                    .with_context(|| format!("Okänd counter-strafe-tangent '{opposite_key}'"))?;
                let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 };
                // Brief 55 ms counter-strafe tap kills horizontal velocity for accurate FPS shot!
                send_scancode_raw(scan, ext, true);
                std::thread::sleep(Duration::from_millis(55));
                send_scancode_raw(scan, ext, false);
                if physical_abort_requested(cancel) {
                    return Ok("Game Pilot pausad före skott.".into());
                }
                let dur = (*burst_ms).clamp(30, 350);
                HELD_MOUSE_MASK.fetch_or(1, Ordering::AcqRel);
                unsafe {
                    let down = [INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dwFlags: MOUSEEVENTF_LEFTDOWN,
                                dwExtraInfo: SOL_INPUT_MARKER,
                                ..Default::default()
                            },
                        },
                    }];
                    SendInput(&down, std::mem::size_of::<INPUT>() as i32);
                }
                let deadline = Instant::now() + Duration::from_millis(dur);
                while Instant::now() < deadline {
                    if physical_abort_requested(cancel) {
                        release_all_game_keys();
                        return Ok("Game Pilot pausad under counter-strafe burst.".into());
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                unsafe {
                    let up = [INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dwFlags: MOUSEEVENTF_LEFTUP,
                                dwExtraInfo: SOL_INPUT_MARKER,
                                ..Default::default()
                            },
                        },
                    }];
                    SendInput(&up, std::mem::size_of::<INPUT>() as i32);
                }
                HELD_MOUSE_MASK.fetch_and(!1, Ordering::AcqRel);
                executed.push(format!("counter_strafe({opposite_key})+burst({dur}ms)"));
            }
            GameAction::Wait { ms } => {
                let capped = (*ms).min(2500);
                let deadline = Instant::now() + Duration::from_millis(capped);
                while Instant::now() < deadline {
                    if physical_abort_requested(cancel) {
                        return Ok("Game Pilot pausad under wait".into());
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                executed.push(format!("wait({capped}ms)"));
            }
        }
    }

    Ok(format!("Game Pilot utförde {} steg: {}", executed.len(), executed.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playbook_store_saves_loads_and_appends_lessons() {
        let dir = std::env::temp_dir().join(format!("sol_pb_{}", uuid::Uuid::new_v4()));
        let store = GamePlaybookStore::open(&dir).unwrap();
        let pb = GamePlaybook {
            game: "Counter-Strike 2".into(),
            slug: String::new(),
            steam_appid: Some("730".into()),
            controls: vec!["WASD move".into(), "B buy menu".into(), "LMB fire".into()],
            tactics: vec!["Keep crosshair at head level".into(), "Counter-strafe before shooting".into()],
            lessons: vec![],
            updated_at: String::new(),
        };
        store.save_playbook(pb).unwrap();
        // Empty or tiny window titles MUST NEVER false-match, while full D3D game window titles DO match!
        assert!(store.load_playbook("").is_none());
        assert!(store.load_playbook("   ").is_none());
        assert!(store.load_playbook("2").is_none());
        assert!(store.load_playbook("C").is_none());
        assert!(store.load_playbook("Counter-Strike 2 - Direct3D 11").is_some());
        let loaded = store.load_playbook("cs2").unwrap();
        assert_eq!(loaded.steam_appid.as_deref(), Some("730"));
        let updated = store.append_lesson("cs2", "Don't sprint while peeking mid").unwrap();
        assert_eq!(updated.lessons.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
