//! Privacy-Filtered RAM-Only Clipboard Ring (`Raycast AI` gem)
//! + Local `Dayflow`-Style Window Activity Time Tracker (0 cloud, 0 screenshots, 0 keylogging!)

use crate::display::{active_window_context, process_image_basename};
use chrono::Local;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

const CF_UNICODETEXT_FMT: u32 = 13;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardEntry {
    pub text: String,
    pub source_app: String,
    pub captured_at: String,
}

pub struct ClipboardRing {
    items: Mutex<VecDeque<ClipboardEntry>>,
    max_items: usize,
    last_seq: AtomicU64,
}

fn is_password_manager_name(name: &str) -> bool {
    let low = name.to_lowercase();
    low.contains("1password")
        || low.contains("bitwarden")
        || low.contains("keepass")
        || low.contains("lastpass")
        || low.contains("dashlane")
        || low.contains("protonpass")
        || low.contains("proton pass")
        || low.contains("password")
        || low.contains("lösenord")
        || low.contains("vault")
        || low.contains("bankid")
}

fn has_long_digit_secret(text: &str) -> bool {
    let mut digits = 0usize;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            digits += 1;
            if digits >= 10 {
                return true;
            }
        } else if ch != '-' && ch != ' ' && ch != '+' {
            digits = 0;
        }
    }
    false
}

fn has_kv_or_otp_secret(low: &str) -> bool {
    // Catch both `key=val` / `key:val` AND spaced TOML/JSON `key = "val"` / `"key": "val"`!
    let compact: String = low.chars().filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'').collect();
    for key in [
        "password=", "password:", "passwd=", "passwd:", "lösenord=", "lösenord:",
        "token=", "token:", "secret=", "secret:", "api_key=", "api_key:", "apikey=", "apikey:",
        "pin=", "pin:",
    ] {
        if compact.contains(key) {
            return true;
        }
    }
    // Catch 4-8 digit OTP / PIN / BankID phrases (e.g. "engångskod 847291", "PIN-kod 1234", "BankID-kod: 482910")
    let tokens: Vec<&str> = low
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|s| !s.is_empty())
        .collect();
    for (i, tok) in tokens.iter().enumerate() {
        let is_otp_lbl = matches!(
            *tok,
            "otp" | "engångskod" | "verifieringskod" | "pin-kod" | "pinkod" | "bankid-kod" | "bankid"
        ) || (*tok == "verification" && tokens.get(i + 1) == Some(&"code"))
            || (*tok == "security" && tokens.get(i + 1) == Some(&"code"));
        if is_otp_lbl {
            for next in tokens.iter().skip(i + 1).take(3) {
                if (4..=8).contains(&next.len()) && next.chars().all(|c| c.is_ascii_digit()) {
                    return true;
                }
            }
        }
    }
    false
}

fn looks_like_secret_or_password(text: &str, source_app: &str) -> bool {
    if is_password_manager_name(source_app) {
        return true;
    }
    let t = text.trim();
    if t == "__SOL_OAV_SENTINEL__" {
        return true;
    }
    let low = t.to_lowercase();
    t.contains("AIza")
        || t.contains("sk-ant-")
        || t.contains("sk-")
        || t.contains("ghp_")
        || t.contains("gho_")
        || t.contains("ghu_")
        || t.contains("ghs_")
        || t.contains("github_pat_")
        || t.contains("AKIA")
        || t.contains("-----BEGIN ")
        || low.contains("bearer ")
        || t.contains("eyJ")
        || has_kv_or_otp_secret(&low)
        || has_long_digit_secret(t)
}

/// MUST be called while the caller holds `OpenClipboard(None)`!
/// Returns true if the clipboard owner is a password manager OR any Windows privacy exclusion format is set.
pub(crate) unsafe fn clipboard_is_excluded_locked() -> bool {
    unsafe {
        if let Ok(owner) = GetClipboardOwner()
            && !owner.0.is_null()
        {
            let mut pid = 0u32;
            GetWindowThreadProcessId(owner, Some(&mut pid));
            if let Some(img) = process_image_basename(pid)
                && is_password_manager_name(&img)
            {
                return true;
            }
        }
        for fmt_name in [
            "ExcludeClipboardContentFromMonitorProcessing\0",
            "Clipboard Viewer Ignore\0",
        ] {
            let wide: Vec<u16> = fmt_name.encode_utf16().collect();
            let fmt = RegisterClipboardFormatW(PCWSTR(wide.as_ptr()));
            if fmt != 0 && IsClipboardFormatAvailable(fmt).is_ok() {
                return true;
            }
        }
        let hist_w: Vec<u16> = "CanIncludeInClipboardHistory\0".encode_utf16().collect();
        let hist_fmt = RegisterClipboardFormatW(PCWSTR(hist_w.as_ptr()));
        if hist_fmt != 0 && IsClipboardFormatAvailable(hist_fmt).is_ok() {
            // Fail-closed: if CanIncludeInClipboardHistory is present, we MUST read a non-zero DWORD to allow!
            let Ok(h) = GetClipboardData(hist_fmt) else {
                return true;
            };
            let hg = HGLOBAL(h.0);
            if GlobalSize(hg) < 4 {
                return true;
            }
            let ptr = GlobalLock(hg) as *const u32;
            if ptr.is_null() {
                return true;
            }
            let allowed = *ptr != 0;
            let _ = GlobalUnlock(hg);
            if !allowed {
                return true;
            }
        }
        false
    }
}

enum ClipboardRead {
    Busy,
    BlockedOrEmpty,
    Text(String),
}

/// Atomically verifies clipboard owner + OS privacy formats AND reads `CF_UNICODETEXT`
/// inside a SINGLE `OpenClipboard`/`CloseClipboard` critical section (eliminates TOCTOU & fail-open races!).
fn read_safe_clipboard_text_atomic() -> ClipboardRead {
    struct CloseGuard;
    impl Drop for CloseGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }
    unsafe {
        if OpenClipboard(None).is_err() {
            return ClipboardRead::Busy;
        }
        let _guard = CloseGuard;
        if clipboard_is_excluded_locked() {
            return ClipboardRead::BlockedOrEmpty;
        }

        // Read CF_UNICODETEXT inside the EXACT same OpenClipboard critical section!
        let Ok(handle) = GetClipboardData(CF_UNICODETEXT_FMT) else {
            return ClipboardRead::BlockedOrEmpty;
        };
        let hglobal = HGLOBAL(handle.0);
        let max_u16 = (GlobalSize(hglobal) / 2).min(262_144);
        if max_u16 == 0 {
            return ClipboardRead::BlockedOrEmpty;
        }
        let ptr = GlobalLock(hglobal) as *const u16;
        if ptr.is_null() {
            return ClipboardRead::BlockedOrEmpty;
        }
        let mut len = 0usize;
        while len < max_u16 && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(hglobal);
        ClipboardRead::Text(text)
    }
}

impl ClipboardRing {
    pub fn new(max_items: usize) -> Self {
        Self {
            items: Mutex::new(VecDeque::with_capacity(max_items)),
            max_items: max_items.max(1),
            last_seq: AtomicU64::new(u64::MAX),
        }
    }

    /// Lock-free sequence-number precheck + single-lock atomic privacy-checked read!
    /// Only advances `last_seq` once `OpenClipboard` succeeds so transient contention never drops copied text.
    pub fn poll_once(&self) {
        let seq = unsafe { GetClipboardSequenceNumber() } as u64;
        if self.last_seq.load(Ordering::Acquire) == seq {
            return;
        }
        match read_safe_clipboard_text_atomic() {
            ClipboardRead::Busy => {}
            ClipboardRead::BlockedOrEmpty => {
                self.last_seq.store(seq, Ordering::Release);
            }
            ClipboardRead::Text(raw) => {
                self.last_seq.store(seq, Ordering::Release);
                let fg = active_window_context();
                self.push_if_new(&raw, &fg.title);
            }
        }
    }

    pub fn push_if_new(&self, raw: &str, source_app: &str) {
        let clean = raw.trim();
        if clean.is_empty() || clean.len() > 8000 || looks_like_secret_or_password(clean, source_app) {
            return;
        }
        let clipped: String = clean.chars().take(4000).collect();
        let mut g = self.items.lock();
        if g.front().is_some_and(|f| f.text == clipped) {
            return;
        }
        g.retain(|e| e.text != clipped);
        g.push_front(ClipboardEntry {
            text: clipped,
            source_app: source_app.trim().chars().take(64).collect(),
            captured_at: Local::now().format("%H:%M:%S").to_string(),
        });
        while g.len() > self.max_items {
            g.pop_back();
        }
    }

    pub fn latest(&self) -> Option<ClipboardEntry> {
        self.poll_once();
        self.items.lock().front().cloned()
    }

    pub fn history(&self, limit: usize) -> Vec<ClipboardEntry> {
        self.poll_once();
        self.items.lock().iter().take(limit.clamp(1, self.max_items)).cloned().collect()
    }
}

/// Local-only `Dayflow`-inspired activity category tracker (tracks minutes per category in RAM).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityCategoryStat {
    pub category: String,
    pub seconds: u64,
    pub top_apps: Vec<String>,
}

struct DayflowState {
    date: String,
    category_secs: HashMap<String, u64>,
    app_secs: HashMap<(String, String), u64>,
}

pub struct DayflowTracker {
    state: Mutex<DayflowState>,
}

pub fn classify_window_category(title: &str) -> &'static str {
    let l = title.to_lowercase();
    if l.contains("antigravity")
        || l.contains("claude")
        || l.contains("visual studio")
        || l.contains("code")
        || l.contains("powershell")
        || l.contains("terminal")
        || l.contains("dbeaver")
        || l.contains("intellij")
        || l.contains("github")
    {
        "Coding"
    } else if l.contains("counter-strike")
        || l.contains("marvel rivals")
        || l.contains("steam")
        || l.contains("baldur")
        || l.contains("siege")
        || l.contains("battlefield")
        || l.contains("the finals")
        || l.contains("splitgate")
        || l.contains("call of duty")
    {
        "Gaming"
    } else if l.contains("discord") || l.contains("gmail") || l.contains("mail") || l.contains("outlook") || l.contains("teams") {
        "Comms"
    } else if l.contains("youtube") || l.contains("spotify") || l.contains("vlc") || l.contains("twitch") || l.contains("netflix") {
        "Media"
    } else if l.contains("calendar") || l.contains("kalender") || l.contains("notion") || l.contains("obsidian") || l.contains("pdf") || l.contains("word") {
        "Planning & Study"
    } else if l.contains("chrome") || l.contains("edge") || l.contains("firefox") {
        "Browsing"
    } else {
        "Other"
    }
}

impl DayflowTracker {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(DayflowState {
                date: Local::now().format("%Y-%m-%d").to_string(),
                category_secs: HashMap::new(),
                app_secs: HashMap::new(),
            }),
        }
    }

    pub fn sample_active_window(&self, elapsed_secs: u64) {
        let fg = active_window_context();
        self.record_sample(&fg.title, elapsed_secs);
    }

    pub fn record_sample(&self, title: &str, elapsed_secs: u64) {
        let clean = title.trim();
        let low = clean.to_lowercase();
        if clean.is_empty()
            || low == "sol"
            || low.contains("1password")
            || low.contains("bitwarden")
            || low.contains("keepass")
            || low.contains("incognito")
            || low.contains("inprivate")
        {
            return;
        }
        let today = Local::now().format("%Y-%m-%d").to_string();
        let cat = classify_window_category(clean).to_string();
        let short_app: String = clean
            .rsplit(" - ")
            .next()
            .unwrap_or(clean)
            .trim()
            .chars()
            .take(36)
            .collect();
        let mut g = self.state.lock();
        if g.date != today {
            g.date = today;
            g.category_secs.clear();
            g.app_secs.clear();
        }
        *g.category_secs.entry(cat.clone()).or_insert(0) += elapsed_secs;
        *g.app_secs.entry((cat, short_app)).or_insert(0) += elapsed_secs;
    }

    pub fn stats(&self) -> (String, u64, Vec<ActivityCategoryStat>) {
        let g = self.state.lock();
        let total: u64 = g.category_secs.values().sum();
        let mut cats: Vec<ActivityCategoryStat> = g
            .category_secs
            .iter()
            .map(|(cat, &secs)| {
                let mut apps: Vec<(&String, u64)> = g
                    .app_secs
                    .iter()
                    .filter(|((c, _), _)| c == cat)
                    .map(|((_, app), &s)| (app, s))
                    .collect();
                apps.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
                ActivityCategoryStat {
                    category: cat.clone(),
                    seconds: secs,
                    top_apps: apps.into_iter().take(3).map(|(a, _)| a.clone()).collect(),
                }
            })
            .collect();
        cats.sort_by_key(|c| std::cmp::Reverse(c.seconds));
        (g.date.clone(), total, cats)
    }

    pub fn summary_text(&self) -> String {
        let (date, total, cats) = self.stats();
        if total == 0 {
            return format!("Dayflow ({date}): ingen uppmätt aktivitet ännu.");
        }
        let parts: Vec<String> = cats
            .iter()
            .map(|c| {
                let mins = (c.seconds as f64 / 60.0).max(0.1);
                format!("{}: {:.1} min ({})", c.category, mins, c.top_apps.join(", "))
            })
            .collect();
        format!("Dayflow ({date}, totalt {:.1} min): {}", total as f64 / 60.0, parts.join(" | "))
    }
}

impl Default for DayflowTracker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_ring_filters_secrets_and_deduplicates() {
        let ring = ClipboardRing::new(3);
        ring.push_if_new("AIzaSyFakeSecretKey1234567890", "Notepad");
        ring.push_if_new("github_pat_11AAAAAA0123456789", "Chrome");
        ring.push_if_new("__SOL_OAV_SENTINEL__", "Notepad");
        ring.push_if_new("password=supersecret", "Chrome");
        ring.push_if_new("api_key = \"hunter2_secret\"", "Antigravity");
        ring.push_if_new("Din engångskod är 847291", "Messages");
        ring.push_if_new("BankID-kod: 482910", "Chrome");
        ring.push_if_new("Authorization: Bearer tok_1234567890", "Postman");
        ring.push_if_new("cookie=eyJhbGciOiJIUzI1NiJ9.payload.sig", "Chrome");
        ring.push_if_new("4532-1234-5678-9012", "Chrome");
        ring.push_if_new("my-super-password", "Bitwarden");
        ring.push_if_new("Hello Levi", "Discord");
        ring.push_if_new("Rust error E0308", "Antigravity");
        ring.push_if_new("Hello Levi", "Discord");
        let list = ring.items.lock().clone();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].text, "Hello Levi");
        assert_eq!(list[1].text, "Rust error E0308");
    }

    #[test]
    fn dayflow_classifies_and_skips_private_windows() {
        let df = DayflowTracker::new();
        df.record_sample("SOL - Antigravity", 120);
        df.record_sample("Marvel Rivals", 60);
        df.record_sample("Bitwarden Vault", 300);
        df.record_sample("Private - Incognito", 300);
        let (_, total, cats) = df.stats();
        assert_eq!(total, 180);
        assert_eq!(cats[0].category, "Coding");
        assert_eq!(cats[0].seconds, 120);
    }
}
