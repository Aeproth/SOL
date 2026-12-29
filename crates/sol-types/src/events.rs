use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Language {
    Swedish,
    English,
}

impl Language {
    pub fn iso_code(&self) -> &'static str {
        match self {
            Language::Swedish => "sv",
            Language::English => "en",
        }
    }

    pub fn locale(&self) -> &'static str {
        match self {
            Language::Swedish => "sv-SE",
            Language::English => "en-US",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Language::Swedish => "Swedish",
            Language::English => "English",
        }
    }

    /// Parses `"en"`, `"en-US"`, `"english"`, `"sv"`, `"sv-SE"`, `"swedish"`, etc.
    pub fn from_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" | "en-gb" | "english" | "engelska" => Some(Language::English),
            "sv" | "sv-se" | "swedish" | "svenska" => Some(Language::Swedish),
            _ => None,
        }
    }

    const SWITCH_TO_ENGLISH: &'static [&'static str] = &[
        "switch to english",
        "speak english",
        "speak in english",
        "talk english",
        "talk in english",
        "use english",
        "respond in english",
        "reply in english",
        "answer in english",
        "english please",
        "in english please",
        "byt till engelska",
        "byta till engelska",
        "prata engelska",
        "tala engelska",
        "kör engelska",
        "svara på engelska",
    ];
    const SWITCH_TO_SWEDISH: &'static [&'static str] = &[
        "switch to swedish",
        "speak swedish",
        "speak in swedish",
        "talk swedish",
        "talk in swedish",
        "use swedish",
        "respond in swedish",
        "reply in swedish",
        "answer in swedish",
        "swedish please",
        "in swedish please",
        "byt till svenska",
        "byta till svenska",
        "prata svenska",
        "tala svenska",
        "kör svenska",
        "svara på svenska",
    ];

    /// Authoritative explicit language-switch detector shared across all crates.
    /// Evaluates each clause independently (splitting on punctuation and `and`/`och`/`but`/`men`) so:
    /// - Bundled requests (`"Switch to English and answer: what is your name?"`, `"Switch to Swedish, what's the weather?"`)
    ///   and two-clause corrections (`"Don't speak Swedish, speak English"`, `"Sluta prata svenska, byt till engelska"`) work cleanly.
    /// - Substring traps (`"because Swedish"`), negations (`"Don't/can't/cannot/doesn't/didn't speak Swedish"`, including curly `’`),
    ///   first/third-person statements (`"I speak Swedish"`), meta-questions (`"Do you speak Swedish?"`), and `å/ä/ö` diacritics NEVER false-trigger.
    pub fn detect_explicit_switch(text: &str) -> Option<Self> {
        const META_QUESTION_PREFIXES: &[&str] = &[
            "do you ",
            "did you ",
            "why ",
            "are you ",
            "were you ",
            "pratar du ",
            "talar du ",
            "varför ",
            "svarade du ",
            "hur kommer det sig ",
        ];
        const POLITE_SWITCH_STARTERS: &[&str] = &[
            "can you ",
            "could you ",
            "would you ",
            "will you ",
            "please ",
            "kan du ",
            "skulle du ",
        ];
        const NEGATIONS: &[&str] = &[
            "don't", "dont", "not", "never", "stop", "quit", "no",
            "can't", "cant", "cannot", "doesn't", "doesnt", "didn't", "didnt",
            "won't", "wont", "wouldn't", "wouldnt", "shouldn't", "shouldnt",
            "couldn't", "couldnt", "isn't", "isnt", "aren't", "arent",
            "haven't", "havent", "hasn't", "hasnt",
            "inte", "sluta", "aldrig", "ej", "knappast",
        ];
        const SELF_OR_THIRD_SUBJECTS: &[&str] = &[
            "i", "we", "they", "he", "she", "jag", "vi", "de", "han", "hon", "man",
        ];

        // Normalize typographic apostrophes (`’`, `‘`) to ASCII `'` before clause splitting.
        let unified: String = text
            .chars()
            .map(|c| match c {
                '\u{2018}' | '\u{2019}' | '\u{02BC}' => '\'',
                _ => c,
            })
            .collect();

        // Split into clauses on punctuation while preserving whether a clause ended with `?`.
        let mut raw_clauses: Vec<(String, bool)> = Vec::new();
        let mut cur = String::new();
        for ch in unified.chars() {
            if matches!(ch, ',' | '.' | ';' | '!' | ':' | '?' | '\n') {
                if !cur.trim().is_empty() {
                    raw_clauses.push((std::mem::take(&mut cur), ch == '?'));
                } else {
                    cur.clear();
                }
            } else {
                cur.push(ch);
            }
        }
        if !cur.trim().is_empty() {
            raw_clauses.push((cur, false));
        }

        // Further split coordinating conjunctions (" and ", " och ", " but ", " men ") so
        // `"Switch to English and tell me why..."` or `"Don't speak Swedish but speak English"` evaluate per clause.
        let mut clauses: Vec<(String, bool)> = Vec::new();
        for (raw, ends_q) in raw_clauses {
            let norm: String = raw
                .to_lowercase()
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c.is_whitespace() || c == '\'' {
                        c
                    } else {
                        ' '
                    }
                })
                .collect();
            let clean = norm.split_whitespace().collect::<Vec<_>>().join(" ");
            if clean.is_empty() {
                continue;
            }
            let words: Vec<&str> = clean.split_whitespace().collect();
            let mut seg: Vec<&str> = Vec::new();
            let mut sub_segs: Vec<String> = Vec::new();
            for w in words {
                if matches!(w, "and" | "och" | "but" | "men") && !seg.is_empty() {
                    sub_segs.push(seg.join(" "));
                    seg.clear();
                } else {
                    seg.push(w);
                }
            }
            if !seg.is_empty() {
                sub_segs.push(seg.join(" "));
            }
            let last_idx = sub_segs.len().saturating_sub(1);
            for (idx, sub) in sub_segs.into_iter().enumerate() {
                clauses.push((sub, ends_q && idx == last_idx));
            }
        }

        let mut winner: Option<Language> = None;
        for (clean, ends_q) in clauses {
            if META_QUESTION_PREFIXES
                .iter()
                .any(|p| clean.starts_with(p) || clean.contains(&format!(" {p}")))
            {
                continue;
            }
            if ends_q {
                let stripped = clean
                    .strip_prefix("hey sol ")
                    .or_else(|| clean.strip_prefix("hej sol "))
                    .or_else(|| clean.strip_prefix("sol "))
                    .unwrap_or(&clean);
                if !POLITE_SWITCH_STARTERS.iter().any(|s| stripped.starts_with(s)) {
                    continue;
                }
            }

            // Strict token-boundary matching via space padding so `"because swedish"` NEVER matches `"use swedish"`.
            let padded = format!(" {clean} ");
            let find_non_negated = |phrases: &[&str]| -> Option<usize> {
                phrases
                    .iter()
                    .filter_map(|p| {
                        let needle = format!(" {p} ");
                        let pos = padded.rfind(&needle)?;
                        let before = &padded[..pos];
                        let before_words: Vec<&str> = before.split_whitespace().collect();
                        if before_words.iter().any(|w| NEGATIONS.contains(w)) {
                            return None;
                        }
                        if before_words.last().is_some_and(|w| SELF_OR_THIRD_SUBJECTS.contains(w)) {
                            return None;
                        }
                        Some(pos)
                    })
                    .max()
            };

            let last_en = find_non_negated(Self::SWITCH_TO_ENGLISH);
            let last_sv = find_non_negated(Self::SWITCH_TO_SWEDISH);
            match (last_en, last_sv) {
                (Some(e), Some(s)) => {
                    winner = Some(if e > s { Language::English } else { Language::Swedish });
                }
                (Some(_), None) => winner = Some(Language::English),
                (None, Some(_)) => winner = Some(Language::Swedish),
                (None, None) => {}
            }
        }
        winner
    }

    /// Returns `Some(lang)` ONLY when the ENTIRE utterance is a standalone language-switch command
    /// (optional wake prefix + optional politeness filler + exact switch phrase, ZERO bundled question or action).
    pub fn detect_standalone_switch(text: &str) -> Option<Self> {
        let target = Self::detect_explicit_switch(text)?;
        let norm: String = text
            .chars()
            .map(|c| match c {
                '\u{2018}' | '\u{2019}' | '\u{02BC}' => '\'',
                c if c.is_alphanumeric() || c.is_whitespace() || c == '\'' => c.to_ascii_lowercase(),
                _ => ' ',
            })
            .collect();
        // Lowercase non-ASCII letters (`Å`, `Ä`, `Ö`) cleanly
        let clean = norm.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
        let mut s = clean.as_str();
        for pref in [
            "hey sol ", "hej sol ", "ok sol ", "okay sol ", "sol ",
            "can you ", "could you ", "would you ", "please ",
            "kan du ", "skulle du ", "snälla ",
        ] {
            if let Some(rest) = s.strip_prefix(pref) {
                s = rest.trim();
            }
        }
        // Strip a second optional politeness prefix after wake word ("Hey Sol, please switch to English")
        for pref in [
            "can you ", "could you ", "would you ", "please ",
            "kan du ", "skulle du ", "snälla ",
        ] {
            if let Some(rest) = s.strip_prefix(pref) {
                s = rest.trim();
            }
        }
        for suf in [
            " from now on", " please", " now", " thanks", " thank you",
            " från och med nu", " framöver", " snälla", " tack", " nu",
        ] {
            if let Some(rest) = s.strip_suffix(suf) {
                s = rest.trim();
            }
        }
        let is_exact = match target {
            Language::English => Self::SWITCH_TO_ENGLISH.contains(&s),
            Language::Swedish => Self::SWITCH_TO_SWEDISH.contains(&s),
        };
        is_exact.then_some(target)
    }
}

#[cfg(test)]
mod language_switch_tests {
    use super::*;

    #[test]
    fn explicit_switch_respects_word_boundaries_negations_clauses_and_questions() {
        assert_eq!(Language::detect_explicit_switch("Switch to Swedish"), Some(Language::Swedish));
        assert_eq!(Language::detect_explicit_switch("Hej Sol, prata svenska!"), Some(Language::Swedish));
        assert_eq!(Language::detect_explicit_switch("Byt till engelska"), Some(Language::English));
        assert_eq!(Language::detect_explicit_switch("Answer in English"), Some(Language::English));
        assert_eq!(Language::detect_explicit_switch("Can you switch to Swedish?"), Some(Language::Swedish));

        // Standalone vs bundled commands
        assert_eq!(Language::detect_standalone_switch("Hej Sol, prata svenska!"), Some(Language::Swedish));
        assert_eq!(Language::detect_standalone_switch("Switch to English please."), Some(Language::English));
        assert_eq!(Language::detect_standalone_switch("Answer in Swedish"), Some(Language::Swedish));
        assert_eq!(Language::detect_standalone_switch("Switch to Swedish, what's the weather."), None);
        assert_eq!(Language::detect_standalone_switch("Switch to Swedish, open Notepad"), None);
        assert_eq!(Language::detect_standalone_switch("Byt till engelska, släck lampan"), None);
        assert_eq!(Language::detect_standalone_switch("Speak English, explain Rust"), None);

        // Bundled switch + question commands MUST still detect switch for resolve_turn_language!
        assert_eq!(
            Language::detect_explicit_switch("Switch to English and answer in one crisp sentence: what is your name?"),
            Some(Language::English)
        );
        assert_eq!(
            Language::detect_explicit_switch("Switch to Swedish, what's the weather in Ystad?"),
            Some(Language::Swedish)
        );
        assert_eq!(
            Language::detect_explicit_switch("Switch to English and tell me why the sky is blue"),
            Some(Language::English)
        );

        // Two-clause corrective commands MUST NOT let clause 1 negation poison clause 2!
        assert_eq!(
            Language::detect_explicit_switch("Don't speak Swedish, speak English"),
            Some(Language::English)
        );
        assert_eq!(
            Language::detect_explicit_switch("Sluta prata svenska, byt till engelska"),
            Some(Language::English)
        );

        // Substring trap ("beca[use swedish]" / "beca[use english]") MUST NOT trigger!
        assert_eq!(Language::detect_explicit_switch("I love Ystad because Swedish summers are nice"), None);
        assert_eq!(Language::detect_explicit_switch("Jag gillar det because English movies are fun"), None);

        // Negations (all common English/Swedish contractions + curly `’`) & first/third-person statements MUST NOT trigger!
        assert_eq!(Language::detect_explicit_switch("Don't speak Swedish"), None);
        assert_eq!(Language::detect_explicit_switch("Don\u{2019}t speak Swedish"), None);
        assert_eq!(Language::detect_explicit_switch("I can't speak Swedish"), None);
        assert_eq!(Language::detect_explicit_switch("I cannot speak Swedish"), None);
        assert_eq!(Language::detect_explicit_switch("My friend doesn't speak Swedish"), None);
        assert_eq!(Language::detect_explicit_switch("I didn't ask you to speak Swedish"), None);
        assert_eq!(Language::detect_explicit_switch("I speak Swedish at home"), None);
        assert_eq!(Language::detect_explicit_switch("Please do not switch to Swedish"), None);
        assert_eq!(Language::detect_explicit_switch("Sluta prata svenska"), None);
        assert_eq!(Language::detect_explicit_switch("Prata inte engelska"), None);

        // Meta / capability questions MUST NOT trigger!
        assert_eq!(Language::detect_explicit_switch("Do you speak Swedish?"), None);
        assert_eq!(Language::detect_explicit_switch("Why did you reply in Swedish?"), None);
        assert_eq!(Language::detect_explicit_switch("Pratar du svenska?"), None);
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum HardwareMode {
    HybridTurbo,
    LocalAirGap,
    GameMode,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum RouterTier {
    L0Instant,
    L1FastCloud,
    L2DeepCloud,
    L3LocalOllama,
    SemanticCache,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum SpeakerIdentity {
    Owner,
    Guest { name: String, session_id: Uuid },
    Unknown,
}

impl SpeakerIdentity {
    pub fn is_guest(&self) -> bool {
        matches!(self, SpeakerIdentity::Guest { .. })
    }

    pub fn is_owner(&self) -> bool {
        matches!(self, SpeakerIdentity::Owner)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum VoiceRefMood {
    Main = 0,
    Calm = 1,
    Warm = 2,
    Focused = 3,
    Bilingual = 4,
}

/// 3-axis PAD Emotional State Model (Mimirs-Memory-Hub #327, Mood State Tracker #136)
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PadMoodState {
    pub pleasure: f32,  // -1.0..1.0
    pub arousal: f32,   // -1.0..1.0
    pub dominance: f32, // -1.0..1.0
    pub user_stress_score: f32, // 0.0..1.0
}

impl Default for PadMoodState {
    fn default() -> Self {
        Self {
            pleasure: 0.35,
            arousal: 0.15,
            dominance: 0.45,
            user_stress_score: 0.0,
        }
    }
}

impl PadMoodState {
    /// Emotional Inertia (#145): blends new reading smoothly instead of jarring jumps
    pub fn blend(&mut self, target: PadMoodState, alpha: f32) {
        let a = alpha.clamp(0.05, 0.85);
        self.pleasure = self.pleasure * (1.0 - a) + target.pleasure * a;
        self.arousal = self.arousal * (1.0 - a) + target.arousal * a;
        self.dominance = self.dominance * (1.0 - a) + target.dominance * a;
        self.user_stress_score = self.user_stress_score * (1.0 - a) + target.user_stress_score * a;
    }

    pub fn recommended_ref_mood(&self, is_late_night: bool, is_work: bool) -> VoiceRefMood {
        if is_late_night || self.user_stress_score > 0.65 {
            VoiceRefMood::Calm
        } else if is_work {
            VoiceRefMood::Focused
        } else if self.pleasure > 0.5 && self.arousal > 0.25 {
            VoiceRefMood::Warm
        } else {
            VoiceRefMood::Main
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum MemoryLayer {
    Working,
    Episodic,
    #[default]
    Semantic,
    Procedural,
}

/// OpenAI Skydive-inspired live visual screen annotation / pedagogical pointer rendered by `ui-overlay`
/// without stealing focus and hidden from screen-share via `WDA_EXCLUDEFROMCAPTURE`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenAnnotation {
    pub title: String,
    pub tip: String,
    #[serde(default)]
    pub target_label: String,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    pub expires_epoch_ms: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum UiPillState {
    Idle,
    BorderlineGlow, // #613 uncertain 50-65% speech detection
    Listening,
    Thinking,
    Speaking,
    Working,
    GameMuted,
    GuestActive,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActiveWindowContext {
    pub title: String,
    pub process_name: String,
    pub hwnd: isize,
    pub is_fullscreen_game: bool,
    pub is_work_study_app: bool,
    pub is_voice_call_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClickRippleEvent {
    pub x: i32,
    pub y: i32,
    pub label: String,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoActionRecord {
    pub id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub description: String,
    pub kind: UndoActionKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UndoActionKind {
    FileMove { from: String, to: String },
    FileWrite { path: String, previous_content: Option<Vec<u8>> },
    WindowMove { hwnd: isize, prev_x: i32, prev_y: i32, prev_w: i32, prev_h: i32 },
    WizBulbState { ip: String, prev_pilot_json: String },
    AudioRoute { pid: u32, prev_device_id: String },
    CustomNote(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolTurnResponse {
    pub turn_id: Uuid,
    pub spoken_text: String,       // Concise, sanitized, natural voice output (#151, #153)
    pub display_markdown: String,  // Full rich output for Dynamic Island / Mobile PWA (Dual Output)
    pub language: Language,
    pub tier: RouterTier,
    pub model_used: String,
    pub ref_mood: VoiceRefMood,
    pub action_chips: Vec<String>, // One-Click Action Chips (#486)
    pub thinking_labels: Vec<String>, // 2-word thinking stream (#572)
    pub guest_isolated: bool,
    pub incognito: bool,
    pub latency_ms: f64,
}

/// Compact paralinguistic tone label extracted from user microphone audio in <5 ms on CPU (0 VRAM).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum UserToneLabel {
    #[default]
    Relaxed,
    Rushed,
    Excited,
    Tired,
    Frustrated,
    Quiet,
}

impl UserToneLabel {
    pub fn as_str(&self) -> &'static str {
        match self {
            UserToneLabel::Relaxed => "relaxed",
            UserToneLabel::Rushed => "rushed",
            UserToneLabel::Excited => "excited",
            UserToneLabel::Tired => "tired",
            UserToneLabel::Frustrated => "frustrated",
            UserToneLabel::Quiet => "quiet",
        }
    }

    pub fn swedish_hint(&self) -> &'static str {
        match self {
            UserToneLabel::Relaxed => "avslappnad och lugn",
            UserToneLabel::Rushed => "snabb och kortfattad (svara extra rakt och kärnfullt)",
            UserToneLabel::Excited => "energisk och glad (matcha värmen och drivet)",
            UserToneLabel::Tired => "trött eller låg energi (svara extra lugnt, mjukt och utan press)",
            UserToneLabel::Frustrated => "frustrerad eller stressad (var lugn, konkret, noll skämt)",
            UserToneLabel::Quiet => "viskande eller tyst (håll mjuk, dämpad kvällston)",
        }
    }

    pub fn english_hint(&self) -> &'static str {
        match self {
            UserToneLabel::Relaxed => "relaxed and normal",
            UserToneLabel::Rushed => "rushed (be extra concise and direct)",
            UserToneLabel::Excited => "upbeat and engaged (match warmth and energy)",
            UserToneLabel::Tired => "tired or slow (keep a calm, gentle tone)",
            UserToneLabel::Frustrated => "frustrated or stressed (be calm, concrete, zero jokes)",
            UserToneLabel::Quiet => "quiet or whispering (keep a soft, calm evening tone)",
        }
    }
}

/// Real-time paralinguistic feature snapshot extracted from a user utterance on CPU (<5 ms, 0 VRAM).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct UserProsodyCue {
    pub tone: UserToneLabel,
    pub rms_dbfs: f32,
    pub f0_median_hz: f32,
    pub f0_std_hz: f32,
    pub speaking_rate_sps: f32, // Estimated syllables per second
    pub pause_ratio: f32,       // Fraction of utterance in internal silence (0.0..1.0)
    pub duration_s: f32,
    pub analysis_ms: f32,
}

impl Default for UserProsodyCue {
    fn default() -> Self {
        Self {
            tone: UserToneLabel::Relaxed,
            rms_dbfs: -30.0,
            f0_median_hz: 0.0,
            f0_std_hz: 0.0,
            speaking_rate_sps: 3.5,
            pause_ratio: 0.15,
            duration_s: 0.0,
            analysis_ms: 0.0,
        }
    }
}

impl UserProsodyCue {
    /// Suggests subtle TTS speed & reference mood adjustments matching user prosody.
    pub fn recommended_voice_delivery(&self, is_late_night: bool) -> (VoiceRefMood, f32) {
        if is_late_night || matches!(self.tone, UserToneLabel::Quiet | UserToneLabel::Tired) {
            (VoiceRefMood::Calm, 0.95)
        } else if matches!(self.tone, UserToneLabel::Excited) {
            (VoiceRefMood::Warm, 1.04)
        } else if matches!(self.tone, UserToneLabel::Rushed) {
            (VoiceRefMood::Bilingual, 1.06)
        } else if matches!(self.tone, UserToneLabel::Frustrated) {
            (VoiceRefMood::Calm, 0.97)
        } else {
            (VoiceRefMood::Bilingual, 1.00)
        }
    }
}

/// 4-way conversational turn decision (Sophon-Realtime v2 / LiveKit / Pipecat Smart-Turn pattern).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TurnJudgeDecision {
    Finished,    // User finished their turn -> respond immediately!
    Hesitating,  // User paused mid-thought ("ehh...", unfinished clause) -> wait patiently!
    Backchannel, // Brief listener nod ("mm", "okej") during Sol's speech -> do NOT interrupt Sol!
    BargeIn,     // Genuine user interruption -> smooth 20 ms fade-out + track `[avbruten här]`!
}

/// Output delivery mode toggled live in the Skydive UI or via voice/text command.
/// - `Text`: Instant streaming text directly in the Skydive bubble (0 ms TTS latency).
/// - `Voice`: Direct streaming Gemini Voice (`gemini-3.8-flash-lite-tts`, 0 MiB local GPU VRAM) + live bubble captions.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ResponseMode {
    #[default]
    Text,
    Voice,
    Duplex,
}

impl ResponseMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResponseMode::Text => "text",
            ResponseMode::Voice => "voice",
            ResponseMode::Duplex => "duplex",
        }
    }

    pub fn from_str_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" | "skydive_text" | "silent" | "chat" => Some(ResponseMode::Text),
            "voice" | "gemini_voice" | "speech" | "audio" | "röst" | "rost" => Some(ResponseMode::Voice),
            "duplex" | "full_duplex" | "full-duplex" | "live" | "personaplex" => Some(ResponseMode::Duplex),
            _ => None,
        }
    }

    /// Detects explicit owner commands to switch between Skydive Text mode and Gemini Voice mode.
    /// Guarded against questions and long conversational prose so normal discussion never false-triggers.
    pub fn detect_explicit_switch(text: &str) -> Option<Self> {
        let trimmed = text.trim();
        let word_count = trimmed.split_whitespace().count();
        if word_count == 0 || word_count > 10 {
            return None;
        }
        let low = trimmed.to_lowercase();
        let is_meta_q = trimmed.ends_with('?')
            && !["can you ", "could you ", "kan du ", "skulle du "]
                .iter()
                .any(|p| low.starts_with(p));
        if is_meta_q {
            return None;
        }
        const VOICE_PHRASES: &[&str] = &[
            "switch to voice",
            "voice mode",
            "use voice",
            "use gemini voice",
            "reply with voice",
            "answer with voice",
            "speak to me",
            "talk to me with voice",
            "turn on voice",
            "enable voice",
            "byt till röst",
            "röstläge",
            "svara med röst",
            "använd röst",
            "använd geminis röst",
            "prata med röst",
            "slå på röst",
        ];
        const TEXT_PHRASES: &[&str] = &[
            "switch to text",
            "text mode",
            "text only",
            "use text",
            "reply with text",
            "answer with text",
            "just text",
            "turn off voice",
            "mute voice",
            "byt till text",
            "textläge",
            "bara text",
            "svara med text",
            "använd text",
            "stäng av röst",
        ];
        const DUPLEX_PHRASES: &[&str] = &[
            "switch to duplex",
            "duplex mode",
            "full duplex",
            "enable duplex",
            "turn on duplex",
            "personaplex mode",
            "use personaplex",
            "talk and listen at the same time",
            "byt till duplex",
            "duplexläge",
            "aktivera duplex",
            "prata och lyssna samtidigt",
        ];
        if DUPLEX_PHRASES.iter().any(|p| low.contains(p)) {
            return Some(ResponseMode::Duplex);
        }
        if VOICE_PHRASES.iter().any(|p| low.contains(p)) {
            return Some(ResponseMode::Voice);
        }
        if TEXT_PHRASES.iter().any(|p| low.contains(p)) {
            return Some(ResponseMode::Text);
        }
        None
    }
}

#[cfg(test)]
mod response_mode_tests {
    use super::*;

    #[test]
    fn response_mode_detects_explicit_switches_without_hijacking_questions() {
        assert_eq!(ResponseMode::detect_explicit_switch("Switch to voice"), Some(ResponseMode::Voice));
        assert_eq!(ResponseMode::detect_explicit_switch("Hej Sol, svara med röst"), Some(ResponseMode::Voice));
        assert_eq!(ResponseMode::detect_explicit_switch("Switch to text"), Some(ResponseMode::Text));
        assert_eq!(ResponseMode::detect_explicit_switch("Byt till textläge"), Some(ResponseMode::Text));
        assert_eq!(ResponseMode::detect_explicit_switch("Switch to duplex"), Some(ResponseMode::Duplex));
        assert_eq!(ResponseMode::detect_explicit_switch("Aktivera duplex"), Some(ResponseMode::Duplex));
        assert_eq!(ResponseMode::detect_explicit_switch("Why is text mode faster than voice?"), None);
        assert_eq!(
            ResponseMode::detect_explicit_switch("I was wondering if we should keep voice mode or text mode when studying late at night"),
            None
        );
    }
}
