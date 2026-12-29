use sol_types::Language;

/// Filters classic Whisper silence hallucinations (#89)
pub fn filter_whisper_hallucination(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();
    let blacklist = [
        "tack för att du tittade",
        "tack för att ni tittade",
        "thank you for watching",
        "thanks for watching",
        "subscribe",
        "prenumerera",
        "undertextning av",
        "amara.org",
        "sveriges television",
        "...",
    ];
    for b in blacklist {
        if lower == b || lower == format!("{b}!") || lower == format!("{b}.") {
            return String::new();
        }
    }
    trimmed.to_string()
}

/// Detects ONLY explicit user commands to switch the active conversation language (`sv` <-> `en`).
/// Delegates to `sol_types::Language::detect_explicit_switch` (single source of truth across all crates).
pub fn detect_explicit_language_switch(text: &str) -> Option<Language> {
    Language::detect_explicit_switch(text)
}

/// Sticky bilingual language resolver: keeps `active_lang` authoritative across follow-ups,
/// short phrases, and incidental Swedish/English loanwords unless an explicit switch command is given.
pub fn detect_language(text: &str, active_lang: Language) -> Language {
    detect_explicit_language_switch(text).unwrap_or(active_lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticky_language_only_changes_on_explicit_switch_command() {
        // Default English stays English even with Swedish city names, diacritics, or brief Swedish words!
        assert_eq!(detect_language("What is the weather in Malmö and Åhus?", Language::English), Language::English);
        assert_eq!(detect_language("Hej, can we check Ystad?", Language::English), Language::English);
        assert_eq!(detect_language("Yes", Language::English), Language::English);
        assert_eq!(detect_language("Tell me more about fika", Language::English), Language::English);

        // Explicit commands switch reliably both ways
        assert_eq!(detect_explicit_language_switch("Speak Swedish"), Some(Language::Swedish));
        assert_eq!(detect_explicit_language_switch("Hej Sol, prata svenska!"), Some(Language::Swedish));
        assert_eq!(detect_explicit_language_switch("Byt till svenska"), Some(Language::Swedish));
        assert_eq!(detect_explicit_language_switch("Switch to English please."), Some(Language::English));
        assert_eq!(detect_explicit_language_switch("Byt till engelska"), Some(Language::English));

        // Once in Swedish mode, English tech terms do NOT flip back to English!
        assert_eq!(detect_language("Open Chrome and Discord, kolla GitHub", Language::Swedish), Language::Swedish);
    }
}
