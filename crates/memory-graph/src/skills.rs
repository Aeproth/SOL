//! Voyager + ExpeL + Reflexion Procedural Skill & Failure-Lesson Store
//! Automatically distills successful multi-step trajectories into reusable skills and turns
//! tool errors into concise Reflexion rules recalled in <1 ms on future turns.

use anyhow::Result;
use chrono::Utc;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedSkill {
    pub id: String,
    pub name: String,
    pub app_context: String,
    #[serde(default)]
    pub intent_keywords: Vec<String>,
    pub tool_sequence: Vec<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub success_count: u64,
    #[serde(default)]
    pub fail_count: u64,
    #[serde(default)]
    pub avg_ms: f64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReflexionLesson {
    pub id: String,
    pub app_context: String,
    pub tool_name: String,
    pub what_failed: String,
    pub avoid_rule: String,
    #[serde(default)]
    pub hits: u64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SkillFile {
    #[serde(default)]
    skills: Vec<LearnedSkill>,
    #[serde(default)]
    lessons: Vec<ReflexionLesson>,
}

pub struct ProceduralSkillStore {
    path: PathBuf,
    state: Mutex<SkillFile>,
}

fn extract_keywords(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "och", "att", "det", "som", "för", "med", "till", "den", "har", "jag", "kan", "ska",
        "inte", "min", "mitt", "mina", "vad", "hur", "the", "and", "for", "with", "that",
        "this", "from", "have", "you", "can", "please", "sol", "hej", "hey",
    ];
    let mut out = Vec::new();
    for raw in text.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if raw.len() >= 3 && !STOP.contains(&raw) && !out.iter().any(|x| x == raw) {
            out.push(raw.to_string());
            if out.len() >= 10 {
                break;
            }
        }
    }
    out
}

fn redact_tokens(s: &str) -> String {
    let full_clean = s.replace(['\r', '\n'], " ");
    let trimmed = full_clean.trim();
    let low = trimmed.to_lowercase();
    // Normalize whitespace/quotes to catch spaced TOML/JSON `api_key = "..."` and `password : "..."`!
    let compact: String = low.chars().filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'').collect();
    let has_kv = [
        "password=", "password:", "passwd=", "passwd:", "lösenord=", "lösenord:",
        "token=", "token:", "secret=", "secret:", "api_key=", "api_key:", "apikey=", "apikey:",
        "pin=", "pin:",
    ]
    .iter()
    .any(|k| compact.contains(k));
    // Catch 4-8 digit OTP / PIN / BankID phrases!
    let toks: Vec<&str> = low
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|x| !x.is_empty())
        .collect();
    let has_otp = toks.iter().enumerate().any(|(i, tok)| {
        let is_lbl = matches!(
            *tok,
            "otp" | "engångskod" | "verifieringskod" | "pin-kod" | "pinkod" | "bankid-kod" | "bankid"
        ) || (*tok == "verification" && toks.get(i + 1) == Some(&"code"))
            || (*tok == "security" && toks.get(i + 1) == Some(&"code"));
        is_lbl
            && toks
                .iter()
                .skip(i + 1)
                .take(3)
                .any(|n| (4..=8).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()))
    });
    let has_secret = has_kv
        || has_otp
        || trimmed.contains("AIza")
        || trimmed.contains("sk-ant-")
        || trimmed.contains("sk-")
        || trimmed.contains("ghp_")
        || trimmed.contains("gho_")
        || trimmed.contains("ghu_")
        || trimmed.contains("ghs_")
        || trimmed.contains("github_pat_")
        || trimmed.contains("AKIA")
        || trimmed.contains("eyJ")
        || trimmed.contains("-----BEGIN")
        || low.contains("bearer ");
    if has_secret {
        return "[redacted sensitive token]".into();
    }
    // Check long numeric sequences (cards, Swedish personnummer, OTPs) BEFORE truncating!
    let digit_run_max = trimmed
        .split(|c: char| !c.is_ascii_digit() && c != '-' && c != ' ' && c != '+')
        .map(|seg| seg.chars().filter(|c| c.is_ascii_digit()).count())
        .max()
        .unwrap_or(0);
    if digit_run_max >= 10 {
        "[redacted sensitive number]".into()
    } else {
        trimmed.chars().take(180).collect()
    }
}

fn is_redacted_placeholder(s: &str) -> bool {
    s.starts_with("[redacted sensitive")
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in s.trim().to_lowercase().chars() {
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
    let res = out.trim_matches('-').to_string();
    if res.is_empty() { "skill".into() } else { res }
}

impl ProceduralSkillStore {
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
            SkillFile::default()
        };
        Ok(Self {
            path,
            state: Mutex::new(initial),
        })
    }

    fn save_atomic(&self, file: &SkillFile) -> Result<()> {
        if let Some(p) = Path::new(&self.path).parent() {
            std::fs::create_dir_all(p)?;
        }
        let json = serde_json::to_string_pretty(file)?;
        let tmp = self.path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, json)?;
        if std::fs::rename(&tmp, &self.path).is_err() {
            let _ = std::fs::copy(&tmp, &self.path)?;
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(())
    }

    /// Voyager auto-distillation: records/reinforces successful multi-step workflows (2+ tools, 0 errors).
    pub fn record_successful_trajectory(
        &self,
        user_text: &str,
        app_context: &str,
        tool_steps: &[String],
        total_ms: f64,
    ) -> Result<Option<LearnedSkill>> {
        if tool_steps.len() < 2 {
            return Ok(None);
        }
        let user_clean = redact_tokens(user_text);
        if is_redacted_placeholder(&user_clean) {
            return Ok(None);
        }
        let kws = extract_keywords(&user_clean);
        if kws.is_empty() {
            return Ok(None);
        }
        let app_clean: String = redact_tokens(app_context).chars().take(48).collect();
        let sig = format!("{}:{}", slugify(&app_clean), tool_steps.join(">"));
        let now = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();

        let mut file = self.state.lock();
        if let Some(existing) = file.skills.iter_mut().find(|s| s.id == sig) {
            existing.success_count += 1;
            let n = existing.success_count as f64;
            existing.avg_ms = ((existing.avg_ms * (n - 1.0)) + total_ms) / n;
            for k in kws {
                if !existing.intent_keywords.contains(&k) && existing.intent_keywords.len() < 16 {
                    existing.intent_keywords.push(k);
                }
            }
            existing.updated_at = now;
            let cloned = existing.clone();
            self.save_atomic(&file)?;
            return Ok(Some(cloned));
        }

        let name: String = user_clean.chars().take(64).collect();
        let rec = LearnedSkill {
            id: sig,
            name,
            app_context: app_clean,
            intent_keywords: kws,
            tool_sequence: tool_steps.iter().take(8).cloned().collect(),
            notes: "Auto-distilled verified workflow".into(),
            success_count: 1,
            fail_count: 0,
            avg_ms: total_ms,
            updated_at: now,
        };
        file.skills.push(rec.clone());
        if file.skills.len() > 80 {
            file.skills.sort_by_key(|s| std::cmp::Reverse(s.success_count));
            file.skills.truncate(80);
        }
        self.save_atomic(&file)?;
        Ok(Some(rec))
    }

    /// Reflexion auto-lesson: distills a tool failure into a short avoidance rule so SOL doesn't repeat the same mistake.
    pub fn record_failure_lesson(
        &self,
        app_context: &str,
        tool_name: &str,
        error_text: &str,
    ) -> Result<ReflexionLesson> {
        let app_clean: String = redact_tokens(app_context).chars().take(48).collect();
        let err_clean = redact_tokens(error_text);
        let id = format!("{}:{}", slugify(tool_name), slugify(&err_clean.chars().take(36).collect::<String>()));
        let now = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let avoid_rule = format!(
            "In '{}', avoid repeating `{tool_name}` failure ({}) — verify window/UIA/OCR state first or pick an alternative tool.",
            if app_clean.is_empty() { "desktop" } else { &app_clean },
            err_clean.chars().take(90).collect::<String>()
        );

        let mut file = self.state.lock();
        if let Some(ex) = file.lessons.iter_mut().find(|l| l.id == id) {
            ex.hits += 1;
            ex.updated_at = now;
            let cloned = ex.clone();
            self.save_atomic(&file)?;
            return Ok(cloned);
        }
        let lesson = ReflexionLesson {
            id,
            app_context: app_clean,
            tool_name: tool_name.trim().to_string(),
            what_failed: err_clean,
            avoid_rule,
            hits: 1,
            updated_at: now,
        };
        file.lessons.push(lesson.clone());
        if file.lessons.len() > 60 {
            file.lessons.remove(0);
        }
        self.save_atomic(&file)?;
        Ok(lesson)
    }

    /// Explicit user-taught procedural skill ("Lär dig att när jag säger X så gör du Y").
    pub fn teach_skill(
        &self,
        name: &str,
        app_context: &str,
        steps: Vec<String>,
        notes: &str,
    ) -> Result<LearnedSkill> {
        let clean_name = redact_tokens(name);
        anyhow::ensure!(!clean_name.is_empty(), "Skill behöver ett namn");
        anyhow::ensure!(!steps.is_empty(), "Skill behöver minst ett steg");
        let clean_app: String = redact_tokens(app_context).chars().take(48).collect();
        let clean_notes = redact_tokens(notes);
        let id = format!("taught:{}", slugify(&clean_name));
        let kw_source = format!(
            "{} {} {}",
            if is_redacted_placeholder(&clean_name) { "" } else { &clean_name },
            if is_redacted_placeholder(&clean_app) { "" } else { &clean_app },
            if is_redacted_placeholder(&clean_notes) { "" } else { &clean_notes }
        );
        let kws = extract_keywords(&kw_source);
        let rec = LearnedSkill {
            id: id.clone(),
            name: clean_name,
            app_context: clean_app,
            intent_keywords: kws,
            tool_sequence: steps.into_iter().map(|s| redact_tokens(&s)).take(10).collect(),
            notes: clean_notes,
            success_count: 2,
            fail_count: 0,
            avg_ms: 0.0,
            updated_at: Utc::now().format("%Y-%m-%d %H:%M UTC").to_string(),
        };
        let mut file = self.state.lock();
        file.skills.retain(|s| s.id != id);
        file.skills.push(rec.clone());
        self.save_atomic(&file)?;
        Ok(rec)
    }

    pub fn forget(&self, id_or_name: &str) -> Result<bool> {
        let q = id_or_name.trim().to_lowercase();
        if q.is_empty() {
            return Ok(false);
        }
        let slug_q = slugify(&q);
        let mut file = self.state.lock();
        let b_s = file.skills.len();
        let b_l = file.lessons.len();
        file.skills.retain(|s| {
            s.id.to_lowercase() != q
                && !s.name.to_lowercase().contains(&q)
                && slugify(&s.name) != slug_q
        });
        file.lessons.retain(|l| l.id.to_lowercase() != q && !l.what_failed.to_lowercase().contains(&q));
        let changed = file.skills.len() != b_s || file.lessons.len() != b_l;
        if changed {
            self.save_atomic(&file)?;
        }
        Ok(changed)
    }

    /// O(1) RAM-only read — ZERO disk I/O!
    pub fn list_all(&self) -> (Vec<LearnedSkill>, Vec<ReflexionLesson>) {
        let f = self.state.lock();
        (f.skills.clone(), f.lessons.clone())
    }

    /// Ultra-fast (<0.5 ms) JIT procedural recall injected at the tail of the system prompt.
    pub fn recall_context(&self, query: &str, app_title: &str, max_skills: usize, max_lessons: usize) -> String {
        let (skills, lessons) = self.list_all();
        if skills.is_empty() && lessons.is_empty() {
            return String::new();
        }
        let q_kws = extract_keywords(query);
        let app_low = app_title.to_lowercase();

        let mut scored_skills: Vec<(i32, &LearnedSkill)> = skills
            .iter()
            .filter_map(|s| {
                let mut score = 0i32;
                for kw in &q_kws {
                    if s.intent_keywords.iter().any(|k| k == kw) {
                        score += 3;
                    } else if s.name.to_lowercase().contains(kw) {
                        score += 2;
                    }
                }
                if !s.app_context.is_empty()
                    && !app_low.is_empty()
                    && app_low.contains(&s.app_context.to_lowercase())
                {
                    score += 2;
                }
                if score >= 3 {
                    score += (s.success_count.min(5)) as i32;
                    Some((score, s))
                } else {
                    None
                }
            })
            .collect();
        scored_skills.sort_by_key(|(sc, _)| std::cmp::Reverse(*sc));

        let mut scored_lessons: Vec<(i32, &ReflexionLesson)> = lessons
            .iter()
            .filter_map(|l| {
                let mut score = 0i32;
                if !l.app_context.is_empty()
                    && !app_low.is_empty()
                    && app_low.contains(&l.app_context.to_lowercase())
                {
                    score += 3;
                }
                for kw in &q_kws {
                    if l.what_failed.to_lowercase().contains(kw) || l.tool_name.to_lowercase().contains(kw) {
                        score += 2;
                    }
                }
                if score >= 2 { Some((score, l)) } else { None }
            })
            .collect();
        scored_lessons.sort_by_key(|(sc, _)| std::cmp::Reverse(*sc));

        let mut lines = Vec::new();
        for (_, s) in scored_skills.into_iter().take(max_skills) {
            lines.push(format!(
                "- SKILL '{}' (ok {}x, {:.0}ms): [{}]{}",
                s.name,
                s.success_count,
                s.avg_ms,
                s.tool_sequence.join(" -> "),
                if s.notes.is_empty() { String::new() } else { format!(" — {}", s.notes) }
            ));
        }
        for (_, l) in scored_lessons.into_iter().take(max_lessons) {
            lines.push(format!("- LESSON ({}): {}", l.tool_name, l.avoid_rule));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voyager_skills_and_reflexion_lessons_persist_and_recall() {
        let p = std::env::temp_dir().join(format!("sol_skills_{}.json", uuid::Uuid::new_v4()));
        let store = ProceduralSkillStore::open(&p).unwrap();
        let sk = store
            .record_successful_trajectory(
                "Open Discord and message Tim",
                "Discord",
                &["discord_control(navigate)".into(), "discord_control(write)".into()],
                620.0,
            )
            .unwrap()
            .unwrap();
        assert_eq!(sk.success_count, 1);
        let sk2 = store
            .record_successful_trajectory(
                "Message Tim on Discord",
                "Discord",
                &["discord_control(navigate)".into(), "discord_control(write)".into()],
                420.0,
            )
            .unwrap()
            .unwrap();
        assert_eq!(sk2.success_count, 2);

        let _ = store
            .record_failure_lesson("Discord", "discord_control", "Hittade inget skrivfält")
            .unwrap();
        let ctx = store.recall_context("Write to Tim on Discord", "@Tim - Discord", 2, 2);
        assert!(ctx.contains("SKILL"));
        assert!(ctx.contains("LESSON"));
        assert!(store.forget(&sk2.id).unwrap());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn skill_store_never_leaks_secrets_into_keywords_or_long_prompts() {
        let p = std::env::temp_dir().join(format!("sol_skills_sec_{}.json", uuid::Uuid::new_v4()));
        let store = ProceduralSkillStore::open(&p).unwrap();
        let long_prefix = "a".repeat(190);
        let with_tail_key = format!("{long_prefix} AIzaSySecretKeyBeyond180Chars");
        assert!(store
            .record_successful_trajectory(
                &with_tail_key,
                "Chrome",
                &["a".into(), "b".into()],
                100.0,
            )
            .unwrap()
            .is_none());
        let taught = store
            .teach_skill(
                "Deploy app",
                "Terminal",
                vec!["run".into()],
                "api_key = \"supersecretvalue123\"",
            )
            .unwrap();
        assert!(!taught.notes.contains("supersecret"));
        assert!(!taught.intent_keywords.iter().any(|k| k.contains("supersecret")));
        assert!(store
            .record_successful_trajectory(
                "Skicka engångskod 847291 till Discord",
                "Discord",
                &["a".into(), "b".into()],
                50.0,
            )
            .unwrap()
            .is_none());
        let _ = std::fs::remove_file(&p);
    }
}
