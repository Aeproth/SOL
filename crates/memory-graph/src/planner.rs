//! Visual Daily Plan, Project Structure Tree/Flowchart, Mail Digest & Focus Timer Store
//! Inspired by Super Productivity (MIT), Open Sunsama & Dayflow.
//! Persists cleanly in `data/plans.json` and drives BOTH the `Sol` desktop overlay Plan Drawer
//! AND the full interactive Visual Plan Board (`http://127.0.0.1:8080/plan`).

use anyhow::Result;
use chrono::{Local, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanTimeBlock {
    #[serde(default)]
    pub id: String,
    #[serde(default = "default_start")]
    pub start_hhmm: String,
    #[serde(default = "default_end")]
    pub end_hhmm: String,
    pub title: String,
    /// focus | mail | meeting | break | game | personal
    #[serde(default = "default_cat")]
    pub category: String,
    /// P1 | P2 | P3
    #[serde(default = "default_prio")]
    pub priority: String,
    /// todo | doing | done
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructureNode {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub label: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub phase: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailDigestItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub from: String,
    pub subject: String,
    #[serde(default)]
    pub summary: String,
    /// urgent | reply | info
    #[serde(default = "default_urgency")]
    pub urgency: String,
    #[serde(default)]
    pub suggested_action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FocusTimerState {
    pub active: bool,
    pub task_title: String,
    pub started_at_unix: i64,
    pub duration_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualPlanDocument {
    pub date: String,
    pub headline: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub blocks: Vec<PlanTimeBlock>,
    #[serde(default)]
    pub structure_title: String,
    #[serde(default)]
    pub structure_nodes: Vec<StructureNode>,
    #[serde(default)]
    pub mail_digest: Vec<MailDigestItem>,
    #[serde(default)]
    pub focus_timer: Option<FocusTimerState>,
    pub updated_at: String,
}

fn default_start() -> String { "09:00".into() }
fn default_end() -> String { "10:00".into() }
fn default_cat() -> String { "focus".into() }
fn default_prio() -> String { "P2".into() }
fn default_status() -> String { "todo".into() }
fn default_urgency() -> String { "info".into() }

fn sanitize_safe_id(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(36)
        .collect();
    if clean.is_empty() { fallback.to_string() } else { clean }
}

fn ensure_unique_id(raw: &str, fallback: &str, used: &mut std::collections::HashSet<String>) -> String {
    let base = sanitize_safe_id(raw, fallback);
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2usize;
    loop {
        let cand = format!("{base}-{suffix}");
        if used.insert(cand.clone()) {
            return cand;
        }
        suffix += 1;
    }
}

fn sanitize_enum(raw: &str, allowed: &[&str], fallback: &str) -> String {
    let low = raw.trim().to_ascii_lowercase();
    if allowed.iter().any(|&a| a == low) { low } else { fallback.to_string() }
}

impl Default for VisualPlanDocument {
    fn default() -> Self {
        Self {
            date: Local::now().format("%Y-%m-%d").to_string(),
            headline: "Dagens plan — redo att byggas med Sol".into(),
            goal: "Säg 'Planera min dag' eller 'Summera mina nya mail' så bygger Sol tidslinje och struktur här.".into(),
            blocks: Vec::new(),
            structure_title: String::new(),
            structure_nodes: Vec::new(),
            mail_digest: Vec::new(),
            focus_timer: None,
            updated_at: Utc::now().format("%Y-%m-%d %H:%M UTC").to_string(),
        }
    }
}

pub struct VisualPlanStore {
    path: PathBuf,
    state: Mutex<VisualPlanDocument>,
    version: std::sync::atomic::AtomicU64,
}

impl VisualPlanStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let initial = if path.is_file() {
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            VisualPlanDocument::default()
        };
        Ok(Self {
            path,
            state: Mutex::new(initial),
            version: std::sync::atomic::AtomicU64::new(1),
        })
    }

    /// Atomic write (temp file + rename) so concurrent reads/crashes never corrupt `data/plans.json`!
    fn save_atomic(&self, doc: &VisualPlanDocument) -> Result<()> {
        if let Some(p) = Path::new(&self.path).parent() {
            std::fs::create_dir_all(p)?;
        }
        let json = serde_json::to_string_pretty(doc)?;
        let tmp = self.path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, json)?;
        if std::fs::rename(&tmp, &self.path).is_err() {
            let _ = std::fs::copy(&tmp, &self.path)?;
            let _ = std::fs::remove_file(&tmp);
        }
        self.version.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(())
    }

    /// O(1) RAM-only read — ZERO disk I/O on hot paths!
    pub fn get(&self) -> VisualPlanDocument {
        self.state.lock().clone()
    }

    pub fn version(&self) -> u64 {
        self.version.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn set_daily_plan(
        &self,
        headline: &str,
        goal: &str,
        mut blocks: Vec<PlanTimeBlock>,
    ) -> Result<VisualPlanDocument> {
        let mut used = std::collections::HashSet::new();
        for (i, b) in blocks.iter_mut().enumerate() {
            b.id = ensure_unique_id(&b.id, &format!("b{}", i + 1), &mut used);
            b.category = sanitize_enum(&b.category, &["focus", "mail", "meeting", "break", "game", "personal"], "focus");
            b.priority = match b.priority.trim().to_ascii_uppercase().as_str() {
                "P1" => "P1".into(),
                "P3" => "P3".into(),
                _ => "P2".into(),
            };
            b.status = sanitize_enum(&b.status, &["todo", "doing", "done"], "todo");
        }
        let mut doc = self.state.lock();
        doc.date = Local::now().format("%Y-%m-%d").to_string();
        if !headline.trim().is_empty() {
            doc.headline = headline.trim().chars().take(120).collect();
        }
        if !goal.trim().is_empty() {
            doc.goal = goal.trim().chars().take(240).collect();
        }
        doc.blocks = blocks.into_iter().take(24).collect();
        doc.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let out = doc.clone();
        self.save_atomic(&out)?;
        Ok(out)
    }

    pub fn add_block(&self, mut block: PlanTimeBlock) -> Result<VisualPlanDocument> {
        let mut doc = self.state.lock();
        let mut used: std::collections::HashSet<String> =
            doc.blocks.iter().map(|b| b.id.clone()).collect();
        let fallback = format!("b{}", doc.blocks.len() + 1);
        block.id = ensure_unique_id(&block.id, &fallback, &mut used);
        block.category = sanitize_enum(&block.category, &["focus", "mail", "meeting", "break", "game", "personal"], "focus");
        block.priority = match block.priority.trim().to_ascii_uppercase().as_str() {
            "P1" => "P1".into(),
            "P3" => "P3".into(),
            _ => "P2".into(),
        };
        block.status = sanitize_enum(&block.status, &["todo", "doing", "done"], "todo");
        doc.blocks.push(block);
        doc.blocks.sort_by(|a, b| a.start_hhmm.cmp(&b.start_hhmm));
        doc.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let out = doc.clone();
        self.save_atomic(&out)?;
        Ok(out)
    }

    pub fn set_block_status(&self, id: &str, next_status: Option<&str>) -> Result<Option<VisualPlanDocument>> {
        let mut doc = self.state.lock();
        let Some(b) = doc.blocks.iter_mut().find(|x| x.id == id) else {
            return Ok(None);
        };
        b.status = match next_status {
            Some(s) if matches!(s, "todo" | "doing" | "done") => s.to_string(),
            _ => match b.status.as_str() {
                "todo" => "doing".into(),
                "doing" => "done".into(),
                _ => "todo".into(),
            },
        };
        doc.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let out = doc.clone();
        self.save_atomic(&out)?;
        Ok(Some(out))
    }

    pub fn set_structure(
        &self,
        title: &str,
        mut nodes: Vec<StructureNode>,
    ) -> Result<VisualPlanDocument> {
        let mut used = std::collections::HashSet::new();
        for (i, n) in nodes.iter_mut().enumerate() {
            n.id = ensure_unique_id(&n.id, &format!("n{}", i + 1), &mut used);
            n.parent_id = n.parent_id.as_deref().map(|p| sanitize_safe_id(p, "")).filter(|p| !p.is_empty());
            n.status = sanitize_enum(&n.status, &["todo", "doing", "done"], "todo");
        }
        let mut doc = self.state.lock();
        doc.structure_title = title.trim().chars().take(120).collect();
        doc.structure_nodes = nodes.into_iter().take(40).collect();
        doc.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let out = doc.clone();
        self.save_atomic(&out)?;
        Ok(out)
    }

    pub fn toggle_node_status(&self, id: &str, next_status: Option<&str>) -> Result<Option<VisualPlanDocument>> {
        let mut doc = self.state.lock();
        let Some(n) = doc.structure_nodes.iter_mut().find(|x| x.id == id) else {
            return Ok(None);
        };
        n.status = match next_status {
            Some(s) if matches!(s, "todo" | "doing" | "done") => s.to_string(),
            _ => match n.status.as_str() {
                "todo" => "doing".into(),
                "doing" => "done".into(),
                _ => "todo".into(),
            },
        };
        doc.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let out = doc.clone();
        self.save_atomic(&out)?;
        Ok(Some(out))
    }

    pub fn set_mail_digest(&self, mut items: Vec<MailDigestItem>) -> Result<VisualPlanDocument> {
        let mut used = std::collections::HashSet::new();
        for (i, m) in items.iter_mut().enumerate() {
            m.id = ensure_unique_id(&m.id, &format!("m{}", i + 1), &mut used);
            m.urgency = sanitize_enum(&m.urgency, &["urgent", "reply", "info"], "info");
        }
        let mut doc = self.state.lock();
        doc.mail_digest = items.into_iter().take(20).collect();
        doc.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let out = doc.clone();
        self.save_atomic(&out)?;
        Ok(out)
    }

    pub fn start_focus_timer(&self, task_title: &str, duration_mins: u64) -> Result<VisualPlanDocument> {
        let mins = duration_mins.clamp(1, 180);
        let mut doc = self.state.lock();
        doc.focus_timer = Some(FocusTimerState {
            active: true,
            task_title: task_title.trim().chars().take(80).collect(),
            started_at_unix: Utc::now().timestamp(),
            duration_secs: mins * 60,
        });
        doc.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let out = doc.clone();
        self.save_atomic(&out)?;
        Ok(out)
    }

    pub fn stop_focus_timer(&self) -> Result<VisualPlanDocument> {
        let mut doc = self.state.lock();
        doc.focus_timer = None;
        doc.updated_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let out = doc.clone();
        self.save_atomic(&out)?;
        Ok(out)
    }

    /// Strictly privacy-safe metadata ONLY (zero private titles/tasks!) for unauthenticated `/api/ui-state`.
    /// Full plan items are fetched by `sol ui` via PIN-authenticated `GET /api/plan`!
    pub fn public_ui_meta_json(&self) -> serde_json::Value {
        let doc = self.state.lock();
        let total = doc.blocks.len();
        let done = doc.blocks.iter().filter(|b| b.status == "done").count();
        let remaining_secs = doc.focus_timer.as_ref().and_then(|ft| {
            if !ft.active {
                return None;
            }
            let elapsed = (Utc::now().timestamp() - ft.started_at_unix).max(0) as u64;
            Some(ft.duration_secs.saturating_sub(elapsed))
        });
        serde_json::json!({
            "version": self.version(),
            "done": done,
            "total": total,
            "mail_count": doc.mail_digest.len(),
            "structure_count": doc.structure_nodes.len(),
            "focus_remaining_secs": remaining_secs.unwrap_or(0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_plan_blocks_structure_and_focus_timer_persist() {
        let p = std::env::temp_dir().join(format!("sol_plan_{}.json", uuid::Uuid::new_v4()));
        let store = VisualPlanStore::open(&p).unwrap();
        let doc = store
            .set_daily_plan(
                "Fokusdag: SOL + Mail",
                "Svara viktiga mail och bygg klar nya planvyn",
                vec![
                    PlanTimeBlock {
                        id: "b1".into(),
                        start_hhmm: "09:00".into(),
                        end_hhmm: "09:30".into(),
                        title: "Gå igenom nya mail".into(),
                        category: "mail".into(),
                        priority: "P1".into(),
                        status: "todo".into(),
                        notes: String::new(),
                    },
                    PlanTimeBlock {
                        id: "b2".into(),
                        start_hhmm: "09:30".into(),
                        end_hhmm: "11:00".into(),
                        title: "Djupfokus kodning".into(),
                        category: "focus".into(),
                        priority: "P1".into(),
                        status: "doing".into(),
                        notes: String::new(),
                    },
                ],
            )
            .unwrap();
        assert_eq!(doc.blocks.len(), 2);
        let toggled = store.set_block_status("b1", Some("done")).unwrap().unwrap();
        assert_eq!(toggled.blocks[0].status, "done");
        let with_tree = store
            .set_structure(
                "SOL-OS v5 Arkitektur",
                vec![
                    StructureNode { id: "n1".into(), parent_id: None, label: "Hastighet".into(), detail: "UIA Cache + OCR".into(), status: "done".into(), phase: "Fas 1".into() },
                    StructureNode { id: "n2".into(), parent_id: Some("n1".into()), label: "Visual Planner".into(), detail: "Tidslinje + Träd".into(), status: "doing".into(), phase: "Fas 2".into() },
                ],
            )
            .unwrap();
        assert_eq!(with_tree.structure_nodes.len(), 2);
        let _ = store.start_focus_timer("Djupfokus kodning", 25).unwrap();
        let ui = store.public_ui_meta_json();
        assert_eq!(ui["done"].as_u64(), Some(1));
        assert_eq!(ui["total"].as_u64(), Some(2));
        assert!(ui["focus_remaining_secs"].as_u64().unwrap_or(0) > 1400);
        // Must NEVER leak raw titles in unauthenticated metadata!
        assert!(ui.get("headline").is_none());
        assert!(ui.get("items").is_none());
        // LLM omitting `id` on blocks/nodes/mail items MUST deserialize cleanly & auto-assign safe IDs!
        let llm_block: PlanTimeBlock = serde_json::from_value(serde_json::json!({
            "start_hhmm": "12:00", "end_hhmm": "13:00", "title": "Lunch"
        }))
        .unwrap();
        assert!(llm_block.id.is_empty());
        let llm_node: StructureNode = serde_json::from_value(serde_json::json!({
            "label": "Steg 1", "id": "');alert(1)//"
        }))
        .unwrap();
        let doc_san = store.set_structure("Safe Tree", vec![llm_node]).unwrap();
        assert!(!doc_san.structure_nodes[0].id.contains('\''));
        assert!(!doc_san.structure_nodes[0].id.contains('('));
        // Duplicate sanitized IDs MUST be deduplicated so every block is individually toggleable!
        let dup_doc = store
            .set_daily_plan(
                "Dup test",
                "",
                vec![
                    PlanTimeBlock { id: "b2".into(), start_hhmm: "09:00".into(), end_hhmm: "10:00".into(), title: "First".into(), category: "focus".into(), priority: "P1".into(), status: "todo".into(), notes: String::new() },
                    PlanTimeBlock { id: "b:2".into(), start_hhmm: "10:00".into(), end_hhmm: "11:00".into(), title: "Second".into(), category: "focus".into(), priority: "P1".into(), status: "todo".into(), notes: String::new() },
                ],
            )
            .unwrap();
        assert_ne!(dup_doc.blocks[0].id, dup_doc.blocks[1].id);
        let added = store
            .add_block(PlanTimeBlock {
                id: String::new(),
                start_hhmm: "11:00".into(),
                end_hhmm: "12:00".into(),
                title: "Third".into(),
                category: "focus".into(),
                priority: "P2".into(),
                status: "todo".into(),
                notes: String::new(),
            })
            .unwrap();
        let ids: std::collections::HashSet<&str> = added.blocks.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        let _ = std::fs::remove_file(&p);
    }
}
