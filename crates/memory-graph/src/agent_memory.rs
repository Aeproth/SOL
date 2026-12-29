//! Linger-inspired Agent Memory (`data/agent-memory/`):
//! Extract -> Consolidate -> Recall (`summary.md`, `MEMORY.md`, `session_summaries/`).
//! Recall travels as a compact hidden user-turn note so the system prompt prefix cache stays warm!

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryCandidate {
    pub category: String, // preference | procedure | decision | environment | lesson
    pub text: String,
    pub recorded_at: String,
}

pub struct AgentMemoryStore {
    root: PathBuf,
    io_lock: parking_lot::Mutex<()>,
}

impl AgentMemoryStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(root.join("session_summaries"))?;
        Ok(Self {
            root,
            io_lock: parking_lot::Mutex::new(()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn candidates_path(&self) -> PathBuf {
        self.root.join("candidates.json")
    }

    fn summary_path(&self) -> PathBuf {
        self.root.join("summary.md")
    }

    fn memory_md_path(&self) -> PathBuf {
        self.root.join("MEMORY.md")
    }

    /// Stage 1 (Extract): store candidate durable memory (flattens newlines, ignores empty/secret-like strings).
    pub fn record_candidate(&self, category: &str, text: &str) -> Result<usize> {
        let _guard = self.io_lock.lock();
        let clean: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.is_empty() || clean.contains("AIza") || clean.contains("sk-") {
            return Ok(self.load_candidates_unlocked().len());
        }
        let mut cands = self.load_candidates_unlocked();
        if !cands.iter().any(|c| c.text.eq_ignore_ascii_case(&clean)) {
            cands.push(MemoryCandidate {
                category: category.trim().to_ascii_lowercase(),
                text: clean.chars().take(400).collect(),
                recorded_at: Utc::now().format("%Y-%m-%d %H:%M UTC").to_string(),
            });
            std::fs::write(self.candidates_path(), serde_json::to_string_pretty(&cands)?)?;
        }
        Ok(cands.len())
    }

    pub fn record_session_summary(&self, title: &str, body: &str) -> Result<PathBuf> {
        let _guard = self.io_lock.lock();
        let ts = Utc::now().format("%Y%m%d_%H%M%S").to_string();
        let path = self.root.join("session_summaries").join(format!("{ts}.md"));
        let md = format!("# {title}\n_Recorded: {}_\n\n{}\n", Utc::now().to_rfc3339(), body.trim());
        std::fs::write(&path, md)?;
        Ok(path)
    }

    fn load_candidates_unlocked(&self) -> Vec<MemoryCandidate> {
        std::fs::read_to_string(self.candidates_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn load_candidates(&self) -> Vec<MemoryCandidate> {
        let _guard = self.io_lock.lock();
        self.load_candidates_unlocked()
    }

    /// Stage 2 (Consolidate): deduplicate candidates into `MEMORY.md` and rebuild compact `summary.md` index.
    pub fn consolidate(&self) -> Result<usize> {
        let _guard = self.io_lock.lock();
        let cands = self.load_candidates_unlocked();
        if cands.is_empty() {
            return Ok(0);
        }
        let existing = std::fs::read_to_string(self.memory_md_path()).unwrap_or_default();
        let mut lines: Vec<String> = existing
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("- ["))
            .map(str::to_string)
            .collect();

        let mut added = 0usize;
        for c in &cands {
            let entry = format!("- [{}] {}", c.category, c.text);
            if !lines.iter().any(|l| l.eq_ignore_ascii_case(&entry)) {
                lines.push(entry);
                added += 1;
            }
        }
        // Cap MEMORY.md at newest 80 durable entries to stay sharp
        if lines.len() > 80 {
            let start = lines.len() - 80;
            lines.drain(0..start);
        }

        let memory_md = format!(
            "# Sol Agent Memory\n_Consolidated: {}_\n\n{}\n",
            Utc::now().format("%Y-%m-%d %H:%M UTC"),
            lines.join("\n")
        );
        std::fs::write(self.memory_md_path(), &memory_md)?;

        // Build compact summary.md (top 12 most recent entries, <1200 chars)
        let summary_lines: Vec<String> = lines.iter().rev().take(12).rev().cloned().collect();
        let summary_md = format!("# Agent Memory Index\n{}\n", summary_lines.join("\n"));
        std::fs::write(self.summary_path(), &summary_md)?;
        let _ = std::fs::write(self.candidates_path(), "[]");
        Ok(added)
    }

    /// Stage 3 (Recall): compact hidden note for session start (never pollutes system prompt cache!).
    pub fn recall_hidden_note(&self) -> Option<String> {
        let _guard = self.io_lock.lock();
        let s = std::fs::read_to_string(self.summary_path()).ok()?;
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.chars().take(1200).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_memory_extract_consolidate_and_recall() {
        let dir = std::env::temp_dir().join(format!("sol_agmem_test_{}", uuid::Uuid::new_v4()));
        let store = AgentMemoryStore::open(&dir).unwrap();
        store.record_candidate("preference", "Always open web links in Chrome, not Firefox").unwrap();
        store.record_candidate("lesson", "Never print API keys AIzaSecret123").unwrap(); // filtered!
        assert_eq!(store.load_candidates().len(), 1);
        let merged = store.consolidate().unwrap();
        assert_eq!(merged, 1);
        let note = store.recall_hidden_note().unwrap();
        assert!(note.contains("Chrome, not Firefox"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
