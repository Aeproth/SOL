pub mod asd;
pub mod biometric;
pub mod prosody;
pub mod stt;
pub mod vad;

pub use asd::*;
pub use biometric::*;
pub use prosody::*;
pub use stt::*;
pub use vad::*;

/// Fast sub-ms text post-processor for built-in `cjpais/Handy` Push-to-Talk Dictation mode.
/// Strips spoken Swedish/English hesitation fillers ("ehh", "ööö", "hmm"), normalizes whitespace,
/// capitalizes sentence start, and restores canonical app spellings (Discord, Notepad, Chrome, Spotify).
pub fn clean_dictation_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let fillers = [
        "eh", "ehh", "ehm", "ehhh", "öh", "öhh", "öö", "ööö", "hmm", "hm", "uh", "um", "uhh",
    ];
    let is_punct = |c: char| matches!(c, ',' | '.' | ';' | '!' | '?' | ':' | '"' | '\'' | '(' | ')');
    let mut words: Vec<String> = Vec::new();
    for tok in trimmed.split_whitespace() {
        let after_lead = tok.trim_start_matches(is_punct);
        let lead_len = tok.len() - after_lead.len();
        let core = after_lead.trim_end_matches(is_punct);
        let trail_len = after_lead.len() - core.len();
        let prefix = &tok[..lead_len];
        let suffix = &tok[tok.len() - trail_len..];
        let lower = core.to_lowercase();
        if fillers.contains(&lower.as_str()) {
            continue;
        }
        let canonical = match lower.as_str() {
            "discord" | "diskård" | "diskord" => format!("{prefix}Discord{suffix}"),
            "notepad" | "noot-päd" | "notpad" => format!("{prefix}Notepad{suffix}"),
            "chrome" | "kråm" => format!("{prefix}Chrome{suffix}"),
            "spotify" | "spottify" => format!("{prefix}Spotify{suffix}"),
            "github" | "gitt-habb" => format!("{prefix}GitHub{suffix}"),
            _ => tok.to_string(),
        };
        words.push(canonical);
    }
    let mut out = words.join(" ");
    // Collapse accidental leading comma/spaces left after filler stripping
    out = out.trim_start_matches([',', ' ', ';']).to_string();
    // Capitalize first letter cleanly (Unicode-safe for ÅÄÖ)
    let mut chars = out.chars();
    if let Some(first) = chars.next() {
        let mut cap = first.to_uppercase().to_string();
        cap.push_str(chars.as_str());
        out = cap;
    }
    out
}

#[cfg(test)]
mod dictation_tests {
    use super::*;

    #[test]
    fn handy_dictation_cleans_fillers_and_canonicalizes_apps() {
        let raw = "ehh, hej Tim kan vi höras på diskård och kolla notpad snart";
        let clean = clean_dictation_text(raw);
        assert_eq!(clean, "Hej Tim kan vi höras på Discord och kolla Notepad snart");
    }

    #[test]
    fn handy_dictation_handles_leading_ellipsis_and_unicode_without_panic() {
        assert_eq!(clean_dictation_text("...diskård"), "...Discord");
        assert_eq!(clean_dictation_text(",,kråm!"), "Chrome!");
        assert_eq!(clean_dictation_text("..noot-päd."), "..Notepad.");
        assert_eq!(clean_dictation_text("ehh, ööö..."), "");
    }
}
