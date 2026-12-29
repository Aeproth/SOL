use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sol_types::SpeakerIdentity;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum AsdVerdict {
    Accept { confidence: f32, reason: String },
    BorderlineVisualGlow { confidence: f32 }, // #613: 50-65% -> silent corner glow, NEVER blurt out!
    SilentDrop { confidence: f32, reason: String },
}

/// 3-Stage Intent-to-Address (ASD) Gate (#609-#613):
/// Stage 1: Voiceprint Gate (Owner / Active Guest)
/// Stage 2: Micro-Semantic Intent Classifier (rejects gaming callouts & background room chatter)
/// Stage 3: 10-second Follow-Up Window + Discord/Call Wake-Word Enforcement
pub struct AddressedSpeechGate {
    wake_words: Vec<String>,
    follow_up_window_secs: i64,
    min_confidence: f32,
    last_sol_reply_at: Option<DateTime<Utc>>,
}

impl AddressedSpeechGate {
    pub fn new(wake_words: Vec<String>, follow_up_window_secs: u64, min_confidence: f32) -> Self {
        Self {
            wake_words: wake_words.into_iter().map(|w| w.to_lowercase()).collect(),
            follow_up_window_secs: follow_up_window_secs as i64,
            min_confidence,
            last_sol_reply_at: None,
        }
    }

    pub fn mark_sol_replied(&mut self) {
        self.last_sol_reply_at = Some(Utc::now());
    }

    pub fn in_follow_up_window(&self) -> bool {
        self.last_sol_reply_at
            .map(|t| (Utc::now() - t) <= Duration::seconds(self.follow_up_window_secs))
            .unwrap_or(false)
    }

    pub fn evaluate(
        &self,
        transcript: &str,
        speaker: &SpeakerIdentity,
        in_voice_call_or_discord: bool,
        near_field_ratio: f32, // 0.0 (far room/echo) .. 1.0 (direct near-field mic)
    ) -> AsdVerdict {
        // Stage 1: Biometric Voiceprint Gate (#609)
        if matches!(speaker, SpeakerIdentity::Unknown) {
            return AsdVerdict::SilentDrop {
                confidence: 0.0,
                reason: "Unrecognized voiceprint dropped silently".into(),
            };
        }

        let lower = transcript.trim().to_lowercase();
        if lower.is_empty() {
            return AsdVerdict::SilentDrop {
                confidence: 0.0,
                reason: "Empty utterance".into(),
            };
        }

        // Check explicit wake word (punctuation-insensitive so "Hej Sol!", "Sol?", "Sol." are always accepted!)
        let norm_for_wake: String = lower
            .chars()
            .map(|c| if matches!(c, '.' | '!' | '?' | ',' | ':' | ';') { ' ' } else { c })
            .collect();
        let clean_wake = norm_for_wake.split_whitespace().collect::<Vec<_>>().join(" ");
        let has_wake_word = self.wake_words.iter().any(|w| {
            clean_wake == *w
                || clean_wake.starts_with(&format!("{w} "))
                || clean_wake.ends_with(&format!(" {w}"))
                || clean_wake.contains(&format!(" {w} "))
        });

        // Discord/Call Auto-Protection (#612): require explicit wake word during voice calls!
        if in_voice_call_or_discord && !has_wake_word {
            return AsdVerdict::SilentDrop {
                confidence: 0.15,
                reason: "Active voice call/Discord — wake word required".into(),
            };
        }

        if has_wake_word {
            return AsdVerdict::Accept {
                confidence: 0.98,
                reason: "Explicit wake word detected".into(),
            };
        }

        // Reject obvious gaming callouts, thinking aloud, or talking to friends in room
        let non_addressed_patterns = [
            "fan vad snyggt",
            "kommer strax",
            "skjut honom",
            "han är där",
            "pusha",
            "one shot",
            "nice shot",
            "lol",
            "wtf",
            "oj då",
            "vänta lite kompis",
            "hallå grabbar",
            "ser du det",
        ];
        if non_addressed_patterns.iter().any(|p| lower.contains(p)) {
            return AsdVerdict::SilentDrop {
                confidence: 0.18,
                reason: "Gaming/room chatter filtered out".into(),
            };
        }

        // Stage 3: Active Follow-Up Window (#610)
        if self.in_follow_up_window() && near_field_ratio >= 0.45 {
            return AsdVerdict::Accept {
                confidence: 0.88,
                reason: "Within 10s follow-up conversation window".into(),
            };
        }

        // Stage 2: Micro-Semantic Intent Classifier (Swedish + English assistant directives + shared explicit language switches)
        let is_explicit_lang_switch = sol_types::Language::detect_explicit_switch(transcript).is_some();
        let intent_starters = [
            "kan du", "skulle du", "släck", "tänd", "dimma", "sätt på", "stäng av", "pausa",
            "spela", "flytta", "öppna", "stäng", "vad är", "hur mycket", "hur mår", "när ska",
            "kolla", "sök", "summera", "förklara", "översätt", "kom ihåg", "glöm", "ångra",
            "skicka", "svara", "påminn", "byt till", "kör ", "lite mindre", "var mer", "det här är",
            "can you", "could you", "turn off", "turn on", "open ", "close ", "what is", "what's ",
            "how much", "summarize", "explain", "translate", "remember", "forget", "undo",
            "switch to", "move vlc", "play ", "pause ",
        ];
        let mut score: f32 = if is_explicit_lang_switch
            || intent_starters.iter().any(|s| lower.starts_with(s) || lower.contains(s))
        {
            0.78
        } else if lower.ends_with('?') && lower.split_whitespace().count() >= 3 {
            0.66
        } else {
            0.30
        };

        // Acoustic near-field vs room adjustment (#611)
        score = (score * (0.65 + 0.45 * near_field_ratio.clamp(0.0, 1.0))).clamp(0.0, 1.0);

        if score >= self.min_confidence {
            AsdVerdict::Accept {
                confidence: score,
                reason: "Directed assistant intent detected".into(),
            }
        } else if score >= 0.50 {
            AsdVerdict::BorderlineVisualGlow { confidence: score }
        } else {
            AsdVerdict::SilentDrop {
                confidence: score,
                reason: "Low address confidence — stayed silent".into(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asd_gate_ignores_gaming_chatter_and_accepts_directed_swedish() {
        let gate = AddressedSpeechGate::new(vec!["sol".into(), "hej sol".into()], 10, 0.65);
        assert!(matches!(
            gate.evaluate("fan vad snyggt skott grabbar", &SpeakerIdentity::Owner, false, 0.9),
            AsdVerdict::SilentDrop { .. }
        ));
        assert!(matches!(
            gate.evaluate("släck skrivbordslampan", &SpeakerIdentity::Owner, false, 0.9),
            AsdVerdict::Accept { .. }
        ));
        // During Discord voice call, requires wake word
        assert!(matches!(
            gate.evaluate("släck skrivbordslampan", &SpeakerIdentity::Owner, true, 0.9),
            AsdVerdict::SilentDrop { .. }
        ));
        assert!(matches!(
            gate.evaluate("hej sol släck skrivbordslampan", &SpeakerIdentity::Owner, true, 0.9),
            AsdVerdict::Accept { .. }
        ));
        // Punctuated greetings like "Hej Sol!" and "Sol?" MUST be accepted (never dropped!)
        assert!(matches!(
            gate.evaluate("Hej Sol!", &SpeakerIdentity::Owner, false, 0.9),
            AsdVerdict::Accept { .. }
        ));
        assert!(matches!(
            gate.evaluate("Sol?", &SpeakerIdentity::Owner, false, 0.9),
            AsdVerdict::Accept { .. }
        ));
    }
}
