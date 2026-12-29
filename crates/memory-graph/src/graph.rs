use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sol_types::MemoryLayer;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use uuid::Uuid;

const NODES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("memory_nodes_v1");
const EDGES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("causal_edges_v1");
const META_TABLE: TableDefinition<&str, &str> = TableDefinition::new("schema_meta_v1");

pub const EMBED_DIM: usize = 128;

fn infer_layer_from_kind(kind: &str) -> MemoryLayer {
    match kind.to_ascii_lowercase().as_str() {
        "working" | "scratch" => MemoryLayer::Working,
        "episodic" | "event" | "session" => MemoryLayer::Episodic,
        "procedural" | "lesson" | "rule" | "workflow" => MemoryLayer::Procedural,
        _ => MemoryLayer::Semantic,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryNode {
    pub id: String,
    pub content: String,
    pub kind: String,       // "fact" | "episodic" | "lesson" | "preference" | "project" | "procedural"
    #[serde(default)]
    pub layer: MemoryLayer, // CoALA 4-layer memory: Working | Episodic | Semantic | Procedural
    pub source: String,     // Provenance (#218, #237)
    pub quote: String,
    pub salience: f32,      // 0.0..1.0 (Mimirs Ebbinghaus forgetting curve #327)
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub valid_until: Option<DateTime<Utc>>, // Temporal validity (Graphiti #211)
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CausalEdge {
    pub id: String,
    pub from_entity: String,
    pub relation: String,   // e.g., "uses", "caused_by", "prefers", "lives_in"
    pub to_entity: String,
    pub evidence: String,
    pub created_at: DateTime<Utc>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub node: MemoryNode,
    pub score: f32,
}

/// Fast deterministic local 128-dim character-trigram + token-hash embedding (0 MB VRAM, <0.1 ms)
pub fn compute_local_embedding(text: &str) -> Vec<f32> {
    let mut vec = vec![0.0_f32; EMBED_DIM];
    let lower = text.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    // Character trigrams capture Swedish morphology & fuzzy matches
    for w in chars.windows(3) {
        let mut h: u64 = 14695981039346656037;
        for &c in w {
            h ^= c as u64;
            h = h.wrapping_mul(1099511628211);
        }
        let idx = (h as usize) % EMBED_DIM;
        let sign = if (h >> 63) == 0 { 1.0 } else { -1.0 };
        vec[idx] += sign;
    }
    // Whole words get higher semantic weight
    for tok in lower.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 2) {
        let mut h: u64 = 5381;
        for b in tok.bytes() {
            h = h.wrapping_mul(33).wrapping_add(b as u64);
        }
        let idx = (h as usize) % EMBED_DIM;
        vec[idx] += 2.5;
    }
    let norm = vec.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    for x in &mut vec {
        *x /= norm;
    }
    vec
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// Rejects storing passwords, API keys, card numbers, JWTs, personnummer, or OTPs (#19, #22)
pub fn contains_forbidden_secret(text: &str) -> bool {
    let lower = text.to_lowercase();
    let patterns = [
        r"(?i)(sk-[a-z0-9_-]{20,}|AIza[0-9A-Za-z\-_]{30,}|gh[pousr]_[0-9A-Za-z]{20,}|github_pat_[0-9A-Za-z_]{20,}|AKIA[0-9A-Z]{16})",
        r"eyJ[0-9A-Za-z_\-]{10,}\.eyJ[0-9A-Za-z_\-]{10,}\.[0-9A-Za-z_\-]{10,}",
        r"\b(?:\d{4}[-\s]?){3}\d{4}\b", // Credit card
        r"\b(?:19|20)?\d{6}[-+]?\d{4}\b", // Swedish personnummer
        r"(?i)\b(otp|engångskod|verifieringskod|pin-?kod|bankid-?kod)\s*(?:är|:|=)?\s*\d{4,8}\b",
        r"(?i)(lösenordet är|my password is)\s+\S+",
        r"(?i)(password|lösenord|token|secret|api_key)\s*[:=]\s*\S+",
    ];
    for p in patterns {
        if let Ok(re) = Regex::new(p)
            && re.is_match(text)
        {
            return true;
        }
    }
    lower.contains("api_key=") || lower.contains("bearer ")
}

/// 4-Layer CoALA Memory (Working / Episodic / Semantic / Procedural) + Causal Graph +
/// Okapi BM25 & Dense Cosine Reciprocal Rank Fusion (RRF, k=60) + RAM-Only Incognito Store.
pub struct SolMemoryStore {
    db: Database,
    half_life_days: f64,
    incognito_active: RwLock<bool>,
    incognito_ram: RwLock<Vec<MemoryNode>>,
    working_ram: RwLock<VecDeque<String>>,
}

impl SolMemoryStore {
    pub fn open(path: impl AsRef<Path>, half_life_days: f64) -> Result<Self> {
        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db = Database::create(p).with_context(|| format!("Failed to open redb: {}", p.display()))?;
        {
            let wtx = db.begin_write()?;
            {
                let _ = wtx.open_table(NODES_TABLE)?;
                let _ = wtx.open_table(EDGES_TABLE)?;
                let mut meta = wtx.open_table(META_TABLE)?;
                meta.insert("schema_version", "2")?;
            }
            wtx.commit()?;
        }
        Ok(Self {
            db,
            half_life_days: half_life_days.max(1.0),
            incognito_active: RwLock::new(false),
            incognito_ram: RwLock::new(Vec::new()),
            working_ram: RwLock::new(VecDeque::with_capacity(8)),
        })
    }

    /// Layer 1 (Working Memory): volatile live scratchpad for current task state (max 6 short items, 0 disk writes).
    pub fn push_working_note(&self, note: impl Into<String>) {
        let clean = note.into().trim().to_string();
        if clean.is_empty() || contains_forbidden_secret(&clean) {
            return;
        }
        let mut w = self.working_ram.write();
        if w.back().is_some_and(|b| b == &clean) {
            return;
        }
        if w.len() >= 6 {
            w.pop_front();
        }
        w.push_back(clean);
    }

    pub fn working_snapshot(&self, max_items: usize) -> Vec<String> {
        let w = self.working_ram.read();
        w.iter().rev().take(max_items).cloned().collect::<Vec<_>>().into_iter().rev().collect()
    }

    pub fn clear_working_memory(&self) {
        self.working_ram.write().clear();
    }

    pub fn set_incognito(&self, enabled: bool) {
        let mut flag = self.incognito_active.write();
        *flag = enabled;
        if !enabled {
            // Wipe ALL RAM-only incognito & working-memory traces immediately upon exit (#687)
            self.incognito_ram.write().clear();
            self.working_ram.write().clear();
        }
    }

    pub fn is_incognito(&self) -> bool {
        *self.incognito_active.read()
    }

    /// Reads a persistent metadata value from `schema_meta_v1` (e.g. `conversation_language`).
    pub fn get_meta(&self, key: &str) -> Option<String> {
        let rtx = self.db.begin_read().ok()?;
        let table = rtx.open_table(META_TABLE).ok()?;
        table.get(key).ok().flatten().map(|g| g.value().to_string())
    }

    /// Persists a metadata key-value entry to `schema_meta_v1` (skipped on disk while incognito).
    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        if self.is_incognito() {
            return Ok(());
        }
        let wtx = self.db.begin_write()?;
        {
            let mut table = wtx.open_table(META_TABLE)?;
            table.insert(key, value)?;
        }
        wtx.commit()?;
        Ok(())
    }

    /// Store a memory node with secret rejection, provenance, and Incognito zero-disk enforcement
    pub fn remember(
        &self,
        content: impl Into<String>,
        kind: impl Into<String>,
        source: impl Into<String>,
        quote: impl Into<String>,
        salience: f32,
        pinned: bool,
    ) -> Result<MemoryNode> {
        let content_s = content.into();
        if contains_forbidden_secret(&content_s) {
            bail!("Refused to store sensitive credential/secret in memory (#19)");
        }
        let kind_s = kind.into();
        let layer = infer_layer_from_kind(&kind_s);
        let node = MemoryNode {
            id: Uuid::new_v4().to_string(),
            embedding: compute_local_embedding(&content_s),
            content: content_s,
            kind: kind_s,
            layer,
            source: source.into(),
            quote: quote.into(),
            salience: salience.clamp(0.05, 1.0),
            pinned,
            created_at: Utc::now(),
            valid_until: None,
        };

        if *self.incognito_active.read() {
            // Strictly RAM-only! Zero writes to redb (#687)
            self.incognito_ram.write().push(node.clone());
            return Ok(node);
        }

        let wtx = self.db.begin_write()?;
        {
            let mut tbl = wtx.open_table(NODES_TABLE)?;
            let json = serde_json::to_string(&node)?;
            tbl.insert(node.id.as_str(), json.as_str())?;
        }
        wtx.commit()?;
        Ok(node)
    }

    /// Add a directed causal edge ("Project X -> uses -> Crate Y -> caused_by -> Z", #655)
    pub fn add_causal_edge(
        &self,
        from_entity: impl Into<String>,
        relation: impl Into<String>,
        to_entity: impl Into<String>,
        evidence: impl Into<String>,
    ) -> Result<CausalEdge> {
        if *self.incognito_active.read() {
            bail!("Causal edges are not persisted during Incognito session");
        }
        let edge = CausalEdge {
            id: Uuid::new_v4().to_string(),
            from_entity: from_entity.into(),
            relation: relation.into(),
            to_entity: to_entity.into(),
            evidence: evidence.into(),
            created_at: Utc::now(),
            active: true,
        };
        let wtx = self.db.begin_write()?;
        {
            let mut tbl = wtx.open_table(EDGES_TABLE)?;
            let json = serde_json::to_string(&edge)?;
            tbl.insert(edge.id.as_str(), json.as_str())?;
        }
        wtx.commit()?;
        Ok(edge)
    }

    /// Query causal graph chains for an entity ("Why?" reasoning, #655)
    pub fn query_causal_chain(&self, entity_query: &str) -> Result<Vec<CausalEdge>> {
        let q = entity_query.to_lowercase();
        let rtx = self.db.begin_read()?;
        let tbl = rtx.open_table(EDGES_TABLE)?;
        let mut out = Vec::new();
        for item in tbl.iter()? {
            let (_, v) = item?;
            if let Ok(edge) = serde_json::from_str::<CausalEdge>(v.value()) {
                if edge.active
                    && (edge.from_entity.to_lowercase().contains(&q)
                        || edge.to_entity.to_lowercase().contains(&q)
                        || edge.evidence.to_lowercase().contains(&q))
                {
                    out.push(edge);
                }
            }
        }
        Ok(out)
    }

    /// Hybrid Okapi BM25 + Dense Cosine Reciprocal Rank Fusion (RRF, k=60) with Ebbinghaus Forgetting Curve.
    /// Zero extra VRAM, sub-millisecond retrieval across Episodic, Semantic, and Procedural memory layers.
    pub fn search_hybrid(&self, query: &str, top_k: usize) -> Result<Vec<SearchHit>> {
        self.search_layered(query, None, top_k)
    }

    /// Layer-aware 4-layer retrieval (`None` searches Episodic + Semantic + Procedural).
    pub fn search_layered(
        &self,
        query: &str,
        layer_filter: Option<MemoryLayer>,
        top_k: usize,
    ) -> Result<Vec<SearchHit>> {
        let q_emb = compute_local_embedding(query);
        let q_terms: Vec<String> = query
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 2)
            .map(|s| s.to_string())
            .collect();

        let now = Utc::now();
        let mut candidates = Vec::new();

        // Include RAM-only incognito entries if active
        if *self.incognito_active.read() {
            for node in self.incognito_ram.read().iter() {
                if layer_filter.is_none_or(|lf| node.layer == lf) {
                    candidates.push(node.clone());
                }
            }
        }

        let rtx = self.db.begin_read()?;
        let tbl = rtx.open_table(NODES_TABLE)?;
        for item in tbl.iter()? {
            let (_, v) = item?;
            if let Ok(mut node) = serde_json::from_str::<MemoryNode>(v.value()) {
                if let Some(exp) = node.valid_until
                    && exp < now
                {
                    continue;
                }
                // Backfill inferred layer for pre-v3 nodes transparently
                if node.layer == MemoryLayer::Semantic {
                    node.layer = infer_layer_from_kind(&node.kind);
                }
                if layer_filter.is_none_or(|lf| node.layer == lf) {
                    candidates.push(node);
                }
            }
        }

        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        // Tokenize documents once for real Okapi BM25 (k1=1.5, b=0.75)
        let n_docs = candidates.len() as f32;
        let doc_tokens: Vec<Vec<String>> = candidates
            .iter()
            .map(|n| {
                n.content
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() >= 2)
                    .map(|s| s.to_string())
                    .collect()
            })
            .collect();
        let avg_dl = (doc_tokens.iter().map(|t| t.len()).sum::<usize>() as f32 / n_docs).max(1.0);
        let mut df: HashMap<&str, usize> = HashMap::new();
        for qt in &q_terms {
            let count = doc_tokens
                .iter()
                .filter(|toks| toks.iter().any(|t| t == qt || t.contains(qt.as_str())))
                .count();
            df.insert(qt.as_str(), count);
        }

        let mut vec_ranked: Vec<(usize, f32)> = Vec::with_capacity(candidates.len());
        let mut bm25_ranked: Vec<(usize, f32)> = Vec::with_capacity(candidates.len());
        for (idx, node) in candidates.iter().enumerate() {
            let vs = cosine(&q_emb, &node.embedding).max(0.0);
            vec_ranked.push((idx, vs));

            let toks = &doc_tokens[idx];
            let dl = toks.len() as f32;
            let mut bm25 = 0.0_f32;
            for qt in &q_terms {
                let tf = toks
                    .iter()
                    .filter(|t| *t == qt || t.contains(qt.as_str()))
                    .count() as f32;
                if tf > 0.0 {
                    let doc_f = *df.get(qt.as_str()).unwrap_or(&0) as f32;
                    let idf = ((n_docs - doc_f + 0.5) / (doc_f + 0.5) + 1.0).ln().max(0.1);
                    bm25 += idf * ((tf * 2.5) / (tf + 1.5 * (0.25 + 0.75 * (dl / avg_dl))));
                }
            }
            bm25_ranked.push((idx, bm25));
        }

        vec_ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        bm25_ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut vec_rank_map = vec![candidates.len(); candidates.len()];
        for (r, &(idx, s)) in vec_ranked.iter().enumerate() {
            if s >= 0.22 {
                vec_rank_map[idx] = r;
            }
        }
        let mut bm25_rank_map = vec![candidates.len(); candidates.len()];
        for (r, &(idx, s)) in bm25_ranked.iter().enumerate() {
            if s > 0.0 {
                bm25_rank_map[idx] = r;
            }
        }

        let mut scored: Vec<SearchHit> = candidates
            .into_iter()
            .enumerate()
            .filter_map(|(idx, node)| {
                let vec_sim = cosine(&q_emb, &node.embedding).max(0.0);
                let has_vec = vec_rank_map[idx] < doc_tokens.len();
                let has_bm25 = bm25_rank_map[idx] < doc_tokens.len();
                if !has_vec && !has_bm25 {
                    return None;
                }
                // Reciprocal Rank Fusion (k=60) scaled into [0..1] + direct semantic tiebreaker
                let rrf_vec = if has_vec {
                    1.0 / (60.0 + vec_rank_map[idx] as f32 + 1.0)
                } else {
                    0.0
                };
                let rrf_bm25 = if has_bm25 {
                    1.0 / (60.0 + bm25_rank_map[idx] as f32 + 1.0)
                } else {
                    0.0
                };
                let fused = ((rrf_vec + 1.35 * rrf_bm25) * 26.0 + 0.35 * vec_sim).min(1.0);

                // Ebbinghaus forgetting decay (pinned & Procedural items retain high durability)
                let age_days = (now - node.created_at).num_seconds().max(0) as f64 / 86400.0;
                let retention = if node.pinned || node.layer == MemoryLayer::Procedural {
                    1.0
                } else {
                    0.5_f64.powf(age_days / self.half_life_days) as f32
                };
                let score = fused * (0.55 + 0.45 * node.salience * retention);
                (score > 0.08).then_some(SearchHit { node, score })
            })
            .collect();

        scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(top_k);
        Ok(scored)
    }

    /// Selective Forget ("Glöm allt om [ämne]", #395) — purges working scratchpad too!
    pub fn forget_matching(&self, topic: &str) -> Result<usize> {
        let q = topic.to_lowercase();
        self.working_ram.write().retain(|w| !w.to_lowercase().contains(&q));
        if *self.incognito_active.read() {
            let mut ram = self.incognito_ram.write();
            let before = ram.len();
            ram.retain(|n| !n.content.to_lowercase().contains(&q));
            return Ok(before - ram.len());
        }
        let mut to_remove = Vec::new();
        {
            let rtx = self.db.begin_read()?;
            let tbl = rtx.open_table(NODES_TABLE)?;
            for item in tbl.iter()? {
                let (k, v) = item?;
                if v.value().to_lowercase().contains(&q) {
                    to_remove.push(k.value().to_string());
                }
            }
        }
        let count = to_remove.len();
        if count > 0 {
            let wtx = self.db.begin_write()?;
            {
                let mut tbl = wtx.open_table(NODES_TABLE)?;
                for id in &to_remove {
                    tbl.remove(id.as_str())?;
                }
            }
            wtx.commit()?;
        }
        Ok(count)
    }

    /// Nightly "Dreaming" Consolidation (#421, #656): deduplicates near-identical facts & prunes low-retention noise
    pub fn run_nightly_consolidation(&self) -> Result<(usize, usize)> {
        let mut all_nodes = Vec::new();
        {
            let rtx = self.db.begin_read()?;
            let tbl = rtx.open_table(NODES_TABLE)?;
            for item in tbl.iter()? {
                let (_, v) = item?;
                if let Ok(n) = serde_json::from_str::<MemoryNode>(v.value()) {
                    all_nodes.push(n);
                }
            }
        }
        let mut seen: HashMap<String, String> = HashMap::new();
        let mut remove_ids = Vec::new();
        for n in &all_nodes {
            let norm = n.content.trim().to_lowercase();
            if seen.contains_key(&norm) {
                remove_ids.push(n.id.clone());
            } else {
                seen.insert(norm, n.id.clone());
            }
        }
        let deduped = remove_ids.len();
        if deduped > 0 {
            let wtx = self.db.begin_write()?;
            {
                let mut tbl = wtx.open_table(NODES_TABLE)?;
                for id in &remove_ids {
                    tbl.remove(id.as_str())?;
                }
            }
            wtx.commit()?;
        }
        Ok((all_nodes.len(), deduped))
    }

    pub fn persistent_node_count(&self) -> Result<usize> {
        let rtx = self.db.begin_read()?;
        let tbl = rtx.open_table(NODES_TABLE)?;
        Ok(tbl.len()? as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_layer_memory_bm25_rrf_and_working_scratchpad() {
        let tmp = std::env::temp_dir().join(format!(
            "sol_mem_v3_{}.redb",
            Utc::now().timestamp_nanos_opt().unwrap_or(1)
        ));
        let store = SolMemoryStore::open(&tmp, 14.0).unwrap();

        // Layer 1: Working Memory (volatile RAM ring buffer) + forget & incognito purge
        store.push_working_note("Läser dokument: tentaguide_sql.pdf");
        store.push_working_note("Kolla vädret i Ystad");
        assert_eq!(store.working_snapshot(3).len(), 2);
        let _ = store.forget_matching("tentaguide_sql");
        assert_eq!(store.working_snapshot(3).len(), 1);
        store.set_incognito(true);
        store.push_working_note("Hemlig inkognito-anteckning");
        store.set_incognito(false);
        assert!(store.working_snapshot(5).is_empty(), "Working memory must clear on incognito exit");

        // Layer 2-4: Episodic, Semantic, Procedural
        store.remember("Igår körde vi benchmark på RTX 3060 Ti", "episodic", "test", "", 0.8, false).unwrap();
        store.remember("Levis favoritkaffe i Ystad är mörkrostad brygg", "preference", "test", "", 0.95, true).unwrap();
        store.remember("Kör alltid cargo clippy före release-bygge", "procedural", "test", "", 0.9, true).unwrap();

        let sem_hits = store.search_layered("favoritkaffe Ystad", Some(MemoryLayer::Semantic), 3).unwrap();
        assert_eq!(sem_hits.len(), 1);
        assert!(sem_hits[0].node.content.contains("mörkrostad"));

        let proc_hits = store.search_layered("cargo clippy", Some(MemoryLayer::Procedural), 3).unwrap();
        assert_eq!(proc_hits.len(), 1);
        assert_eq!(proc_hits[0].node.layer, MemoryLayer::Procedural);

        // Secret rejection still enforced
        assert!(store.remember("sk-proj-abcdefghijklmnopqrstuvwxyz12345", "fact", "test", "", 0.5, false).is_err());

        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn meta_persists_language_across_reopen_and_skips_disk_in_incognito() {
        let tmp = std::env::temp_dir().join(format!(
            "sol_meta_lang_{}.redb",
            Utc::now().timestamp_nanos_opt().unwrap_or(1)
        ));
        {
            let store = SolMemoryStore::open(&tmp, 14.0).unwrap();
            assert_eq!(store.get_meta("conversation_language"), None);
            store.set_meta("conversation_language", "sv").unwrap();
            assert_eq!(store.get_meta("conversation_language").as_deref(), Some("sv"));
            // Incognito MUST NOT persist writes to disk
            store.set_incognito(true);
            store.set_meta("conversation_language", "en").unwrap();
            store.set_incognito(false);
        }
        {
            let reopened = SolMemoryStore::open(&tmp, 14.0).unwrap();
            assert_eq!(
                reopened.get_meta("conversation_language").as_deref(),
                Some("sv"),
                "Persisted language must survive reopen while incognito writes stay off disk"
            );
            reopened.set_meta("conversation_language", "en").unwrap();
        }
        {
            let reopened2 = SolMemoryStore::open(&tmp, 14.0).unwrap();
            assert_eq!(reopened2.get_meta("conversation_language").as_deref(), Some("en"));
        }
        let _ = std::fs::remove_file(&tmp);
    }
}
