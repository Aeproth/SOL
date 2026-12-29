//! Linger Proactive "Another Me" + Recursive Dreaming engine (`data/proactive/`):
//! - Tracking Items (`due_at`, `due_text`, `source_date`, `notified_message_ids`, open/closed).
//! - Quiet Hours (`22:00-08:00`) with immediate urgent wake override.
//! - Recursive Dreaming: 2 implicit clues of the same kind auto-promote into a durable rule;
//!   direct user preferences become a rule immediately; versioned rollback backup on every change.

use anyhow::Result;
use chrono::{DateTime, Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_SPECIFIC_RULES: usize = 20;
pub const MAX_CLUES: usize = 20;
const CLUE_DECAY_DAYS: i64 = 14;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DreamLeaning {
    RemindDirectly,
    TrackForFollowUp,
    StaySilent,
}

impl DreamLeaning {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "remind_directly" | "tell_now" | "sooner" | "direct" | "now" => Self::RemindDirectly,
            "stay_silent" | "silent" | "mute" | "quiet" | "ignore" => Self::StaySilent,
            _ => Self::TrackForFollowUp,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::RemindDirectly => "Tell now",
            Self::TrackForFollowUp => "Follow up later",
            Self::StaySilent => "Stay silent",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamClue {
    pub matter: String,
    pub kind: String,
    pub time_window: Option<String>,
    pub leaning: DreamLeaning,
    pub seen: u32,
    pub last_seen: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProactiveGuideline {
    pub version: u32,
    pub specific: Vec<String>,
    pub clues: Vec<DreamClue>,
    pub last_change_note: String,
}

impl Default for ProactiveGuideline {
    fn default() -> Self {
        Self {
            version: 1,
            specific: Vec::new(),
            clues: Vec::new(),
            last_change_note: "initial default guideline".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TrackingStatus {
    Open,
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackingItem {
    pub id: String,
    pub title: String,
    pub due_at: Option<DateTime<Utc>>,
    pub due_text: Option<String>,
    pub source_date: String,
    pub urgent: bool,
    pub status: TrackingStatus,
    pub notified_message_ids: Vec<String>,
}

pub struct ProactiveStore {
    root: PathBuf,
    io_lock: parking_lot::Mutex<()>,
}

impl ProactiveStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            io_lock: parking_lot::Mutex::new(()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn items_path(&self) -> PathBuf {
        self.root.join("tracking_items.json")
    }

    fn guideline_path(&self) -> PathBuf {
        self.root.join("guideline.json")
    }

    pub fn is_quiet_hours_now(quiet_start: u32, quiet_end: u32) -> bool {
        let hr = Local::now().hour();
        Self::is_hour_in_quiet_window(hr, quiet_start, quiet_end)
    }

    pub fn is_hour_in_quiet_window(hour: u32, quiet_start: u32, quiet_end: u32) -> bool {
        if quiet_start > quiet_end {
            hour >= quiet_start || hour < quiet_end
        } else {
            hour >= quiet_start && hour < quiet_end
        }
    }

    fn load_items_unlocked(&self) -> Vec<TrackingItem> {
        std::fs::read_to_string(self.items_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn load_items(&self) -> Vec<TrackingItem> {
        let _guard = self.io_lock.lock();
        self.load_items_unlocked()
    }

    fn save_items(&self, items: &[TrackingItem]) -> Result<()> {
        std::fs::write(self.items_path(), serde_json::to_string_pretty(items)?)?;
        Ok(())
    }

    pub fn add_tracking_item(
        &self,
        title: &str,
        due_at: Option<DateTime<Utc>>,
        due_text: Option<String>,
        urgent: bool,
    ) -> Result<TrackingItem> {
        let _guard = self.io_lock.lock();
        let mut items = self.load_items_unlocked();
        let item = TrackingItem {
            id: format!("trk_{}", &Uuid::new_v4().simple().to_string()[..8]),
            title: title.trim().to_string(),
            due_at,
            due_text: due_text.filter(|s| !s.trim().is_empty()),
            source_date: Local::now().format("%Y-%m-%d").to_string(),
            urgent,
            status: TrackingStatus::Open,
            notified_message_ids: Vec::new(),
        };
        items.push(item.clone());
        self.save_items(&items)?;
        Ok(item)
    }

    pub fn close_tracking_item(&self, id_or_title: &str) -> Result<Option<TrackingItem>> {
        let q = id_or_title.trim().to_lowercase();
        if q.is_empty() {
            return Ok(None);
        }
        let _guard = self.io_lock.lock();
        let mut items = self.load_items_unlocked();
        let mut closed = None;
        for it in &mut items {
            if it.status == TrackingStatus::Open
                && (it.id.to_lowercase() == q || it.title.to_lowercase().contains(&q))
            {
                it.status = TrackingStatus::Closed;
                closed = Some(it.clone());
                break;
            }
        }
        if closed.is_some() {
            self.save_items(&items)?;
        }
        Ok(closed)
    }

    /// Returns due open tracking items respecting Linger Quiet Hours (`22:00-08:00` defers non-urgent items!).
    pub fn collect_due_wakes(&self, quiet_start: u32, quiet_end: u32, now_hour: u32) -> Result<Vec<TrackingItem>> {
        let _guard = self.io_lock.lock();
        let quiet = Self::is_hour_in_quiet_window(now_hour, quiet_start, quiet_end);
        let now = Utc::now();
        let mut items = self.load_items_unlocked();
        let mut due = Vec::new();
        let mut changed = false;
        for it in &mut items {
            if it.status != TrackingStatus::Open {
                continue;
            }
            if let Some(dt) = it.due_at
                && dt <= now
                && it.notified_message_ids.is_empty()
                && (!quiet || it.urgent)
            {
                let msg_id = format!("wake_{}", Utc::now().timestamp_millis());
                it.notified_message_ids.push(msg_id);
                due.push(it.clone());
                changed = true;
            }
        }
        if changed {
            self.save_items(&items)?;
        }
        Ok(due)
    }

    fn load_guideline_unlocked(&self) -> ProactiveGuideline {
        std::fs::read_to_string(self.guideline_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn load_guideline(&self) -> ProactiveGuideline {
        let _guard = self.io_lock.lock();
        self.load_guideline_unlocked()
    }

    fn save_guideline_versioned(&self, g: &ProactiveGuideline) -> Result<()> {
        if self.guideline_path().is_file() {
            let bak = self.root.join(format!("guideline.v{}.bak.json", g.version.saturating_sub(1)));
            let _ = std::fs::copy(self.guideline_path(), bak);
        }
        std::fs::write(self.guideline_path(), serde_json::to_string_pretty(g)?)?;
        Ok(())
    }

    /// Linger Recursive Dreaming update:
    /// - `direct = true`: immediately turns the user's explicit rule into a `specific` rule (no 2nd clue needed).
    /// - `direct = false`: records a clue; once `seen >= 2` for the same `(kind, leaning)`, promotes it to a durable rule!
    /// - Time-windowed pushbacks for items needing follow-up map to `Follow up later` in that window, never silent.
    pub fn record_dreaming_feedback(
        &self,
        matter: &str,
        kind: &str,
        leaning: DreamLeaning,
        time_window: Option<&str>,
        direct: bool,
    ) -> Result<(ProactiveGuideline, String)> {
        let _guard = self.io_lock.lock();
        let mut g = self.load_guideline_unlocked();
        let today = Local::now().format("%Y-%m-%d").to_string();
        let kind_clean = kind.trim().to_string();
        let clean_tw = time_window.map(str::trim).filter(|s| !s.is_empty());
        let eff_leaning = if clean_tw.is_some() && leaning == DreamLeaning::StaySilent {
            DreamLeaning::TrackForFollowUp
        } else {
            leaning
        };

        let format_rule = |k: &str, tw: Option<&str>, l: DreamLeaning| -> String {
            match tw.filter(|s| !s.trim().is_empty()) {
                Some(w) => format!("{k}, {w} -> {}", l.label()),
                None => format!("{k} -> {}", l.label()),
            }
        };

        // Prune stale clues older than 14 days
        let cutoff = (Utc::now() - chrono::Duration::days(CLUE_DECAY_DAYS))
            .format("%Y-%m-%d")
            .to_string();
        g.clues.retain(|c| c.last_seen >= cutoff);

        let note = if direct {
            let rule = format_rule(&kind_clean, time_window, eff_leaning);
            if !g.specific.iter().any(|r| r.eq_ignore_ascii_case(&rule)) {
                g.specific.push(rule.clone());
                if g.specific.len() > MAX_SPECIFIC_RULES {
                    g.specific.remove(0);
                }
            }
            g.clues.retain(|c| !c.kind.eq_ignore_ascii_case(&kind_clean));
            format!("Direct rule learned: {rule}")
        } else if let Some(idx) = g
            .clues
            .iter()
            .position(|c| c.kind.eq_ignore_ascii_case(&kind_clean) && c.leaning == eff_leaning)
        {
            g.clues[idx].seen += 1;
            g.clues[idx].last_seen = today;
            if g.clues[idx].seen >= 2 {
                let promoted = g.clues.remove(idx);
                let rule = format_rule(&promoted.kind, promoted.time_window.as_deref(), promoted.leaning);
                if !g.specific.iter().any(|r| r.eq_ignore_ascii_case(&rule)) {
                    g.specific.push(rule.clone());
                    if g.specific.len() > MAX_SPECIFIC_RULES {
                        g.specific.remove(0);
                    }
                }
                format!("Promoted clue (seen 2x) -> durable rule: {rule}")
            } else {
                format!("Updated clue for '{}'", kind_clean)
            }
        } else {
            g.clues.push(DreamClue {
                matter: matter.trim().to_string(),
                kind: kind_clean.clone(),
                time_window: time_window.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
                leaning: eff_leaning,
                seen: 1,
                last_seen: today,
            });
            if g.clues.len() > MAX_CLUES {
                g.clues.remove(0);
            }
            format!("Recorded implicit clue (seen 1/2): {} -> {}", kind_clean, eff_leaning.label())
        };

        g.version += 1;
        g.last_change_note = note.clone();
        self.save_guideline_versioned(&g)?;
        Ok((g, note))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dreaming_promotes_second_clue_and_quiet_hours_defers_non_urgent() {
        let dir = std::env::temp_dir().join(format!("sol_proactive_test_{}", uuid::Uuid::new_v4()));
        let store = ProactiveStore::open(&dir).unwrap();

        let (g1, n1) = store
            .record_dreaming_feedback("AWS invoice", "Vendor invoices", DreamLeaning::RemindDirectly, None, false)
            .unwrap();
        assert!(g1.specific.is_empty());
        assert_eq!(g1.clues.len(), 1);
        assert!(n1.contains("1/2"));

        let (g2, n2) = store
            .record_dreaming_feedback("Figma invoice", "Vendor invoices", DreamLeaning::RemindDirectly, None, false)
            .unwrap();
        assert_eq!(g2.specific, vec!["Vendor invoices -> Tell now"]);
        assert!(g2.clues.is_empty());
        assert!(n2.contains("Promoted"));

        let past = Utc::now() - chrono::Duration::minutes(5);
        store.add_tracking_item("Newsletter digest", Some(past), None, false).unwrap();
        store.add_tracking_item("Server down alert", Some(past), None, true).unwrap();

        // At 23:00 (inside 22-08 quiet hours), only urgent item wakes!
        let quiet_wakes = store.collect_due_wakes(22, 8, 23).unwrap();
        assert_eq!(quiet_wakes.len(), 1);
        assert_eq!(quiet_wakes[0].title, "Server down alert");

        // At 09:00 (outside quiet hours), the deferred item wakes!
        let morning_wakes = store.collect_due_wakes(22, 8, 9).unwrap();
        assert_eq!(morning_wakes.len(), 1);
        assert_eq!(morning_wakes[0].title, "Newsletter digest");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
