use anyhow::{Context, Result};
use parking_lot::RwLock;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sol_types::Language;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PronunciationEntry {
    pub word: String,
    pub spoken: String,
    #[serde(default = "default_sv")]
    pub lang: String,
}

fn default_sv() -> String {
    "sv".into()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PronunciationFile {
    #[serde(default)]
    pub entries: Vec<PronunciationEntry>,
}

struct CompiledRule {
    re: Regex,
    spoken: String,
    lang: String,
}

struct PronunciationCache {
    path: Option<PathBuf>,
    rules: Vec<CompiledRule>,
}

static PRONUNCIATION_CACHE: OnceLock<RwLock<PronunciationCache>> = OnceLock::new();

fn cache() -> &'static RwLock<PronunciationCache> {
    PRONUNCIATION_CACHE.get_or_init(|| {
        RwLock::new(PronunciationCache {
            path: None,
            rules: compile_entries(&default_builtin_entries()),
        })
    })
}

fn default_builtin_entries() -> Vec<PronunciationEntry> {
    [
        ("Notepad", "Noot-päd"),
        ("Windows", "uindovs"),
        ("VS Code", "ve-ess kåd"),
        ("Playwright", "plej-rajt"),
        ("PowerShell", "pauer-sjell"),
    ]
    .into_iter()
    .map(|(w, s)| PronunciationEntry {
        word: w.into(),
        spoken: s.into(),
        lang: "sv".into(),
    })
    .collect()
}

fn compile_entries(entries: &[PronunciationEntry]) -> Vec<CompiledRule> {
    let mut sorted = entries.to_vec();
    // Longer phrases first (e.g., "VS Code" before "Code")
    sorted.sort_by(|a, b| b.word.len().cmp(&a.word.len()));
    sorted
        .into_iter()
        .filter_map(|e| {
            let escaped = regex::escape(e.word.trim());
            if escaped.is_empty() {
                return None;
            }
            let pat = format!(r"(?i)\b{escaped}\b");
            Regex::new(&pat).ok().map(|re| CompiledRule {
                re,
                spoken: e.spoken,
                lang: e.lang.to_lowercase(),
            })
        })
        .collect()
}

/// Hot-reloads `config/pronunciation.toml` into RAM (<5 ms, zero restart!).
pub fn reload_pronunciation_table(path: &Path) -> Result<usize> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Failed reading pronunciation table: {}", path.display()))?;
    let parsed: PronunciationFile = toml::from_str(&raw)
        .with_context(|| format!("Invalid TOML in {}", path.display()))?;
    let compiled = compile_entries(&parsed.entries);
    let count = compiled.len();
    let mut guard = cache().write();
    guard.path = Some(path.to_path_buf());
    guard.rules = compiled;
    Ok(count)
}

/// Upserts one `(word -> spoken_form)` rule into `config/pronunciation.toml` with backup and hot-reloads in RAM!
pub fn upsert_pronunciation_rule(
    workspace_root: &Path,
    word: &str,
    spoken: &str,
    lang: &str,
) -> Result<(usize, PathBuf)> {
    let word_clean = word.trim();
    let spoken_clean = spoken.trim();
    anyhow::ensure!(
        !word_clean.is_empty() && !spoken_clean.is_empty(),
        "Both word and spoken_form must be non-empty"
    );

    let cfg_path = workspace_root.join("config").join("pronunciation.toml");
    let mut file_data = if cfg_path.exists() {
        let raw = std::fs::read_to_string(&cfg_path)?;
        // Level A timestamped backup before mutation
        let backup_dir = workspace_root.join("data").join("config_backups");
        std::fs::create_dir_all(&backup_dir)?;
        let ts = chrono::Utc::now().format("%Y%m%d_%H%M%S");
        let _ = std::fs::write(backup_dir.join(format!("pronunciation.toml.{ts}.bak")), &raw);
        toml::from_str::<PronunciationFile>(&raw)
            .with_context(|| format!("Invalid TOML in {} (backup kept; refusing to wipe dictionary)", cfg_path.display()))?
    } else {
        PronunciationFile {
            entries: default_builtin_entries(),
        }
    };

    if let Some(existing) = file_data
        .entries
        .iter_mut()
        .find(|e| e.word.eq_ignore_ascii_case(word_clean))
    {
        existing.spoken = spoken_clean.to_string();
        existing.lang = lang.to_lowercase();
    } else {
        file_data.entries.push(PronunciationEntry {
            word: word_clean.to_string(),
            spoken: spoken_clean.to_string(),
            lang: lang.to_lowercase(),
        });
    }

    let rendered = format!(
        "# SOL-OS v2 — Hot-Reloaded Pronunciation Dictionary (`config/pronunciation.toml`)\n\
         # Automatically reloaded in RAM (<5 ms) on `learn_pronunciation` / `learn_word_from_mic`.\n\n{}",
        toml::to_string_pretty(&file_data)?
    );
    let tmp = cfg_path.with_extension("tmp");
    std::fs::write(&tmp, rendered)?;
    std::fs::rename(&tmp, &cfg_path)?;
    let count = reload_pronunciation_table(&cfg_path)?;
    Ok((count, cfg_path))
}

/// Applies the live hot-reloaded pronunciation dictionary to text before TTS synthesis.
pub fn apply_pronunciation_rules(text: &str, lang: Language) -> String {
    let target_lang = lang.iso_code();
    let guard = cache().read();
    let mut out = text.to_string();
    for rule in &guard.rules {
        if rule.lang == target_lang || rule.lang == "all" {
            out = rule.re.replace_all(&out, regex::NoExpand(rule.spoken.as_str())).into_owned();
        }
    }
    out
}

/// UTF-8-safe case-insensitive prefix stripper (never slices on mismatched `.to_lowercase()` byte lengths!).
fn strip_ci_prefix<'a>(s: &'a str, prefix_lower: &str) -> Option<&'a str> {
    let pref_chars: Vec<char> = prefix_lower.chars().collect();
    let mut matched = 0usize;
    for (b_off, ch) in s.char_indices() {
        for lc in ch.to_lowercase() {
            if matched >= pref_chars.len() || lc != pref_chars[matched] {
                return None;
            }
            matched += 1;
        }
        if matched == pref_chars.len() {
            return Some(&s[b_off + ch.len_utf8()..]);
        }
    }
    None
}

fn sv_num_0_99(n: u32) -> String {
    const ONES: &[&str] = &[
        "noll", "ett", "två", "tre", "fyra", "fem", "sex", "sju", "åtta", "nio", "tio", "elva",
        "tolv", "tretton", "fjorton", "femton", "sexton", "sjutton", "arton", "nitton",
    ];
    const TENS: &[&str] = &[
        "", "", "tjugo", "trettio", "fyrtio", "femtio", "sextio", "sjuttio", "åttio", "nittio",
    ];
    if n < 20 {
        ONES[n as usize].to_string()
    } else if n < 100 {
        let t = (n / 10) as usize;
        let o = (n % 10) as usize;
        if o == 0 {
            TENS[t].to_string()
        } else {
            format!("{}{}", TENS[t], ONES[o])
        }
    } else {
        n.to_string()
    }
}

struct CachedSpeechRegexes {
    mm: Regex,
    time: Regex,
    pct: Regex,
    dec: Regex,
    thousands: Regex,
    tech: Vec<(Regex, &'static str)>,
    units: Vec<(Regex, &'static str)>,
    abbrevs: Vec<(Regex, &'static str)>,
    code_block: Regex,
    inline_code: Regex,
    url: Regex,
    md_link: Regex,
    md_chars: Regex,
    multi_ws: Regex,
    trailing_fluff: Regex,
}

static SPEECH_REGEXES: OnceLock<CachedSpeechRegexes> = OnceLock::new();

fn speech_regexes() -> &'static CachedSpeechRegexes {
    SPEECH_REGEXES.get_or_init(|| CachedSpeechRegexes {
        mm: Regex::new(r"(?i)\bmm\.{2,}").unwrap(),
        // Anchored so HH:MM:SS (`01:30:45`) and IP:port (`192.168.3.2:22`) are NEVER corrupted!
        time: Regex::new(r"(^|[^\d.:])([01]?\d|2[0-3]):([0-5]\d)($|[^\d:])").unwrap(),
        // Expand `%` BEFORE decimals so `4,5%` -> `4,5 procent` -> `fyra komma fem procent`!
        pct: Regex::new(r"(\d)\s*%").unwrap(),
        // Anchored to start/whitespace/open-paren so 4-digit decimals (`1050,50`) & hyphen ranges (`12-14,5`) are NEVER corrupted!
        dec: Regex::new(r"(^|[\s(])(-?)(\d{1,3}),(\d{1,2})\b").unwrap(),
        // Leading non-zero digit so `"0 500"` / phone prefixes stay intact; handles thousands & millions in one pass.
        thousands: Regex::new(r"\b([1-9]\d{0,2})((?: \d{3})+)\b").unwrap(),
        tech: vec![
            (Regex::new(r"(?i)\bRTX\s*3060\s*Ti\b").unwrap(), "RTX trettio sextio T I"),
            (Regex::new(r"(?i)\bQ8_?0\b").unwrap(), "Q åtta noll"),
            (Regex::new(r"(?i)\bQ4_?K_?M\b").unwrap(), "Q fyra K M"),
            (Regex::new(r"\bVRAM\b").unwrap(), "V-ram"),
            (Regex::new(r"\bCPU:n\b").unwrap(), "C P U:n"),
            (Regex::new(r"\bGPU:n\b").unwrap(), "G P U:n"),
            (Regex::new(r"\bAPI:et\b").unwrap(), "A P I:et"),
            (Regex::new(r"\bCLI:t\b").unwrap(), "C L I:t"),
            (Regex::new(r"\bAPI\b").unwrap(), "A P I"),
            (Regex::new(r"\bCLI\b").unwrap(), "C L I"),
        ],
        units: vec![
            (Regex::new(r"\bMiB\b").unwrap(), "megabyte"),
            (Regex::new(r"\bMB\b").unwrap(), "megabyte"),
            (Regex::new(r"\bGiB\b").unwrap(), "gigabyte"),
            (Regex::new(r"\bGB\b").unwrap(), "gigabyte"),
            (Regex::new(r"\bKB\b").unwrap(), "kilobyte"),
            (Regex::new(r"\bms\b").unwrap(), "millisekunder"),
            (Regex::new(r"\bdBFS\b").unwrap(), "decibel"),
            (Regex::new(r"\bkHz\b").unwrap(), "kilohertz"),
            (Regex::new(r"\bHz\b").unwrap(), "hertz"),
            (Regex::new(r"°C").unwrap(), " grader celsius"),
            (Regex::new(r"\bkr\b").unwrap(), "kronor"),
        ],
        // Word-boundary anchored so "Ica", "Jessica", and "inkl." are NEVER corrupted!
        abbrevs: vec![
            (Regex::new(r"(?i)\bt\.ex\.").unwrap(), "till exempel"),
            (Regex::new(r"(?i)\bosv\.").unwrap(), "och så vidare"),
            (Regex::new(r"(?i)\bbl\.a\.").unwrap(), "bland annat"),
            (Regex::new(r"(?i)\bca\s+").unwrap(), "cirka "),
            (Regex::new(r"(?i)\bkl\.").unwrap(), "klockan"),
            (Regex::new(r"(?i)\bm\.m\.").unwrap(), "med mera"),
            (Regex::new(r"(?i)\bdvs\.").unwrap(), "det vill säga"),
        ],
        code_block: Regex::new(r"(?s)```.*?```").unwrap(),
        inline_code: Regex::new(r"`([^`]+)`").unwrap(),
        url: Regex::new(r"https?://\S+").unwrap(),
        md_link: Regex::new(r"\[([^\]]+)\]\([^\)]+\)").unwrap(),
        md_chars: Regex::new(r"[*_~#>|]").unwrap(),
        multi_ws: Regex::new(r"\s+").unwrap(),
        trailing_fluff: Regex::new(
            r"(?i)\s*(Säg till om du behöver något mer!?|Hör av dig om du vill något mer!?|Let me know if you need anything else!?)\s*$",
        )
        .unwrap(),
    })
}

/// Converts Swedish spoken numbers, 24h times, decimals, thousand separators, units, and Svengelska tech tokens
/// into natural, easy-to-pronounce Swedish text for OmniVoice CUDA & Kokoro CPU.
pub fn normalize_swedish_spoken(input: &str) -> String {
    let rx = speech_regexes();
    let mut s = input.to_string();

    // 1. Empathetic hum "Mm..." -> "Mmm,"
    s = rx.mm.replace_all(&s, "Mmm,").into_owned();

    // 2. 24-hour times: "18:45" -> "arton och fyrtiofem" (loop handles adjacent ranges like "08:00-17:00" & "08:00 17:00",
    //    while still skipping HH:MM:SS and IP:port!)
    for _ in 0..4 {
        let next = rx
            .time
            .replace_all(&s, |caps: &regex::Captures| {
                let lead = &caps[1];
                let hh: u32 = caps[2].parse().unwrap_or(0);
                let mm: u32 = caps[3].parse().unwrap_or(0);
                let trail = &caps[4];
                let h_word = sv_num_0_99(hh);
                let body = if mm == 0 {
                    h_word
                } else if mm < 10 {
                    format!("{h_word} och noll {}", sv_num_0_99(mm))
                } else {
                    format!("{h_word} och {}", sv_num_0_99(mm))
                };
                format!("{lead}{body}{trail}")
            })
            .into_owned();
        if next == s {
            break;
        }
        s = next;
    }

    // 3. Thousand-separated integers BEFORE decimals ("1 490,50 kr" -> "1490,50 kr", "1 250 000" -> "1250000")
    s = rx
        .thousands
        .replace_all(&s, |caps: &regex::Captures| {
            format!("{}{}", &caps[1], caps[2].replace(' ', ""))
        })
        .into_owned();

    // 4. Expand `%` BEFORE decimals so "4,5%" -> "4,5 procent" -> "fyra komma fem procent"
    s = rx.pct.replace_all(&s, "$1 procent").into_owned();

    // 5. Decimal comma numbers: "4,5" -> "fyra komma fem" (anchored to skip 4-digit "1050,50" & "12-14,5"!)
    s = rx
        .dec
        .replace_all(&s, |caps: &regex::Captures| {
            let lead = &caps[1];
            let neg = if &caps[2] == "-" { "minus " } else { "" };
            let whole: u32 = caps[3].parse().unwrap_or(0);
            let frac_s = &caps[4];
            let frac_word = if frac_s.starts_with('0') && frac_s.len() == 2 {
                let d2: u32 = frac_s[1..].parse().unwrap_or(0);
                format!("noll {}", sv_num_0_99(d2))
            } else {
                sv_num_0_99(frac_s.parse().unwrap_or(0))
            };
            format!("{lead}{neg}{} komma {frac_word}", sv_num_0_99(whole))
        })
        .into_owned();

    // 5. Svengelska tech identifiers & acronyms calibrated directly on OmniVoice Swedish!
    for (re, rep) in &rx.tech {
        s = re.replace_all(&s, regex::NoExpand(rep)).into_owned();
    }

    // 6. Spoken Swedish units & word-boundary safe abbreviations
    for (re, rep) in &rx.units {
        s = re.replace_all(&s, *rep).into_owned();
    }
    for (re, rep) in &rx.abbrevs {
        s = re.replace_all(&s, regex::NoExpand(rep)).into_owned();
    }
    s
}

/// Spoken-Swedish & English TTS Sanitizer + Naturalization + Meta-Commentary Filter + Live Pronunciation.
pub fn sanitize_for_speech(raw: &str, lang: Language) -> String {
    let rx = speech_regexes();

    let s = rx.code_block.replace_all(
        raw,
        if matches!(lang, Language::Swedish) {
            " Jag visar koden på skärmen. "
        } else {
            " I put the code on screen. "
        },
    );
    let s = rx.md_link.replace_all(&s, "$1");
    let s = rx.inline_code.replace_all(&s, "$1");
    let s = rx.url.replace_all(&s, "");
    let s = rx.md_chars.replace_all(&s, "");

    let mut clean = s.into_owned();

    // Strip banned corporate-AI clichés & meta-commentary prefixes (UTF-8 char-boundary safe!)
    for fluff in [
        "absolut!",
        "självklart!",
        "bra fråga!",
        "jag hjälper dig gärna med det!",
        "jag ska nu ",
        "låt mig kolla ",
        "låt mig kolla.",
        "som ai kan jag ",
        "certainly!",
        "absolutely!",
        "great question!",
        "i'd be happy to help with that!",
    ] {
        let trimmed = clean.trim_start();
        if let Some(rest) = strip_ci_prefix(trimmed, fluff) {
            clean = rest.trim_start().to_string();
        }
    }

    // Strip chatty trailing AI sign-offs ("Säg till om du behöver något mer!")
    clean = rx.trailing_fluff.replace_all(&clean, "").into_owned();

    // Spoken Swedish numbers, times, units, and tech terms
    if matches!(lang, Language::Swedish) {
        clean = normalize_swedish_spoken(&clean);
    }

    // Apply live hot-reloaded pronunciation table (Notepad -> Noot-päd + user-learned rules)
    clean = apply_pronunciation_rules(&clean, lang);

    rx.multi_ws.replace_all(clean.trim(), " ").into_owned()
}

/// Clause- and sentence-aware phrase splitter returning `(phrase, natural_pause_after_ms)`:
/// - Sentence terminal (`.!?`): `240 ms` natural breath pause
/// - Mid-sentence clause boundary (`,`/`—`/`;` when >= 7 words): `140 ms` pause
/// - Never emits 1-3 word orphan tails that cause edge artifacts!
pub fn split_streaming_phrases_with_pauses(text: &str, min_first_words: usize) -> Vec<(String, u32)> {
    let min_words = min_first_words.clamp(6, 12);
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    if words.len() <= min_words + 2 {
        return vec![(words.join(" "), 0)];
    }

    let mut chunks: Vec<(String, u32)> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for w in words {
        cur.push(w);
        let terminal = w.ends_with(['.', '!', '?']);
        let soft_pause = w.ends_with([',', '—', '–', ';', ':']);
        if terminal && cur.len() >= 4 {
            chunks.push((cur.join(" "), 240));
            cur.clear();
        } else if (soft_pause && cur.len() >= min_words) || cur.len() >= 20 {
            chunks.push((cur.join(" "), 140));
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if cur.len() <= 3 && !chunks.is_empty() {
            if let Some((last, _)) = chunks.last_mut() {
                last.push(' ');
                last.push_str(&cur.join(" "));
            }
        } else {
            chunks.push((cur.join(" "), 0));
        }
    }
    if let Some((_, p)) = chunks.last_mut() {
        *p = 0;
    }
    chunks
}

/// Backwards-compatible sentence-aware phrase splitter returning coherent phrase strings.
pub fn split_streaming_phrases(text: &str, min_first_words: usize) -> Vec<String> {
    split_streaming_phrases_with_pauses(text, min_first_words)
        .into_iter()
        .map(|(s, _)| s)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_builtin_cache() {
        let mut guard = cache().write();
        guard.rules = compile_entries(&default_builtin_entries());
    }

    #[test]
    fn sanitizer_strips_markdown_meta_and_applies_pronunciation() {
        let _lock = CACHE_TEST_LOCK.lock().unwrap();
        reset_builtin_cache();
        let raw = "Absolut! Öppnar **Notepad** kl. 18:45 i Ystad vid 4,5 grader, 7 284 MiB VRAM på RTX 3060 Ti med Q8_0 för 1 490 kr t.ex. Säg till om du behöver något mer!";
        let out = sanitize_for_speech(raw, Language::Swedish);
        assert!(!out.contains("**"));
        assert!(!out.starts_with("Absolut!"));
        assert!(!out.contains("behöver något mer"));
        assert!(out.contains("Noot-päd"), "Expected Notepad -> Noot-päd, got: {out}");
        assert!(out.contains("arton och fyrtiofem"), "Expected Swedish time, got: {out}");
        assert!(out.contains("fyra komma fem"), "Expected Swedish decimal, got: {out}");
        assert!(out.contains("7284 megabyte V-ram"), "Expected MiB/VRAM norm, got: {out}");
        assert!(out.contains("RTX trettio sextio T I"), "Expected GPU norm, got: {out}");
        assert!(out.contains("Q åtta noll"), "Expected Q8_0 norm, got: {out}");
        assert!(out.contains("1490 kronor"), "Expected currency norm, got: {out}");
        assert!(out.contains("till exempel"));
        // Verify UTF-8-safe prefix stripping on Unicode Turkish capital dotted I (`İ`) never panics
        let unicode_ok = sanitize_for_speech("İnfo 12:00", Language::Swedish);
        assert!(unicode_ok.contains("tolv"));

        // Verify Swedish boundary precision: normal words, 4-digit decimals, HH:MM:SS, IP:port, millions!
        let edge = sanitize_for_speech(
            "Jessica handlar på Ica för 1050,50 kr inkl. moms vid 01:30:45 på 192.168.3.2:22 med 1 250 000 rader, ca 12-14,5.",
            Language::Swedish,
        );
        assert!(edge.contains("Jessica"), "Corrupted Jessica: {edge}");
        assert!(edge.contains("Ica"), "Corrupted Ica: {edge}");
        assert!(edge.contains("inkl."), "Corrupted inkl.: {edge}");
        assert!(edge.contains("1050,50"), "Corrupted 4-digit decimal: {edge}");
        assert!(edge.contains("01:30:45"), "Corrupted HH:MM:SS: {edge}");
        assert!(edge.contains("192.168.3.2:22"), "Corrupted IP:port: {edge}");
        assert!(edge.contains("1250000"), "Missed millions thousands join: {edge}");
        assert!(edge.contains("cirka 12-14,5"), "Corrupted hyphenated range: {edge}");

        // Verify adjacent time ranges, decimal percentages, thousand-separated decimals, and HH:MM:SS w/ valid MM!
        let ranges = sanitize_for_speech(
            "Öppet 08:00-17:00 med 4,5% rabatt på 1 490,50 kr (tidskod 01:12:45).",
            Language::Swedish,
        );
        assert!(ranges.contains("åtta-sjutton"), "Missed second time in range: {ranges}");
        assert!(ranges.contains("fyra komma fem procent"), "Missed decimal percentage: {ranges}");
        assert!(ranges.contains("1490,50 kronor"), "Split thousand-separated decimal: {ranges}");
        assert!(ranges.contains("01:12:45"), "Corrupted HH:MM:SS with <=23 minutes: {ranges}");
    }

    #[test]
    fn sentence_splitter_keeps_coherent_prosody_chunks() {
        let phrases = split_streaming_phrases(
            "Jag har öppnat ditt dokument i Anteckningar nu. Texten ligger redo längst upp och ser helt rätt ut.",
            9,
        );
        assert_eq!(phrases.len(), 2);
        assert!(phrases[0].split_whitespace().count() >= 7);
    }

    #[test]
    fn pronunciation_no_expand_and_malformed_toml_refuses_wipe() {
        let _lock = CACHE_TEST_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "sol_pron_test_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(1)
        ));
        std::fs::create_dir_all(tmp.join("config")).unwrap();
        let p = tmp.join("config/pronunciation.toml");
        std::fs::write(&p, "[[entries]\nbroken = [").unwrap();
        assert!(upsert_pronunciation_rule(&tmp, "TestWord", "test$1ord", "sv").is_err());
        // Original broken file MUST NOT be wiped on parse error!
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "[[entries]\nbroken = [");

        // Valid write with `$1` literal spoken string MUST NOT be expanded by regex
        std::fs::write(&p, "").unwrap();
        let (cnt, _) = upsert_pronunciation_rule(&tmp, "DollarApp", "pris$1app", "sv").unwrap();
        assert_eq!(cnt, 1);
        assert_eq!(apply_pronunciation_rules("Öppna DollarApp nu", Language::Swedish), "Öppna pris$1app nu");
        reset_builtin_cache();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
