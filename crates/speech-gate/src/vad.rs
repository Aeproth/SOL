use sol_types::TurnJudgeDecision;

/// 2-Stage Asymmetric Hysteresis VAD (Energy + ZCR Gate, 80 ms sustained onset / 480-560 ms adaptive offset)
/// Rejects brief keyboard clacks and desk thumps before opening an utterance capture!
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadDecision {
    Silence,
    SpeechActive,
    SpeechEnded,
    HesitationPause, // User paused mid-thought ("eh...", "vänta...") -> wait longer (#555)
}

pub struct TwoStageVad {
    sample_rate: u32,
    energy_thresh: f32,
    onset_ms: u64,
    silence_cmd_ms: u64,
    silence_sentence_ms: u64,
    hesitation_ms: u64,
    in_speech: bool,
    onset_acc_ms: u64,
    speech_ms: u64,
    silence_ms: u64,
}

impl TwoStageVad {
    pub fn new(sample_rate: u32, silence_cmd_ms: u64, silence_sentence_ms: u64, hesitation_ms: u64) -> Self {
        Self {
            sample_rate,
            // Calibrated for quiet HD Audio mic (-43.6 dBFS RMS) with post-AEC3 +6 dB linear boost
            energy_thresh: 0.0045,
            onset_ms: 80,
            silence_cmd_ms,
            silence_sentence_ms,
            hesitation_ms,
            in_speech: false,
            onset_acc_ms: 0,
            speech_ms: 0,
            silence_ms: 0,
        }
    }

    pub fn with_threshold(mut self, energy_thresh: f32) -> Self {
        self.energy_thresh = energy_thresh;
        self
    }

    pub fn with_onset_ms(mut self, onset_ms: u64) -> Self {
        self.onset_ms = onset_ms;
        self
    }

    pub fn process_frame(&mut self, samples: &[f32], trailing_hesitation_cue: bool) -> VadDecision {
        if samples.is_empty() {
            return VadDecision::Silence;
        }
        let frame_ms = ((samples.len() as u64) * 1000) / self.sample_rate.max(1) as u64;
        // Stage 1: Energy gate (<0.05 ms)
        let rms = (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt();
        if rms < self.energy_thresh {
            self.onset_acc_ms = 0;
            if !self.in_speech {
                return VadDecision::Silence;
            }
            self.silence_ms += frame_ms;
            let adaptive_limit = if trailing_hesitation_cue {
                self.hesitation_ms
            } else if self.speech_ms < 1200 {
                self.silence_cmd_ms // Fast hangover for short commands
            } else {
                self.silence_sentence_ms // Natural hangover for longer sentences
            };
            if self.silence_ms >= adaptive_limit {
                self.in_speech = false;
                self.speech_ms = 0;
                self.silence_ms = 0;
                return VadDecision::SpeechEnded;
            }
            return if trailing_hesitation_cue {
                VadDecision::HesitationPause
            } else {
                VadDecision::SpeechActive
            };
        }

        // Stage 2: Voiceband Zero-Crossing Ratio filter (rejects pure DC thumps and ultrasonic hiss)
        let zcr = samples
            .windows(2)
            .filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0))
            .count() as f32
            / samples.len() as f32;
        let voice_like = (0.01..=0.45).contains(&zcr);

        if voice_like {
            if !self.in_speech {
                self.onset_acc_ms += frame_ms.max(1);
                if self.onset_acc_ms < self.onset_ms {
                    return VadDecision::Silence;
                }
                self.in_speech = true;
                self.speech_ms = self.onset_acc_ms;
                self.onset_acc_ms = 0;
            } else {
                self.speech_ms += frame_ms;
            }
            self.silence_ms = 0;
            VadDecision::SpeechActive
        } else if self.in_speech {
            self.silence_ms += frame_ms;
            VadDecision::SpeechActive
        } else {
            self.onset_acc_ms = 0;
            VadDecision::Silence
        }
    }

    pub fn reset(&mut self) {
        self.in_speech = false;
        self.onset_acc_ms = 0;
        self.speech_ms = 0;
        self.silence_ms = 0;
    }

    /// Marks VAD as already inside active speech when full-duplex AEC3 barge-in seeds `utt_buf`.
    /// Prevents short barge-ins from wedging in `Silence` forever and avoids dropping 80 ms mid-sentence.
    pub fn seed_speech_active(&mut self, seeded_speech_ms: u64) {
        self.in_speech = true;
        self.onset_acc_ms = 0;
        self.speech_ms = seeded_speech_ms.max(1);
        self.silence_ms = 0;
    }
}

/// LiveKit-inspired Swedish/English Backchannel Filter:
/// Detects brief listener acknowledgments ("mm", "okej", "aha", "just det") so they never cause
/// false interruptions or unnecessary LLM turns.
pub fn is_backchannel_utterance(text: &str) -> bool {
    let norm = text
        .trim()
        .trim_matches(|c: char| matches!(c, '.' | '!' | '?' | ',' | ';' | '…' | '"' | '\''))
        .trim()
        .to_lowercase();
    matches!(
        norm.as_str(),
        "mm" | "mmm"
            | "mhm"
            | "mhmm"
            | "hm"
            | "hmm"
            | "aha"
            | "jaha"
            | "okej"
            | "ok"
            | "precis"
            | "just det"
            | "fattar"
            | "uh-huh"
            | "uh huh"
            | "yeah"
            | "yep"
            | "right"
            | "got it"
    )
}

/// Smart Turn-Taking Completion Analyzer (Pipecat Smart Turn / LiveKit pattern #81, #555, #609)
pub fn is_turn_semantically_complete(partial_text: &str) -> (bool, f32) {
    let t = partial_text.trim().to_lowercase();
    if t.is_empty() {
        return (false, 0.0);
    }
    // Incomplete hesitation markers in Swedish & English
    let trailing_incomplete = [
        "eh", "ehm", "öö", "öh", "hmm", "vänta", "alltså", "typ", "och", "eller", "men", "att",
        "um", "uh", "wait", "and", "or", "but", "because", "so",
    ];
    let last_word = t.split_whitespace().last().unwrap_or("").trim_end_matches(['.', ',', '…']);
    if trailing_incomplete.contains(&last_word) || t.ends_with("...") || t.ends_with('…') {
        return (false, 0.25);
    }
    // Clear terminal punctuation or concise imperative commands
    if t.ends_with('?') || t.ends_with('!') || t.ends_with('.') {
        return (true, 0.94);
    }
    let words = t.split_whitespace().count();
    if words <= 4 {
        return (true, 0.82);
    }
    (true, 0.78)
}

/// 4-Way Conversational Turn Judge (Sophon-Realtime v2 / LiveKit Adaptive Interruption / Smart-Turn v3.2):
/// - While SOL is speaking: distinguishes `Backchannel` ("mm", "okej", brief <420 ms nod) from genuine `BargeIn`!
/// - While User is speaking: applies dynamic eagerness (fast on crisp questions/commands, patient on hesitations/pauses)
///   returning `Finished` vs `Hesitating`.
pub fn evaluate_turn_4way(
    sol_speaking: bool,
    transcript: &str,
    smart_turn_prob: f32,
    base_eot_threshold: f32,
    utterance_ms: u64,
    pause_ratio: f32,
) -> TurnJudgeDecision {
    let trimmed = transcript.trim();
    if sol_speaking {
        // Explicit stop/wait cues ALWAYS trigger immediate smooth barge-in!
        let low = trimmed.to_lowercase();
        let explicit_interrupt = ["stopp", "vänta", "avbryt", "hallå", "nej", "wait", "stop", "hold on"]
            .iter()
            .any(|kw| low.contains(kw));
        if explicit_interrupt {
            return TurnJudgeDecision::BargeIn;
        }
        // Brief listener backchannels ("mm", "okej", "precis", "just det") NEVER interrupt Sol!
        if (!trimmed.is_empty() && is_backchannel_utterance(trimmed))
            || (trimmed.is_empty() && utterance_ms < 420)
        {
            return TurnJudgeDecision::Backchannel;
        }
        return TurnJudgeDecision::BargeIn;
    }

    // User holds the floor: combine semantic completeness + Smart-Turn v3.2 + dynamic eagerness
    let (sem_complete, sem_conf) = is_turn_semantically_complete(trimmed);
    if !sem_complete {
        return TurnJudgeDecision::Hesitating;
    }
    let words = trimmed.split_whitespace().count();
    // Dynamic eagerness: faster on short crisp questions/commands, more patient on multi-clause reflection
    let dynamic_eot = if trimmed.ends_with('?') || words <= 5 {
        (base_eot_threshold - 0.14).clamp(0.45, 0.85)
    } else if pause_ratio > 0.35 && words > 6 {
        (base_eot_threshold + 0.08).clamp(0.50, 0.88)
    } else {
        base_eot_threshold
    };

    if smart_turn_prob >= dynamic_eot || (sem_conf >= 0.90 && smart_turn_prob >= dynamic_eot * 0.72) {
        TurnJudgeDecision::Finished
    } else {
        TurnJudgeDecision::Hesitating
    }
}

/// Reconstructs the exact portion of Sol's reply that the user actually heard before barge-in,
/// appending `[avbruten här]` so LLM conversation history stays 100% honest (LiveKit truncation pattern!).
pub fn truncate_spoken_on_interrupt(
    completed_sentences: &[String],
    interrupted_sentence: Option<(&str, f32)>,
) -> String {
    let mut parts: Vec<String> = completed_sentences
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if let Some((sent, frac)) = interrupted_sentence {
        let words: Vec<&str> = sent.split_whitespace().collect();
        if !words.is_empty() && frac > 0.08 {
            let keep = ((words.len() as f32 * frac.clamp(0.0, 1.0)).ceil() as usize)
                .clamp(1, words.len());
            parts.push(words[..keep].join(" "));
        }
    }

    if parts.is_empty() {
        "[avbruten här]".to_string()
    } else {
        format!("{} [avbruten här]", parts.join(" "))
    }
}

#[cfg(test)]
mod vad_v3_tests {
    use super::*;
    use std::f32::consts::PI;

    fn voice_chunk(sr: u32, ms: usize) -> Vec<f32> {
        let n = (sr as usize * ms) / 1000;
        (0..n).map(|i| 0.08 * (2.0 * PI * 180.0 * i as f32 / sr as f32).sin()).collect()
    }

    #[test]
    fn asymmetric_onset_hysteresis_rejects_short_transient_click() {
        let mut vad = TwoStageVad::new(16000, 480, 560, 1200).with_onset_ms(80);
        let click_30ms = voice_chunk(16000, 30);
        let silence_30ms = vec![0.0f32; 480];
        // A single 30ms transient MUST stay Silence
        assert_eq!(vad.process_frame(&click_30ms, false), VadDecision::Silence);
        assert_eq!(vad.process_frame(&silence_30ms, false), VadDecision::Silence);
        // Sustained 90ms speech (3x30ms) MUST activate SpeechActive
        assert_eq!(vad.process_frame(&click_30ms, false), VadDecision::Silence);
        assert_eq!(vad.process_frame(&click_30ms, false), VadDecision::Silence);
        assert_eq!(vad.process_frame(&click_30ms, false), VadDecision::SpeechActive);

        // Full-duplex AEC3 barge-in seeding:
        // 1. Short barge-in followed by silence MUST fire SpeechEnded (never wedge in Silence!)
        vad.reset();
        vad.seed_speech_active(360);
        let mut ended = false;
        for _ in 0..20 {
            if vad.process_frame(&silence_30ms, false) == VadDecision::SpeechEnded {
                ended = true;
                break;
            }
        }
        assert!(ended, "Seeded short barge-in must finalize SpeechEnded on silence");

        // 2. Continued barge-in speech MUST return SpeechActive on frame 1 (zero 80 ms onset drop!)
        vad.reset();
        vad.seed_speech_active(360);
        assert_eq!(vad.process_frame(&click_30ms, false), VadDecision::SpeechActive);
    }

    #[test]
    fn backchannel_filter_catches_swedish_and_english_fillers_not_commands() {
        assert!(is_backchannel_utterance("mm."));
        assert!(is_backchannel_utterance("Aha!"));
        assert!(is_backchannel_utterance("just det"));
        assert!(!is_backchannel_utterance("Ja"));
        assert!(!is_backchannel_utterance("Hej Sol, vad är klockan?"));
    }

    #[test]
    fn four_way_turn_judge_handles_backchannel_barge_in_hesitation_and_finished() {
        // Backchannel during Sol's speech -> MUST NOT interrupt Sol!
        assert_eq!(
            evaluate_turn_4way(true, "mm", 0.80, 0.68, 280, 0.0),
            TurnJudgeDecision::Backchannel
        );
        assert_eq!(
            evaluate_turn_4way(true, "okej", 0.85, 0.68, 350, 0.0),
            TurnJudgeDecision::Backchannel
        );
        // Real barge-in during Sol's speech
        assert_eq!(
            evaluate_turn_4way(true, "Vänta lite, ändra det", 0.90, 0.68, 700, 0.0),
            TurnJudgeDecision::BargeIn
        );
        // Hesitation pause when user holds floor
        assert_eq!(
            evaluate_turn_4way(false, "Jag tänkte att vi kanske ehm...", 0.35, 0.68, 1800, 0.30),
            TurnJudgeDecision::Hesitating
        );
        // Crisp finished question
        assert_eq!(
            evaluate_turn_4way(false, "Vad är klockan?", 0.60, 0.68, 900, 0.05),
            TurnJudgeDecision::Finished
        );
    }

    #[test]
    fn interrupt_truncation_marks_exact_heard_prefix() {
        let out = truncate_spoken_on_interrupt(
            &["Första meningen hann klart.".into()],
            Some(("Andra meningen har sex ord här.", 0.5)),
        );
        assert_eq!(out, "Första meningen hann klart. Andra meningen har [avbruten här]");
    }
}
