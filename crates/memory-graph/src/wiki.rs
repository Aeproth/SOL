//! Linger-inspired Personal Wiki engine (typed Markdown entities + Dual-List Reciprocal Rank Fusion search).
//! One canonical Markdown file per entity under `data/wiki/{clients,contacts,projects,topics,sessions}/`.

use crate::SolMemoryStore;
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WikiEntityKind {
    Client,
    Contact,
    Project,
    Topic,
    Session,
}

impl WikiEntityKind {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "client" | "clients" | "kund" => Self::Client,
            "contact" | "contacts" | "person" | "kontakt" => Self::Contact,
            "project" | "projects" | "projekt" => Self::Project,
            "session" | "sessions" | "meeting" | "möte" => Self::Session,
            _ => Self::Topic,
        }
    }

    pub fn dir_name(&self) -> &'static str {
        match self {
            Self::Client => "clients",
            Self::Contact => "contacts",
            Self::Project => "projects",
            Self::Topic => "topics",
            Self::Session => "sessions",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Contact => "contact",
            Self::Project => "project",
            Self::Topic => "topic",
            Self::Session => "session",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiItem {
    pub id: String,
    pub text: String,
    pub closed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiPage {
    pub kind: WikiEntityKind,
    pub title: String,
    pub slug: String,
    pub summary: String,
    pub details: String,
    pub items: Vec<WikiItem>,
    pub sources: Vec<String>,
    pub changelog: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiSearchHit {
    pub title: String,
    pub kind: String,
    pub path: String,
    pub score: f64,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OriginalSearchHit {
    pub id: String,
    pub source: String,
    pub score: f64,
    pub snippet: String,
}

/// Linger's dual-list knowledge search result: Wiki overviews and Original records ranked separately via RRF.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DualListKnowledgeResult {
    pub wiki_hits: Vec<WikiSearchHit>,
    pub original_hits: Vec<OriginalSearchHit>,
}

pub struct PersonalWiki {
    root: PathBuf,
    io_lock: parking_lot::Mutex<()>,
}

impl PersonalWiki {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        for sub in ["clients", "contacts", "projects", "topics", "sessions"] {
            std::fs::create_dir_all(root.join(sub))?;
        }
        Ok(Self {
            root,
            io_lock: parking_lot::Mutex::new(()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn slugify(title: &str) -> String {
        let mut out = String::with_capacity(title.len());
        let mut last_dash = false;
        for ch in title.trim().chars() {
            let mapped = match ch {
                'å' | 'ä' | 'Å' | 'Ä' => Some('a'),
                'ö' | 'Ö' => Some('o'),
                c if c.is_ascii_alphanumeric() => Some(c.to_ascii_lowercase()),
                _ => None,
            };
            if let Some(c) = mapped {
                out.push(c);
                last_dash = false;
            } else if !last_dash && !out.is_empty() {
                out.push('-');
                last_dash = true;
            }
        }
        let trimmed: String = out.trim_matches('-').chars().take(64).collect();
        let trimmed = trimmed.trim_matches('-').to_string();
        if trimmed.is_empty() { "untitled".into() } else { trimmed }
    }

    fn sanitize_body_text(raw: &str) -> String {
        raw.lines()
            .map(|l| {
                if l.starts_with("## ") || l.starts_with("# ") {
                    format!("### {}", l.trim_start_matches('#').trim())
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn page_path(&self, kind: WikiEntityKind, slug: &str) -> PathBuf {
        self.root.join(kind.dir_name()).join(format!("{slug}.md"))
    }

    /// Section-level upsert preserving existing items, citations, and app-written Change Log (max 20 lines).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_page(
        &self,
        kind: WikiEntityKind,
        title: &str,
        summary_update: Option<(&str, &str)>, // (new_summary, reason)
        details_append: Option<&str>,
        add_items: &[String],
        close_item_ids: &[String],
        source_ref: Option<&str>,
    ) -> Result<(WikiPage, PathBuf)> {
        let _guard = self.io_lock.lock();
        let flat_title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let flat_title = if flat_title.is_empty() { "Untitled".to_string() } else { flat_title };
        let slug = Self::slugify(&flat_title);
        let path = self.page_path(kind, &slug);
        let now = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();

        let mut page = if path.is_file() {
            self.load_page(&path, kind, &flat_title, &slug)?
        } else {
            WikiPage {
                kind,
                title: flat_title,
                slug: slug.clone(),
                summary: String::new(),
                details: String::new(),
                items: Vec::new(),
                sources: Vec::new(),
                changelog: Vec::new(),
                updated_at: now.clone(),
            }
        };

        if let Some((new_sum, reason)) = summary_update {
            let trimmed = Self::sanitize_body_text(new_sum.trim());
            if !trimmed.is_empty() {
                let capped: String = trimmed.chars().take(3000).collect();
                if page.summary != capped {
                    page.summary = capped;
                    let flat_reason: String = reason
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .trim_start_matches('#')
                        .trim()
                        .chars()
                        .take(240)
                        .collect();
                    let r = if flat_reason.is_empty() { "updated summary" } else { &flat_reason };
                    page.changelog.push(format!("- [{now}] Rewrite summary: {r}"));
                }
            }
        }

        if let Some(det) = details_append {
            let t = Self::sanitize_body_text(det.trim());
            if !t.is_empty() && !page.details.contains(&t) {
                if !page.details.is_empty() {
                    page.details.push('\n');
                }
                page.details.push_str(&t);
                page.changelog.push(format!("- [{now}] Added details ({} chars)", t.len()));
            }
        }

        let mut next_id = page
            .items
            .iter()
            .filter_map(|it| it.id.strip_prefix('i').and_then(|n| n.parse::<usize>().ok()))
            .max()
            .unwrap_or(0)
            + 1;
        for raw in add_items {
            let txt: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            if txt.is_empty() || page.items.iter().any(|i| i.text.eq_ignore_ascii_case(&txt)) {
                continue;
            }
            let id = format!("i{next_id}");
            next_id += 1;
            let capped: String = txt.chars().take(500).collect();
            page.items.push(WikiItem {
                id: id.clone(),
                text: capped.clone(),
                closed: false,
            });
            page.changelog.push(format!("- [{now}] Added open item {id}: {capped}"));
        }

        for cid in close_item_ids {
            let target = cid.trim();
            if let Some(it) = page.items.iter_mut().find(|i| i.id.eq_ignore_ascii_case(target) && !i.closed) {
                it.closed = true;
                page.changelog.push(format!("- [{now}] Closed item {}: {}", it.id, it.text));
            }
        }

        if let Some(src) = source_ref {
            let s: String = src
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .trim_start_matches('#')
                .trim()
                .chars()
                .take(240)
                .collect();
            if !s.is_empty() && !page.sources.iter().any(|x| x == &s) {
                page.sources.push(s);
            }
        }

        // Linger invariant: Change Log keeps newest 20 lines
        if page.changelog.len() > 20 {
            let start = page.changelog.len() - 20;
            page.changelog.drain(0..start);
        }
        page.updated_at = now;

        let md = Self::render_markdown(&page);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&path, md)?;
        Ok((page, path))
    }

    fn render_markdown(page: &WikiPage) -> String {
        let mut s = format!(
            "---\ntype: {}\ntitle: {}\nupdated_at: {}\n---\n\n# {}\n\n## Summary\n{}\n\n## Details\n{}\n\n## Open Items\n",
            page.kind.label(),
            page.title,
            page.updated_at,
            page.title,
            if page.summary.is_empty() { "_No summary yet._" } else { &page.summary },
            if page.details.is_empty() { "_None._" } else { &page.details },
        );
        let open: Vec<&WikiItem> = page.items.iter().filter(|i| !i.closed).collect();
        if open.is_empty() {
            s.push_str("_None._\n");
        } else {
            for it in open {
                s.push_str(&format!("- [ ] [{}] {}\n", it.id, it.text));
            }
        }
        s.push_str("\n## Closed Items\n");
        let closed: Vec<&WikiItem> = page.items.iter().filter(|i| i.closed).collect();
        if closed.is_empty() {
            s.push_str("_None._\n");
        } else {
            for it in closed {
                s.push_str(&format!("- [x] [{}] {}\n", it.id, it.text));
            }
        }
        s.push_str("\n## Sources\n");
        if page.sources.is_empty() {
            s.push_str("_None._\n");
        } else {
            for src in &page.sources {
                s.push_str(&format!("- {src}\n"));
            }
        }
        s.push_str("\n## Change Log\n");
        for line in &page.changelog {
            s.push_str(line);
            s.push('\n');
        }
        s
    }

    fn load_page(&self, path: &Path, kind: WikiEntityKind, fallback_title: &str, slug: &str) -> Result<WikiPage> {
        let raw = std::fs::read_to_string(path)?;
        let mut title = fallback_title.trim().to_string();
        let mut updated_at = String::new();
        let mut section = "";
        let mut summary = Vec::new();
        let mut details = Vec::new();
        let mut items = Vec::new();
        let mut sources = Vec::new();
        let mut changelog = Vec::new();
        let mut in_fm = false;
        let mut fm_done = false;

        for line in raw.lines() {
            if !fm_done && line.trim() == "---" {
                if !in_fm {
                    in_fm = true;
                } else {
                    in_fm = false;
                    fm_done = true;
                }
                continue;
            }
            if in_fm {
                if let Some(t) = line.strip_prefix("title:") {
                    title = t.trim().to_string();
                } else if let Some(u) = line.strip_prefix("updated_at:") {
                    updated_at = u.trim().to_string();
                }
                continue;
            }
            if let Some(h) = line.strip_prefix("## ")
                && let Some(next_sec) = match h.trim() {
                    "Summary" => Some("summary"),
                    "Details" => Some("details"),
                    "Open Items" => Some("open"),
                    "Closed Items" => Some("closed"),
                    "Sources" => Some("sources"),
                    "Change Log" => Some("changelog"),
                    _ => None,
                }
            {
                section = next_sec;
                continue;
            }
            let t = line.trim();
            if t.is_empty() || t == "_None._" || t == "_No summary yet._" || (section.is_empty() && t.starts_with("# ")) {
                continue;
            }
            match section {
                "summary" => summary.push(line.to_string()),
                "details" => details.push(line.to_string()),
                "open" | "closed" => {
                    let is_closed = section == "closed" || t.starts_with("- [x]");
                    let body = t
                        .trim_start_matches("- [ ] ")
                        .trim_start_matches("- [x] ")
                        .trim();
                    if let Some(rest) = body.strip_prefix('[')
                        && let Some((id, txt)) = rest.split_once(']')
                    {
                        items.push(WikiItem {
                            id: id.trim().to_string(),
                            text: txt.trim().to_string(),
                            closed: is_closed,
                        });
                    }
                }
                "sources" => sources.push(t.trim_start_matches("- ").to_string()),
                "changelog" => changelog.push(line.to_string()),
                _ => {}
            }
        }

        Ok(WikiPage {
            kind,
            title,
            slug: slug.to_string(),
            summary: summary.join("\n"),
            details: details.join("\n"),
            items,
            sources,
            changelog,
            updated_at,
        })
    }

    pub fn list_pages(&self) -> Vec<(WikiEntityKind, String, PathBuf)> {
        let mut out = Vec::new();
        for kind in [
            WikiEntityKind::Client,
            WikiEntityKind::Contact,
            WikiEntityKind::Project,
            WikiEntityKind::Topic,
            WikiEntityKind::Session,
        ] {
            let dir = self.root.join(kind.dir_name());
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.extension().is_some_and(|e| e == "md") {
                        let slug = p.file_stem().and_then(|s| s.to_str()).unwrap_or("page").to_string();
                        out.push((kind, slug, p));
                    }
                }
            }
        }
        out
    }

    fn tokenize(s: &str) -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, 'å' | 'ä' | 'ö'))
            .filter(|w| w.len() >= 2)
            .map(str::to_string)
            .collect()
    }

    /// Dual-List Reciprocal Rank Fusion (RRF) search over Wiki pages + Original `redb` memories.
    /// Accepts up to 6 alternate wordings (synonyms / Swedish-English translations) just like Linger.
    pub fn search_dual_list(
        &self,
        query: &str,
        alternates: &[String],
        memory: Option<&SolMemoryStore>,
        limit: usize,
    ) -> DualListKnowledgeResult {
        let mut queries: Vec<String> = vec![query.trim().to_string()];
        for alt in alternates.iter().take(6) {
            let t = alt.trim();
            if !t.is_empty() && !queries.iter().any(|q| q.eq_ignore_ascii_case(t)) {
                queries.push(t.to_string());
            }
        }

        // Load all wiki docs once
        let docs: Vec<(WikiEntityKind, String, PathBuf, String)> = self
            .list_pages()
            .into_iter()
            .filter_map(|(k, slug, p)| std::fs::read_to_string(&p).ok().map(|body| (k, slug, p, body)))
            .collect();

        // RRF across all query variants for Wiki list
        let mut wiki_rrf: HashMap<usize, f64> = HashMap::new();
        for q in &queries {
            let q_toks = Self::tokenize(q);
            if q_toks.is_empty() {
                continue;
            }
            let mut scored: Vec<(usize, f64)> = docs
                .iter()
                .enumerate()
                .filter_map(|(idx, (_, slug, _, body))| {
                    let low_body = body.to_lowercase();
                    let low_slug = slug.to_lowercase();
                    let mut score = 0.0_f64;
                    for tok in &q_toks {
                        if low_slug.contains(tok) {
                            score += 4.0;
                        }
                        let hits = low_body.matches(tok.as_str()).count();
                        if hits > 0 {
                            score += 1.0 + (hits as f64).ln();
                        }
                    }
                    (score > 0.0).then_some((idx, score))
                })
                .collect();
            scored.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (rank, (idx, _)) in scored.into_iter().enumerate() {
                *wiki_rrf.entry(idx).or_insert(0.0) += 1.0 / (60.0 + rank as f64 + 1.0);
            }
        }

        let mut wiki_ranked: Vec<(usize, f64)> = wiki_rrf.into_iter().collect();
        wiki_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let wiki_hits: Vec<WikiSearchHit> = wiki_ranked
            .into_iter()
            .take(limit)
            .map(|(idx, score)| {
                let (kind, slug, p, body) = &docs[idx];
                let title = body
                    .lines()
                    .find_map(|l| l.strip_prefix("title:").map(|v| v.trim().to_string()))
                    .unwrap_or_else(|| slug.clone());
                let snippet: String = body
                    .lines()
                    .filter(|l| !l.starts_with("---") && !l.starts_with("type:") && !l.starts_with("updated_at:"))
                    .take(10)
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(260)
                    .collect();
                WikiSearchHit {
                    title,
                    kind: kind.label().to_string(),
                    path: p.to_string_lossy().to_string(),
                    score,
                    snippet,
                }
            })
            .collect();

        // RRF over Original redb memories
        let mut orig_rrf: HashMap<String, (f64, String, String)> = HashMap::new();
        if let Some(mem) = memory {
            for q in &queries {
                if let Ok(hits) = mem.search_layered(q, None, limit * 2) {
                    for (rank, h) in hits.into_iter().enumerate() {
                        let id = h.node.id.to_string();
                        let e = orig_rrf.entry(id).or_insert((0.0, format!("{:?}", h.node.layer), h.node.content.clone()));
                        e.0 += 1.0 / (60.0 + rank as f64 + 1.0);
                    }
                }
            }
        }
        let mut orig_ranked: Vec<(String, (f64, String, String))> = orig_rrf.into_iter().collect();
        orig_ranked.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        let original_hits: Vec<OriginalSearchHit> = orig_ranked
            .into_iter()
            .take(limit)
            .map(|(id, (score, source, content))| OriginalSearchHit {
                id,
                source,
                score,
                snippet: content.chars().take(260).collect(),
            })
            .collect();

        DualListKnowledgeResult {
            wiki_hits,
            original_hits,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wiki_upsert_preserves_item_ids_changelog_and_rrf_search() {
        let dir = std::env::temp_dir().join(format!("sol_wiki_test_{}", uuid::Uuid::new_v4()));
        let wiki = PersonalWiki::open(&dir).unwrap();
        let (p1, _) = wiki
            .upsert_page(
                WikiEntityKind::Project,
                "SOL-OS Integration",
                Some(("Local Rust personal AI with Linger wiki.", "initial creation")),
                Some("Runs on RTX 3060 Ti."),
                &["Wire PersonaPlex bridge".into(), "Add meeting recorder".into()],
                &[],
                Some("chat:turn-1"),
            )
            .unwrap();
        assert_eq!(p1.items.len(), 2);
        assert_eq!(p1.items[0].id, "i1");
        assert!(!p1.changelog.is_empty());

        let (p2, _) = wiki
            .upsert_page(
                WikiEntityKind::Project,
                "SOL-OS Integration",
                None,
                None,
                &[],
                &["i1".into()],
                Some("chat:turn-2"),
            )
            .unwrap();
        assert!(p2.items[0].closed);
        assert!(!p2.items[1].closed);

        let res = wiki.search_dual_list("RTX 3060", &["Linger wiki".into()], None, 5);
        assert_eq!(res.wiki_hits.len(), 1);
        assert_eq!(res.wiki_hits[0].title, "SOL-OS Integration");

        // Regression test: newline/section injection in `reason` or `source_ref` MUST NOT create fake headings/items
        let (p3, _) = wiki
            .upsert_page(
                WikiEntityKind::Project,
                "SOL-OS Integration",
                Some(("Updated summary.", "edit\n## Open Items\n- [ ] [i99] Injected")),
                None,
                &[],
                &[],
                Some("src\n## Summary\nInjected"),
            )
            .unwrap();
        assert_eq!(p3.items.len(), 2);
        let (p4, _) = wiki
            .upsert_page(WikiEntityKind::Project, "SOL-OS Integration", None, None, &[], &[], None)
            .unwrap();
        assert_eq!(p4.items.len(), 2, "Reloaded page must not parse injected heading/items");
        assert!(!p4.summary.contains("Injected"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
